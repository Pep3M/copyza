// SPDX-License-Identifier: GPL-3.0-or-later

//! El binario solo se lanza con opciones que salen antes de iniciar Slint
//! (fase3 §5.2): nunca con ventana.

use std::process::Command;

fn copyza_app(args: &[&str]) -> std::process::Output {
    match Command::new(env!("CARGO_BIN_EXE_copyza-app"))
        .args(args)
        .output()
    {
        Ok(s) => s,
        Err(e) => panic!("no se pudo lanzar copyza-app: {e}"),
    }
}

#[test]
fn version() {
    let s = copyza_app(&["--version"]);
    assert!(s.status.success());
    let texto = String::from_utf8_lossy(&s.stdout);
    assert!(texto.starts_with("copyza-app "), "{texto}");
}

#[test]
fn ayuda() {
    let s = copyza_app(&["--ayuda"]);
    assert!(s.status.success());
    assert!(String::from_utf8_lossy(&s.stdout).contains("--salir-tras-primer-fotograma"));
}

#[test]
fn opcion_desconocida_sale_con_error_sin_abrir_ventana() {
    let s = copyza_app(&["--no-existe"]);
    assert_eq!(s.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&s.stderr).contains("opción desconocida"));
}
