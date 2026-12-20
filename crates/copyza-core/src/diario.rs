// SPDX-License-Identifier: GPL-3.0-or-later

//! Diario persistente de una tarea, en un fichero redb propio
//! (`<carpeta_diarios>/<id_tarea>.redb`).
//!
//! Formato y semántica completos en `docs/diseno/fase1.md` (§4). Resumen:
//!
//! | Tabla        | Clave                  | Valor                                   |
//! |--------------|------------------------|-----------------------------------------|
//! | `meta`       | `&str`                 | bytes (versión, id, petición JSON…)     |
//! | `ficheros`   | [`ClaveRuta`] (bytes)  | JSON de [`EstadoFichero`]               |
//! | `carpetas`   | [`ClaveRuta`] (bytes)  | `u8`: 1 creada, 2 metadatos, 3 borrada  |
//! | `errores`    | `u64` (secuencia)      | JSON de [`ErrorCopia`]                  |
//! | `decisiones` | [`ClaveRuta`] o vacía  | JSON de [`Decision`]                    |
//!
//! Regla de oro: un fichero solo se anota como hecho **después** de que su
//! nombre final sea duradero (renombrado + `fsync` de la carpeta). Todo lo que
//! no está anotado se rehace o se compara al reanudar.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use redb::{ReadableDatabase, ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};

use copyza_hash::Huella;

use crate::util::{ahora_ms, huella_desde_texto};
use crate::{
    Accion, Decision, Destino, ErrorCopia, ErrorMotor, EstadoTarea, IdTarea, Opciones, Operacion,
    Peticion, RutaEvento,
};

/// Versión del esquema del diario. Un Copyza que encuentre una mayor se niega
/// a abrirlo ([`ErrorMotor::DiarioIncompatible`]).
pub const VERSION_DIARIO: u32 = 1;

mod tablas {
    use super::TableDefinition;

    /// Claves: `version` (u32 LE), `id_tarea` (8 bytes), `peticion` (JSON),
    /// `estado` (JSON de EstadoTarea), `escaneo_completo` (1 byte),
    /// `creado_ms` y `actualizado_ms` (i64 LE).
    pub const META: TableDefinition<'_, &str, &[u8]> = TableDefinition::new("meta");
    pub const FICHEROS: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new("ficheros");
    pub const CARPETAS: TableDefinition<'_, &[u8], u8> = TableDefinition::new("carpetas");
    pub const ERRORES: TableDefinition<'_, u64, &[u8]> = TableDefinition::new("errores");
    pub const DECISIONES: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new("decisiones");
}

/// Clave de una entrada en el diario: índice del origen (u16 big-endian) +
/// ruta relativa a ese origen en bytes nativos (Unix: bytes del `OsStr`;
/// Windows: unidades UTF-16 en big-endian), con `/` como separador.
///
/// Es estable entre ejecuciones: el mismo fichero tiene la misma clave al
/// volver a escanear, que es lo que hace idempotente la reanudación.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ClaveRuta(Vec<u8>);

impl ClaveRuta {
    /// Clave de `relativa` dentro del origen número `indice_origen`.
    pub fn nueva(indice_origen: u16, relativa: &Path) -> Self {
        let mut v = indice_origen.to_be_bytes().to_vec();
        let mut primero = true;
        for c in relativa.components() {
            if !primero {
                v.push(b'/');
            }
            primero = false;
            v.extend(bytes_componente(c.as_os_str()));
        }
        Self(v)
    }

    /// Bytes de la clave.
    pub fn como_bytes(&self) -> &[u8] {
        &self.0
    }

    /// Índice del origen al que pertenece.
    pub fn indice_origen(&self) -> u16 {
        match self.0.as_slice() {
            [a, b, ..] => u16::from_be_bytes([*a, *b]),
            _ => 0,
        }
    }
}

#[cfg(unix)]
fn bytes_componente(c: &std::ffi::OsStr) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    c.as_bytes().to_vec()
}

