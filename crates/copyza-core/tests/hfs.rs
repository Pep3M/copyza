// SPDX-License-Identifier: GPL-3.0-or-later

//! Copia dentro de un HFS+ de verdad (macOS, imagen `hdiutil` sin sudo).
//!
//! Dos fallos que salieron en la CI de comparativas (Fase 2):
//! - SEEK_DATA/SEEK_HOLE devuelven ENOTTY en HFS+ (XNU los atiende con un
//!   ioctl que HFS+ no implementa) y el flujo propio fallaba al leer cada
//!   fichero. Ahora se copia entero, como en cualquier sistema sin huecos.
//! - HFS+ limita los nombres a 255 unidades UTF-16 del nombre descompuesto,
//!   no a 255 bytes: un nombre de 60 «ñ» y 130 «x» ocupa 314 bytes en NFD y
//!   cabe, y Copyza lo rechazaba.
//!
//! Si no hay `hdiutil`, el test no hace nada; si lo hay y no monta la
//! imagen, falla.

#![cfg(target_os = "macos")]

mod apoyo_integridad;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

use apoyo_integridad::*;
use copyza_core::{EstrategiaPedida, Motor, Operacion, Verificacion};
use copyza_io::{SistemaFicheros, SistemaNativo, TipoSistemaFicheros};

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

/// Crea y monta una imagen HFS+ con registro. `None` solo si no hay
/// `hdiutil`; si lo hay y no logra crear o montar la imagen, el test falla
/// (así no se da por bueno sin haber probado nada).
fn montar_hfs(base: &Path) -> Option<Montada> {
    let img = base.join("czhfs.dmg");
    let punto = base.join("czhfs");
    let r = match hdiutil(
        Command::new("hdiutil")
            .args([
                "create", "-ov", "-size", "64m", "-fs", "JHFS+", "-volname", "CZHFS", "-o",
            ])
            .arg(&img),
    ) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("no hay hdiutil, se omite");
            return None;
        }
        Err(e) => panic!("hdiutil create: {e}"),
    };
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
    Some(Montada { punto })
}

#[test]
fn copia_dentro_de_hfs() {
    let t = tempfile::tempdir().expect("tmp");
    let Some(m) = montar_hfs(t.path()) else {
        return;
    };
    let tipo = SistemaNativo::nuevo()
        .volumen(&m.punto)
        .expect("volumen")
        .tipo;
    assert_eq!(tipo, TipoSistemaFicheros::Hfs);

    let o = m.punto.join("origen");
    // 60 «ñ» + 130 «x» + «.txt»: 254 bytes en NFC, 314 en NFD (como lo
    // guarda y lo devuelve HFS+) y 254 unidades UTF-16.
    let largo = format!("{}{}.txt", "ñ".repeat(60), "x".repeat(130));
    escribir(&o.join("nombres-largos").join(&largo), b"nombre largo");
    escribir(&o.join("grande.bin"), &datos(3 << 20, 1));
    for i in 0..40 {
        escribir(
            &o.join("pequenos").join(format!("f{i:03}.dat")),
            &datos(100 + i * 997, i as u64 + 2),
        );
    }
    let antes = arbol(&o);

    let casos = [
        ("normal", Verificacion::Normal, EstrategiaPedida::Auto),
        ("completa", Verificacion::Completa, EstrategiaPedida::Auto),
        ("flujo", Verificacion::Normal, EstrategiaPedida::Flujo),
        (
            "flujo-sin-verificar",
            Verificacion::Ninguna,
            EstrategiaPedida::Flujo,
        ),
        (
            "sin-verificar",
            Verificacion::Ninguna,
            EstrategiaPedida::Auto,
        ),
    ];
    let mut fallos = Vec::new();
    for (nombre, verificacion, estrategia) in casos {
        let d = m.punto.join(format!("destino-{nombre}"));
        std::fs::create_dir_all(&d).expect("destino");
        let mut op = opciones(&t.path().join(format!("diarios-{nombre}")));
        op.verificacion = verificacion;
        op.estrategia = estrategia;
        let (_, r) = ejecutar(
            Motor::nuevo()
                .iniciar(peticion(Operacion::Copiar, &o, &d, op))
                .expect("inicia"),
        );
        let informe = r.expect("informe");
        if !informe.errores.is_empty() {
            fallos.push(format!("[{nombre}] errores: {:#?}", informe.errores));
            continue;
        }
        let despues = arbol(&d.join("origen"));
        if despues != antes {
            fallos.push(format!(
                "[{nombre}] el destino no es igual al origen:\n origen: {antes:?}\n destino: {despues:?}"
            ));
        }
    }
    assert!(fallos.is_empty(), "{}", fallos.join("\n\n"));
}
