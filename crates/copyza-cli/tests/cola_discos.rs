// SPDX-License-Identifier: GPL-3.0-or-later

//! Colas por disco entre procesos (`docs/diseno/fase2.md` §3.5 y §5.D): dos
//! `copyza cp` sobre el mismo «HDD» se encadenan (el segundo emite `estado
//! en_cola` y empieza cuando el primero termina) y Ctrl+C en uno que espera
//! lo cancela limpio.
//!
//! La clase del disco se fuerza con `COPYZA_PRUEBAS_CLASE_DISCO=hdd` (el
//! binario de los tests lleva la feature `pruebas`), los cerrojos van a una
//! carpeta del test (`COPYZA_PRUEBAS_CERROJOS`) y el primero tarda 150 ms por
//! fichero (`COPYZA_PRUEBAS_LATENCIA_MS`) para tener el disco ocupado.

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

fn escribir(p: &Path, n: usize) {
    std::fs::create_dir_all(p).expect("carpeta");
    for i in 0..n {
        std::fs::write(p.join(format!("f{i}")), format!("fichero {i}").repeat(100))
            .expect("escribir");
    }
}

struct Proceso {
    hijo: Child,
    lineas: Receiver<String>,
    vistas: Vec<String>,
}

impl Proceso {
    fn lanzar(t: &Path, nombre: &str, latencia_ms: u64) -> Self {
        Self::lanzar_con(t, nombre, latencia_ms, true)
    }

    /// Con `json`, lee los eventos de stdout; sin él, la salida para
    /// personas de stderr.
    fn lanzar_con(t: &Path, nombre: &str, latencia_ms: u64, json: bool) -> Self {
        let origen = t.join(nombre);
        escribir(&origen, 10);
        // El destino existe: el origen se copia dentro, con su nombre.
        std::fs::create_dir_all(t.join(format!("{nombre}-destino"))).expect("destino");
        let mut c = Command::new(env!("CARGO_BIN_EXE_copyza"));
        c.arg("cp");
        if json {
            c.arg("--json");
        }
        c.arg("--diarios")
            .arg(t.join("diarios"))
            .arg(&origen)
            .arg(t.join(format!("{nombre}-destino")))
            .env("NO_COLOR", "1")
            .env_remove("COPYZA_PUNTO_DE_FALLO")
            .env("COPYZA_PRUEBAS_CLASE_DISCO", "hdd")
            .env("COPYZA_PRUEBAS_CERROJOS", t.join("cerrojos"))
            .env("COPYZA_PRUEBAS_LATENCIA_MS", latencia_ms.to_string())
            .stdout(if json { Stdio::piped() } else { Stdio::null() })
            .stderr(if json { Stdio::null() } else { Stdio::piped() });
        let mut hijo = c.spawn().expect("lanzar copyza");
        let salida: Box<dyn std::io::Read + Send> = if json {
            Box::new(hijo.stdout.take().expect("stdout"))
        } else {
            Box::new(hijo.stderr.take().expect("stderr"))
        };
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            for l in BufReader::new(salida).lines().map_while(Result::ok) {
                if tx.send(l).is_err() {
                    break;
                }
            }
        });
        Self {
            hijo,
            lineas: rx,
            vistas: Vec::new(),
        }
    }

    /// Espera (hasta 30 s) una línea que contenga todas las `partes`.
    fn esperar(&mut self, partes: &[&str]) {
        let limite = Instant::now() + Duration::from_secs(30);
        while Instant::now() < limite {
            if let Ok(l) = self.lineas.recv_timeout(Duration::from_millis(50)) {
                let si = partes.iter().all(|p| l.contains(p));
                self.vistas.push(l);
                if si {
                    return;
                }
            }
        }
        panic!("no llegó {partes:?}; visto:\n{}", self.vistas.join("\n"));
    }

    /// Espera a que termine y devuelve si salió bien y todas sus líneas.
    fn terminar(mut self) -> (bool, Vec<String>) {
        let ok = self.hijo.wait().expect("esperar").success();
        self.vistas.extend(self.lineas.iter());
        (ok, self.vistas)
    }
}

