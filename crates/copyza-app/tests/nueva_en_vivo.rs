// SPDX-License-Identifier: GPL-3.0-or-later

//! La vista previa desde la interfaz cuadra con la copia real (fase3 §7.F):
//! el mismo escenario que `la_vista_previa_cuadra_con_la_copia_real` de
//! copyza-core (paquete B), pero eligiendo orígenes y destino, pidiendo la
//! vista previa y copiando desde el panel, con el backend de pruebas de
//! Slint y su bucle de eventos (uno por proceso: un solo `#[test]`).
//!
//! 1. Vista previa sin comparar: los de la trampa (mismo tamaño y fecha,
//!    otro contenido) cuentan como idénticos probables.
//! 2. Con «Comparar el contenido»: 6 idénticos confirmados, 7 conflictos que
//!    se saltan, y en la lista «Se salta» están los 13.
//! 3. «Copiar» desde la vista previa: el informe de la copia real (leído del
//!    historial) dice lo mismo que la vista previa, y la vista previa no
//!    escribió nada en el destino.
//! 4. Una vista previa que se cancela no deja hilos ni tareas colgadas.
//!
//! Los plazos (60 s) solo evitan colgar la batería si algo falla.

use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use copyza_app::app::{App, Config};
use copyza_app::escritorio::Dialogo;
use copyza_app::{NuevaUi, VentanaPrincipal, entrada};
use copyza_core::pruebas::{BackendStd, SistemaStd};
use copyza_core::{Filtro, Historial, Motor, Resolucion};
use copyza_vista::decisiones::Recordadas;
use copyza_vista::{Ajustes, Idioma};
use i_slint_backend_testing::{AccessibleRole, ElementQuery};
use slint::{ComponentHandle, Global, Model, TimerMode};

const PLAZO: Duration = Duration::from_secs(60);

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

fn pulsar(ui: &VentanaPrincipal, nombre: &str) {
    let v = ElementQuery::from_root(ui)
        .match_descendants()
        .match_accessible_label(nombre)
        .match_accessible_role(AccessibleRole::Button)
        .find_all();
    match v.into_iter().next() {
        Some(b) => b.invoke_accessible_default_action(),
        None => panic!("no está el botón «{nombre}»"),
    }
}

fn escribir(p: &Path, datos: &[u8]) {
    if let Some(c) = p.parent() {
        fs::create_dir_all(c).expect("carpeta");
    }
    fs::write(p, datos).expect("escribir");
}

