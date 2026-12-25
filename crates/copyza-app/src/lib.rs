// SPDX-License-Identifier: GPL-3.0-or-later

//! Interfaz gráfica de Copyza: ventana Slint en el mismo proceso que el motor
//! (diseño en `docs/diseno/fase3.md`).
//!
//! Es una biblioteca con un `main` mínimo para que los tests sin pantalla
//! (`i-slint-backend-testing`) usen exactamente la misma ventana.
//!
//! Reglas (fase3 §5.2): ningún test lanza el binario con ventana; nada de
//! `abort()`; si no hay pantalla, se sale con un error y un código, sin pánico.

// --- F7: acerca de, actualizaciones e informar de un fallo ---
pub mod acerca;
#[cfg(target_os = "macos")]
mod macos;
// --- fin F7 ---
// --- H: al terminar ---
pub mod al_terminar;
// --- fin H ---
pub mod app;
// --- J: ajustes, perfiles y destinos favoritos ---
pub mod ajustes;
// --- fin J ---
pub mod argumentos;
// --- R4: la cola de la copia ---
pub mod cola;
// --- fin R4 ---
// --- E: conflictos ---
pub mod conflictos;
// --- F: nueva copia, soltar, vista previa y atajos ---
pub mod entrada;
// --- Fase 5: equipos emparejados ---
pub mod equipos;
// --- F8B: copias programadas ---
pub mod programadas;
// --- G: bandeja, notificaciones, vigilia e instancia única ---
pub mod bandeja;
pub mod instancia;
pub mod notificar;
pub mod vigilia;
// --- fin G ---
pub mod escritorio;
// --- I: historial ---
pub mod historial;
// --- fin I ---
// --- K: idiomas y accesibilidad ---
pub mod accesibilidad;
pub mod idioma;
// --- fin K ---
pub mod ventana;
// --- ventana-windows: que la ventana quepa en la pantalla al abrirse ---
pub mod pantalla;
// --- L: medida de la interfaz ---
pub mod medir;
// --- fin L ---

use std::cell::RefCell;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use slint::ComponentHandle;
use slint::winit_030::{EventResult, WinitWindowAccessor, winit};

// Dependencias de los paquetes F y H (fase3 §6.1): se declaran desde el
// principio para que Cargo.lock no cambie en cada paquete. Mientras nadie las
// use, esto evita el aviso de Cargo; no enlazan nada que no se llame.
use rfd as _;

use crate::app::{App, Config};
use crate::argumentos::{Argumentos, Encargo, Orden, Pedido};
use crate::escritorio::{Escritorio as _, Permiso};
// --- G ---
use crate::bandeja::EscritorioReal;
use crate::instancia::{Arranque, Instancia};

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
    let mut args = match argumentos::leer(std::env::args_os().skip(1)) {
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
        Orden::PegadoExplorador => pegado_explorador(),
        Orden::Ventana => {
            // --- Fase 4: menús de los exploradores y pegar ---
            preparar_pedido(&mut args);
            // El escritorio real (paquetes G y H) se construye con este permiso.
            let permiso = Permiso::conceder();
            abrir_ventana(&args, permiso)
        }
    }
}

// --- Fase 4: integración con el sistema (docs/diseno/fase4.md §6) ---
/// Rutas absolutas (la primera instancia tiene otra carpeta de trabajo) y
/// `--pegar-en` resuelto: en Windows, los ficheros del portapapeles van a la
/// carpeta (movidos si se cortaron); si no hay, o en Linux y macOS, se abre
/// «Nueva copia» hacia ella.
fn preparar_pedido(args: &mut Argumentos) {
    for r in &mut args.pedido.rutas {
        if let Ok(a) = std::path::absolute(&*r) {
            *r = a;
        }
    }
    let Some(carpeta) = args.pegar_en.take() else {
        return;
    };
    let carpeta = std::path::absolute(&carpeta).unwrap_or(carpeta);
    #[cfg(windows)]
    match copyza_shell::explorador::portapapeles::leer() {
        Ok(Some(c)) => {
            let mut rutas = c.rutas;
            rutas.push(carpeta);
            args.pedido = Pedido {
                encargo: Encargo::Directo,
                mover: args.pedido.mover || c.mover,
                rutas,
            };
            return;
        }
        Ok(None) => {}
        Err(e) => eprintln!("copyza-app: no se pudo leer el portapapeles: {e}"),
    }
    args.pedido = Pedido {
        encargo: Encargo::Hacia,
        mover: args.pedido.mover,
        rutas: vec![carpeta],
    };
}

