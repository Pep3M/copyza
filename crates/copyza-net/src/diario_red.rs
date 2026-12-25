// SPDX-License-Identifier: GPL-3.0-or-later

//! Diario del receptor: qué ficheros están terminados y cuánto se ha recibido
//! de los que se quedaron a medias (fase5 §7).
//!
//! Un fichero redb por transferencia, `<estado>/red/<id>.redb`, con `<estado>`
//! la carpeta padre de la de los diarios del motor
//! (`~/.local/state/copyza` en Linux). El identificador lo pone el cliente a
//! partir del origen y el destino, así que relanzar la misma orden encuentra
//! el mismo diario y los mismos temporales.
//!
//! Lo anotado solo ahorra trabajo: si el diario se pierde, se rompe o es de una
//! versión más nueva, se empieza uno vacío y se rehace lo que haga falta (lo
//! terminado se reconoce en el destino por tamaño y hash).

use std::path::{Path, PathBuf};

use redb::{ReadableDatabase, ReadableTable, ReadableTableMetadata, TableDefinition};

use crate::ErrorRed;
use crate::codec::{Escritor, Lector};
use crate::mensaje::LONGITUD_HUELLA;

/// Versión del formato del diario de la red.
pub const VERSION_DIARIO_RED: u32 = 1;

const META: TableDefinition<'_, &str, &[u8]> = TableDefinition::new("meta");
const FICHEROS: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new("ficheros");

/// Lo anotado de un fichero (clave: su ruta en el protocolo).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EstadoRed {
    /// Temporal con los primeros `recibido` bytes escritos y sincronizados.
    Parcial {
        /// Huella del contenido que se está recibiendo.
        huella: [u8; LONGITUD_HUELLA],
        /// Tamaño total.
        tamano: u64,
        /// Bytes ya en el temporal, duraderos.
        recibido: u64,
    },
    /// Terminado con su nombre final.
    Hecho {
        /// Huella del contenido.
        huella: [u8; LONGITUD_HUELLA],
        /// Tamaño.
        tamano: u64,
    },
}

impl EstadoRed {
    fn codificar(&self) -> Vec<u8> {
        let mut e = Escritor::nuevo();
        match self {
            Self::Parcial {
                huella,
                tamano,
                recibido,
            } => {
                e.u8(0).crudo(huella).var(*tamano).var(*recibido);
            }
            Self::Hecho { huella, tamano } => {
                e.u8(1).crudo(huella).var(*tamano);
            }
        }
        e.terminar()
    }

    fn decodificar(v: &[u8]) -> Option<Self> {
        let mut l = Lector::nuevo(v);
        let clase = l.u8().ok()?;
        let mut huella = [0u8; LONGITUD_HUELLA];
        huella.copy_from_slice(l.crudo(LONGITUD_HUELLA).ok()?);
        let tamano = l.var().ok()?;
        match clase {
            0 => Some(Self::Parcial {
                huella,
                tamano,
                recibido: l.var().ok()?,
            }),
            1 => Some(Self::Hecho { huella, tamano }),
            _ => None,
        }
    }
}

/// Carpeta de los diarios de la red por defecto (hermana de la de los
/// diarios del motor).
pub fn carpeta_por_defecto() -> Option<PathBuf> {
    copyza_core::carpeta_diarios_por_defecto().and_then(|d| d.parent().map(|p| p.join("red")))
}

/// El diario abierto.
#[derive(Debug)]
pub struct DiarioRed {
    base: redb::Database,
    ruta: PathBuf,
}

impl DiarioRed {
    /// Abre (o crea) el diario de la transferencia `id` en `carpeta`.
    pub fn abrir(carpeta: &Path, id: u64) -> Result<Self, ErrorRed> {
        std::fs::create_dir_all(carpeta).map_err(|e| {
            ErrorRed::Local(format!(
                "no se pudo crear la carpeta del diario «{}»: {e}",
                carpeta.display()
            ))
        })?;
        let ruta = carpeta.join(format!("{id:016x}.redb"));
        match Self::abrir_ruta(&ruta) {
            Ok(d) => Ok(d),
            // Otro proceso lo tiene abierto (la misma orden lanzada dos
            // veces): no se toca.
            Err(ErrorRed::Local(m)) if m.contains("en uso") => Err(ErrorRed::Local(m)),
            Err(_) => {
                // Roto o de otra versión: se empieza de cero (§7: solo ahorra).
                let _ = std::fs::remove_file(&ruta);
                Self::abrir_ruta(&ruta)
            }
        }
    }