#[cfg(windows)]
fn bytes_componente(c: &std::ffi::OsStr) -> Vec<u8> {
    use std::os::windows::ffi::OsStrExt;
    c.encode_wide().flat_map(u16::to_be_bytes).collect()
}

#[cfg(not(any(unix, windows)))]
fn bytes_componente(c: &std::ffi::OsStr) -> Vec<u8> {
    c.to_string_lossy().into_owned().into_bytes()
}

/// Estado de un fichero en el diario. Si no hay registro, está pendiente.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "estado", rename_all = "snake_case")]
pub enum EstadoFichero {
    /// En el destino con su nombre final, duradero y (si tocaba) verificado.
    Hecho {
        /// Acción hecha de verdad.
        accion: Accion,
        /// Tamaño.
        tamano: u64,
        /// Huella del origen, si se calculó.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        huella: Option<Huella>,
        /// Nombre final si no es el del origen («conservar ambos»).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        nombre_final: Option<RutaEvento>,
        /// Al mover entre volúmenes: el origen ya se borró.
        origen_borrado: bool,
    },
    /// Saltado (idéntico o por la política de conflictos). Definitivo.
    Saltado {
        /// `saltar_identico` o `saltar_existente`.
        accion: Accion,
    },
    /// Falló tras agotar los reintentos. Se vuelve a intentar al reanudar.
    Fallido {
        /// Intentos hechos.
        intentos: u32,
    },
}

/// Algo que anotar en el diario. El hilo del diario agrupa varios en una
/// sola transacción duradera.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Registro {
    /// Nuevo estado de un fichero.
    Fichero {
        /// Clave.
        clave: ClaveRuta,
        /// Estado.
        estado: EstadoFichero,
    },
    /// Carpeta creada en el destino.
    CarpetaCreada(ClaveRuta),
    /// Metadatos de la carpeta aplicados (después de todo su contenido).
    CarpetaTerminada(ClaveRuta),
    /// Carpeta de origen borrada (mover).
    CarpetaOrigenBorrada(ClaveRuta),
    /// Error definitivo de un fichero.
    Error(ErrorCopia),
    /// Decisión de conflicto: de un fichero (`Some`) o para todos (`None`).
    Decision {
        /// Fichero, o `None` para todos.
        clave: Option<ClaveRuta>,
        /// Decisión.
        decision: Decision,
    },
    /// Cambio de estado de la tarea.
    Estado(EstadoTarea),
    /// El escáner terminó de listar todos los orígenes.
    EscaneoCompleto,
}

/// Resumen de un diario para listar tareas reanudables.
#[derive(Debug, Clone, PartialEq)]
pub struct ResumenDiario {
    /// Fichero del diario.
    pub ruta: PathBuf,
    /// Tarea.
    pub id_tarea: IdTarea,
    /// Estado guardado. Si es `en_curso`, el proceso murió sin cerrar.
    pub estado: EstadoTarea,
    /// Copiar o mover.
    pub operacion: Operacion,
    /// Orígenes.
    pub origenes: Vec<PathBuf>,
    /// Destino.
    pub destino: PathBuf,
    /// Ficheros anotados como hechos.
    pub ficheros_hechos: u64,
    /// Bytes de esos ficheros.
    pub bytes_hechos: u64,
    /// Creación, ms desde 1970.
    pub creado_ms: i64,
    /// Última escritura, ms desde 1970.
    pub actualizado_ms: i64,
}

/// Diario abierto. Un solo hilo escribe los ficheros (el hilo del diario del
/// motor); los cambios de estado de la tarea los confirma el coordinador al
/// momento (redb serializa las transacciones de escritura, así que es seguro).
pub struct Diario {
    ruta: PathBuf,
    bd: redb::Database,
    siguiente_error: AtomicU64,
}

impl std::fmt::Debug for Diario {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Diario").field("ruta", &self.ruta).finish()
    }
}

fn bd<E: Into<redb::Error>>(e: E) -> ErrorMotor {
    ErrorMotor::Diario(e.into())
}

