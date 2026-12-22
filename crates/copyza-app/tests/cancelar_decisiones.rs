// SPDX-License-Identifier: GPL-3.0-or-later

//! Cancelar desde la ventana una copia que espera decisiones de conflictos
//! (fase3 §7.E) la termina de verdad, sin pantalla: el backend de pruebas de
//! Slint con su bucle de eventos (uno por proceso, así que todo va en un solo
//! `#[test]`) y el motor con los dobles de `copyza_core::pruebas`.
//!
//! Tres casos, cada uno con su ventana y su copia con varios conflictos y la
//! política `preguntar`:
//! 1. Se cancela desde la tarjeta sin abrir el panel ni decidir nada.
//! 2. Se cancela con el panel de conflictos abierto.
//! 3. Con el panel abierto, se decide un conflicto y se cancela en el acto,
//!    sin esperar a que el motor confirme la decisión.
//!
//! En los tres: la tarjeta pasa a «Cancelada» enseguida, la copia termina,
//! no quedan temporales, los destinos sin decidir siguen como estaban, el
//! panel deja de pedir decisiones y cerrar la aplicación no espera a nadie.
//!
//! Plazos: hasta ver «Cancelada», 10 s (es lo que tarda el motor en atender
//! la cancelación, y la instantánea puede llegar ya con el fin, que incluye
//! cerrar las bases redb del diario y del historial: segundos en un runner
//! de Windows cargado, ver `copyza-core/tests/cola_discos.rs`); hasta el
//! fin y para cerrar, 60 s, que solo evitan colgar la batería.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use copyza_app::app::{App, Config};
use copyza_app::{TarjetaUi, VentanaPrincipal};
use copyza_core::pruebas::{BackendStd, SistemaStd};
use copyza_core::{Motor, Operacion, es_temporal};
use copyza_vista::decisiones::Recordadas;
use copyza_vista::{Ajustes, Idioma};
use i_slint_backend_testing::{AccessibleRole, ElementQuery};
use slint::{ComponentHandle, Model, TimerMode};

const PLAZO: Duration = Duration::from_secs(60);
const PLAZO_CANCELADA: Duration = Duration::from_secs(10);
const CONFLICTOS: usize = 8;

/// Corre el bucle de eventos llamando a `paso` cada 10 ms hasta que devuelva
/// `true` (y entonces devuelve `true`) o pase [`PLAZO`] (`false`).
fn correr(
    ui: &VentanaPrincipal,
    mut paso: impl FnMut(&VentanaPrincipal) -> bool + 'static,
) -> bool {
    let hecho = Rc::new(Cell::new(false));
    let inicio = Instant::now();
    let reloj = slint::Timer::default();
    let debil = ui.as_weak();
    let h = hecho.clone();
    reloj.start(TimerMode::Repeated, Duration::from_millis(10), move || {
        let Some(ui) = debil.upgrade() else {
            let _ = slint::quit_event_loop();
            return;
        };
        if h.get() {
            let _ = slint::quit_event_loop();
        } else if paso(&ui) {
            h.set(true);
            let _ = slint::quit_event_loop();
        } else if inicio.elapsed() > PLAZO {
            let _ = slint::quit_event_loop();
        }
    });
    // Una salida pendiente de una vuelta anterior termina el bucle en el
    // acto: se vuelve a entrar hasta que el paso diga que sí o pase el plazo
    // (como en `tests/idiomas.rs`).
    loop {
        if let Err(e) = slint::run_event_loop() {
            panic!("bucle de eventos: {e}");
        }
        if hecho.get() || inicio.elapsed() > PLAZO {
            break;
        }
    }
    reloj.stop();
    hecho.get()
}

fn fila(ui: &VentanaPrincipal) -> Option<TarjetaUi> {
    ui.get_tarjetas().iter().next()
}

fn pulsar(ui: &VentanaPrincipal, nombre: &str) -> bool {
    match ElementQuery::from_root(ui)
        .match_descendants()
        .match_accessible_label(nombre)
        .match_accessible_role(AccessibleRole::Button)
        .find_first()
    {
        Some(b) => {
            b.invoke_accessible_default_action();
            true
        }
        None => false,
    }
}

