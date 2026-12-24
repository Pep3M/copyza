// SPDX-License-Identifier: GPL-3.0-or-later

//! Instrumentación para medir la interfaz (fase3 §1 y §7.L), solo con
//! `COPYZA_MEDIR=1`. La usa `crates/copyza-app/medir/medir.py`; sin la
//! variable, cada gancho es una lectura de un `OnceLock` y no hace nada.
//!
//! Qué escribe en la salida estándar (una línea por marca):
//!
//! - `PRIMER_FOTOGRAMA <ns desde 1970>`: la ventana ya está pintada.
//! - `TERMINADAS <n>`: cada vez que termina una tarea (completada, cancelada
//!   o fallida, con su informe); `n` cuenta todas las de la sesión. Con
//!   `COPYZA_MEDIR_CERRAR_TERMINADAS=1`, además se cierra su tarjeta, como con
//!   su botón «Cerrar».
//! - `RESPUESTA {json}`: con `COPYZA_MEDIR_RESPUESTA=MS`, a los MS
//!   milisegundos del primer fotograma pulsa «Pausar todas», 1 s después
//!   «Reanudar todas» y 1 s después «Cancelar todas» (los mismos callbacks
//!   que los botones), y dice cuánto tardó cada cosa en verse.
//! - Con `COPYZA_MEDIR_OCULTAR_MS=MS`, a los MS milisegundos del primer
//!   fotograma pide cerrar la ventana, como su X (con una copia en marcha y
//!   bandeja, se oculta en ella). Sirve en cualquier pantalla, también en un
//!   Xvfb sin gestor de ventanas.
//! - `FLUIDEZ {json}` y `FIN <ns>`: al salir. Sale a los
//!   `COPYZA_MEDIR_SALIR_MS` milisegundos del primer fotograma o, con
//!   `COPYZA_MEDIR_SALIR_AL_TERMINAR=N`, cuando hay N tareas terminadas.
//!
//! Fluidez: el renderizador por software no tiene *rendering notifier*, así
//! que un fotograma empieza con el `RedrawRequested` de winit (Slint pinta al
//! recibirlo) y acaba en la siguiente vuelta del bucle (un temporizador de 0
//! ms puesto entonces). La latencia va de la entrega del puente (cuando llama
//! a `upgrade_in_event_loop`) al final del primer fotograma tras aplicar esa
//! instantánea (el primero que *empieza* después de aplicarla); el
//! intervalo, entre dos de esos fotogramas seguidos. Si llega otra entrega
//! antes de que empiece ese fotograma, la anterior no cambió nada visible
//! (Slint no pinta sin cambios: pasa en «Simple» con una copia frenada, cuyo
//! motor avanza a saltos de bloque) y cuenta la nueva; antes se contaba la
//! vieja hasta el siguiente cambio y salían latencias de 200 ms que no lo
//! eran. Un hilo de la interfaz parado sigue contando: la entrega se apunta
//! al llamar a `upgrade_in_event_loop`, no al aplicarla.

use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use copyza_core::{EstadoTarea, IdTarea};
use copyza_vista::Instantanea;
use slint::ComponentHandle;

use crate::VentanaPrincipal;

/// Activa la instrumentación.
const VAR: &str = "COPYZA_MEDIR";

struct Config {
    origen: Instant,
    salir_ms: Option<u64>,
    salir_al_terminar: Option<usize>,
    respuesta_ms: Option<u64>,
    ocultar_ms: Option<u64>,
    cerrar_terminadas: bool,
}

static CONFIG: OnceLock<Option<Config>> = OnceLock::new();
/// Nanosegundos desde `origen` de la primera entrega del puente aún sin
/// aplicar (0: ninguna).
static ENTREGA_NS: AtomicU64 = AtomicU64::new(0);