/// Forma en disco de la petición (§4.1): rutas como [`RutaEvento`], que no
/// pierde bytes no UTF-8.
#[derive(Serialize, Deserialize)]
struct PeticionGuardada {
    operacion: Operacion,
    origenes: Vec<RutaEvento>,
    destino: DestinoGuardado,
    opciones: Opciones,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "tipo", rename_all = "snake_case")]
enum DestinoGuardado {
    Carpeta { ruta: RutaEvento },
    Ruta { ruta: RutaEvento },
}

/// Forma en disco de [`EstadoFichero`]: el mismo JSON, pero con la huella
/// como texto para no depender de `Huella::from_str` (ver
/// `util::huella_desde_texto`).
#[derive(Serialize, Deserialize)]
#[serde(tag = "estado", rename_all = "snake_case")]
enum EstadoDisco {
    Hecho {
        accion: Accion,
        tamano: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        huella: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        nombre_final: Option<RutaEvento>,
        origen_borrado: bool,
    },
    Saltado {
        accion: Accion,
    },
    Fallido {
        intentos: u32,
    },
}

impl From<&EstadoFichero> for EstadoDisco {
    fn from(e: &EstadoFichero) -> Self {
        match e {
            EstadoFichero::Hecho {
                accion,
                tamano,
                huella,
                nombre_final,
                origen_borrado,
            } => Self::Hecho {
                accion: *accion,
                tamano: *tamano,
                huella: huella.map(|h| h.to_string()),
                nombre_final: nombre_final.clone(),
                origen_borrado: *origen_borrado,
            },
            EstadoFichero::Saltado { accion } => Self::Saltado { accion: *accion },
            EstadoFichero::Fallido { intentos } => Self::Fallido {
                intentos: *intentos,
            },
        }
    }
}

impl EstadoDisco {
    fn a_estado(self) -> Result<EstadoFichero, ErrorMotor> {
        Ok(match self {
            Self::Hecho {
                accion,
                tamano,
                huella,
                nombre_final,
                origen_borrado,
            } => EstadoFichero::Hecho {
                accion,
                tamano,
                huella: match huella {
                    Some(t) => Some(huella_desde_texto(&t).ok_or_else(|| {
                        ErrorMotor::Interno(format!("huella mal formada en el diario: {t}"))
                    })?),
                    None => None,
                },
                nombre_final,
                origen_borrado,
            },
            Self::Saltado { accion } => EstadoFichero::Saltado { accion },
            Self::Fallido { intentos } => EstadoFichero::Fallido { intentos },
        })
    }
}

fn leer_estado(bytes: &[u8]) -> Result<EstadoFichero, ErrorMotor> {
    serde_json::from_slice::<EstadoDisco>(bytes)?.a_estado()
}

impl Diario {
    /// Crea el diario de una tarea nueva. Falla si ya existe.
    pub fn crear(ruta: &Path, id: IdTarea, peticion: &Peticion) -> Result<Self, ErrorMotor> {
        if ruta.exists() {
            return Err(ErrorMotor::PeticionInvalida(format!(
                "el diario «{}» ya existe",
                ruta.display()
            )));
        }
        let guardada = PeticionGuardada {
            operacion: peticion.operacion,
            origenes: peticion.origenes.iter().cloned().map(RutaEvento).collect(),
            destino: match &peticion.destino {
                Destino::Carpeta(p) => DestinoGuardado::Carpeta {
                    ruta: RutaEvento(p.clone()),
                },
                Destino::Ruta(p) => DestinoGuardado::Ruta {
                    ruta: RutaEvento(p.clone()),
                },
            },
            opciones: peticion.opciones.clone(),
        };
        let json_peticion = serde_json::to_vec(&guardada)?;
        let json_estado = serde_json::to_vec(&EstadoTarea::EnCurso)?;
        let base = redb::Database::create(ruta).map_err(bd)?;
        let mut tx = base.begin_write().map_err(bd)?;
        tx.set_durability(redb::Durability::Immediate).map_err(bd)?;
        {
            let mut meta = tx.open_table(tablas::META).map_err(bd)?;
            let ahora = ahora_ms().to_le_bytes();
            let filas: [(&str, &[u8]); 7] = [
                ("version", &VERSION_DIARIO.to_le_bytes()),
                ("id_tarea", &id.0.to_le_bytes()),
                ("peticion", &json_peticion),
                ("estado", &json_estado),
                ("escaneo_completo", &[0u8]),
                ("creado_ms", &ahora),
                ("actualizado_ms", &ahora),
            ];
            for (k, v) in filas {
                meta.insert(k, v).map_err(bd)?;
            }
            tx.open_table(tablas::FICHEROS).map_err(bd)?;
            tx.open_table(tablas::CARPETAS).map_err(bd)?;
            tx.open_table(tablas::ERRORES).map_err(bd)?;
            tx.open_table(tablas::DECISIONES).map_err(bd)?;
        }
        tx.commit().map_err(bd)?;
        Ok(Self {
            ruta: ruta.to_path_buf(),
            bd: base,
            siguiente_error: AtomicU64::new(0),
        })
    }

