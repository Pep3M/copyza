// SPDX-License-Identifier: GPL-3.0-or-later

use std::ffi::{OsStr, OsString};
use std::path::Path;

use serde::{Deserialize, Serialize};

/// Qué hacer cuando el destino existe y **no** es idéntico al origen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Resolucion {
    /// Dejar el conflicto pendiente (evento `conflicto_pendiente`), seguir con
    /// el resto y esperar la [`Decision`] por el mando al final.
    Preguntar,
    /// Por defecto: no tocar el destino.
    #[default]
    Saltar,
    /// Sustituir el destino (renombrado atómico sobre él).
    Reemplazar,
    /// Sustituir solo si el origen tiene fecha de modificación posterior; si
    /// no, saltar.
    ReemplazarSiMasNuevo,
    /// Copiar con otro nombre: `foto (1).jpg`, `foto (2).jpg`…
    ConservarAmbos,
}

/// Política de conflictos de una tarea.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PoliticaConflictos {
    /// Si el destino tiene el mismo tamaño y el mismo hash que el origen, se
    /// salta sin preguntar. Activo por defecto.
    pub saltar_identicos: bool,
    /// Qué hacer si no son idénticos.
    pub si_difieren: Resolucion,
}

impl Default for PoliticaConflictos {
    fn default() -> Self {
        Self {
            saltar_identicos: true,
            si_difieren: Resolucion::Saltar,
        }
    }
}

/// Identificador de un conflicto pendiente dentro de una tarea.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct IdConflicto(pub u64);

/// Respuesta del usuario a un conflicto pendiente.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    /// No tocar el destino.
    Saltar,
    /// Sustituir el destino.
    Reemplazar,
    /// Copiar con otro nombre.
    ConservarAmbos,
    /// Sustituir el destino solo si el origen tiene fecha de modificación
    /// posterior; si no, saltar (como [`Resolucion::ReemplazarSiMasNuevo`]).
    /// Fase 3.
    ReemplazarSiMasNuevo,
}

/// Nombre alternativo para «conservar ambos»: `foto.jpg` → `foto (n).jpg`;
/// `datos` → `datos (n)`; `.bashrc` → `.bashrc (n)`. Para `archivo.tar.gz`
/// solo se separa la última extensión: `archivo.tar (n).gz`.
pub fn nombre_alternativo(nombre: &OsStr, n: u32) -> OsString {
    let p = Path::new(nombre);
    let mut s = OsString::new();
    match (p.file_stem(), p.extension()) {
        (Some(base), Some(ext)) => {
            s.push(base);
            s.push(format!(" ({n})."));
            s.push(ext);
        }
        _ => {
            s.push(nombre);
            s.push(format!(" ({n})"));
        }
    }
    s
}
