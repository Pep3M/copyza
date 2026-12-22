// SPDX-License-Identifier: GPL-3.0-or-later

//! Panel del historial sin pantalla (fase3 §7.I): lista, búsqueda, detalle,
//! exportar con el diálogo del escritorio falso y borrar. Los trabajos van
//! «en línea» porque el backend de pruebas no tiene bucle de eventos.

mod comun;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use copyza_app::escritorio::{Dialogo, EscritorioFalso, Llamada};
use copyza_app::historial::{Trabajos, abrir, con_escritorio, conectar, conectar_ventana};
use copyza_app::{HistorialUi, VentanaHistorial};
use copyza_core::{
    Destino, Entorno, EntradaHistorial, Historial, Informe, InformeExportado, Opciones, Operacion,
    Peticion, Resultado, ResumenAcciones,
};
use copyza_vista::Idioma;
use copyza_vista::fecha::Zona;
use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use slint::{ComponentHandle, Model};

/// Una hora por delante de UTC, sea cual sea la zona de la máquina.
const ZONA: Zona = Zona::Reglas(|_| 3600);

fn entrada(n: u64, origen: &str, destino: &str, resultado: Resultado) -> EntradaHistorial {
    let p = Peticion {
        operacion: Operacion::Copiar,
        origenes: vec![PathBuf::from(origen)],
        destino: Destino::Carpeta(PathBuf::from(destino)),
        opciones: Opciones::default(),
    };
    let i = Informe {
        id_tarea: format!("{n:016x}"),
        resultado,
        estado: copyza_core::EstadoTarea::Terminada,
        inicio_ms: 1_766_322_300_000 + i64::try_from(n).unwrap_or(0) * 60_000,
        duracion_ms: 80_000,
        ficheros: 1_234,
        bytes: 3_400_000_000,
        bytes_verificados: 3_400_000_000,
        velocidad_media: 42_500_000,
        acciones: ResumenAcciones::default(),
        avisos: 0,
        errores: Vec::new(),
    };
    EntradaHistorial::nueva(&p, &i, Entorno::default())
}

fn ventana() -> VentanaHistorial {
    comun::iniciar();
    match VentanaHistorial::new() {
        Ok(v) => v,
        Err(e) => panic!("no se pudo crear la ventana del historial: {e}"),
    }
}

fn mostrar(v: &VentanaHistorial) {
    if let Err(e) = v.show() {
        panic!("no se pudo mostrar la ventana: {e}");
    }
}

fn buscar_todos(v: &VentanaHistorial, nombre: &str, rol: AccessibleRole) -> Vec<ElementHandle> {
    let mut vistos = Vec::new();
    let mut unicos = Vec::new();
    for e in ElementQuery::from_root(v)
        .match_descendants()
        .match_accessible_label(nombre)
        .match_accessible_role(rol)
        .find_all()
    {
        let p = e.absolute_position();
        let clave = (p.x.to_bits(), p.y.to_bits());
        if !vistos.contains(&clave) {
            vistos.push(clave);
            unicos.push(e);
        }
    }
    unicos
}

#[track_caller]
fn uno(v: &VentanaHistorial, nombre: &str, rol: AccessibleRole) -> ElementHandle {
    let mut todos = buscar_todos(v, nombre, rol);
    assert!(
        todos.len() == 1,
        "se esperaba un «{nombre}» con rol {rol:?} y hay {}",
        todos.len()
    );
    match todos.pop() {
        Some(e) => e,
        None => panic!("«{nombre}» desapareció"),
    }
}

fn existe(v: &VentanaHistorial, nombre: &str) -> bool {
    ElementHandle::find_by_accessible_label(v, nombre)
        .next()
        .is_some()
}

fn preparar(dir: &Path, entradas: &[EntradaHistorial]) -> Historial {
    let h = Historial::en(dir.join("historial"));
    if !entradas.is_empty() {
        h.anotar_varias(entradas).expect("anotar");
    }
    h
}

