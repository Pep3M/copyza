// SPDX-License-Identifier: GPL-3.0-or-later

//! Red entre equipos: agente remoto, protocolo, transportes, empaquetado,
//! compresión, deduplicación y reanudación.
//!
//! - [`transporte`]: de dónde salen los bytes (proceso hijo o SSH, stdio,
//!   memoria; QUIC en la segunda mitad de la Fase 5).
//! - [`trama`] y [`mensaje`]: el protocolo binario, versionado y con
//!   capacidades negociadas.
//! - [`emisor`] y [`receptor`]: los dos papeles de una transferencia. El
//!   receptor escribe con las garantías de la copia local (temporal,
//!   verificación con BLAKE3, renombrado atómico, diario para reanudar).
//! - [`sesion`]: el saludo y quién hace qué (`copyza cp` y
//!   `copyza agent --servir`).
//!
//! Diseño completo en `docs/diseno/fase5.md`.

mod ajuste;
pub mod cdc;
pub mod codec;
pub mod compresion;
pub mod descubrir;
pub mod diario_red;
pub mod emisor;
pub mod emparejar;
pub mod equipos;
mod error;
pub mod informe;
pub mod mensaje;
pub mod quic;
pub mod receptor;
pub mod rutas;
pub mod sesion;
pub mod trama;
pub mod transporte;

pub use error::ErrorRed;
pub use informe::{Fallo, Informe, Progreso};
pub use sesion::{LadoLocal, Politica, Raiz, cliente, id_transferencia, servir, servir_con};
