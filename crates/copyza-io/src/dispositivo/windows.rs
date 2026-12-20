// SPDX-License-Identifier: GPL-3.0-or-later

//! Discos físicos en Windows:
//!
//! 1. `GetVolumePathNameW` (raíz del volumen, también puntos de montaje en
//!    carpetas) y `GetDriveTypeW` (red, disco en RAM).
//! 2. `GetVolumeNameForVolumeMountPointW` → `\\?\Volume{GUID}` y
//!    `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS`: los discos del volumen (varios en
//!    volúmenes distribuidos o espacios de almacenamiento).
//! 3. Por disco, `\\.\PhysicalDriveN` con `IOCTL_STORAGE_QUERY_PROPERTY`:
//!    `StorageDeviceProperty` (`BusType`: NVMe, USB, SATA, SAS, iSCSI…, y el
//!    modelo) y `StorageDeviceSeekPenaltyProperty` (HDD o no).
//!
//! Los handles se abren sin derechos de acceso (`access_mode(0)`): las dos
//! IOCTL son `FILE_ANY_ACCESS` y así funcionan sin ser administrador.

use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::ptr::null_mut;

use windows_sys::Win32::Storage::FileSystem as sf;
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl as ctl;

use super::{ClaseDisco, DiscoFisico, IdDisco, juntar};

// De `Win32_System_WindowsProgramming`, que no está entre las características
// de windows-sys del workspace.
const DRIVE_REMOTE: u32 = 4;
const DRIVE_RAMDISK: u32 = 6;

/// Extensiones máximas que se piden de una vez (un volumen normal tiene una).
const EXTENSIONES_MAXIMAS: usize = 64;

