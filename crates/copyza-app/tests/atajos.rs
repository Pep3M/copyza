// SPDX-License-Identifier: GPL-3.0-or-later

//! Atajos de teclado de la ventana (fase3 §4.4 y §7.F), sin pantalla: cada
//! atajo de la tabla, enviado con `send_key_combo`, llega a su acción. Las
//! acciones se apuntan con callbacks de prueba; lo que hacen ya lo prueban
//! los tests de cada panel.
//!
//! La tecla Control se manda como `Control` también en macOS: allí el
//! backend winit de Slint convierte Cmd en Control antes de entregarla.
//!
//! Las teclas van con `Window::dispatch_event`, la API pública de Slint:
//! `send_key_combo` de `i-slint-backend-testing` está tras su característica
//! `internal`, que no compila desde crates.io (lee fuentes del repositorio de
//! Slint). [`combo`] hace lo mismo: pulsa las teclas en orden y las suelta al
//! revés.

mod comun;

use std::cell::RefCell;
use std::rc::Rc;

use copyza_app::{HistorialUi, NuevaUi, TarjetaUi, VentanaPrincipal};
use i_slint_backend_testing::AccessibleRole;
use slint::platform::WindowEvent;
use slint::{ComponentHandle, Global, ModelRc, VecModel};

const CONTROL: char = '\u{11}';
const MAYUS: char = '\u{10}';
const ESCAPE: char = '\u{1b}';
const SUPR: char = '\u{7f}';
const TAB: char = '\t';

/// Pulsa `teclas` en orden y las suelta en el orden inverso (como
/// `send_key_combo`).
fn send_key_combo(v: &VentanaPrincipal, teclas: impl IntoIterator<Item = char>) {
    let teclas: Vec<char> = teclas.into_iter().collect();
    for &t in &teclas {
        v.window()
            .dispatch_event(WindowEvent::KeyPressed { text: t.into() });
    }
    for &t in teclas.iter().rev() {
        v.window()
            .dispatch_event(WindowEvent::KeyReleased { text: t.into() });
    }
}

/// Escribe `texto` tecla a tecla.
fn send_keyboard_string_sequence(v: &VentanaPrincipal, texto: &str) {
    for c in texto.chars() {
        send_key_combo(v, [c]);
    }
}

type Apuntes = Rc<RefCell<Vec<String>>>;

/// La ventana con todas las acciones apuntadas en `apuntes`.
fn ventana() -> (VentanaPrincipal, Apuntes) {
    let v = comun::ventana();
    let a: Apuntes = Rc::default();
    let n = v.global::<NuevaUi<'_>>();
    let x = a.clone();
    n.on_abrir(move |mover, d| x.borrow_mut().push(format!("nueva {mover} {d}")));
    let x = a.clone();
    n.on_pegar(move |t| x.borrow_mut().push(format!("pegar {t}")));
    let x = a.clone();
    let debil = v.as_weak();
    n.on_cerrar(move || {
        x.borrow_mut().push("cerrar nueva".into());
        if let Some(v) = debil.upgrade() {
            v.global::<NuevaUi<'_>>().set_abierta(false);
        }
    });
    let x = a.clone();
    v.on_pausar_todas(move || x.borrow_mut().push("pausar todas".into()));
    let x = a.clone();
    v.on_abrir_historial(move || x.borrow_mut().push("historial".into()));
    let x = a.clone();
    v.on_abrir_ajustes(move || x.borrow_mut().push("ajustes".into()));
    let x = a.clone();
    v.on_salir(move || x.borrow_mut().push("salir".into()));
    let x = a.clone();
    v.on_pausar(move |id| x.borrow_mut().push(format!("pausar {id}")));
    let x = a.clone();
    v.on_cancelar(move |id| x.borrow_mut().push(format!("cancelar {id}")));
    let x = a.clone();
    HistorialUi::get(&v).on_buscar(move |t| x.borrow_mut().push(format!("buscar {t}")));
    comun::mostrar(&v);
    (v, a)
}

fn tomar(a: &Apuntes) -> Vec<String> {
    std::mem::take(&mut *a.borrow_mut())
}

/// Deja correr los `changed` de Slint.
fn tic() {
    comun::avanzar(16);
}

