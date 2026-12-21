// SPDX-License-Identifier: GPL-3.0-or-later

//! Vista del historial (fase3 §7.I): filas, búsqueda, detalle, informe en
//! texto y exportación, con copias de verdad del motor.

mod comun;

use copyza_core::{Historial, InformeExportado, Resultado};
use copyza_vista::Idioma;
use copyza_vista::historial::{VistaHistorial, detalle, dia_ms, exportar, fecha_hora, fila};

use comun::{motor, peticion, sembrar};

fn copiar(o: &std::path::Path, d: &std::path::Path, j: &std::path::Path) {
    let tarea = motor().iniciar(peticion(o, d, j)).expect("iniciar");
    for _ in tarea.eventos().iter() {}
    let informe = tarea.esperar().expect("informe");
    assert_eq!(informe.resultado, Resultado::Completada);
}

#[test]
fn fechas_en_utc() {
    let ms = dia_ms(2026, 12, 21) + 13 * 3_600_000 + 5 * 60_000;
    assert_eq!(fecha_hora(ms, Idioma::Es), "21/12/2026 13:05");
    assert_eq!(fecha_hora(ms, Idioma::En), "2026-12-21 13:05");
    assert_eq!(fecha_hora(0, Idioma::En), "1970-01-01 00:00");
    assert_eq!(dia_ms(2024, 3, 1) - dia_ms(2024, 2, 28), 2 * 86_400_000);
}

#[test]
fn lista_busqueda_detalle_y_exportacion() {
    let t = tempfile::tempdir().expect("tmp");
    let j = t.path().join("diarios");
    sembrar(&t.path().join("Fotos"), 3, 100);
    sembrar(&t.path().join("Documentos"), 2, 10);
    copiar(&t.path().join("Fotos"), &t.path().join("usb"), &j);
    copiar(&t.path().join("Documentos"), &t.path().join("nas"), &j);

    let h = Historial::para_diarios(Some(&j)).expect("historial");
    let mut v = VistaHistorial::cargar(&h).expect("cargar");
    assert_eq!(v.total(), 2);
    assert_eq!(v.cuenta(Idioma::Es), "2 copias");

    let filas = v.filas(Idioma::Es);
    assert_eq!(filas[0].titulo, "Copiar Documentos → nas");
    assert_eq!(filas[1].titulo, "Copiar Fotos → usb");
    assert!(
        filas[1].resumen.starts_with("3 ficheros · 300"),
        "{}",
        filas[1].resumen
    );
    assert_eq!(filas[1].resultado, "Completada");
    assert!(
        filas[1]
            .accesible
            .contains("Copiar Fotos → usb. Completada.")
    );
    assert_eq!(v.filas(Idioma::En)[1].titulo, "Copy Fotos → usb");

    v.buscar("FOTOS");
    assert_eq!(v.cuenta(Idioma::Es), "1 de 2 copias");
    assert_eq!(v.cuenta(Idioma::En), "1 of 2 copies");
    let clave = v.filas(Idioma::Es)[0].clave.clone();
    v.buscar("");
    assert_eq!(v.visibles().len(), 2);

    let e = v.entrada(&clave).expect("entrada").clone();
    let d = detalle(&e, Idioma::Es);
    let valor = |k: &str| {
        d.datos
            .iter()
            .find(|(c, _)| c == k)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };
    assert_eq!(valor("Resultado"), "Completada");
    assert_eq!(valor("Ficheros"), "3");
    assert_eq!(valor("Errores"), "0");
    assert!(valor("Origen").ends_with("Fotos"));
    assert!(!valor("Disco de destino").is_empty());
    assert!(d.errores.is_empty());

    // Exportar: JSON que se vuelve a leer igual y texto en el idioma pedido.
    let x = exportar(&h, &e, &t.path().join("informes"), Idioma::Es).expect("exportar");
    let leido: InformeExportado =
        serde_json::from_slice(&std::fs::read(&x.json).expect("json")).expect("serde");
    assert_eq!(leido.informe, e.informe);
    let texto = std::fs::read_to_string(&x.texto).expect("texto");
    assert!(
        texto.starts_with("Copyza · Copiar Fotos → usb\n"),
        "{texto}"
    );
    assert!(texto.contains("Resultado:"), "{texto}");
    assert!(x.manifiesto.is_none());
    let en = exportar(&h, &e, &t.path().join("en"), Idioma::En).expect("exportar");
    let texto = std::fs::read_to_string(&en.texto).expect("texto");
    assert!(texto.contains("Result:"), "{texto}");
    assert!(!texto.contains("Resultado"), "{texto}");

    // Borrar desde la vista.
    assert!(h.borrar(&clave).expect("borrar"));
    v.quitar(&clave);
    assert_eq!(v.total(), 1);
    assert_eq!(
        fila(v.visibles().next().expect("una"), Idioma::Es).clave,
        v.filas(Idioma::Es)[0].clave
    );
}
