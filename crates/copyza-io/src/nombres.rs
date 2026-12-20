// SPDX-License-Identifier: GPL-3.0-or-later

//! Validación de nombres y rutas contra las reglas del destino. Funciones
//! puras: no tocan el disco.

use std::ffi::OsStr;
use std::path::Path;

use crate::{ErrorIo, ReglasNombres};

/// Comprueba un nombre (un solo componente) contra las reglas del destino.
/// Devuelve [`ErrorIo::NombreInvalido`] con el motivo si no vale.
pub fn validar_nombre(nombre: &OsStr, reglas: &ReglasNombres) -> Result<(), ErrorIo> {
    let _ = (nombre, reglas);
    Err(ErrorIo::NoImplementado("validar_nombre"))
}

/// Comprueba la longitud de una ruta de destino completa.
pub fn validar_ruta(ruta: &Path, reglas: &ReglasNombres) -> Result<(), ErrorIo> {
    let _ = (ruta, reglas);
    Err(ErrorIo::NoImplementado("validar_ruta"))
}

/// Clave para detectar colisiones en destinos que no distinguen mayúsculas:
/// dos nombres con la misma clave serían el mismo fichero. Plegado de
/// mayúsculas Unicode simple (`to_lowercase`) y, para HFS+, normalización NFD
/// (pendiente: decidir si se añade `unicode-normalization`).
pub fn clave_sin_mayusculas(nombre: &OsStr) -> Result<String, ErrorIo> {
    let _ = nombre;
    Err(ErrorIo::NoImplementado("clave_sin_mayusculas"))
}
