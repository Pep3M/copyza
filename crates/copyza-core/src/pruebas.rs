// SPDX-License-Identifier: GPL-3.0-or-later

//! Ayudas para los tests de integridad (feature `pruebas`). No entra en el
//! binario publicado.
//!
//! Contenido previsto (paquetes C y E, `docs/diseno/fase1.md` §9):
//! - `SistemaConFallos` y `BackendConFallos`: envuelven la implementación real
//!   y devuelven el error pedido (ENOSPC, EIO, EACCES…) en la operación n-ésima
//!   o en las rutas que casen con un patrón.
//! - [`PuntoDeFallo`]: puntos del ciclo de vida donde el motor puede abortar el
//!   proceso (`std::process::abort`, como un `kill -9`) si la variable de
//!   entorno [`VARIABLE_PUNTO_DE_FALLO`] lo pide.

use serde::{Deserialize, Serialize};

/// Variable de entorno: `COPYZA_PUNTO_DE_FALLO=<punto>:<n>` aborta el proceso
/// la n-ésima vez (desde 1) que se pasa por `<punto>` (nombre en snake_case).
pub const VARIABLE_PUNTO_DE_FALLO: &str = "COPYZA_PUNTO_DE_FALLO";

/// Puntos del ciclo de vida de un fichero y del diario donde simular un corte.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum PuntoDeFallo {
    /// Temporal creado, a medio escribir.
    MitadDeEscritura,
    /// Datos escritos, antes del `fsync`.
    AntesDeSincronizar,
    /// Tras verificar, antes de los metadatos y el renombrado.
    AntesDeRenombrar,
    /// Renombrado, antes del `fsync` de la carpeta.
    TrasRenombrar,
    /// Carpeta sincronizada, antes de confirmar el diario.
    AntesDeConfirmarDiario,
    /// Diario confirmado, antes de borrar el origen (mover).
    AntesDeBorrarOrigen,
    /// Origen borrado, antes de anotarlo.
    TrasBorrarOrigen,
}
