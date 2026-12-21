// SPDX-License-Identifier: GPL-3.0-or-later

//! Cifras para leer, en español y en inglés: enteros con separador de miles,
//! tamaños, velocidades, porcentajes y duraciones exactas.
//!
//! - **Español**: coma decimal y espacio de no separación como separador de
//!   miles y entre la cifra y su unidad (`1 234`, `1,4 GB`, `42 %`), para que
//!   una etiqueta estrecha no parta «1,4» de «GB». Mismas reglas que la CLI
//!   (`copyza-cli/src/formato.rs`), que usa un espacio normal.
//! - **Inglés**: punto decimal y coma de miles (`1,234`, `1.4 GB`, `42%`).
//!
//! Los tamaños van en unidades del SI (kB, MB, GB), como los fabricantes de
//! discos, el Finder y la CLI. El tiempo restante, que se redondea para leer,
//! está en [`crate::restante`].

use serde::{Deserialize, Serialize};

/// Idioma de la interfaz.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Idioma {
    /// Español (neutro).
    #[default]
    Es,
    /// Inglés.
    En,
}

impl Idioma {
    /// Idioma para una etiqueta BCP 47 del sistema (`es-ES`, `es_AR.UTF-8`,
    /// `en-US`…): español para cualquier `es`, inglés para todo lo demás
    /// (§7.K del diseño de la Fase 3).
    pub fn de_etiqueta(etiqueta: &str) -> Self {
        let base = etiqueta
            .split(['-', '_', '.', '@'])
            .next()
            .unwrap_or_default();
        if base.eq_ignore_ascii_case("es") {
            Self::Es
        } else {
            Self::En
        }
    }
}

/// Espacio de no separación (U+00A0): miles y unidades en español.
pub const ESPACIO_FIJO: char = '\u{a0}';

/// Entero con separador de miles: `1234567` → `1 234 567` (es) o
/// `1,234,567` (en).
pub fn entero(n: u64, idioma: Idioma) -> String {
    let sep = match idioma {
        Idioma::Es => ESPACIO_FIJO,
        Idioma::En => ',',
    };
    let digitos = n.to_string();
    let mut s = String::with_capacity(digitos.len() + digitos.len() / 3 * 2);
    for (i, c) in digitos.chars().enumerate() {
        if i > 0 && (digitos.len() - i).is_multiple_of(3) {
            s.push(sep);
        }
        s.push(c);
    }
    s
}

/// Número con un decimal (sin decimal si es ≥ 100): `1.25` → `1,3` / `1.3`.
fn decimal(x: f64, idioma: Idioma) -> String {
    if x >= 100.0 {
        format!("{x:.0}")
    } else {
        let s = format!("{x:.1}");
        match idioma {
            Idioma::Es => s.replace('.', ","),
            Idioma::En => s,
        }
    }
}

/// Separador entre una cifra y su unidad.
fn sep_unidad(idioma: Idioma) -> char {
    match idioma {
        Idioma::Es => ESPACIO_FIJO,
        Idioma::En => ' ',
    }
}

/// Bytes en unidades del SI: `1 400 000 000` → `1,4 GB`.
pub fn bytes(n: u64, idioma: Idioma) -> String {
    const UNIDADES: [&str; 6] = ["kB", "MB", "GB", "TB", "PB", "EB"];
    let sep = sep_unidad(idioma);
    if n < 1000 {
        return format!("{n}{sep}B");
    }
    // Precisión de f64 suficiente para mostrar un decimal.
    #[allow(clippy::cast_precision_loss)]
    let mut x = n as f64 / 1000.0;
    let mut u = 0;
    while x >= 999.95 && u + 1 < UNIDADES.len() {
        x /= 1000.0;
        u += 1;
    }
    format!("{}{sep}{}", decimal(x, idioma), UNIDADES[u])
}

/// Velocidad: [`bytes`] + `/s`.
pub fn velocidad(bytes_s: u64, idioma: Idioma) -> String {
    format!("{}/s", bytes(bytes_s, idioma))
}

/// Porcentaje entero de `hecho` sobre `total`, redondeado hacia abajo para no
/// enseñar «100 %» antes de terminar: `42 %` (es) o `42%` (en). Con `total`
/// cero, 0 %.
pub fn porcentaje(hecho: u64, total: u64, idioma: Idioma) -> String {
    let p = permil(hecho, total) / 10;
    match idioma {
        Idioma::Es => format!("{p}{ESPACIO_FIJO}%"),
        Idioma::En => format!("{p}%"),
    }
}

/// Fracción en milésimas (0 a 1000), redondeada hacia abajo y sin pasar de
/// 1000. Con `total` cero, 0.
pub fn permil(hecho: u64, total: u64) -> u32 {
    if total == 0 {
        return 0;
    }
    let p = u128::from(hecho.min(total)) * 1000 / u128::from(total);
    u32::try_from(p).unwrap_or(1000)
}