/// `--pegado-explorador`: el proceso que sustituye Ctrl+V en el Explorador
/// (fase4 §3.3). Sin ventana ni Slint.
fn pegado_explorador() -> ExitCode {
    #[cfg(windows)]
    {
        let Ok(app) = std::env::current_exe() else {
            return ExitCode::from(1);
        };
        let codigo = copyza_shell::explorador::pegado::residente(
            &app,
            &copyza_shell::explorador::Raices::default(),
        );
        ExitCode::from(u8::try_from(codigo).unwrap_or(1))
    }
    #[cfg(not(windows))]
    {
        eprintln!("copyza-app: --pegado-explorador solo existe en Windows");
        ExitCode::from(2)
    }
}
// --- fin Fase 4 ---

fn abrir_ventana(args: &Argumentos, permiso: Permiso) -> ExitCode {
    // La ventana vive mucho y lanza muchas copias: que los búferes grandes
    // del motor vuelvan al sistema al soltarse (memoria tras 100 copias,
    // `docs/benchmarks.md`). Antes de crear ningún hilo.
    copyza_io::preparar_proceso_largo();
    // Una biblioteca del sistema que falta (libxkbcommon-x11, por ejemplo)
    // hace que winit entre en pánico al abrir la ventana: se recoge aquí y se
    // sale con un mensaje y un código, como sin pantalla (fase3 §5.2). El
    // pánico se desenrolla (nunca `abort`), así que no deja volcado.
    let resultado = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        elegir_renderizador().and_then(|()| ventana(args, &permiso))
    }))
    .unwrap_or_else(|panico| {
        let motivo = panico
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| panico.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "pánico sin mensaje".to_owned());
        Err(slint::PlatformError::Other(motivo))
    });
    // --- G: tras un pánico quedaría el icono puesto ---
    bandeja::desconectar();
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
fn ventana(args: &Argumentos, permiso: &Permiso) -> Result<(), slint::PlatformError> {
    // --- G: instancia única ---
    // Antes de la ventana, para que la de un segundo proceso no parpadee (son
    // dos ficheros pequeños). Al medir el arranque no hay otras instancias.
    let instancia = if args.salir_tras_primer_fotograma {
        None
    } else {
        match primera_instancia(&args.pedido) {
            Ok(i) => i,
            Err(Entregada) => return Ok(()),
        }
    };
    // --- fin G ---
    let ajustes = leer_ajustes();
    // El app_id de Wayland y la clase de X11: los del .desktop, para que el
    // escritorio enseñe su icono en la barra y el Dock (ventana-windows).
    // Antes de crear la ventana.
    #[cfg(all(unix, not(target_os = "macos")))]
    if let Err(e) = slint::set_xdg_app_id(ID_ESCRITORIO) {
        eprintln!("copyza-app: no se pudo fijar el app_id: {e}");
    }
    let ui = VentanaPrincipal::new()?;
    // --- F7: soltar sobre el icono de Copyza.app (winit ya puso su delegado) ---
    #[cfg(target_os = "macos")]
    macos::recibir_lo_soltado();
    aplicar_ajustes(&ui, &ajustes);
    // --- K: idioma de los textos de Slint, el mismo que el de Rust ---
    let mut config = Config::con_ajustes(ajustes);
    config.idioma = idioma::elegido(&config.ajustes);
    if let Err(e) = idioma::aplicar(config.idioma) {
        eprintln!("copyza-app: no se pudo elegir el idioma de la interfaz: {e:?}");
    }
    let accion_por_defecto = config.ajustes.al_terminar;
    let app = App::conectar(&ui, config)
        .map_err(|e| slint::PlatformError::Other(format!("no se pudo arrancar el puente: {e}")))?;

    // --- G: bandeja, notificaciones e instancia única ---
    let escritorio = EscritorioReal::nuevo(permiso);
    // --- H: al terminar ---
    // El de G, con lo que expulsa, suspende y apaga de verdad.
    al_terminar::conectar(
        &ui,
        std::sync::Arc::new(al_terminar::ConAccionesReales::nuevo(
            escritorio.clone(),
            permiso,
        )),
        accion_por_defecto,
        app.idioma(),
        al_terminar::Modo::Hilo,
    );
    // --- fin H ---
    app.conectar_escritorio(&ui, escritorio.clone());
    let instancia = Rc::new(RefCell::new(instancia));
    let conectar_g: Rc<dyn Fn()> = {
        let (escritorio, instancia) = (escritorio.clone(), instancia.clone());
        Rc::new(move || tras_primer_fotograma_g(&escritorio, &instancia))
    };
    // --- fin G ---

    // Todo lo que no hace falta para pintar espera al primer fotograma (§2.5).
    let salir = args.salir_tras_primer_fotograma;
    let mut pendiente = Some((app.clone(), args.pedido.clone(), conectar_g.clone()));
    let notificador = ui.window().set_rendering_notifier(move |estado, _| {
        if matches!(estado, slint::RenderingState::AfterRendering)
            && let Some((app, pedido, conectar_g)) = pendiente.take()
        {
            primer_fotograma(salir, app, pedido, conectar_g);
        }
    });
    match notificador {
        // --- F: soltar ficheros (el filtro de winit es uno por ventana) ---
        Ok(()) => {
            let mut soltar = entrada::receptor_soltar(&ui);
            let mut encajar = encajar_en_pantalla(&ui);
            ui.window().on_winit_window_event(move |_, evento| {
                encajar();
                soltar(evento);
                // --- L: medida de la interfaz ---
                medir::evento_winit(evento);
                EventResult::Propagate
            });
        }
        // El renderizador por software no avisa de los fotogramas: se mira
        // el primer `RedrawRequested` de winit (Slint pinta al recibirlo) y
        // se espera a la siguiente vuelta del bucle, cuando ya está pintado.
        // El filtro de winit es uno por ventana: también recibe los ficheros
        // soltados (paquete F).
        Err(slint::SetRenderingNotifierError::Unsupported) => {
            let mut pendiente = Some((app.clone(), args.pedido.clone(), conectar_g.clone()));
            // --- F: soltar ficheros ---
            let mut soltar = entrada::receptor_soltar(&ui);
            let mut encajar = encajar_en_pantalla(&ui);
            ui.window().on_winit_window_event(move |_, evento| {
                encajar();
                soltar(evento);
                // --- L: medida de la interfaz ---
                medir::evento_winit(evento);
                if matches!(evento, winit::event::WindowEvent::RedrawRequested)
                    && let Some((app, pedido, conectar_g)) = pendiente.take()
                {
                    slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                        primer_fotograma(salir, app, pedido, conectar_g);
                    });
                }
                EventResult::Propagate
            });
        }
        Err(e) => return Err(slint::PlatformError::Other(e.to_string())),
    }
    // --- G: con la ventana oculta en la bandeja, el bucle sigue: solo termina
    // con `quit_event_loop` (al cerrarla sin copias o con «Salir»).
    let resultado = ui.show().and_then(|()| {
        let r = slint::run_event_loop_until_quit();
        let _ = ui.hide();
        r
    });
    // Desde aquí, un proceso nuevo ya no debe mandar sus copias a este.
    drop(instancia.borrow_mut().take());
    bandeja::desconectar();
    // --- fin G ---
    // --- R4: la cola de la copia ---
    cola::soltar();
    // --- fin R4 ---
    // Las copias que sigan se cancelan y quedan reanudables por su diario.
    app.cerrar();
    // --- G ---
    escritorio.terminar();
    resultado
}

