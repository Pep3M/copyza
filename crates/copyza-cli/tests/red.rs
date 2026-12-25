// SPDX-License-Identifier: GPL-3.0-or-later

//! Copias entre equipos con el agente de verdad: `copyza cp --agente-local`
//! lanza `copyza agent --servir` como proceso hijo y le habla por tuberías,
//! igual que por SSH pero sin SSH. El host de la ruta se ignora.
//!
//! HOME, XDG_STATE_HOME y LOCALAPPDATA apuntan a un temporal: el diario de la
//! red del agente no toca las carpetas del usuario.

#![allow(clippy::unwrap_used)] // Ayudantes de test fuera de `#[test]`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn texto(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

#[track_caller]
fn esperar_codigo(out: &Output, esperado: i32) {
    assert_eq!(
        out.status.code().unwrap_or(-1),
        esperado,
        "código inesperado\n--- stdout ---\n{}\n--- stderr ---\n{}",
        texto(&out.stdout),
        texto(&out.stderr)
    );
}

struct Entorno {
    _dir: tempfile::TempDir,
    raiz: PathBuf,
}

impl Entorno {
    fn nuevo() -> Self {
        let dir = tempfile::Builder::new()
            .prefix("red-")
            .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
            .unwrap();
        let raiz = dir.path().to_path_buf();
        Self { _dir: dir, raiz }
    }

    fn ruta(&self, rel: &str) -> PathBuf {
        self.raiz.join(rel)
    }

    fn escribir(&self, rel: &str, datos: &[u8]) {
        let p = self.ruta(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, datos).unwrap();
    }

    fn orden(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_copyza"));
        let casa = self.ruta("casa");
        fs::create_dir_all(&casa).unwrap();
        c.env("NO_COLOR", "1")
            .env("HOME", &casa)
            .env("XDG_STATE_HOME", casa.join("estado"))
            .env("LOCALAPPDATA", casa.join("local"))
            .env_remove("COPYZA_RED_CORTE");
        c
    }

    fn copyza(&self, args: &[&str]) -> Output {
        self.orden().args(args).output().unwrap()
    }

    /// `equipo:<ruta absoluta>`.
    fn remota(&self, rel: &str) -> String {
        format!("equipo:{}", self.ruta(rel).display())
    }
}

fn ruido(n: usize, semilla: u64) -> Vec<u8> {
    let mut x = semilla | 1;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        })
        .collect()
}

fn ficheros(raiz: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut v = Vec::new();
    let mut pila = vec![raiz.to_path_buf()];
    while let Some(c) = pila.pop() {
        for e in fs::read_dir(&c).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                pila.push(p);
            } else {
                v.push((
                    p.strip_prefix(raiz).unwrap().to_path_buf(),
                    fs::read(&p).unwrap(),
                ));
            }
        }
    }
    v.sort();
    v
}

fn origen_tipico(e: &Entorno) {
    for i in 0..30 {
        e.escribir(
            &format!("Fotos/a{}/f{i}.txt", i % 3),
            &ruido(1000 + i * 31, i as u64),
        );
    }
    e.escribir("Fotos/grande.bin", &ruido(3 << 20, 5));
    e.escribir("Fotos/vacio", b"");
}

#[test]
fn copia_a_otro_equipo_por_el_agente() {
    let e = Entorno::nuevo();
    origen_tipico(&e);
    let origen = e.ruta("Fotos");
    let destino = format!("{}/", e.remota("copias"));
    let out = e.copyza(&["cp", "--agente-local", origen.to_str().unwrap(), &destino]);
    esperar_codigo(&out, 0);
    assert_eq!(ficheros(&origen), ficheros(&e.ruta("copias/Fotos")));
    assert!(
        texto(&out.stderr).contains("32 ficheros"),
        "{}",
        texto(&out.stderr)
    );

    // Otra vez: no viaja nada.
    let out = e.copyza(&["cp", "--agente-local", origen.to_str().unwrap(), &destino]);
    esperar_codigo(&out, 0);
    assert!(
        texto(&out.stderr).contains("ya estaban: 32"),
        "{}",
        texto(&out.stderr)
    );
}

#[test]
fn copia_desde_otro_equipo() {
    let e = Entorno::nuevo();
    origen_tipico(&e);
    let destino = e.ruta("aqui");
    let out = e.copyza(&[
        "cp",
        "--agente-local",
        &e.remota("Fotos"),
        &format!("{}/", destino.display()),
    ]);
    esperar_codigo(&out, 0);
    assert_eq!(ficheros(&e.ruta("Fotos")), ficheros(&e.ruta("aqui/Fotos")));
}

#[test]
fn un_fichero_como_destino() {
    let e = Entorno::nuevo();
    e.escribir("uno.txt", b"hola");
    let out = e.copyza(&[
        "cp",
        "--agente-local",
        e.ruta("uno.txt").to_str().unwrap(),
        &e.remota("otro.txt"),
    ]);
    esperar_codigo(&out, 0);
    assert_eq!(fs::read(e.ruta("otro.txt")).unwrap(), b"hola");
}

#[test]
fn corte_de_la_conexion_y_reanudacion() {
    let e = Entorno::nuevo();
    e.escribir("Datos/grande.bin", &ruido(16 << 20, 3));
    for i in 0..20 {
        e.escribir(&format!("Datos/p{i}"), &ruido(500, i));
    }
    let origen = e.ruta("Datos");
    let destino = format!("{}/", e.remota("copias"));
    let out = e
        .orden()
        .env("COPYZA_RED_CORTE", (9u64 << 20).to_string())
        .args([
            "cp",
            "--agente-local",
            "--compresion",
            "no",
            origen.to_str().unwrap(),
            &destino,
        ])
        .output()
        .unwrap();
    esperar_codigo(&out, 4);
    assert!(
        texto(&out.stderr).contains("vuelve a lanzar la misma orden"),
        "{}",
        texto(&out.stderr)
    );
    // Nada a medias con su nombre final.
    assert!(!e.ruta("copias/Datos/grande.bin").exists());

    let out = e.copyza(&[
        "cp",
        "--agente-local",
        "--compresion",
        "no",
        origen.to_str().unwrap(),
        &destino,
    ]);
    esperar_codigo(&out, 0);
    assert!(
        texto(&out.stderr).contains("no reenviado (recibido antes del corte)"),
        "{}",
        texto(&out.stderr)
    );
    assert_eq!(ficheros(&origen), ficheros(&e.ruta("copias/Datos")));
}

#[test]
fn opciones_no_disponibles_y_agente_a_mano() {
    let e = Entorno::nuevo();
    e.escribir("a.txt", b"x");
    let out = e.copyza(&[
        "cp",
        "--simular",
        e.ruta("a.txt").to_str().unwrap(),
        &e.remota("b"),
    ]);
    esperar_codigo(&out, 2);
    let out = e.copyza(&["mv", e.ruta("a.txt").to_str().unwrap(), &e.remota("b")]);
    esperar_codigo(&out, 2);
    let out = e.copyza(&["agent"]);
    esperar_codigo(&out, 2);
}

#[test]
fn un_ssh_que_no_existe() {
    let e = Entorno::nuevo();
    e.escribir("a.txt", b"x");
    let out = e.copyza(&[
        "cp",
        "--ssh",
        "programa-que-no-existe-copyza",
        e.ruta("a.txt").to_str().unwrap(),
        &e.remota("b"),
    ]);
    esperar_codigo(&out, 4);
    assert!(
        texto(&out.stderr).contains("no se pudo lanzar"),
        "{}",
        texto(&out.stderr)
    );
}
