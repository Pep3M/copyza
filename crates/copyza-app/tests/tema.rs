// SPDX-License-Identifier: GPL-3.0-or-later

//! Contraste de los colores del tema (WCAG 2.1) en claro y en oscuro: texto
//! ≥ 4,5:1 y elementos gráficos ≥ 3:1 (fase3 §1, «Accesibilidad»).

mod comun;

use copyza_app::{Esquema, Tema};
use slint::{Color, ComponentHandle};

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

fn comprobar(esquema: Esquema) {
    let v = comun::ventana();
    let t = v.global::<Tema<'_>>();
    t.set_esquema(esquema);
    assert_eq!(t.get_oscuro(), esquema == Esquema::Oscuro);

    let fondos = [("fondo", t.get_fondo()), ("superficie", t.get_superficie())];
    let textos = [
        ("texto", t.get_texto()),
        ("texto-secundario", t.get_texto_secundario()),
        ("acento", t.get_acento()),
        ("exito", t.get_exito()),
        ("aviso", t.get_aviso()),
        ("error", t.get_error()),
    ];
    for (nf, f) in fondos {
        for (nt, c) in textos {
            let r = contraste(c, f);
            assert!(
                r >= 4.5,
                "{esquema:?}: {nt} sobre {nf} tiene {r:.2}:1 (< 4,5)"
            );
        }
    }
    // Texto de un botón principal sobre el acento.
    let r = contraste(t.get_sobre_acento(), t.get_acento());
    assert!(r >= 4.5, "{esquema:?}: texto sobre acento {r:.2}:1");
    // La barra (acento, error) frente a su pista.
    for (n, c) in [("acento", t.get_acento()), ("error", t.get_error())] {
        let r = contraste(c, t.get_pista());
        assert!(r >= 3.0, "{esquema:?}: {n} sobre la pista {r:.2}:1 (< 3)");
    }
    // El foco se ve sobre el fondo.
    let r = contraste(t.get_foco(), t.get_fondo());
    assert!(r >= 3.0, "{esquema:?}: foco {r:.2}:1");
}

#[test]
fn contraste_en_claro() {
    comprobar(Esquema::Claro);
}

#[test]
fn contraste_en_oscuro() {
    comprobar(Esquema::Oscuro);
}
