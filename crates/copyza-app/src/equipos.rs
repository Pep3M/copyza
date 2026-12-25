// SPDX-License-Identifier: GPL-3.0-or-later

//! Equipos emparejados en la ventana (fase5 §13): la lista, emparejar,
//! olvidar y copiar a `copyza://equipo/`.
//!
//! Todo pasa por el programa `copyza` de la línea de órdenes (`copyza
//! equipos … --json`/`--maquina` y `copyza cp`), en procesos aparte: la red
//! (QUIC, tokio, mDNS) no entra en este proceso. Solo se usa el `copyza` que
//! está junto a la aplicación (o el de `COPYZA_CLI`), nunca uno cualquiera
//! del PATH: sin él, la sección dice que falta y no hay equipos.

use std::cell::RefCell;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use copyza_vista::Idioma;
use slint::{ComponentHandle, Global, Model, ModelRc, SharedString, VecModel};

use crate::{EquipoUi, EquiposUi, NuevaUi, VentanaPrincipal};

/// El `copyza` de la línea de órdenes que acompaña a la aplicación.
pub fn programa() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("COPYZA_CLI") {
        let p = PathBuf::from(p);
        return p.is_file().then_some(p);
    }
    let exe = std::env::current_exe().ok()?;
    let nombre = if cfg!(windows) {
        "copyza.exe"
    } else {
        "copyza"
    };
    let p = exe.parent()?.join(nombre);
    p.is_file().then_some(p)
}

fn orden(programa: &Path) -> Command {
    let mut c = Command::new(programa);
    c.env("NO_COLOR", "1").stdin(Stdio::null());
    c
}

/// Un emparejamiento en marcha: el proceso y su entrada (para confirmar).
struct Emparejando {
    hijo: Child,
    entrada: Option<ChildStdin>,
}

struct Estado {
    ui: slint::Weak<VentanaPrincipal>,
    programa: Option<PathBuf>,
    idioma: Idioma,
    emparejando: Arc<Mutex<Option<Emparejando>>>,
    /// Hay una lista pedida que aún no llegó.
    pidiendo: Arc<AtomicBool>,
    nombres: RefCell<Vec<String>>,
}

thread_local! {
    static ESTADO: RefCell<Option<Rc<Estado>>> = const { RefCell::new(None) };
}

fn actual() -> Option<Rc<Estado>> {
    ESTADO.with(|e| e.borrow().clone())
}

fn texto(idioma: Idioma, es: &str, en: &str) -> SharedString {
    SharedString::from(match idioma {
        Idioma::Es => es,
        Idioma::En => en,
    })
}

/// Conecta `EquiposUi`. Llamar una vez, desde el hilo de la interfaz.
pub fn conectar(ui: &VentanaPrincipal, idioma: Idioma) {
    let estado = Rc::new(Estado {
        ui: ui.as_weak(),
        programa: programa(),
        idioma,
        emparejando: Arc::default(),
        pidiendo: Arc::default(),
        nombres: RefCell::default(),
    });
    let g = EquiposUi::get(ui);
    g.set_disponible(estado.programa.is_some());
    g.set_equipos(ModelRc::new(VecModel::<EquipoUi>::default()));
    ESTADO.with(|e| *e.borrow_mut() = Some(estado));
    g.on_actualizar(actualizar);
    g.on_usar(|nombre| {
        if let Some(e) = actual() {
            e.usar(&nombre);
        }
    });
    g.on_esperar(|| {
        if let Some(e) = actual() {
            e.emparejar(None);
        }
    });
    g.on_iniciar(|dir| {
        if let Some(e) = actual() {
            e.emparejar(Some(dir.trim().to_owned()));
        }
    });
    g.on_confirmar(|si| {
        if let Some(e) = actual() {
            e.confirmar(si);
        }
    });
    g.on_cancelar(|| {
        if let Some(e) = actual() {
            e.cancelar();
        }
    });
    g.on_olvidar(|i| {
        if let Some(e) = actual() {
            e.olvidar(i);
        }
    });
}

/// Vuelve a pedir la lista de equipos (y cuáles están en línea). Al abrir
/// la nueva copia y la sección de los ajustes.
pub fn actualizar() {
    if let Some(e) = actual() {
        e.actualizar();
    }
}

/// Al cerrar la aplicación: un emparejamiento a medias se cancela.
pub fn cerrar() {
    if let Some(e) = actual() {
        e.cancelar();
    }
}

/// `true` si `destino` es de un equipo emparejado (`copyza://…`).
pub fn es_de_equipo(destino: &str) -> bool {
    destino.trim_start().starts_with("copyza://")
}