fn config() -> Option<&'static Config> {
    CONFIG
        .get_or_init(|| {
            std::env::var_os(VAR)?;
            let num = |v: &str| std::env::var(v).ok().and_then(|s| s.trim().parse().ok());
            Some(Config {
                origen: Instant::now(),
                salir_ms: num("COPYZA_MEDIR_SALIR_MS"),
                salir_al_terminar: num("COPYZA_MEDIR_SALIR_AL_TERMINAR")
                    .map(|n: u64| usize::try_from(n).unwrap_or(usize::MAX)),
                respuesta_ms: num("COPYZA_MEDIR_RESPUESTA"),
                ocultar_ms: num("COPYZA_MEDIR_OCULTAR_MS"),
                cerrar_terminadas: std::env::var_os("COPYZA_MEDIR_CERRAR_TERMINADAS").is_some(),
            })
        })
        .as_ref()
}

/// Si se está midiendo.
pub fn activo() -> bool {
    config().is_some()
}

fn ns(c: &Config) -> u64 {
    u64::try_from(c.origen.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

fn ms_entre(a: u64, b: u64) -> f64 {
    #[allow(clippy::cast_precision_loss)] // diferencias de pocos segundos
    let d = b.saturating_sub(a) as f64;
    d / 1e6
}

fn unix_ns() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos())
}

/// Fase de la prueba de respuesta.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Paso {
    Esperando,
    Pausando,
    Pausada,
    Reanudando,
    Reanudada,
    Cancelando,
    Hecho,
}

