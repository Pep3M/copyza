//! Spike de interfaz con Tauri 2: ventana de copia de nivel 1 con desplegable al
//! nivel 2, alimentada por el simulador de progreso (un evento cada 50 ms).
//! El frontend es HTML/CSS/JS plano (ui/index.html), sin framework ni bundler.
//!
//! Variables de entorno para medir (ver README.md):
//! - `SPIKE_SALIR_TRAS_FOTOGRAMA=1`: imprime el primer fotograma y sale.
//! - `SPIKE_PAUSADO=1`: arranca en pausa (reposo: sin eventos).
//! - `SPIKE_DETALLE=1`: arranca con el nivel 2 desplegado.
//! - `SPIKE_SALIR_TRAS_MS=n`: sale a los n ms e imprime las estadísticas de fluidez.

mod sim;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Serialize;
use tauri::{AppHandle, Emitter, LogicalSize, Manager, State};

const ALTO_NIVEL1: f64 = 236.0;
const ALTO_NIVEL2: f64 = 404.0;
const ANCHO: f64 = 480.0;

struct Estado {
    pausado: Arc<AtomicBool>,
    detalle: bool,
    salir_tras_fotograma: bool,
    salir_tras_ms: Option<u64>,
}

#[derive(Serialize)]
struct Configuracion {
    pausado: bool,
    detalle: bool,
    salir_tras_ms: Option<u64>,
}

fn env_activa(nombre: &str) -> bool {
    std::env::var(nombre).is_ok_and(|v| v == "1")
}

#[tauri::command]
fn configuracion(estado: State<'_, Estado>) -> Configuracion {
    Configuracion {
        pausado: estado.pausado.load(Ordering::Relaxed),
        detalle: estado.detalle,
        salir_tras_ms: estado.salir_tras_ms,
    }
}

/// La página avisa cuando ha pintado su primer fotograma con contenido.
#[tauri::command]
fn primer_fotograma(app: AppHandle, estado: State<'_, Estado>, ms_epoca: f64) {
    println!("PRIMER_FOTOGRAMA {}", (ms_epoca * 1e6) as u128);
    println!("PRIMER_FOTOGRAMA_RECIBIDO {}", sim::ahora_ns());
    if estado.salir_tras_fotograma {
        app.exit(0);
    }
}

#[tauri::command]
fn pausar(estado: State<'_, Estado>) -> bool {
    !estado.pausado.fetch_xor(true, Ordering::Relaxed)
}

#[tauri::command]
fn cancelar(app: AppHandle) {
    app.exit(0);
}

/// Tamaño fijo (mínimo = máximo), como la ventana de Slint: así Hyprland y los
/// gestores de mosaico la tratan como flotante.
fn fijar_tamano(app: &AppHandle, alto: f64) {
    if let Some(v) = app.get_webview_window("main") {
        let tam = LogicalSize::new(ANCHO, alto);
        let _ = v.set_max_size(Some(LogicalSize::new(ANCHO, ALTO_NIVEL2)));
        let _ = v.set_min_size(Some(tam));
        let _ = v.set_max_size(Some(tam));
        let _ = v.set_size(tam);
    }
}

#[tauri::command]
fn detalle(app: AppHandle, abrir: bool) {
    fijar_tamano(&app, if abrir { ALTO_NIVEL2 } else { ALTO_NIVEL1 });
}

#[tauri::command]
fn fluidez(app: AppHandle, informe: String) {
    println!("{informe}");
    app.exit(0);
}

fn main() {
    let t_main = sim::ahora_ns();
    println!("INICIO_MAIN {t_main}");

    let pausado = Arc::new(AtomicBool::new(env_activa("SPIKE_PAUSADO")));
    let estado = Estado {
        pausado: pausado.clone(),
        detalle: env_activa("SPIKE_DETALLE"),
        salir_tras_fotograma: env_activa("SPIKE_SALIR_TRAS_FOTOGRAMA"),
        salir_tras_ms: std::env::var("SPIKE_SALIR_TRAS_MS")
            .ok()
            .and_then(|v| v.parse().ok()),
    };
    let detalle_inicial = estado.detalle;

    tauri::Builder::default()
        .manage(estado)
        .invoke_handler(tauri::generate_handler![
            configuracion,
            primer_fotograma,
            pausar,
            cancelar,
            detalle,
            fluidez
        ])
        .setup(move |app| {
            println!("VENTANA_CREADA {}", sim::ahora_ns());
            if detalle_inicial {
                fijar_tamano(app.handle(), ALTO_NIVEL2);
            }
            // Simulador: hilo propio que emite cada evento a la página.
            let app = app.handle().clone();
            sim::arrancar(pausado.clone(), move |p| {
                let _ = app.emit_to("main", "progreso", &p);
            });
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error al ejecutar la aplicación Tauri");
}
