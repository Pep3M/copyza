// SPDX-License-Identifier: GPL-3.0-or-later

//! Fase 8 de punta a punta: `copyza manifiesto`, `verificar` con sobrantes,
//! `reparar`, `espejo` y `cp --rescate` (`docs/diseno/fase8.md`). Los
//! diarios van siempre a `--diarios` del temporal.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const EXITO: i32 = 0;
const CON_ERRORES: i32 = 1;
const USO: i32 = 2;
const CON_AVISOS: i32 = 5;

fn copyza(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_copyza"))
        .args(args)
        .env("NO_COLOR", "1")
        .output()
        .expect("no se pudo lanzar copyza")
}

#[track_caller]
fn esperar(out: &Output, codigo: i32) {
    assert_eq!(
        out.status.code(),
        Some(codigo),
        "--- stdout ---\n{}\n--- stderr ---\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn err(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

struct Entorno {
    _dir: tempfile::TempDir,
    raiz: PathBuf,
}

impl Entorno {
    fn nuevo() -> Self {
        let dir = tempfile::Builder::new()
            .prefix("f8-")
            .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
            .expect("temporal");
        let raiz = dir.path().to_path_buf();
        Self { _dir: dir, raiz }
    }
    fn ruta(&self, rel: &str) -> PathBuf {
        self.raiz.join(rel)
    }
    fn s(&self, rel: &str) -> String {
        self.ruta(rel).to_string_lossy().into_owned()
    }
    fn escribir(&self, rel: &str, datos: &[u8]) {
        let p = self.ruta(rel);
        fs::create_dir_all(p.parent().expect("madre")).expect("carpeta");
        fs::write(p, datos).expect("escribir");
    }
}

fn datos(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i * 31 % 251) as u8).collect()
}

#[test]
fn manifiesto_verificar_con_sobrantes_y_reparar() {
    let e = Entorno::nuevo();
    e.escribir("c/a.bin", &datos(200_000));
    e.escribir("c/sub/b.txt", b"hola");
    let m = e.s("m.blake3");
    let out = copyza(&["manifiesto", &e.s("c"), "-o", &m, "--recuperacion", "10"]);
    esperar(&out, EXITO);
    assert!(Path::new(&format!("{m}.copyza-rec")).exists());

    // Verificar (alias en español) sin cambios: bien.
    esperar(
        &copyza(&["verificar", "--manifiesto", &m, &e.s("c")]),
        EXITO,
    );
    // Un fichero de más: aviso.
    e.escribir("c/nuevo", b"x");
    let out = copyza(&["verificar", "--manifiesto", &m, &e.s("c")]);
    esperar(&out, CON_AVISOS);
    assert!(err(&out).contains("nuevo"), "{}", err(&out));
    let out = copyza(&["verify", "--json", "--manifiesto", &m, &e.s("c")]);
    let ultima = String::from_utf8_lossy(&out.stdout)
        .lines()
        .last()
        .unwrap_or_default()
        .to_owned();
    let v: serde_json::Value = serde_json::from_str(&ultima).expect("json");
    assert_eq!(v["tipo"], "sobrantes");
    assert_eq!(v["ficheros"].as_array().map(Vec::len), Some(1));

    // Corromper y reparar.
    let a = e.ruta("c/a.bin");
    let mut d = fs::read(&a).expect("leer");
    for b in &mut d[1000..1100] {
        *b ^= 0xff;
    }
    fs::write(&a, &d).expect("escribir");
    esperar(
        &copyza(&["verificar", "--manifiesto", &m, &e.s("c")]),
        CON_ERRORES,
    );
    let out = copyza(&["reparar", "--comprobar", &e.s("c"), "--manifiesto", &m]);
    esperar(&out, CON_ERRORES);
    assert!(err(&out).contains("reparable"), "{}", err(&out));
    esperar(&copyza(&["reparar", &e.s("c"), "--manifiesto", &m]), EXITO);
    assert_eq!(fs::read(&a).expect("leer"), datos(200_000));
    esperar(
        &copyza(&["verificar", "--manifiesto", &m, &e.s("c")]),
        CON_AVISOS,
    );
}