    /// Abre un diario existente y comprueba su versión.
    pub fn abrir(ruta: &Path) -> Result<Self, ErrorMotor> {
        let base = redb::Database::open(ruta).map_err(bd)?;
        let d = Self {
            ruta: ruta.to_path_buf(),
            bd: base,
            siguiente_error: AtomicU64::new(0),
        };
        let version = d
            .meta("version")?
            .and_then(|b| <[u8; 4]>::try_from(b.as_slice()).ok())
            .map(u32::from_le_bytes)
            .ok_or_else(|| ErrorMotor::Interno("el diario no tiene versión".to_owned()))?;
        if version > VERSION_DIARIO {
            return Err(ErrorMotor::DiarioIncompatible {
                encontrada: version,
                soportada: VERSION_DIARIO,
            });
        }
        let siguiente = {
            let tx = d.bd.begin_read().map_err(bd)?;
            let errores = tx.open_table(tablas::ERRORES).map_err(bd)?;
            match errores.last().map_err(bd)? {
                Some((k, _)) => k.value() + 1,
                None => 0,
            }
        };
        d.siguiente_error.store(siguiente, Ordering::Relaxed);
        Ok(d)
    }

    fn meta(&self, clave: &str) -> Result<Option<Vec<u8>>, ErrorMotor> {
        let tx = self.bd.begin_read().map_err(bd)?;
        let t = tx.open_table(tablas::META).map_err(bd)?;
        let v = t.get(clave).map_err(bd)?.map(|v| v.value().to_vec());
        Ok(v)
    }

    fn meta_i64(&self, clave: &str) -> Result<i64, ErrorMotor> {
        Ok(self
            .meta(clave)?
            .and_then(|b| <[u8; 8]>::try_from(b.as_slice()).ok())
            .map(i64::from_le_bytes)
            .unwrap_or(0))
    }

    /// Fichero del diario.
    pub fn ruta(&self) -> &Path {
        &self.ruta
    }

    /// Tarea del diario.
    pub fn id_tarea(&self) -> Result<IdTarea, ErrorMotor> {
        self.meta("id_tarea")?
            .and_then(|b| <[u8; 8]>::try_from(b.as_slice()).ok())
            .map(|b| IdTarea(u64::from_le_bytes(b)))
            .ok_or_else(|| ErrorMotor::Interno("el diario no tiene id de tarea".to_owned()))
    }

    /// Estado guardado de la tarea.
    pub fn estado(&self) -> Result<EstadoTarea, ErrorMotor> {
        let b = self
            .meta("estado")?
            .ok_or_else(|| ErrorMotor::Interno("el diario no tiene estado".to_owned()))?;
        Ok(serde_json::from_slice(&b)?)
    }

