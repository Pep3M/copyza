// SPDX-License-Identifier: GPL-3.0-or-later

//! Interfaz gráfica de Copyza (`copyza-app`).
//!
//! Todo vive en la biblioteca del crate (para que los tests sin pantalla usen
//! la misma ventana); aquí solo se llama a [`copyza_app::ejecutar`], que es la
//! única que puede conceder el permiso de las acciones peligrosas (suspender,
//! apagar, expulsar; fase3 §5.1).

use std::process::ExitCode;

fn main() -> ExitCode {
    copyza_app::ejecutar()
}
