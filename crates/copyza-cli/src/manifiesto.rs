// SPDX-License-Identifier: GPL-3.0-or-later

//! `--manifiesto FICHERO` en `cp` y `mv`: un manifiesto de hashes del destino
//! en el formato de `b3sum`/`sha256sum`, con rutas relativas a la carpeta de
//! destino, que se comprueba con `copyza verify --manifiesto FICHERO CARPETA`
//! (o con `b3sum --check` desde esa carpeta).
//!
//! Se construye con los eventos `fichero_terminado` (la huella del origen que
//! el motor ya calculó al leer) y los idénticos saltados. Cuando el motor no
//! calculó huella (clonados, renombrados, copia en el núcleo, idénticos), se
//! hashea el fichero de destino.

use std::collections::BTreeMap;
use std::io::BufWriter;
use std::path::{Component, Path, PathBuf};

use copyza_core::{Accion, Algoritmo, CuerpoEvento, Huella};
use copyza_hash::manifiesto::{self, EntradaManifiesto};

/// Recoge lo necesario para el manifiesto mientras llegan los eventos.
pub struct Recolector {
    algoritmo: Algoritmo,
    /// Destino absoluto → huella, si el motor la dio.
    ficheros: BTreeMap<PathBuf, Option<Huella>>,
}

impl Recolector {
    pub fn nuevo(algoritmo: Algoritmo) -> Self {
        Self {
            algoritmo,
            ficheros: BTreeMap::new(),
        }
    }

    pub fn anotar(&mut self, cuerpo: &CuerpoEvento) {
        match cuerpo {
            CuerpoEvento::FicheroTerminado {
                destino,
                accion: Accion::Flujo | Accion::Clonar | Accion::EnNucleo | Accion::Renombrar,
                huella,
                ..
            } => {
                let huella = huella.filter(|h| h.algoritmo() == self.algoritmo);
                self.ficheros.insert(destino.ruta().to_path_buf(), huella);
            }
            CuerpoEvento::ConflictoResuelto {
                destino,
                identicos: true,
                ..
            } => {
                self.ficheros
                    .entry(destino.ruta().to_path_buf())
                    .or_insert(None);
            }
            _ => {}
        }
    }

    /// Escribe el manifiesto en `salida` con rutas relativas a `raiz`.
    /// Devuelve cuántas entradas escribió.
    pub fn escribir(self, raiz: &Path, salida: &Path) -> Result<usize, String> {
        let raiz = std::path::absolute(raiz).map_err(|e| e.to_string())?;
        let mut entradas = Vec::with_capacity(self.ficheros.len());
        for (destino, huella) in self.ficheros {
            let relativa = destino.strip_prefix(&raiz).map_err(|_| {
                format!(
                    "«{}» no está dentro de «{}»",
                    destino.display(),
                    raiz.display()
                )
            })?;
            let huella = match huella {
                Some(h) => h,
                None => {
                    copyza_hash::hash_fichero(self.algoritmo, &destino)
                        .map_err(|e| e.to_string())?
                        .0
                }
            };
            entradas.push(EntradaManifiesto {
                ruta: bytes_con_barras(relativa),
                huella,
            });
        }
        let fichero = std::fs::File::create(salida)
            .map_err(|e| format!("no se pudo crear «{}»: {e}", salida.display()))?;
        let mut w = BufWriter::new(fichero);
        manifiesto::escribir(&mut w, &entradas).map_err(|e| e.to_string())?;
        w.into_inner()
            .map_err(|e| e.to_string())?
            .sync_all()
            .map_err(|e| e.to_string())?;
        Ok(entradas.len())
    }
}

/// Ruta relativa como bytes con `/` entre componentes, en todos los sistemas.
fn bytes_con_barras(relativa: &Path) -> Vec<u8> {
    let mut v = Vec::new();
    for c in relativa.components() {
        if let Component::Normal(parte) = c {
            if !v.is_empty() {
                v.push(b'/');
            }
            v.extend_from_slice(&bytes_nativos(parte));
        }
    }
    v
}

#[cfg(unix)]
fn bytes_nativos(s: &std::ffi::OsStr) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    s.as_bytes().to_vec()
}

#[cfg(not(unix))]
fn bytes_nativos(s: &std::ffi::OsStr) -> Vec<u8> {
    s.to_string_lossy().into_owned().into_bytes()
}

/// Algoritmo de un manifiesto por su nombre: `.sha256` o `*sha256sum*` →
/// SHA-256; cualquier otro, BLAKE3.
pub fn algoritmo_por_nombre(ruta: &Path) -> Algoritmo {
    let nombre = ruta
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if nombre.ends_with(".sha256") || nombre.contains("sha256sum") {
        Algoritmo::Sha256
    } else {
        Algoritmo::Blake3
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn barras_en_todos_los_sistemas() {
        let p: PathBuf = ["a", "b", "c.txt"].iter().collect();
        assert_eq!(bytes_con_barras(&p), b"a/b/c.txt");
    }

    #[test]
    fn algoritmo_por_extension() {
        assert_eq!(
            algoritmo_por_nombre(Path::new("x/SUMAS.sha256")),
            Algoritmo::Sha256
        );
        assert_eq!(
            algoritmo_por_nombre(Path::new("x/sumas.blake3")),
            Algoritmo::Blake3
        );
    }
}