    /// Petición guardada (para reanudar con las mismas opciones). La carpeta
    /// de diarios es la de este diario.
    pub fn peticion(&self) -> Result<Peticion, ErrorMotor> {
        let b = self
            .meta("peticion")?
            .ok_or_else(|| ErrorMotor::Interno("el diario no tiene petición".to_owned()))?;
        let g: PeticionGuardada = serde_json::from_slice(&b)?;
        let mut opciones = g.opciones;
        opciones.carpeta_diarios = self.ruta.parent().map(Path::to_path_buf);
        Ok(Peticion {
            operacion: g.operacion,
            origenes: g.origenes.into_iter().map(|r| r.0).collect(),
            destino: match g.destino {
                DestinoGuardado::Carpeta { ruta } => Destino::Carpeta(ruta.0),
                DestinoGuardado::Ruta { ruta } => Destino::Ruta(ruta.0),
            },
            opciones,
        })
    }

    /// Resumen para listar.
    pub fn resumen(&self) -> Result<ResumenDiario, ErrorMotor> {
        let p = self.peticion()?;
        let (mut ficheros_hechos, mut bytes_hechos) = (0, 0);
        {
            let tx = self.bd.begin_read().map_err(bd)?;
            let t = tx.open_table(tablas::FICHEROS).map_err(bd)?;
            for fila in t.iter().map_err(bd)? {
                let (_, v) = fila.map_err(bd)?;
                if let Ok(EstadoFichero::Hecho { tamano, .. }) = leer_estado(v.value()) {
                    ficheros_hechos += 1;
                    bytes_hechos += tamano;
                }
            }
        }
        Ok(ResumenDiario {
            ruta: self.ruta.clone(),
            id_tarea: self.id_tarea()?,
            estado: self.estado()?,
            operacion: p.operacion,
            origenes: p.origenes,
            destino: match p.destino {
                Destino::Carpeta(d) | Destino::Ruta(d) => d,
            },
            ficheros_hechos,
            bytes_hechos,
            creado_ms: self.meta_i64("creado_ms")?,
            actualizado_ms: self.meta_i64("actualizado_ms")?,
        })
    }

    /// Anota los registros en **una** transacción con durabilidad inmediata.
    /// Cuando vuelve `Ok`, sobreviven a un corte de corriente.
    pub fn registrar(&self, registros: &[Registro]) -> Result<(), ErrorMotor> {
        let mut tx = self.bd.begin_write().map_err(bd)?;
        tx.set_durability(redb::Durability::Immediate).map_err(bd)?;
        {
            let mut meta = tx.open_table(tablas::META).map_err(bd)?;
            let mut ficheros = tx.open_table(tablas::FICHEROS).map_err(bd)?;
            let mut carpetas = tx.open_table(tablas::CARPETAS).map_err(bd)?;
            let mut errores = tx.open_table(tablas::ERRORES).map_err(bd)?;
            let mut decisiones = tx.open_table(tablas::DECISIONES).map_err(bd)?;
            for r in registros {
                match r {
                    Registro::Fichero { clave, estado } => {
                        let v = serde_json::to_vec(&EstadoDisco::from(estado))?;
                        ficheros
                            .insert(clave.como_bytes(), v.as_slice())
                            .map_err(bd)?;
                    }
                    Registro::CarpetaCreada(c) => subir_carpeta(&mut carpetas, c, 1)?,
                    Registro::CarpetaTerminada(c) => subir_carpeta(&mut carpetas, c, 2)?,
                    Registro::CarpetaOrigenBorrada(c) => subir_carpeta(&mut carpetas, c, 3)?,
                    Registro::Error(e) => {
                        let v = serde_json::to_vec(e)?;
                        let n = self.siguiente_error.fetch_add(1, Ordering::Relaxed);
                        errores.insert(n, v.as_slice()).map_err(bd)?;
                    }
                    Registro::Decision { clave, decision } => {
                        let v = serde_json::to_vec(decision)?;
                        let k: &[u8] = clave.as_ref().map_or(&[], ClaveRuta::como_bytes);
                        decisiones.insert(k, v.as_slice()).map_err(bd)?;
                    }
                    Registro::Estado(e) => {
                        let v = serde_json::to_vec(e)?;
                        meta.insert("estado", v.as_slice()).map_err(bd)?;
                    }
                    Registro::EscaneoCompleto => {
                        meta.insert("escaneo_completo", [1u8].as_slice())
                            .map_err(bd)?;
                    }
                }
            }
            meta.insert("actualizado_ms", ahora_ms().to_le_bytes().as_slice())
                .map_err(bd)?;
        }
        tx.commit().map_err(bd)?;
        Ok(())
    }

