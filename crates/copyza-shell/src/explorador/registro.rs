// SPDX-License-Identifier: GPL-3.0-or-later

//! Lo justo del registro de Windows, siempre bajo `HKEY_CURRENT_USER`.

use std::io;
use std::ptr;

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW,
    RegQueryInfoKeyW, RegQueryValueExW, RegSetValueExW,
};

/// Texto en UTF-16 terminado en cero.
pub fn ancho(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn resultado(codigo: u32) -> io::Result<()> {
    if codigo == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(codigo as i32))
    }
}

/// Una clave abierta. Se cierra al soltarla.
#[derive(Debug)]
pub struct Clave(HKEY);

impl Drop for Clave {
    fn drop(&mut self) {
        // SAFETY: la clave la abrió esta estructura y se cierra una sola vez.
        unsafe { RegCloseKey(self.0) };
    }
}

impl Clave {
    /// Crea (o abre) `ruta` bajo `HKEY_CURRENT_USER`, con sus padres.
    pub fn crear(ruta: &str) -> io::Result<Self> {
        let r = ancho(ruta);
        let mut h: HKEY = ptr::null_mut();
        // SAFETY: `r` acaba en cero y vive durante la llamada; `h` es un
        // puntero válido a una variable local.
        let codigo = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                r.as_ptr(),
                0,
                ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_READ | KEY_WRITE,
                ptr::null(),
                &mut h,
                ptr::null_mut(),
            )
        };
        resultado(codigo).map(|()| Self(h))
    }

    /// Abre `ruta` si existe.
    pub fn abrir(ruta: &str) -> io::Result<Option<Self>> {
        let r = ancho(ruta);
        let mut h: HKEY = ptr::null_mut();
        // SAFETY: como en `crear`.
        let codigo = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                r.as_ptr(),
                0,
                KEY_READ | KEY_WRITE,
                &mut h,
            )
        };
        match codigo {
            ERROR_SUCCESS => Ok(Some(Self(h))),
            ERROR_FILE_NOT_FOUND => Ok(None),
            c => Err(io::Error::from_raw_os_error(c as i32)),
        }
    }

    /// Pone un valor de texto (`""` es el valor por defecto de la clave).
    pub fn poner_texto(&self, nombre: &str, valor: &str) -> io::Result<()> {
        let n = ancho(nombre);
        let v = ancho(valor);
        let bytes = u32::try_from(v.len() * 2).map_err(|_| io::ErrorKind::InvalidInput)?;
        // SAFETY: `v` tiene `bytes` bytes y vive durante la llamada.
        resultado(unsafe {
            RegSetValueExW(self.0, n.as_ptr(), 0, REG_SZ, v.as_ptr().cast(), bytes)
        })
    }

    /// Pone un valor DWORD.
    pub fn poner_dword(&self, nombre: &str, valor: u32) -> io::Result<()> {
        let n = ancho(nombre);
        let b = valor.to_le_bytes();
        // SAFETY: `b` tiene 4 bytes.
        resultado(unsafe { RegSetValueExW(self.0, n.as_ptr(), 0, REG_DWORD, b.as_ptr(), 4) })
    }

    /// Lee un valor de texto. `None` si no está o no es texto.
    pub fn texto(&self, nombre: &str) -> io::Result<Option<String>> {
        let n = ancho(nombre);
        let mut tipo = 0;
        let mut tamano = 0u32;
        // SAFETY: primero se pide solo el tamaño (sin búfer).
        let codigo = unsafe {
            RegQueryValueExW(
                self.0,
                n.as_ptr(),
                ptr::null(),
                &mut tipo,
                ptr::null_mut(),
                &mut tamano,
            )
        };
        if codigo == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        resultado(codigo)?;
        if tipo != REG_SZ {
            return Ok(None);
        }
        let mut buf = vec![0u16; (tamano as usize).div_ceil(2) + 1];
        let mut tamano_buf =
            u32::try_from(buf.len() * 2).map_err(|_| io::ErrorKind::InvalidData)?;
        // SAFETY: `buf` tiene `tamano_buf` bytes.
        resultado(unsafe {
            RegQueryValueExW(
                self.0,
                n.as_ptr(),
                ptr::null(),
                &mut tipo,
                buf.as_mut_ptr().cast(),
                &mut tamano_buf,
            )
        })?;
        let usados = (tamano_buf as usize / 2).min(buf.len());
        let texto = &buf[..usados];
        let sin_cero = texto.split(|&c| c == 0).next().unwrap_or(&[]);
        Ok(Some(String::from_utf16_lossy(sin_cero)))
    }

    /// Lee un valor DWORD. `None` si no está o es de otro tipo.
    pub fn dword(&self, nombre: &str) -> io::Result<Option<u32>> {
        let n = ancho(nombre);
        let mut tipo = 0;
        let mut b = [0u8; 4];
        let mut tamano = 4u32;
        // SAFETY: `b` tiene 4 bytes.
        let codigo = unsafe {
            RegQueryValueExW(
                self.0,
                n.as_ptr(),
                ptr::null(),
                &mut tipo,
                b.as_mut_ptr(),
                &mut tamano,
            )
        };
        if codigo == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        // Otro tipo más largo que 4 bytes da ERROR_MORE_DATA: no es nuestro.
        if codigo != ERROR_SUCCESS || tipo != REG_DWORD || tamano != 4 {
            return Ok(None);
        }
        Ok(Some(u32::from_le_bytes(b)))
    }

    /// Borra un valor; si no estaba, nada.
    pub fn borrar_valor(&self, nombre: &str) -> io::Result<()> {
        let n = ancho(nombre);
        // SAFETY: `n` acaba en cero.
        match unsafe { RegDeleteValueW(self.0, n.as_ptr()) } {
            ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
            c => Err(io::Error::from_raw_os_error(c as i32)),
        }
    }

    /// Sin subclaves ni valores (tampoco el valor por defecto).
    pub fn vacia(&self) -> io::Result<bool> {
        let mut subclaves = 0u32;
        let mut valores = 0u32;
        // SAFETY: solo se piden los dos contadores; lo demás va a nulo.
        resultado(unsafe {
            RegQueryInfoKeyW(
                self.0,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null(),
                &mut subclaves,
                ptr::null_mut(),
                ptr::null_mut(),
                &mut valores,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            )
        })?;
        Ok(subclaves == 0 && valores == 0)
    }
}

/// Borra `ruta` con todo lo que tenga; si no existía, nada.
pub fn borrar_arbol(ruta: &str) -> io::Result<()> {
    let r = ancho(ruta);
    // SAFETY: `r` acaba en cero.
    match unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, r.as_ptr()) } {
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => {}
        c => return Err(io::Error::from_raw_os_error(c as i32)),
    }
    // RegDeleteTreeW vacía la clave; en algunas versiones la deja.
    // SAFETY: como arriba.
    match unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, r.as_ptr()) } {
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
        c => Err(io::Error::from_raw_os_error(c as i32)),
    }
}

/// Borra `ruta` si existe y está vacía. Dice si la borró.
pub fn borrar_si_vacia(ruta: &str) -> io::Result<bool> {
    let vacia = match Clave::abrir(ruta)? {
        None => return Ok(false),
        Some(c) => c.vacia()?,
    };
    if !vacia {
        return Ok(false);
    }
    let r = ancho(ruta);
    // SAFETY: `r` acaba en cero.
    match unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, r.as_ptr()) } {
        ERROR_SUCCESS => Ok(true),
        ERROR_FILE_NOT_FOUND => Ok(false),
        c => Err(io::Error::from_raw_os_error(c as i32)),
    }
}
