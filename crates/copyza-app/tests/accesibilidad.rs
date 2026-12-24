// SPDX-License-Identifier: GPL-3.0-or-later

//! Revisión de accesibilidad sin pantalla (fase3 §7.K):
//!
//! - contraste WCAG AA de cada pareja de colores del tema que se usa, en
//!   claro y en oscuro (texto ≥ 4,5:1; foco, bordes de controles y barra
//!   ≥ 3:1);
//! - «reducir movimiento» (el ajuste propio y el del sistema) deja todas las
//!   animaciones en 0 ms, y ninguna animación de los `.slint` se salta el
//!   tema;
//! - la región viva es una sola, educada, y no lleva el progreso.
//!
//! Que todo elemento interactivo tenga nombre, en español y en inglés, lo
//! comprueba el recorrido de `tests/idiomas.rs` en cada pantalla.

mod comun;

use std::path::PathBuf;

use copyza_app::{Esquema, Tema, VentanaPrincipal, ventana};
use copyza_core::{
    CuerpoEvento, Evento, Fase, IdTarea, MetricasMotor, Operacion, Progreso, RutaEvento,
    VERSION_EVENTOS,
};
use copyza_vista::{Apertura, EstadoTareas, Idioma};
use i_slint_backend_testing::{AccessibleLiveness, ElementHandle};
use slint::{Color, ComponentHandle};

// ---------------------------------------------------------------------------
// Contraste
// ---------------------------------------------------------------------------

