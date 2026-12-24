// SPDX-License-Identifier: GPL-3.0-or-later

//! La cola de la copia con el motor de verdad (fase3-rediseno §3, paquete
//! R4), sin pantalla: el backend de pruebas de Slint con su bucle de eventos
//! (uno por proceso, así que todo va en un solo `#[test]`) y el motor con
//! los dobles de `copyza_core::pruebas` sobre una carpeta temporal.
//!
//! Con la copia en pausa (su primer lote retenido en una compuerta), desde
//! el panel de la cola: un fichero al principio, dos quitados (y uno de ellos
//! devuelto desde la lista de quitados) y otro metido en el grupo de
//! pequeños. Pasado el plazo de los cambios optimistas, lo que se ve es la
//! instantánea del motor, que lo confirma; al reanudar, la copia termina
//! bien, verificada, con todo copiado menos el quitado.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use copyza_app::app::{App, Config};
use copyza_app::{ColaUi, FilaColaUi, TarjetaUi, VentanaPrincipal};
use copyza_core::pruebas::{BackendConLatencia, BackendStd, Compuerta, SistemaStd};
use copyza_core::{Destino, Motor, Opciones, Operacion, Peticion};
use copyza_vista::{Ajustes, Apertura, Idioma};
use i_slint_backend_testing::{AccessibleRole, ElementQuery};
use slint::{ComponentHandle, Global, Model, TimerMode};

const PLAZO: Duration = Duration::from_secs(60);
/// Los ficheros de 4 KiB o más son «grandes».
const UMBRAL: u64 = 4096;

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
        if paso(&ui) {
            h.set(true);
            let _ = slint::quit_event_loop();
        } else if inicio.elapsed() > PLAZO {
            let _ = slint::quit_event_loop();
        }
    });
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

fn tarjeta(ui: &VentanaPrincipal) -> Option<TarjetaUi> {
    ui.get_tarjetas().iter().next()
}

fn filas(ui: &VentanaPrincipal) -> Vec<FilaColaUi> {
    ColaUi::get(ui).get_filas().iter().collect()
}

fn indice(ui: &VentanaPrincipal, nombre: &str, tipo: i32) -> Option<i32> {
    filas(ui)
        .iter()
        .position(|f| f.nombre == nombre && f.tipo == tipo)
        .and_then(|i| i32::try_from(i).ok())
}

fn grandes(ui: &VentanaPrincipal) -> Vec<String> {
    filas(ui)
        .into_iter()
        .filter(|f| f.tipo == 0)
        .map(|f| f.nombre.to_string())
        .collect()
}

