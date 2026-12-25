// SPDX-License-Identifier: GPL-3.0-or-later

//! `copyza programar` de punta a punta (fase8 §7), con HOME, XDG_* y
//! APPDATA temporales, `COPYZA_PROGRAMADOR=ninguno` (se guarda sin tocar el
//! programador del sistema) y sin notificaciones.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const EXITO: i32 = 0;
const USO: i32 = 2;
const FALLIDA: i32 = 4;
const CON_AVISOS: i32 = 5;

struct Entorno {
    _dir: tempfile::TempDir,
    raiz: PathBuf,
}

impl Entorno {
    fn nuevo() -> Self {
        let dir = tempfile::Builder::new()
            .prefix("f8b-")
            .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
            .expect("temporal");
        let raiz = dir.path().to_path_buf();
        for c in ["casa", "config", "estado", "datos"] {
            fs::create_dir_all(raiz.join(c)).expect("carpeta");
        }
        Self { _dir: dir, raiz }
    }

    fn ruta(&self, rel: &str) -> PathBuf {
        self.raiz.join("datos").join(rel)
    }

    fn s(&self, rel: &str) -> String {
        self.ruta(rel).to_string_lossy().into_owned()
    }

    fn escribir(&self, rel: &str, datos: &[u8]) {
        let p = self.ruta(rel);
        fs::create_dir_all(p.parent().expect("madre")).expect("carpeta");
        fs::write(p, datos).expect("escribir");
    }

    fn copyza(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_copyza"))
            .args(args)
            .env("NO_COLOR", "1")
            .env("COPYZA_PROGRAMADOR", "ninguno")
            .env("COPYZA_SIN_NOTIFICACIONES", "1")
            .env("HOME", self.raiz.join("casa"))
            .env("USERPROFILE", self.raiz.join("casa"))
            .env("XDG_CONFIG_HOME", self.raiz.join("config"))
            .env("XDG_STATE_HOME", self.raiz.join("estado"))
            .env("APPDATA", self.raiz.join("config"))
            .env("LOCALAPPDATA", self.raiz.join("estado"))
            .output()
            .expect("no se pudo lanzar copyza")
    }