#[test]
fn sin_copias_lo_dice() {
    let t = tempfile::tempdir().expect("tmp");
    let h = preparar(t.path(), &[]);
    let v = ventana();
    conectar(
        &v,
        h,
        con_escritorio(Arc::new(EscritorioFalso::nuevo())),
        Idioma::Es,
        ZONA,
        Trabajos::EnLinea,
    );
    abrir(&v);
    mostrar(&v);
    assert!(existe(&v, "Aún no hay copias en el historial."));
    assert_eq!(v.global::<HistorialUi<'_>>().get_cuenta(), "0 copias");
}

#[test]
fn lista_busca_abre_exporta_y_borra() {
    let t = tempfile::tempdir().expect("tmp");
    let entradas = [
        entrada(1, "/home/ana/Fotos", "/media/usb", Resultado::Completada),
        entrada(
            2,
            "/home/ana/Música",
            "/mnt/nas",
            Resultado::CompletadaConErrores,
        ),
        entrada(
            3,
            "/home/ana/Documentos",
            "/media/usb",
            Resultado::Cancelada,
        ),
    ];
    let h = preparar(t.path(), &entradas);
    let informes = t.path().join("informes");
    let escritorio =
        Arc::new(EscritorioFalso::nuevo().con_respuesta_dialogo(Some(vec![informes.clone()])));
    let v = ventana();
    conectar(
        &v,
        h.clone(),
        con_escritorio(escritorio.clone()),
        Idioma::Es,
        ZONA,
        Trabajos::EnLinea,
    );
    abrir(&v);
    mostrar(&v);
    let g = v.global::<HistorialUi<'_>>();

    // La lista, de la más reciente a la más antigua.
    assert_eq!(g.get_cuenta(), "3 copias");
    let titulos: Vec<String> = g.get_filas().iter().map(|f| f.titulo.to_string()).collect();
    assert_eq!(
        titulos,
        [
            "Copiar Documentos → usb",
            "Copiar Música → nas",
            "Copiar Fotos → usb"
        ]
    );
    let fila_fotos = copyza_vista::historial::fila(&entradas[0], Idioma::Es, ZONA);
    let fecha = g.get_filas().row_data(2).map(|f| f.fecha.to_string());
    assert_eq!(fecha.as_deref(), Some("21/12/2025 14:06"));

    // Buscar escribiendo en el campo (acción de fijar valor accesible).
    let campo = uno(&v, "Buscar en el historial", AccessibleRole::TextInput);
    campo.set_accessible_value("usb");
    assert_eq!(g.get_cuenta(), "2 de 3 copias");
    campo.set_accessible_value("FOTOS");
    assert_eq!(g.get_cuenta(), "1 de 3 copias");
    comun::avanzar(50);

    // Abrir la fila con la acción por defecto del lector de pantalla.
    let fila = uno(&v, &fila_fotos.accesible, AccessibleRole::ListItem);
    fila.invoke_accessible_default_action();
    assert_eq!(g.get_elegida(), entradas[0].clave.as_str());
    assert_eq!(g.get_detalle_titulo(), "Copiar Fotos → usb");
    let datos: Vec<(String, String)> = g
        .get_detalle_datos()
        .iter()
        .map(|d| (d.etiqueta.to_string(), d.valor.to_string()))
        .collect();
    assert!(
        datos.contains(&("Resultado".to_owned(), "Completada".to_owned())),
        "{datos:?}"
    );
    comun::avanzar(50);
    assert!(existe(&v, "Resultado: Completada"));

    // Exportar: el escritorio falso responde con la carpeta.
    uno(&v, "Exportar informe", AccessibleRole::Button).invoke_accessible_default_action();
    assert_eq!(
        escritorio.llamadas(),
        vec![Llamada::Elegir(Dialogo::Destino)]
    );
    let json = informes.join(format!("copyza-informe-{}.json", entradas[0].clave));
    let leido: InformeExportado =
        serde_json::from_slice(&std::fs::read(&json).expect("json exportado")).expect("serde");
    assert_eq!(leido.informe, entradas[0].informe);
    assert!(json.with_extension("txt").is_file());
    assert!(
        g.get_aviso().starts_with("Informe guardado en"),
        "{}",
        g.get_aviso()
    );
    assert!(!g.get_aviso_error());

    // Volver y Esc.
    uno(&v, "Volver a la lista", AccessibleRole::Button).invoke_accessible_default_action();
    assert_eq!(g.get_elegida(), "");

    // Borrar desde el detalle.
    g.invoke_elegir(entradas[0].clave.as_str().into());
    comun::avanzar(50);
    uno(&v, "Borrar del historial", AccessibleRole::Button).invoke_accessible_default_action();
    assert_eq!(g.get_elegida(), "");
    assert_eq!(g.get_cuenta(), "0 de 2 copias");
    assert_eq!(h.cargar().expect("cargar").len(), 2);
    // La búsqueda se conserva al volver a la lista (el campo es otro: la
    // lista se vuelve a crear).
    comun::avanzar(50);
    assert_eq!(g.get_busqueda(), "FOTOS");
    uno(&v, "Buscar en el historial", AccessibleRole::TextInput).set_accessible_value("");
    assert_eq!(g.get_cuenta(), "2 copias");

    // Todo lo interactivo tiene nombre.
    comun::avanzar(50);
    for rol in [AccessibleRole::Button, AccessibleRole::TextInput] {
        for e in ElementQuery::from_root(&v)
            .match_descendants()
            .match_accessible_role(rol)
            .find_all()
        {
            let nombre = e.accessible_label().unwrap_or_default();
            assert!(!nombre.is_empty(), "un {rol:?} sin nombre accesible");
        }
    }
}

/// Lo que anota una copia se ve al volver a abrir el panel (recargar).
#[test]
fn recargar_ve_las_copias_nuevas() {
    let t = tempfile::tempdir().expect("tmp");
    let h = preparar(
        t.path(),
        &[entrada(1, "/a/Fotos", "/b", Resultado::Completada)],
    );
    let v = ventana();
    conectar(
        &v,
        h.clone(),
        con_escritorio(Arc::new(EscritorioFalso::nuevo())),
        Idioma::Es,
        ZONA,
        Trabajos::EnLinea,
    );
    abrir(&v);
    let g = v.global::<HistorialUi<'_>>();
    assert_eq!(g.get_cuenta(), "1 copia");
    h.anotar(&entrada(2, "/a/Vídeos", "/b", Resultado::Fallida))
        .expect("anotar");
    abrir(&v);
    assert_eq!(g.get_cuenta(), "2 copias");
    assert_eq!(g.get_filas().row_data(0).map(|f| f.estado), Some(3));
}

/// En la ventana principal: el botón «Historial» abre el panel ya cargado y
/// «Cerrar el historial» lo cierra.
#[test]
fn la_ventana_principal_abre_y_cierra_el_historial() {
    let t = tempfile::tempdir().expect("tmp");
    let e = entrada(1, "/home/ana/Fotos", "/media/usb", Resultado::Completada);
    let h = preparar(t.path(), std::slice::from_ref(&e));
    let v = comun::ventana();
    conectar_ventana(
        &v,
        h,
        con_escritorio(Arc::new(EscritorioFalso::nuevo())),
        Idioma::Es,
        ZONA,
        Trabajos::EnLinea,
    );
    comun::mostrar(&v);
    assert!(!comun::existe(&v, "Buscar en el historial"));
    comun::uno(&v, "Historial", AccessibleRole::Button).invoke_accessible_default_action();
    comun::avanzar(50);
    assert!(v.get_historial_abierto());
    assert_eq!(v.global::<HistorialUi<'_>>().get_cuenta(), "1 copia");
    let fila = copyza_vista::historial::fila(&e, Idioma::Es, ZONA);
    comun::uno(&v, &fila.accesible, AccessibleRole::ListItem);
    comun::uno(&v, "Cerrar el historial", AccessibleRole::Button)
        .invoke_accessible_default_action();
    comun::avanzar(50);
    assert!(!v.get_historial_abierto());
    assert!(!comun::existe(&v, "Buscar en el historial"));
}
