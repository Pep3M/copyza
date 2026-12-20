// SPDX-License-Identifier: GPL-3.0-or-later

//! Binario `copyza`: copiar, mover y verificar desde la terminal.

use std::process::ExitCode;

const USO: &str = "\
Uso: copyza <orden> [opciones]

Órdenes (a partir de la Fase 1):
  cp       copiar
  mv       mover
  verify   verificar contra el origen o un manifiesto

Opciones:
  -V, --version   muestra la versión
  -h, --help      muestra esta ayuda";

fn main() -> ExitCode {
    let arg = std::env::args().nth(1);
    match arg.as_deref() {
        Some("-V" | "--version") => {
            println!(
                "copyza {} (eventos v{}, diario v{})",
                env!("CARGO_PKG_VERSION"),
                copyza_core::VERSION_EVENTOS,
                copyza_core::VERSION_DIARIO
            );
            ExitCode::SUCCESS
        }
        Some("-h" | "--help") | None => {
            println!("{USO}");
            ExitCode::SUCCESS
        }
        Some(otro) => {
            eprintln!("copyza: orden desconocida «{otro}»\n\n{USO}");
            ExitCode::from(2)
        }
    }
}
