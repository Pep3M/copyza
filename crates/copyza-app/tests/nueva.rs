// SPDX-License-Identifier: GPL-3.0-or-later

//! Panel «Nueva copia» (fase3 §7.F) sin pantalla ni bucle de eventos: los
//! diálogos de elegir rutas son los del escritorio falso (responden en el
//! acto), y el disco solo se toca en directorios temporales.

mod comun;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use copyza_app::app::{App, Config};
use copyza_app::entrada;
use copyza_app::escritorio::{Dialogo, EscritorioFalso, Llamada};
use copyza_app::{FilaPreviaUi, NuevaUi, VentanaPrincipal};
use copyza_core::Motor;
use copyza_core::pruebas::{BackendStd, SistemaStd};
use copyza_vista::decisiones::Recordadas;
use copyza_vista::{Ajustes, Idioma};
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::{ComponentHandle, Global, Model, ModelRc, SharedString, VecModel};

fn config(t: &Path, elegir: entrada::ElegirRutas) -> Config {
    let mut c = Config::con_ajustes(Ajustes::default());
    c.motor = Arc::new(|| Motor::con(Arc::new(BackendStd::nuevo()), Arc::new(SistemaStd::nuevo())));
    c.carpeta_diarios = Some(t.join("diarios"));
    c.carpeta_eventos = Some(t.join("eventos"));
    c.idioma = Idioma::Es;
    c.recordadas = Recordadas::nueva(Some(t.join("config").join("ajustes.json")));
    c.elegir = Some(elegir);
    c
}

/// Ventana conectada con un escritorio falso que responde `rutas` a todos
/// los diálogos.
fn ventana(t: &Path, rutas: Option<Vec<PathBuf>>) -> (VentanaPrincipal, App, Arc<EscritorioFalso>) {
    let v = comun::ventana();
    let falso = Arc::new(EscritorioFalso::nuevo().con_respuesta_dialogo(rutas));
    let app = match App::conectar(&v, config(t, entrada::con_escritorio(falso.clone()))) {
        Ok(a) => a,
        Err(e) => panic!("no se pudo conectar la aplicación: {e}"),
    };
    comun::mostrar(&v);
    (v, app, falso)
}

fn pulsar(v: &VentanaPrincipal, nombre: &str) {
    comun::uno(v, nombre, AccessibleRole::Button).invoke_accessible_default_action();
}

fn origenes(v: &VentanaPrincipal) -> Vec<String> {
    NuevaUi::get(v)
        .get_origenes()
        .iter()
        .map(|o| o.ruta.to_string())
        .collect()
}

fn dentro(v: &VentanaPrincipal, e: &ElementHandle, que: &str) {
    let ancho = v
        .window()
        .size()
        .to_logical(v.window().scale_factor())
        .width;
    let p = e.absolute_position();
    let t = e.size();
    assert!(
        p.x >= 0.0 && p.x + t.width <= ancho + 0.5 && t.width > 0.0,
        "«{que}» se sale de la ventana ({ancho} de ancho): x={} ancho={}",
        p.x,
        t.width
    );
}

fn ruta(t: &Path, rel: &str) -> PathBuf {
    t.join(rel)
}

#[test]
fn abrir_elige_origenes_con_el_dialogo_del_sistema() {
    let t = tempfile::tempdir().expect("tmp");
    let a = ruta(t.path(), "mis fotos");
    let b = ruta(t.path(), "notas.txt");
    let (v, app, falso) = ventana(t.path(), Some(vec![a.clone(), b.clone()]));
    assert!(!NuevaUi::get(&v).get_abierta());
    pulsar(&v, "Abrir ficheros para copiar");
    assert!(NuevaUi::get(&v).get_abierta());
    assert_eq!(
        origenes(&v),
        [a.display().to_string(), b.display().to_string()]
    );
    // Cada origen sale en la lista, con su botón para quitarlo.
    comun::uno(&v, &a.display().to_string(), AccessibleRole::ListItem);
    pulsar(&v, "Quitar: mis fotos");
    assert_eq!(origenes(&v), [b.display().to_string()]);
    // «Añadir carpetas…» pide carpetas y no repite lo que ya está.
    pulsar(&v, "Añadir carpetas…");
    assert_eq!(
        origenes(&v),
        [b.display().to_string(), a.display().to_string()]
    );
    assert_eq!(
        falso.llamadas(),
        [
            Llamada::Elegir(Dialogo::Ficheros),
            Llamada::Elegir(Dialogo::Carpetas)
        ]
    );
    app.cerrar();
}

