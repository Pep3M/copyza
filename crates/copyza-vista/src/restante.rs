// SPDX-License-Identifier: GPL-3.0-or-later

//! Tiempo restante redondeado para leer (§3.1 del diseño de la Fase 3).
//!
//! El motor ya publica un `restante_s` estabilizado; aquí solo se redondea
//! para que la cifra no baile ni aparente más precisión de la que tiene:
//!
//! | Restante | Se lee |
//! |---|---|
//! | < 10 s | «unos segundos» |
//! | < 1 min | de 5 en 5 s: «45 s» |
//! | < 5 min | de 15 en 15 s: «2 min 15 s» |
//! | < 1 h | minutos: «12 min» |
//! | ≥ 1 h | horas y minutos: «1 h 20 min» |
//!
//! Cada tramo redondea al valor más cercano; si el redondeo llega al tramo
//! siguiente (58 s → 60 s), se escribe como el tramo siguiente («1 min»).

use crate::formato::{ESPACIO_FIJO, Idioma};

/// Un tiempo ya redondeado.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Redondeo {
    /// Menos de 10 s.
    UnosSegundos,
    /// Segundos, múltiplo de 5 (10 a 55).
    Segundos(u64),
    /// Minutos y segundos (segundos múltiplo de 15), de 1 min a 4 min 45 s.
    MinutosSegundos(u64, u64),
    /// Minutos enteros, de 5 a 59.
    Minutos(u64),
    /// Horas y minutos.
    HorasMinutos(u64, u64),
}

/// Lo que enseña la tarjeta como tiempo restante.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Restante {
    /// Sin estimación honesta todavía («calculando…»).
    Calculando,
    /// Estimación del motor.
    Estimado(Redondeo),
    /// Cota inferior mientras el escaneo sigue («al menos 3 min»).
    AlMenos(Redondeo),
}

/// Redondea al múltiplo de `paso` más cercano (los empates, hacia arriba).
fn al_mas_cercano(s: u64, paso: u64) -> u64 {
    s.saturating_add(paso / 2) / paso * paso
}

/// Redondea `s` segundos según la tabla del módulo.
pub fn redondear(s: u64) -> Redondeo {
    if s < 10 {
        return Redondeo::UnosSegundos;
    }
    if s < 60 {
        let r = al_mas_cercano(s, 5);
        if r < 60 {
            return Redondeo::Segundos(r);
        }
        return Redondeo::MinutosSegundos(1, 0);
    }
    if s < 300 {
        let r = al_mas_cercano(s, 15);
        if r < 300 {
            return Redondeo::MinutosSegundos(r / 60, r % 60);
        }
        return Redondeo::Minutos(5);
    }
    let m = al_mas_cercano(s, 60) / 60;
    if m < 60 {
        Redondeo::Minutos(m)
    } else {
        Redondeo::HorasMinutos(m / 60, m % 60)
    }
}

/// Elige qué enseñar con los dos campos del `progreso`: la estimación si la
/// hay; si no, la cota inferior; si tampoco, «calculando…».
pub fn elegir(restante_s: Option<u64>, restante_minimo_s: Option<u64>) -> Restante {
    match (restante_s, restante_minimo_s) {
        (Some(s), _) => Restante::Estimado(redondear(s)),
        (None, Some(s)) => Restante::AlMenos(redondear(s)),
        (None, None) => Restante::Calculando,
    }
}

impl Redondeo {
    /// Texto corto: «unos segundos», «45 s», «1 min 15 s», «12 min»,
    /// «1 h 20 min».
    pub fn texto(self, idioma: Idioma) -> String {
        let e = match idioma {
            Idioma::Es => ESPACIO_FIJO,
            Idioma::En => ' ',
        };
        match self {
            Self::UnosSegundos => match idioma {
                Idioma::Es => "unos segundos".to_owned(),
                Idioma::En => "a few seconds".to_owned(),
            },
            Self::Segundos(s) => format!("{s}{e}s"),
            Self::MinutosSegundos(m, 0) | Self::Minutos(m) => format!("{m}{e}min"),
            Self::MinutosSegundos(m, s) => format!("{m}{e}min {s}{e}s"),
            Self::HorasMinutos(h, 0) => format!("{h}{e}h"),
            Self::HorasMinutos(h, m) => format!("{h}{e}h {m}{e}min"),
        }
    }
}

impl Restante {
    /// Texto corto para la tarjeta: «12 min», «al menos 3 min»,
    /// «calculando…».
    pub fn texto(self, idioma: Idioma) -> String {
        match (self, idioma) {
            (Self::Calculando, Idioma::Es) => "calculando…".to_owned(),
            (Self::Calculando, Idioma::En) => "calculating…".to_owned(),
            (Self::Estimado(r), _) => r.texto(idioma),
            (Self::AlMenos(r), Idioma::Es) => format!("al menos {}", r.texto(idioma)),
            (Self::AlMenos(r), Idioma::En) => format!("at least {}", r.texto(idioma)),
        }
    }

