// SPDX-License-Identifier: GPL-3.0-or-later

//! Interfaz gráfica de Copyza: ventana Slint en el mismo proceso que el motor
//! (diseño en `docs/diseno/fase3.md`).
//!
//! Es una biblioteca con un `main` mínimo para que los tests sin pantalla
//! (`i-slint-backend-testing`) usen exactamente la misma ventana.
//!
//! Reglas (fase3 §5.2): ningún test lanza el binario con ventana; nada de
//! `abort()`; si no hay pantalla, se sale con un error y un código, sin pánico.

// --- H: al terminar ---
pub mod al_terminar;
// --- fin H ---
pub mod app;
pub mod argumentos;
// --- E: conflictos ---
pub mod conflictos;
pub mod escritorio;
// --- I: historial ---
pub mod historial;
// --- fin I ---
pub mod ventana;

use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use slint::ComponentHandle;
use slint::winit_030::{EventResult, WinitWindowAccessor, winit};

// Dependencias de los paquetes F, G, H y K (fase3 §6.1): se declaran desde el
// principio para que Cargo.lock no cambie en cada paquete. Mientras nadie las
// use, esto evita el aviso de Cargo; no enlazan nada que no se llame.
use keepawake as _;
use notify_rust as _;
use rfd as _;
use sys_locale as _;

use crate::app::{App, Config};
use crate::argumentos::{Argumentos, Orden};
use crate::escritorio::Permiso;

/// Código generado por Slint desde `ui/app.slint`.
#[allow(clippy::unwrap_used, clippy::todo, clippy::all, missing_docs)]
mod generado {
    slint::include_modules!();
}

pub use generado::*;

/// Renderizador: `software` (por defecto) o `femtovg` (OpenGL). Si se pide
/// FemtoVG y no hay OpenGL, se relanza con el de software. `SLINT_BACKEND`,
/// si está definida, manda sobre esta.
const VAR_RENDERIZADOR: &str = "COPYZA_RENDERIZADOR";

/// Código de salida si no se puede abrir la ventana (sin pantalla, sin GPU…).
const SALIDA_SIN_VENTANA: u8 = 3;

/// Punto de entrada del binario `copyza-app`.
pub fn ejecutar() -> ExitCode {
    let args = match argumentos::leer(std::env::args_os().skip(1)) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("copyza-app: {e}\n\n{}", argumentos::AYUDA);
            return ExitCode::from(2);
        }
    };
    match args.orden {
        Orden::Version => {
            println!("copyza-app {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Orden::Ayuda => {
            println!("{}", argumentos::AYUDA);
            ExitCode::SUCCESS
        }
        Orden::Ventana => {
            // Con él se construye el escritorio real (`al_terminar::ConAccionesReales`).
            let permiso = Permiso::conceder();
            abrir_ventana(&args, permiso)
        }
    }
}

fn abrir_ventana(args: &Argumentos, permiso: Permiso) -> ExitCode {
    // Una biblioteca del sistema que falta (libxkbcommon-x11, por ejemplo)
    // hace que winit entre en pánico al abrir la ventana: se recoge aquí y se
    // sale con un mensaje y un código, como sin pantalla (fase3 §5.2). El
    // pánico se desenrolla (nunca `abort`), así que no deja volcado.
    let resultado = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        elegir_renderizador().and_then(|()| ventana(args, permiso))
    }))
    .unwrap_or_else(|panico| {
        let motivo = panico
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| panico.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "pánico sin mensaje".to_owned());
        Err(slint::PlatformError::Other(motivo))
    });
    match resultado {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            if let Some(codigo) = relanzar_con_software() {
                return codigo;
            }
            eprintln!("copyza-app: no se pudo abrir la ventana: {e}");
            ExitCode::from(SALIDA_SIN_VENTANA)
        }
    }
}

/// Elige el backend winit con el renderizador por software, salvo que se pida
/// otro (fase3 §7.A, medido en este portátil el 2026-12-21: el de software
/// arranca antes, ocupa la mitad de memoria y gasta la mitad de CPU en el hilo
/// de la interfaz que FemtoVG; Skia no cabe en los 20 MiB).
fn elegir_renderizador() -> Result<(), slint::PlatformError> {
    if std::env::var_os("SLINT_BACKEND").is_some() {
        return Ok(()); // Slint la lee al iniciarse.
    }
    let renderizador = match std::env::var(VAR_RENDERIZADOR) {
        Ok(r) if r == "femtovg" => "femtovg",
        _ => "software",
    };
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name(renderizador.into())
        .select()
}

/// Lee los ajustes (un JSON pequeño: lo único que se hace antes de la
/// ventana, fase3 §2.5). Nunca falla.
fn leer_ajustes() -> copyza_vista::Ajustes {
    let Some(ruta) = copyza_vista::ajustes::ruta_por_defecto() else {
        return copyza_vista::Ajustes::default();
    };
    let carga = copyza_vista::ajustes::cargar(&ruta);
    if let Some(p) = carga.problema {
        eprintln!("copyza-app: se usan los ajustes por defecto: {p:?}");
    }
    carga.ajustes
}

/// Aplica a la ventana lo que de los ajustes es de Slint (tema y movimiento).
pub fn aplicar_ajustes(ui: &VentanaPrincipal, ajustes: &copyza_vista::Ajustes) {
    let tema = ui.global::<Tema<'_>>();
    tema.set_esquema(match ajustes.tema {
        copyza_vista::Tema::Claro => Esquema::Claro,
        copyza_vista::Tema::Oscuro => Esquema::Oscuro,
        _ => Esquema::Sistema,
    });
    tema.set_reducir_movimiento(ajustes.reducir_movimiento);
}

