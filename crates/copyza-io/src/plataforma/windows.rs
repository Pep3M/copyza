// SPDX-License-Identifier: GPL-3.0-or-later

//! Windows (windows-sys): `FSCTL_DUPLICATE_EXTENTS_TO_FILE` (clonar en ReFS y
//! Dev Drive; destino reservado al tamaño y rangos alineados al clúster),
//! `CopyFile2` (en el núcleo, con ODX y copia en el servidor SMB3),
//! `FILE_FLAG_NO_BUFFERING` (sin caché; buffers, desplazamientos y longitudes
//! alineados al sector), `SetFileInformationByHandle(FileAllocationInfo)`,
//! `MoveFileExW` con MOVEFILE_WRITE_THROUGH, `FindFirstStreamW` (ADS),
//! `GetSecurityInfo`/`SetSecurityInfo` (DACL), `FileBasicInfo` (fechas y
//! atributos), `FSCTL_QUERY_ALLOCATED_RANGES` + `FSCTL_SET_SPARSE` (huecos) y
//! rutas largas con el prefijo `\\?\`.

use std::ffi::{OsString, c_void};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::mem::{MaybeUninit, size_of};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::{FileExt, FileTypeExt, MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{
    self as base, FILETIME, HANDLE, INVALID_HANDLE_VALUE, LocalFree,
};
use windows_sys::Win32::Security::Authorization::{
    GetSecurityInfo, SE_FILE_OBJECT, SetSecurityInfo,
};
use windows_sys::Win32::Security::{
    ACL, DACL_SECURITY_INFORMATION, GROUP_SECURITY_INFORMATION, GetAce,
    GetSecurityDescriptorControl, OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR, PSID, SE_DACL_PROTECTED, UNPROTECTED_DACL_SECURITY_INFORMATION,
};
use windows_sys::Win32::Storage::FileSystem as sf;
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl as ctl;

use super::LecturaAbierta;
use crate::{
    EntradaCarpeta, ErrorIo, EstadoEntrada, IdVolumen, InfoVolumen, InformeMetadatos,
    OpcionesMetadatos, Operacion, ParteMetadatos, ReglasNombres, TipoEntrada, TipoSistemaFicheros,
};

// Constantes de `Win32_System_SystemServices`, que no está entre las
// características de windows-sys del workspace.
const FILE_SUPPORTS_BLOCK_REFCOUNTING: u32 = 0x0800_0000;
const FILE_READ_ONLY_VOLUME: u32 = 0x0008_0000;
const FILE_CS_FLAG_CASE_SENSITIVE_DIR: u32 = 0x1;
const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;

/// Atributos que se copian del origen (el resto los pone el sistema).
const ATRIBUTOS_COPIABLES: u32 = sf::FILE_ATTRIBUTE_READONLY
    | sf::FILE_ATTRIBUTE_HIDDEN
    | sf::FILE_ATTRIBUTE_SYSTEM
    | sf::FILE_ATTRIBUTE_ARCHIVE
    | sf::FILE_ATTRIBUTE_NOT_CONTENT_INDEXED
    | sf::FILE_ATTRIBUTE_TEMPORARY;

/// 1601-01-01 → 1970-01-01 en intervalos de 100 ns.
const EPOCA_UNIX: i64 = 116_444_736_000_000_000;

fn comprobar(ok: windows_sys::core::BOOL) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn codigo(e: &io::Error, codigo: u32) -> bool {
    e.raw_os_error() == i32::try_from(codigo).ok()
}

fn h(fichero: &File) -> HANDLE {
    fichero.as_raw_handle()
}

/// Ruta para las funciones de windows-sys: absoluta, con `\` y el prefijo
/// `\\?\` (o `\\?\UNC\`) para pasar de 260 caracteres, terminada en nulo.
fn ancha(ruta: &Path) -> io::Result<Vec<u16>> {
    let absoluta = std::path::absolute(ruta)?;
    let mut v: Vec<u16> = absoluta.as_os_str().encode_wide().collect();
    for c in &mut v {
        if *c == u16::from(b'/') {
            *c = u16::from(b'\\');
        }
    }
    let u = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
    let mut r = if v.starts_with(&u(r"\\?\")) || v.starts_with(&u(r"\\.\")) {
        v
    } else if v.starts_with(&u(r"\\")) {
        let mut r = u(r"\\?\UNC\");
        r.extend_from_slice(&v[2..]);
        r
    } else {
        let mut r = u(r"\\?\");
        r.extend(v);
        r
    };
    r.push(0);
    Ok(r)
}

/// Abre sin pedir datos: para leer o fijar atributos, seguridad o
/// información del volumen. `seguir = false` abre el enlace, no su objetivo.
fn abrir_atributos(ruta: &Path, acceso: u32, seguir: bool) -> io::Result<File> {
    let mut banderas = sf::FILE_FLAG_BACKUP_SEMANTICS;
    if !seguir {
        banderas |= sf::FILE_FLAG_OPEN_REPARSE_POINT;
    }
    OpenOptions::new()
        .access_mode(acceso)
        .share_mode(sf::FILE_SHARE_READ | sf::FILE_SHARE_WRITE | sf::FILE_SHARE_DELETE)
        .custom_flags(banderas)
        .open(ruta)
}

/// `GetFileInformationByHandleEx` con la estructura `T` de su clase.
fn info<T>(fichero: &File, clase: sf::FILE_INFO_BY_HANDLE_CLASS) -> io::Result<T> {
    let mut valor = MaybeUninit::<T>::zeroed();
    // SAFETY: handle válido y buffer del tamaño de `T`, que es la estructura
    // de windows-sys para `clase`.
    comprobar(unsafe {
        sf::GetFileInformationByHandleEx(
            h(fichero),
            clase,
            valor.as_mut_ptr().cast(),
            size_of::<T>() as u32,
        )
    })?;
    // SAFETY: las estructuras de windows-sys son POD (todo a cero es válido)
    // y la llamada la ha rellenado.
    Ok(unsafe { valor.assume_init() })
}

/// `SetFileInformationByHandle` con la estructura `T` de su clase.
fn fijar_info<T>(
    fichero: &File,
    clase: sf::FILE_INFO_BY_HANDLE_CLASS,
    valor: &T,
) -> io::Result<()> {
    // SAFETY: handle válido; `valor` vive durante la llamada y es la
    // estructura de windows-sys para `clase`.
    comprobar(unsafe {
        sf::SetFileInformationByHandle(
            h(fichero),
            clase,
            std::ptr::from_ref(valor).cast(),
            size_of::<T>() as u32,
        )
    })
}

fn por_handle(fichero: &File) -> io::Result<sf::BY_HANDLE_FILE_INFORMATION> {
    let mut valor = MaybeUninit::<sf::BY_HANDLE_FILE_INFORMATION>::zeroed();
    // SAFETY: handle válido y estructura del tipo que pide la función.
    comprobar(unsafe { sf::GetFileInformationByHandle(h(fichero), valor.as_mut_ptr()) })?;
    // SAFETY: estructura POD rellenada por la llamada.
    Ok(unsafe { valor.assume_init() })
}

/// `DeviceIoControl` síncrono. Devuelve los bytes escritos en la salida.
///
/// # Safety
/// `entrada` y `salida` tienen que apuntar a buffers válidos de los tamaños
/// dados (o ser nulos con tamaño 0) con el formato que exige `codigo`.
unsafe fn control(
    fichero: &File,
    codigo: u32,
    entrada: *const c_void,
    tam_entrada: u32,
    salida: *mut c_void,
    tam_salida: u32,
) -> io::Result<u32> {
    let mut devueltos = 0u32;
    // SAFETY: lo garantiza quien llama; handle síncrono (sin OVERLAPPED).
    comprobar(unsafe {
        DeviceIoControl(
            h(fichero),
            codigo,
            entrada,
            tam_entrada,
            salida,
            tam_salida,
            &mut devueltos,
            null_mut(),
        )
    })?;
    Ok(devueltos)
}

fn fecha(t: i64) -> Option<SystemTime> {
    if t <= 0 {
        return None;
    }
    let d = t - EPOCA_UNIX;
    let duracion = |d: i64| {
        let d = d.unsigned_abs();
        Duration::new(d / 10_000_000, ((d % 10_000_000) * 100) as u32)
    };
    if d >= 0 {
        UNIX_EPOCH.checked_add(duracion(d))
    } else {
        UNIX_EPOCH.checked_sub(duracion(d))
    }
}

fn filetime(ft: FILETIME) -> i64 {
    ((u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime)) as i64
}

fn tipo_de(atributos: u32, etiqueta: u32) -> TipoEntrada {
    if atributos & sf::FILE_ATTRIBUTE_REPARSE_POINT != 0
        && (etiqueta == IO_REPARSE_TAG_SYMLINK || etiqueta == IO_REPARSE_TAG_MOUNT_POINT)
    {
        TipoEntrada::Enlace
    } else if atributos & sf::FILE_ATTRIBUTE_DIRECTORY != 0 {
        TipoEntrada::Carpeta
    } else {
        TipoEntrada::Fichero
    }
}

#[allow(clippy::too_many_arguments)]
fn estado_de(
    atributos: u32,
    etiqueta: u32,
    fin: i64,
    asignado: i64,
    escritura: i64,
    volumen: IdVolumen,
    id_fichero: u128,
) -> EstadoEntrada {
    let tipo = tipo_de(atributos, etiqueta);
    let tamano = if tipo == TipoEntrada::Carpeta {
        0
    } else {
        u64::try_from(fin).unwrap_or(0)
    };
    EstadoEntrada {
        tipo,
        tamano,
        modificado: fecha(escritura),
        volumen,
        id_fichero,
        disperso_probable: tipo == TipoEntrada::Fichero && asignado < fin,
        solo_lectura: atributos & sf::FILE_ATTRIBUTE_READONLY != 0,
    }
}

pub(crate) fn estado(ruta: &Path) -> io::Result<EstadoEntrada> {
    let f = match abrir_atributos(ruta, sf::FILE_READ_ATTRIBUTES, false) {
        Ok(f) => f,
        // Ficheros abiertos en exclusiva (pagefile.sys…): datos del listado.
        Err(e) if codigo(&e, base::ERROR_SHARING_VIOLATION) => return estado_sin_abrir(ruta),
        Err(e) => return Err(e),
    };
    let bh = por_handle(&f)?;
    let etiqueta: sf::FILE_ATTRIBUTE_TAG_INFO = info(&f, sf::FileAttributeTagInfo)?;
    let estandar: sf::FILE_STANDARD_INFO = info(&f, sf::FileStandardInfo)?;
    let id = match info::<sf::FILE_ID_INFO>(&f, sf::FileIdInfo) {
        Ok(i) => u128::from_le_bytes(i.FileId.Identifier),
        Err(_) => (u128::from(bh.nFileIndexHigh) << 32) | u128::from(bh.nFileIndexLow),
    };
    Ok(estado_de(
        bh.dwFileAttributes,
        etiqueta.ReparseTag,
        estandar.EndOfFile,
        estandar.AllocationSize,
        filetime(bh.ftLastWriteTime),
        IdVolumen(u64::from(bh.dwVolumeSerialNumber)),
        id,
    ))
}

fn estado_sin_abrir(ruta: &Path) -> io::Result<EstadoEntrada> {
    let m = fs::symlink_metadata(ruta)?;
    let volumen = ruta
        .parent()
        .and_then(|p| estado(p).ok())
        .map_or(IdVolumen(0), |e| e.volumen);
    let tipo = if m.file_type().is_symlink() {
        TipoEntrada::Enlace
    } else if m.is_dir() {
        TipoEntrada::Carpeta
    } else {
        TipoEntrada::Fichero
    };
    Ok(EstadoEntrada {
        tipo,
        tamano: if tipo == TipoEntrada::Carpeta {
            0
        } else {
            m.len()
        },
        modificado: m.modified().ok(),
        volumen,
        id_fichero: 0,
        disperso_probable: m.file_attributes() & sf::FILE_ATTRIBUTE_SPARSE_FILE != 0,
        solo_lectura: m.file_attributes() & sf::FILE_ATTRIBUTE_READONLY != 0,
    })
}

/// Lista con `FileIdBothDirectoryInfo`: una sola llamada devuelve muchas
/// entradas con tamaño, fechas, atributos, etiqueta de reparse (en `EaSize`)
/// e identificador, sin abrir cada fichero.
pub(crate) fn listar(carpeta: &Path) -> Result<Vec<EntradaCarpeta>, ErrorIo> {
    let error = |e| ErrorIo::sistema(Operacion::Listar, carpeta, e);
    let dir = abrir_atributos(
        carpeta,
        sf::FILE_LIST_DIRECTORY | sf::FILE_READ_ATTRIBUTES | sf::SYNCHRONIZE,
        true,
    )
    .map_err(error)?;
    let volumen = IdVolumen(u64::from(
        por_handle(&dir).map_err(error)?.dwVolumeSerialNumber,
    ));
    // u64 para que el buffer esté alineado a 8, como exigen las entradas.
    let mut buffer = vec![0u64; 8 * 1024];
    let tam_buffer = (buffer.len() * size_of::<u64>()) as u32;
    let mut clase = sf::FileIdBothDirectoryRestartInfo;
    let mut entradas = Vec::new();
    loop {
        // SAFETY: handle de carpeta válido y buffer de `tam_buffer` bytes.
        let ok = unsafe {
            sf::GetFileInformationByHandleEx(h(&dir), clase, buffer.as_mut_ptr().cast(), tam_buffer)
        };
        if ok == 0 {
            let e = io::Error::last_os_error();
            if codigo(&e, base::ERROR_NO_MORE_FILES) {
                break;
            }
            return Err(error(e));
        }
        clase = sf::FileIdBothDirectoryInfo;
        let base_ptr = buffer.as_ptr().cast::<u8>();
        let mut desplazamiento = 0usize;
        loop {
            // SAFETY: el sistema ha escrito en el buffer entradas
            // `FILE_ID_BOTH_DIR_INFO` alineadas a 8 y encadenadas por
            // `NextEntryOffset`; el nombre ocupa `FileNameLength` bytes desde
            // `FileName`, dentro del buffer.
            let (entrada, nombre) = unsafe {
                let p = base_ptr
                    .add(desplazamiento)
                    .cast::<sf::FILE_ID_BOTH_DIR_INFO>();
                let nombre = std::slice::from_raw_parts(
                    (&raw const (*p).FileName).cast::<u16>(),
                    (*p).FileNameLength as usize / 2,
                );
                (&*p, nombre)
            };
            let punto = u16::from(b'.');
            if nombre != [punto] && nombre != [punto, punto] {
                entradas.push(EntradaCarpeta {
                    nombre: OsString::from_wide(nombre),
                    estado: estado_de(
                        entrada.FileAttributes,
                        entrada.EaSize,
                        entrada.EndOfFile,
                        entrada.AllocationSize,
                        entrada.LastWriteTime,
                        volumen,
                        u128::from(entrada.FileId as u64),
                    ),
                });
            }
            if entrada.NextEntryOffset == 0 {
                break;
            }
            desplazamiento += entrada.NextEntryOffset as usize;
        }
    }
    Ok(entradas)
}

/// `GetVolumeInformationByHandleW`: número de serie, sistema de ficheros,
/// banderas y longitud máxima de un nombre.
fn info_volumen(fichero: &File) -> io::Result<(u32, u32, u32, String)> {
    let (mut serie, mut max_componente, mut banderas) = (0u32, 0u32, 0u32);
    let mut nombre = [0u16; 64];
    // SAFETY: handle válido y buffers del tamaño indicado.
    comprobar(unsafe {
        sf::GetVolumeInformationByHandleW(
            h(fichero),
            null_mut(),
            0,
            &mut serie,
            &mut max_componente,
            &mut banderas,
            nombre.as_mut_ptr(),
            nombre.len() as u32,
        )
    })?;
    let fin = nombre.iter().position(|c| *c == 0).unwrap_or(nombre.len());
    Ok((
        serie,
        max_componente,
        banderas,
        String::from_utf16_lossy(&nombre[..fin]),
    ))
}

fn alineacion_sector(fichero: &File) -> usize {
    info::<sf::FILE_STORAGE_INFO>(fichero, sf::FileStorageInfo).map_or(4096, |s| {
        (s.LogicalBytesPerSector
            .max(s.PhysicalBytesPerSectorForPerformance)
            .max(512) as usize)
            .next_power_of_two()
    })
}

pub(crate) fn volumen(ruta: &Path) -> io::Result<InfoVolumen> {
    let f = abrir_atributos(ruta, sf::FILE_READ_ATTRIBUTES, true)?;
    let (serie, max_componente, banderas, nombre) = info_volumen(&f)?;
    let tipo = match nombre.as_str() {
        "NTFS" => TipoSistemaFicheros::Ntfs,
        "ReFS" => TipoSistemaFicheros::Refs,
        "FAT32" | "FAT" | "FAT16" | "FAT12" => TipoSistemaFicheros::Fat32,
        "exFAT" => TipoSistemaFicheros::Exfat,
        otro => TipoSistemaFicheros::Otro(otro.to_owned()),
    };
    // --- F8B: en una carpeta compartida, el nombre es el del sistema de
    // ficheros del servidor («NTFS»): lo que cuenta es que se llega por SMB.
    let tipo = if es_smb(&f) {
        TipoSistemaFicheros::Smb
    } else {
        tipo
    };
    // --- fin F8B ---
    let es_carpeta = f.metadata()?.is_dir();
    let absoluta = std::path::absolute(ruta)?;
    let carpeta = if es_carpeta {
        absoluta.as_path()
    } else {
        absoluta.parent().unwrap_or(&absoluta)
    };
    let (mut libre, mut total, mut libre_total) = (0u64, 0u64, 0u64);
    let w = ancha(carpeta)?;
    // SAFETY: cadena terminada en nulo y punteros a u64 válidos.
    comprobar(unsafe {
        sf::GetDiskFreeSpaceExW(w.as_ptr(), &mut libre, &mut total, &mut libre_total)
    })?;
    let mut reglas = ReglasNombres::para(&tipo);
    if max_componente > 0 {
        reglas.max_nombre = max_componente as usize;
    }
    // NTFS dice FILE_CASE_SENSITIVE_SEARCH aunque Win32 no distinga; lo que
    // cuenta es el atributo por carpeta (WSL, `fsutil setCaseSensitiveInfo`).
    if es_carpeta
        && let Ok(cs) = info::<sf::FILE_CASE_SENSITIVE_INFO>(&f, sf::FileCaseSensitiveInfo)
        && cs.Flags & FILE_CS_FLAG_CASE_SENSITIVE_DIR != 0
    {
        reglas.distingue_mayusculas = Some(true);
    }
    Ok(InfoVolumen {
        id: IdVolumen(u64::from(serie)),
        libre,
        total,
        max_fichero: (tipo == TipoSistemaFicheros::Fat32).then_some(u64::from(u32::MAX)),
        alineacion_directa: alineacion_sector(&f),
        reglas,
        solo_lectura: banderas & FILE_READ_ONLY_VOLUME != 0,
        tipo,
    })
}

pub(crate) fn leer_en(fichero: &File, buffer: &mut [u8], desplazamiento: u64) -> io::Result<usize> {
    loop {
        match fichero.seek_read(buffer, desplazamiento) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) if codigo(&e, base::ERROR_HANDLE_EOF) => return Ok(0),
            r => return r,
        }
    }
}

pub(crate) fn escribir_en(fichero: &File, datos: &[u8], desplazamiento: u64) -> io::Result<()> {
    let mut hecho = 0usize;
    while hecho < datos.len() {
        match fichero.seek_write(&datos[hecho..], desplazamiento + hecho as u64) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => hecho += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// `FSCTL_SET_SPARSE`: sin esto, `set_len` reservaría los huecos.
pub(crate) fn marcar_disperso(fichero: &File) -> io::Result<()> {
    // SAFETY: FSCTL_SET_SPARSE admite entrada nula (= marcar) y sin salida.
    unsafe { control(fichero, ctl::FSCTL_SET_SPARSE, null(), 0, null_mut(), 0) }.map(|_| ())
}

/// Rangos con datos de un fichero disperso (`FSCTL_QUERY_ALLOCATED_RANGES`).
/// `None` si no está marcado como disperso.
pub(crate) fn regiones_datos(fichero: &File, tamano: u64) -> io::Result<Option<Vec<(u64, u64)>>> {
    if tamano == 0 {
        return Ok(None);
    }
    let basica: sf::FILE_BASIC_INFO = info(fichero, sf::FileBasicInfo)?;
    if basica.FileAttributes & sf::FILE_ATTRIBUTE_SPARSE_FILE == 0 {
        return Ok(None);
    }
    let tam_rango = size_of::<ctl::FILE_ALLOCATED_RANGE_BUFFER>();
    let total = i64::try_from(tamano).unwrap_or(i64::MAX);
    let mut consulta = ctl::FILE_ALLOCATED_RANGE_BUFFER {
        FileOffset: 0,
        Length: total,
    };
    let vacio = ctl::FILE_ALLOCATED_RANGE_BUFFER {
        FileOffset: 0,
        Length: 0,
    };
    let mut salida = vec![vacio; 256];
    let mut regiones = Vec::new();
    loop {
        // SAFETY: entrada y salida son buffers válidos del tipo que pide el
        // FSCTL, con sus tamaños.
        let r = unsafe {
            control(
                fichero,
                ctl::FSCTL_QUERY_ALLOCATED_RANGES,
                (&raw const consulta).cast(),
                tam_rango as u32,
                salida.as_mut_ptr().cast(),
                (salida.len() * tam_rango) as u32,
            )
        };
        let (devueltos, mas) = match r {
            Ok(n) => (n, false),
            Err(e) if codigo(&e, base::ERROR_MORE_DATA) => {
                ((salida.len() * tam_rango) as u32, true)
            }
            Err(e) => return Err(e),
        };
        let n = devueltos as usize / tam_rango;
        for rango in &salida[..n] {
            let inicio = u64::try_from(rango.FileOffset).unwrap_or(0);
            let fin = inicio
                .saturating_add(u64::try_from(rango.Length).unwrap_or(0))
                .min(tamano);
            if fin > inicio {
                regiones.push((inicio, fin - inicio));
            }
        }
        if !mas || n == 0 {
            break;
        }
        let ultimo = salida[n - 1];
        let siguiente = ultimo.FileOffset + ultimo.Length;
        if siguiente >= total {
            break;
        }
        consulta = ctl::FILE_ALLOCATED_RANGE_BUFFER {
            FileOffset: siguiente,
            Length: total - siguiente,
        };
    }
    if regiones.len() == 1 && regiones[0] == (0, tamano) {
        return Ok(None);
    }
    Ok(Some(regiones))
}

pub(crate) fn preparar_origen(_origen: &File) {}

pub(crate) fn expulsar_cache(_fichero: &File) {}

/// `SetFileInformationByHandle(FileAllocationInfo)`. Solo importa el disco
/// lleno; lo demás se ignora.
pub(crate) fn reservar(destino: &File, tamano: u64) -> io::Result<()> {
    if tamano < (1 << 20) {
        return Ok(());
    }
    let reserva = sf::FILE_ALLOCATION_INFO {
        AllocationSize: i64::try_from(tamano).unwrap_or(i64::MAX),
    };
    match fijar_info(destino, sf::FileAllocationInfo, &reserva) {
        Err(e)
            if codigo(&e, base::ERROR_DISK_FULL)
                || codigo(&e, base::ERROR_HANDLE_DISK_FULL)
                || codigo(&e, base::ERROR_DISK_QUOTA_EXCEEDED) =>
        {
            Err(e)
        }
        _ => Ok(()),
    }
}

pub(crate) fn es_rechazo_sin_cache(e: &io::Error) -> bool {
    codigo(e, base::ERROR_INVALID_PARAMETER)
}

/// Sin caché: `FILE_FLAG_NO_BUFFERING`, con lecturas alineadas al sector.
pub(crate) fn abrir_lectura(ruta: &Path, sin_cache: bool) -> io::Result<LecturaAbierta> {
    if sin_cache {
        match OpenOptions::new()
            .read(true)
            .custom_flags(sf::FILE_FLAG_NO_BUFFERING)
            .open(ruta)
        {
            Ok(fichero) => {
                let alineacion = alineacion_sector(&fichero);
                return Ok(LecturaAbierta {
                    fichero,
                    alineacion,
                    sin_cache: true,
                });
            }
            Err(e) if es_rechazo_sin_cache(&e) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(LecturaAbierta {
        fichero: File::open(ruta)?,
        alineacion: 1,
        sin_cache: false,
    })
}

/// `FSCTL_DUPLICATE_EXTENTS_TO_FILE` (ReFS, Dev Drive): mismo estado de
/// integridad y de dispersión que el origen, destino con el tamaño final y
/// rangos alineados al clúster (el último se redondea hacia arriba).
pub(crate) fn clonar(origen: &File, _ruta_origen: &Path, destino: &Path) -> io::Result<()> {
    let tamano = origen.metadata()?.len();
    let destino = super::sin_seguir_enlaces(
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true),
    )
    .open(destino)?;
    let (_, _, banderas, _) = info_volumen(&destino)?;
    if banderas & FILE_SUPPORTS_BLOCK_REFCOUNTING == 0 {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "el volumen no admite clonado de bloques",
        ));
    }
    let mut integridad = ctl::FSCTL_GET_INTEGRITY_INFORMATION_BUFFER::default();
    // SAFETY: salida del tipo que pide el FSCTL, sin entrada.
    unsafe {
        control(
            origen,
            ctl::FSCTL_GET_INTEGRITY_INFORMATION,
            null(),
            0,
            (&raw mut integridad).cast(),
            size_of::<ctl::FSCTL_GET_INTEGRITY_INFORMATION_BUFFER>() as u32,
        )
    }?;
    let fijar = ctl::FSCTL_SET_INTEGRITY_INFORMATION_BUFFER {
        ChecksumAlgorithm: integridad.ChecksumAlgorithm,
        Reserved: 0,
        Flags: integridad.Flags,
    };
    // SAFETY: entrada del tipo que pide el FSCTL, sin salida.
    unsafe {
        control(
            &destino,
            ctl::FSCTL_SET_INTEGRITY_INFORMATION,
            (&raw const fijar).cast(),
            size_of::<ctl::FSCTL_SET_INTEGRITY_INFORMATION_BUFFER>() as u32,
            null_mut(),
            0,
        )
    }?;
    let basica: sf::FILE_BASIC_INFO = info(origen, sf::FileBasicInfo)?;
    if basica.FileAttributes & sf::FILE_ATTRIBUTE_SPARSE_FILE != 0 {
        marcar_disperso(&destino)?;
    }
    destino.set_len(tamano)?;
    let cluster = u64::from(integridad.ClusterSizeInBytes).max(512);
    let total = tamano.div_ceil(cluster) * cluster;
    let trozo = ((1u64 << 30) / cluster).max(1) * cluster;
    let mut pos = 0u64;
    while pos < total {
        let n = trozo.min(total - pos);
        let datos = ctl::DUPLICATE_EXTENTS_DATA {
            FileHandle: h(origen),
            SourceFileOffset: pos as i64,
            TargetFileOffset: pos as i64,
            ByteCount: n as i64,
        };
        // SAFETY: entrada del tipo que pide el FSCTL; el handle de origen
        // sigue abierto durante la llamada.
        unsafe {
            control(
                &destino,
                ctl::FSCTL_DUPLICATE_EXTENTS_TO_FILE,
                (&raw const datos).cast(),
                size_of::<ctl::DUPLICATE_EXTENTS_DATA>() as u32,
                null_mut(),
                0,
            )
        }?;
        pos += n;
    }
    Ok(())
}

fn error_de_hresult(hr: i32) -> io::Error {
    let u = hr as u32;
    if u & 0xFFFF_0000 == 0x8007_0000 {
        io::Error::from_raw_os_error((u & 0xFFFF) as i32)
    } else {
        io::Error::other(format!("CopyFile2 devolvió HRESULT 0x{u:08x}"))
    }
}

/// `CopyFile2`: ODX, copia en el servidor SMB3 y bloques clonados si el
/// sistema puede. Copia también ADS y atributos; el de solo lectura se quita
/// para poder sincronizar y aplicar los metadatos después.
pub(crate) fn copiar_en_nucleo(
    _origen: &File,
    ruta_origen: &Path,
    destino: &Path,
    _tamano: u64,
) -> io::Result<()> {
    match borrar_fichero(destino) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let de = ancha(ruta_origen)?;
    let a = ancha(destino)?;
    let parametros = sf::COPYFILE2_EXTENDED_PARAMETERS {
        dwSize: size_of::<sf::COPYFILE2_EXTENDED_PARAMETERS>() as u32,
        dwCopyFlags: 0,
        pfCancel: null_mut(),
        pProgressRoutine: None,
        pvCallbackContext: null_mut(),
    };
    // SAFETY: cadenas terminadas en nulo y parámetros válidos durante la llamada.
    let hr = unsafe { sf::CopyFile2(de.as_ptr(), a.as_ptr(), &parametros) };
    if hr < 0 {
        return Err(error_de_hresult(hr));
    }
    quitar_solo_lectura(destino).map(|_| ())
}

/// Quita `FILE_ATTRIBUTE_READONLY`. Devuelve si lo tenía.
fn quitar_solo_lectura(ruta: &Path) -> io::Result<bool> {
    let w = ancha(ruta)?;
    // SAFETY: cadena terminada en nulo.
    let atributos = unsafe { sf::GetFileAttributesW(w.as_ptr()) };
    if atributos == sf::INVALID_FILE_ATTRIBUTES {
        return Err(io::Error::last_os_error());
    }
    if atributos & sf::FILE_ATTRIBUTE_READONLY == 0 {
        return Ok(false);
    }
    let nuevos = match atributos & !sf::FILE_ATTRIBUTE_READONLY {
        0 => sf::FILE_ATTRIBUTE_NORMAL,
        a => a,
    };
    // SAFETY: cadena terminada en nulo.
    comprobar(unsafe { sf::SetFileAttributesW(w.as_ptr(), nuevos) })?;
    Ok(true)
}

fn poner_solo_lectura(ruta: &Path) {
    let Ok(w) = ancha(ruta) else { return };
    // SAFETY: cadena terminada en nulo.
    unsafe {
        let atributos = sf::GetFileAttributesW(w.as_ptr());
        if atributos != sf::INVALID_FILE_ATTRIBUTES {
            sf::SetFileAttributesW(w.as_ptr(), atributos | sf::FILE_ATTRIBUTE_READONLY);
        }
    }
}

/// Borra un fichero o un enlace sin seguirlo. Los enlaces a carpeta y las
/// uniones se borran como carpetas; los ficheros de solo lectura, quitando
/// antes el atributo.
pub(crate) fn borrar_fichero(ruta: &Path) -> io::Result<()> {
    let m = fs::symlink_metadata(ruta)?;
    if m.file_type().is_symlink_dir() {
        return fs::remove_dir(ruta);
    }
    match fs::remove_file(ruta) {
        Err(e)
            if e.kind() == io::ErrorKind::PermissionDenied
                && m.file_attributes() & sf::FILE_ATTRIBUTE_READONLY != 0 =>
        {
            quitar_solo_lectura(ruta)?;
            fs::remove_file(ruta)
        }
        r => r,
    }
}

pub(crate) fn crear_enlace(objetivo: &Path, ruta: &Path, es_carpeta: bool) -> io::Result<()> {
    let ruta = ancha(ruta)?;
    // El objetivo se guarda tal cual (relativo o absoluto), sin prefijo.
    let objetivo: Vec<u16> = objetivo
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut banderas = 0;
    if es_carpeta {
        banderas |= sf::SYMBOLIC_LINK_FLAG_DIRECTORY;
    }
    let crear = |banderas| {
        // SAFETY: cadenas terminadas en nulo.
        if unsafe { sf::CreateSymbolicLinkW(ruta.as_ptr(), objetivo.as_ptr(), banderas) } == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    };
    match crear(banderas | sf::SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE) {
        // Windows anteriores a 10 1703 no conocen la bandera.
        Err(e) if es_rechazo_sin_cache(&e) => crear(banderas),
        r => r,
    }
}

fn mover(de: &Path, a: &Path, banderas: sf::MOVE_FILE_FLAGS) -> io::Result<()> {
    let de = ancha(de)?;
    let a = ancha(a)?;
    // SAFETY: cadenas terminadas en nulo.
    comprobar(unsafe { sf::MoveFileExW(de.as_ptr(), a.as_ptr(), banderas) })
}

/// `MoveFileExW` sin MOVEFILE_REPLACE_EXISTING: falla si `a` existe.
pub(crate) fn renombrar_sin_reemplazo(de: &Path, a: &Path) -> io::Result<()> {
    mover(de, a, sf::MOVEFILE_WRITE_THROUGH)
}

/// `MoveFileExW(MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)`, quitando
/// antes el atributo de solo lectura del destino (si no, falla).
pub(crate) fn renombrar_reemplazando(de: &Path, a: &Path) -> io::Result<()> {
    let tenia = quitar_solo_lectura(a).unwrap_or(false);
    let r = mover(
        de,
        a,
        sf::MOVEFILE_REPLACE_EXISTING | sf::MOVEFILE_WRITE_THROUGH,
    );
    if r.is_err() && tenia {
        poner_solo_lectura(a);
    }
    r
}

/// `MoveFileExW` **sin** MOVEFILE_WRITE_THROUGH: no espera a que el
/// renombrado llegue al disco. Solo para la sincronización agrupada con
/// vaciado del volumen, que lo hace duradero después
/// (`SistemaFicheros::renombrar_sin_esperar`).
pub(crate) fn renombrar_sin_esperar(de: &Path, a: &Path, reemplazar: bool) -> io::Result<()> {
    if !reemplazar {
        return mover(de, a, 0);
    }
    let tenia = quitar_solo_lectura(a).unwrap_or(false);
    let r = mover(de, a, sf::MOVEFILE_REPLACE_EXISTING);
    if r.is_err() && tenia {
        poner_solo_lectura(a);
    }
    r
}

/// Windows no tiene `fsync` de carpetas; los renombrados ya van con
/// MOVEFILE_WRITE_THROUGH (salvo los de `renombrar_sin_esperar`, que cubre
/// el vaciado del volumen).
pub(crate) fn sincronizar_carpeta(_carpeta: &Path) -> io::Result<()> {
    Ok(())
}

/// `FlushFileBuffers` exige permiso de escritura.
pub(crate) fn sincronizar_ruta(ruta: &Path) -> io::Result<()> {
    OpenOptions::new().write(true).open(ruta)?.sync_all()
}

fn anotar(informe: &mut InformeMetadatos, parte: ParteMetadatos, ruta: &Path, error: io::Error) {
    informe
        .fallos
        .push((parte, ErrorIo::sistema(Operacion::Metadatos, ruta, error)));
}

/// `":nombre:$DATA"` → `nombre`; el flujo principal (`"::$DATA"`) no cuenta.
fn nombre_de_flujo(completo: &[u16]) -> Option<&[u16]> {
    let sufijo: Vec<u16> = ":$DATA".encode_utf16().collect();
    let sin = completo
        .strip_prefix(&[u16::from(b':')][..])?
        .strip_suffix(&sufijo[..])?;
    (!sin.is_empty()).then_some(sin)
}

fn con_flujo(base: &Path, nombre: &[u16]) -> PathBuf {
    let mut s = base.as_os_str().to_os_string();
    s.push(":");
    s.push(OsString::from_wide(nombre));
    PathBuf::from(s)
}

/// Copia los flujos de datos alternativos (ADS) como `fichero:flujo`.
fn copiar_flujos(origen: &Path, destino: &Path) -> io::Result<()> {
    let w = ancha(origen)?;
    // SAFETY: estructura POD; todo a cero es válido.
    let mut datos: sf::WIN32_FIND_STREAM_DATA = unsafe { std::mem::zeroed() };
    // SAFETY: cadena terminada en nulo y estructura del tipo que pide el nivel.
    let busqueda = unsafe {
        sf::FindFirstStreamW(
            w.as_ptr(),
            sf::FindStreamInfoStandard,
            (&raw mut datos).cast(),
            0,
        )
    };
    if busqueda == INVALID_HANDLE_VALUE {
        let e = io::Error::last_os_error();
        return if codigo(&e, base::ERROR_HANDLE_EOF) {
            Ok(())
        } else {
            Err(e)
        };
    }
    let resultado = (|| -> io::Result<()> {
        loop {
            let fin = datos
                .cStreamName
                .iter()
                .position(|c| *c == 0)
                .unwrap_or(datos.cStreamName.len());
            if let Some(nombre) = nombre_de_flujo(&datos.cStreamName[..fin]) {
                let mut de = File::open(con_flujo(origen, nombre))?;
                let mut a = File::create(con_flujo(destino, nombre))?;
                io::copy(&mut de, &mut a)?;
            }
            // SAFETY: handle de búsqueda válido y estructura del tipo correcto.
            if unsafe { sf::FindNextStreamW(busqueda, (&raw mut datos).cast()) } == 0 {
                let e = io::Error::last_os_error();
                return if codigo(&e, base::ERROR_HANDLE_EOF) {
                    Ok(())
                } else {
                    Err(e)
                };
            }
        }
    })();
    // SAFETY: handle de búsqueda válido, se cierra una vez.
    unsafe { sf::FindClose(busqueda) };
    resultado
}

/// Copia la DACL (con su protección frente a la herencia) o el dueño y el
/// grupo, según `que`.
fn copiar_seguridad(origen: &Path, destino: &Path, que: u32, acceso: u32) -> io::Result<()> {
    let o = abrir_atributos(origen, sf::READ_CONTROL, false)?;
    let mut dueno: PSID = null_mut();
    let mut grupo: PSID = null_mut();
    let mut dacl: *mut ACL = null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: handle válido y punteros de salida válidos; el descriptor se
    // libera con LocalFree.
    let r = unsafe {
        GetSecurityInfo(
            h(&o),
            SE_FILE_OBJECT,
            que,
            &mut dueno,
            &mut grupo,
            &mut dacl,
            null_mut(),
            &mut descriptor,
        )
    };
    if r != 0 {
        return Err(io::Error::from_raw_os_error(r as i32));
    }
    let mut fijar = que;
    let mut solo_heredada = false;
    if que & DACL_SECURITY_INFORMATION != 0 {
        let (mut control_sd, mut revision) = (0u16, 0u32);
        // SAFETY: descriptor devuelto por GetSecurityInfo.
        if unsafe { GetSecurityDescriptorControl(descriptor, &mut control_sd, &mut revision) } != 0
        {
            let protegida = control_sd & SE_DACL_PROTECTED != 0;
            fijar |= if protegida {
                PROTECTED_DACL_SECURITY_INFORMATION
            } else {
                UNPROTECTED_DACL_SECURITY_INFORMATION
            };
            // SAFETY: `dacl` apunta dentro de `descriptor`, que sigue vivo.
            solo_heredada = !protegida && unsafe { todo_heredado(dacl) };
        }
    }
    // Una DACL sin protección y sin entradas propias (todas heredadas de su
    // carpeta) no se copia: al fijarla sin protección, Windows quita las
    // heredadas y pone las de la carpeta de destino, que es justo lo que el
    // temporal ya tiene desde que se creó en ella. Así se ahorra abrir el
    // destino y `SetSecurityInfo` (unos 100 µs por fichero en NTFS) en el
    // caso más común.
    let r = if que == DACL_SECURITY_INFORMATION && solo_heredada {
        Ok(())
    } else {
        match abrir_atributos(destino, acceso | sf::READ_CONTROL, false) {
            Ok(d) => {
                // SAFETY: los punteros apuntan dentro de `descriptor`, que
                // sigue vivo.
                let r = unsafe {
                    SetSecurityInfo(h(&d), SE_FILE_OBJECT, fijar, dueno, grupo, dacl, null())
                };
                if r != 0 {
                    Err(io::Error::from_raw_os_error(r as i32))
                } else {
                    Ok(())
                }
            }
            Err(e) => Err(e),
        }
    };
    // SAFETY: memoria reservada por GetSecurityInfo; se libera una vez.
    unsafe { LocalFree(descriptor) };
    r
}

/// `true` si la DACL existe y todas sus entradas llevan `INHERITED_ACE`
/// (también si no tiene ninguna). Una DACL nula (acceso total) no cuenta.
///
/// # Safety
///
/// `dacl` es nulo o apunta a una ACL válida que sigue viva.
unsafe fn todo_heredado(dacl: *const ACL) -> bool {
    /// `INHERITED_ACE` en `ACE_HEADER::AceFlags`.
    const INHERITED_ACE: u8 = 0x10;
    if dacl.is_null() {
        return false;
    }
    // SAFETY: `dacl` apunta a una ACL válida (contrato de la función).
    let cuantas = unsafe { (*dacl).AceCount };
    for i in 0..u32::from(cuantas) {
        let mut ace: *mut c_void = null_mut();
        // SAFETY: ACL válida, índice menor que `AceCount` y puntero de salida
        // válido.
        if unsafe { GetAce(dacl, i, &mut ace) } == 0 || ace.is_null() {
            return false;
        }
        // SAFETY: toda ACE empieza por un ACE_HEADER: tipo (u8), banderas
        // (u8) y tamaño (u16); se lee el segundo byte.
        let banderas = unsafe { *ace.cast::<u8>().add(1) };
        if banderas & INHERITED_ACE == 0 {
            return false;
        }
    }
    true
}

/// Fechas (creación, acceso, modificación y cambio, en 100 ns) y atributos
/// en una sola llamada a `FileBasicInfo`, que va la última: así el de solo
/// lectura llega al final.
fn copiar_basica(origen: &Path, destino: &Path, opciones: &OpcionesMetadatos) -> io::Result<()> {
    let o = abrir_atributos(origen, sf::FILE_READ_ATTRIBUTES, false)?;
    let fuente: sf::FILE_BASIC_INFO = info(&o, sf::FileBasicInfo)?;
    let d = abrir_atributos(
        destino,
        sf::FILE_READ_ATTRIBUTES | sf::FILE_WRITE_ATTRIBUTES,
        false,
    )?;
    // Cero = no cambiar.
    let mut nuevo = sf::FILE_BASIC_INFO {
        CreationTime: 0,
        LastAccessTime: 0,
        LastWriteTime: 0,
        ChangeTime: 0,
        FileAttributes: 0,
    };
    if opciones.fechas {
        nuevo.CreationTime = fuente.CreationTime;
        nuevo.LastAccessTime = fuente.LastAccessTime;
        nuevo.LastWriteTime = fuente.LastWriteTime;
        nuevo.ChangeTime = fuente.ChangeTime;
    }
    if opciones.permisos {
        nuevo.FileAttributes = match fuente.FileAttributes & ATRIBUTOS_COPIABLES {
            0 => sf::FILE_ATTRIBUTE_NORMAL,
            a => a,
        };
    }
    fijar_info(&d, sf::FileBasicInfo, &nuevo)
}

/// Orden: ADS, DACL, dueño y, al final, atributos y fechas.
pub(crate) fn copiar_metadatos(
    origen: &Path,
    destino: &Path,
    opciones: &OpcionesMetadatos,
) -> Result<InformeMetadatos, ErrorIo> {
    let m = fs::symlink_metadata(origen)
        .map_err(|e| ErrorIo::sistema(Operacion::Metadatos, origen, e))?;
    let enlace = m.file_type().is_symlink();
    let mut informe = InformeMetadatos::default();
    if opciones.flujos_alternativos
        && !enlace
        && let Err(e) = copiar_flujos(origen, destino)
    {
        anotar(&mut informe, ParteMetadatos::FlujosAlternativos, destino, e);
    }
    if opciones.acl
        && let Err(e) = copiar_seguridad(origen, destino, DACL_SECURITY_INFORMATION, sf::WRITE_DAC)
    {
        anotar(&mut informe, ParteMetadatos::Acl, destino, e);
    }
    if opciones.propietario
        && let Err(e) = copiar_seguridad(
            origen,
            destino,
            OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION,
            sf::WRITE_OWNER,
        )
    {
        anotar(&mut informe, ParteMetadatos::Propietario, destino, e);
    }
    if (opciones.fechas || opciones.permisos)
        && let Err(e) = copiar_basica(origen, destino, opciones)
    {
        let codigo_so = e.raw_os_error();
        if opciones.permisos {
            let copia = codigo_so.map_or_else(
                || io::Error::other(e.to_string()),
                io::Error::from_raw_os_error,
            );
            anotar(&mut informe, ParteMetadatos::Permisos, destino, copia);
        }
        if opciones.fechas {
            anotar(&mut informe, ParteMetadatos::Fechas, destino, e);
        }
    }
    Ok(informe)
}

// ---- Sincronización agrupada (Fase 2, paquete A) ----

/// Variable de entorno para medir sin ser administrador: con cualquier
/// valor no vacío, el volumen nunca se vacía entero (como sin permisos).
pub(crate) const VARIABLE_SIN_VOLUMEN: &str = "COPYZA_WINDOWS_SIN_VOLUMEN";

/// `Completa` si se puede abrir el volumen para `FlushFileBuffers` (ver
/// [`sincronizar_volumen`]): hace falta ser administrador. Si no,
/// `FicheroEnSerie`: cada fichero por su cuenta, de uno en uno (varios
/// `FlushFileBuffers` a la vez se estorban en NTFS y ReFS). En una unidad de
/// red, `No` (como en la Fase 1).
pub(crate) fn sincronizacion_volumen(ruta: &Path) -> crate::SincronizacionVolumen {
    if std::env::var_os(VARIABLE_SIN_VOLUMEN).is_some_and(|v| !v.is_empty()) {
        return crate::SincronizacionVolumen::FicheroEnSerie;
    }
    match abrir_volumen(ruta) {
        Ok(_) => crate::SincronizacionVolumen::Completa,
        Err(e) if e.kind() == io::ErrorKind::Unsupported => crate::SincronizacionVolumen::No,
        Err(_) => crate::SincronizacionVolumen::FicheroEnSerie,
    }
}

/// Nombre del volumen que contiene `ruta`, para abrirlo con `CreateFileW`:
/// `\\?\Volume{GUID}` (sin la barra final, que CreateFile no acepta) o,
/// si el volumen no tiene GUID, `\\.\C:`. Las unidades de red no tienen
/// volumen local: `Unsupported`.
fn nombre_de_volumen(ruta: &Path) -> io::Result<Vec<u16>> {
    const DRIVE_REMOTE: u32 = 4;
    // Sin el prefijo `\\?\` (como en `dispositivo/windows.rs`): así
    // devuelve `C:\` o la carpeta del punto de montaje.
    let w: Vec<u16> = std::path::absolute(ruta)?
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut raiz = vec![0u16; 1024];
    // SAFETY: `w` termina en nulo y `raiz` tiene la capacidad que se pasa.
    comprobar(unsafe { sf::GetVolumePathNameW(w.as_ptr(), raiz.as_mut_ptr(), 1024) })?;
    // SAFETY: `raiz` es una cadena terminada en nulo.
    if unsafe { sf::GetDriveTypeW(raiz.as_ptr()) } == DRIVE_REMOTE {
        return Err(io::Error::from(io::ErrorKind::Unsupported));
    }
    let mut volumen = vec![0u16; 64];
    // SAFETY: `raiz` termina en nulo y `volumen` tiene la capacidad que se pasa.
    let ok =
        unsafe { sf::GetVolumeNameForVolumeMountPointW(raiz.as_ptr(), volumen.as_mut_ptr(), 64) };
    let mut nombre: Vec<u16> = if ok != 0 {
        volumen.into_iter().take_while(|&c| c != 0).collect()
    } else {
        // Sin GUID (raro): `\\.\C:`. `raiz` es `\\?\C:\` o `C:\`.
        let r: Vec<u16> = raiz.into_iter().take_while(|&c| c != 0).collect();
        let texto = String::from_utf16_lossy(&r);
        let letra = texto.trim_start_matches(r"\\?\").trim_end_matches('\\');
        format!(r"\\.\{letra}").encode_utf16().collect()
    };
    while nombre.last() == Some(&u16::from(b'\\')) {
        nombre.pop();
    }
    Ok(nombre)
}

/// `FlushFileBuffers` sobre el volumen: lleva al disco todo lo pendiente
/// del volumen (datos y metadatos de todos los ficheros, también los ya
/// cerrados, y el registro de NTFS) y vacía la caché del propio disco. Es
/// lo que hacen `Write-VolumeCache` y `sync` de Sysinternals. Abrir el
/// volumen con permiso de escritura exige ser administrador (con UAC, en
/// una consola elevada): si no, `PermissionDenied`.
pub(crate) fn sincronizar_volumen(ruta: &Path) -> io::Result<()> {
    if std::env::var_os(VARIABLE_SIN_VOLUMEN).is_some_and(|v| !v.is_empty()) {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    abrir_volumen(ruta)?.sync_all()
}

/// Abre el volumen que contiene `ruta` con permiso de escritura (lo pide
/// `FlushFileBuffers`).
fn abrir_volumen(ruta: &Path) -> io::Result<File> {
    let nombre = nombre_de_volumen(ruta)?;
    OpenOptions::new()
        .write(true)
        .share_mode(sf::FILE_SHARE_READ | sf::FILE_SHARE_WRITE)
        .open(PathBuf::from(OsString::from_wide(&nombre)))
}

/// `FlushFileBuffers` (exige abrir con permiso de escritura).
pub(crate) fn sincronizar_fichero(ruta: &Path) -> io::Result<()> {
    sincronizar_ruta(ruta)
}

pub(crate) fn adelantar_escritura(_ruta: &Path) -> io::Result<()> {
    Ok(())
}

/// El sistema no da una cifra barata de lo pendiente de escribir.
pub(crate) fn bytes_sucios() -> Option<u64> {
    None
}

// --- F8B: copia en el servidor (docs/diseno/fase8.md §8) ---
/// SMB: `CopyFile2` pide al servidor la copia (`FSCTL_SRV_COPYCHUNK`, u ODX
/// si el almacenamiento lo admite) por su cuenta, sin opciones.
pub(crate) fn copia_en_servidor(_destino: &InfoVolumen) -> crate::Soporte {
    crate::Soporte::Probar
}
// --- fin F8B ---

/// Si el fichero se abre por SMB (`FileRemoteProtocolInfo` con
/// `WNNC_NET_SMB`). En un volumen local la consulta falla: no es SMB.
fn es_smb(f: &File) -> bool {
    /// `WNNC_NET_SMB` (de `Win32_Storage_InstallableFileSystems`, que no se
    /// activa solo por esto).
    const WNNC_NET_SMB: u32 = 0x0002_0000;
    info::<sf::FILE_REMOTE_PROTOCOL_INFO>(f, sf::FileRemoteProtocolInfo)
        .is_ok_and(|i| i.Protocol == WNNC_NET_SMB)
}