    /// Estado de un fichero; `None` si está pendiente.
    pub fn fichero(&self, clave: &ClaveRuta) -> Result<Option<EstadoFichero>, ErrorMotor> {
        let tx = self.bd.begin_read().map_err(bd)?;
        let t = tx.open_table(tablas::FICHEROS).map_err(bd)?;
        let v = t.get(clave.como_bytes()).map_err(bd)?;
        match v {
            Some(v) => Ok(Some(leer_estado(v.value())?)),
            None => Ok(None),
        }
    }

    /// Ficheros (con su estado) y carpetas creadas anotados del origen número
    /// `indice`.
    pub(crate) fn anotado_de_origen(
        &self,
        indice: u16,
    ) -> Result<AnotadoDeOrigen, ErrorMotor> {
        let prefijo = indice.to_be_bytes();
        let tx = self.bd.begin_read().map_err(bd)?;
        let mut ficheros = Vec::new();
        for fila in tx
            .open_table(tablas::FICHEROS)
            .map_err(bd)?
            .iter()
            .map_err(bd)?
        {
            let (k, v) = fila.map_err(bd)?;
            if k.value().starts_with(&prefijo) {
                ficheros.push((ClaveRuta(k.value().to_vec()), leer_estado(v.value())?));
            }
        }
        let mut carpetas = Vec::new();
        for fila in tx
            .open_table(tablas::CARPETAS)
            .map_err(bd)?
            .iter()
            .map_err(bd)?
        {
            let (k, _) = fila.map_err(bd)?;
            if k.value().starts_with(&prefijo) {
                carpetas.push(ClaveRuta(k.value().to_vec()));
            }
        }
        Ok((ficheros, carpetas))
    }

    /// Errores anotados, en orden.
    pub fn errores(&self) -> Result<Vec<ErrorCopia>, ErrorMotor> {
        let tx = self.bd.begin_read().map_err(bd)?;
        let t = tx.open_table(tablas::ERRORES).map_err(bd)?;
        let mut v = Vec::new();
        for fila in t.iter().map_err(bd)? {
            let (_, e) = fila.map_err(bd)?;
            v.push(serde_json::from_slice(e.value())?);
        }
        Ok(v)
    }

    /// Decisiones de conflictos guardadas: la de «para todos» (si la hay) y
    /// las de cada fichero.
    pub(crate) fn decisiones(
        &self,
    ) -> Result<(Option<Decision>, HashMap<ClaveRuta, Decision>), ErrorMotor> {
        let tx = self.bd.begin_read().map_err(bd)?;
        let t = tx.open_table(tablas::DECISIONES).map_err(bd)?;
        let mut global = None;
        let mut por_clave = HashMap::new();
        for fila in t.iter().map_err(bd)? {
            let (k, v) = fila.map_err(bd)?;
            let d: Decision = serde_json::from_slice(v.value())?;
            if k.value().is_empty() {
                global = Some(d);
            } else {
                por_clave.insert(ClaveRuta(k.value().to_vec()), d);
            }
        }
        Ok((global, por_clave))
    }
}

/// Lo anotado de un origen: sus ficheros con su estado y sus carpetas.
pub(crate) type AnotadoDeOrigen = (Vec<(ClaveRuta, EstadoFichero)>, Vec<ClaveRuta>);

/// Las carpetas solo avanzan de estado (creada → metadatos → origen borrado).
fn subir_carpeta(
    carpetas: &mut redb::Table<'_, &'static [u8], u8>,
    c: &ClaveRuta,
    nuevo: u8,
) -> Result<(), ErrorMotor> {
    let viejo = carpetas
        .get(c.como_bytes())
        .map_err(bd)?
        .map(|v| v.value())
        .unwrap_or(0);
    if nuevo > viejo {
        carpetas.insert(c.como_bytes(), nuevo).map_err(bd)?;
    }
    Ok(())
}
