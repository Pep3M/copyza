// SPDX-License-Identifier: GPL-3.0-or-later

//! Cobertura del catálogo de Rust en inglés (fase3 §7.K): cada código del
//! motor tiene su texto en inglés, distinto del español, sin palabras de la
//! lista de control y sin caer en el texto genérico de respaldo.
//!
//! Los códigos se leen de las fuentes de copyza-core y copyza-io (cada
//! variante de cada enum), así que un código nuevo sin traducir hace fallar
//! este test aunque el catálogo tenga un brazo `_` de respaldo.

use std::collections::HashMap;
use std::path::PathBuf;

use copyza_core::{
    Accion, ClaseDisco, CodigoSugerencia, DatosAviso, Decision, EstadoTarea, Etapa, Fase,
    Limitante, MotivoEstrategia, Operacion, Resultado, ResumenVistaPrevia, TipoAviso, TipoError,
};
use copyza_vista::estado::AvisoVista;
use copyza_vista::textos::{self, parece_espanol};
use copyza_vista::{Idioma, Restante, anuncios::Anunciador, formato, restante};
use serde::de::DeserializeOwned;

/// Variantes de `enum` en `fichero` (relativo a `crates/`), en snake_case
/// como las serializa serde.
fn variantes(fichero: &str, nombre: &str) -> Vec<String> {
    let ruta = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join(fichero);
    let fuente = match std::fs::read_to_string(&ruta) {
        Ok(f) => f,
        Err(e) => panic!("no se pudo leer {}: {e}", ruta.display()),
    };
    let cabecera = format!("pub enum {nombre} {{");
    let Some(inicio) = fuente.find(&cabecera) else {
        panic!("no está «{cabecera}» en {fichero}");
    };
    let cuerpo = &fuente[inicio + cabecera.len()..];
    let fin = cuerpo.find("\n}").unwrap_or(cuerpo.len());
    let v: Vec<String> = cuerpo[..fin]
        .lines()
        .map(str::trim)
        .filter(|l| l.chars().next().is_some_and(|c| c.is_ascii_uppercase()))
        .map(|l| {
            let id: String = l
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .collect();
            let mut s = String::new();
            for (i, c) in id.chars().enumerate() {
                if c.is_ascii_uppercase() {
                    if i > 0 {
                        s.push('_');
                    }
                    s.push(c.to_ascii_lowercase());
                } else {
                    s.push(c);
                }
            }
            s
        })
        .collect();
    assert!(!v.is_empty(), "{nombre} sin variantes en {fichero}");
    v
}

/// Todas las variantes de un enum del motor.
fn todos<T: DeserializeOwned>(fichero: &str, nombre: &str) -> Vec<(String, T)> {
    variantes(fichero, nombre)
        .into_iter()
        .map(
            |v| match serde_json::from_value(serde_json::Value::String(v.clone())) {
                Ok(x) => (v, x),
                Err(e) => panic!("{nombre}::{v} no se lee con serde: {e}"),
            },
        )
        .collect()
}

/// Comprueba un texto en los dos idiomas.
fn comprobar(que: &str, es: &str, en: &str, igual_permitido: bool) {
    if igual_permitido && es == en {
        // Siglas, «Error» o un código sin frase («Ninguna»).
        return;
    }
    assert!(!en.trim().is_empty(), "{que}: sin texto en inglés");
    assert!(!es.trim().is_empty(), "{que}: sin texto en español");
    if !igual_permitido {
        assert_ne!(es, en, "{que}: el inglés es igual que el español");
    }
    if let Some(p) = parece_espanol(en) {
        panic!("{que}: el inglés «{en}» tiene «{p}», de la lista de control");
    }
}

/// Que dos variantes no compartan el texto en inglés (si comparten, una ha
/// caído en el respaldo genérico).
fn distintos(nombre: &str, textos: &[(String, String)]) {
    let mut vistos: HashMap<&str, &str> = HashMap::new();
    for (v, t) in textos {
        if let Some(otra) = vistos.insert(t.as_str(), v.as_str()) {
            panic!(
                "{nombre}: {v} y {otra} dicen lo mismo en inglés («{t}»): ¿falta su traducción?"
            );
        }
    }
}

