// SPDX-License-Identifier: GPL-3.0-or-later

//! El panel de conflictos y errores con tareas de verdad (fase3 §7.E), sin
//! pantalla: el backend de pruebas de Slint con su bucle de eventos (uno por
//! proceso, así que todo va en un solo `#[test]`) y el motor con los dobles
//! de `copyza_core::pruebas`.
//!
//! 1. 1 000 conflictos y 100 ficheros nuevos, con la política `preguntar` de
//!    la interfaz: los nuevos se copian sin que nadie decida nada y la tarea
//!    se queda esperando decisiones, con el aviso en el panel. Desde el
//!    panel: uno se salta y el resto se reemplaza para todos con «Recordar
//!    siempre»; la copia termina.
//! 2. La copia siguiente usa la política recordada: el fichero que se saltó
//!    se reemplaza sin preguntar, y `ajustes.json` la guarda.
//! 3. Una copia con dos ficheros que fallan: «Reintentar los fallidos» lanza
//!    una tarea nueva solo con ellos, que termina bien.
//!
//! Los plazos (60 s) solo evitan colgar la batería si algo falla.

use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use copyza_app::app::{App, Config};
use copyza_app::{TarjetaUi, VentanaPrincipal};
use copyza_core::pruebas::{BackendConFallos, BackendStd, Efecto, OpFallo, Regla, SistemaStd};
use copyza_core::{Motor, Operacion, Resolucion};
use copyza_vista::decisiones::Recordadas;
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
        if h.get() {
            let _ = slint::quit_event_loop();
        } else if paso(&ui) {
            h.set(true);
            let _ = slint::quit_event_loop();
        } else if inicio.elapsed() > PLAZO {
            let _ = slint::quit_event_loop();
        }
    });
    // Una salida pendiente de una vuelta anterior (el reloj puede pedir
    // salir dos veces antes de que el bucle pare) termina el bucle en el
    // acto: se vuelve a entrar hasta que el paso diga que sí o pase el plazo
    // (como en `tests/idiomas.rs`). Sin esto, en macOS x86_64 la segunda
    // copia «no terminaba» a los pocos segundos (run 51144654362).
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

fn filas(ui: &VentanaPrincipal) -> Vec<TarjetaUi> {
    ui.get_tarjetas().iter().collect()
}

fn boton(ui: &VentanaPrincipal, nombre: &str, rol: AccessibleRole) -> Option<ElementHandle> {
    let mut v = ElementQuery::from_root(ui)
        .match_descendants()
        .match_accessible_label(nombre)
        .match_accessible_role(rol)
        .find_all();
    if v.is_empty() {
        None
    } else {
        Some(v.swap_remove(0))
    }
}

fn pulsar(ui: &VentanaPrincipal, nombre: &str) -> bool {
    match boton(ui, nombre, AccessibleRole::Button) {
        Some(b) => {
            b.invoke_accessible_default_action();
            true
        }
        None => false,
    }
}

fn leer(p: &Path) -> String {
    std::fs::read_to_string(p).unwrap_or_default()
}

fn ficheros(dir: &Path) -> usize {
    std::fs::read_dir(dir).map(|l| l.count()).unwrap_or(0)
}

fn config(t: &Path, motor: impl Fn() -> Motor + Send + Sync + 'static) -> Config {
    let mut c = Config::con_ajustes(Ajustes::default());
    c.motor = Arc::new(motor);
    c.carpeta_diarios = Some(t.join("diarios"));
    c.carpeta_eventos = Some(t.join("eventos"));
    c.idioma = Idioma::Es;
    // Nunca el `ajustes.json` del usuario.
    c.recordadas = Recordadas::nueva(Some(t.join("config").join("ajustes.json")));
    c
}

