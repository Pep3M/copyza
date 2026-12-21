// SPDX-License-Identifier: GPL-3.0-or-later

//! La ventana principal se crea sin pantalla y sus elementos se encuentran por
//! su nombre accesible (criterio del paquete A, fase3 §7.A).

mod comun;

use std::cell::Cell;
use std::rc::Rc;

use copyza_app::Tema;
use i_slint_backend_testing::AccessibleRole;
use slint::ComponentHandle;

#[test]
fn sin_copias_enseña_la_zona_para_soltar() {
    let v = comun::ventana();
    comun::mostrar(&v);
    assert!(comun::existe(
        &v,
        "Suelta aquí ficheros o carpetas para copiarlos"
    ));
    assert!(!comun::existe(&v, "Progreso de la copia"));
}

#[test]
fn la_tarjeta_tiene_barra_y_botones_con_nombre() {
    let v = comun::ventana();
    v.set_hay_copia(true);
    v.set_titulo_copia("Copiando a «USB»".into());
    v.set_fraccion(0.42);
    v.set_porcentaje("42".into());
    comun::mostrar(&v);

    let barra = comun::uno(
        &v,
        "Progreso de la copia",
        AccessibleRole::ProgressIndicator,
    );
    assert_eq!(barra.accessible_value().as_deref(), Some("42 %"));
    assert_eq!(barra.accessible_value_minimum(), Some(0.0));
    assert_eq!(barra.accessible_value_maximum(), Some(100.0));

    comun::uno(&v, "Pausar", AccessibleRole::Button);
    comun::uno(&v, "Cancelar", AccessibleRole::Button);
    let detalles = comun::uno(&v, "Detalles", AccessibleRole::Button);
    assert_eq!(detalles.accessible_expandable(), Some(true));
    assert_eq!(detalles.accessible_expanded(), Some(false));
}

#[test]
fn los_botones_llaman_a_su_callback() {
    let v = comun::ventana();
    v.set_hay_copia(true);
    comun::mostrar(&v);

    let pausas = Rc::new(Cell::new(0));
    let cancelaciones = Rc::new(Cell::new(0));
    {
        let pausas = pausas.clone();
        v.on_pausar(move || pausas.set(pausas.get() + 1));
        let cancelaciones = cancelaciones.clone();
        v.on_cancelar(move || cancelaciones.set(cancelaciones.get() + 1));
    }
    comun::uno(&v, "Pausar", AccessibleRole::Button).invoke_accessible_default_action();
    comun::uno(&v, "Cancelar", AccessibleRole::Button).invoke_accessible_default_action();
    assert_eq!(pausas.get(), 1);
    assert_eq!(cancelaciones.get(), 1);

    // En pausa, el mismo botón pasa a llamarse «Reanudar».
    v.set_pausada(true);
    assert!(!comun::existe(&v, "Pausar"));
    comun::uno(&v, "Reanudar", AccessibleRole::Button);
}

#[test]
fn desplegar_cambia_el_estado_accesible() {
    let v = comun::ventana();
    v.set_hay_copia(true);
    comun::mostrar(&v);
    comun::uno(&v, "Detalles", AccessibleRole::Button).invoke_accessible_default_action();
    assert!(v.get_detalle());
    assert_eq!(
        comun::uno(&v, "Detalles", AccessibleRole::Button).accessible_expanded(),
        Some(true)
    );
}

#[test]
fn todo_elemento_interactivo_tiene_nombre() {
    let v = comun::ventana();
    v.set_hay_copia(true);
    comun::mostrar(&v);
    let interactivos = comun::interactivos(&v);
    assert!(!interactivos.is_empty());
    for e in interactivos {
        let nombre = e.accessible_label().unwrap_or_default();
        assert!(
            !nombre.trim().is_empty(),
            "elemento {:?} con rol {:?} sin nombre accesible",
            e.id(),
            e.accessible_role()
        );
    }
}

#[test]
fn reducir_movimiento_anula_las_duraciones() {
    let v = comun::ventana();
    let tema = v.global::<Tema<'_>>();
    assert!(tema.get_rapido() > 0);
    tema.set_reducir_movimiento(true);
    assert_eq!(tema.get_rapido(), 0);
    assert_eq!(tema.get_medio(), 0);
    assert_eq!(tema.get_lento(), 0);
}

#[test]
fn la_barra_se_interpola_y_llega_a_su_valor() {
    let v = comun::ventana();
    v.set_hay_copia(true);
    v.set_fraccion(0.0);
    comun::mostrar(&v);
    v.set_fraccion(1.0);
    comun::avanzar(500);
    // Tras la animación, la barra sigue diciendo su valor al lector.
    v.set_porcentaje("100".into());
    let barra = comun::uno(
        &v,
        "Progreso de la copia",
        AccessibleRole::ProgressIndicator,
    );
    assert_eq!(barra.accessible_value().as_deref(), Some("100 %"));
}
