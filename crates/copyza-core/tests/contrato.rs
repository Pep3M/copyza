// SPDX-License-Identifier: GPL-3.0-or-later

//! Comprobaciones del contrato que ya fija el esqueleto: forma del JSON de los
//! eventos y piezas puras. El paquete C añade aquí los tests de referencia
//! completos (`docs/diseno/fase1.md`, §9.C).

use std::ffi::OsStr;
use std::path::PathBuf;

#[cfg(unix)]
use copyza_core::RutaEvento;
use copyza_core::{
    CuerpoEvento, Destino, ErrorCopia, Etapa, Evento, Motor, Opciones, Operacion, Peticion,
    VERSION_EVENTOS, nombre_alternativo,
};

fn json(cuerpo: CuerpoEvento) -> serde_json::Value {
    let e = Evento {
        v: VERSION_EVENTOS,
        seq: 3,
        ms: 40,
        cuerpo,
    };
    serde_json::from_str(&e.a_json().expect("serializa")).expect("JSON válido")
}

#[test]
fn el_sobre_va_aplanado_con_la_etiqueta_tipo() {
    let v = json(CuerpoEvento::Escaneo {
        ficheros: 1,
        carpetas: 2,
        bytes: 3,
        terminado: false,
    });
    assert_eq!(v["v"], 1);
    assert_eq!(v["seq"], 3);
    assert_eq!(v["ms"], 40);
    assert_eq!(v["tipo"], "escaneo");
    assert_eq!(v["carpetas"], 2);
}

#[test]
fn el_error_va_anidado_y_no_pisa_la_etiqueta() {
    let err = ErrorCopia::desde_io(
        Etapa::Copia,
        PathBuf::from("/o/a"),
        None,
        &copyza_io::ErrorIo::NoImplementado("x"),
        1,
    );
    let v = json(CuerpoEvento::Error { error: err });
    assert_eq!(v["tipo"], "error");
    assert_eq!(v["error"]["tipo"], "no_implementado");
    assert_eq!(v["error"]["etapa"], "copia");
}

#[cfg(unix)]
#[test]
fn las_rutas_no_utf8_no_se_pierden() {
    use std::os::unix::ffi::OsStrExt;
    let r = RutaEvento(PathBuf::from(OsStr::from_bytes(b"/a/\xff")));
    let texto = serde_json::to_string(&r).expect("serializa");
    assert_eq!(texto, r#"{"no_utf8":"2f612fff"}"#);
    let vuelta: RutaEvento = serde_json::from_str(&texto).expect("deserializa");
    assert_eq!(vuelta, r);
}

#[test]
fn nombres_alternativos() {
    assert_eq!(
        nombre_alternativo(OsStr::new("foto.jpg"), 1),
        "foto (1).jpg"
    );
    assert_eq!(nombre_alternativo(OsStr::new("datos"), 2), "datos (2)");
    assert_eq!(nombre_alternativo(OsStr::new(".bashrc"), 1), ".bashrc (1)");
    assert_eq!(
        nombre_alternativo(OsStr::new("a.tar.gz"), 3),
        "a.tar (3).gz"
    );
}

#[test]
fn sin_origen_no_empieza() {
    let p = Peticion {
        operacion: Operacion::Copiar,
        origenes: vec![PathBuf::from("a")],
        destino: Destino::Carpeta(PathBuf::from("b")),
        opciones: Opciones::default(),
    };
    // Con el sistema nativo del esqueleto (`NoImplementado`) o con el de
    // verdad (el origen «a» no existe), no puede empezar.
    let r = Motor::nuevo().iniciar(p);
    assert!(matches!(
        r,
        Err(copyza_core::ErrorMotor::NoImplementado(_) | copyza_core::ErrorMotor::OrigenNoExiste(_))
    ));
}