fn datos(n: usize, semilla: u64) -> Vec<u8> {
    let mut x = semilla.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

fn fijar_fecha(p: &Path) {
    let t = SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    let f = fs::File::options()
        .read(cfg!(unix))
        .write(cfg!(windows))
        .open(p)
        .expect("abrir para fijar fecha");
    f.set_modified(t).expect("fijar fecha");
}

/// El escenario de copyza-core/tests/fase3.rs: 10 nuevos, 6 idénticos, 4
/// distintos (otro tamaño) y 3 trampas (mismo tamaño y fecha, otro
/// contenido).
fn escenario(t: &Path) -> (PathBuf, PathBuf) {
    let origen = t.join("o");
    let destino = t.join("d");
    for i in 0..10u64 {
        escribir(
            &origen.join(format!("nuevo/n{i}.bin")),
            &datos(1000 + i as usize, i),
        );
    }
    for i in 0..6u64 {
        let rel = format!("igual/i{i}.bin");
        let d = datos(5000, 100 + i);
        escribir(&origen.join(&rel), &d);
        escribir(&destino.join("o").join(&rel), &d);
        fijar_fecha(&origen.join(&rel));
        fijar_fecha(&destino.join("o").join(&rel));
    }
    for i in 0..4u64 {
        let rel = format!("distinto/x{i}.bin");
        escribir(&origen.join(&rel), &datos(3000, 200 + i));
        escribir(&destino.join("o").join(&rel), &datos(10, 300 + i));
    }
    for i in 0..3u64 {
        let rel = format!("trampa/t{i}.bin");
        escribir(&origen.join(&rel), &datos(2000, 400 + i));
        escribir(&destino.join("o").join(&rel), &datos(2000, 500 + i));
        fijar_fecha(&origen.join(&rel));
        fijar_fecha(&destino.join("o").join(&rel));
    }
    (origen, destino)
}

fn ficheros_en(dir: &Path) -> usize {
    let mut n = 0;
    if let Ok(l) = fs::read_dir(dir) {
        for e in l.flatten() {
            let p = e.path();
            if p.is_dir() {
                n += ficheros_en(&p);
            } else {
                n += 1;
            }
        }
    }
    n
}

fn config(t: &Path, origen: PathBuf, destino: PathBuf) -> Config {
    let mut c = Config::con_ajustes(Ajustes {
        conflictos: Resolucion::Saltar,
        ..Ajustes::default()
    });
    c.motor = Arc::new(|| Motor::con(Arc::new(BackendStd::nuevo()), Arc::new(SistemaStd::nuevo())));
    c.carpeta_diarios = Some(t.join("diarios"));
    c.carpeta_eventos = Some(t.join("eventos"));
    c.idioma = Idioma::Es;
    c.recordadas = Recordadas::nueva(Some(t.join("config").join("ajustes.json")));
    // Los «diálogos»: los orígenes y el destino del escenario.
    c.elegir = Some(Arc::new(move |d, respuesta| {
        respuesta(Some(vec![match d {
            Dialogo::Destino => destino.clone(),
            _ => origen.clone(),
        }]));
    }));
    c
}

fn esperar_previa(ui: &VentanaPrincipal) -> i32 {
    assert!(
        correr(ui, |ui| NuevaUi::get(ui).get_estado_previa() >= 2),
        "la vista previa no terminó"
    );
    NuevaUi::get(ui).get_estado_previa()
}

#[test]
fn la_vista_previa_desde_la_interfaz_cuadra_con_la_copia_real() {
    i_slint_backend_testing::init_integration_test_with_system_time();
    let t = tempfile::tempdir().expect("tmp");
    let (origen, destino) = escenario(t.path());
    let antes = ficheros_en(&destino);

    let ui = VentanaPrincipal::new().expect("ventana");
    ui.window().set_size(slint::LogicalSize::new(640.0, 1600.0));
    ui.show().expect("mostrar");
    let app = App::conectar(&ui, config(t.path(), origen, destino.clone())).expect("conectar");
    let g = NuevaUi::get(&ui);

    // Orígenes y destino desde los «diálogos».
    pulsar(&ui, "Abrir ficheros para copiar");
    pulsar(&ui, "Elegir la carpeta de destino");
    assert_eq!(g.get_origenes().row_count(), 1);

    // 1. Sin comparar: 9 idénticos probables.
    pulsar(&ui, "Vista previa");
    assert_eq!(g.get_estado_previa(), 1, "calculando");
    assert_eq!(esperar_previa(&ui), 2, "{}", g.get_progreso_previa());
    let r = entrada::ultimo_resumen().expect("resumen");
    assert_eq!(r.identicos.ficheros, 9);
    assert!(!r.identicos.confirmados);
    let resumen: Vec<String> = g
        .get_resumen_previa()
        .iter()
        .map(|s| s.to_string())
        .collect();
    assert!(
        resumen.iter().any(|l| l.contains("Comparar el contenido")),
        "{resumen:?}"
    );

    // 2. Con «Comparar el contenido».
    pulsar(&ui, "Volver a la nueva copia");
    assert_eq!(g.get_estado_previa(), 0);
    g.set_comparar(true);
    pulsar(&ui, "Vista previa");
    assert_eq!(esperar_previa(&ui), 2, "{}", g.get_progreso_previa());
    let r = entrada::ultimo_resumen().expect("resumen");
    assert!(r.identicos.confirmados);
    assert_eq!(r.identicos.ficheros, 6);
    assert_eq!(r.conflictos.politica, Resolucion::Saltar);
    assert_eq!(r.conflictos.saltar.ficheros, 7);
    assert_eq!(r.problemas.total, 0);
    assert!(r.espacio.cabe);
    assert_eq!(r.copiar.total().ficheros, 10);
    assert_eq!(g.get_filas_copia().row_count(), 10);
    assert_eq!(g.get_filas_salta().row_count(), 13);
    assert_eq!(g.get_filas_falla().row_count(), 0);
    assert_eq!(g.get_pestana_copia(), "Se copia (10)");
    assert_eq!(g.get_pestana_salta(), "Se salta (13)");
    assert!(!g.get_no_cabe());
    // La vista previa no escribió nada.
    assert_eq!(ficheros_en(&destino), antes);

    // 3. Copiar desde la vista previa.
    pulsar(&ui, "Empezar a copiar");
    assert!(!g.get_abierta(), "el panel se cierra al empezar");
    let diarios = t.path().join("diarios");
    let historial = Historial::para_diarios(Some(&diarios)).expect("historial");
    let leer = move || historial.buscar(&Filtro::default()).unwrap_or_default();
    let leer2 = leer.clone();
    assert!(
        correr(&ui, move |_| !leer2().is_empty()),
        "la copia no llegó al historial"
    );
    let entradas = leer();
    assert_eq!(entradas.len(), 1);
    let inf = &entradas[0].informe;
    let total = r.copiar.total();
    assert_eq!(total.ficheros, inf.ficheros, "ficheros");
    assert_eq!(total.bytes, inf.bytes, "bytes");
    assert_eq!(r.identicos.ficheros, inf.acciones.saltados_identicos);
    assert_eq!(
        r.conflictos.saltar.ficheros,
        inf.acciones.saltados_existentes
    );
    assert_eq!(r.copiar.carpetas, inf.acciones.carpetas);
    assert_eq!(ficheros_en(&destino), antes + 10);

    // 4. Una vista previa cancelada (o abandonada al cerrar) no deja nada.
    g.invoke_abrir(false, 0);
    pulsar(&ui, "Elegir la carpeta de destino");
    pulsar(&ui, "Vista previa");
    if g.get_estado_previa() == 1 {
        pulsar(&ui, "Cancelar la vista previa");
        assert_eq!(g.get_estado_previa(), 0);
    }
    pulsar(&ui, "Vista previa");
    app.cerrar();
    assert_eq!(app.tareas(), 0);
    drop(ui);
}