macro_rules! cubrir {
    ($tipo:ty, $fichero:literal, $nombre:literal, $f:expr) => {{ cubrir!($tipo, $fichero, $nombre, $f, |_| false) }};
    ($tipo:ty, $fichero:literal, $nombre:literal, $f:expr, $igual:expr) => {{
        let f = $f;
        let igual = $igual;
        let mut en = Vec::new();
        for (v, x) in todos::<$tipo>($fichero, $nombre) {
            let (es_t, en_t): (String, String) = (f(x, Idioma::Es).into(), f(x, Idioma::En).into());
            comprobar(&format!("{}::{v}", $nombre), &es_t, &en_t, igual(x));
            en.push((v, en_t));
        }
        distintos($nombre, &en);
    }};
}

#[test]
fn cada_codigo_del_motor_tiene_su_ingles() {
    cubrir!(
        EstadoTarea,
        "copyza-core/src/evento.rs",
        "EstadoTarea",
        |e, i| { textos::estado(e, None, i) }
    );
    cubrir!(Fase, "copyza-core/src/evento.rs", "Fase", textos::fase);
    cubrir!(
        Operacion,
        "copyza-core/src/opciones.rs",
        "Operacion",
        textos::operacion
    );
    cubrir!(
        Resultado,
        "copyza-core/src/informe.rs",
        "Resultado",
        textos::resultado
    );
    cubrir!(Accion, "copyza-core/src/plan.rs", "Accion", textos::accion);
    cubrir!(
        MotivoEstrategia,
        "copyza-core/src/plan.rs",
        "MotivoEstrategia",
        textos::motivo_estrategia
    );
    cubrir!(
        ClaseDisco,
        "copyza-io/src/dispositivo.rs",
        "ClaseDisco",
        textos::clase_disco,
        // Siglas que se dicen igual en los dos idiomas.
        |c| matches!(
            c,
            ClaseDisco::Nvme | ClaseDisco::Ssd | ClaseDisco::Hdd | ClaseDisco::Usb
        )
    );
    cubrir!(Etapa, "copyza-core/src/error.rs", "Etapa", textos::etapa);
    cubrir!(
        TipoError,
        "copyza-core/src/error.rs",
        "TipoError",
        textos::tipo_error,
        // «Error» se escribe igual.
        |t| t == TipoError::Otro
    );
    cubrir!(
        CodigoSugerencia,
        "copyza-core/src/error.rs",
        "CodigoSugerencia",
        textos::sugerencia,
        // «Ninguna» no tiene frase.
        |c| c == CodigoSugerencia::Ninguna
    );
    cubrir!(
        Decision,
        "copyza-core/src/conflicto.rs",
        "Decision",
        textos::decision
    );
    cubrir!(
        Limitante,
        "copyza-core/src/limitante.rs",
        "Limitante",
        |l, i| textos::limitante(l, Some(ClaseDisco::Hdd), Some(ClaseDisco::Usb), i)
    );
    // --- R3: los nombres cortos de la franja de la gráfica ---
    cubrir!(
        Limitante,
        "copyza-core/src/limitante.rs",
        "Limitante",
        textos::tramo,
        |l| l == Limitante::Cpu
    );
}

#[test]
fn cada_aviso_tiene_su_ingles_con_y_sin_cifras() {
    let datos = DatosAviso {
        velocidad_antes: Some(300_000_000),
        velocidad_despues: Some(40_000_000),
        un_hilo: Some(true),
        necesario: Some(5_000_000_000),
        libre: Some(4_000_000_000),
        duracion_ms: Some(12_000),
    };
    for con_datos in [false, true] {
        cubrir!(
            TipoAviso,
            "copyza-core/src/evento.rs",
            "TipoAviso",
            |tipo, i| {
                let a = AvisoVista {
                    ms: 0,
                    tipo,
                    ruta: None,
                    texto: "texto del motor en español".to_owned(),
                    datos: con_datos.then_some(datos),
                };
                textos::aviso(&a, i)
            }
        );
    }
}

