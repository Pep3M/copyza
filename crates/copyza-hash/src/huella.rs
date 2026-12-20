// SPDX-License-Identifier: GPL-3.0-or-later

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::ErrorHash;

/// Algoritmo de hash.
///
/// En JSON se escribe en minúsculas: `"blake3"`, `"xxh3-128"`, `"sha256"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Algoritmo {
    /// Por defecto: criptográfico, más de 1 GB/s por hilo y paralelizable.
    #[default]
    #[serde(rename = "blake3")]
    Blake3,
    /// Comparación rápida sin adversario (128 bits).
    #[serde(rename = "xxh3-128")]
    Xxh3_128,
    /// Manifiestos compatibles con `sha256sum`.
    #[serde(rename = "sha256")]
    Sha256,
}

impl Algoritmo {
    /// Bytes de la huella: 32 para BLAKE3 y SHA-256, 16 para XXH3-128.
    pub const fn longitud(self) -> usize {
        match self {
            Self::Blake3 | Self::Sha256 => 32,
            Self::Xxh3_128 => 16,
        }
    }

    /// Nombre estable, el mismo que en JSON y en el prefijo de [`Huella`].
    pub const fn nombre(self) -> &'static str {
        match self {
            Self::Blake3 => "blake3",
            Self::Xxh3_128 => "xxh3-128",
            Self::Sha256 => "sha256",
        }
    }
}

impl fmt::Display for Algoritmo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.nombre())
    }
}

impl FromStr for Algoritmo {
    type Err = ErrorHash;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "blake3" => Ok(Self::Blake3),
            "xxh3-128" => Ok(Self::Xxh3_128),
            "sha256" => Ok(Self::Sha256),
            otro => Err(ErrorHash::AlgoritmoDesconocido(otro.to_owned())),
        }
    }
}

/// Huella de un contenido: algoritmo + bytes.
///
/// Se muestra y se serializa como `"<algoritmo>:<hex en minúsculas>"`, por
/// ejemplo `"blake3:af13…"`. Dos huellas solo son iguales si coinciden el
/// algoritmo y los bytes.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Huella {
    algoritmo: Algoritmo,
    /// Solo cuentan los primeros `algoritmo.longitud()` bytes; el resto es cero.
    bytes: [u8; 32],
}

impl Huella {
    /// Construye una huella a partir de sus bytes. Falla si la longitud no es la
    /// del algoritmo.
    pub fn nueva(algoritmo: Algoritmo, bytes: &[u8]) -> Result<Self, ErrorHash> {
        if bytes.len() != algoritmo.longitud() {
            return Err(ErrorHash::LongitudInvalida {
                esperada: algoritmo.longitud(),
                recibida: bytes.len(),
            });
        }
        let mut b = [0u8; 32];
        b[..bytes.len()].copy_from_slice(bytes);
        Ok(Self {
            algoritmo,
            bytes: b,
        })
    }

    /// Algoritmo con que se calculó.
    pub fn algoritmo(&self) -> Algoritmo {
        self.algoritmo
    }

    /// Bytes de la huella (16 o 32).
    pub fn como_bytes(&self) -> &[u8] {
        &self.bytes[..self.algoritmo.longitud()]
    }

    /// Hexadecimal en minúsculas, sin prefijo de algoritmo.
    pub fn a_hex(&self) -> String {
        const DIGITOS: &[u8; 16] = b"0123456789abcdef";
        let mut s = String::with_capacity(self.algoritmo.longitud() * 2);
        for b in self.como_bytes() {
            s.push(char::from(DIGITOS[usize::from(b >> 4)]));
            s.push(char::from(DIGITOS[usize::from(b & 0x0f)]));
        }
        s
    }

    /// Lee una huella en hexadecimal (mayúsculas o minúsculas, sin prefijo).
    pub fn desde_hex(algoritmo: Algoritmo, hex: &str) -> Result<Self, ErrorHash> {
        let texto = hex.as_bytes();
        // Primero la forma (par y solo dígitos) y después la longitud, para que
        // un texto que no es hexadecimal nunca se notifique como longitud mala.
        if !texto.len().is_multiple_of(2) || !texto.iter().all(u8::is_ascii_hexdigit) {
            return Err(ErrorHash::HexInvalido(hex.to_owned()));
        }
        let recibida = texto.len() / 2;
        if recibida != algoritmo.longitud() {
            return Err(ErrorHash::LongitudInvalida {
                esperada: algoritmo.longitud(),
                recibida,
            });
        }
        let mut bytes = [0u8; 32];
        let (pares, _) = texto.as_chunks::<2>();
        for (destino, &[alto, bajo]) in bytes.iter_mut().zip(pares) {
            *destino = (valor_hex(alto) << 4) | valor_hex(bajo);
        }
        Self::nueva(algoritmo, &bytes[..recibida])
    }
}

/// Valor de un dígito hexadecimal ASCII ya validado (mayúscula o minúscula).
const fn valor_hex(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        _ => c - b'A' + 10,
    }
}

impl fmt::Display for Huella {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.algoritmo, self.a_hex())
    }
}

impl fmt::Debug for Huella {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// Lee `"<algoritmo>:<hex>"`.
impl FromStr for Huella {
    type Err = ErrorHash;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (alg, hex) = s
            .split_once(':')
            .ok_or_else(|| ErrorHash::HexInvalido(s.to_owned()))?;
        Self::desde_hex(alg.parse()?, hex)
    }
}

impl Serialize for Huella {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Huella {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let texto = String::deserialize(d)?;
        texto.parse().map_err(serde::de::Error::custom)
    }
}
