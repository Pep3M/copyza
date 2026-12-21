// SPDX-License-Identifier: GPL-3.0-or-later

//! Ayudas comunes a los tests del motor.

#![allow(dead_code, reason = "cada test usa una parte")]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use copyza_core::pruebas::{BackendStd, SistemaStd};
use copyza_core::{
    CuerpoEvento, Destino, ErrorMotor, Evento, Informe, Motor, Opciones, Operacion, Peticion,
    PoliticaReintentos, Tarea, es_temporal,
};
use copyza_io::{Backend, Capacidades, InfoVolumen, Lectura, Observador, PoolDeBuffers, Trabajo};

/// Opciones de test: diarios en `diarios`, reintentos rápidos, progreso
/// frecuente.
pub fn opciones(diarios: &Path) -> Opciones {
    Opciones {
        carpeta_diarios: Some(diarios.to_path_buf()),
        reintentos: PoliticaReintentos {
            intentos: 3,
            espera_inicial_ms: 5,
        },
        intervalo_progreso_ms: 20,
        ..Opciones::default()
    }
}

pub fn peticion(origen: &Path, destino: &Path, opciones: Opciones) -> Peticion {
    Peticion {
        operacion: Operacion::Copiar,
        origenes: vec![origen.to_path_buf()],
        destino: Destino::Carpeta(destino.to_path_buf()),
        opciones,
    }
}

pub fn motor_std() -> (Motor, Arc<BackendStd>) {
    let b = Arc::new(BackendStd::nuevo());
    (Motor::con(b.clone(), Arc::new(SistemaStd::nuevo())), b)
}

/// Recoge todos los eventos hasta que el canal se cierre y espera el informe.
pub fn ejecutar(tarea: Tarea) -> (Vec<Evento>, Result<Informe, ErrorMotor>) {
    let eventos: Vec<Evento> = tarea.eventos().iter().collect();
    (eventos, tarea.esperar())
}