#[test]
fn cifras_restante_y_vista_previa_en_ingles() {
    let mut r = ResumenVistaPrevia::default();
    r.copiar.flujo.ficheros = 3;
    r.copiar.flujo.bytes = 3_000_000;
    r.identicos.ficheros = 2;
    r.conflictos.saltar.ficheros = 1;
    r.espacio.necesario = 10;
    r.espacio.libre = 5;
    r.espacio.cabe = false;
    let en = textos::vista_previa(&r, Idioma::En);
    assert!(!en.is_empty());
    for l in &en {
        comprobar("vista previa", "-", l, false);
    }
    let otros = [
        textos::ficheros(3, 10, true, Idioma::En),
        textos::ficheros(3, 10, false, Idioma::En),
        textos::verificacion(1, 2, Idioma::En),
        textos::en_cola(None, Idioma::En),
        formato::duracion_ms(3_723_000, Idioma::En),
        restante::elegir(None, None).texto(Idioma::En),
        restante::elegir(None, Some(200)).texto(Idioma::En),
        restante::elegir(Some(5), None).frase(Idioma::En),
        restante::elegir(Some(4000), None).frase(Idioma::En),
        Restante::Calculando.frase(Idioma::En),
    ];
    for t in otros {
        comprobar("cifras", "-", &t, false);
    }
}

// --- K: perfiles y destinos favoritos (paquete J) ---
#[test]
fn perfiles_y_favoritos_tienen_su_ingles() {
    use copyza_core::{Resolucion, RutaEvento, Verificacion};
    use copyza_vista::AlTerminar;
    use copyza_vista::destinos::Disponibilidad;
    use copyza_vista::perfiles::{self, FalloPerfil, Perfil};

    cubrir!(
        Resolucion,
        "copyza-core/src/conflicto.rs",
        "Resolucion",
        perfiles::resolucion
    );
    cubrir!(
        AlTerminar,
        "copyza-vista/src/ajustes.rs",
        "AlTerminar",
        perfiles::al_terminar
    );
    let fallos = [
        FalloPerfil::SinNombre,
        FalloPerfil::NombreRepetido,
        FalloPerfil::LimiteInvalido,
    ];
    let mut en = Vec::new();
    for f in fallos {
        comprobar(
            &format!("{f:?}"),
            f.texto(Idioma::Es),
            f.texto(Idioma::En),
            false,
        );
        en.push((format!("{f:?}"), f.texto(Idioma::En).to_owned()));
    }
    distintos("FalloPerfil", &en);

    let disponibilidades = [
        Disponibilidad::SeCreara,
        Disponibilidad::DiscoDesconectado {
            disco: "Kingston".to_owned(),
        },
        Disponibilidad::NoEncontrada,
    ];
    let mut en = Vec::new();
    for d in &disponibilidades {
        let (es_t, en_t) = (d.explicacion(Idioma::Es), d.explicacion(Idioma::En));
        comprobar(&format!("{d:?}"), &es_t, &en_t, false);
        en.push((format!("{d:?}"), en_t));
    }
    distintos("Disponibilidad", &en);

    // El resumen de un perfil con todo lo que puede decir.
    for v in todos::<Verificacion>("copyza-core/src/opciones.rs", "Verificacion") {
        let mut p = Perfil::nuevo("Fotos");
        p.destino = Some(RutaEvento(PathBuf::from("/media/USB/Fotos")));
        p.verificacion = v.1;
        p.saltar_identicos = false;
        p.si_difieren = Some(Resolucion::ConservarAmbos);
        p.discreto = true;
        p.limite_bytes_s = Some(2_500_000);
        p.manifiesto = true;
        p.al_terminar = Some(AlTerminar::Expulsar);
        // «Fotos» es el nombre de la carpeta, no texto de la interfaz.
        let en_t = p.resumen(Idioma::En).replace("Fotos", "Photos");
        comprobar(
            &format!("resumen {}", v.0),
            &p.resumen(Idioma::Es),
            &en_t,
            false,
        );
    }
}

#[test]
fn la_lista_de_control_encuentra_el_espanol() {
    assert_eq!(parece_espanol("Copy to “USB”"), None);
    assert_eq!(parece_espanol("12 of 30 files"), None);
    assert_eq!(parece_espanol("Copia a «USB»").as_deref(), Some("«"));
    assert_eq!(parece_espanol("Quedan 3 min").as_deref(), Some("quedan"));
    assert_eq!(
        parece_espanol("Velocidad: 3 MB/s").as_deref(),
        Some("velocidad")
    );
    // Palabras enteras: «Pause» no es «pausa» ni «Cancel» es «cancelar».
    assert_eq!(parece_espanol("Pause · Cancel · Close"), None);
    let _ = Anunciador::nuevo(Idioma::En);
}