/// Duración exacta en segundos (informe, historial): `45 s`, `2 min 5 s`,
/// `1 h 3 min`. Es igual en los dos idiomas salvo el espacio.
pub fn duracion_s(s: u64, idioma: Idioma) -> String {
    let e = sep_unidad(idioma);
    if s < 60 {
        format!("{s}{e}s")
    } else if s < 3600 {
        format!("{}{e}min {}{e}s", s / 60, s % 60)
    } else {
        format!("{}{e}h {}{e}min", s / 3600, (s % 3600) / 60)
    }
}

/// Duración exacta a partir de milisegundos: `850 ms`, `3,2 s`, `2 min 5 s`.
pub fn duracion_ms(ms: u64, idioma: Idioma) -> String {
    let e = sep_unidad(idioma);
    if ms < 1000 {
        return format!("{ms}{e}ms");
    }
    if ms < 60_000 {
        #[allow(clippy::cast_precision_loss)]
        let s = ms as f64 / 1000.0;
        return format!("{}{e}s", decimal(s, idioma));
    }
    duracion_s(ms / 1000, idioma)
}

/// Recorta un texto a `max` caracteres dejando el final (lo más útil de una
/// ruta) y `…` delante.
pub fn recortar_inicio(texto: &str, max: usize) -> String {
    let n = texto.chars().count();
    if n <= max {
        return texto.to_owned();
    }
    if max == 0 {
        return String::new();
    }
    let mut s = String::from("…");
    s.extend(texto.chars().skip(n - (max - 1)));
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cambia el espacio fijo por `_` para que las aserciones se lean.
    fn v(s: String) -> String {
        s.replace(ESPACIO_FIJO, "_")
    }

    #[test]
    fn enteros() {
        assert_eq!(v(entero(0, Idioma::Es)), "0");
        assert_eq!(v(entero(999, Idioma::Es)), "999");
        assert_eq!(v(entero(1000, Idioma::Es)), "1_000");
        assert_eq!(v(entero(1_234_567, Idioma::Es)), "1_234_567");
        assert_eq!(entero(1_234_567, Idioma::En), "1,234,567");
        assert_eq!(entero(u64::MAX, Idioma::En), "18,446,744,073,709,551,615");
    }

    #[test]
    fn tamanos() {
        assert_eq!(v(bytes(0, Idioma::Es)), "0_B");
        assert_eq!(v(bytes(999, Idioma::Es)), "999_B");
        assert_eq!(v(bytes(1500, Idioma::Es)), "1,5_kB");
        assert_eq!(v(bytes(1_400_000_000, Idioma::Es)), "1,4_GB");
        assert_eq!(v(bytes(250_000_000, Idioma::Es)), "250_MB");
        assert_eq!(v(bytes(999_960, Idioma::Es)), "1,0_MB");
        assert_eq!(bytes(1_400_000_000, Idioma::En), "1.4 GB");
        assert_eq!(bytes(u64::MAX, Idioma::En), "18.4 EB");
        assert_eq!(velocidad(52_300_000, Idioma::En), "52.3 MB/s");
        assert_eq!(v(velocidad(52_300_000, Idioma::Es)), "52,3_MB/s");
    }

    #[test]
    fn porcentajes() {
        assert_eq!(v(porcentaje(0, 0, Idioma::Es)), "0_%");
        assert_eq!(v(porcentaje(42, 100, Idioma::Es)), "42_%");
        assert_eq!(porcentaje(999, 1000, Idioma::En), "99%");
        assert_eq!(porcentaje(1000, 1000, Idioma::En), "100%");
        assert_eq!(porcentaje(2000, 1000, Idioma::En), "100%");
        assert_eq!(permil(u64::MAX - 1, u64::MAX), 999);
    }

    #[test]
    fn duraciones() {
        assert_eq!(v(duracion_ms(850, Idioma::Es)), "850_ms");
        assert_eq!(v(duracion_ms(3200, Idioma::Es)), "3,2_s");
        assert_eq!(duracion_ms(3200, Idioma::En), "3.2 s");
        assert_eq!(v(duracion_ms(125_000, Idioma::Es)), "2_min 5_s");
        assert_eq!(duracion_s(3780, Idioma::En), "1 h 3 min");
    }

    #[test]
    fn idioma_del_sistema() {
        assert_eq!(Idioma::de_etiqueta("es-ES"), Idioma::Es);
        assert_eq!(Idioma::de_etiqueta("es_AR.UTF-8"), Idioma::Es);
        assert_eq!(Idioma::de_etiqueta("ES"), Idioma::Es);
        assert_eq!(Idioma::de_etiqueta("en-US"), Idioma::En);
        assert_eq!(Idioma::de_etiqueta("ca-ES"), Idioma::En);
        assert_eq!(Idioma::de_etiqueta(""), Idioma::En);
    }

    #[test]
    fn recorte() {
        assert_eq!(recortar_inicio("abc", 5), "abc");
        assert_eq!(recortar_inicio("/a/b/c/fichero.txt", 8), "…ero.txt");
        assert_eq!(recortar_inicio("abc", 0), "");
    }
}