fn nueva_ventana(c: Config) -> (VentanaPrincipal, App) {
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

fn motor_std() -> Motor {
    Motor::con(Arc::new(BackendStd::nuevo()), Arc::new(SistemaStd::nuevo()))
}

/// Puntos 1 y 2: mil conflictos que no frenan la copia, decisiones desde el panel
/// y la política recordada en la copia siguiente.
fn mil_conflictos_y_recordar() {
    let t = tempfile::tempdir().expect("tmp");
    let origen = t.path().join("origen");
    let destino = t.path().join("destino");
    let choca = origen.join("choca");
    let nuevos = origen.join("nuevos");
    let choca_d = destino.join("origen").join("choca");
    std::fs::create_dir_all(&choca).expect("carpeta");
    std::fs::create_dir_all(&nuevos).expect("carpeta");
    std::fs::create_dir_all(&choca_d).expect("carpeta");
    for i in 0..1000 {
        std::fs::write(choca.join(format!("c{i}.txt")), format!("nuevo {i}")).expect("escribir");
        std::fs::write(choca_d.join(format!("c{i}.txt")), b"viejo").expect("escribir");
    }
    for i in 0..100 {
        std::fs::write(nuevos.join(format!("n{i}.txt")), format!("n {i}")).expect("escribir");
    }
    let ruta_ajustes = t.path().join("config").join("ajustes.json");
    let (ui, app) = nueva_ventana(config(t.path(), motor_std));
    app.copiar(Operacion::Copiar, vec![origen.clone()], destino.clone());

    let fase = Rc::new(Cell::new(0));
    let f = fase.clone();
    let nuevos_d = destino.join("origen").join("nuevos");
    // Lo que se comprueba dentro del bucle se apunta aquí y se mira fuera
    // (nada de pánicos dentro de un callback de Slint).
    let fallo: Rc<std::cell::RefCell<Option<String>>> = Rc::default();
    let fa = fallo.clone();
    let ra = ruta_ajustes.clone();
    let saltado: Rc<std::cell::RefCell<String>> = Rc::default();
    let sa = saltado.clone();
    let ok = correr(&ui, move |ui| {
        let fallar = |m: String| {
            *fa.borrow_mut() = Some(m);
            true
        };
        let fila = filas(ui).into_iter().next();
        match f.get() {
            // La copia de lo que no choca no espera a nadie: la tarea pasa a
            // esperar decisiones con los 100 nuevos ya en el destino.
            0 => {
                if fila
                    .is_some_and(|r| r.estado == "Esperando tus decisiones" && r.conflictos == 1000)
                {
                    let n = ficheros(&nuevos_d);
                    if n != 100 {
                        return fallar(format!("solo {n} de los 100 nuevos en el destino"));
                    }
                    if !pulsar(ui, "Decidir conflictos: Copia a «destino»") {
                        return fallar("no está «Decidir conflictos»".to_owned());
                    }
                    f.set(1);
                }
            }
            // El panel, con el aviso y las 1 000 filas.
            1 => {
                let p = ui.get_panel_conflictos();
                if ui.get_conflictos().row_count() == 1000 {
                    if !p.esperando || !p.aviso.contains("1\u{a0}000 conflictos") {
                        return fallar(format!("aviso inesperado: «{}»", p.aviso));
                    }
                    // Los conflictos llegan en el orden del escaneo, que es
                    // paralelo: se salta el de la primera fila.
                    let Some(primero) = ui.get_conflictos().row_data(0) else {
                        return fallar("lista vacía".to_owned());
                    };
                    let nombre = format!("Saltar «{}»", primero.nombre);
                    if !pulsar(ui, &nombre) {
                        return fallar(format!("no está «{nombre}»"));
                    }
                    *sa.borrow_mut() = primero.nombre.to_string();
                    if ui.get_conflictos().row_count() != 999 {
                        return fallar("la fila decidida sigue en la lista".to_owned());
                    }
                    f.set(2);
                }
            }
            // El motor confirma el saltado; el resto, reemplazar para todos
            // recordándolo siempre.
            2 => {
                if fila.is_some_and(|r| r.conflictos == 999) {
                    let Some(casilla) = boton(
                        ui,
                        "Recordar siempre (también en las próximas copias)",
                        AccessibleRole::Checkbox,
                    ) else {
                        return fallar("no está «Recordar siempre»".to_owned());
                    };
                    casilla.invoke_accessible_default_action();
                    if !pulsar(ui, "Reemplazar todos") {
                        return fallar("no está «Reemplazar todos»".to_owned());
                    }
                    f.set(3);
                }
            }
            // Termina, y la política queda guardada.
            _ => {
                return fila.is_some_and(|r| r.terminada && r.conflictos == 0)
                    && leer(&ra).contains("\"reemplazar\"");
            }
        }
        false
    });
    if let Some(m) = fallo.borrow().as_ref() {
        panic!("{m}");
    }
    assert!(
        ok,
        "la primera copia no llegó al final (fase {})",
        fase.get()
    );
    let saltado = saltado.borrow().clone();
    for i in 0..1000 {
        let nombre = format!("c{i}.txt");
        let esperado = if nombre == saltado {
            "viejo".to_owned()
        } else {
            format!("nuevo {i}")
        };
        assert_eq!(leer(&choca_d.join(&nombre)), esperado, "{nombre}");
    }
    let guardados = copyza_vista::ajustes::cargar(&ruta_ajustes);
    assert_eq!(guardados.ajustes.conflictos, Resolucion::Reemplazar);

    // 2. La copia siguiente: el saltado sigue chocando, pero ya no se
    // pregunta.
    pulsar(&ui, "Cerrar la tarjeta");
    app.copiar(Operacion::Copiar, vec![origen.clone()], destino.clone());
    let vistos_conflictos = Rc::new(Cell::new(0));
    let v = vistos_conflictos.clone();
    let ok = correr(&ui, move |ui| {
        let Some(fila) = filas(ui).into_iter().next() else {
            return false;
        };
        v.set(v.get().max(fila.conflictos));
        fila.terminada
    });
    assert!(ok, "la segunda copia no terminó");
    assert_eq!(vistos_conflictos.get(), 0, "la segunda copia preguntó");
    let i = saltado
        .trim_start_matches('c')
        .trim_end_matches(".txt")
        .to_owned();
    assert_eq!(leer(&choca_d.join(&saltado)), format!("nuevo {i}"));
    app.cerrar();
}

/// Punto 3, «Reintentar los fallidos»: la primera tarea falla en dos
/// ficheros; la nueva, solo con ellos, termina bien.
fn reintentar_los_fallidos() {
    let t = tempfile::tempdir().expect("tmp");
    let origen = t.path().join("origen");
    let destino = t.path().join("destino");
    std::fs::create_dir_all(origen.join("sub")).expect("carpeta");
    for i in 0..10 {
        std::fs::write(origen.join(format!("f{i}.bin")), format!("f {i}")).expect("escribir");
    }
    std::fs::write(origen.join("malo1.bin"), b"uno").expect("escribir");
    std::fs::write(origen.join("sub").join("malo2.bin"), b"dos").expect("escribir");
    // La primera tarea falla en los «malo»; las siguientes, no.
    let llamadas = Arc::new(AtomicUsize::new(0));
    let l = llamadas.clone();
    let (ui, app) = nueva_ventana(config(t.path(), move || {
        if l.fetch_add(1, Ordering::SeqCst) == 0 {
            let backend = BackendConFallos::nuevo(Arc::new(BackendStd::nuevo())).con(
                Regla::nueva(
                    OpFallo::Copiar,
                    Efecto::Error(std::io::ErrorKind::PermissionDenied),
                )
                .en_ruta("malo"),
            );
            Motor::con(Arc::new(backend), Arc::new(SistemaStd::nuevo()))
        } else {
            motor_std()
        }
    }));
    app.copiar(Operacion::Copiar, vec![origen.clone()], destino.clone());

    let fase = Rc::new(Cell::new(0));
    let f = fase.clone();
    let ok = correr(&ui, move |ui| {
        let tarjetas = filas(ui);
        match f.get() {
            0 => {
                if tarjetas
                    .first()
                    .is_some_and(|r| r.terminada && r.errores == 2)
                    && pulsar(ui, "Ver errores: Copia a «destino»")
                {
                    f.set(1);
                }
            }
            1 => {
                if ui.get_panel_conflictos().puede_reintentar
                    && ui.get_errores_panel().row_count() == 2
                    && pulsar(ui, "Reintentar los fallidos")
                {
                    f.set(2);
                }
            }
            _ => {
                // Las tareas nuevas (una por carpeta de destino) terminan
                // sin errores.
                return tarjetas.len() == 3
                    && tarjetas
                        .iter()
                        .skip(1)
                        .all(|r| r.terminada && r.errores == 0 && !r.con_error);
            }
        }
        false
    });
    assert!(ok, "el reintento no llegó al final (fase {})", fase.get());
    assert_eq!(llamadas.load(Ordering::SeqCst), 3);
    assert_eq!(leer(&destino.join("origen").join("malo1.bin")), "uno");
    assert_eq!(
        leer(&destino.join("origen").join("sub").join("malo2.bin")),
        "dos"
    );
    app.cerrar();
}

#[test]
fn conflictos_con_tareas_de_verdad() {
    i_slint_backend_testing::init_integration_test_with_system_time();
    mil_conflictos_y_recordar();
    reintentar_los_fallidos();
}
