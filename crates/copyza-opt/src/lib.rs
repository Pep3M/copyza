// SPDX-License-Identifier: GPL-3.0-or-later

//! Optimizador adaptativo (Fase 6, `docs/diseno/fase6.md`).
//!
//! Todo lo que decide el ritmo de una copia, sin tocar nunca qué se copia:
//!
//! - [`cuello`]: qué limita la copia (la heurística de la Fase 3 sobre el
//!   reparto del tiempo por etapa, más el llenado de los buffers).
//! - [`metricas`]: métricas por etapa cada 250 ms y llenado de los buffers
//!   entre etapas.
//! - [`perfil`]: valores iniciales por tipo de hardware.
//! - [`control`]: bucle de control con histéresis que mueve una palanca cada
//!   vez y la desactiva si no mejora.
//! - [`energia`]: batería y ahorro de energía.
//! - [`decision`]: registro de decisiones con su motivo y su JSON.
//!
//! Funciones y estados puros (el instante llega de fuera): el motor
//! (copyza-core) y la red (copyza-net) ponen los contadores y aplican los
//! cambios.

pub mod control;
pub mod cuello;
pub mod decision;
pub mod energia;
pub mod metricas;
pub mod perfil;

pub use cuello::{FraccionLimitante, HISTERESIS, Histeresis, Limitante, Reparto};
pub use decision::{Decision, IdPalanca, Motivo, RegistroDecisiones};
pub use energia::EstadoEnergia;