fn ancha(s: &std::ffi::OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn de_ancha(b: &[u16]) -> String {
    let fin = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf16_lossy(&b[..fin])
}

/// Abre un dispositivo (`\\.\PhysicalDrive0`, `\\?\Volume{…}`) sin derechos.
fn abrir(ruta: &str) -> Option<File> {
    OpenOptions::new()
        .access_mode(0)
        .share_mode(sf::FILE_SHARE_READ | sf::FILE_SHARE_WRITE)
        .open(ruta)
        .ok()
}

/// `DeviceIoControl` con buffers de bytes; devuelve los bytes escritos.
fn control(fichero: &File, codigo: u32, entrada: &[u8], salida: &mut [u64]) -> Option<usize> {
    let mut devueltos = 0u32;
    // SAFETY: el handle es válido mientras viva `fichero`; los punteros y
    // tamaños son los de los dos buffers, que viven durante la llamada; sin
    // OVERLAPPED (handle síncrono).
    let ok = unsafe {
        DeviceIoControl(
            fichero.as_raw_handle(),
            codigo,
            entrada.as_ptr().cast::<c_void>(),
            u32::try_from(entrada.len()).ok()?,
            salida.as_mut_ptr().cast::<c_void>(),
            u32::try_from(size_of::<u64>() * salida.len()).ok()?,
            &mut devueltos,
            null_mut(),
        )
    };
    (ok != 0).then_some(devueltos as usize)
}

pub(super) fn discos(ruta: &Path) -> Vec<DiscoFisico> {
    let abs = std::path::absolute(ruta).unwrap_or_else(|_| ruta.to_path_buf());
    let w = ancha(abs.as_os_str());
    let mut raiz = vec![0u16; 1024];
    // SAFETY: `w` termina en NUL y `raiz` tiene la capacidad que se pasa.
    let ok = unsafe { sf::GetVolumePathNameW(w.as_ptr(), raiz.as_mut_ptr(), 1024) };
    if ok == 0 {
        return Vec::new();
    }
    let nombre_raiz = de_ancha(&raiz);
    // SAFETY: `raiz` es una cadena terminada en NUL.
    match unsafe { sf::GetDriveTypeW(raiz.as_ptr()) } {
        DRIVE_REMOTE => {
            return vec![DiscoFisico::nuevo(
                format!("red:{nombre_raiz}"),
                ClaseDisco::Red,
            )];
        }
        DRIVE_RAMDISK => {
            return vec![DiscoFisico::nuevo(
                format!("memoria:{nombre_raiz}"),
                ClaseDisco::Memoria,
            )];
        }
        _ => {}
    }
    let mut volumen = vec![0u16; 64];
    // SAFETY: `raiz` termina en NUL y `volumen` tiene la capacidad que se pasa.
    let ok =
        unsafe { sf::GetVolumeNameForVolumeMountPointW(raiz.as_ptr(), volumen.as_mut_ptr(), 64) };
    let nombre_volumen = if ok != 0 {
        de_ancha(&volumen)
    } else {
        // Sin GUID (raro): `\\.\C:`.
        format!(r"\\.\{}", nombre_raiz.trim_end_matches('\\'))
    };
    // CreateFile no acepta la barra final del nombre del volumen.
    let Some(h) = abrir(nombre_volumen.trim_end_matches('\\')) else {
        return vec![DiscoFisico::desconocido(format!("volumen:{nombre_raiz}"))];
    };
    let mut buf = vec![0u64; 1 + EXTENSIONES_MAXIMAS * 3];
    let Some(n) = control(&h, sf::IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, &[], &mut buf) else {
        return vec![DiscoFisico::desconocido(format!("volumen:{nombre_raiz}"))];
    };
    if n < size_of::<ctl::VOLUME_DISK_EXTENTS>() {
        return vec![DiscoFisico::desconocido(format!("volumen:{nombre_raiz}"))];
    }
    let p = buf.as_ptr().cast::<ctl::VOLUME_DISK_EXTENTS>();
    // SAFETY: el buffer está alineado a 8 (u64), tiene al menos un
    // VOLUME_DISK_EXTENTS completo y el sistema lo rellenó.
    let cuantas = unsafe { (*p).NumberOfDiskExtents } as usize;
    let cuantas = cuantas.min(EXTENSIONES_MAXIMAS);
    // SAFETY: `Extents` empieza dentro del buffer; se leen como mucho
    // EXTENSIONES_MAXIMAS, que caben en él (24 bytes cada una).
    let extensiones = unsafe {
        std::slice::from_raw_parts(
            std::ptr::addr_of!((*p).Extents).cast::<ctl::DISK_EXTENT>(),
            cuantas,
        )
    };
    let mut v = Vec::new();
    for e in extensiones {
        juntar(&mut v, disco_fisico(e.DiskNumber));
    }
    v
}

/// Consulta una propiedad de almacenamiento estándar.
fn propiedad(h: &File, id: ctl::STORAGE_PROPERTY_ID, salida: &mut [u64]) -> Option<usize> {
    let consulta = ctl::STORAGE_PROPERTY_QUERY {
        PropertyId: id,
        QueryType: ctl::PropertyStandardQuery,
        AdditionalParameters: [0],
    };
    // SAFETY: STORAGE_PROPERTY_QUERY es POD; se pasa como bytes.
    let bytes = unsafe {
        std::slice::from_raw_parts(
            std::ptr::addr_of!(consulta).cast::<u8>(),
            size_of::<ctl::STORAGE_PROPERTY_QUERY>(),
        )
    };
    control(h, ctl::IOCTL_STORAGE_QUERY_PROPERTY, bytes, salida)
}

/// Cadena ASCII terminada en NUL en `desplazamiento` dentro de `bytes`.
fn cadena_en(bytes: &[u8], desplazamiento: u32) -> Option<String> {
    let i = desplazamiento as usize;
    if i == 0 || i >= bytes.len() {
        return None;
    }
    let fin = bytes[i..]
        .iter()
        .position(|&b| b == 0)
        .map_or(bytes.len(), |f| i + f);
    let s = String::from_utf8_lossy(&bytes[i..fin]).trim().to_owned();
    (!s.is_empty()).then_some(s)
}

fn disco_fisico(numero: u32) -> DiscoFisico {
    let id = format!("PhysicalDrive{numero}");
    let Some(h) = abrir(&format!(r"\\.\{id}")) else {
        return DiscoFisico::desconocido(id);
    };
    let mut bus = None;
    let mut extraible = false;
    let mut modelo = None;
    let mut buf = vec![0u64; 128];
    if let Some(n) = propiedad(&h, ctl::StorageDeviceProperty, &mut buf)
        && n >= size_of::<ctl::STORAGE_DEVICE_DESCRIPTOR>()
    {
        let p = buf.as_ptr().cast::<ctl::STORAGE_DEVICE_DESCRIPTOR>();
        // SAFETY: buffer alineado a 8 con un STORAGE_DEVICE_DESCRIPTOR
        // completo que rellenó el sistema.
        let d = unsafe { &*p };
        bus = Some(d.BusType);
        extraible = d.RemovableMedia != 0;
        // SAFETY: se miran solo los `n` bytes que escribió el sistema, dentro
        // del buffer.
        let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), n) };
        let partes: Vec<String> = [d.VendorIdOffset, d.ProductIdOffset]
            .into_iter()
            .filter_map(|o| cadena_en(bytes, o))
            .collect();
        if !partes.is_empty() {
            modelo = Some(partes.join(" "));
        }
    }
    let mut buf = vec![0u64; 4];
    let rotacional = match propiedad(&h, ctl::StorageDeviceSeekPenaltyProperty, &mut buf) {
        Some(n) if n >= size_of::<ctl::DEVICE_SEEK_PENALTY_DESCRIPTOR>() => {
            let p = buf.as_ptr().cast::<ctl::DEVICE_SEEK_PENALTY_DESCRIPTOR>();
            // SAFETY: buffer alineado con un descriptor completo.
            Some(unsafe { (*p).IncursSeekPenalty } != 0)
        }
        _ => None,
    };
    let clase = clasificar(bus, rotacional);
    DiscoFisico {
        id: IdDisco(id),
        clase,
        rotacional,
        extraible: extraible || clase == ClaseDisco::Usb,
        modelo,
        planificador_es: None,
        capas: Vec::new(),
    }
}

