// SPDX-License-Identifier: GPL-3.0-or-later

//! Arnés de los tests sin pantalla de copyza-app (fase3 §5.1, capa 2).
//!
//! Usa el backend de pruebas de Slint: no abre ventanas ni toca OpenGL, el
//! tiempo es simulado y los elementos se buscan por su rol y su nombre
//! accesibles. Reglas (§5.2): nada de índices sobre resultados de búsqueda
//! (un elemento que no aparece es un `assert!` con mensaje, no un pánico por
//! índice) y ningún test lanza el binario con ventana.

#![allow(dead_code)] // cada fichero de tests usa una parte del arnés

use std::cell::Cell;
use std::time::Duration;

use copyza_app::VentanaPrincipal;
use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use slint::ComponentHandle;

thread_local! {
    static INICIADO: Cell<bool> = const { Cell::new(false) };
}

/// Activa el backend de pruebas en este hilo (una vez por hilo: el contexto
/// de Slint es local a cada hilo y el arnés de tests usa un hilo por test,
/// salvo con `--test-threads=1`, que los corre todos en el mismo).
pub fn iniciar() {
    INICIADO.with(|i| {
        if !i.replace(true) {
            i_slint_backend_testing::init_no_event_loop();
        }
    });
}

/// Crea la ventana principal con el backend de pruebas.
pub fn ventana() -> VentanaPrincipal {
    iniciar();
    match VentanaPrincipal::new() {
        Ok(v) => v,
        Err(e) => panic!("no se pudo crear la ventana con el backend de pruebas: {e}"),
    }
}

/// Avanza el reloj simulado (animaciones y temporizadores).
pub fn avanzar(ms: u64) {
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(ms));
}

/// Una vuelta del bucle de eventos simulado, sin avanzar el reloj:
/// temporizadores vencidos y `changed` pendientes, como los que corre la
/// ventana antes de pintar. Con el backend de pruebas nadie pinta, así que
/// cada búsqueda de abajo la da antes de mirar: lo que depende de un
/// `changed` (el tamaño y el alto del contenido de la columna y del
/// detalle, fase3-rediseno §6) ya está al día, como en pantalla.
pub fn asentar() {
    // `mock_elapsed_time` con 0 ms: temporizadores vencidos, `changed` y
    // las filas de las listas que el cambio deja a la vista.
    avanzar(0);
}

/// Quita los repetidos: la búsqueda de Slint 1.19 puede devolver el mismo
/// elemento varias veces cuando está dentro de un `if` o de un componente.
/// Dos resultados son el mismo si coinciden en tipo, rol, posición y tamaño.
fn sin_repetidos(elementos: Vec<ElementHandle>) -> Vec<ElementHandle> {
    let mut vistos = Vec::new();
    let mut unicos = Vec::new();
    for e in elementos {
        let p = e.absolute_position();
        let t = e.size();
        let clave = (
            e.type_name().map(|n| n.to_string()),
            e.accessible_role(),
            p.x.to_bits(),
            p.y.to_bits(),
            t.width.to_bits(),
            t.height.to_bits(),
        );
        if !vistos.contains(&clave) {
            vistos.push(clave);
            unicos.push(e);
        }
    }
    unicos
}

/// Todos los elementos con ese nombre accesible.
pub fn todos(ventana: &VentanaPrincipal, nombre: &str) -> Vec<ElementHandle> {
    asentar();
    sin_repetidos(ElementHandle::find_by_accessible_label(ventana, nombre).collect())
}

/// El único elemento con ese nombre y ese rol; falla con un mensaje claro si
/// no hay ninguno o hay más de uno.
pub fn uno(ventana: &VentanaPrincipal, nombre: &str, rol: AccessibleRole) -> ElementHandle {
    asentar();
    let encontrados = sin_repetidos(
        ElementQuery::from_root(ventana)
            .match_descendants()
            .match_accessible_label(nombre)
            .match_accessible_role(rol)
            .find_all(),
    );
    assert!(
        encontrados.len() == 1,
        "se esperaba un elemento «{nombre}» con rol {rol:?} y hay {}",
        encontrados.len()
    );
    match encontrados.into_iter().next() {
        Some(e) => e,
        None => panic!("«{nombre}» desapareció"),
    }
}

/// `true` si hay algún elemento con ese nombre accesible.
pub fn existe(ventana: &VentanaPrincipal, nombre: &str) -> bool {
    !todos(ventana, nombre).is_empty()
}

/// Todos los elementos con rol interactivo, para comprobar que tienen nombre.
pub fn interactivos(ventana: &VentanaPrincipal) -> Vec<ElementHandle> {
    asentar();
    let roles = [
        AccessibleRole::Button,
        AccessibleRole::Checkbox,
        AccessibleRole::Combobox,
        AccessibleRole::Slider,
        AccessibleRole::Spinbox,
        AccessibleRole::Switch,
        AccessibleRole::Tab,
        AccessibleRole::TextInput,
    ];
    sin_repetidos(
        roles
            .into_iter()
            .flat_map(|rol| {
                ElementQuery::from_root(ventana)
                    .match_descendants()
                    .match_accessible_role(rol)
                    .find_all()
            })
            .collect(),
    )
}

/// Todos los elementos con algún rol accesible (lo que ve el lector de
/// pantalla), rol a rol. Ojo: `ElementQuery::from_root` ya busca entre los
/// descendientes, y un `match_descendants()` más deja fuera a los hijos
/// directos de la ventana (como la región viva).
pub fn con_rol(ventana: &VentanaPrincipal) -> Vec<ElementHandle> {
    asentar();
    let roles = [
        AccessibleRole::Button,
        AccessibleRole::Checkbox,
        AccessibleRole::Combobox,
        AccessibleRole::Groupbox,
        AccessibleRole::Image,
        AccessibleRole::List,
        AccessibleRole::Slider,
        AccessibleRole::Spinbox,
        AccessibleRole::Tab,
        AccessibleRole::TabList,
        AccessibleRole::TabPanel,
        AccessibleRole::Text,
        AccessibleRole::Table,
        AccessibleRole::Tree,
        AccessibleRole::ProgressIndicator,
        AccessibleRole::TextInput,
        AccessibleRole::Switch,
        AccessibleRole::ListItem,
        AccessibleRole::RadioButton,
        AccessibleRole::RadioGroup,
        AccessibleRole::WindowTitleBar,
        AccessibleRole::Banner,
        AccessibleRole::Complementary,
        AccessibleRole::ContentInfo,
        AccessibleRole::Form,
        AccessibleRole::Main,
        AccessibleRole::Navigation,
        AccessibleRole::Region,
        AccessibleRole::Search,
    ];
    sin_repetidos(
        roles
            .into_iter()
            .flat_map(|rol| {
                ElementQuery::from_root(ventana)
                    .match_accessible_role(rol)
                    .find_all()
            })
            .collect(),
    )
}

/// Muestra la ventana en el backend de pruebas (sin pantalla).
pub fn mostrar(ventana: &VentanaPrincipal) {
    if let Err(e) = ventana.show() {
        panic!("no se pudo mostrar la ventana con el backend de pruebas: {e}");
    }
}