    /// Las tareas guardadas, en JSON.
    fn tareas(&self) -> Vec<serde_json::Value> {
        let out = self.copyza(&["programar", "lista", "--json"]);
        esperar(&out, EXITO);
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(|l| serde_json::from_str(l).expect("json"))
            .collect()
    }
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

fn id_de(out: &Output) -> String {
    let e = err(out);
    let i = e.find("Programada ").expect("id") + "Programada ".len();
    e[i..i + 8].to_owned()
}

#[test]
fn copia_programada_se_guarda_y_se_ejecuta() {
    let e = Entorno::nuevo();
    e.escribir("Fotos/a.jpg", b"aaaa");
    e.escribir("Fotos/sub/b.jpg", b"bbbbbbbb");
    fs::create_dir_all(e.ruta("usb")).unwrap();
    let out = e.copyza(&[
        "programar",
        "añadir",
        "--hora",
        "03:30",
        "--dias",
        "lun,vie",
        "cp",
        "--si-existe",
        "mas-nuevo",
        &e.s("Fotos"),
        &format!("{}/", e.s("usb")),
    ]);
    esperar(&out, EXITO);
    let id = id_de(&out);
    let tareas = e.tareas();
    assert_eq!(tareas.len(), 1);
    let t = &tareas[0];
    assert_eq!(t["id"], id.as_str());
    assert_eq!(t["horario"]["tipo"], "semanal");
    assert_eq!(t["trabajo"]["tipo"], "copia");
    assert_eq!(t["registro"], "ninguno");
    assert_eq!(
        t["trabajo"]["opciones"],
        serde_json::json!(["--si-existe", "mas-nuevo"])
    );
    // Rutas absolutas.
    assert!(Path::new(t["trabajo"]["origenes"][0].as_str().unwrap()).is_absolute());

    let out = e.copyza(&["programar", "ejecutar", &id[..4]]);
    esperar(&out, EXITO);
    assert_eq!(
        fs::read(e.ruta("usb/Fotos/sub/b.jpg")).unwrap(),
        b"bbbbbbbb"
    );
    let t = &e.tareas()[0];
    assert_eq!(t["ultima"]["resultado"], "completada");
    // Y en el historial de la CLI, como cualquier copia.
    let out = e.copyza(&["historial", "--json"]);
    esperar(&out, EXITO);
    assert!(String::from_utf8_lossy(&out.stdout).contains("Fotos"));

    let out = e.copyza(&["programar", "quitar", &id]);
    esperar(&out, EXITO);
    assert!(e.tareas().is_empty());
    esperar(&e.copyza(&["programar", "quitar", &id]), USO);
}

#[test]
fn opciones_que_no_se_programan() {
    let e = Entorno::nuevo();
    e.escribir("o/a", b"a");
    fs::create_dir_all(e.ruta("d")).unwrap();
    for args in [
        vec!["--hora", "03:00", "cp", "--simular", &e.s("o"), &e.s("d")],
        vec![
            "--hora",
            "03:00",
            "cp",
            "--opcion-que-no-existe",
            &e.s("o"),
            &e.s("d"),
        ],
        vec!["--hora", "03:00", "mv", &e.s("o"), &e.s("d")],
        vec![
            "--hora",
            "03:00",
            "--confirmar-borrados",
            "cp",
            &e.s("o"),
            &e.s("d"),
        ],
        vec![
            "--hora",
            "03:00",
            "espejo",
            "--aplicar",
            &e.s("o"),
            &e.s("d"),
        ],
        vec![
            "--hora",
            "03:00",
            "espejo",
            "--borrado-masivo",
            &e.s("o"),
            &e.s("d"),
        ],
        vec!["--hora", "25:00", "cp", &e.s("o"), &e.s("d")],
        vec!["cp", &e.s("o"), &e.s("d")],
        vec!["--hora", "03:00", "cp", &e.s("o"), &e.s("no/existe/d")],
    ] {
        let mut v = vec!["programar", "añadir"];
        v.extend(args.iter().copied());
        let out = e.copyza(&v);
        esperar(&out, USO);
    }
    assert!(e.tareas().is_empty());
}

#[test]
fn espejo_programado_sin_confirmar_no_borra() {
    let e = Entorno::nuevo();
    e.escribir("o/a", b"nuevo");
    e.escribir("o/b", b"b");
    e.escribir("o/c", b"c");
    e.escribir("d/a", b"viejo");
    e.escribir("d/b", b"b");
    e.escribir("d/c", b"c");
    e.escribir("d/sobra", b"me quedo");
    let out = e.copyza(&[
        "programar",
        "añadir",
        "--cada-horas",
        "6",
        "espejo",
        "--comparar",
        &e.s("o"),
        &e.s("d"),
    ]);
    esperar(&out, EXITO);
    assert!(err(&out).contains("no borrará nada"), "{}", err(&out));
    let id = id_de(&out);
    assert_eq!(e.tareas()[0]["trabajo"]["borrados"]["modo"], "no");
    let out = e.copyza(&["programar", "ejecutar", &id]);
    esperar(&out, CON_AVISOS);
    assert_eq!(fs::read(e.ruta("d/a")).unwrap(), b"nuevo");
    assert_eq!(fs::read(e.ruta("d/sobra")).unwrap(), b"me quedo");
    assert!(!e.ruta("d/.copyza-cuarentena").exists());
    assert_eq!(e.tareas()[0]["ultima"]["resultado"], "con_avisos");
}

#[test]
fn espejo_programado_confirmado_borra_a_la_cuarentena_pero_nunca_en_masa() {
    let e = Entorno::nuevo();
    for n in ["a", "b", "c", "d"] {
        e.escribir(&format!("o/{n}"), n.as_bytes());
        e.escribir(&format!("d/{n}"), n.as_bytes());
    }
    e.escribir("d/sobra", b"x");
    let out = e.copyza(&[
        "programar",
        "añadir",
        "--hora",
        "01:00",
        "--confirmar-borrados",
        "espejo",
        &e.s("o"),
        &e.s("d"),
    ]);
    esperar(&out, EXITO);
    // La vista previa con la lista de borrados.
    assert!(err(&out).contains("sobra"), "{}", err(&out));
    let id = id_de(&out);
    assert_eq!(e.tareas()[0]["trabajo"]["borrados"]["modo"], "confirmados");
    assert_eq!(e.tareas()[0]["trabajo"]["borrados"]["vistos"], 1);

    let out = e.copyza(&["programar", "ejecutar", &id]);
    esperar(&out, EXITO);
    assert!(!e.ruta("d/sobra").exists());
    assert!(e.ruta("d/.copyza-cuarentena").is_dir());

    // El origen pierde casi todo (¿medio desmontado?): no se hace nada.
    for n in ["b", "c", "d"] {
        fs::remove_file(e.ruta(&format!("o/{n}"))).unwrap();
    }
    fs::write(e.ruta("o/a"), b"cambiado").unwrap();
    let out = e.copyza(&["programar", "ejecutar", &id]);
    esperar(&out, FALLIDA);
    assert!(err(&out).contains("50 %"), "{}", err(&out));
    for n in ["b", "c", "d"] {
        assert!(e.ruta(&format!("d/{n}")).exists());
    }
    // Ni siquiera las actualizaciones.
    assert_eq!(fs::read(e.ruta("d/a")).unwrap(), b"a");
    assert_eq!(e.tareas()[0]["ultima"]["resultado"], "no_ejecutada");

    // Origen vacío: tampoco.
    fs::remove_file(e.ruta("o/a")).unwrap();
    let out = e.copyza(&["programar", "ejecutar", &id]);
    esperar(&out, FALLIDA);
    assert!(e.ruta("d/a").exists());
}

#[test]
fn espejo_masivo_no_se_programa_con_borrados() {
    let e = Entorno::nuevo();
    e.escribir("o/a", b"a");
    for n in ["a", "b", "c", "d"] {
        e.escribir(&format!("d/{n}"), n.as_bytes());
    }
    let out = e.copyza(&[
        "programar",
        "añadir",
        "--hora",
        "01:00",
        "--confirmar-borrados",
        "espejo",
        &e.s("o"),
        &e.s("d"),
    ]);
    esperar(&out, USO);
    assert!(e.tareas().is_empty());
}

#[test]
fn destino_desaparecido_no_se_copia() {
    let e = Entorno::nuevo();
    e.escribir("o/a", b"a");
    fs::create_dir_all(e.ruta("usb/copias")).unwrap();
    let out = e.copyza(&[
        "programar",
        "añadir",
        "--hora",
        "01:00",
        "cp",
        &e.s("o"),
        &e.s("usb/copias"),
    ]);
    esperar(&out, EXITO);
    let id = id_de(&out);
    // El disco se desconecta: ni la carpeta ni su madre.
    fs::remove_dir_all(e.ruta("usb")).unwrap();
    let out = e.copyza(&["programar", "ejecutar", &id]);
    esperar(&out, FALLIDA);
    assert!(err(&out).contains("no está disponible"), "{}", err(&out));
    assert!(!e.ruta("usb").exists());
    assert_eq!(e.tareas()[0]["ultima"]["resultado"], "no_ejecutada");
}

#[test]
fn sin_tareas() {
    let e = Entorno::nuevo();
    let out = e.copyza(&["programar"]);
    esperar(&out, EXITO);
    assert!(String::from_utf8_lossy(&out.stdout).contains("No hay copias programadas"));
    esperar(&e.copyza(&["programar", "ejecutar", "abcd"]), USO);
}