#[test]
fn ctrl_n_y_ctrl_mayus_n_abren_la_nueva_copia() {
    let (v, a) = ventana();
    send_key_combo(&v, [CONTROL, 'n']);
    send_key_combo(&v, [CONTROL, MAYUS, 'N']);
    assert_eq!(tomar(&a), ["nueva false 0", "nueva true 0"]);
}

#[test]
fn ctrl_mayus_p_pausa_todas_si_hay_activas() {
    let (v, a) = ventana();
    send_key_combo(&v, [CONTROL, MAYUS, 'P']);
    assert!(tomar(&a).is_empty(), "sin copias activas no hace nada");
    v.set_hay_activas(true);
    send_key_combo(&v, [CONTROL, MAYUS, 'P']);
    assert_eq!(tomar(&a), ["pausar todas"]);
}

#[test]
fn ctrl_h_ctrl_coma_y_ctrl_q() {
    let (v, a) = ventana();
    send_key_combo(&v, [CONTROL, 'h']);
    assert!(v.get_historial_abierto());
    // Con el historial abierto no se vuelve a cargar.
    send_key_combo(&v, [CONTROL, 'h']);
    send_key_combo(&v, [CONTROL, ',']);
    send_key_combo(&v, [CONTROL, 'q']);
    assert_eq!(tomar(&a), ["historial", "ajustes", "salir"]);
}

#[test]
fn ctrl_f_abre_el_historial_y_lleva_el_foco_a_la_busqueda() {
    let (v, a) = ventana();
    send_key_combo(&v, [CONTROL, 'f']);
    tic();
    assert!(v.get_historial_abierto());
    send_keyboard_string_sequence(&v, "abc");
    assert_eq!(HistorialUi::get(&v).get_busqueda(), "abc");
    // El foco se va del campo (Tab) y Ctrl+F lo trae otra vez, con el panel
    // ya abierto.
    send_key_combo(&v, [TAB]);
    send_keyboard_string_sequence(&v, "x");
    assert_eq!(HistorialUi::get(&v).get_busqueda(), "abc");
    send_key_combo(&v, [CONTROL, 'f']);
    tic();
    send_keyboard_string_sequence(&v, "d");
    assert_eq!(HistorialUi::get(&v).get_busqueda(), "abcd");
    let a = tomar(&a);
    assert_eq!(a.first().map(String::as_str), Some("historial"));
    assert!(a.contains(&"buscar abcd".to_owned()), "{a:?}");
}

#[test]
fn esc_cierra_el_panel_de_encima() {
    let (v, a) = ventana();
    v.set_historial_abierto(true);
    v.global::<NuevaUi<'_>>().set_abierta(true);
    tic();
    send_key_combo(&v, [ESCAPE]);
    assert_eq!(tomar(&a), ["cerrar nueva"]);
    assert!(v.get_historial_abierto());
    tic();
    send_key_combo(&v, [ESCAPE]);
    assert!(!v.get_historial_abierto());
    // Con todo cerrado, los atajos siguen vivos.
    tic();
    send_key_combo(&v, [CONTROL, 'n']);
    assert_eq!(tomar(&a), ["nueva false 0"]);
}

#[test]
fn ctrl_v_pega_lo_que_hay_en_el_portapapeles() {
    let (v, a) = ventana();
    v.global::<NuevaUi<'_>>().set_abierta(true);
    tic();
    // Se pone texto en el portapapeles de pruebas copiándolo desde el campo
    // del destino (Ctrl+A, Ctrl+C).
    let campo = comun::uno(&v, "Destino", AccessibleRole::TextInput);
    campo.set_accessible_value("file:///tmp/mis%20fotos");
    campo.mock_single_click(slint::platform::PointerEventButton::Left);
    send_key_combo(&v, [CONTROL, 'a']);
    send_key_combo(&v, [CONTROL, 'c']);
    // Con el foco en el campo, Ctrl+V pega en el campo (no en los orígenes).
    send_key_combo(&v, [TAB]);
    tomar(&a);
    send_key_combo(&v, [CONTROL, 'v']);
    assert_eq!(tomar(&a), ["pegar file:///tmp/mis%20fotos"]);
}

