// SPDX-License-Identifier: GPL-3.0-or-later

//! Equipos emparejados con el binario de verdad: dos «equipos» en este
//! (cada uno con su HOME y su XDG_CONFIG_HOME temporales), emparejados por
//! 127.0.0.1 y una copia por QUIC contra `copyza agent --escuchar`. Sin
//! mDNS (`COPYZA_SIN_MDNS=1`) y sin abrir puertos fuera de 127.0.0.1.

#![allow(clippy::unwrap_used)] // Ayudantes de test fuera de `#[test]`.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Output, Stdio};

fn texto(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// Un proceso que se mata al soltarlo (aunque el test falle).
struct Hijo(Child);

impl Drop for Hijo {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Equipo {
    _dir: tempfile::TempDir,
    raiz: PathBuf,
    nombre: &'static str,
}

impl Equipo {
    fn nuevo(nombre: &'static str) -> Self {
        let dir = tempfile::Builder::new()
            .prefix("equipo-")
            .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
            .unwrap();
        let raiz = dir.path().to_path_buf();
        let e = Self {
            _dir: dir,
            raiz,
            nombre,
        };
        // El nombre, para no depender del del sistema.
        let config = e.config();
        fs::create_dir_all(&config).unwrap();
        fs::write(
            config.join("equipos.json"),
            format!("{{\"nombre\": \"{nombre}\"}}"),
        )
        .unwrap();
        e
    }

    fn ruta(&self, rel: &str) -> PathBuf {
        self.raiz.join(rel)
    }

    /// La carpeta de configuración de Copyza con este HOME (la de
    /// `copyza_net::equipos::carpeta_config`).
    fn config(&self) -> PathBuf {
        if cfg!(windows) {
            self.ruta("casa/appdata/Copyza")
        } else if cfg!(target_os = "macos") {
            self.ruta("casa/Library/Application Support/Copyza")
        } else {
            self.ruta("casa/config/copyza")
        }
    }

    fn orden(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_copyza"));
        let casa = self.ruta("casa");
        fs::create_dir_all(&casa).unwrap();
        c.env("NO_COLOR", "1")
            .env("HOME", &casa)
            .env("XDG_CONFIG_HOME", casa.join("config"))
            .env("XDG_STATE_HOME", casa.join("estado"))
            .env("APPDATA", casa.join("appdata"))
            .env("LOCALAPPDATA", casa.join("local"))
            .env("COPYZA_SIN_MDNS", "1")
            .env_remove("COPYZA_RED_CORTE");
        c
    }

    fn copyza(&self, args: &[&str]) -> Output {
        self.orden().args(args).output().unwrap()
    }

    fn lanzar(&self, args: &[&str]) -> (Hijo, BufReader<ChildStdout>) {
        let mut h = self
            .orden()
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let out = BufReader::new(h.stdout.take().unwrap());
        (Hijo(h), out)
    }

    fn equipos_json(&self) -> serde_json::Value {
        serde_json::from_slice(&fs::read(self.config().join("equipos.json")).unwrap()).unwrap()
    }
}

fn linea_json(r: &mut impl BufRead) -> serde_json::Value {
    let mut l = String::new();
    r.read_line(&mut l).unwrap();
    serde_json::from_str(&l).unwrap_or_else(|_| panic!("no es JSON: {l:?}"))
}

/// Empareja `a` (espera) con `b` (inicia); cada uno contesta lo que diga.
fn emparejar(
    a: &Equipo,
    b: &Equipo,
    si_a: bool,
    si_b: bool,
) -> (serde_json::Value, serde_json::Value) {
    let (mut ha, mut oa) = a.lanzar(&[
        "equipos",
        "emparejar",
        "--esperar",
        "--maquina",
        "--direccion",
        "127.0.0.1",
        "--puerto",
        "0",
    ]);
    let esperando = linea_json(&mut oa);
    assert_eq!(esperando["evento"], "esperando", "{esperando}");
    let dir = esperando["direccion"].as_str().unwrap().to_owned();
    let (mut hb, mut ob) = b.lanzar(&["equipos", "emparejar", &dir, "--maquina"]);
    let ca = linea_json(&mut oa);
    let cb = linea_json(&mut ob);
    assert_eq!(ca["evento"], "codigo");
    assert_eq!(cb["evento"], "codigo");
    assert_eq!(
        ca["codigo"], cb["codigo"],
        "los dos enseñan el mismo código"
    );
    assert_eq!(ca["nombre"], b.nombre);
    assert_eq!(cb["nombre"], a.nombre);
    let si = |s: bool| if s { "s\n" } else { "n\n" };
    hb.0.stdin
        .as_mut()
        .unwrap()
        .write_all(si(si_b).as_bytes())
        .unwrap();
    ha.0.stdin
        .as_mut()
        .unwrap()
        .write_all(si(si_a).as_bytes())
        .unwrap();
    let fa = linea_json(&mut oa);
    let fb = linea_json(&mut ob);
    let _ = ha.0.wait();
    let _ = hb.0.wait();
    (fa, fb)
}

fn agente(a: &Equipo, compartida: &Path) -> (Hijo, String) {
    fs::create_dir_all(compartida).unwrap();
    let (h, mut out) = a.lanzar(&[
        "agent",
        "--escuchar",
        "0",
        "--direccion",
        "127.0.0.1",
        "--carpeta",
        compartida.to_str().unwrap(),
    ]);
    let mut l = String::new();
    out.read_line(&mut l).unwrap();
    let dir = l
        .trim()
        .strip_prefix("copyza agent: escuchando en ")
        .unwrap_or_else(|| panic!("{l:?}"))
        .to_owned();
    (h, dir)
}

#[test]
fn emparejar_y_copiar_por_quic() {
    let a = Equipo::nuevo("sobremesa");
    let b = Equipo::nuevo("portatil");
    let (fa, fb) = emparejar(&a, &b, true, true);
    assert_eq!(fa["evento"], "emparejado", "{fa}");
    assert_eq!(fb["evento"], "emparejado", "{fb}");
    assert_eq!(a.equipos_json()["equipos"][0]["nombre"], "portatil");
    assert_eq!(b.equipos_json()["equipos"][0]["nombre"], "sobremesa");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let m = fs::metadata(a.config().join("identidad"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(m & 0o777, 0o600);
    }

    // b copia a a por QUIC, y luego trae de vuelta.
    let compartida = a.ruta("Compartida");
    let (_agente, dir) = agente(&a, &compartida);
    for i in 0..20 {
        let p = b.ruta(&format!("Fotos/f{i}.txt"));
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, format!("foto {i}").repeat(100 + i)).unwrap();
    }
    let destino = format!("copyza://sobremesa@{dir}/");
    let out = b.copyza(&["cp", b.ruta("Fotos").to_str().unwrap(), &destino]);
    assert!(out.status.success(), "{}", texto(&out.stderr));
    for i in 0..20 {
        assert_eq!(
            fs::read_to_string(compartida.join(format!("Fotos/f{i}.txt"))).unwrap(),
            format!("foto {i}").repeat(100 + i)
        );
    }
    let origen = format!("copyza://sobremesa@{dir}/Compartida/Fotos");
    let vuelta = b.ruta("vuelta");
    let out = b.copyza(&["cp", &origen, vuelta.to_str().unwrap()]);
    assert!(out.status.success(), "{}", texto(&out.stderr));
    assert_eq!(
        fs::read_to_string(vuelta.join("f3.txt")).unwrap(),
        "foto 3".repeat(103)
    );

    // Fuera de la carpeta compartida: no.
    let out = b.copyza(&[
        "cp",
        &format!("copyza://sobremesa@{dir}/Compartida/../casa"),
        b.ruta("robado").to_str().unwrap(),
    ]);
    assert!(!out.status.success());
    assert!(!b.ruta("robado").exists());

    // Un tercero sin emparejar: rechazado.
    let c = Equipo::nuevo("intruso");
    let out = c.copyza(&["equipos", "lista"]);
    assert!(out.status.success());
    let out = c.copyza(&["cp", b.ruta("Fotos").to_str().unwrap(), &destino]);
    assert!(!out.status.success());
    assert!(
        texto(&out.stderr).contains("no es un equipo emparejado"),
        "{}",
        texto(&out.stderr)
    );
    // Aunque copie el equipos.json de b (la huella de a), su clave no es la
    // de b: el agente lo rechaza en el saludo.
    fs::copy(
        b.config().join("equipos.json"),
        c.config().join("equipos.json"),
    )
    .unwrap();
    let out = c.copyza(&["cp", c.ruta("casa").to_str().unwrap(), &destino]);
    assert!(!out.status.success());
    assert!(
        texto(&out.stderr).contains("rechazó"),
        "{}",
        texto(&out.stderr)
    );

    // Olvidado en a: b ya no entra (sin reiniciar el agente).
    let out = a.copyza(&["equipos", "olvidar", "portatil"]);
    assert!(out.status.success(), "{}", texto(&out.stderr));
    let out = b.copyza(&["cp", b.ruta("Fotos").to_str().unwrap(), &destino]);
    assert!(!out.status.success());
}

#[test]
fn sin_confirmar_no_se_empareja() {
    let a = Equipo::nuevo("uno");
    let b = Equipo::nuevo("dos");
    let (fa, fb) = emparejar(&a, &b, true, false);
    assert_eq!(fa["evento"], "error", "{fa}");
    assert_eq!(fb["evento"], "error", "{fb}");
    assert!(
        a.equipos_json()["equipos"]
            .as_array()
            .is_none_or(Vec::is_empty)
    );
    assert!(
        b.equipos_json()["equipos"]
            .as_array()
            .is_none_or(Vec::is_empty)
    );
}
