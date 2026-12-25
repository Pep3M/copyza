// SPDX-License-Identifier: GPL-3.0-or-later

//! La ventana con el escritorio falso y copias de verdad (fase3 §2.5 y §7.G),
//! sin pantalla: cerrar la oculta, un segundo «proceso» la vuelve a enseñar y
//! añade su copia, «Salir» pregunta y, al terminar todo, cerrar sale.
//!
//! Todo en un `#[test]`: el bucle de eventos del backend de pruebas es uno por
//! proceso. El ritmo lo marca una compuerta; el plazo solo evita colgarse.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use copyza_app::app::{App, Config};
use copyza_app::argumentos::Pedido;
use copyza_app::escritorio::{EscritorioFalso, Llamada};
use copyza_app::instancia::{Arranque, arrancar};
use copyza_app::{VentanaPrincipal, bandeja};
use copyza_core::pruebas::{BackendConLatencia, BackendStd, Compuerta, SistemaStd};
use copyza_core::{Motor, Operacion};
use copyza_vista::Ajustes;
use i_slint_backend_testing::{AccessibleRole, ElementQuery};
use slint::platform::WindowEvent;
use slint::{ComponentHandle, Model, TimerMode};

const PLAZO: Duration = Duration::from_secs(60);

fn pulsar(ui: &VentanaPrincipal, nombre: &str) -> bool {
    let b = ElementQuery::from_root(ui)
        .match_descendants()
        .match_accessible_label(nombre)
        .match_accessible_role(AccessibleRole::Button)
        .find_first();
    if let Some(b) = &b {
        b.invoke_accessible_default_action();
    }
    b.is_some()
}

#[test]
fn cerrar_ocultar_segunda_instancia_y_salir() {
    i_slint_backend_testing::init_integration_test_with_system_time();
    let t = tempfile::tempdir().expect("tmp");
    let origen = t.path().join("origen");
    std::fs::create_dir_all(&origen).expect("carpeta");
    for i in 0..4 {
        std::fs::write(origen.join(format!("f{i}")), vec![i; 65_536]).expect("escribir");
    }
    let compuerta = Compuerta::nueva();
    let backend = Arc::new(
        BackendConLatencia::nuevo(Arc::new(BackendStd::nuevo()), Duration::ZERO)
            .con_compuerta(compuerta.clone()),
    );
    let mut config = Config::con_ajustes(Ajustes::default());
    config.motor = Arc::new(move || Motor::con(backend.clone(), Arc::new(SistemaStd::nuevo())));
    config.carpeta_diarios = Some(t.path().join("diarios"));

    let ui = VentanaPrincipal::new().expect("ventana");
    ui.window().set_size(slint::LogicalSize::new(560.0, 1400.0));
    let escritorio = Arc::new(EscritorioFalso::nuevo());
    let app = App::conectar(&ui, config).expect("aplicación");
    app.conectar_escritorio(&ui, escritorio.clone());
    ui.show().expect("mostrar");

    let carpeta = t.path().join("instancia");
    let Arranque::Primera(mut instancia) = arrancar(&carpeta, &Pedido::directo(Vec::new()), PLAZO)
    else {
        panic!("debería ser la primera instancia");
    };
    instancia.escuchar(bandeja::recibir).expect("escuchar");
    app.copiar(
        Operacion::Copiar,
        vec![origen.clone()],
        t.path().join("uno"),
    );

    let paso = Rc::new(Cell::new(0));
    let p = paso.clone();
    let entregada = Arc::new(AtomicBool::new(false));
    let (e, segundo_origen, segundo_destino) =
        (entregada.clone(), origen.clone(), t.path().join("dos"));
    let falso = escritorio.clone();
    let debil = ui.as_weak();
    let inicio = Instant::now();
    let reloj = slint::Timer::default();
    reloj.start(TimerMode::Repeated, Duration::from_millis(10), move || {
        let Some(ui) = debil.upgrade() else { return };
        if inicio.elapsed() > PLAZO {
            let _ = slint::quit_event_loop();
            return;
        }
        let cerrar = || ui.window().dispatch_event(WindowEvent::CloseRequested);
        let filas = ui.get_tarjetas();
        let vigila = falso
            .llamadas()
            .iter()
            .any(|l| matches!(l, Llamada::ImpedirSuspension(_)));
        let siguiente = match p.get() {
            0 if vigila && filas.row_count() == 1 => {
                cerrar();
                assert!(!ui.window().is_visible(), "cerrar con copias la oculta");
                let (e, carpeta) = (e.clone(), carpeta.clone());
                let rutas = [segundo_origen.clone(), segundo_destino.clone()];
                std::thread::spawn(move || {
                    let a = arrancar(&carpeta, &Pedido::directo(rutas.to_vec()), PLAZO);
                    e.store(matches!(a, Arranque::Entregada), Ordering::SeqCst);
                });
                1
            }
            1 if ui.window().is_visible() && filas.row_count() == 2 => {
                ui.invoke_salir();
                assert!(ui.get_confirmar_salida());
                2
            }
            2 if pulsar(&ui, "Seguir copiando") => {
                assert!(!ui.get_confirmar_salida());
                compuerta.abrir();
                3
            }
            3 if filas.iter().all(|f| f.terminada) => {
                // Sin copias en marcha, cerrar termina el bucle.
                cerrar();
                4
            }
            n => n,
        };
        p.set(siguiente);
    });
    slint::run_event_loop_until_quit().expect("bucle");
    reloj.stop();
    assert_eq!(paso.get(), 4, "llamadas: {:?}", escritorio.llamadas());
    assert!(entregada.load(Ordering::SeqCst), "el segundo no entregó");
    for d in ["uno", "dos"] {
        let copiado = t.path().join(d).join("origen/f3");
        assert_eq!(std::fs::read(copiado).ok(), Some(vec![3; 65_536]), "{d}");
    }

    let l = escritorio.llamadas();
    let titulos: Vec<&str> = l
        .iter()
        .filter_map(|l| match l {
            Llamada::Notificar(n) => Some(n.titulo.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        titulos,
        [
            "Copyza sigue copiando",
            "Copia terminada",
            "Copia terminada"
        ]
    );
    let ultima = l.iter().rev().find(|l| {
        matches!(
            l,
            Llamada::ImpedirSuspension(_) | Llamada::PermitirSuspension
        )
    });
    assert_eq!(ultima, Some(&Llamada::PermitirSuspension));

    drop(instancia);
    bandeja::desconectar();
    app.cerrar();
}
