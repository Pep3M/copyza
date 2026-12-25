// SPDX-License-Identifier: GPL-3.0-or-later

//! Los ficheros del portapapeles de Windows: lo que deja el Explorador al
//! copiar (Ctrl+C) o cortar (Ctrl+X).
//!
//! - `CF_HDROP`: la lista de rutas ([`crate::dropfiles`]).
//! - `Preferred DropEffect`: `DROPEFFECT_MOVE` (2) si se cortó;
//!   `DROPEFFECT_COPY` (1, a menudo con `LINK`, 5) si se copió.

use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::ptr;
use std::time::Duration;

use windows_sys::Win32::Foundation::{GlobalFree, HANDLE};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};

use super::registro::ancho;
use crate::dropfiles;

/// `CF_HDROP`.
pub const CF_HDROP: u32 = 15;
const DROPEFFECT_COPY: u32 = 1;
const DROPEFFECT_MOVE: u32 = 2;

/// Ficheros del portapapeles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contenido {
    /// Las rutas, tal cual.
    pub rutas: Vec<PathBuf>,
    /// Se cortaron (pegar es mover).
    pub mover: bool,
}

/// El portapapeles abierto; se cierra al soltarlo.
struct Abierto;

impl Abierto {
    /// Otro programa puede tenerlo abierto un instante: se reintenta.
    fn abrir() -> io::Result<Self> {
        for _ in 0..20 {
            // SAFETY: sin ventana propietaria (nulo) vale para leer y para
            // escribir desde este hilo.
            if unsafe { OpenClipboard(ptr::null_mut()) } != 0 {
                return Ok(Self);
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        Err(io::Error::last_os_error())
    }
}

impl Drop for Abierto {
    fn drop(&mut self) {
        // SAFETY: se abrió en `abrir` y este hilo lo cierra una vez.
        unsafe { CloseClipboard() };
    }
}

fn formato_efecto() -> u32 {
    let nombre = ancho("Preferred DropEffect");
    // SAFETY: `nombre` acaba en cero.
    unsafe { RegisterClipboardFormatW(nombre.as_ptr()) }
}

/// Los bytes de un formato, si está.
fn datos(formato: u32) -> Option<Vec<u8>> {
    // SAFETY: con el portapapeles abierto; el bloque es del portapapeles y
    // solo se lee entre `GlobalLock` y `GlobalUnlock`.
    unsafe {
        if IsClipboardFormatAvailable(formato) == 0 {
            return None;
        }
        let h = GetClipboardData(formato);
        if h.is_null() {
            return None;
        }
        let tamano = GlobalSize(h);
        let p = GlobalLock(h);
        if p.is_null() {
            return None;
        }
        let v = std::slice::from_raw_parts(p.cast::<u8>(), tamano).to_vec();
        GlobalUnlock(h);
        Some(v)
    }
}

/// Si hay ficheros en el portapapeles (sin abrirlo: barato).
pub fn hay_ficheros() -> bool {
    // SAFETY: sin argumentos que puedan ser inválidos.
    unsafe { IsClipboardFormatAvailable(CF_HDROP) != 0 }
}

/// Los ficheros del portapapeles, o `None` si no hay.
pub fn leer() -> io::Result<Option<Contenido>> {
    let _abierto = Abierto::abrir()?;
    let Some(bloque) = datos(CF_HDROP) else {
        return Ok(None);
    };
    let Some(nombres) = dropfiles::leer(&bloque) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "CF_HDROP mal formado",
        ));
    };
    let rutas: Vec<PathBuf> = nombres
        .into_iter()
        .map(|n| PathBuf::from(OsString::from_wide(&n)))
        .collect();
    if rutas.is_empty() {
        return Ok(None);
    }
    let efecto = datos(formato_efecto())
        .and_then(|b| {
            b.get(..4)
                .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        })
        .unwrap_or(DROPEFFECT_COPY);
    let mover = efecto & DROPEFFECT_MOVE != 0 && efecto & DROPEFFECT_COPY == 0;
    Ok(Some(Contenido { rutas, mover }))
}

/// Pone `rutas` en el portapapeles como lo haría el Explorador (para las
/// pruebas).
pub fn escribir(rutas: &[&Path], mover: bool) -> io::Result<()> {
    let nombres: Vec<Vec<u16>> = rutas
        .iter()
        .map(|r| r.as_os_str().encode_wide().collect())
        .collect();
    let bloque = dropfiles::construir(&nombres);
    let efecto = if mover {
        DROPEFFECT_MOVE
    } else {
        DROPEFFECT_COPY
    }
    .to_le_bytes();
    let _abierto = Abierto::abrir()?;
    // SAFETY: con el portapapeles abierto por este hilo.
    if unsafe { EmptyClipboard() } == 0 {
        return Err(io::Error::last_os_error());
    }
    poner(CF_HDROP, &bloque)?;
    poner(formato_efecto(), &efecto)
}

fn poner(formato: u32, bytes: &[u8]) -> io::Result<()> {
    // SAFETY: bloque nuevo de `bytes.len()` bytes; se copia entre
    // `GlobalLock` y `GlobalUnlock`. Si `SetClipboardData` lo acepta, pasa a
    // ser del sistema; si no, se libera aquí.
    unsafe {
        let h = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
        if h.is_null() {
            return Err(io::Error::last_os_error());
        }
        let p = GlobalLock(h);
        if p.is_null() {
            GlobalFree(h);
            return Err(io::Error::last_os_error());
        }
        ptr::copy_nonoverlapping(bytes.as_ptr(), p.cast::<u8>(), bytes.len());
        GlobalUnlock(h);
        let puesto: HANDLE = SetClipboardData(formato, h);
        if puesto.is_null() {
            GlobalFree(h);
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}
