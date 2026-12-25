// SPDX-License-Identifier: GPL-3.0-or-later

//! `copyza cp … s3://cubo/prefijo` de punta a punta (fase8 §10) contra el
//! S3 falso de copyza-nube (firma y sumas comprobadas), con HOME y XDG_*
//! temporales y las credenciales en el entorno. Y, si la CI lo pide con
//! `COPYZA_PRUEBA_S3`, contra un MinIO de verdad levantado en el runner.

#[path = "../../copyza-nube/tests/comun/mod.rs"]
mod comun;

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

use comun::{CLAVE, REGION, S3Falso, SECRETO};

const EXITO: i32 = 0;
const USO: i32 = 2;
const CON_AVISOS: i32 = 5;

struct Entorno {
    _dir: tempfile::TempDir,
    raiz: PathBuf,
}

impl Entorno {
    fn nuevo() -> Self {
        let dir = tempfile::Builder::new()
            .prefix("f8b-nube-")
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

    fn escribir(&self, rel: &str, datos: &[u8]) {
        let p = self.ruta(rel);
        fs::create_dir_all(p.parent().expect("madre")).expect("carpeta");
        fs::write(p, datos).expect("escribir");
    }

    fn copyza(&self, servidor: &str, clave: &str, secreto: &str, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_copyza"))
            .args(args)
            .env("NO_COLOR", "1")
            .env("HOME", self.raiz.join("casa"))
            .env("USERPROFILE", self.raiz.join("casa"))
            .env("XDG_CONFIG_HOME", self.raiz.join("config"))
            .env("XDG_STATE_HOME", self.raiz.join("estado"))
            .env("APPDATA", self.raiz.join("config"))
            .env("LOCALAPPDATA", self.raiz.join("estado"))
            .env_remove("AWS_PROFILE")
            .env_remove("AWS_SESSION_TOKEN")
            .env_remove("AWS_ENDPOINT_URL_S3")
            .env("AWS_ENDPOINT_URL", servidor)
            .env("AWS_ACCESS_KEY_ID", clave)
            .env("AWS_SECRET_ACCESS_KEY", secreto)
            .env("AWS_REGION", REGION)
            .output()
            .expect("no se pudo lanzar copyza")
    }
}

fn esperar(out: &Output, codigo: i32) {
    assert_eq!(
        out.status.code(),
        Some(codigo),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn datos(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i % 251) as u8).collect()
}

#[test]
fn sube_una_carpeta_y_no_repite_lo_subido() {
    let e = Entorno::nuevo();
    let s3 = S3Falso::nuevo();
    let grande = datos((6 << 20) + 5);
    e.escribir("Fotos/a.jpg", b"jpg");
    e.escribir("Fotos/2026/b.raw", &grande);
    let origen = e.ruta("Fotos").to_string_lossy().into_owned();
    let args = ["cp", "--tam-parte", "5Mi", &origen, "s3://cubo/copias/"];
    let out = e.copyza(&s3.url, CLAVE, SECRETO, &args);
    esperar(&out, EXITO);
    assert_eq!(s3.objeto("cubo/copias/Fotos/a.jpg"), Some(b"jpg".to_vec()));
    assert_eq!(s3.objeto("cubo/copias/Fotos/2026/b.raw"), Some(grande));
    assert_eq!(s3.con(|x| x.partes_subidas), 2);
    let texto = String::from_utf8_lossy(&out.stderr);
    assert!(texto.contains("Subidos y verificados 2"), "{texto}");
    assert!(!texto.contains(SECRETO));

    // Otra vez, en JSON: nada que subir, y el secreto no sale.
    let out = e.copyza(
        &s3.url,
        CLAVE,
        SECRETO,
        &["cp", "--json", &origen, "s3://cubo/copias/"],
    );
    esperar(&out, EXITO);
    let json = String::from_utf8_lossy(&out.stdout);
    let fin: serde_json::Value = json
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).expect("json"))
        .find(|v| v["evento"] == "fin")
        .expect("evento fin");
    assert_eq!(fin["informe"]["ya_estaban"], 2, "{json}");
    assert!(!json.contains(SECRETO));
    assert_eq!(s3.con(|x| x.partes_subidas), 2);
}