    fn abrir_ruta(ruta: &Path) -> Result<Self, ErrorRed> {
        let base = match redb::Database::create(ruta) {
            Ok(b) => b,
            Err(redb::DatabaseError::DatabaseAlreadyOpen) => {
                return Err(ErrorRed::Local(
                    "el diario de la red está en uso por otra copia".into(),
                ));
            }
            Err(e) => return Err(e.into()),
        };
        let version = {
            let tx = base.begin_read()?;
            match tx.open_table(META) {
                Ok(t) => t
                    .get("version")?
                    .and_then(|v| <[u8; 4]>::try_from(v.value()).ok())
                    .map(u32::from_le_bytes),
                Err(redb::TableError::TableDoesNotExist(_)) => None,
                Err(e) => return Err(e.into()),
            }
        };
        match version {
            Some(VERSION_DIARIO_RED) => {}
            Some(otra) => {
                return Err(ErrorRed::Local(format!(
                    "diario de la red de la versión {otra}"
                )));
            }
            None => {
                let mut tx = base.begin_write()?;
                tx.set_durability(redb::Durability::Immediate)?;
                {
                    let mut meta = tx.open_table(META)?;
                    meta.insert("version", &VERSION_DIARIO_RED.to_le_bytes()[..])?;
                    tx.open_table(FICHEROS)?;
                }
                tx.commit()?;
            }
        }
        Ok(Self {
            base,
            ruta: ruta.to_path_buf(),
        })
    }

    /// Lo anotado de un fichero.
    pub fn consultar(&self, ruta: &[u8]) -> Result<Option<EstadoRed>, ErrorRed> {
        let tx = self.base.begin_read()?;
        let t = tx.open_table(FICHEROS)?;
        Ok(t.get(ruta)?.and_then(|v| EstadoRed::decodificar(v.value())))
    }

    /// `true` si no hay nada anotado (transferencia nueva): quien consulta
    /// se puede ahorrar una lectura por fichero.
    pub fn vacio(&self) -> bool {
        let Ok(tx) = self.base.begin_read() else {
            return false;
        };
        tx.open_table(FICHEROS)
            .ok()
            .and_then(|t| t.len().ok())
            .is_some_and(|n| n == 0)
    }

    /// Anota varios cambios en una sola transacción duradera (`None`
    /// borra la anotación).
    pub fn anotar(&self, cambios: &[(Vec<u8>, Option<EstadoRed>)]) -> Result<(), ErrorRed> {
        if cambios.is_empty() {
            return Ok(());
        }
        let mut tx = self.base.begin_write()?;
        tx.set_durability(redb::Durability::Immediate)?;
        {
            let mut t = tx.open_table(FICHEROS)?;
            for (ruta, estado) in cambios {
                match estado {
                    Some(e) => {
                        t.insert(ruta.as_slice(), e.codificar().as_slice())?;
                    }
                    None => {
                        t.remove(ruta.as_slice())?;
                    }
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Anota lo recibido de un fichero a medias salvo que ya conste algo
    /// más avanzado (hecho, o parcial con más recibido): las anotaciones
    /// del hilo que persiste pueden llegar tarde, detrás de la final.
    pub fn anotar_parcial(&self, ruta: &[u8], estado: &EstadoRed) -> Result<(), ErrorRed> {
        let EstadoRed::Parcial {
            huella, recibido, ..
        } = *estado
        else {
            return self.anotar(&[(ruta.to_vec(), Some(*estado))]);
        };
        let mut tx = self.base.begin_write()?;
        tx.set_durability(redb::Durability::Immediate)?;
        {
            let mut t = tx.open_table(FICHEROS)?;
            let previo = t.get(ruta)?.and_then(|v| EstadoRed::decodificar(v.value()));
            let avanza = match previo {
                Some(EstadoRed::Hecho { huella: h, .. }) => h != huella,
                Some(EstadoRed::Parcial {
                    huella: h,
                    recibido: r,
                    ..
                }) => h != huella || recibido > r,
                None => true,
            };
            if avanza {
                t.insert(ruta, estado.codificar().as_slice())?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Ruta del fichero del diario.
    pub fn ruta(&self) -> &Path {
        &self.ruta
    }

    /// Cierra y borra el diario (transferencia terminada sin errores).
    pub fn borrar(self) -> Result<(), ErrorRed> {
        let ruta = self.ruta.clone();
        drop(self.base);
        std::fs::remove_file(&ruta).map_err(|e| {
            ErrorRed::Local(format!(
                "no se pudo borrar el diario «{}»: {e}",
                ruta.display()
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anotar_y_consultar() {
        let dir = tempfile::tempdir().unwrap();
        let d = DiarioRed::abrir(dir.path(), 7).unwrap();
        let p = EstadoRed::Parcial {
            huella: [1; 32],
            tamano: 10,
            recibido: 4,
        };
        d.anotar(&[(b"a/b".to_vec(), Some(p))]).unwrap();
        assert_eq!(d.consultar(b"a/b").unwrap(), Some(p));
        drop(d);
        let d = DiarioRed::abrir(dir.path(), 7).unwrap();
        assert_eq!(d.consultar(b"a/b").unwrap(), Some(p));
        d.anotar(&[(b"a/b".to_vec(), None)]).unwrap();
        assert_eq!(d.consultar(b"a/b").unwrap(), None);
        let ruta = d.ruta().to_path_buf();
        d.borrar().unwrap();
        assert!(!ruta.exists());
    }

    #[test]
    fn un_diario_roto_se_sustituye() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(format!("{:016x}.redb", 3u64)), b"basura").unwrap();
        let d = DiarioRed::abrir(dir.path(), 3).unwrap();
        assert_eq!(d.consultar(b"x").unwrap(), None);
    }
}