/// Copia `origenes` a `destino` (`copyza://equipo/…`) con `copyza cp` en un
/// proceso aparte. `fin` recibe el resultado, en el hilo de la interfaz.
pub fn copiar(
    origenes: &[PathBuf],
    destino: &str,
    fin: impl FnOnce(Result<String, String>) + Send + 'static,
) -> bool {
    let Some(e) = actual() else { return false };
    let Some(p) = e.programa.clone() else {
        return false;
    };
    let mut c = orden(&p);
    c.arg("cp").args(origenes).arg(destino.trim());
    let ui = e.ui.clone();
    let idioma = e.idioma;
    std::thread::spawn(move || {
        let r = match c.output() {
            Ok(o) => {
                let err = String::from_utf8_lossy(&o.stderr).trim().to_owned();
                if o.status.success() {
                    Ok(err.lines().next().unwrap_or_default().to_owned())
                } else if err.is_empty() {
                    Err(texto(idioma, "la copia falló", "the copy failed").to_string())
                } else {
                    Err(err.lines().last().unwrap_or_default().to_owned())
                }
            }
            Err(e) => Err(e.to_string()),
        };
        let _ = ui.upgrade_in_event_loop(move |_| fin(r));
    });
    true
}

impl Estado {
    fn con_ui(&self, f: impl FnOnce(&VentanaPrincipal)) {
        if let Some(ui) = self.ui.upgrade() {
            f(&ui);
        }
    }

    fn usar(&self, nombre: &str) {
        self.con_ui(|ui| {
            let g = ui.global::<NuevaUi<'_>>();
            let destino = SharedString::from(format!("copyza://{nombre}/"));
            g.set_destino(destino.clone());
            g.invoke_destino_editado(destino);
        });
    }

    fn actualizar(&self) {
        let Some(p) = self.programa.clone() else {
            return;
        };
        if self.pidiendo.swap(true, Ordering::SeqCst) {
            return;
        }
        self.con_ui(|ui| EquiposUi::get(ui).set_buscando(true));
        let ui = self.ui.clone();
        let pidiendo = Arc::clone(&self.pidiendo);
        std::thread::spawn(move || {
            let salida = orden(&p)
                .args(["equipos", "lista", "--json", "--en-linea"])
                .stderr(Stdio::null())
                .output();
            let mut este = String::new();
            let mut filas: Vec<(String, String, i32)> = Vec::new();
            if let Ok(o) = salida {
                for l in String::from_utf8_lossy(&o.stdout).lines() {
                    let Ok(v) = serde_json::from_str::<serde_json::Value>(l) else {
                        continue;
                    };
                    let nombre = v["nombre"].as_str().unwrap_or_default().to_owned();
                    let huella = v["huella"].as_str().unwrap_or_default();
                    let corta = corta(huella);
                    if v["este"].as_bool() == Some(true) {
                        este = if corta.is_empty() {
                            nombre
                        } else {
                            format!("{nombre} ({corta})")
                        };
                        continue;
                    }
                    let detalle = match v["direccion"].as_str() {
                        Some(d) => format!("{corta} · {d}"),
                        None => corta,
                    };
                    let en_linea = match v["en_linea"].as_bool() {
                        Some(true) => 1,
                        Some(false) => 0,
                        None => -1,
                    };
                    filas.push((nombre, detalle, en_linea));
                }
            }
            pidiendo.store(false, Ordering::SeqCst);
            let _ = ui.upgrade_in_event_loop(move |ui| {
                let g = EquiposUi::get(&ui);
                g.set_buscando(false);
                g.set_este(este.into());
                if let Some(e) = actual() {
                    *e.nombres.borrow_mut() = filas.iter().map(|f| f.0.clone()).collect();
                }
                let modelo: Vec<EquipoUi> = filas
                    .into_iter()
                    .map(|(nombre, detalle, en_linea)| EquipoUi {
                        nombre: nombre.into(),
                        detalle: detalle.into(),
                        en_linea,
                    })
                    .collect();
                g.set_equipos(ModelRc::new(VecModel::from(modelo)));
            });
        });
    }

    fn olvidar(&self, i: i32) {
        let Some(p) = self.programa.clone() else {
            return;
        };
        let nombre = usize::try_from(i)
            .ok()
            .and_then(|i| self.nombres.borrow().get(i).cloned())
            .or_else(|| {
                let ui = self.ui.upgrade()?;
                let m = EquiposUi::get(&ui).get_equipos();
                m.row_data(usize::try_from(i).ok()?)
                    .map(|e| e.nombre.to_string())
            });
        let Some(nombre) = nombre else { return };
        let ui = self.ui.clone();
        std::thread::spawn(move || {
            let _ = orden(&p)
                .args(["equipos", "olvidar", &nombre])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            let _ = ui.upgrade_in_event_loop(|_| actualizar());
        });
    }

    fn poner(&self, estado: i32, mensaje: SharedString) {
        self.con_ui(|ui| {
            let g = EquiposUi::get(ui);
            g.set_estado(estado);
            g.set_mensaje(mensaje);
        });
    }

