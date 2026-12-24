// SPDX-License-Identifier: GPL-3.0-or-later

//! La ventana con tareas de verdad (fase3 §7.D), sin pantalla: el backend de
//! pruebas de Slint con su bucle de eventos (uno por proceso, así que todo va
//! en un solo `#[test]`) y el motor con los dobles de `copyza_core::pruebas`.
//!
//! 1. Una copia de un corpus pequeño: se pausa y se reanuda con los botones
//!    de la tarjeta, termina bien, se exportan sus eventos desde el nivel 3 y
//!    se cierra la tarjeta.
//! 2. Dos copias al mismo «HDD» simulado: la segunda sale «En espera: disco
//!    ocupado por «Copia a «destino-a»»» (R6: el turno es del árbitro del
//!    proceso, que sabe a quién espera) y empieza sola cuando la primera
//!    suelta el disco.
//! 3. Una copia cancelada de otra «sesión» sale al arrancar con «Reanudar» y,
//!    reanudada, termina bien.
//!
//! El ritmo lo marcan compuertas ([`Compuerta`]): la copia se queda a mitad
//! hasta que el test la suelta, así que nada depende de lo rápida que sea la
//! máquina. Los plazos (60 s) solo evitan colgar la batería si algo falla.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use copyza_app::app::{App, Config};
use copyza_app::{TarjetaUi, VentanaPrincipal};
use copyza_core::pruebas::{BackendConLatencia, BackendStd, Compuerta, SistemaStd, disco_simulado};
use copyza_core::{ClaseDisco, Destino, Motor, Opciones, Operacion, Peticion, PoliticaReintentos};
use copyza_vista::{Ajustes, Idioma};
use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use slint::{ComponentHandle, Model, TimerMode};

const PLAZO: Duration = Duration::from_secs(60);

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
        if paso(&ui) {
            h.set(true);
            let _ = slint::quit_event_loop();
        } else if inicio.elapsed() > PLAZO {
            let _ = slint::quit_event_loop();
        }
    });
    if let Err(e) = slint::run_event_loop() {
        panic!("bucle de eventos: {e}");
    }
    reloj.stop();
    hecho.get()
}

fn filas(ui: &VentanaPrincipal) -> Vec<TarjetaUi> {
    ui.get_tarjetas().iter().collect()
}

/// Lo que enseña la ventana, para el mensaje de un test que falla.
fn diagnostico(ui: &VentanaPrincipal) -> String {
    let tarjetas: Vec<String> = filas(ui)
        .iter()
        .map(|r| {
            format!(
                "[{} técnicos={} «{}» terminada={} exportado=«{}»]",
                r.id, r.tecnicos_abierto, r.estado, r.terminada, r.exportado
            )
        })
        .collect();
    let botones: Vec<String> = ElementQuery::from_root(ui)
        .match_descendants()
        .match_accessible_role(AccessibleRole::Button)
        .find_all()
        .iter()
        .filter_map(|b| b.accessible_label().map(|l| l.to_string()))
        .collect();
    format!(
        "tarjetas {tarjetas:?}; botones a la vista {botones:?}; pendientes {}; aviso «{}»",
        ui.get_pendientes().row_count(),
        ui.get_aviso()
    )
}

/// El único botón con ese nombre, si está.
fn boton(ui: &VentanaPrincipal, nombre: &str) -> Option<ElementHandle> {
    let mut v = ElementQuery::from_root(ui)
        .match_descendants()
        .match_accessible_label(nombre)
        .match_accessible_role(AccessibleRole::Button)
        .find_all();
    if v.is_empty() {
        None
    } else {
        Some(v.swap_remove(0))
    }
}

fn pulsar(ui: &VentanaPrincipal, nombre: &str) -> bool {
    match boton(ui, nombre) {
        Some(b) => {
            b.invoke_accessible_default_action();
            true
        }
        None => false,
    }
}

/// `n` ficheros de 64 KiB (cada uno es un lote del motor).
fn sembrar(dir: &Path, n: usize, semilla: u8) {
    std::fs::create_dir_all(dir).expect("carpeta");
    for i in 0..n {
        let datos: Vec<u8> = (0..65_536)
            .map(|j| ((i * 31 + j) as u8).wrapping_add(semilla))
            .collect();
        std::fs::write(dir.join(format!("f{i}.bin")), datos).expect("escribir");
    }
}

/// Mismos ficheros con el mismo contenido.
fn iguales(a: &Path, b: &Path) -> bool {
    let leer = |d: &Path| -> Vec<(PathBuf, Vec<u8>)> {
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
    };
    let (x, y) = (leer(a), leer(b));
    !x.is_empty() && x == y
}

fn config(t: &Path, motor: impl Fn() -> Motor + Send + Sync + 'static) -> Config {
    let mut c = Config::con_ajustes(Ajustes::default());
    c.motor = Arc::new(motor);
    c.carpeta_diarios = Some(t.join("diarios"));
    c.carpeta_eventos = Some(t.join("eventos"));
    c.idioma = Idioma::Es;
    c
}

