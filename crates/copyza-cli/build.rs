// SPDX-License-Identifier: GPL-3.0-or-later

//! Icono y VERSIONINFO de copyza.exe en Windows (ventana-windows); en Linux y
//! macOS no hace nada.

include!("../../empaquetado/windows/recursos.rs");

fn main() {
    incrustar_recursos("Copyza (línea de órdenes)", "copyza.exe");
}
