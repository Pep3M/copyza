// SPDX-License-Identifier: GPL-3.0-or-later

//! Ayudas de las pruebas de integridad (`integridad_*.rs`, §9.E de
//! `docs/diseno/fase1.md`). Independientes de `tests/comun` a propósito: esas
//! ayudas son de los tests del paquete C y pueden cambiar.

#![allow(dead_code, reason = "cada batería usa una parte")]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use copyza_core::{
    Algoritmo, Destino, ErrorCopia, ErrorMotor, Evento, Huella, Informe, Opciones, Operacion,
    Peticion, PoliticaReintentos, Tarea, es_temporal,
};

/// Opciones de prueba: diarios en `diarios`, reintentos rápidos y pocos hilos
/// para que los cortes caigan en sitios distintos.
pub fn opciones(diarios: &Path) -> Opciones {
    Opciones {
        carpeta_diarios: Some(diarios.to_path_buf()),
        reintentos: PoliticaReintentos {
            intentos: 3,
            espera_inicial_ms: 2,
        },
        intervalo_progreso_ms: 20,
        hilos: 2,
        ..Opciones::default()
    }
}

pub fn peticion(operacion: Operacion, origen: &Path, destino: &Path, op: Opciones) -> Peticion {
    Peticion {
        operacion,
        origenes: vec![origen.to_path_buf()],
        destino: Destino::Carpeta(destino.to_path_buf()),
        opciones: op,
    }
}

/// Vacía el canal de eventos y espera el informe.
pub fn ejecutar(tarea: Tarea) -> (Vec<Evento>, Result<Informe, ErrorMotor>) {
    let eventos: Vec<Evento> = tarea.eventos().iter().collect();
    (eventos, tarea.esperar())
}

pub fn escribir(p: &Path, datos: &[u8]) {
    if let Some(d) = p.parent() {
        fs::create_dir_all(d).expect("crear carpeta");
    }
    fs::write(p, datos).expect("escribir");
}

/// Datos pseudoaleatorios deterministas (xorshift).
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

/// Una entrada de un árbol, comparable: ficheros por tamaño y BLAKE3.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Nodo {
    Fichero { tamano: u64, huella: Huella },
    Carpeta,
    Enlace(PathBuf),
}

pub fn nodo_fichero(contenido: &[u8]) -> Nodo {
    Nodo::Fichero {
        tamano: contenido.len() as u64,
        huella: copyza_hash::hash_bytes(Algoritmo::Blake3, contenido),
    }
}

/// Árbol (ruta relativa → nodo), sin la raíz. Si `raiz` no existe, vacío.
pub fn arbol(raiz: &Path) -> BTreeMap<PathBuf, Nodo> {
    fn rec(raiz: &Path, p: &Path, m: &mut BTreeMap<PathBuf, Nodo>) {
        let Ok(l) = fs::read_dir(p) else { return };
        for e in l {
            let e = e.expect("entrada");
            let ruta = e.path();
            let rel = ruta.strip_prefix(raiz).expect("prefijo").to_path_buf();
            let md = fs::symlink_metadata(&ruta).expect("lstat");
            if md.file_type().is_symlink() {
                m.insert(rel, Nodo::Enlace(fs::read_link(&ruta).expect("enlace")));
            } else if md.is_dir() {
                m.insert(rel, Nodo::Carpeta);
                rec(raiz, &ruta, m);
            } else {
                m.insert(rel, nodo_fichero(&fs::read(&ruta).expect("leer")));
            }
        }
    }
    let mut m = BTreeMap::new();
    rec(raiz, raiz, &mut m);
    m
}

/// Temporales de Copyza bajo `raiz`.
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

/// Error del informe que explica `ruta` (de origen): el del propio fichero o
/// el de una carpeta que lo contiene. Exige causa y sugerencia.
pub fn error_que_explica<'a>(errores: &'a [ErrorCopia], ruta: &Path) -> Option<&'a ErrorCopia> {
    errores
        .iter()
        .find(|e| ruta.starts_with(e.ruta.ruta()))
        .filter(|e| !e.causa.trim().is_empty() && !e.sugerencia.texto.trim().is_empty())
}

/// Propiedad central: cada fichero de `antes` (árbol del origen antes de
/// copiar, relativo a `origen`) está en `destino` con el mismo tamaño y
/// BLAKE3, o hay un error con causa y sugerencia que lo explica. En el
/// destino no hay nada que no venga del origen, ni temporales, ni ficheros
/// distintos. Devuelve cuántos ficheros quedaron explicados por un error.
pub fn destino_fiel(
    antes: &BTreeMap<PathBuf, Nodo>,
    origen: &Path,
    destino: &Path,
    informe: &Informe,
) -> Result<usize, String> {
    let despues = arbol(destino);
    let mut explicados = 0;
    for (rel, nodo) in antes {
        match (nodo, despues.get(rel)) {
            (a, Some(b)) if a == b => {}
            (Nodo::Fichero { .. }, Some(b)) => {
                return Err(format!(
                    "{}: el destino tiene otra cosa ({b:?}) en vez de {nodo:?}",
                    rel.display()
                ));
            }
            (_, None) | (_, Some(_)) => {
                if error_que_explica(&informe.errores, &origen.join(rel)).is_none() {
                    return Err(format!(
                        "{}: falta en el destino y ningún error lo explica; errores: {:#?}",
                        rel.display(),
                        informe.errores
                    ));
                }
                explicados += 1;
            }
        }
    }
    for rel in despues.keys() {
        if !antes.contains_key(rel) {
            return Err(format!(
                "{}: en el destino sin venir del origen",
                rel.display()
            ));
        }
    }
    // Un fichero del origen puede llamarse como un temporal: ese no cuenta.
    let t: Vec<_> = temporales(destino)
        .into_iter()
        .filter(|p| {
            p.strip_prefix(destino)
                .is_ok_and(|r| !antes.contains_key(r))
        })
        .collect();
    if !t.is_empty() {
        return Err(format!("quedan temporales: {t:?}"));
    }
    Ok(explicados)
}
