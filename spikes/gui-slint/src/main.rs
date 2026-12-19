//! Spike de interfaz con Slint: ventana de copia de nivel 1 con desplegable al
//! nivel 2, alimentada por el simulador de progreso (un evento cada 50 ms).
//!
//! Variables de entorno para medir (ver README.md):
//! - `SPIKE_SALIR_TRAS_FOTOGRAMA=1`: imprime el primer fotograma y sale.
//! - `SPIKE_PAUSADO=1`: arranca en pausa (reposo: sin eventos).
//! - `SPIKE_DETALLE=1`: arranca con el nivel 2 desplegado.
//! - `SPIKE_SALIR_TRAS_MS=n`: sale a los n ms e imprime las estadísticas de fluidez.

mod sim;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use slint::{ComponentHandle, RenderingState, SharedString};

slint::include_modules!();

const PUNTOS: usize = 200; // 10 s a 20 Hz
const ANCHO_G: f64 = 440.0;
const ALTO_G: f64 = 110.0;

fn env_activa(nombre: &str) -> bool {
    std::env::var(nombre).is_ok_and(|v| v == "1")
}

/// Construye el trazo (línea y área) del gráfico en una caja de 440 × 110
/// (el tamaño real del gráfico: Path conserva la proporción de su viewbox).
fn trazos(historia: &VecDeque<f64>) -> (String, String, f64) {
    let max = historia.iter().copied().fold(1.0, f64::max) * 1.15;
    let paso = ANCHO_G / (PUNTOS - 1) as f64;
    let desplaz = PUNTOS - historia.len();
    let mut linea = String::with_capacity(historia.len() * 16);
    for (i, v) in historia.iter().enumerate() {
        let x = (i + desplaz) as f64 * paso;
        let y = ALTO_G - v / max * ALTO_G;
        linea.push_str(if i == 0 { "M " } else { " L " });
        linea.push_str(&format!("{x:.1} {y:.1}"));
    }
    let x0 = desplaz as f64 * paso;
    let area = if historia.is_empty() {
        String::new()
    } else {
        format!("{linea} L {ANCHO_G} {ALTO_G} L {x0:.1} {ALTO_G} Z")
    };
    (linea, area, max / 1.15)
}

fn main() -> Result<(), slint::PlatformError> {
    let t_main = sim::ahora_ns();
    println!("INICIO_MAIN {t_main}");

    let salir_tras_fotograma = env_activa("SPIKE_SALIR_TRAS_FOTOGRAMA");
    let salir_tras_ms: Option<u64> = std::env::var("SPIKE_SALIR_TRAS_MS")
        .ok()
        .and_then(|v| v.parse().ok());
    let pausado = Arc::new(AtomicBool::new(env_activa("SPIKE_PAUSADO")));

    let ui = Ventana::new()?;
    ui.set_pausado(pausado.load(Ordering::Relaxed));
    ui.set_detalle(env_activa("SPIKE_DETALLE"));

    // Instrumentación: primer fotograma y fluidez.
    let primero = Cell::new(true);
    let ultimo = Cell::new(None::<Instant>);
    let fluidez = Rc::new(RefCell::new(sim::Fluidez::default()));
    {
        let fluidez = fluidez.clone();
        ui.window()
            .set_rendering_notifier(move |estado, _| {
                if !matches!(estado, RenderingState::AfterRendering) {
                    return;
                }
                if primero.replace(false) {
                    println!("PRIMER_FOTOGRAMA {}", sim::ahora_ns());
                    if salir_tras_fotograma {
                        let _ = slint::quit_event_loop();
                    }
                }
                let ahora = Instant::now();
                if let Some(antes) = ultimo.replace(Some(ahora)) {
                    let emision = ULTIMA_EMISION.with(Cell::get);
                    if emision > 0.0 {
                        let mut f = fluidez.borrow_mut();
                        f.intervalos_ms.push((ahora - antes).as_secs_f64() * 1000.0);
                        f.latencias_ms.push(sim::ahora_ms() - emision);
                    }
                }
            })
            .map_err(|e| slint::PlatformError::Other(e.to_string()))?;
    }

    // Botones.
    {
        let pausado = pausado.clone();
        let debil = ui.as_weak();
        ui.on_pausar(move || {
            let nuevo = !pausado.load(Ordering::Relaxed);
            pausado.store(nuevo, Ordering::Relaxed);
            if let Some(ui) = debil.upgrade() {
                ui.set_pausado(nuevo);
            }
        });
    }
    ui.on_cancelar(|| {
        let _ = slint::quit_event_loop();
    });

    // Simulador: hilo propio que envía cada evento al hilo de la interfaz.
    // La historia del gráfico y su trazo se calculan en el hilo del simulador.
    let debil = ui.as_weak();
    let mut historia: VecDeque<f64> = VecDeque::with_capacity(PUNTOS);
    sim::arrancar(pausado.clone(), move |p| {
        if historia.len() == PUNTOS {
            historia.pop_front();
        }
        historia.push_back(p.velocidad_bps);
        let (linea, area, max) = trazos(&historia);
        let pico = format!("máx. {}/s", sim::formatear_bytes(max));
        let _ = debil.upgrade_in_event_loop(move |ui| {
            ui.set_fraccion(p.fraccion as f32);
            ui.set_porcentaje(SharedString::from(p.porcentaje));
            ui.set_velocidad(SharedString::from(p.velocidad));
            ui.set_bytes(SharedString::from(p.bytes));
            ui.set_ficheros(SharedString::from(p.ficheros));
            ui.set_fichero_actual(SharedString::from(p.fichero_actual));
            ui.set_restante(SharedString::from(p.restante));
            ui.set_ruta_grafico(SharedString::from(linea));
            ui.set_area_grafico(SharedString::from(area));
            ui.set_pico(SharedString::from(pico));
            ULTIMA_EMISION.with(|c| c.set(p.t_emision_ms));
        });
    });
    if let Some(ms) = salir_tras_ms {
        slint::Timer::single_shot(Duration::from_millis(ms), || {
            let _ = slint::quit_event_loop();
        });
    }

    ui.run()?;
    if salir_tras_ms.is_some() {
        println!("{}", fluidez.borrow_mut().informe());
    }
    Ok(())
}

thread_local! {
    /// Momento de emisión del último evento aplicado a la ventana (hilo de la interfaz).
    static ULTIMA_EMISION: Cell<f64> = const { Cell::new(0.0) };
}
