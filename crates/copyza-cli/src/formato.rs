// SPDX-License-Identifier: GPL-3.0-or-later

//! Números, tamaños y tiempos para la salida humana, al estilo español: coma
//! decimal y espacio como separador de miles (`1 234`, `1,4 GB`, `2 min 5 s`).
//! Y, al revés, velocidades escritas por el usuario (`--limite 50M`).

/// Entero con espacio como separador de miles: `1234567` → `1 234 567`.
pub fn entero(n: u64) -> String {
    let digitos = n.to_string();
    let mut s = String::with_capacity(digitos.len() + digitos.len() / 3);
    for (i, c) in digitos.chars().enumerate() {
        if i > 0 && (digitos.len() - i).is_multiple_of(3) {
            s.push(' ');
        }
        s.push(c);
    }
    s
}

/// Número con un decimal y coma: `1.25` → `1,3` (sin decimal si es ≥ 100).
fn decimal(x: f64) -> String {
    if x >= 100.0 {
        format!("{x:.0}")
    } else {
        format!("{x:.1}").replace('.', ",")
    }
}

/// Bytes en unidades del SI (como los fabricantes de discos y el explorador de
/// macOS): `1 400 000 000` → `1,4 GB`.
pub fn bytes(n: u64) -> String {
    const UNIDADES: [&str; 6] = ["kB", "MB", "GB", "TB", "PB", "EB"];
    if n < 1000 {
        return format!("{n} B");
    }
    // Precisión de f64 suficiente para mostrar un decimal.
    #[allow(clippy::cast_precision_loss)]
    let mut x = n as f64 / 1000.0;
    let mut u = 0;
    while x >= 999.95 && u + 1 < UNIDADES.len() {
        x /= 1000.0;
        u += 1;
    }
    format!("{} {}", decimal(x), UNIDADES[u])
}

/// Velocidad: `bytes(n)` + `/s`.
pub fn velocidad(bytes_s: u64) -> String {
    format!("{}/s", bytes(bytes_s))
}

/// Duración legible a partir de milisegundos: `850 ms`, `3,2 s`, `2 min 5 s`,
/// `1 h 3 min`.
pub fn duracion_ms(ms: u64) -> String {
    if ms < 1000 {
        return format!("{ms} ms");
    }
    if ms < 60_000 {
        #[allow(clippy::cast_precision_loss)]
        let s = ms as f64 / 1000.0;
        return format!("{} s", decimal(s));
    }
    duracion_s(ms / 1000)
}

/// Duración en segundos enteros: `45 s`, `2 min 5 s`, `1 h 3 min`.
pub fn duracion_s(s: u64) -> String {
    if s < 60 {
        format!("{s} s")
    } else if s < 3600 {
        format!("{} min {} s", s / 60, s % 60)
    } else {
        format!("{} h {} min", s / 3600, (s % 3600) / 60)
    }
}

