// SPDX-License-Identifier: GPL-3.0-or-later

//! Trozos definidos por el contenido (FastCDC con Gear hash) para el delta
//! de los ficheros modificados (fase5 §10).
//!
//! Un corte cae donde el hash rodante de los últimos ~64 bytes cumple una
//! máscara. Como el corte depende solo del contenido cercano, insertar o
//! borrar bytes al principio de un fichero cambia uno o dos trozos y el resto
//! vuelve a coincidir (con bloques fijos cambiarían todos).
//!
//! Tamaños: mínimo 16 KiB, medio 64 KiB, máximo 256 KiB. Normalizado (como
//! en el artículo de FastCDC): hasta el tamaño medio la máscara pide más bits
//! a cero (cortar es menos probable) y desde ahí, menos, para que los trozos
//! se agrupen cerca del medio.
//!
//! **La tabla Gear y las máscaras son parte del protocolo**: si cambiaran, el
//! origen y el destino cortarían distinto y el delta no encontraría nada en
//! común (seguiría siendo correcto, pero enviaría todo). Por eso la tabla se
//! genera con una semilla fija y no se toca.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

/// Tamaño mínimo de un trozo (salvo el último).
pub const MINIMO: usize = 16 * 1024;
/// Tamaño medio buscado.
pub const MEDIO: usize = 64 * 1024;
/// Tamaño máximo de un trozo.
pub const MAXIMO: usize = 256 * 1024;

/// Bytes de la huella de un trozo: BLAKE3 truncado. Una colisión no rompe
/// nada (el fichero entero se verifica con su BLAKE3 completo), solo haría
/// que el delta fallara y se reenviara el fichero.
pub const LONGITUD_HUELLA_TROZO: usize = 16;

/// Máscara antes del tamaño medio: 18 bits (cortar cuesta más).
const MASCARA_PEQUENA: u64 = 0xffff_c000_0000_0000;
/// Máscara desde el tamaño medio: 14 bits.
const MASCARA_GRANDE: u64 = 0xfffc_0000_0000_0000;

/// splitmix64: genera la tabla en tiempo de compilación.
const fn mezclar(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

const fn tabla_gear() -> [u64; 256] {
    let mut t = [0u64; 256];
    let mut i = 0;
    // Semilla fija: «copyza» en ASCII.
    let mut estado: u64 = 0x636f_7079_7a61;
    while i < 256 {
        estado = mezclar(estado);
        t[i] = estado;
        i += 1;
    }
    t
}

static GEAR: [u64; 256] = tabla_gear();

/// Longitud del primer trozo de `datos`. `datos` es lo que queda del
/// fichero desde el último corte (o al menos [`MAXIMO`] bytes de ello).
pub fn corte(datos: &[u8]) -> usize {
    let n = datos.len().min(MAXIMO);
    if n <= MINIMO {
        return n;
    }
    let normal = MEDIO.min(n);
    let mut h: u64 = 0;
    let mut i = MINIMO;
    while i < normal {
        h = (h << 1).wrapping_add(GEAR[datos[i] as usize]);
        if h & MASCARA_PEQUENA == 0 {
            return i + 1;
        }
        i += 1;
    }
    while i < n {
        h = (h << 1).wrapping_add(GEAR[datos[i] as usize]);
        if h & MASCARA_GRANDE == 0 {
            return i + 1;
        }
        i += 1;
    }
    n
}

/// Un trozo de un fichero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Trozo {
    /// Desplazamiento dentro del fichero.
    pub inicio: u64,
    /// Bytes.
    pub longitud: u32,
    /// BLAKE3 del trozo, truncado.
    pub huella: [u8; LONGITUD_HUELLA_TROZO],
}

/// Huella de un trozo.
pub fn huella_trozo(datos: &[u8]) -> [u8; LONGITUD_HUELLA_TROZO] {
    let h = copyza_hash::hash_bytes(copyza_hash::Algoritmo::Blake3, datos);
    let mut v = [0u8; LONGITUD_HUELLA_TROZO];
    let b = h.como_bytes();
    let n = b.len().min(LONGITUD_HUELLA_TROZO);
    v[..n].copy_from_slice(&b[..n]);
    v
}

/// Trocea todo lo que dé `entrada`.
pub fn trocear(mut entrada: impl Read) -> io::Result<Vec<Trozo>> {
    const BUFFER: usize = 4 << 20;
    let mut buf = vec![0u8; BUFFER];
    let mut lleno = 0usize;
    let mut pos = 0usize;
    let mut fin = false;
    let mut inicio: u64 = 0;
    let mut trozos = Vec::new();
    loop {
        if !fin && lleno - pos < MAXIMO {
            buf.copy_within(pos..lleno, 0);
            lleno -= pos;
            pos = 0;
            while lleno < buf.len() {
                match entrada.read(&mut buf[lleno..]) {
                    Ok(0) => {
                        fin = true;
                        break;
                    }
                    Ok(n) => lleno += n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(e) => return Err(e),
                }
            }
        }
        if pos >= lleno {
            return Ok(trozos);
        }
        let n = corte(&buf[pos..lleno]);
        trozos.push(Trozo {
            inicio,
            longitud: n as u32,
            huella: huella_trozo(&buf[pos..pos + n]),
        });
        inicio += n as u64;
        pos += n;
    }
}

/// Trocea un fichero.
pub fn trocear_fichero(ruta: &Path) -> io::Result<Vec<Trozo>> {
    trocear(File::open(ruta)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ruido(n: usize, semilla: u64) -> Vec<u8> {
        let mut x = semilla | 1;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                (x >> 24) as u8
            })
            .collect()
    }

    #[test]
    fn los_trozos_cubren_el_fichero_y_respetan_los_tamanos() {
        let d = ruido(5 << 20, 3);
        let t = trocear(&d[..]).unwrap_or_default();
        let total: u64 = t.iter().map(|t| u64::from(t.longitud)).sum();
        assert_eq!(total, d.len() as u64);
        for (i, x) in t.iter().enumerate() {
            assert!(x.longitud as usize <= MAXIMO);
            if i + 1 < t.len() {
                assert!(x.longitud as usize >= MINIMO);
            }
        }
        let medio = d.len() / t.len();
        assert!((MEDIO / 2..MEDIO * 2).contains(&medio), "medio {medio}");
    }

    #[test]
    fn una_insercion_al_principio_solo_cambia_el_primer_trozo() {
        let d = ruido(3 << 20, 9);
        let mut e = b"cabecera nueva".to_vec();
        e.extend_from_slice(&d);
        let a = trocear(&d[..]).unwrap_or_default();
        let b = trocear(&e[..]).unwrap_or_default();
        let ha: std::collections::HashSet<_> = a.iter().map(|t| t.huella).collect();
        let nuevos = b.iter().filter(|t| !ha.contains(&t.huella)).count();
        assert!(nuevos <= 2, "{nuevos} trozos nuevos de {}", b.len());
    }

    #[test]
    fn la_tabla_no_cambia() {
        // Parte del protocolo: si esto falla, el delta entre versiones deja
        // de encontrar trozos en común.
        assert_eq!(GEAR[0], 0xeccf_7826_40d6_da70);
        assert_eq!(GEAR[255], 0x3512_058d_5342_06b2);
    }
}
