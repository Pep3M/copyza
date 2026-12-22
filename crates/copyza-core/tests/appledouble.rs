// SPDX-License-Identifier: GPL-3.0-or-later

//! macOS guarda los xattrs de «X» en un fichero «._X» aparte (AppleDouble) en
//! los volúmenes sin xattrs nativos (FAT, y exFAT según la versión). Al
//! renombrar algo a «X», el núcleo sustituye o borra «._X». Un «._X» del
//! usuario en el origen (o ya en el destino) no se puede perder ni
//! corromper: o se queda donde estaba con un error que lo explica, o llega
//! intacto.
//!
//! En macOS se prueba de verdad con imágenes FAT32 y exFAT montadas con
//! `hdiutil` (sin sudo). En todas las plataformas, con los dobles de
//! `pruebas` y un destino que anuncia AppleDouble.

mod apoyo_integridad;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use apoyo_integridad::*;
use copyza_core::pruebas::{BackendStd, SistemaStd};
use copyza_core::{Informe, Motor, Operacion, TipoError};
use copyza_io::{MotivoNombre, TipoSistemaFicheros};

const X: &[u8] = b"contenido de X";
const U: &[u8] = b"fichero del usuario que se llama ._X, no es AppleDouble";
const Y: &[u8] = b"contenido de Y";
const UY: &[u8] = b"un ._Y del usuario que ya estaba en el destino";

#[derive(Debug, Clone, Copy)]
enum Orden {
    /// Una tarea con la carpeta entera.
    Juntos,
    /// Primero «X», luego «._X» (dos tareas).
    XPrimero,
    /// Primero «._X», luego «X».
    UPrimero,
}

fn motor_simulado(d: &Path) -> Motor {
    let mut v = SistemaStd::volumen_generico(9_002);
    v.tipo = TipoSistemaFicheros::Fat32;
    v.reglas.appledouble = true;
    Motor::con(
        Arc::new(BackendStd::nuevo()),
        Arc::new(SistemaStd::nuevo().con_volumen(d, v)),
    )
}

/// Copia o mueve «X» (con un xattr si `xattr`) y un «._X» del usuario hacia
/// `destino` en el orden pedido y comprueba que «._X» no se pierde ni se
/// corrompe, y que si no llega lo explica un error. Devuelve el problema.
fn caso(
    base: &Path,
    destino: &Path,
    motor: &dyn Fn(&Path) -> Motor,
    op: Operacion,
    orden: Orden,
    xattr: &dyn Fn(&Path),
) -> Option<String> {
    let o = base.join(format!("o-{op:?}-{orden:?}"));
    let j = base.join("j");
    escribir(&o.join("X"), X);
    xattr(&o.join("X"));
    escribir(&o.join("._X"), U);
    let d = destino.join(format!("{op:?}-{orden:?}"));
    std::fs::create_dir_all(&d).expect("d");
    let tandas: Vec<PathBuf> = match orden {
        Orden::Juntos => vec![o.clone()],
        Orden::XPrimero => vec![o.join("X"), o.join("._X")],
        Orden::UPrimero => vec![o.join("._X"), o.join("X")],
    };
    let mut errores = Vec::new();
    for f in tandas {
        let (_, r) = ejecutar(
            motor(&d)
                .iniciar(peticion(op, &f, &d, opciones(&j)))
                .expect("inicia"),
        );
        let inf: Informe = r.expect("informe");
        errores.extend(inf.errores);
    }
    let dd = match orden {
        Orden::Juntos => d.join(o.file_name().expect("nombre")),
        _ => d.clone(),
    };
    let leer = |p: PathBuf| std::fs::read(p).ok();
    let (u_d, u_o) = (leer(dd.join("._X")), leer(o.join("._X")));
    let (x_d, x_o) = (leer(dd.join("X")), leer(o.join("X")));
    let u_llego = u_d.as_deref() == Some(U);
    let u_bien = u_llego || u_o.as_deref() == Some(U);
    let x_bien = x_d.as_deref() == Some(X) || x_o.as_deref() == Some(X);
    let u_explicado = u_llego
        || errores.iter().any(|e| {
            e.ruta.ruta() == o.join("._X")
                && e.tipo == TipoError::NombreInvalido
                && e.motivo_nombre == Some(MotivoNombre::AppleDouble)
        });
    if u_bien && x_bien && u_explicado {
        return None;
    }
    Some(format!(
        "{op:?} {orden:?}: «._X» intacto={u_bien} «X» intacto={x_bien} \
         «._X» explicado={u_explicado}\n destino: {:?}\n origen: {:?}\n errores: {errores:#?}",
        arbol(&dd),
        arbol(&o)
    ))
}