#[test]
fn manifiesto_sha256_por_extension_compatible_con_sha256sum() {
    let e = Entorno::nuevo();
    e.escribir("c/abc", b"abc");
    let m = e.s("sumas.sha256");
    esperar(&copyza(&["manifiesto", &e.s("c"), "-o", &m]), EXITO);
    assert_eq!(
        fs::read_to_string(&m).expect("leer"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  abc\n"
    );
}

#[test]
fn verificar_rechaza_un_manifiesto_con_rutas_fuera() {
    let e = Entorno::nuevo();
    e.escribir("c/a", b"a");
    e.escribir("fuera", b"secreto");
    let h = copyza_hash::hash_bytes(copyza_hash::Algoritmo::Blake3, b"secreto").a_hex();
    e.escribir("m.blake3", format!("{h}  ../fuera\n").as_bytes());
    let out = copyza(&["verificar", "--manifiesto", &e.s("m.blake3"), &e.s("c")]);
    assert_ne!(out.status.code(), Some(EXITO));
    assert!(err(&out).contains("peligrosa"), "{}", err(&out));
}

#[test]
fn espejo_vista_previa_por_defecto_y_confirmaciones() {
    let e = Entorno::nuevo();
    e.escribir("o/a", b"a");
    e.escribir("o/nuevo", b"n");
    e.escribir("d/a", b"a");
    e.escribir("d/sobra", b"s");
    let (o, d, j) = (e.s("o"), e.s("d"), e.s("diarios"));

    // Vista previa: no cambia nada.
    let out = copyza(&["espejo", &o, &d]);
    esperar(&out, EXITO);
    assert!(err(&out).contains("sobra"), "{}", err(&out));
    assert!(e.ruta("d/sobra").exists() && !e.ruta("d/nuevo").exists());

    // Aplicar sin confirmar los borrados: no se hace nada.
    let out = copyza(&["espejo", "--aplicar", "--diarios", &j, &o, &d]);
    esperar(&out, USO);
    assert!(err(&out).contains("--confirmar-borrados"), "{}", err(&out));
    assert!(!e.ruta("d/nuevo").exists());

    // --confirmar-borrados sin --aplicar es un error de uso.
    esperar(&copyza(&["espejo", "--confirmar-borrados", &o, &d]), USO);

    // Sin borrar.
    esperar(
        &copyza(&[
            "espejo",
            "--aplicar",
            "--sin-borrar",
            "--diarios",
            &j,
            &o,
            &d,
        ]),
        EXITO,
    );
    assert!(e.ruta("d/nuevo").exists() && e.ruta("d/sobra").exists());

    // Con confirmación: «sobra» va a la cuarentena.
    let out = copyza(&[
        "espejo",
        "--aplicar",
        "--confirmar-borrados",
        "--diarios",
        &j,
        &o,
        &d,
    ]);
    esperar(&out, EXITO);
    assert!(!e.ruta("d/sobra").exists());
    let q = e.ruta("d/.copyza-cuarentena");
    let fecha = fs::read_dir(&q)
        .expect("cuarentena")
        .next()
        .expect("una")
        .expect("entrada")
        .path();
    assert_eq!(fs::read(fecha.join("sobra")).expect("leer"), b"s");
}

#[test]
fn espejo_con_el_origen_vacio_o_inexistente_no_hace_nada() {
    let e = Entorno::nuevo();
    e.escribir("d/valioso", b"v");
    fs::create_dir_all(e.ruta("o")).expect("o");
    for o in [e.s("o"), e.s("no-existe")] {
        let out = copyza(&[
            "espejo",
            "--aplicar",
            "--confirmar-borrados",
            "--borrado-masivo",
            "--diarios",
            &e.s("diarios"),
            &o,
            &e.s("d"),
        ]);
        esperar(&out, USO);
        assert!(e.ruta("d/valioso").exists());
    }
}

#[test]
fn espejo_masivo_pide_mas_confirmacion() {
    let e = Entorno::nuevo();
    e.escribir("o/a", b"a");
    for i in 0..4 {
        e.escribir(&format!("d/x{i}"), b"x");
    }
    let (o, d, j) = (e.s("o"), e.s("d"), e.s("diarios"));
    let out = copyza(&[
        "espejo",
        "--aplicar",
        "--confirmar-borrados",
        "--diarios",
        &j,
        &o,
        &d,
    ]);
    esperar(&out, USO);
    assert!(err(&out).contains("--borrado-masivo"), "{}", err(&out));
    assert_eq!(fs::read_dir(e.ruta("d")).expect("d").count(), 4);
    esperar(
        &copyza(&[
            "espejo",
            "--aplicar",
            "--confirmar-borrados",
            "--borrado-masivo",
            "--diarios",
            &j,
            &o,
            &d,
        ]),
        EXITO,
    );
    assert!(e.ruta("d/a").exists() && !e.ruta("d/x0").exists());
}

#[test]
fn cp_rescate_copia_lo_legible_y_no_sobrescribe() {
    let e = Entorno::nuevo();
    e.escribir("o/a.bin", &datos(100_000));
    e.escribir("o/sub/b", b"b");
    e.escribir("d/o/sub/b", b"anterior");
    let out = copyza(&["cp", "--rescate", &e.s("o"), &format!("{}/", e.s("d"))]);
    // «b» ya existía: no se rescata (código 1) y no se toca.
    esperar(&out, CON_ERRORES);
    assert_eq!(fs::read(e.ruta("d/o/a.bin")).expect("a"), datos(100_000));
    assert_eq!(fs::read(e.ruta("d/o/sub/b")).expect("b"), b"anterior");
    let mapa = fs::read_to_string(e.ruta("d/copyza-rescate.mapa")).expect("mapa");
    assert!(mapa.contains("0x00000000  0x000186A0  +"), "{mapa}");

    // Con mv no vale.
    esperar(&copyza(&["mv", "--rescate", &e.s("o"), &e.s("otro")]), USO);
    assert!(e.ruta("o/a.bin").exists());
}