#[test]
fn lo_que_existe_se_salta_con_aviso() {
    let e = Entorno::nuevo();
    let s3 = S3Falso::nuevo();
    e.escribir("a.txt", b"nuevo");
    let origen = e.ruta("a.txt").to_string_lossy().into_owned();
    esperar(
        &e.copyza(&s3.url, CLAVE, SECRETO, &["cp", &origen, "s3://cubo/a.txt"]),
        EXITO,
    );
    e.escribir("a.txt", b"otro contenido");
    let out = e.copyza(&s3.url, CLAVE, SECRETO, &["cp", &origen, "s3://cubo/a.txt"]);
    esperar(&out, CON_AVISOS);
    assert_eq!(s3.objeto("cubo/a.txt"), Some(b"nuevo".to_vec()));
    let out = e.copyza(
        &s3.url,
        CLAVE,
        SECRETO,
        &[
            "cp",
            "--si-existe",
            "reemplazar",
            &origen,
            "s3://cubo/a.txt",
        ],
    );
    esperar(&out, EXITO);
    assert_eq!(s3.objeto("cubo/a.txt"), Some(b"otro contenido".to_vec()));
}

#[test]
fn credenciales_malas_fallan_sin_mostrarlas() {
    let e = Entorno::nuevo();
    let s3 = S3Falso::nuevo();
    e.escribir("a", b"a");
    let origen = e.ruta("a").to_string_lossy().into_owned();
    let out = e.copyza(
        &s3.url,
        CLAVE,
        "secreto-equivocado-xyz",
        &["cp", &origen, "s3://cubo/"],
    );
    assert_ne!(out.status.code(), Some(EXITO));
    let todo = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(todo.contains("403"), "{todo}");
    assert!(!todo.contains("secreto-equivocado-xyz"), "{todo}");
    assert_eq!(s3.objeto("cubo/a"), None);
}

#[test]
fn opciones_que_no_valen_en_la_nube() {
    let e = Entorno::nuevo();
    e.escribir("a", b"a");
    let origen = e.ruta("a").to_string_lossy().into_owned();
    for args in [
        vec!["mv", origen.as_str(), "s3://cubo/"],
        vec!["cp", "--simular", origen.as_str(), "s3://cubo/"],
        vec!["cp", "--si-existe", "ambos", origen.as_str(), "s3://cubo/"],
        vec!["cp", origen.as_str(), "s3://"],
    ] {
        esperar(&e.copyza("http://127.0.0.1:9", CLAVE, SECRETO, &args), USO);
    }
}

/// Contra un MinIO de verdad (en la CI de Linux, dentro del runner):
/// `COPYZA_PRUEBA_S3=http://127.0.0.1:9000` con el cubo `copyza-prueba`
/// creado y `COPYZA_PRUEBA_S3_CLAVE`/`COPYZA_PRUEBA_S3_SECRETO`.
#[test]
fn contra_minio_si_la_ci_lo_pide() {
    let Ok(servidor) = std::env::var("COPYZA_PRUEBA_S3") else {
        eprintln!("COPYZA_PRUEBA_S3 sin definir: no se prueba contra MinIO");
        return;
    };
    let clave = std::env::var("COPYZA_PRUEBA_S3_CLAVE").expect("COPYZA_PRUEBA_S3_CLAVE");
    let secreto = std::env::var("COPYZA_PRUEBA_S3_SECRETO").expect("COPYZA_PRUEBA_S3_SECRETO");
    let e = Entorno::nuevo();
    let grande = datos((11 << 20) + 3);
    e.escribir("c/grande.bin", &grande);
    e.escribir("c/sub/ñ y espacios+.txt", b"hola");
    e.escribir("c/vacio", b"");
    let origen = e.ruta("c").to_string_lossy().into_owned();
    let prefijo = format!("s3://copyza-prueba/{}/", std::process::id());
    let out = e.copyza(
        &servidor,
        &clave,
        &secreto,
        &["cp", "--json", "--tam-parte", "5Mi", &origen, &prefijo],
    );
    esperar(&out, EXITO);
    let json = String::from_utf8_lossy(&out.stdout);
    assert!(!json.contains(&secreto));
    let fin: serde_json::Value = json
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .find(|v| v["evento"] == "fin")
        .expect("evento fin");
    assert_eq!(fin["informe"]["subidos"], 3, "{json}");
    // MinIO guarda las sumas: todo verificado con SHA-256.
    assert_eq!(fin["informe"]["sin_suma"], 0, "{json}");
    // Otra vez: nada que subir.
    let out = e.copyza(
        &servidor,
        &clave,
        &secreto,
        &["cp", "--json", &origen, &prefijo],
    );
    esperar(&out, EXITO);
    assert!(String::from_utf8_lossy(&out.stdout).contains("\"ya_estaban\":3"));
    println!("RESULTADO minio: 3 objetos subidos y verificados con SHA-256 (uno por partes)");
}
