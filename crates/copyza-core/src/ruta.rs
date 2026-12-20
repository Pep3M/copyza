// SPDX-License-Identifier: GPL-3.0-or-later

use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Ruta tal y como sale en los eventos, el informe y el diario.
///
/// En JSON es una cadena si la ruta es Unicode válido. Si no lo es (nombres
/// con bytes sueltos en Linux, o UTF-16 mal formado en Windows), es un objeto
/// `{"no_utf8": "<hex>"}` con los bytes nativos (Unix) o las unidades UTF-16
/// en big-endian (Windows), para no perder información.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RutaEvento(pub PathBuf);

impl RutaEvento {
    /// La ruta.
    pub fn ruta(&self) -> &Path {
        &self.0
    }
}

impl From<PathBuf> for RutaEvento {
    fn from(p: PathBuf) -> Self {
        Self(p)
    }
}

impl From<&Path> for RutaEvento {
    fn from(p: &Path) -> Self {
        Self(p.to_path_buf())
    }
}

impl fmt::Display for RutaEvento {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.display().fmt(f)
    }
}

fn hex(bytes: &[u8]) -> String {
    const D: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(char::from(D[usize::from(b >> 4)]));
        s.push(char::from(D[usize::from(b & 0xf)]));
    }
    s
}

fn desde_hex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

#[cfg(unix)]
fn bytes_nativos(p: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    p.as_os_str().as_bytes().to_vec()
}

#[cfg(windows)]
fn bytes_nativos(p: &Path) -> Vec<u8> {
    use std::os::windows::ffi::OsStrExt;
    p.as_os_str()
        .encode_wide()
        .flat_map(u16::to_be_bytes)
        .collect()
}

#[cfg(not(any(unix, windows)))]
fn bytes_nativos(p: &Path) -> Vec<u8> {
    p.to_string_lossy().into_owned().into_bytes()
}

#[cfg(unix)]
fn ruta_desde_bytes(b: Vec<u8>) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    Some(PathBuf::from(std::ffi::OsString::from_vec(b)))
}

#[cfg(windows)]
fn ruta_desde_bytes(b: Vec<u8>) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    if !b.len().is_multiple_of(2) {
        return None;
    }
    let u: Vec<u16> = b
        .chunks_exact(2)
        .map(|c| u16::from_be_bytes([c[0], c[1]]))
        .collect();
    Some(PathBuf::from(std::ffi::OsString::from_wide(&u)))
}

#[cfg(not(any(unix, windows)))]
fn ruta_desde_bytes(b: Vec<u8>) -> Option<PathBuf> {
    String::from_utf8(b).ok().map(PathBuf::from)
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Forma {
    Texto(String),
    NoUtf8 { no_utf8: String },
}

impl Serialize for RutaEvento {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let forma = match self.0.to_str() {
            Some(t) => Forma::Texto(t.to_owned()),
            None => Forma::NoUtf8 {
                no_utf8: hex(&bytes_nativos(&self.0)),
            },
        };
        forma.serialize(s)
    }
}

impl<'de> Deserialize<'de> for RutaEvento {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        match Forma::deserialize(d)? {
            Forma::Texto(t) => Ok(Self(PathBuf::from(t))),
            Forma::NoUtf8 { no_utf8 } => desde_hex(&no_utf8)
                .and_then(ruta_desde_bytes)
                .map(Self)
                .ok_or_else(|| serde::de::Error::custom("ruta no_utf8 mal formada")),
        }
    }
}