/// Crea la ventana, la enseña y corre el bucle de eventos hasta cerrarla.
fn ventana(args: &Argumentos, permiso: Permiso) -> Result<(), slint::PlatformError> {
    let ajustes = leer_ajustes();
    let ui = VentanaPrincipal::new()?;
    aplicar_ajustes(&ui, &ajustes);
    let accion_por_defecto = ajustes.al_terminar;
    let app = App::conectar(&ui, Config::con_ajustes(ajustes))
        .map_err(|e| slint::PlatformError::Other(format!("no se pudo arrancar el puente: {e}")))?;
    // --- H: al terminar ---
    // Hasta que el paquete G ponga el suyo como base, las notificaciones no
    // salen; el panel de la ventana enseña los mismos textos.
    let base = std::sync::Arc::new(crate::escritorio::EscritorioFalso::nuevo());
    al_terminar::conectar(
        &ui,
        std::sync::Arc::new(al_terminar::ConAccionesReales::nuevo(base, permiso)),
        accion_por_defecto,
        app.idioma(),
        al_terminar::Modo::Hilo,
    );

    // Todo lo que no hace falta para pintar espera al primer fotograma (§2.5).
    let salir = args.salir_tras_primer_fotograma;
    let mut pendiente = Some((app.clone(), args.rutas.clone()));
    let notificador = ui.window().set_rendering_notifier(move |estado, _| {
        if matches!(estado, slint::RenderingState::AfterRendering)
            && let Some((app, rutas)) = pendiente.take()
        {
            primer_fotograma(salir, app, rutas);
        }
    });
    match notificador {
        Ok(()) => {}
        // El renderizador por software no avisa de los fotogramas: se mira
        // el primer `RedrawRequested` de winit (Slint pinta al recibirlo) y
        // se espera a la siguiente vuelta del bucle, cuando ya está pintado.
        // El filtro de winit es uno por ventana: el que ponga después el
        // paquete F (soltar ficheros) sustituye a este, que ya no hace falta.
        Err(slint::SetRenderingNotifierError::Unsupported) => {
            let mut pendiente = Some((app.clone(), args.rutas.clone()));
            ui.window().on_winit_window_event(move |_, evento| {
                if matches!(evento, winit::event::WindowEvent::RedrawRequested)
                    && let Some((app, rutas)) = pendiente.take()
                {
                    slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                        primer_fotograma(salir, app, rutas);
                    });
                }
                EventResult::Propagate
            });
        }
        Err(e) => return Err(slint::PlatformError::Other(e.to_string())),
    }
    let resultado = ui.run();
    // Las copias que sigan se cancelan y quedan reanudables por su diario
    // (con la bandeja del paquete G, cerrar la ventana ya no saldrá de aquí).
    app.cerrar();
    resultado
}

/// Lo que se hace tras el primer fotograma: medir y salir, o seguir arrancando.
fn primer_fotograma(salir: bool, app: App, rutas: Vec<std::path::PathBuf>) {
    if salir {
        let ns = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        println!("PRIMER_FOTOGRAMA {ns}");
        let _ = slint::quit_event_loop();
        return;
    }
    slint::Timer::single_shot(std::time::Duration::ZERO, move || {
        tras_primer_fotograma(&app, rutas);
    });
}

/// Arranque diferido (fase3 §2.5): las copias pendientes de reanudar y la
/// copia pedida por argumentos. La bandeja, las notificaciones y la
/// instancia única (paquete G) se conectan aquí también.
fn tras_primer_fotograma(app: &App, mut rutas: Vec<std::path::PathBuf>) {
    app.cargar_pendientes();
    if rutas.len() >= 2
        && let Some(destino) = rutas.pop()
    {
        app.copiar(copyza_core::Operacion::Copiar, rutas, destino);
    }
    // --- G: bandeja, notificaciones e instancia única ---
}

/// Si se pidió FemtoVG y la ventana no se pudo crear (sin OpenGL) pero hay
/// pantalla, relanza el proceso con el renderizador por software. Devuelve el
/// código del proceso relanzado, o `None` si no procede.
fn relanzar_con_software() -> Option<ExitCode> {
    if std::env::var_os("SLINT_BACKEND").is_some()
        || std::env::var(VAR_RENDERIZADOR).ok().as_deref() != Some("femtovg")
        || !hay_pantalla()
    {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    eprintln!("copyza-app: sin OpenGL; se reintenta con el renderizador por software");
    let estado = std::process::Command::new(exe)
        .args(std::env::args_os().skip(1))
        .env(VAR_RENDERIZADOR, "software")
        .status()
        .ok()?;
    let codigo = estado
        .code()
        .and_then(|c| u8::try_from(c).ok())
        .unwrap_or(SALIDA_SIN_VENTANA);
    Some(ExitCode::from(codigo))
}

/// En Linux y BSD, sin Wayland ni X11 no hay dónde abrir la ventana; en
/// Windows y macOS siempre se intenta.
fn hay_pantalla() -> bool {
    if cfg!(any(windows, target_os = "macos")) {
        return true;
    }
    std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var_os("DISPLAY").is_some()
}
