// SPDX-License-Identifier: GPL-3.0-or-later

//! Lo que Copyza sabe de sí mismo al publicarse (Fase 7,
//! `docs/diseno/fase7.md`):
//!
//! - [`version`]: versiones con el orden de SemVer (`0.9.0-beta.1` <
//!   `0.9.0` < `1.0.0`).
//! - [`sistema`]: los datos del sistema que van en un informe de fallo, sin
//!   nada personal, y la dirección de la plantilla de GitHub.
//! - [`actualizar`]: actualizaciones **opcionales** y firmadas: un JSON
//!   firmado con minisign en GitHub Releases, que se verifica con la clave
//!   pública incrustada, y la descarga verificada por su SHA-256.
//!
//! Sin interfaz ni red propia: la descarga va por `curl`, el del sistema, y
//! la seguridad no depende del transporte sino de la firma.

pub mod actualizar;
pub mod sistema;
pub mod version;

pub use version::Version;

/// Versión de esta compilación (la del workspace).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Repositorio del proyecto, para las direcciones de descarga e informes.
pub const REPOSITORIO: &str = "https://github.com/Pep3M/copyza";