/// Plural sencillo: `plural(1, "fichero", "ficheros")`.
pub fn plural<'a>(n: u64, uno: &'a str, varios: &'a str) -> &'a str {
    if n == 1 { uno } else { varios }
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

/// Valor de una opción que no se entiende, con la explicación para el
/// usuario (los analizadores propios de la CLI; el mensaje de error de uso lo
/// muestra tras «valor no válido»).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValorNoValido(pub String);

impl std::fmt::Display for ValorNoValido {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ValorNoValido {}

/// Velocidad en bytes por segundo escrita por el usuario (`--limite`): un
/// número (con punto o coma decimal) y un sufijo opcional `K`, `M`, `G` o
/// `T`, en unidades del SI como el resto de la salida (`50M` = 50 000 000
/// bytes/s), o binarias con `i` (`50Mi` = 50 × 1 048 576). Admite `B` y `/s`
/// detrás (`50MB/s`) y mayúsculas o minúsculas. Tiene que ser mayor que cero.
// --- R1 ---
/// Un tamaño como los de [`velocidad_desde_texto`] (`256K`, `1Mi`, `4M`),
/// sin `/s`.
pub fn tamano_desde_texto(texto: &str) -> Result<u64, ValorNoValido> {
    if texto.trim().ends_with("/s") {
        return Err(ValorNoValido(
            "no es un tamaño: escribe un número con un sufijo opcional K, M, G o T (por \
             ejemplo 256K, 1Mi o 4M)"
                .to_owned(),
        ));
    }
    velocidad_desde_texto(texto).map_err(|_| {
        ValorNoValido(
            "no es un tamaño: escribe un número con un sufijo opcional K, M, G o T (por \
             ejemplo 256K, 1Mi o 4M)"
                .to_owned(),
        )
    })
}
// --- fin R1 ---

pub fn velocidad_desde_texto(texto: &str) -> Result<u64, ValorNoValido> {
    let mal = || {
        ValorNoValido(
            "no es una velocidad: escribe un número con un sufijo opcional K, M, G o T (por \
             ejemplo 50M, 1,5G o 800K)"
                .to_owned(),
        )
    };
    let mut s = texto.trim().to_lowercase();
    for fin in ["/s", "b"] {
        if let Some(sin) = s.strip_suffix(fin) {
            s = sin.trim_end().to_owned();
        }
    }
    let binaria = match s.strip_suffix('i') {
        Some(sin) => {
            s = sin.to_owned();
            true
        }
        None => false,
    };
    let exponente = match s.chars().last() {
        Some('k') => 1,
        Some('m') => 2,
        Some('g') => 3,
        Some('t') => 4,
        _ if binaria => return Err(mal()),
        _ => 0,
    };
    if exponente > 0 {
        s.pop();
    }
    let numero = s.trim_end().replace(',', ".");
    if numero.is_empty()
        || !numero.chars().all(|c| c.is_ascii_digit() || c == '.')
        || numero.matches('.').count() > 1
        || !numero.chars().any(|c| c.is_ascii_digit())
    {
        return Err(mal());
    }
    let x: f64 = numero.parse().map_err(|_| mal())?;
    let base: f64 = if binaria { 1024.0 } else { 1000.0 };
    let bytes = (x * base.powi(exponente)).round();
    if bytes < 1.0 {
        return Err(ValorNoValido(
            "el límite tiene que ser mayor que cero".to_owned(),
        ));
    }
    // Más de 18 EB/s no es un límite: se rechaza en lugar de saturar.
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "comprobado el rango justo antes"
    )]
    let bytes = (bytes < u64::MAX as f64).then_some(bytes as u64);
    if let Some(bytes) = bytes {
        Ok(bytes)
    } else {
        Err(ValorNoValido("el límite es demasiado grande".to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn velocidades_validas() {
        for (texto, bytes) in [
            ("1234", 1234),
            ("50M", 50_000_000),
            ("50m", 50_000_000),
            ("50MB", 50_000_000),
            ("50MB/s", 50_000_000),
            ("50 MB/s", 50_000_000),
            ("1.5G", 1_500_000_000),
            ("1,5G", 1_500_000_000),
            ("800K", 800_000),
            ("800k", 800_000),
            ("2T", 2_000_000_000_000),
            ("2Mi", 2 * 1_048_576),
            ("2MiB/s", 2 * 1_048_576),
            ("0.5Ki", 512),
            ("100B", 100),
        ] {
            assert_eq!(velocidad_desde_texto(texto), Ok(bytes), "{texto}");
        }
    }

    #[test]
    fn velocidades_no_validas() {
        for texto in [
            "",
            "abc",
            "M",
            "5X",
            "-5M",
            "1.2.3M",
            "5Mx",
            "i",
            "5i",
            "0",
            "0M",
            "0,0001",
            "1e3",
            "∞",
            "99999999999T",
        ] {
            assert!(velocidad_desde_texto(texto).is_err(), "{texto}");
        }
    }

    #[test]
    fn enteros_con_miles() {
        assert_eq!(entero(0), "0");
        assert_eq!(entero(999), "999");
        assert_eq!(entero(1000), "1 000");
        assert_eq!(entero(1_234_567), "1 234 567");
    }

    #[test]
    fn tamanos() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(999), "999 B");
        assert_eq!(bytes(1500), "1,5 kB");
        assert_eq!(bytes(1_400_000_000), "1,4 GB");
        assert_eq!(bytes(250_000_000), "250 MB");
        assert_eq!(bytes(999_960), "1,0 MB");
    }

    #[test]
    fn duraciones() {
        assert_eq!(duracion_ms(850), "850 ms");
        assert_eq!(duracion_ms(3200), "3,2 s");
        assert_eq!(duracion_ms(125_000), "2 min 5 s");
        assert_eq!(duracion_s(3780), "1 h 3 min");
    }

    #[test]
    fn recorte() {
        assert_eq!(recortar_inicio("abc", 5), "abc");
        assert_eq!(recortar_inicio("/a/b/c/fichero.txt", 8), "…ero.txt");
    }
}
