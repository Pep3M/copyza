// SPDX-License-Identifier: GPL-3.0-or-later

//! Defensas en profundidad contra enlaces en mitad de una ruta (§6.3 de
//! `docs/diseno/fase1.md`).
//!
//! El motor nunca escribe, renombra ni borra **a través** de un enlace
//! simbólico (ni de una unión o punto de montaje de Windows) que esté en un
//! componente intermedio de la ruta. Un enlace así puede apuntar a una carpeta
//! ajena o al propio origen: escribir allí sobrescribe datos que no son de la
//! tarea y, al mover, el origen se compararía consigo mismo y se borraría.
//!
//! La comprobación es un `lstat` (en Windows, abrir con
//! `FILE_FLAG_OPEN_REPARSE_POINT`) de cada carpeta entre una base de confianza
//! (la carpeta de destino que dio el usuario, o la madre de la raíz de un
//! origen) y la carpeta donde se va a actuar. Las carpetas por encima de la
//! base no se miran: el usuario puede tener enlaces legítimos en su ruta
//! (`/home` → `/var/home`).
//!
//! En el destino, cada carpeta se recorre entera una sola vez y se recuerda
//! su identidad (volumen e inodo) en [`CarpetasComprobadas`]: las siguientes
//! comprobaciones de esa carpeta son un único `lstat` que tiene que dar la
//! misma carpeta. Si un componente intermedio pasa a ser un enlace, la ruta
//! lleva a otra carpeta (otra identidad) y se vuelve a recorrer entera. Ver
//! «Comprobaciones de enlaces» en `docs/investigacion/07-camino-por-fichero.md`.
//!
//! Para renombrar el temporal, la identidad recordada basta sin ese `lstat`:
//! el verificador renombra sobre un descriptor de la carpeta cuya identidad
//! se comprueba al abrirlo ([`CarpetasComprobadas::recordada`] y
//! `SistemaFicheros::renombrar_en_carpeta`). Ver «Renombrar por descriptor de
//! carpeta» en la misma investigación.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use copyza_io::{EstadoEntrada, IdentidadCarpeta, SistemaFicheros, TipoEntrada};

use crate::{ErrorCopia, Etapa, TipoError};

/// Una carpeta de una ruta que existe pero no es una carpeta de verdad.
#[derive(Debug, Clone)]
pub(crate) struct NoEsCarpeta {
    pub ruta: PathBuf,
    pub tipo: TipoEntrada,
}

impl NoEsCarpeta {
    /// Error del fichero `origen` (que iba a `destino`) por esta carpeta.
    pub(crate) fn error(
        &self,
        etapa: Etapa,
        origen: PathBuf,
        destino: Option<PathBuf>,
    ) -> ErrorCopia {
        let que = match self.tipo {
            TipoEntrada::Enlace => "un enlace simbólico (o una unión)",
            TipoEntrada::Fichero => "un fichero",
            TipoEntrada::Especial => "un fichero especial",
            TipoEntrada::Carpeta => "una carpeta",
        };
        ErrorCopia::nuevo(
            etapa,
            TipoError::YaExiste,
            origen,
            destino,
            format!(
                "«{}» es {que}, no una carpeta: no se escribe ni se borra nada a través de él",
                self.ruta.display()
            ),
            1,
        )
    }
}

/// Primera carpeta de `carpeta` (incluida), por debajo de `base` (excluida),
/// que existe y no es una carpeta de verdad. `None` si todas lo son, si alguna
/// aún no existe (no hay nada que seguir: la operación fallará sola) o si
/// `carpeta` no está dentro de `base`.
pub(crate) fn primera_no_carpeta(
    sistema: &dyn SistemaFicheros,
    base: &Path,
    carpeta: &Path,
) -> Option<NoEsCarpeta> {
    recorrer(sistema, base, carpeta).err()
}

/// Identidad de una entrada, si es una carpeta y el sistema da un
/// identificador (no todos lo dan: entonces no se recuerda).
fn identidad(e: &EstadoEntrada) -> Option<IdentidadCarpeta> {
    (e.tipo == TipoEntrada::Carpeta && e.id_fichero != 0).then_some(IdentidadCarpeta {
        volumen: e.volumen,
        id_fichero: e.id_fichero,
    })
}

/// Recorre con `lstat` cada componente de `carpeta` por debajo de `base`.
/// `Err` con la primera que no es una carpeta de verdad; `Ok` con la
/// identidad de `carpeta` si se comprobaron todos sus componentes y existen
/// (`Ok(None)` si alguno no existe, si `carpeta` es `base` o si no está
/// dentro de ella).
fn recorrer(
    sistema: &dyn SistemaFicheros,
    base: &Path,
    carpeta: &Path,
) -> Result<Option<IdentidadCarpeta>, NoEsCarpeta> {
    let Ok(resto) = carpeta.strip_prefix(base) else {
        return Ok(None);
    };
    let mut actual = base.to_path_buf();
    let mut ultima = None;
    for c in resto.components() {
        actual.push(c);
        match sistema.estado(&actual) {
            Ok(e) if e.tipo == TipoEntrada::Carpeta => ultima = Some(e),
            Ok(e) => {
                return Err(NoEsCarpeta {
                    ruta: actual,
                    tipo: e.tipo,
                });
            }
            Err(_) => return Ok(None),
        }
    }
    Ok(ultima.as_ref().and_then(identidad))
}