fn temporales(raiz: &Path) -> Vec<PathBuf> {
    let mut v = Vec::new();
    let mut pila = vec![raiz.to_path_buf()];
    while let Some(d) = pila.pop() {
        let Ok(l) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in l.flatten() {
            if es_temporal(&e.file_name()) {
                v.push(e.path());
            }
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                pila.push(e.path());
            }
        }
    }
    v
}

fn nueva_ventana(t: &Path) -> (VentanaPrincipal, App) {
    // La política por defecto de la interfaz es «preguntar».
    let mut c = Config::con_ajustes(Ajustes::default());
    c.motor = Arc::new(|| Motor::con(Arc::new(BackendStd::nuevo()), Arc::new(SistemaStd::nuevo())));
    c.carpeta_diarios = Some(t.join("diarios"));
    c.carpeta_eventos = Some(t.join("eventos"));
    c.idioma = Idioma::Es;
    c.recordadas = Recordadas::nueva(Some(t.join("config").join("ajustes.json")));
    let ui = match VentanaPrincipal::new() {
        Ok(v) => v,
        Err(e) => panic!("no se pudo crear la ventana: {e}"),
    };
    ui.window().set_size(slint::LogicalSize::new(640.0, 1600.0));
    if let Err(e) = ui.show() {
        panic!("no se pudo mostrar la ventana: {e}");
    }
    let app = match App::conectar(&ui, c) {
        Ok(a) => a,
        Err(e) => panic!("no se pudo conectar la aplicación: {e}"),
    };
    (ui, app)
}

#[derive(Clone, Copy, Debug)]
enum Caso {
    SinPanel,
    ConPanel,
    DecisionAMedias,
}