fn lineal(c: u8) -> f64 {
    let c = f64::from(c) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn luminancia(c: Color) -> f64 {
    0.2126 * lineal(c.red()) + 0.7152 * lineal(c.green()) + 0.0722 * lineal(c.blue())
}

fn contraste(a: Color, b: Color) -> f64 {
    let (la, lb) = (luminancia(a), luminancia(b));
    let (claro, oscuro) = if la > lb { (la, lb) } else { (lb, la) };
    (claro + 0.05) / (oscuro + 0.05)
}

/// `arriba` (con su transparencia) pintado sobre `abajo`, opaco.
fn sobre(arriba: Color, abajo: Color) -> Color {
    let a = f64::from(arriba.alpha()) / 255.0;
    let mezcla = |x: u8, y: u8| (f64::from(x) * a + f64::from(y) * (1.0 - a)).round() as u8;
    Color::from_rgb_u8(
        mezcla(arriba.red(), abajo.red()),
        mezcla(arriba.green(), abajo.green()),
        mezcla(arriba.blue(), abajo.blue()),
    )
}

fn exigir(esquema: Esquema, minimo: f64, que: &str, delante: Color, detras: Color) {
    let r = contraste(delante, detras);
    assert!(
        r >= minimo,
        "{esquema:?}: {que} tiene {r:.2}:1 (WCAG AA pide {minimo}:1)"
    );
}

fn comprobar(esquema: Esquema) {
    let v = comun::ventana();
    let t = v.global::<Tema<'_>>();
    t.set_esquema(esquema);
    assert_eq!(t.get_oscuro(), esquema == Esquema::Oscuro);

    let (fondo, superficie) = (t.get_fondo(), t.get_superficie());
    let suave_fondo = sobre(t.get_acento_suave(), fondo);
    let suave_superficie = sobre(t.get_acento_suave(), superficie);
    // Lo que puede estar detrás de cualquier texto: el fondo de la ventana,
    // las tarjetas y un botón o una fila del historial con el ratón encima.
    let detras = [
        ("fondo", fondo),
        ("superficie", superficie),
        ("superficie-encima", t.get_superficie_encima()),
    ];
    let textos = [
        ("texto", t.get_texto()),
        ("texto-secundario", t.get_texto_secundario()),
        ("acento", t.get_acento()),
        ("exito", t.get_exito()),
        ("aviso", t.get_aviso()),
        ("error", t.get_error()),
    ];
    for (nd, d) in detras {
        for (nt, c) in textos {
            exigir(esquema, 4.5, &format!("{nt} sobre {nd}"), c, d);
        }
        // El foco (borde de 2 px) se ve sobre todo lo que puede rodear.
        exigir(esquema, 3.0, &format!("foco sobre {nd}"), t.get_foco(), d);
    }
    // Una opción, pestaña o nivel elegidos (acento suave, con
    // transparencia): su texto, el de las demás y el foco.
    for (nd, d) in [
        ("acento-suave sobre fondo", suave_fondo),
        ("acento-suave sobre superficie", suave_superficie),
    ] {
        for (nt, c) in [
            ("texto", t.get_texto()),
            ("texto-secundario", t.get_texto_secundario()),
            ("acento", t.get_acento()),
        ] {
            exigir(esquema, 4.5, &format!("{nt} sobre {nd}"), c, d);
        }
        exigir(esquema, 3.0, &format!("foco sobre {nd}"), t.get_foco(), d);
    }
    // Botón principal y casilla marcada: texto y foco sobre el acento.
    exigir(
        esquema,
        4.5,
        "texto sobre acento",
        t.get_sobre_acento(),
        t.get_acento(),
    );
    // Campos y casillas se reconocen por su borde (WCAG 1.4.11).
    for (nd, d) in [("fondo", fondo), ("superficie", superficie)] {
        exigir(
            esquema,
            3.0,
            &format!("borde de control sobre {nd}"),
            t.get_borde_control(),
            d,
        );
        // La señal de éxito y la marca de una casilla.
        exigir(esquema, 3.0, &format!("exito sobre {nd}"), t.get_exito(), d);
        exigir(
            esquema,
            3.0,
            &format!("acento sobre {nd}"),
            t.get_acento(),
            d,
        );
    }
    // La barra frente a su pista: copiando, con error y en pausa.
    for (n, c) in [
        ("acento", t.get_acento()),
        ("error", t.get_error()),
        ("texto-secundario (en pausa)", t.get_texto_secundario()),
    ] {
        exigir(
            esquema,
            3.0,
            &format!("barra {n} sobre la pista"),
            c,
            t.get_pista(),
        );
    }
}

#[test]
fn contraste_aa_en_claro() {
    comprobar(Esquema::Claro);
}

#[test]
fn contraste_aa_en_oscuro() {
    comprobar(Esquema::Oscuro);
}

// ---------------------------------------------------------------------------
// Reducir movimiento
// ---------------------------------------------------------------------------

fn duraciones(v: &VentanaPrincipal) -> [i64; 3] {
    let t = v.global::<Tema<'_>>();
    [t.get_rapido(), t.get_medio(), t.get_lento()]
}

#[test]
fn reducir_movimiento_quita_todas_las_animaciones() {
    let v = comun::ventana();
    assert!(
        duraciones(&v).iter().all(|&d| d > 0),
        "{:?}",
        duraciones(&v)
    );
    // El ajuste propio.
    v.global::<Tema<'_>>().set_reducir_movimiento(true);
    assert_eq!(duraciones(&v), [0, 0, 0]);
    v.global::<Tema<'_>>().set_reducir_movimiento(false);
    // El del sistema (lo pone src/accesibilidad.rs).
    v.global::<Tema<'_>>().set_movimiento_reducido_sistema(true);
    assert_eq!(duraciones(&v), [0, 0, 0]);
}

/// Los `.slint` de la interfaz.
fn fuentes_slint() -> Vec<(PathBuf, String)> {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    let mut v = Vec::new();
    for dir in [base.clone(), base.join("componentes")] {
        let Ok(l) = std::fs::read_dir(&dir) else {
            panic!("no se pudo leer {}", dir.display());
        };
        for e in l.flatten() {
            let p = e.path();
            if p.extension().is_some_and(|x| x == "slint") {
                match std::fs::read_to_string(&p) {
                    Ok(s) => v.push((p, s)),
                    Err(e) => panic!("no se pudo leer {}: {e}", p.display()),
                }
            }
        }
    }
    assert!(v.len() > 5, "pocos .slint: {}", v.len());
    v
}

#[test]
fn ninguna_animacion_se_salta_el_tema() {
    for (p, s) in fuentes_slint() {
        assert!(
            !s.contains("animation-tick"),
            "{}: animation-tick() no se para con «reducir movimiento»",
            p.display()
        );
        let mut resto = s.as_str();
        while let Some(i) = resto.find("animate ") {
            resto = &resto[i..];
            let fin = resto.find('}').unwrap_or(resto.len());
            let bloque = &resto[..fin];
            let duracion = bloque
                .split(';')
                .find_map(|d| d.split_once("duration:").map(|(_, x)| x.trim()));
            // Cada duración sale del tema (Tema.rapido, .medio, .lento), que
            // vale 0 con «reducir movimiento»; o es 0 ms.
            let ok = duracion.is_some_and(|d| {
                d.split(['?', ':'])
                    .map(str::trim)
                    .filter(|x| !x.starts_with("root.") && !x.is_empty())
                    .all(|x| x.starts_with("Tema.") || x == "0ms")
            });
            assert!(
                ok,
                "{}: animación con una duración que no es del tema: {bloque}",
                p.display()
            );
            resto = &resto[fin..];
        }
    }
}

// ---------------------------------------------------------------------------
// Región viva
// ---------------------------------------------------------------------------

fn vivas(v: &VentanaPrincipal) -> Vec<(ElementHandle, AccessibleLiveness)> {
    comun::con_rol(v)
        .into_iter()
        .filter_map(|e| {
            let l = e.accessible_live_region()?;
            (l != AccessibleLiveness::Off).then_some((e, l))
        })
        .collect()
}

fn r(s: &str) -> RutaEvento {
    RutaEvento(PathBuf::from(s))
}

#[test]
fn una_sola_region_viva_y_sin_el_progreso() {
    let v = comun::ventana();
    v.window().set_size(slint::LogicalSize::new(560.0, 1400.0));
    comun::mostrar(&v);
    // Una copia en marcha con todos los niveles abiertos.
    let id = IdTarea(7);
    let mut e = EstadoTareas::nuevo();
    let ev = |seq, cuerpo| Evento {
        v: VERSION_EVENTOS,
        seq,
        ms: seq * 100,
        cuerpo,
    };
    e.plegar(
        id,
        &ev(
            1,
            CuerpoEvento::Inicio {
                id_tarea: "0000000000000007".to_owned(),
                operacion: Operacion::Copiar,
                origenes: vec![r("/home/ana/fotos")],
                destino: r("/media/USB"),
                reanudada: false,
                backend: "std".to_owned(),
                hilos: 4,
                diario: None,
                discos_origenes: Vec::new(),
                discos_destino: None,
            },
        ),
    );
    e.plegar(
        id,
        &ev(
            2,
            CuerpoEvento::Progreso(Progreso {
                capacidad_lectura: None,
                capacidad_escritura: None,
                coste_por_fichero: None,
                reparto: Vec::new(),
                fase: Fase::Copiando,
                bytes_hechos: 420,
                bytes_total: 1000,
                ficheros_hechos: 4,
                ficheros_total: 10,
                total_definitivo: true,
                bytes_verificados: 0,
                velocidad: 1000,
                restante_s: Some(30),
                restante_minimo_s: None,
                limita: None,
                fichero_actual: Some(r("/home/ana/fotos/a.jpg")),
                errores: 0,
                conflictos_pendientes: 0,
                motor: MetricasMotor::default(),
            }),
        ),
    );
    ventana::aplicar(&v, &e.instantanea(), Idioma::Es, Apertura::ConGraficaYCola);
    v.set_anuncio("Copia a «USB»: completada.".into());

    let vivas = vivas(&v);
    assert_eq!(
        vivas.len(),
        1,
        "tiene que haber una sola región viva: {:?}",
        vivas
            .iter()
            .map(|(e, _)| e.accessible_label())
            .collect::<Vec<_>>()
    );
    let Some((region, modo)) = vivas.first() else {
        panic!("sin región viva");
    };
    assert_eq!(*modo, AccessibleLiveness::Polite);
    assert_eq!(
        region.accessible_label().as_deref(),
        Some("Copia a «USB»: completada.")
    );
    // Tiene tamaño (con tamaño cero, AccessKit la marca como oculta).
    assert!(region.size().width > 0.0 && region.size().height > 0.0);
}