fn en_grupo(ui: &VentanaPrincipal) -> Vec<String> {
    filas(ui)
        .into_iter()
        .filter(|f| f.tipo == 1)
        .map(|f| f.nombre.to_string())
        .collect()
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

fn diagnostico(ui: &VentanaPrincipal) -> String {
    let t = tarjeta(ui).map(|t| format!("«{}» terminada={}", t.estado, t.terminada));
    let f: Vec<String> = filas(ui)
        .iter()
        .map(|f| format!("{}:{}", f.tipo, f.nombre))
        .collect();
    format!(
        "tarjeta {t:?}; cola de «{}» (datos {}): {f:?}",
        ColaUi::get(ui).get_tarea(),
        ColaUi::get(ui).get_hay_datos()
    )
}

/// Ocho grandes (g0 a g7, de 5 a 12 kB) y cuatro pequeños (p0 a p3).
fn sembrar(dir: &Path) {
    std::fs::create_dir_all(dir).expect("carpeta");
    for i in 0..8usize {
        let datos: Vec<u8> = (0..5000 + i * 1000).map(|j| (i * 7 + j) as u8).collect();
        std::fs::write(dir.join(format!("g{i}")), datos).expect("escribir");
    }
    for i in 0..4usize {
        std::fs::write(dir.join(format!("p{i}")), vec![i as u8; 100 + i]).expect("escribir");
    }
}

fn leer(d: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut v: Vec<_> = std::fs::read_dir(d)
        .map(|l| {
            l.flatten()
                .map(|e| {
                    let p = e.path();
                    (
                        PathBuf::from(e.file_name()),
                        std::fs::read(&p).unwrap_or_default(),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

#[test]
fn ordenes_de_cola_con_la_copia_en_pausa() {
    i_slint_backend_testing::init_integration_test_with_system_time();
    let t = tempfile::tempdir().expect("tmp");
    let origen = t.path().join("origen");
    sembrar(&origen);
    let destino = t.path().join("destino");
    let compuerta = Compuerta::nueva();
    let backend = Arc::new(
        BackendConLatencia::nuevo(Arc::new(BackendStd::nuevo()), Duration::ZERO)
            .con_compuerta(compuerta.clone()),
    );
    let mut c = Config::con_ajustes(Ajustes {
        apertura: Apertura::ConGraficaYCola,
        ..Ajustes::default()
    });
    c.motor = Arc::new(move || Motor::con(backend.clone(), Arc::new(SistemaStd::nuevo())));
    c.carpeta_diarios = Some(t.path().join("diarios"));
    c.carpeta_eventos = Some(t.path().join("eventos"));
    c.idioma = Idioma::Es;
    let ui = VentanaPrincipal::new().expect("ventana");
    ui.window().set_size(slint::LogicalSize::new(900.0, 1800.0));
    ui.show().expect("mostrar");
    let app = App::conectar(&ui, c).expect("conectar");
    app.iniciar(Peticion {
        operacion: Operacion::Copiar,
        origenes: vec![origen.clone()],
        destino: Destino::Carpeta(destino.clone()),
        opciones: Opciones {
            hilos: 1,
            umbral_pequeno: UMBRAL,
            carpeta_diarios: Some(t.path().join("diarios")),
            ..Opciones::default()
        },
    });

    let fase = Rc::new(Cell::new(0));
    let desde = Rc::new(Cell::new(Instant::now()));
    let (f, d, comp) = (fase.clone(), desde.clone(), compuerta.clone());
    let ok = correr(&ui, move |ui| {
        let g = ColaUi::get(ui);
        let fila = tarjeta(ui);
        match f.get() {
            // El primer lote espera en la compuerta y la cola ya se ve: se
            // pausa con el botón del detalle.
            0 => {
                if comp.esperar_lote(Duration::ZERO)
                    && g.get_hay_datos()
                    && fila.as_ref().is_some_and(|r| r.pausable)
                    && grandes(ui).len() >= 6
                    && pulsar(ui, "Pausar")
                {
                    f.set(1);
                }
            }
            // En pausa: las órdenes de la cola.
            1 => {
                if !fila.is_some_and(|r| r.pausada) {
                    return false;
                }
                let gs = grandes(ui);
                // El último (el más pequeño de los grandes que esperan), al
                // principio.
                let Some(ultimo) = gs.last().cloned() else {
                    return false;
                };
                let Some(i) = indice(ui, &ultimo, 0) else {
                    return false;
                };
                g.invoke_marcar(i, true);
                g.invoke_al_principio();
                // Dos quitados.
                for n in [&gs[1], &gs[2]] {
                    if let Some(i) = indice(ui, n, 0) {
                        g.invoke_marcar(i, true);
                    }
                }
                g.invoke_quitar();
                // Uno vuelve, desde la lista de quitados.
                g.invoke_plegar_apartados(true);
                if let Some(i) = indice(ui, &gs[2], 4) {
                    g.invoke_devolver(i);
                }
                // Otro, al grupo de pequeños.
                if let Some(i) = indice(ui, &gs[3], 0) {
                    g.invoke_marcar(i, true);
                }
                g.invoke_meter_en_grupo();
                d.set(Instant::now());
                // Se guardan los nombres para comprobarlo: el primero, el
                // quitado, el devuelto y el del grupo.
                NOMBRES.with(|n| {
                    *n.borrow_mut() =
                        vec![ultimo.clone(), gs[1].clone(), gs[2].clone(), gs[3].clone()];
                });
                f.set(2);
            }
            // Pasado el plazo de los cambios optimistas, lo que se ve es lo
            // que dice el motor.
            2 => {
                if d.get().elapsed() < Duration::from_secs(3) {
                    return false;
                }
                let n = NOMBRES.with(|n| n.borrow().clone());
                let gs = grandes(ui);
                let quitado = indice(ui, &n[1], 4).is_some();
                if gs.first() == Some(&n[0])
                    && !gs.contains(&n[1])
                    && gs.contains(&n[2])
                    && !gs.contains(&n[3])
                    && en_grupo(ui).contains(&n[3])
                    && quitado
                {
                    comp.abrir();
                    if pulsar(ui, "Reanudar") {
                        f.set(3);
                    }
                }
            }
            // Termina sola.
            _ => {
                return fila.is_some_and(|r| r.terminada);
            }
        }
        false
    });
    assert!(
        ok,
        "la copia no llegó al final (fase {}): {}",
        fase.get(),
        diagnostico(&ui)
    );
    let fila = tarjeta(&ui).expect("tarjeta");
    assert!(!fila.con_error, "{}", fila.estado);
    assert!(fila.estado.starts_with("Completada"), "{}", fila.estado);
    assert!(
        fila.verificacion.starts_with("Verificado"),
        "«{}»",
        fila.verificacion
    );
    let n = NOMBRES.with(|n| n.borrow().clone());
    // Todo copiado e igual, menos el quitado.
    let mut esperado = leer(&origen);
    esperado.retain(|(p, _)| p != &PathBuf::from(&n[1]));
    assert_eq!(leer(&destino.join("origen")), esperado);
    app.cerrar();
}

thread_local! {
    static NOMBRES: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}
