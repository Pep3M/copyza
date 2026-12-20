// SPDX-License-Identifier: GPL-3.0-or-later

//! Números, tamaños y tiempos para la salida humana, al estilo español: coma
//! decimal y espacio como separador de miles (`1 234`, `1,4 GB`, `2 min 5 s`).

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

#[cfg(test)]
mod tests {
    use super::*;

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