pub fn tipos(eventos: &[Evento]) -> Vec<String> {
    eventos
        .iter()
        .map(|e| {
            serde_json::from_str::<serde_json::Value>(&e.a_json().expect("json"))
                .expect("json válido")["tipo"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        })
        .collect()
}

pub fn hay<F: Fn(&CuerpoEvento) -> bool>(eventos: &[Evento], f: F) -> bool {
    eventos.iter().any(|e| f(&e.cuerpo))
}

/// Comprueba el sobre: `inicio` el primero, `fin` el último, `seq` creciente.
pub fn sobre_correcto(eventos: &[Evento]) {
    assert!(matches!(
        eventos.first().map(|e| &e.cuerpo),
        Some(CuerpoEvento::Inicio { .. })
    ));
    assert!(matches!(
        eventos.last().map(|e| &e.cuerpo),
        Some(CuerpoEvento::Fin(_))
    ));
    for par in eventos.windows(2) {
        assert!(par[0].seq < par[1].seq, "seq no crece");
    }
}

pub fn escribir(p: &Path, datos: &[u8]) {
    if let Some(d) = p.parent() {
        fs::create_dir_all(d).expect("carpeta");
    }
    fs::write(p, datos).expect("escribir");
}

/// Datos pseudoaleatorios deterministas.
pub fn datos(n: usize, semilla: u64) -> Vec<u8> {
    let mut x = semilla.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

/// Pone una fecha de modificación fija (para comprobar que se conserva).
///
/// En Unix basta un descriptor de lectura (`futimens` solo pide ser dueño) y
/// así sirve también para carpetas. En Windows, `SetFileInformationByHandle`
/// exige `FILE_WRITE_ATTRIBUTES`: con un manejador de solo lectura da
/// «Access is denied», así que se abre para escritura (sin truncar).
pub fn fijar_fecha(p: &Path, segundos: u64) {
    let t = SystemTime::UNIX_EPOCH + Duration::from_secs(segundos);
    let f = fs::File::options()
        .read(cfg!(unix))
        .write(cfg!(windows))
        .open(p)
        .expect("abrir para fijar fecha");
    f.set_modified(t).expect("fijar fecha");
}

/// Árbol de prueba: carpetas anidadas, una vacía, 0 B, 3 MiB, un enlace
/// simbólico (en Unix) y un nombre no UTF-8 (donde el sistema de ficheros lo
/// admite: APFS, por ejemplo, exige UTF-8 y responde EILSEQ).
pub fn arbol(raiz: &Path) {
    escribir(&raiz.join("a.txt"), b"hola");
    escribir(&raiz.join("vacio.bin"), b"");
    escribir(&raiz.join("sub/grande.bin"), &datos(3 << 20, 1));
    escribir(&raiz.join("sub/profunda/x/y.txt"), b"profundo");
    fs::create_dir_all(raiz.join("carpeta_vacia")).expect("carpeta vacía");
    for i in 0..20 {
        escribir(
            &raiz.join(format!("muchos/f{i}.dat")),
            &datos(1000 + i * 37, i as u64),
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        std::os::unix::fs::symlink("a.txt", raiz.join("enlace")).expect("enlace");
        let raro = std::ffi::OsStr::from_bytes(b"no_utf8_\xff.txt");
        if let Err(e) = fs::write(raiz.join(raro), b"bytes sueltos") {
            // EILSEQ (92 en macOS, 84 en Linux): el sistema de ficheros no
            // admite nombres que no sean UTF-8; el árbol se queda sin él.
            assert!(
                matches!(e.raw_os_error(), Some(84 | 92)),
                "nombre no UTF-8: {e}"
            );
        }
    }
    fijar_fecha(&raiz.join("a.txt"), 1_000_000_000);
    fijar_fecha(&raiz.join("sub/grande.bin"), 1_100_000_000);
    // En Windows, `File::open` no abre carpetas: sus fechas solo se fijan en Unix.
    #[cfg(unix)]
    {
        fijar_fecha(&raiz.join("sub/profunda"), 1_200_000_000);
        fijar_fecha(&raiz.join("sub"), 1_300_000_000);
        fijar_fecha(raiz, 1_400_000_000);
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Nodo {
    Fichero(Vec<u8>, Option<SystemTime>),
    Carpeta(Option<SystemTime>),
    Enlace(PathBuf),
}

/// Contenido de un árbol (rutas relativas). Con `fechas`, también la fecha de
/// modificación de ficheros y carpetas.
pub fn mapa(raiz: &Path, fechas: bool) -> BTreeMap<PathBuf, Nodo> {
    fn rec(raiz: &Path, p: &Path, fechas: bool, m: &mut BTreeMap<PathBuf, Nodo>) {
        let md = fs::symlink_metadata(p).expect("lstat");
        let rel = p.strip_prefix(raiz).expect("prefijo").to_path_buf();
        let fecha = fechas.then(|| md.modified().expect("fecha"));
        if md.file_type().is_symlink() {
            m.insert(rel, Nodo::Enlace(fs::read_link(p).expect("enlace")));
        } else if md.is_dir() {
            m.insert(rel, Nodo::Carpeta(fecha));
            for e in fs::read_dir(p).expect("listar") {
                rec(raiz, &e.expect("entrada").path(), fechas, m);
            }
        } else {
            m.insert(rel, Nodo::Fichero(fs::read(p).expect("leer"), fecha));
        }
    }
    let mut m = BTreeMap::new();
    rec(raiz, raiz, fechas, &mut m);
    m
}

/// Temporales de Copyza que queden bajo `raiz`.
pub fn temporales(raiz: &Path) -> Vec<PathBuf> {
    let mut v = Vec::new();
    let mut pila = vec![raiz.to_path_buf()];
    while let Some(d) = pila.pop() {
        let Ok(l) = fs::read_dir(&d) else { continue };
        for e in l.flatten() {
            let p = e.path();
            if es_temporal(&e.file_name()) {
                v.push(p.clone());
            }
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                pila.push(p);
            }
        }
    }
    v
}

/// Diarios `.redb` de una carpeta.
pub fn diarios(carpeta: &Path) -> Vec<PathBuf> {
    fs::read_dir(carpeta)
        .map(|l| {
            l.flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x == "redb"))
                .collect()
        })
        .unwrap_or_default()
}

/// Backend que espera antes de cada lote: da tiempo a pausar y cancelar.
pub struct BackendLento {
    pub interior: Arc<dyn Backend>,
    pub espera: Duration,
}

impl Backend for BackendLento {
    fn nombre(&self) -> &'static str {
        "lento"
    }

    fn capacidades(&self, o: &InfoVolumen, d: &InfoVolumen) -> Capacidades {
        self.interior.capacidades(o, d)
    }

    fn copiar_lote(&self, lote: &[Trabajo], buffers: &mut PoolDeBuffers, obs: &mut dyn Observador) {
        std::thread::sleep(self.espera);
        self.interior.copiar_lote(lote, buffers, obs);
    }

    fn leer_lote(&self, lote: &[Lectura], buffers: &mut PoolDeBuffers, obs: &mut dyn Observador) {
        self.interior.leer_lote(lote, buffers, obs);
    }
}

/// Backend que «clona»: anuncia clonado y copia sin entregar datos al
/// observador (como un `FICLONE`), para probar lo que el motor hace con los
/// clonados en cualquier sistema de ficheros. Las lecturas van al interior.
pub struct BackendClonador {
    pub interior: Arc<BackendStd>,
}

impl Backend for BackendClonador {
    fn nombre(&self) -> &'static str {
        "clonador"
    }

    fn capacidades(&self, o: &InfoVolumen, d: &InfoVolumen) -> Capacidades {
        Capacidades {
            clonar: copyza_io::Soporte::Si,
            ..self.interior.capacidades(o, d)
        }
    }

    fn copiar_lote(&self, lote: &[Trabajo], _: &mut PoolDeBuffers, obs: &mut dyn Observador) {
        for t in lote {
            let r = fs::copy(&t.origen, &t.destino)
                .map(|bytes| copyza_io::Hecho {
                    bytes,
                    via: copyza_io::Via::Clonado,
                    datos_entregados: false,
                    sincronizado: false,
                    tamano_destino: None,
                })
                .map_err(|e| {
                    copyza_io::ErrorIo::sistema(copyza_io::Operacion::Escribir, &t.destino, e)
                });
            obs.terminado(t.id, r);
        }
    }

    fn leer_lote(&self, lote: &[Lectura], buffers: &mut PoolDeBuffers, obs: &mut dyn Observador) {
        self.interior.leer_lote(lote, buffers, obs);
    }
}