/// Un «._Y» que ya estaba en el destino (sin «Y») no se pierde al copiar «Y»:
/// «Y» da error `ya_existe`.
fn caso_destino_previo(
    base: &Path,
    destino: &Path,
    motor: &dyn Fn(&Path) -> Motor,
    xattr: &dyn Fn(&Path),
) -> Option<String> {
    let o = base.join("o-previo");
    escribir(&o.join("Y"), Y);
    xattr(&o.join("Y"));
    let d = destino.join("previo");
    escribir(&d.join("._Y"), UY);
    let (_, r) = ejecutar(
        motor(&d)
            .iniciar(peticion(
                Operacion::Copiar,
                &o.join("Y"),
                &d,
                opciones(&base.join("j")),
            ))
            .expect("inicia"),
    );
    let inf = r.expect("informe");
    let previo = std::fs::read(d.join("._Y")).ok();
    let explicado = inf
        .errores
        .iter()
        .any(|e| e.ruta.ruta() == o.join("Y") && e.tipo == TipoError::YaExiste);
    // Donde no hay AppleDouble (exFAT con xattrs nativos), «Y» llega y ya.
    let y_llego = std::fs::read(d.join("Y")).ok().as_deref() == Some(Y);
    if previo.as_deref() == Some(UY) && (explicado || y_llego) {
        return None;
    }
    Some(format!(
        "destino previo: «._Y»={previo:?} explicado={explicado}\n destino: {:?}\n errores: {:#?}",
        arbol(&d),
        inf.errores
    ))
}

fn todos(
    base: &Path,
    destino: &Path,
    motor: &dyn Fn(&Path) -> Motor,
    xattr: &dyn Fn(&Path),
) -> Vec<String> {
    let mut fallos = Vec::new();
    for op in [Operacion::Copiar, Operacion::Mover] {
        for orden in [Orden::Juntos, Orden::XPrimero, Orden::UPrimero] {
            fallos.extend(caso(base, destino, motor, op, orden, xattr));
        }
    }
    fallos.extend(caso_destino_previo(base, destino, motor, xattr));
    fallos
}

/// Las reglas del planificador, en cualquier plataforma.
#[test]
fn appledouble_simulado() {
    let t = tempfile::tempdir().expect("tmp");
    let d = t.path().join("d");
    std::fs::create_dir_all(&d).expect("d");
    let fallos = todos(t.path(), &d, &motor_simulado, &|_| {});
    assert!(fallos.is_empty(), "{}", fallos.join("\n\n"));
}

#[cfg(target_os = "macos")]
mod macos {
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output};
    use std::time::Duration;

    use copyza_core::Motor;

    /// Imagen montada; se desmonta al soltarla.
    struct Montada {
        punto: PathBuf,
    }

    impl Drop for Montada {
        fn drop(&mut self) {
            let _ = Command::new("hdiutil")
                .args(["detach", "-force"])
                .arg(&self.punto)
                .output();
        }
    }

    /// Ejecuta `hdiutil` y lo repite si responde «Resource busy»: en los runners
    /// de macOS es pasajero. Cualquier otro fallo se devuelve a la primera.
    fn hdiutil(orden: &mut Command) -> std::io::Result<Output> {
        for _ in 0..5 {
            let r = orden.output()?;
            if r.status.success() || !String::from_utf8_lossy(&r.stderr).contains("Resource busy") {
                return Ok(r);
            }
            std::thread::sleep(Duration::from_secs(3));
        }
        orden.output()
    }

    fn montar(base: &Path, fs: &str, nombre: &str) -> Montada {
        let img = base.join(format!("{nombre}.dmg"));
        let punto = base.join(nombre);
        let r = hdiutil(
            Command::new("hdiutil")
                .args([
                    "create", "-ov", "-size", "64m", "-fs", fs, "-volname", nombre, "-o",
                ])
                .arg(&img),
        )
        .expect("hdiutil create");
        assert!(r.status.success(), "hdiutil create: {r:?}");
        std::fs::create_dir_all(&punto).expect("punto");
        let r = hdiutil(
            Command::new("hdiutil")
                .args(["attach", "-nobrowse", "-mountpoint"])
                .arg(&punto)
                .arg(&img),
        )
        .expect("hdiutil attach");
        assert!(r.status.success(), "hdiutil attach: {r:?}");
        Montada { punto }
    }

    fn poner_xattr(p: &Path) {
        let r = Command::new("xattr")
            .args(["-w", "com.copyza.prueba", "valor de prueba"])
            .arg(p)
            .output()
            .expect("xattr");
        assert!(r.status.success(), "xattr: {r:?}");
    }

    /// FAT32 y exFAT de verdad, con y sin xattrs en «X».
    #[test]
    fn appledouble_en_fat32_y_exfat() {
        let t = tempfile::tempdir().expect("tmp");
        let mut fallos = Vec::new();
        for (fs, nombre) in [("MS-DOS FAT32", "CZFAT"), ("ExFAT", "CZEX")] {
            let m = montar(t.path(), fs, nombre);
            for (con_xattr, xattr) in [
                (true, &poner_xattr as &dyn Fn(&Path)),
                (false, &|_: &Path| {}),
            ] {
                let base = t.path().join(format!("{nombre}-{con_xattr}"));
                let destino = m.punto.join(format!("xattr-{con_xattr}"));
                std::fs::create_dir_all(&destino).expect("destino");
                for f in super::todos(&base, &destino, &|_| Motor::nuevo(), xattr) {
                    fallos.push(format!("[{fs}, xattr en X: {con_xattr}] {f}"));
                }
            }
        }
        assert!(fallos.is_empty(), "{}", fallos.join("\n\n"));
    }
}