fn tarjeta() -> TarjetaUi {
    TarjetaUi {
        id: "00000000000000ab".into(),
        titulo: "Copia a «USB»".into(),
        nombre_accesible: "Copia a «USB», 42 %".into(),
        estado: "Copiando".into(),
        porcentaje: "42".into(),
        pausable: true,
        cancelable: true,
        ..TarjetaUi::default()
    }
}

#[test]
fn espacio_y_supr_sobre_el_detalle_con_el_foco() {
    let (v, a) = ventana();
    v.set_tarjetas(ModelRc::new(VecModel::from(vec![tarjeta()])));
    v.set_fracciones(ModelRc::new(VecModel::from(vec![0.42_f32])));
    tic();
    let estado = comun::uno(&v, "Estado: Copiando", AccessibleRole::Text);
    estado.mock_single_click(slint::platform::PointerEventButton::Left);
    send_key_combo(&v, [' ']);
    send_key_combo(&v, [SUPR]);
    assert_eq!(
        tomar(&a),
        ["pausar 00000000000000ab", "cancelar 00000000000000ab"]
    );
}

// --- R3: Ctrl+1 … Ctrl+3 y Ctrl+RePág / Ctrl+AvPág cambian de pestaña ---
#[test]
fn ctrl_1_a_3_y_ctrl_repag_avpag_cambian_de_pestana() {
    const REPAG: char = '\u{f72c}';
    const AVPAG: char = '\u{f72d}';
    let (v, a) = ventana();
    assert_eq!(v.get_pestana(), 0);
    send_key_combo(&v, [CONTROL, '2']);
    assert_eq!(v.get_pestana(), 1);
    send_key_combo(&v, [CONTROL, '1']);
    assert_eq!(v.get_pestana(), 0);
    send_key_combo(&v, [CONTROL, '3']);
    // Los ajustes se abren con `abrir-ajustes` (aquí, solo se apunta).
    assert_eq!(tomar(&a), ["historial", "ajustes"]);
    send_key_combo(&v, [CONTROL, AVPAG]);
    assert_eq!(v.get_pestana(), 1);
    send_key_combo(&v, [CONTROL, REPAG]);
    assert_eq!(v.get_pestana(), 0);
    send_key_combo(&v, [CONTROL, REPAG]);
    assert_eq!(tomar(&a), ["historial", "ajustes"]);
    // Esc en Registro vuelve a Copias.
    send_key_combo(&v, [CONTROL, '2']);
    tic();
    send_key_combo(&v, [ESCAPE]);
    assert_eq!(v.get_pestana(), 0);
}

#[test]
fn supr_en_un_movimiento_pide_confirmacion_en_la_tarjeta() {
    let (v, a) = ventana();
    // Alta: la búsqueda por nombre no ve lo que queda fuera de la vista.
    v.window().set_size(slint::LogicalSize::new(640.0, 1600.0));
    let t = TarjetaUi {
        mover: true,
        ..tarjeta()
    };
    v.set_tarjetas(ModelRc::new(VecModel::from(vec![t])));
    v.set_fracciones(ModelRc::new(VecModel::from(vec![0.42_f32])));
    tic();
    let enfocar = |v: &VentanaPrincipal| {
        comun::uno(v, "Estado: Copiando", AccessibleRole::Text)
            .mock_single_click(slint::platform::PointerEventButton::Left);
    };
    enfocar(&v);
    send_key_combo(&v, [SUPR]);
    // Esc deja la confirmación y no cierra nada más.
    assert!(comun::existe(&v, "Cancelar el movimiento"));
    send_key_combo(&v, [ESCAPE]);
    assert!(!comun::existe(&v, "Cancelar el movimiento"));
    assert!(tomar(&a).is_empty());
    // «Seguir moviendo» tampoco cancela.
    send_key_combo(&v, [SUPR]);
    comun::uno(&v, "Seguir moviendo", AccessibleRole::Button).invoke_accessible_default_action();
    assert!(tomar(&a).is_empty());
    // El foco vuelve a la tarjeta: Supr otra vez y, confirmado, sí cancela.
    send_key_combo(&v, [SUPR]);
    comun::uno(&v, "Cancelar el movimiento", AccessibleRole::Button)
        .invoke_accessible_default_action();
    assert_eq!(tomar(&a), ["cancelar 00000000000000ab"]);
    assert!(!comun::existe(&v, "Cancelar el movimiento"));
}