fn nueva_ventana(c: Config) -> (VentanaPrincipal, App) {
    let ui = match VentanaPrincipal::new() {
        Ok(v) => v,
        Err(e) => panic!("no se pudo crear la ventana: {e}"),
    };
    // Alta, para que la tarjeta con el nivel 3 quepa sin desplazar (la
    // búsqueda por nombre solo ve lo que está a la vista).
    ui.window().set_size(slint::LogicalSize::new(560.0, 1400.0));
    if let Err(e) = ui.show() {
        panic!("no se pudo mostrar la ventana: {e}");
    }
    let app = match App::conectar(&ui, c) {
        Ok(a) => a,
        Err(e) => panic!("no se pudo conectar la aplicación: {e}"),
    };
    (ui, app)
}

/// 1. Pausar, reanudar, terminar, exportar los eventos y cerrar la tarjeta.
fn copia_con_pausa() {
    let t = tempfile::tempdir().expect("tmp");
    let origen = t.path().join("origen");
    sembrar(&origen, 12, 1);
    let destino = t.path().join("destino");
    let compuerta = Compuerta::nueva();
    let backend = Arc::new(
        BackendConLatencia::nuevo(Arc::new(BackendStd::nuevo()), Duration::ZERO)
            .con_compuerta(compuerta.clone()),
    );
    let (ui, app) = nueva_ventana(config(t.path(), move || {
        Motor::con(backend.clone(), Arc::new(SistemaStd::nuevo()))
    }));
    app.copiar(Operacion::Copiar, vec![origen.clone()], destino.clone());

    // Paso a paso, en el bucle de eventos.
    let fase = Rc::new(Cell::new(0));
    let f = fase.clone();
    let c = compuerta.clone();
    let ok = correr(&ui, move |ui| {
        let fila = filas(ui).into_iter().next();
        match f.get() {
            // La copia está a mitad (su primer lote espera en la compuerta):
            // se pausa con el botón de la tarjeta.
            0 => {
                if c.esperar_lote(Duration::ZERO)
                    && fila.is_some_and(|r| r.pausable)
                    && pulsar(ui, "Pausar")
                {
                    f.set(1);
                }
            }
            // En pausa: el botón pasa a «Reanudar»; se suelta la compuerta y
            // se reanuda.
            1 => {
                if fila.is_some_and(|r| r.pausada && r.estado == "En pausa")
                    && boton(ui, "Reanudar").is_some()
                {
                    c.abrir();
                    pulsar(ui, "Reanudar");
                    f.set(2);
                }
            }
            // Termina sola.
            2 => {
                if fila.is_some_and(|r| r.terminada && r.estado.starts_with("Completada en")) {
                    // «Detalles técnicos» y «Exportar eventos».
                    pulsar(ui, "Detalles técnicos");
                    f.set(3);
                }
            }
            3 => {
                if pulsar(ui, "Exportar eventos (JSON)") {
                    f.set(4);
                }
            }
            4 => {
                if fila.is_some_and(|r| r.exportado.contains("eventos guardados en"))
                    && pulsar(ui, "Cerrar la copia")
                {
                    f.set(5);
                }
            }
            _ => return filas(ui).is_empty(),
        }
        false
    });
    assert!(
        ok,
        "la copia con pausa no llegó al final (fase {}): {}",
        fase.get(),
        diagnostico(&ui)
    );
    assert!(
        iguales(&origen, &destino.join("origen")),
        "el destino no es igual al origen"
    );
    let exportados: Vec<_> = std::fs::read_dir(t.path().join("eventos"))
        .map(|l| l.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    assert_eq!(exportados.len(), 1, "{exportados:?}");
    let texto = std::fs::read_to_string(&exportados[0]).unwrap_or_default();
    assert!(texto.lines().count() > 3, "pocos eventos exportados");
    assert!(
        texto.contains("\"pausada\""),
        "falta el estado en pausa en los eventos"
    );
    app.cerrar();
    assert_eq!(app.tareas(), 0);
}

/// 2. Dos copias al mismo HDD simulado: la segunda espera en cola.
fn dos_copias_al_mismo_hdd() {
    let t = tempfile::tempdir().expect("tmp");
    let (a, b) = (t.path().join("a"), t.path().join("b"));
    sembrar(&a, 6, 2);
    sembrar(&b, 6, 3);
    let (da, db) = (t.path().join("destino-a"), t.path().join("destino-b"));
    let compuerta = Compuerta::nueva();
    let backend = Arc::new(
        BackendConLatencia::nuevo(Arc::new(BackendStd::nuevo()), Duration::ZERO)
            .con_compuerta(compuerta.clone()),
    );
    let sistema = Arc::new(
        SistemaStd::nuevo().con_discos(t.path(), vec![disco_simulado("app-cola", ClaseDisco::Hdd)]),
    );
    let (ui, app) = nueva_ventana(config(t.path(), move || {
        Motor::con(backend.clone(), sistema.clone())
    }));
    app.copiar(Operacion::Copiar, vec![a.clone()], da.clone());

    let fase = Rc::new(Cell::new(0));
    let f = fase.clone();
    let c = compuerta.clone();
    let app2 = app.clone();
    let (b2, db2) = (b.clone(), db.clone());
    let ok = correr(&ui, move |ui| {
        let fs = filas(ui);
        match f.get() {
            // La primera tiene el disco (su primer lote espera): se lanza la
            // segunda.
            0 => {
                if c.esperar_lote(Duration::ZERO) {
                    app2.copiar(Operacion::Copiar, vec![b2.clone()], db2.clone());
                    f.set(1);
                }
            }
            // La segunda dice qué disco espera; se suelta la primera.
            1 => {
                // --- R6: dentro del proceso, el turno dice a qué copia
                // espera (y ofrece «Empezar ya») ---
                if fs.len() == 2
                    && fs[1].en_cola
                    && fs[1].empezar_ya
                    && fs[1].estado == "En espera: disco ocupado por «Copia a «destino-a»»"
                {
                    c.abrir();
                    f.set(2);
                }
            }
            // Las dos terminan (la segunda empezó sola).
            _ => {
                return fs.len() == 2
                    && fs
                        .iter()
                        .all(|r| r.terminada && r.estado.starts_with("Completada en"));
            }
        }
        false
    });
    assert!(
        ok,
        "las dos copias al mismo HDD no llegaron al final (fase {}): {}",
        fase.get(),
        diagnostico(&ui)
    );
    assert!(iguales(&a, &da.join("a")));
    assert!(iguales(&b, &db.join("b")));
    app.cerrar();
}

/// 3. Una copia cancelada sale al arrancar con «Reanudar» y termina bien.
fn pendiente_se_reanuda() {
    let t = tempfile::tempdir().expect("tmp");
    let origen = t.path().join("origen");
    sembrar(&origen, 8, 4);
    let destino = t.path().join("destino");
    let diarios = t.path().join("diarios");

    // «Otra sesión»: la copia empieza, se cancela a mitad y deja su diario.
    let compuerta = Compuerta::nueva();
    let backend = BackendConLatencia::nuevo(Arc::new(BackendStd::nuevo()), Duration::ZERO)
        .con_compuerta(compuerta.clone());
    let motor = Motor::con(Arc::new(backend), Arc::new(SistemaStd::nuevo()));
    let tarea = motor
        .iniciar(Peticion {
            operacion: Operacion::Copiar,
            origenes: vec![origen.clone()],
            destino: Destino::Carpeta(destino.clone()),
            opciones: Opciones {
                carpeta_diarios: Some(diarios.clone()),
                reintentos: PoliticaReintentos {
                    intentos: 3,
                    espera_inicial_ms: 5,
                },
                ..Opciones::default()
            },
        })
        .expect("iniciar");
    let eventos = tarea.eventos().clone();
    let vaciar = std::thread::spawn(move || for _ in eventos.iter() {});
    assert!(compuerta.esperar_lote(PLAZO), "la primera copia no empezó");
    tarea.mando().cancelar().expect("cancelar");
    compuerta.abrir();
    let _ = tarea.esperar();
    let _ = vaciar.join();

    let (ui, app) = nueva_ventana(config(t.path(), || {
        Motor::con(Arc::new(BackendStd::nuevo()), Arc::new(SistemaStd::nuevo()))
    }));
    app.cargar_pendientes();
    let fase = Rc::new(Cell::new(0));
    let f = fase.clone();
    let ok = correr(&ui, move |ui| {
        match f.get() {
            0 => {
                let p = ui.get_pendientes();
                if p.row_count() == 1
                    && p.row_data(0).is_some_and(|r| {
                        r.titulo == "Copia a «destino»" && r.detalle.starts_with("Cancelada")
                    })
                    && pulsar(ui, "Reanudar: Copia a «destino»")
                {
                    f.set(1);
                }
            }
            _ => {
                return ui.get_pendientes().row_count() == 0
                    && filas(ui)
                        .first()
                        .is_some_and(|r| r.terminada && r.estado.starts_with("Completada en"));
            }
        }
        false
    });
    assert!(
        ok,
        "la copia pendiente no llegó al final (fase {}): {}",
        fase.get(),
        diagnostico(&ui)
    );
    assert!(iguales(&origen, &destino.join("origen")));
    app.cerrar();
}

#[test]
fn copias_de_verdad_desde_la_ventana() {
    i_slint_backend_testing::init_integration_test_with_system_time();
    copia_con_pausa();
    dos_copias_al_mismo_hdd();
    pendiente_se_reanuda();
}