#[test]
fn el_destino_se_elige_o_se_escribe_y_sin_el_no_se_empieza() {
    let t = tempfile::tempdir().expect("tmp");
    let d = ruta(t.path(), "USB con espacios");
    let (v, app, _) = ventana(t.path(), Some(vec![d.clone()]));
    NuevaUi::get(&v).invoke_abrir(false, -1);
    // Sin orígenes.
    pulsar(&v, "Empezar a copiar");
    assert_eq!(
        NuevaUi::get(&v).get_aviso(),
        "Añade al menos un fichero o una carpeta."
    );
    assert_eq!(app.tareas(), 0);
    entrada::soltar(vec![ruta(t.path(), "a")]);
    // Sin destino.
    pulsar(&v, "Empezar a copiar");
    assert_eq!(NuevaUi::get(&v).get_aviso(), "Elige la carpeta de destino.");
    // Escrito a mano, relativo.
    comun::uno(&v, "Destino", AccessibleRole::TextInput).set_accessible_value("relativa");
    pulsar(&v, "Empezar a copiar");
    assert!(NuevaUi::get(&v).get_aviso().contains("ruta completa"));
    // Con «Elegir…».
    pulsar(&v, "Elegir la carpeta de destino");
    assert_eq!(NuevaUi::get(&v).get_destino(), d.display().to_string());
    assert_eq!(NuevaUi::get(&v).get_aviso(), "");
    app.cerrar();
}

#[test]
fn cancelar_el_dialogo_no_cambia_nada() {
    let t = tempfile::tempdir().expect("tmp");
    let (v, app, falso) = ventana(t.path(), None);
    pulsar(&v, "Abrir ficheros para copiar");
    assert!(NuevaUi::get(&v).get_abierta());
    assert!(origenes(&v).is_empty());
    pulsar(&v, "Elegir la carpeta de destino");
    assert_eq!(NuevaUi::get(&v).get_destino(), "");
    assert_eq!(falso.llamadas().len(), 2);
    app.cerrar();
}

#[test]
fn pegar_y_soltar_rutas_raras() {
    let t = tempfile::tempdir().expect("tmp");
    let (v, app, _) = ventana(t.path(), None);
    let raiz = if cfg!(windows) {
        "file:///C:/"
    } else {
        "file:///"
    };
    let nativa = |s: &str| {
        if cfg!(windows) {
            format!("C:\\{}", s.replace('/', "\\"))
        } else {
            format!("/{s}")
        }
    };
    NuevaUi::get(&v).invoke_pegar(
        format!("copy\n{raiz}tmp/mis%20fotos\n\n# comentario\n{raiz}tmp/%C3%B1and%C3%BA.txt\n")
            .into(),
    );
    assert!(NuevaUi::get(&v).get_abierta());
    assert_eq!(
        origenes(&v),
        [nativa("tmp/mis fotos"), nativa("tmp/ñandú.txt")]
    );
    // Lo que no son rutas no se añade y se dice.
    NuevaUi::get(&v).invoke_pegar("hola, esto es un texto".into());
    assert!(NuevaUi::get(&v).get_aviso().contains("no son rutas"));
    assert_eq!(origenes(&v).len(), 2);
    // Soltar suma (sin repetir) y quita el aviso.
    entrada::soltar(vec![
        PathBuf::from(nativa("tmp/mis fotos")),
        PathBuf::from(nativa("x y")),
    ]);
    assert_eq!(origenes(&v).len(), 3);
    assert_eq!(NuevaUi::get(&v).get_aviso(), "");
    // Cerrar olvida lo elegido.
    pulsar(&v, "Cerrar la nueva copia");
    assert!(!NuevaUi::get(&v).get_abierta());
    assert!(origenes(&v).is_empty());
    app.cerrar();
}

#[test]
fn en_wayland_la_zona_ofrece_abrir_y_pegar() {
    let t = tempfile::tempdir().expect("tmp");
    let (v, app, _) = ventana(t.path(), None);
    NuevaUi::get(&v).set_soltar_disponible(true);
    assert!(comun::existe(
        &v,
        "Suelta aquí ficheros o carpetas para copiarlos"
    ));
    NuevaUi::get(&v).set_soltar_disponible(false);
    assert!(!comun::existe(
        &v,
        "Suelta aquí ficheros o carpetas para copiarlos"
    ));
    assert!(comun::existe(
        &v,
        "Aquí no se pueden soltar ficheros (Wayland): usa «Abrir…» o pega sus rutas (Ctrl+V)"
    ));
    pulsar(&v, "Abrir ficheros para copiar");
    pulsar(&v, "Cerrar la nueva copia");
    pulsar(&v, "Pegar rutas del portapapeles");
    app.cerrar();
}

