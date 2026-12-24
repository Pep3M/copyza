// SPDX-License-Identifier: GPL-3.0-or-later

//! `ajustes.json`: ida y vuelta, y un fichero corrupto o de una versión
//! futura no impide arrancar (se usan los de por defecto y el malo se
//! aparta).

use std::fs;
use std::path::Path;

use copyza_vista::ajustes::{self, NOMBRE_FICHERO, VERSION_AJUSTES};
use copyza_vista::{Ajustes, AlTerminar, Apertura, Idioma, ProblemaAjustes, Tema};

fn apartados(carpeta: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(carpeta)
        .expect("carpeta")
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("ajustes.json.malo-"))
        .collect();
    v.sort();
    v
}

#[test]
fn sin_fichero_salen_los_de_por_defecto() {
    let t = tempfile::tempdir().expect("tmp");
    let c = ajustes::cargar(&t.path().join(NOMBRE_FICHERO));
    assert_eq!(c.ajustes, Ajustes::default());
    assert_eq!(c.problema, None);
}

#[test]
fn ida_y_vuelta() {
    let t = tempfile::tempdir().expect("tmp");
    // La carpeta de configuración puede no existir todavía.
    let ruta = t.path().join("copyza").join(NOMBRE_FICHERO);
    let a = Ajustes {
        idioma: Some(Idioma::En),
        tema: Tema::Oscuro,
        apertura: Apertura::ConGraficaYCola,
        conflictos: copyza_core::Resolucion::ReemplazarSiMasNuevo,
        al_terminar: AlTerminar::Expulsar,
        reducir_movimiento: true,
        ..Ajustes::default()
    };
    ajustes::guardar(&ruta, &a).expect("guardar");
    let c = ajustes::cargar(&ruta);
    assert_eq!(c.problema, None);
    assert_eq!(c.ajustes, a);
    // Sin temporales olvidados.
    let restos: Vec<_> = fs::read_dir(ruta.parent().expect("carpeta"))
        .expect("leer")
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name() != NOMBRE_FICHERO)
        .collect();
    assert!(restos.is_empty(), "{restos:?}");
    // Guardar otra vez sustituye.
    let b = Ajustes {
        tema: Tema::Claro,
        ..a
    };
    ajustes::guardar(&ruta, &b).expect("guardar");
    assert_eq!(ajustes::cargar(&ruta).ajustes, b);
}

#[test]
fn corrupto_no_impide_arrancar_y_se_aparta() {
    for malo in [
        &b"{\"tema\": \"oscuro\""[..],
        b"",
        b"\xff\xfe\x00basura",
        b"null",
        br#"{"version":1,"nivel_por_defecto":"enorme"}"#,
    ] {
        let t = tempfile::tempdir().expect("tmp");
        let ruta = t.path().join(NOMBRE_FICHERO);
        fs::write(&ruta, malo).expect("escribir");
        let c = ajustes::cargar(&ruta);
        assert_eq!(c.ajustes, Ajustes::default());
        let Some(ProblemaAjustes::Corrupto { copia, .. }) = c.problema else {
            panic!("se esperaba «corrupto»: {:?}", c.problema);
        };
        let copia = copia.expect("copia del malo");
        assert_eq!(fs::read(&copia).expect("leer copia"), malo);
        assert_eq!(apartados(t.path()).len(), 1);
        // El siguiente arranque ya no ve el malo, y no se aparta otra vez.
        let c = ajustes::cargar(&ruta);
        assert_eq!(c.problema, None);
        assert_eq!(apartados(t.path()).len(), 1);
        // Y guardar deja uno bueno.
        ajustes::guardar(&ruta, &Ajustes::default()).expect("guardar");
        assert_eq!(ajustes::cargar(&ruta).problema, None);
    }
}

#[test]
fn de_una_version_futura_se_aparta_sin_perderlo() {
    let t = tempfile::tempdir().expect("tmp");
    let ruta = t.path().join(NOMBRE_FICHERO);
    let futuro = format!(
        r#"{{"version":{},"tema":"alto_contraste","perfiles":[{{"nombre":"x"}}]}}"#,
        VERSION_AJUSTES + 1
    );
    fs::write(&ruta, &futuro).expect("escribir");
    let c = ajustes::cargar(&ruta);
    assert_eq!(c.ajustes, Ajustes::default());
    let Some(ProblemaAjustes::VersionFutura { version, copia }) = c.problema else {
        panic!("se esperaba «versión futura»: {:?}", c.problema);
    };
    assert_eq!(version, VERSION_AJUSTES + 1);
    let copia = copia.expect("copia");
    assert_eq!(fs::read_to_string(copia).expect("leer"), futuro);
}

#[test]
fn de_una_version_anterior_sin_campos_nuevos() {
    let t = tempfile::tempdir().expect("tmp");
    let ruta = t.path().join(NOMBRE_FICHERO);
    fs::write(&ruta, r#"{"version":1,"idioma":"es"}"#).expect("escribir");
    let c = ajustes::cargar(&ruta);
    assert_eq!(c.problema, None);
    assert_eq!(c.ajustes.idioma, Some(Idioma::Es));
    assert_eq!(c.ajustes.tema, Tema::Sistema);
}

#[cfg(unix)]
#[test]
fn ilegible_no_impide_arrancar() {
    // Una carpeta donde debería estar el fichero: `read` falla sin que sea
    // «no existe».
    let t = tempfile::tempdir().expect("tmp");
    let ruta = t.path().join(NOMBRE_FICHERO);
    fs::create_dir(&ruta).expect("carpeta");
    let c = ajustes::cargar(&ruta);
    assert_eq!(c.ajustes, Ajustes::default());
    assert!(matches!(c.problema, Some(ProblemaAjustes::Ilegible { .. })));
}
