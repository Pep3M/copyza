// SPDX-License-Identifier: GPL-3.0-or-later

//! `--manifiesto FICHERO` en `cp` y `mv`: un manifiesto de hashes del destino
//! en el formato de `b3sum`/`sha256sum`, con rutas relativas a la carpeta de
//! destino, que se comprueba con `copyza verify --manifiesto FICHERO CARPETA`
//! (o con `b3sum --check` desde esa carpeta).
//!
//! Se construye con las huellas que da el motor: la de `fichero_terminado`
//! (copiados, clonados, en el núcleo y renombrados; la CLI pide
//! `Opciones::calcular_huellas` para que el motor la calcule también donde la
//! verificación no la necesita) y la de `conflicto_resuelto` con idénticos
//! saltados. Solo se hashea el destino de los que llegan sin huella o con otro
//! algoritmo (p. ej. si el motor no pudo leer un renombrado).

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
                huella,
                nombre_final,
                ..
            } => {
                // Con `conservar_ambos`, el idéntico es el nombre alternativo.
                let ruta = nombre_final.as_ref().unwrap_or(destino).ruta();
                let huella = huella.filter(|h| h.algoritmo() == self.algoritmo);
                let entrada = self.ficheros.entry(ruta.to_path_buf()).or_insert(None);
                if huella.is_some() {
                    *entrada = huella;
                }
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
            // Un enlace simbólico idéntico saltado no tiene contenido propio
            // (en el manifiesto saldría lo que apunta): fuera.
            if huella.is_none()
                && std::fs::symlink_metadata(&destino).is_ok_and(|m| m.file_type().is_symlink())
            {
                continue;
            }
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

    use copyza_core::{Resolucion, RutaEvento};

    fn terminado(destino: &Path, accion: Accion, huella: Option<Huella>) -> CuerpoEvento {
        CuerpoEvento::FicheroTerminado {
            ruta: RutaEvento(PathBuf::from("/origen")),
            destino: RutaEvento(destino.to_path_buf()),
            accion,
            tamano: 0,
            huella,
            verificado: false,
        }
    }

    fn identico(
        destino: &Path,
        huella: Option<Huella>,
        nombre_final: Option<&Path>,
    ) -> CuerpoEvento {
        CuerpoEvento::ConflictoResuelto {
            ruta: RutaEvento(PathBuf::from("/origen")),
            destino: RutaEvento(destino.to_path_buf()),
            resolucion: Resolucion::Saltar,
            identicos: true,
            huella,
            nombre_final: nombre_final.map(|p| RutaEvento(p.to_path_buf())),
        }
    }

    fn leer(m: &Path) -> Vec<(String, Huella)> {
        let mut f = std::io::BufReader::new(std::fs::File::open(m).expect("abrir"));
        manifiesto::leer(&mut f, Algoritmo::Blake3)
            .expect("leer")
            .into_iter()
            .map(|e| (String::from_utf8(e.ruta).expect("utf8"), e.huella))
            .collect()
    }

    /// Con las huellas del motor no se lee el destino: aquí los ficheros no
    /// existen y, si se rehashearan, `escribir` fallaría.
    #[test]
    fn usa_las_huellas_del_motor_sin_leer_el_destino() {
        let t = tempfile::tempdir().expect("tmp");
        let raiz = t.path().join("d");
        let h = |s: &[u8]| copyza_hash::hash_bytes(Algoritmo::Blake3, s);
        let mut r = Recolector::nuevo(Algoritmo::Blake3);
        r.anotar(&terminado(
            &raiz.join("copiado"),
            Accion::Flujo,
            Some(h(b"1")),
        ));
        r.anotar(&terminado(
            &raiz.join("clonado"),
            Accion::Clonar,
            Some(h(b"2")),
        ));
        r.anotar(&terminado(
            &raiz.join("renombrado"),
            Accion::Renombrar,
            Some(h(b"3")),
        ));
        r.anotar(&identico(&raiz.join("igual"), Some(h(b"4")), None));
        r.anotar(&identico(
            &raiz.join("foto"),
            Some(h(b"5")),
            Some(&raiz.join("foto (1)")),
        ));
        let m = t.path().join("m.blake3");
        assert_eq!(r.escribir(&raiz, &m), Ok(5));
        assert_eq!(
            leer(&m),
            vec![
                ("clonado".to_owned(), h(b"2")),
                ("copiado".to_owned(), h(b"1")),
                ("foto (1)".to_owned(), h(b"5")),
                ("igual".to_owned(), h(b"4")),
                ("renombrado".to_owned(), h(b"3")),
            ]
        );
    }

    /// Solo se hashean las que faltan o vienen con otro algoritmo.
    #[test]
    fn rehashea_solo_las_que_faltan() {
        let t = tempfile::tempdir().expect("tmp");
        let raiz = t.path().join("d");
        std::fs::create_dir_all(&raiz).expect("crear");
        std::fs::write(raiz.join("sin_huella"), b"contenido").expect("escribir");
        std::fs::write(raiz.join("otro_algoritmo"), b"sha").expect("escribir");
        let mut r = Recolector::nuevo(Algoritmo::Blake3);
        r.anotar(&terminado(&raiz.join("sin_huella"), Accion::EnNucleo, None));
        r.anotar(&terminado(
            &raiz.join("otro_algoritmo"),
            Accion::Flujo,
            Some(copyza_hash::hash_bytes(Algoritmo::Sha256, b"sha")),
        ));
        // Un enlace recreado no entra en el manifiesto.
        r.anotar(&terminado(&raiz.join("enlace"), Accion::CrearEnlace, None));
        let m = t.path().join("m.blake3");
        assert_eq!(r.escribir(&raiz, &m), Ok(2));
        let h = |s: &[u8]| copyza_hash::hash_bytes(Algoritmo::Blake3, s);
        assert_eq!(
            leer(&m),
            vec![
                ("otro_algoritmo".to_owned(), h(b"sha")),
                ("sin_huella".to_owned(), h(b"contenido")),
            ]
        );
    }

    /// Un enlace simbólico idéntico saltado (sin huella) no entra.
    #[cfg(unix)]
    #[test]
    fn enlace_identico_saltado_no_entra() {
        let t = tempfile::tempdir().expect("tmp");
        let raiz = t.path().join("d");
        std::fs::create_dir_all(&raiz).expect("crear");
        std::fs::write(raiz.join("objetivo"), b"x").expect("escribir");
        std::os::unix::fs::symlink("objetivo", raiz.join("enlace")).expect("enlace");
        let mut r = Recolector::nuevo(Algoritmo::Blake3);
        r.anotar(&identico(&raiz.join("enlace"), None, None));
        let m = t.path().join("m.blake3");
        assert_eq!(r.escribir(&raiz, &m), Ok(0));
    }
}