#[test]
fn rutas_largas_no_empujan_los_botones_fuera() {
    let t = tempfile::tempdir().expect("tmp");
    let largo = "carpeta-con-un-nombre-muy-largo-y-sin-espacios-".repeat(8);
    let o = t.path().join(&largo).join(format!("{largo}.jpg"));
    let d = t.path().join(&largo);
    let (v, app, _) = ventana(t.path(), Some(vec![o.clone()]));
    v.window().set_size(slint::LogicalSize::new(480.0, 1200.0));
    pulsar(&v, "Abrir ficheros para copiar");
    comun::uno(&v, "Destino", AccessibleRole::TextInput)
        .set_accessible_value(d.display().to_string());
    NuevaUi::get(&v).set_aviso(format!("Un aviso largo: {largo}").into());
    comun::avanzar(16);
    for nombre in [
        "Empezar a copiar",
        "Vista previa",
        "Elegir la carpeta de destino",
        "Añadir ficheros…",
        "Añadir carpetas…",
        "Cerrar la nueva copia",
        &format!("Quitar: {largo}.jpg"),
    ] {
        dentro(&v, &comun::uno(&v, nombre, AccessibleRole::Button), nombre);
    }
    dentro(
        &v,
        &comun::uno(&v, "Destino", AccessibleRole::TextInput),
        "Destino",
    );
    app.cerrar();
}

#[test]
fn todo_lo_interactivo_del_panel_tiene_nombre() {
    let t = tempfile::tempdir().expect("tmp");
    let (v, app, _) = ventana(t.path(), Some(vec![t.path().join("a")]));
    pulsar(&v, "Abrir ficheros para copiar");
    for e in comun::interactivos(&v) {
        let nombre = e.accessible_label().unwrap_or_default();
        assert!(
            !nombre.trim().is_empty(),
            "{:?} con rol {:?} sin nombre",
            e.id(),
            e.accessible_role()
        );
    }
    // La casilla de comparar se marca desde el lector de pantalla.
    let casilla = comun::uno(
        &v,
        "Comparar el contenido en la vista previa (lento: lee los dos lados)",
        AccessibleRole::Checkbox,
    );
    casilla.invoke_accessible_default_action();
    assert!(NuevaUi::get(&v).get_comparar());
    // «Mover» cambia el título y el botón principal.
    pulsar(&v, "Mover");
    assert!(NuevaUi::get(&v).get_mover());
    comun::uno(&v, "Empezar a mover", AccessibleRole::Button);
    app.cerrar();
}

#[test]
fn la_vista_previa_con_nombres_largos_cabe_y_cambia_de_lista() {
    let t = tempfile::tempdir().expect("tmp");
    let (v, app, _) = ventana(t.path(), None);
    v.window().set_size(slint::LogicalSize::new(480.0, 1200.0));
    let largo = "nombre-de-fichero-muy-largo-y-sin-espacios-".repeat(8);
    let g = NuevaUi::get(&v);
    g.set_abierta(true);
    let fila = |n: &str| FilaPreviaUi {
        nombre: n.into(),
        detalle: format!("1,0 kB · /destino/{largo}").into(),
        ruta: format!("/origen/{n}").into(),
    };
    g.set_resumen_previa(ModelRc::new(VecModel::from(vec![SharedString::from(
        format!("Se copian 3 ficheros en {largo}"),
    )])));
    g.set_filas_copia(ModelRc::new(VecModel::from(vec![fila(&largo)])));
    g.set_filas_salta(ModelRc::new(VecModel::from(vec![fila("igual.bin")])));
    g.set_pestana_copia("Se copia (1)".into());
    g.set_pestana_salta("Se salta (1)".into());
    g.set_pestana_falla("Falla (0)".into());
    g.set_no_cabe(true);
    g.set_estado_previa(2);
    comun::avanzar(16);
    for nombre in [
        "Empezar a copiar",
        "Volver a la nueva copia",
        "Cerrar la vista previa",
    ] {
        dentro(&v, &comun::uno(&v, nombre, AccessibleRole::Button), nombre);
    }
    dentro(
        &v,
        &comun::uno(&v, "Se copia (1)", AccessibleRole::Tab),
        "Se copia (1)",
    );
    assert!(comun::existe(
        &v,
        "No cabe en el destino: la copia se pausará cuando se llene."
    ));
    let item = format!("/origen/{largo}: 1,0 kB · /destino/{largo}");
    assert!(comun::existe(&v, &item));
    comun::uno(&v, "Se salta (1)", AccessibleRole::Tab).invoke_accessible_default_action();
    assert_eq!(g.get_lista_previa(), 1);
    assert!(comun::existe(
        &v,
        &format!("/origen/igual.bin: 1,0 kB · /destino/{largo}")
    ));
    for e in comun::interactivos(&v) {
        assert!(!e.accessible_label().unwrap_or_default().trim().is_empty());
    }
    // «Volver» deja la vista previa y vuelve al panel.
    comun::uno(&v, "Volver a la nueva copia", AccessibleRole::Button)
        .invoke_accessible_default_action();
    assert_eq!(g.get_estado_previa(), 0);
    app.cerrar();
}
