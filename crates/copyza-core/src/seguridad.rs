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

use std::path::{Path, PathBuf};

use copyza_io::{SistemaFicheros, TipoEntrada};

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
    let resto = carpeta.strip_prefix(base).ok()?;
    let mut actual = base.to_path_buf();
    for c in resto.components() {
        actual.push(c);
        match sistema.estado(&actual) {
            Ok(e) if e.tipo == TipoEntrada::Carpeta => {}
            Ok(e) => {
                return Some(NoEsCarpeta {
                    ruta: actual,
                    tipo: e.tipo,
                });
            }
            Err(_) => return None,
        }
    }
    None
}

/// Carpeta madre (vacía si no tiene).
pub(crate) fn madre(p: &Path) -> PathBuf {
    p.parent().map_or_else(PathBuf::new, Path::to_path_buf)
}