fn cancelar_esperando_decisiones(caso: Caso) {
    let t = tempfile::tempdir().expect("tmp");
    let origen = t.path().join("origen");
    let destino = t.path().join("destino");
    let choca_d = destino.join("origen");
    std::fs::create_dir_all(&origen).expect("carpeta");
    std::fs::create_dir_all(&choca_d).expect("carpeta");
    for i in 0..CONFLICTOS {
        std::fs::write(origen.join(format!("c{i}.txt")), format!("nuevo {i}")).expect("escribir");
        std::fs::write(choca_d.join(format!("c{i}.txt")), b"viejo").expect("escribir");
    }
    for i in 0..20 {
        std::fs::write(origen.join(format!("n{i}.txt")), format!("n {i}")).expect("escribir");
    }
    let (ui, app) = nueva_ventana(t.path());
    app.copiar(Operacion::Copiar, vec![origen.clone()], destino.clone());

    // Lo que se comprueba dentro del bucle se apunta aquí y se mira fuera
    // (nada de pánicos dentro de un callback de Slint).
    let fallo: Rc<RefCell<Option<String>>> = Rc::default();
    let fase = Rc::new(Cell::new(0));
    let cancelada_en: Rc<Cell<Option<Instant>>> = Rc::default();
    let vista_cancelada: Rc<Cell<Option<Duration>>> = Rc::default();
    let decidido: Rc<RefCell<String>> = Rc::default();
    let (fa, f, ce, vc, de) = (
        fallo.clone(),
        fase.clone(),
        cancelada_en.clone(),
        vista_cancelada.clone(),
        decidido.clone(),
    );
    let ok = correr(&ui, move |ui| {
        let fallar = |m: String| {
            *fa.borrow_mut() = Some(m);
            true
        };
        let fila = fila(ui);
        match f.get() {
            // La copia de lo que no choca termina y la tarea espera.
            0 => {
                if fila.is_some_and(|r| {
                    r.estado == "Esperando tus decisiones" && r.conflictos == CONFLICTOS as i32
                }) {
                    match caso {
                        Caso::SinPanel => f.set(2),
                        Caso::ConPanel | Caso::DecisionAMedias => {
                            if !pulsar(ui, "Decidir conflictos: Copia a «destino»") {
                                return fallar("no está «Decidir conflictos»".to_owned());
                            }
                            f.set(1);
                        }
                    }
                }
            }
            // El panel, con todas las filas.
            1 => {
                if ui.get_conflictos().row_count() == CONFLICTOS {
                    if !ui.get_panel_conflictos().esperando {
                        return fallar("el panel no dice que espera".to_owned());
                    }
                    if let Caso::DecisionAMedias = caso {
                        let Some(primero) = ui.get_conflictos().row_data(0) else {
                            return fallar("lista vacía".to_owned());
                        };
                        let nombre = format!("Reemplazar «{}»", primero.nombre);
                        if !pulsar(ui, &nombre) {
                            return fallar(format!("no está «{nombre}»"));
                        }
                        *de.borrow_mut() = primero.nombre.to_string();
                    }
                    f.set(2);
                    // Se cancela en la misma vuelta: la decisión queda a
                    // medias si el motor aún no la tomó.
                    return cancelar(ui, &ce, &f, &fa);
                }
            }
            2 => return cancelar(ui, &ce, &f, &fa),
            // «Cancelada» enseguida…
            3 => {
                if fila
                    .as_ref()
                    .is_some_and(|r| r.estado.starts_with("Cancelada"))
                {
                    vc.set(ce.get().map(|i| i.elapsed()));
                    f.set(4);
                }
            }
            // … y el fin, con el panel sin pedir nada.
            _ => {
                let p = ui.get_panel_conflictos();
                return fila.is_some_and(|r| r.terminada && !r.cancelable && r.conflictos == 0)
                    && !p.esperando
                    && p.aviso.is_empty();
            }
        }
        false
    });
    if let Some(m) = fallo.borrow().as_ref() {
        panic!("{caso:?}: {m}");
    }
    assert!(ok, "{caso:?}: la copia no terminó (fase {})", fase.get());
    let hasta_cancelada = vista_cancelada.get().expect("medida");
    assert!(
        hasta_cancelada < PLAZO_CANCELADA,
        "{caso:?}: «Cancelada» tardó {hasta_cancelada:?}"
    );
    let r = fila(&ui).expect("tarjeta");
    // Al terminar dice cuánto duró: «Cancelada en 392 ms».
    assert!(r.estado.starts_with("Cancelada"), "{caso:?}: {}", r.estado);
    assert!(!r.con_error, "{caso:?}: una cancelación no es un error");
    assert!(
        temporales(&destino).is_empty(),
        "{caso:?}: {:?}",
        temporales(&destino)
    );
    let decidido = decidido.borrow().clone();
    for i in 0..CONFLICTOS {
        let nombre = format!("c{i}.txt");
        let hay = std::fs::read_to_string(choca_d.join(&nombre)).unwrap_or_default();
        // El decidido a medias puede haberse reemplazado o no; los demás no
        // se tocan.
        if nombre == decidido {
            assert!(
                hay == "viejo" || hay == format!("nuevo {i}"),
                "{nombre}: {hay}"
            );
        } else {
            assert_eq!(hay, "viejo", "{caso:?}: {nombre}");
        }
    }

    // Cerrar la tarjeta suelta la tarea, y cerrar la aplicación no espera a
    // ningún hilo.
    assert!(pulsar(&ui, "Cerrar la tarjeta"), "{caso:?}: sin «Cerrar»");
    let a = app.clone();
    assert!(
        correr(&ui, move |ui| fila(ui).is_none() && a.tareas() == 0),
        "{caso:?}: la tarea no se soltó"
    );
    let cierre = Instant::now();
    app.cerrar();
    assert!(
        cierre.elapsed() < PLAZO,
        "{caso:?}: cerrar tardó {:?}",
        cierre.elapsed()
    );
}

/// Pulsa «Cancelar» en la tarjeta y anota cuándo.
fn cancelar(
    ui: &VentanaPrincipal,
    cuando: &Cell<Option<Instant>>,
    fase: &Cell<i32>,
    fallo: &RefCell<Option<String>>,
) -> bool {
    if !pulsar(ui, "Cancelar") {
        *fallo.borrow_mut() = Some("no está «Cancelar»".to_owned());
        return true;
    }
    cuando.set(Some(Instant::now()));
    fase.set(3);
    false
}

#[test]
fn cancelar_una_copia_que_espera_decisiones() {
    i_slint_backend_testing::init_integration_test_with_system_time();
    cancelar_esperando_decisiones(Caso::SinPanel);
    cancelar_esperando_decisiones(Caso::ConPanel);
    cancelar_esperando_decisiones(Caso::DecisionAMedias);
}
