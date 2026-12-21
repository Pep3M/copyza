// SPDX-License-Identifier: GPL-3.0-or-later

//! Hash en flujo (BLAKE3, XXH3, SHA-256) y manifiestos.
//!
//! Este crate no sabe nada de ficheros copiados ni de discos: recibe bytes y
//! devuelve huellas. copyza-core alimenta un [`HashEnFlujo`] con cada trozo que
//! entrega el backend de E/S (lectura única) y compara las [`Huella`]s del
//! origen y del destino. Contrato completo en `docs/diseno/fase1.md` (§9.A).

mod error;
mod flujo;
mod huella;
pub mod manifiesto;
mod reparto;

pub use error::ErrorHash;
pub use flujo::{HashEnFlujo, hash_bytes, hash_fichero, hash_lector};
pub use huella::{Algoritmo, Huella};
pub use reparto::UMBRAL_REPARTO;
