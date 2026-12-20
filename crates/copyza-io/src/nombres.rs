// SPDX-License-Identifier: GPL-3.0-or-later

//! Validación de nombres y rutas contra las reglas del destino. Funciones
//! puras: no tocan el disco.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use crate::{ErrorIo, MotivoNombre, ReglasNombres};

/// Caracteres que Windows no admite en un nombre (además de los de control).
const PROHIBIDOS_WINDOWS: &[char] = &['<', '>', ':', '"', '|', '?', '*', '\\', '/'];

/// Nombres de dispositivo de Windows. También valen con extensión
/// (`con.txt`) y, en COM y LPT, con los superíndices ¹ ² ³.
const RESERVADOS_WINDOWS: &[&str] = &["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];

/// Comprueba un nombre (un solo componente) contra las reglas del destino.
/// Devuelve [`ErrorIo::NombreInvalido`] con el motivo si no vale.
pub fn validar_nombre(nombre: &OsStr, reglas: &ReglasNombres) -> Result<(), ErrorIo> {
    motivo_nombre(nombre, reglas).map_or(Ok(()), |motivo| {
        Err(ErrorIo::NombreInvalido {
            ruta: PathBuf::from(nombre),
            motivo,
        })
    })
}

fn motivo_nombre(nombre: &OsStr, reglas: &ReglasNombres) -> Option<MotivoNombre> {
    if nombre.is_empty() || nombre == "." || nombre == ".." {
        return Some(MotivoNombre::Vacio);
    }
    let texto = nombre.to_str();
    if reglas.exige_unicode && texto.is_none() {
        return Some(MotivoNombre::CodificacionNoRepresentable);
    }
    if longitud(nombre, reglas) > reglas.max_nombre {
        return Some(MotivoNombre::NombreDemasiadoLargo);
    }
    // Sin Unicode válido solo se pueden mirar los bytes ASCII; en Unix
    // `to_string_lossy` conserva todos los ASCII tal cual.
    let texto = texto.map_or_else(|| nombre.to_string_lossy(), Into::into);
    if texto.contains('/') || texto.contains('\0') {
        return Some(MotivoNombre::CaracterProhibido);
    }
    if reglas.caracteres_windows
        && texto
            .chars()
            .any(|c| PROHIBIDOS_WINDOWS.contains(&c) || u32::from(c) < 32)
    {
        return Some(MotivoNombre::CaracterProhibido);
    }
    if reglas.nombres_reservados_windows && es_reservado_windows(&texto) {
        return Some(MotivoNombre::NombreReservado);
    }
    if reglas.sin_punto_o_espacio_final && (texto.ends_with('.') || texto.ends_with(' ')) {
        return Some(MotivoNombre::PuntoOEspacioFinal);
    }
    None
}

/// `true` si `nombre` es un dispositivo de Windows, con o sin extensión.
/// Windows ignora los espacios antes de la extensión (`CON .txt`).
fn es_reservado_windows(nombre: &str) -> bool {
    let base = nombre
        .split('.')
        .next()
        .unwrap_or(nombre)
        .trim_end_matches(' ');
    let mayusculas = base.to_uppercase();
    if RESERVADOS_WINDOWS.contains(&mayusculas.as_str()) {
        return true;
    }
    let mut caracteres = mayusculas.chars();
    let prefijo: String = caracteres.by_ref().take(3).collect();
    if prefijo != "COM" && prefijo != "LPT" {
        return false;
    }
    let resto: String = caracteres.collect();
    let mut resto = resto.chars();
    matches!(
        (resto.next(), resto.next()),
        (Some('1'..='9' | '¹' | '²' | '³'), None)
    )
}

/// Longitud de un nombre o una ruta en las unidades del destino: unidades
/// UTF-16 si es un sistema de ficheros de Windows y bytes en el resto.
fn longitud(texto: &OsStr, reglas: &ReglasNombres) -> usize {
    if reglas.caracteres_windows {
        match texto.to_str() {
            Some(s) => s.encode_utf16().count(),
            None => unidades_nativas(texto),
        }
    } else {
        bytes_nativos(texto)
    }
}

#[cfg(unix)]
fn bytes_nativos(texto: &OsStr) -> usize {
    use std::os::unix::ffi::OsStrExt;
    texto.as_bytes().len()
}

#[cfg(not(unix))]
fn bytes_nativos(texto: &OsStr) -> usize {
    texto.to_string_lossy().len()
}

#[cfg(windows)]
fn unidades_nativas(texto: &OsStr) -> usize {
    use std::os::windows::ffi::OsStrExt;
    texto.encode_wide().count()
}

#[cfg(not(windows))]
fn unidades_nativas(texto: &OsStr) -> usize {
    texto.to_string_lossy().encode_utf16().count()
}

/// Comprueba la longitud de una ruta de destino completa.
pub fn validar_ruta(ruta: &Path, reglas: &ReglasNombres) -> Result<(), ErrorIo> {
    match reglas.max_ruta {
        Some(maximo) if longitud(ruta.as_os_str(), reglas) > maximo => {
            Err(ErrorIo::NombreInvalido {
                ruta: ruta.to_path_buf(),
                motivo: MotivoNombre::RutaDemasiadoLarga,
            })
        }
        _ => Ok(()),
    }
}

/// Clave para detectar colisiones en destinos que no distinguen mayúsculas:
/// dos nombres con la misma clave serían el mismo fichero. Plegado de
/// mayúsculas Unicode simple (`to_lowercase`). La normalización NFD de HFS+
/// queda fuera: haría falta `unicode-normalization` y HFS+ ya no es el
/// sistema por defecto de macOS (APFS conserva la forma del nombre).
pub fn clave_sin_mayusculas(nombre: &OsStr) -> Result<String, ErrorIo> {
    nombre
        .to_str()
        .map(str::to_lowercase)
        .ok_or_else(|| ErrorIo::NombreInvalido {
            ruta: PathBuf::from(nombre),
            motivo: MotivoNombre::CodificacionNoRepresentable,
        })
}