struct Respuesta {
    paso: Paso,
    pulsado: u64,
    /// (qué, ms hasta verse en una instantánea aplicada).
    medidas: Vec<(&'static str, f64)>,
    /// Pendiente de anotar al acabar el siguiente fotograma que empiece.
    en_fotograma: Option<(&'static str, u64)>,
    /// Ya terminada la cancelación: se imprime tras pintarla.
    imprimir: bool,
}

#[derive(Default)]
struct Estado {
    fotograma_empieza: Option<u64>,
    /// Entrega cuya instantánea ya se aplicó y espera a pintarse.
    latencia_pendiente: Option<u64>,
    /// Lo que pinta el fotograma en curso (empezó después de aplicarlo).
    en_curso_latencia: Option<u64>,
    en_curso_respuesta: Option<(&'static str, u64)>,
    ultimo_con_cambio: Option<u64>,
    duraciones_ms: Vec<f64>,
    latencias_ms: Vec<f64>,
    intervalos_ms: Vec<f64>,
    aplicar_ms: Vec<f64>,
    /// Tareas vistas terminadas (con su informe), aunque ya no estén.
    terminadas: HashSet<IdTarea>,
    respuesta: Option<Respuesta>,
    saliendo: bool,
}

thread_local! {
    static ESTADO: RefCell<Estado> = RefCell::new(Estado::default());
}

/// El puente entrega una instantánea (hilo del puente).
pub fn entrega() {
    if let Some(c) = config() {
        let t = ns(c).max(1);
        let _ = ENTREGA_NS.compare_exchange(0, t, Ordering::Relaxed, Ordering::Relaxed);
    }
}

/// Marca de tiempo para [`aplicada`], tomada antes de aplicar.
pub fn antes_de_aplicar() -> Option<u64> {
    config().map(ns)
}

/// La instantánea ya está en los modelos (hilo de la interfaz).
pub fn aplicada(ui: &VentanaPrincipal, inst: &Instantanea, antes: Option<u64>) {
    let Some(c) = config() else { return };
    let ahora = ns(c);
    let entregada = ENTREGA_NS.swap(0, Ordering::Relaxed);
    let (salir, cerrar) = ESTADO.with_borrow_mut(|e| {
        if let Some(a) = antes {
            e.aplicar_ms.push(ms_entre(a, ahora));
        }
        if entregada != 0 {
            e.latencia_pendiente = Some(entregada);
        }
        let mut cerrar = Vec::new();
        for t in &inst.tareas {
            let fin = t.informe.is_some()
                && matches!(
                    t.estado,
                    EstadoTarea::Terminada | EstadoTarea::Cancelada | EstadoTarea::Fallida
                );
            if fin && e.terminadas.insert(t.id) {
                println!("TERMINADAS {}", e.terminadas.len());
                if c.cerrar_terminadas {
                    cerrar.push(t.id);
                }
            }
        }
        if let Some(r) = e.respuesta.as_mut() {
            respuesta_vista(r, inst, ahora);
        }
        let salir = c.salir_al_terminar.is_some_and(|n| e.terminadas.len() >= n);
        (salir, cerrar)
    });
    // Como el botón «Cerrar» de cada tarjeta terminada.
    for id in cerrar {
        ui.invoke_cerrar(crate::ventana::id_texto(id));
    }
    if salir {
        salir_ya(ui);
    }
}

/// Avanza la prueba de respuesta con lo que enseña la instantánea.
fn respuesta_vista(r: &mut Respuesta, inst: &Instantanea, ahora: u64) {
    let vivas: Vec<_> = inst
        .tareas
        .iter()
        .filter(|t| !matches!(t.estado, EstadoTarea::Terminada | EstadoTarea::Fallida))
        .collect();
    let todas =
        |f: &dyn Fn(EstadoTarea) -> bool| !vivas.is_empty() && vivas.iter().all(|t| f(t.estado));
    let anotar = |r: &mut Respuesta, que: &'static str| {
        r.medidas.push((que, ms_entre(r.pulsado, ahora)));
        r.en_fotograma = Some((que, r.pulsado));
    };
    match r.paso {
        Paso::Pausando if todas(&|e| e == EstadoTarea::Pausada) => {
            anotar(r, "pausar_visto_ms");
            r.paso = Paso::Pausada;
        }
        Paso::Reanudando if todas(&|e| e == EstadoTarea::EnCurso) => {
            anotar(r, "reanudar_visto_ms");
            r.paso = Paso::Reanudada;
        }
        Paso::Cancelando => {
            let vistas = r.medidas.iter().any(|(q, _)| *q == "cancelar_visto_ms");
            if !vistas && todas(&|e| matches!(e, EstadoTarea::Cancelando | EstadoTarea::Cancelada))
            {
                anotar(r, "cancelar_visto_ms");
            }
            if inst.tareas.iter().all(|t| {
                matches!(
                    t.estado,
                    EstadoTarea::Cancelada | EstadoTarea::Terminada | EstadoTarea::Fallida
                )
            }) {
                r.medidas
                    .push(("cancelacion_terminada_ms", ms_entre(r.pulsado, ahora)));
                r.paso = Paso::Hecho;
                r.imprimir = true;
            }
        }
        _ => {}
    }
}

/// Un evento de winit de la ventana (hilo de la interfaz): cuenta los
/// fotogramas.
pub fn evento_winit(evento: &slint::winit_030::winit::event::WindowEvent) {
    if !matches!(
        evento,
        slint::winit_030::winit::event::WindowEvent::RedrawRequested
    ) {
        return;
    }
    let Some(c) = config() else { return };
    let empieza = ns(c);
    let ya = ESTADO.with_borrow_mut(|e| {
        let ya = e.fotograma_empieza.replace(empieza).is_some();
        if !ya {
            // Solo lo aplicado antes de empezar el fotograma sale en él.
            e.en_curso_latencia = e.latencia_pendiente.take();
            e.en_curso_respuesta = e.respuesta.as_mut().and_then(|r| r.en_fotograma.take());
        }
        ya
    });
    if !ya {
        slint::Timer::single_shot(Duration::ZERO, fotograma_acabado);
    }
}

fn fotograma_acabado() {
    let Some(c) = config() else { return };
    let ahora = ns(c);
    ESTADO.with_borrow_mut(|e| {
        let Some(empieza) = e.fotograma_empieza.take() else {
            return;
        };
        e.duraciones_ms.push(ms_entre(empieza, ahora));
        if let Some(entregada) = e.en_curso_latencia.take() {
            e.latencias_ms.push(ms_entre(entregada, ahora));
            if let Some(antes) = e.ultimo_con_cambio.replace(ahora) {
                e.intervalos_ms.push(ms_entre(antes, ahora));
            }
        }
        let pintado = e.en_curso_respuesta.take();
        if let Some(r) = e.respuesta.as_mut() {
            if let Some((que, pulsado)) = pintado {
                let nombre = match que {
                    "pausar_visto_ms" => "pausar_pintado_ms",
                    "reanudar_visto_ms" => "reanudar_pintado_ms",
                    _ => "cancelar_pintado_ms",
                };
                r.medidas.push((nombre, ms_entre(pulsado, ahora)));
            }
            if r.imprimir && r.en_fotograma.is_none() {
                r.imprimir = false;
                let campos: Vec<String> = r
                    .medidas
                    .iter()
                    .map(|(q, v)| format!("\"{q}\": {v:.1}"))
                    .collect();
                println!("RESPUESTA {{{}}}", campos.join(", "));
            }
        }
    });
}

/// Tras el primer fotograma: imprime la marca y programa la salida y la
/// prueba de respuesta.
pub fn primer_fotograma(ui: &VentanaPrincipal) {
    let Some(c) = config() else { return };
    println!("PRIMER_FOTOGRAMA {}", unix_ns());
    if let Some(ms) = c.salir_ms {
        let debil = ui.as_weak();
        slint::Timer::single_shot(Duration::from_millis(ms), move || {
            if let Some(ui) = debil.upgrade() {
                salir_ya(&ui);
            }
        });
    }
    if let Some(ms) = c.ocultar_ms {
        let debil = ui.as_weak();
        slint::Timer::single_shot(Duration::from_millis(ms), move || {
            if let Some(ui) = debil.upgrade() {
                // Como la X de la ventana: pasa por `on_close_requested`.
                let _ = ui
                    .window()
                    .dispatch_event_with_result(slint::platform::WindowEvent::CloseRequested);
            }
        });
    }
    if let Some(ms) = c.respuesta_ms {
        ESTADO.with_borrow_mut(|e| {
            e.respuesta = Some(Respuesta {
                paso: Paso::Esperando,
                pulsado: 0,
                medidas: Vec::new(),
                en_fotograma: None,
                imprimir: false,
            });
        });
        programar_paso(ui, ms, Paso::Pausando);
    }
}

fn programar_paso(ui: &VentanaPrincipal, ms: u64, paso: Paso) {
    let debil = ui.as_weak();
    slint::Timer::single_shot(Duration::from_millis(ms), move || {
        let Some(ui) = debil.upgrade() else { return };
        let Some(c) = config() else { return };
        ESTADO.with_borrow_mut(|e| {
            if let Some(r) = e.respuesta.as_mut() {
                r.paso = paso;
                r.pulsado = ns(c);
            }
        });
        match paso {
            Paso::Pausando | Paso::Reanudando => ui.invoke_pausar_todas(),
            _ => ui.invoke_cancelar_todas(),
        }
        let siguiente = match paso {
            Paso::Pausando => Some(Paso::Reanudando),
            Paso::Reanudando => Some(Paso::Cancelando),
            _ => None,
        };
        if let Some(s) = siguiente {
            programar_paso(&ui, 1000, s);
        }
    });
}

fn percentil(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f64::total_cmp);
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    let i = ((v.len() - 1) as f64 * p).round() as usize;
    v[i.min(v.len() - 1)]
}

fn resumen(nombre: &str, v: &mut [f64]) -> String {
    let max = v.iter().copied().fold(0.0, f64::max);
    format!(
        "\"{nombre}\": {{\"n\": {}, \"p50\": {:.2}, \"p99\": {:.2}, \"max\": {:.2}}}",
        v.len(),
        percentil(v, 0.5),
        percentil(v, 0.99),
        max
    )
}

/// Imprime la fluidez y sale del bucle (las copias que sigan se cancelan al
/// cerrar, como siempre).
fn salir_ya(_ui: &VentanaPrincipal) {
    let ya = ESTADO.with_borrow_mut(|e| std::mem::replace(&mut e.saliendo, true));
    if ya {
        return;
    }
    let linea = ESTADO.with_borrow_mut(|e| {
        [
            resumen("fotograma_ms", &mut e.duraciones_ms),
            resumen("latencia_ms", &mut e.latencias_ms),
            resumen("intervalo_ms", &mut e.intervalos_ms),
            resumen("aplicar_ms", &mut e.aplicar_ms),
        ]
        .join(", ")
    });
    println!("FLUIDEZ {{{linea}}}");
    println!("FIN {}", unix_ns());
    let _ = slint::quit_event_loop();
}