/// Carpetas que se recuerdan como mucho. Los ficheros llegan agrupados por
/// carpeta, así que basta con pocas; al llenarse se olvidan todas.
const CARPETAS_RECORDADAS: usize = 4096;

/// Carpetas del destino ya recorridas enteras (sin enlaces entre la base y
/// ellas) con la identidad que tenían, compartidas por todos los hilos de la
/// tarea.
///
/// Comprobar una carpeta recordada cuesta un `lstat` de su ruta completa en
/// lugar de uno por componente: si da una carpeta con la misma identidad, la
/// ruta sigue llevando a la carpeta que se recorrió (si alguien cambió un
/// componente intermedio por un enlace a otra parte, la ruta resuelve a otra
/// carpeta y la identidad no coincide). Si no coincide, se olvida y se
/// recorre otra vez entera, que es lo que decide.
#[derive(Default)]
pub(crate) struct CarpetasComprobadas {
    carpetas: RwLock<HashMap<PathBuf, IdentidadCarpeta>>,
}

impl CarpetasComprobadas {
    /// Lo mismo que [`primera_no_carpeta`], con la carpeta recordada si se
    /// puede.
    pub(crate) fn primera_no_carpeta(
        &self,
        sistema: &dyn SistemaFicheros,
        base: &Path,
        carpeta: &Path,
    ) -> Option<NoEsCarpeta> {
        if let Some(id) = self.recordada(carpeta) {
            if sistema
                .estado(carpeta)
                .is_ok_and(|e| identidad(&e) == Some(id))
            {
                return None;
            }
            self.escribir().remove(carpeta);
        }
        match recorrer(sistema, base, carpeta) {
            Err(x) => Some(x),
            // También con un solo componente (recorrer cuesta lo mismo que
            // comprobarla recordada): el renombrado por descriptor necesita
            // su identidad.
            Ok(Some(id)) => {
                let mut carpetas = self.escribir();
                if carpetas.len() >= CARPETAS_RECORDADAS {
                    carpetas.clear();
                }
                carpetas.insert(carpeta.to_path_buf(), id);
                None
            }
            Ok(None) => None,
        }
    }

    /// Identidad con la que se recuerda `carpeta` (recorrida entera sin
    /// enlaces), sin mirar el sistema de ficheros. Solo sirve para actuar
    /// sobre un descriptor de la carpeta cuya identidad se compruebe igual
    /// (`SistemaFicheros::renombrar_en_carpeta`); para actuar por ruta hay
    /// que usar [`Self::primera_no_carpeta`].
    pub(crate) fn recordada(&self, carpeta: &Path) -> Option<IdentidadCarpeta> {
        self.carpetas
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(carpeta)
            .copied()
    }