    /// Frase completa, para el lector de pantalla y la bandeja: «Quedan unos
    /// 12 min», «Quedan unos segundos», «Calculando el tiempo restante».
    pub fn frase(self, idioma: Idioma) -> String {
        match (self, idioma) {
            (Self::Calculando, Idioma::Es) => "Calculando el tiempo restante".to_owned(),
            (Self::Calculando, Idioma::En) => "Estimating the time left".to_owned(),
            (Self::Estimado(Redondeo::UnosSegundos), Idioma::Es) => {
                "Quedan unos segundos".to_owned()
            }
            (Self::Estimado(Redondeo::UnosSegundos), Idioma::En) => "A few seconds left".to_owned(),
            (Self::Estimado(r), Idioma::Es) => format!("Quedan unos {}", r.texto(idioma)),
            (Self::Estimado(r), Idioma::En) => format!("About {} left", r.texto(idioma)),
            (Self::AlMenos(r), Idioma::Es) => format!("Quedan al menos {}", r.texto(idioma)),
            (Self::AlMenos(r), Idioma::En) => format!("At least {} left", r.texto(idioma)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: u64) -> String {
        redondear(s).texto(Idioma::En)
    }

    #[test]
    fn tramos() {
        assert_eq!(redondear(0), Redondeo::UnosSegundos);
        assert_eq!(redondear(9), Redondeo::UnosSegundos);
        assert_eq!(redondear(10), Redondeo::Segundos(10));
        assert_eq!(redondear(12), Redondeo::Segundos(10));
        assert_eq!(redondear(13), Redondeo::Segundos(15));
        assert_eq!(redondear(57), Redondeo::Segundos(55));
        assert_eq!(redondear(58), Redondeo::MinutosSegundos(1, 0));
        assert_eq!(redondear(60), Redondeo::MinutosSegundos(1, 0));
        assert_eq!(redondear(67), Redondeo::MinutosSegundos(1, 0));
        assert_eq!(redondear(68), Redondeo::MinutosSegundos(1, 15));
        assert_eq!(redondear(292), Redondeo::MinutosSegundos(4, 45));
        assert_eq!(redondear(293), Redondeo::Minutos(5));
        assert_eq!(redondear(299), Redondeo::Minutos(5));
        assert_eq!(redondear(300), Redondeo::Minutos(5));
        assert_eq!(redondear(329), Redondeo::Minutos(5));
        assert_eq!(redondear(330), Redondeo::Minutos(6));
        assert_eq!(redondear(3569), Redondeo::Minutos(59));
        assert_eq!(redondear(3570), Redondeo::HorasMinutos(1, 0));
        assert_eq!(redondear(4800), Redondeo::HorasMinutos(1, 20));
        assert_eq!(redondear(u64::MAX), redondear(u64::MAX));
    }

    #[test]
    fn textos() {
        assert_eq!(t(3), "a few seconds");
        assert_eq!(t(45), "45 s");
        assert_eq!(t(75), "1 min 15 s");
        assert_eq!(t(60), "1 min");
        assert_eq!(t(720), "12 min");
        assert_eq!(t(4800), "1 h 20 min");
        assert_eq!(t(7200), "2 h");
        assert_eq!(
            redondear(75).texto(Idioma::Es).replace(ESPACIO_FIJO, " "),
            "1 min 15 s"
        );
    }

    #[test]
    fn eleccion() {
        assert_eq!(elegir(None, None), Restante::Calculando);
        assert_eq!(
            elegir(None, Some(180)),
            Restante::AlMenos(Redondeo::MinutosSegundos(3, 0))
        );
        assert_eq!(
            elegir(Some(45), Some(180)),
            Restante::Estimado(Redondeo::Segundos(45))
        );
        assert_eq!(
            elegir(None, Some(180))
                .texto(Idioma::Es)
                .replace(ESPACIO_FIJO, " "),
            "al menos 3 min"
        );
        assert_eq!(
            elegir(Some(720), None)
                .frase(Idioma::Es)
                .replace(ESPACIO_FIJO, " "),
            "Quedan unos 12 min"
        );
        assert_eq!(
            elegir(Some(2), None).frase(Idioma::En),
            "A few seconds left"
        );
    }

    #[test]
    fn monotono() {
        // Redondear no puede invertir el orden: si quedan más segundos, no se
        // lee menos tiempo.
        let mut anterior = 0;
        for s in 0..20_000u64 {
            let r = match redondear(s) {
                Redondeo::UnosSegundos => 0,
                Redondeo::Segundos(x) => x,
                Redondeo::MinutosSegundos(m, x) => m * 60 + x,
                Redondeo::Minutos(m) => m * 60,
                Redondeo::HorasMinutos(h, m) => h * 3600 + m * 60,
            };
            assert!(r >= anterior, "{s} s se lee como {r} < {anterior}");
            anterior = r;
        }
    }
}
