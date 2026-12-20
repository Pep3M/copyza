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

use std::path::{Path, PathBuf};

use redb::TableDefinition;
use serde::{Deserialize, Serialize};

use copyza_hash::Huella;

use crate::{
    Accion, Decision, ErrorCopia, ErrorMotor, EstadoTarea, IdTarea, Operacion, Peticion, RutaEvento,
};

/// Versión del esquema del diario. Un Copyza que encuentre una mayor se niega
/// a abrirlo ([`ErrorMotor::DiarioIncompatible`]).
pub const VERSION_DIARIO: u32 = 1;

#[allow(
    dead_code,
    reason = "esqueleto: las usa la implementación del paquete C"
)]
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

/// Diario abierto. Un solo hilo escribe (el hilo del diario del motor).
pub struct Diario {
    ruta: PathBuf,
    #[allow(
        dead_code,
        reason = "esqueleto: lo usa la implementación del paquete C"
    )]
    bd: redb::Database,
}

impl Diario {
    /// Crea el diario de una tarea nueva. Falla si ya existe.
    pub fn crear(ruta: &Path, id: IdTarea, peticion: &Peticion) -> Result<Self, ErrorMotor> {
        let _ = (ruta, id, peticion);
        Err(ErrorMotor::NoImplementado("Diario::crear"))
    }

    /// Abre un diario existente y comprueba su versión.
    pub fn abrir(ruta: &Path) -> Result<Self, ErrorMotor> {
        let _ = ruta;
        Err(ErrorMotor::NoImplementado("Diario::abrir"))
    }

    /// Fichero del diario.
    pub fn ruta(&self) -> &Path {
        &self.ruta
    }

    /// Petición guardada (para reanudar con las mismas opciones).
    pub fn peticion(&self) -> Result<Peticion, ErrorMotor> {
        Err(ErrorMotor::NoImplementado("Diario::peticion"))
    }

    /// Resumen para listar.
    pub fn resumen(&self) -> Result<ResumenDiario, ErrorMotor> {
        Err(ErrorMotor::NoImplementado("Diario::resumen"))
    }

    /// Anota los registros en **una** transacción con durabilidad inmediata.
    /// Cuando vuelve `Ok`, sobreviven a un corte de corriente.
    pub fn registrar(&self, registros: &[Registro]) -> Result<(), ErrorMotor> {
        let _ = registros;
        Err(ErrorMotor::NoImplementado("Diario::registrar"))
    }

    /// Estado de un fichero; `None` si está pendiente.
    pub fn fichero(&self, clave: &ClaveRuta) -> Result<Option<EstadoFichero>, ErrorMotor> {
        let _ = clave;
        Err(ErrorMotor::NoImplementado("Diario::fichero"))
    }

    /// Errores anotados, en orden.
    pub fn errores(&self) -> Result<Vec<ErrorCopia>, ErrorMotor> {
        Err(ErrorMotor::NoImplementado("Diario::errores"))
    }
}