    fn escribir(&self) -> std::sync::RwLockWriteGuard<'_, HashMap<PathBuf, IdentidadCarpeta>> {
        self.carpetas
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Carpeta madre (vacía si no tiene).
pub(crate) fn madre(p: &Path) -> PathBuf {
    p.parent().map_or_else(PathBuf::new, Path::to_path_buf)
}

#[cfg(all(test, unix))]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use copyza_io::{
        EntradaCarpeta, ErrorIo, InfoVolumen, InformeMetadatos, OpcionesMetadatos, Reemplazo,
        SistemaNativo,
    };

    use super::*;

    /// El sistema nativo, contando los `lstat`.
    #[derive(Default)]
    struct Contador {
        sistema: SistemaNativo,
        estados: AtomicUsize,
    }

    impl Contador {
        fn estados(&self) -> usize {
            self.estados.swap(0, Ordering::Relaxed)
        }
    }

    impl SistemaFicheros for Contador {
        fn estado(&self, ruta: &Path) -> Result<EstadoEntrada, ErrorIo> {
            self.estados.fetch_add(1, Ordering::Relaxed);
            self.sistema.estado(ruta)
        }
        fn listar(&self, c: &Path) -> Result<Vec<EntradaCarpeta>, ErrorIo> {
            self.sistema.listar(c)
        }
        fn volumen(&self, r: &Path) -> Result<InfoVolumen, ErrorIo> {
            self.sistema.volumen(r)
        }
        fn crear_carpeta(&self, r: &Path) -> Result<(), ErrorIo> {
            self.sistema.crear_carpeta(r)
        }
        fn leer_enlace(&self, r: &Path) -> Result<PathBuf, ErrorIo> {
            self.sistema.leer_enlace(r)
        }
        fn crear_enlace(&self, o: &Path, r: &Path, c: bool) -> Result<(), ErrorIo> {
            self.sistema.crear_enlace(o, r, c)
        }
        fn renombrar(&self, de: &Path, a: &Path, r: Reemplazo) -> Result<(), ErrorIo> {
            self.sistema.renombrar(de, a, r)
        }
        fn borrar_fichero(&self, r: &Path) -> Result<(), ErrorIo> {
            self.sistema.borrar_fichero(r)
        }
        fn borrar_carpeta_vacia(&self, r: &Path) -> Result<(), ErrorIo> {
            self.sistema.borrar_carpeta_vacia(r)
        }
        fn sincronizar_carpeta(&self, c: &Path) -> Result<(), ErrorIo> {
            self.sistema.sincronizar_carpeta(c)
        }
        fn copiar_metadatos(
            &self,
            o: &Path,
            d: &Path,
            op: &OpcionesMetadatos,
        ) -> Result<InformeMetadatos, ErrorIo> {
            self.sistema.copiar_metadatos(o, d, op)
        }
    }

    /// Destino `base` con `base/a/b/c` y una carpeta ajena `x/b/c` igual de
    /// honda.
    fn arbol() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let t = tempfile::tempdir().expect("tmp");
        let base = t.path().join("base");
        fs::create_dir_all(base.join("a/b/c")).expect("a/b/c");
        fs::create_dir_all(t.path().join("x/b/c")).expect("x/b/c");
        let c = base.join("a/b/c");
        (t, base, c)
    }

    /// La primera vez se recorre cada componente; después, un solo `lstat`.
    #[test]
    fn una_carpeta_recordada_cuesta_un_lstat() {
        let (_t, base, c) = arbol();
        let s = Contador::default();
        let cc = CarpetasComprobadas::default();
        assert!(cc.primera_no_carpeta(&s, &base, &c).is_none());
        assert_eq!(s.estados(), 3);
        for _ in 0..5 {
            assert!(cc.primera_no_carpeta(&s, &base, &c).is_none());
            assert_eq!(s.estados(), 1);
        }
    }

    /// Un componente intermedio de una carpeta ya recordada pasa a ser un
    /// enlace a otra parte: se detecta como si no se hubiera recordado.
    #[test]
    fn un_enlace_intermedio_que_aparece_despues_se_detecta() {
        let (t, base, c) = arbol();
        let s = Contador::default();
        let cc = CarpetasComprobadas::default();
        assert!(cc.primera_no_carpeta(&s, &base, &c).is_none());
        fs::rename(base.join("a"), t.path().join("a-vieja")).expect("mover a");
        symlink(t.path().join("x"), base.join("a")).expect("enlace");
        let x = cc
            .primera_no_carpeta(&s, &base, &c)
            .expect("enlace detectado");
        assert_eq!(x.ruta, base.join("a"));
        assert_eq!(x.tipo, TipoEntrada::Enlace);
        // Y sigue detectándose (no se recordó nada malo).
        assert!(cc.primera_no_carpeta(&s, &base, &c).is_some());
    }

    /// La propia carpeta recordada pasa a ser un enlace (aunque apunte a una
    /// carpeta): se detecta.
    #[test]
    fn la_carpeta_recordada_cambiada_por_un_enlace_se_detecta() {
        let (t, base, c) = arbol();
        let s = Contador::default();
        let cc = CarpetasComprobadas::default();
        assert!(cc.primera_no_carpeta(&s, &base, &c).is_none());
        fs::rename(&c, t.path().join("c-vieja")).expect("mover c");
        symlink(t.path().join("x/b/c"), &c).expect("enlace");
        let x = cc
            .primera_no_carpeta(&s, &base, &c)
            .expect("enlace detectado");
        assert_eq!(x.ruta, c);
        assert_eq!(x.tipo, TipoEntrada::Enlace);
    }

    /// Si la carpeta se cambia por otra (otra identidad), se recorre otra vez
    /// entera y se recuerda la nueva.
    #[test]
    fn una_carpeta_cambiada_se_vuelve_a_recorrer() {
        let (_t, base, c) = arbol();
        let s = Contador::default();
        let cc = CarpetasComprobadas::default();
        assert!(cc.primera_no_carpeta(&s, &base, &c).is_none());
        fs::rename(&c, base.join("a/b/c-vieja")).expect("mover c");
        fs::create_dir(&c).expect("c nueva");
        s.estados();
        assert!(cc.primera_no_carpeta(&s, &base, &c).is_none());
        assert_eq!(
            s.estados(),
            1 + 3,
            "un lstat que no coincide y el recorrido"
        );
        assert!(cc.primera_no_carpeta(&s, &base, &c).is_none());
        assert_eq!(s.estados(), 1);
    }

    /// Lo que no existe no se recuerda: si después aparece un fichero en su
    /// sitio, se detecta.
    #[test]
    fn lo_que_no_existe_no_se_recuerda() {
        let (_t, base, c) = arbol();
        let s = Contador::default();
        let cc = CarpetasComprobadas::default();
        let falta = c.join("d/e");
        assert!(cc.primera_no_carpeta(&s, &base, &falta).is_none());
        fs::create_dir(c.join("d")).expect("d");
        fs::write(c.join("d/e"), b"fichero").expect("e");
        let x = cc.primera_no_carpeta(&s, &base, &falta).expect("fichero");
        assert_eq!(x.tipo, TipoEntrada::Fichero);
    }
}