/// Nombre del .desktop (empaquetado/linux) sin la extensión.
#[cfg(all(unix, not(target_os = "macos")))]
const ID_ESCRITORIO: &str = "io.github.pep3m.copyza";

/// Lo que hay que llamar en cada evento de winit para que, con el primero
/// (la ventana ya existe), se encoja y se centre si no cabe en la pantalla
/// ([`pantalla::encajar_ventana`]). Va en la vuelta siguiente del bucle: no
/// se toca la ventana de winit mientras Slint reparte el evento.
fn encajar_en_pantalla(ui: &VentanaPrincipal) -> impl FnMut() + 'static {
    let mut ui = Some(ui.as_weak());
    move || {
        if let Some(debil) = ui.take() {
            slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                if let Some(ui) = debil.upgrade() {
                    ui.window().with_winit_window(pantalla::encajar_ventana);
                }
            });
        }
    }
}

// --- G: bandeja, notificaciones e instancia única ---
/// Otra instancia se encarga de las rutas.
struct Entregada;

/// Ocupa el sitio de la primera instancia. `None` si no se pudo saber: se
/// sigue como una instancia aparte.
fn primera_instancia(pedido: &Pedido) -> Result<Option<Instancia>, Entregada> {
    let Some(carpeta) = instancia::carpeta_por_defecto() else {
        return Ok(None);
    };
    match instancia::arrancar(&carpeta, pedido, instancia::PLAZO) {
        Arranque::Primera(i) => Ok(Some(i)),
        Arranque::Entregada => Err(Entregada),
        Arranque::Aparte(motivo) => {
            eprintln!("copyza-app: se abre como instancia aparte: {motivo}");
            Ok(None)
        }
    }
}