    /// `None`: esperar a otro; `Some(dirección o vacío)`: iniciar.
    fn emparejar(&self, otro: Option<String>) {
        let Some(p) = self.programa.clone() else {
            return;
        };
        self.cancelar();
        let mut c = orden(&p);
        c.args(["equipos", "emparejar", "--maquina"]);
        let estado_inicial = match &otro {
            None => {
                c.arg("--esperar");
                1
            }
            Some(d) => {
                if !d.is_empty() {
                    c.arg(d);
                }
                2
            }
        };
        c.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let idioma = self.idioma;
        let mut hijo = match c.spawn() {
            Ok(h) => h,
            Err(e) => {
                self.poner(5, e.to_string().into());
                return;
            }
        };
        let Some(salida) = hijo.stdout.take() else {
            let _ = hijo.kill();
            let _ = hijo.wait();
            return;
        };
        let entrada = hijo.stdin.take();
        *self
            .emparejando
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Emparejando { hijo, entrada });
        self.poner(
            estado_inicial,
            if estado_inicial == 1 {
                texto(idioma, "Preparando la espera…", "Getting ready to wait…")
            } else {
                texto(
                    idioma,
                    "Buscando un equipo que espera…",
                    "Looking for a computer that is waiting…",
                )
            },
        );
        let ui = self.ui.clone();
        let emparejando = Arc::clone(&self.emparejando);
        std::thread::spawn(move || {
            let mut final_visto = false;
            for l in BufReader::new(salida).lines() {
                let Ok(l) = l else { break };
                let Ok(v) = serde_json::from_str::<serde_json::Value>(&l) else {
                    continue;
                };
                let s = |k: &str| v[k].as_str().unwrap_or_default().to_owned();
                let (estado, mensaje, codigo) = match v["evento"].as_str() {
                    Some("esperando") => {
                        let dir = s("direccion");
                        let puerto = dir.rsplit(':').next().unwrap_or_default().to_owned();
                        let m = match idioma {
                            Idioma::Es => format!(
                                "Esperando a otro equipo (puerto UDP {puerto}). En el otro, \
                                 pulsa «Emparejar»."
                            ),
                            Idioma::En => format!(
                                "Waiting for another computer (UDP port {puerto}). On the \
                                 other one, press “Pair”."
                            ),
                        };
                        (1, m, None)
                    }
                    Some("codigo") => {
                        let m = match idioma {
                            Idioma::Es => format!(
                                "Equipo «{}». Comprueba que enseña este mismo código.",
                                s("nombre")
                            ),
                            Idioma::En => format!(
                                "Computer “{}”. Check that it shows this same code.",
                                s("nombre")
                            ),
                        };
                        (3, m, Some(s("codigo")))
                    }
                    Some("emparejado") => {
                        final_visto = true;
                        let m = match idioma {
                            Idioma::Es => format!("Emparejado con «{}».", s("nombre")),
                            Idioma::En => format!("Paired with “{}”.", s("nombre")),
                        };
                        (4, m, None)
                    }
                    Some("error") => {
                        final_visto = true;
                        (5, s("mensaje"), None)
                    }
                    _ => continue,
                };
                let fin = estado >= 4;
                let _ = ui.upgrade_in_event_loop(move |ui| {
                    let g = EquiposUi::get(&ui);
                    g.set_estado(estado);
                    g.set_mensaje(mensaje.into());
                    if let Some(c) = codigo {
                        g.set_codigo(c.into());
                    }
                    if fin {
                        actualizar();
                    }
                });
            }
            // Terminó (o se canceló): se recoge el proceso.
            let hijo = emparejando
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            if let Some(mut h) = hijo {
                let _ = h.hijo.wait();
                if !final_visto {
                    let m = texto(
                        idioma,
                        "El emparejamiento terminó sin completarse.",
                        "Pairing ended without completing.",
                    );
                    let _ = ui.upgrade_in_event_loop(move |ui| {
                        let g = EquiposUi::get(&ui);
                        g.set_estado(5);
                        g.set_mensaje(m);
                    });
                }
            }
        });
    }

    fn confirmar(&self, si: bool) {
        let mut g = self
            .emparejando
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(e) = g.as_mut()
            && let Some(entrada) = e.entrada.as_mut()
        {
            let _ = entrada.write_all(if si { b"s\n" } else { b"n\n" });
            let _ = entrada.flush();
        }
        drop(g);
        self.poner(
            3,
            texto(
                self.idioma,
                "Esperando la confirmación del otro equipo…",
                "Waiting for the other computer to confirm…",
            ),
        );
    }

    fn cancelar(&self) {
        let hijo = self
            .emparejando
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(mut h) = hijo {
            let _ = h.hijo.kill();
            let _ = h.hijo.wait();
        }
        self.poner(0, SharedString::new());
    }
}

/// «a1b2c3d4e5f6…» → «a1b2-c3d4-e5f6-0718».
fn corta(hex: &str) -> String {
    if hex.len() < 16 || !hex.is_ascii() {
        return String::new();
    }
    (0..4)
        .map(|i| &hex[4 * i..4 * i + 4])
        .collect::<Vec<_>>()
        .join("-")
}