const EN_COLA: [&str; 2] = ["\"tipo\":\"estado\"", "\"estado\":\"en_cola\""];

#[test]
fn dos_procesos_en_el_mismo_hdd_se_encadenan() {
    let t = tempfile::tempdir().expect("tmp");
    // El primero tiene el disco ~1,5 s (10 ficheros a 150 ms).
    let mut uno = Proceso::lanzar(t.path(), "uno", 150);
    uno.esperar(&["\"tipo\":\"progreso\""]);
    let mut dos = Proceso::lanzar(t.path(), "dos", 0);
    dos.esperar(&EN_COLA);

    // Ctrl+C en uno que espera: termina enseguida, cancelado y sin copiar.
    #[cfg(unix)]
    {
        let mut tres = Proceso::lanzar(t.path(), "tres", 0);
        tres.esperar(&EN_COLA);
        let antes = Instant::now();
        let ok = Command::new("kill")
            .args(["-INT", &tres.hijo.id().to_string()])
            .status()
            .expect("kill")
            .success();
        assert!(ok);
        let (_, lineas) = tres.terminar();
        assert!(
            antes.elapsed() < Duration::from_secs(5),
            "{:?}",
            antes.elapsed()
        );
        let fin = lineas.last().cloned().unwrap_or_default();
        assert!(
            fin.contains("\"tipo\":\"fin\"") && fin.contains("\"resultado\":\"cancelada\""),
            "{}",
            lineas.join("\n")
        );
        let copiado = t.path().join("tres-destino").join("tres");
        assert!(
            std::fs::read_dir(&copiado).map_or(true, |mut d| d.next().is_none()),
            "se copió algo estando en cola"
        );
    }

    let (ok1, l1) = uno.terminar();
    assert!(ok1, "{}", l1.join("\n"));
    assert!(!l1.iter().any(|l| EN_COLA.iter().all(|p| l.contains(p))));
    let (ok2, l2) = dos.terminar();
    assert!(ok2, "{}", l2.join("\n"));
    // Tras la cola, en curso; y el resultado completo.
    let i_cola = l2
        .iter()
        .position(|l| EN_COLA.iter().all(|p| l.contains(p)))
        .expect("en_cola");
    assert!(
        l2[i_cola..]
            .iter()
            .any(|l| l.contains("\"estado\":\"en_curso\"")),
        "{}",
        l2.join("\n")
    );
    assert!(
        l2.last()
            .is_some_and(|l| l.contains("\"resultado\":\"completada\"")),
        "{}",
        l2.join("\n")
    );
    for i in 0..10 {
        let f = format!("f{i}");
        assert_eq!(
            std::fs::read(t.path().join("dos-destino/dos").join(&f)).expect("copiado"),
            std::fs::read(t.path().join("dos").join(&f)).expect("origen")
        );
    }
}

/// En modo humano (sin terminal) se dice que la copia espera en cola y,
/// cuando el disco queda libre, que empieza.
#[test]
fn en_modo_humano_se_ve_la_cola() {
    let t = tempfile::tempdir().expect("tmp");
    let mut uno = Proceso::lanzar(t.path(), "uno", 150);
    uno.esperar(&["\"tipo\":\"progreso\""]);
    let mut dos = Proceso::lanzar_con(t.path(), "dos", 0, false);
    dos.esperar(&["En cola: otra copia está usando el mismo disco"]);
    let (ok1, l1) = uno.terminar();
    assert!(ok1, "{}", l1.join("\n"));
    let (ok2, l2) = dos.terminar();
    assert!(ok2, "{}", l2.join("\n"));
    let i_cola = l2
        .iter()
        .position(|l| l.contains("En cola:"))
        .expect("en cola");
    let i_libre = l2
        .iter()
        .position(|l| l.contains("El disco ya está libre"))
        .expect("disco libre");
    let i_fin = l2
        .iter()
        .position(|l| l.contains("Completada"))
        .expect("completada");
    assert!(i_cola < i_libre && i_libre < i_fin, "{}", l2.join("\n"));
    assert_eq!(
        l2.iter().filter(|l| l.contains("En cola:")).count(),
        1,
        "{}",
        l2.join("\n")
    );
}
