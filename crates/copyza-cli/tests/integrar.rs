// SPDX-License-Identifier: GPL-3.0-or-later

//! `copyza integrar` (fase4 §7) con un HOME y carpetas XDG temporales: nunca
//! las del usuario.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// La orden con todo el entorno de usuario dentro de `raiz`.
fn copyza(raiz: &Path, args: &[&str]) -> Output {
    let home = raiz.join("home");
    Command::new(env!("CARGO_BIN_EXE_copyza"))
        .arg("integrar")
        .args(args)
        .env("NO_COLOR", "1")
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("XDG_DATA_HOME", home.join(".local/share"))
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_CONFIG_DIRS", raiz.join("etc/xdg"))
        .env("LANG", "es_ES.UTF-8")
        .output()
        .expect("no se pudo lanzar copyza")
}

#[track_caller]
fn codigo(out: &Output, esperado: i32) -> String {
    assert_eq!(
        out.status.code(),
        Some(esperado),
        "--- stdout ---\n{}\n--- stderr ---\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn foto(raiz: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut m = BTreeMap::new();
    let mut pendientes = vec![raiz.to_path_buf()];
    while let Some(d) = pendientes.pop() {
        for e in std::fs::read_dir(&d).expect("leer carpeta") {
            let p = e.expect("entrada").path();
            let rel = p.strip_prefix(raiz).expect("dentro").to_path_buf();
            if p.is_dir() {
                m.insert(rel, None);
                pendientes.push(p);
            } else {
                m.insert(rel, Some(std::fs::read(&p).expect("leer")));
            }
        }
    }
    m
}

/// `$XDG_DATA_HOME`, que en macOS es `~/Library/Application Support`.
const DATOS: &str = if cfg!(target_os = "macos") {
    "home/Library/Application Support"
} else {
    "home/.local/share"
};

const GESTORES: [&str; 12] = [
    "--gestor",
    "escritorio",
    "--gestor",
    "nautilus",
    "--gestor",
    "dolphin",
    "--gestor",
    "thunar",
    "--gestor",
    "nemo",
    "--gestor",
    "finder",
];

#[test]
fn instalar_estado_y_quitar_dejan_todo_como_estaba() {
    let t = tempfile::tempdir().expect("tmp");
    let raiz = t.path();
    std::fs::create_dir_all(raiz.join("home/.config/Thunar")).expect("carpetas");
    std::fs::write(
        raiz.join("home/.config/Thunar/uca.xml"),
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<actions>\n<action>\n\t<name>Mía</name>\n\t<unique-id>1-1</unique-id>\n</action>\n</actions>\n",
    )
    .expect("uca");
    let app = raiz.join("bin/copyza-app");
    std::fs::create_dir_all(app.parent().expect("padre")).expect("bin");
    std::fs::write(&app, "").expect("app falso");
    // Lo que había, sin contar el `copyza-app` falso.
    let antes = foto(&raiz.join("home"));

    let mut args = vec!["instalar", "--app"];
    let app_texto = app.to_str().expect("utf-8");
    args.push(app_texto);
    args.extend(GESTORES);
    let texto = codigo(&copyza(raiz, &args), 0);
    assert!(texto.contains("thunar: instalado"), "{texto}");

    let mut estado = vec!["estado"];
    estado.extend(GESTORES);
    let texto = codigo(&copyza(raiz, &estado), 0);
    for g in [
        "escritorio",
        "nautilus",
        "dolphin",
        "thunar",
        "nemo",
        "finder",
    ] {
        assert!(texto.contains(&format!("{g}: instalado")), "{texto}");
    }
    let desktop = std::fs::read_to_string(raiz.join(DATOS).join("applications/copyza.desktop"))
        .expect("desktop");
    // La ruta, con el escape del formato (en Windows, las `\` dobladas).
    assert!(
        desktop.lines().any(|l| l.starts_with("Exec=")
            && l.contains("copyza-app")
            && l.ends_with(" --nueva -- %F")),
        "{desktop}"
    );

    let mut quitar = vec!["quitar"];
    quitar.extend(GESTORES);
    codigo(&copyza(raiz, &quitar), 0);
    let texto = codigo(&copyza(raiz, &estado), 0);
    assert!(!texto.contains(": instalado"), "{texto}");
    assert_eq!(foto(&raiz.join("home")), antes);
}

#[test]
fn sin_copyza_app_no_se_instala_nada() {
    let t = tempfile::tempdir().expect("tmp");
    let raiz = t.path();
    std::fs::create_dir_all(raiz.join("home")).expect("home");
    let falta = raiz.join("no-existe/copyza-app");
    let texto = codigo(
        &copyza(
            raiz,
            &[
                "instalar",
                "--app",
                falta.to_str().expect("utf-8"),
                "--gestor",
                "nemo",
            ],
        ),
        2,
    );
    assert!(texto.contains("--app"), "{texto}");
    assert!(foto(&raiz.join("home")).is_empty());
}

#[test]
fn un_gestor_desconocido_es_un_error_de_uso() {
    let t = tempfile::tempdir().expect("tmp");
    codigo(&copyza(t.path(), &["estado", "--gestor", "konqueror"]), 2);
}
