// SPDX-License-Identifier: GPL-3.0-or-later

use std::process::Command;

fn copyza(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_copyza"))
        .args(args)
        .output()
        .expect("no se pudo lanzar copyza")
}

#[test]
fn muestra_la_version() {
    let out = copyza(&["--version"]);
    assert!(out.status.success());
    let texto = String::from_utf8_lossy(&out.stdout);
    assert!(texto.starts_with("copyza "), "salida inesperada: {texto}");
}

#[test]
fn orden_desconocida_sale_con_codigo_2() {
    let out = copyza(&["volar"]);
    assert_eq!(out.status.code(), Some(2));
}