/// Segundos tras los que la aplicación sale sola: solo para la prueba de humo
/// de `prueba-rama.yml`, que así no puede dejar procesos colgados.
const VAR_PRUEBA: &str = "COPYZA_PRUEBA_ESCRITORIO";

/// El icono de la bandeja y las rutas de otras instancias (§2.5: después del
/// primer fotograma).
fn tras_primer_fotograma_g(
    escritorio: &Arc<EscritorioReal>,
    instancia: &RefCell<Option<Instancia>>,
) {
    escritorio.crear_bandeja();
    if let Some(i) = instancia.borrow_mut().as_mut()
        && let Err(e) = i.escuchar(bandeja::recibir)
    {
        eprintln!("copyza-app: no se atenderá a otras instancias: {e}");
    }
    if let Some(s) = std::env::var(VAR_PRUEBA).ok().and_then(|v| v.parse().ok()) {
        println!("LISTA");
        let escritorio = Arc::clone(escritorio);
        slint::Timer::single_shot(std::time::Duration::from_secs(s), move || {
            println!("BANDEJA {}", escritorio.hay_bandeja());
            let _ = slint::quit_event_loop();
        });
    }
}
// --- fin G ---

/// Lo que se hace tras el primer fotograma: medir y salir, o seguir arrancando.
fn primer_fotograma(salir: bool, app: App, pedido: Pedido, conectar_g: Rc<dyn Fn()>) {
    if salir {
        let ns = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        println!("PRIMER_FOTOGRAMA {ns}");
        let _ = slint::quit_event_loop();
        return;
    }
    slint::Timer::single_shot(std::time::Duration::ZERO, move || {
        // --- L: medida de la interfaz ---
        if let Some(ui) = app.ventana() {
            medir::primer_fotograma(&ui);
        }
        tras_primer_fotograma(&app, pedido);
        // --- G: bandeja, notificaciones e instancia única ---
        conectar_g();
    });
}

/// Arranque diferido (fase3 §2.5): las copias pendientes de reanudar y la
/// copia pedida por argumentos.
fn tras_primer_fotograma(app: &App, pedido: Pedido) {
    app.cargar_pendientes();
    // --- K: «reducir movimiento» del sistema ---
    if let Some(ui) = app.ventana() {
        accesibilidad::leer_movimiento_del_sistema(&ui);
    }
    // --- F7: «Acerca de» (lee el sistema y, si está activado, busca
    // actualizaciones en otro hilo) ---
    if let Some(ui) = app.ventana() {
        acerca::conectar(&ui, app.idioma(), acerca::Rutas::del_sistema());
    }
    // --- Fase 4: copiar, mover o abrir «Nueva copia» ---
    app.hacer(pedido);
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