fn clasificar(bus: Option<sf::STORAGE_BUS_TYPE>, rotacional: Option<bool>) -> ClaseDisco {
    match bus {
        Some(sf::BusTypeUsb | sf::BusTypeSd | sf::BusTypeMmc) => ClaseDisco::Usb,
        Some(sf::BusTypeNvme | sf::BusTypeSCM) => ClaseDisco::Nvme,
        Some(sf::BusTypeiScsi) => ClaseDisco::Red,
        _ => match rotacional {
            Some(true) => ClaseDisco::Hdd,
            Some(false) => ClaseDisco::Ssd,
            None => ClaseDisco::Desconocido,
        },
    }
}

#[cfg(test)]
mod pruebas {
    use super::*;

    #[test]
    fn clases_por_bus() {
        assert_eq!(
            clasificar(Some(sf::BusTypeNvme), Some(false)),
            ClaseDisco::Nvme
        );
        assert_eq!(
            clasificar(Some(sf::BusTypeUsb), Some(true)),
            ClaseDisco::Usb
        );
        assert_eq!(
            clasificar(Some(sf::BusTypeSata), Some(true)),
            ClaseDisco::Hdd
        );
        assert_eq!(
            clasificar(Some(sf::BusTypeSas), Some(false)),
            ClaseDisco::Ssd
        );
        assert_eq!(clasificar(None, None), ClaseDisco::Desconocido);
    }

    #[test]
    fn unidad_del_sistema() {
        let raiz = std::env::var_os("SystemDrive").unwrap_or_else(|| "C:".into());
        let mut r = std::path::PathBuf::from(raiz);
        r.push("\\");
        let d = discos(&r);
        assert!(!d.is_empty(), "{d:?}");
    }
}
