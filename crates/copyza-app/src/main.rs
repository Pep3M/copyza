// SPDX-License-Identifier: GPL-3.0-or-later

//! Interfaz gráfica de Copyza (`copyza-app`).
//!
//! Todo vive en la biblioteca del crate (para que los tests sin pantalla usen
//! la misma ventana); aquí solo se llama a [`copyza_app::ejecutar`], que es la
//! única que puede conceder el permiso de las acciones peligrosas (suspender,
//! apagar, expulsar; fase3 §5.1).

// Sin consola en Windows (fase4 §3.1): los menús del Explorador lanzan
// `copyza-app` y no debe abrirse una ventana de consola con él. Solo en
// release: en debug (tests y desarrollo) se sigue viendo la salida.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::process::ExitCode;

fn main() -> ExitCode {
    copyza_app::ejecutar()
}
