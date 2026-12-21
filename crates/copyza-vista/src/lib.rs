// SPDX-License-Identifier: GPL-3.0-or-later

//! Lógica de la interfaz de Copyza que no necesita Slint (fase3 §5.1, capa 1):
//! el plegado de los eventos del motor en un estado, el puente que limita el
//! refresco hacia el hilo de la interfaz, el formato de cifras, el catálogo de
//! textos y los ajustes.
//!
//! Esqueleto creado por el paquete A de la Fase 3; los módulos (`estado`,
//! `puente`, `formato`, `textos`, `grafico`, `restante`, `ajustes`) los escribe
//! el paquete C (fase3 §7.C). No depende de Slint, así que compila en segundos
//! y sus tests corren igual en los seis runners.

/// Versión de Copyza, para el título de la ventana y los informes.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
