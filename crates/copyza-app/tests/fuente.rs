// SPDX-License-Identifier: GPL-3.0-or-later

//! Las cifras de «Copyza Sans» tienen todas el mismo avance (tabla `hmtx`): sin
//! esto, los números bailan al cambiar (fase3 §4.1). También comprueba que la
//! fuente se llama como dice el tema y que no pesa más de lo previsto.

use std::path::PathBuf;

use skrifa::instance::{LocationRef, Size};
use skrifa::{FontRef, MetadataProvider, string::StringId};

const FICHEROS: [&str; 2] = ["CopyzaSans-Regular.ttf", "CopyzaSans-SemiBold.ttf"];

fn leer(nombre: &str) -> Vec<u8> {
    let ruta = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("fuente")
        .join(nombre);
    match std::fs::read(&ruta) {
        Ok(d) => d,
        Err(e) => panic!("no se pudo leer {}: {e}", ruta.display()),
    }
}

fn fuente<'a>(nombre: &str, datos: &'a [u8]) -> FontRef<'a> {
    match FontRef::new(datos) {
        Ok(f) => f,
        Err(e) => panic!("{nombre}: no es una fuente válida: {e}"),
    }
}

#[test]
fn las_cifras_tienen_el_mismo_avance() {
    for nombre in FICHEROS {
        let datos = leer(nombre);
        let f = fuente(nombre, &datos);
        let mapa = f.charmap();
        // Sin escalar: el avance en unidades de la fuente, tal cual está en hmtx.
        let metricas = f.glyph_metrics(Size::unscaled(), LocationRef::default());
        let avances: Vec<(char, Option<f32>)> = ('0'..='9')
            .map(|c| (c, mapa.map(c).and_then(|g| metricas.advance_width(g))))
            .collect();
        for (c, a) in &avances {
            assert!(
                a.is_some(),
                "{nombre}: la cifra {c} no tiene glifo o avance"
            );
        }
        let primero = avances.first().and_then(|(_, a)| *a);
        assert!(
            avances.iter().all(|(_, a)| *a == primero),
            "{nombre}: las cifras no son tabulares: {avances:?}"
        );
        // Los signos que acompañan a las cifras («1 234,5 %», «−3»).
        for c in [',', '.', '%', '\u{202F}', '\u{2212}', '…'] {
            assert!(mapa.map(c).is_some(), "{nombre}: falta «{c}»");
        }
    }
}

#[test]
fn la_familia_es_copyza_sans_y_pesa_poco() {
    for nombre in FICHEROS {
        let datos = leer(nombre);
        assert!(
            datos.len() <= 300 * 1024,
            "{nombre} pesa {} bytes (> 300 KB)",
            datos.len()
        );
        let f = fuente(nombre, &datos);
        let familia = f
            .localized_strings(StringId::FAMILY_NAME)
            .english_or_first()
            .map(|s| s.to_string());
        assert_eq!(familia.as_deref(), Some("Copyza Sans"), "{nombre}");
    }
}
