// SPDX-License-Identifier: GPL-3.0-or-later

//! Compresión zstd con salto por tipo de fichero y muestra de
//! compresibilidad (fase5 §6).
//!
//! Dos filtros antes de gastar CPU:
//!
//! 1. **Extensión**: los formatos que ya van comprimidos (fotos, vídeo, audio,
//!    archivos comprimidos, documentos de Office que son ZIP…) no se intentan.
//! 2. **Muestra**: de lo demás se comprimen los primeros 64 KiB al nivel más
//!    rápido; si no bajan al menos un 10 %, no se comprime. En los ficheros
//!    grandes la muestra es el primer trozo y se repite cada
//!    [`REMUESTREO`] trozos (un fichero puede cambiar por dentro: una imagen
//!    de disco con zonas vacías y zonas cifradas).
//!
//! Tras comprimir, si el resultado no ahorra al menos un 3 %, se envía sin
//! comprimir (el receptor no gasta en descomprimir).

use std::ffi::OsStr;
use std::path::Path;

use crate::ErrorRed;

/// Nivel por defecto. El 1-3 de zstd va a cientos de MB/s por núcleo, por
/// encima de una red gigabit (~117 MB/s); la Fase 6 lo ajustará según el
/// cuello de botella medido.
pub const NIVEL_POR_DEFECTO: i32 = 3;

/// Bytes de la muestra de compresibilidad.
pub const MUESTRA: usize = 64 * 1024;

/// Proporción (comprimido / original) por debajo de la cual compensa
/// comprimir la muestra.
const UMBRAL_MUESTRA: f64 = 0.90;

/// Proporción por debajo de la cual se envía comprimido de verdad.
const UMBRAL_ENVIO: f64 = 0.97;

/// Cada cuántos trozos de un fichero grande se vuelve a tomar la muestra.
pub const REMUESTREO: u64 = 64;

/// Extensiones de formatos que ya van comprimidos (en minúsculas).
const YA_COMPRIMIDAS: &[&str] = &[
    // Imagen
    "jpg", "jpeg", "png", "gif", "webp", "heic", "heif", "avif", "jxl", "jp2", // Vídeo
    "mp4", "m4v", "mkv", "webm", "mov", "avi", "wmv", "flv", "mpg", "mpeg", "ts", "m2ts", "3gp",
    // Audio
    "mp3", "m4a", "aac", "ogg", "oga", "opus", "flac", "wma", // Archivos comprimidos
    "zip", "gz", "tgz", "bz2", "tbz2", "xz", "txz", "zst", "tzst", "lz4", "lzma", "7z", "rar",
    "cab", "br", "sz", // Paquetes y documentos que son ZIP
    "jar", "war", "apk", "aab", "ipa", "deb", "rpm", "whl", "nupkg", "vsix", "xpi", "crx", "docx",
    "xlsx", "pptx", "odt", "ods", "odp", "epub", "kmz", // Otros ya comprimidos o cifrados
    "pdf", "dmg", "squashfs", "snap", "appimage", "msi", "gpg", "age", "woff", "woff2",
];

/// `true` si la extensión dice que el fichero ya va comprimido.
pub fn extension_comprimida(ruta: &Path) -> bool {
    ruta.extension().and_then(OsStr::to_str).is_some_and(|e| {
        let e = e.to_ascii_lowercase();
        YA_COMPRIMIDAS.contains(&e.as_str())
    })
}

/// `true` si comprimir `datos` (se mira como mucho [`MUESTRA`] bytes)
/// compensa.
pub fn merece_comprimir(datos: &[u8]) -> bool {
    let muestra = &datos[..datos.len().min(MUESTRA)];
    if muestra.len() < 64 {
        return false;
    }
    match zstd::bulk::compress(muestra, 1) {
        Ok(c) => (c.len() as f64) < (muestra.len() as f64) * UMBRAL_MUESTRA,
        Err(_) => false,
    }
}

/// Compresor reutilizable (un contexto de zstd por hilo).
pub struct Compresor {
    contexto: zstd::bulk::Compressor<'static>,
}

impl std::fmt::Debug for Compresor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Compresor").finish_non_exhaustive()
    }
}

impl Compresor {
    /// Compresor al nivel `nivel`.
    pub fn nuevo(nivel: i32) -> Result<Self, ErrorRed> {
        Ok(Self {
            contexto: zstd::bulk::Compressor::new(nivel)
                .map_err(|e| ErrorRed::Local(format!("zstd: {e}")))?,
        })
    }

    /// Comprime `datos`. `None` si no ahorra lo suficiente: se envían tal
    /// cual.
    pub fn comprimir(&mut self, datos: &[u8]) -> Option<Vec<u8>> {
        let c = self.contexto.compress(datos).ok()?;
        ((c.len() as f64) < (datos.len() as f64) * UMBRAL_ENVIO).then_some(c)
    }
}

/// Descompresor reutilizable.
pub struct Descompresor {
    contexto: zstd::bulk::Decompressor<'static>,
}

impl std::fmt::Debug for Descompresor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Descompresor").finish_non_exhaustive()
    }
}

impl Descompresor {
    /// Descompresor nuevo.
    pub fn nuevo() -> Result<Self, ErrorRed> {
        Ok(Self {
            contexto: zstd::bulk::Decompressor::new()
                .map_err(|e| ErrorRed::Local(format!("zstd: {e}")))?,
        })
    }

    /// Descomprime un cuerpo que tiene que medir exactamente `longitud`.
    pub fn descomprimir(&mut self, datos: &[u8], longitud: usize) -> Result<Vec<u8>, ErrorRed> {
        let v = self
            .contexto
            .decompress(datos, longitud)
            .map_err(|e| ErrorRed::TramaDanada(format!("zstd: {e}")))?;
        if v.len() != longitud {
            return Err(ErrorRed::TramaDanada(
                "el paquete descomprimido no mide lo anunciado".to_owned(),
            ));
        }
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensiones() {
        assert!(extension_comprimida(Path::new("a/Foto.JPG")));
        assert!(extension_comprimida(Path::new("x.tar.gz")));
        assert!(!extension_comprimida(Path::new("main.rs")));
        assert!(!extension_comprimida(Path::new("sin_extension")));
    }

    #[test]
    fn muestra() {
        let texto = b"fn main() { println!(\"hola\"); }\n".repeat(2000);
        assert!(merece_comprimir(&texto));
        // Bytes pseudoaleatorios: no comprimen.
        let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
        let ruido: Vec<u8> = (0..MUESTRA)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x as u8
            })
            .collect();
        assert!(!merece_comprimir(&ruido));
        let mut c = Compresor::nuevo(3).unwrap();
        assert!(c.comprimir(&ruido).is_none());
        let z = c.comprimir(&texto).unwrap();
        let mut d = Descompresor::nuevo().unwrap();
        assert_eq!(d.descomprimir(&z, texto.len()).unwrap(), texto);
        assert!(d.descomprimir(&z, texto.len() - 1).is_err());
    }
}
