// SPDX-License-Identifier: GPL-3.0-or-later

use std::fmt;
use std::io;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Operación del sistema que falló. Va en el error para que el informe diga
/// «al renombrar» y no solo «permiso denegado».
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Operacion {
    /// Abrir para leer.
    Abrir,
    /// Crear el fichero temporal.
    Crear,
    /// Leer datos.
    Leer,
    /// Escribir datos.
    Escribir,
    /// Reservar el tamaño (`fallocate`, `F_PREALLOCATE`…).
    Reservar,
    /// `fsync`, `F_FULLFSYNC`, `FlushFileBuffers`.
    Sincronizar,
    /// Clonado CoW.
    Clonar,
    /// Copia en el núcleo (`copy_file_range`, `fcopyfile`, `CopyFile2`).
    CopiarEnNucleo,
    /// Renombrar.
    Renombrar,
    /// Borrar un fichero o una carpeta vacía.
    Borrar,
    /// Listar una carpeta.
    Listar,
    /// `lstat` o equivalente.
    Estado,
    /// Leer o aplicar metadatos.
    Metadatos,
    /// Crear una carpeta.
    CrearCarpeta,
    /// Crear o leer un enlace simbólico.
    Enlace,
    /// Consultar el volumen (`statfs`, `GetVolumeInformationW`…).
    Volumen,
}

impl fmt::Display for Operacion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Abrir => "al abrir",
            Self::Crear => "al crear",
            Self::Leer => "al leer",
            Self::Escribir => "al escribir",
            Self::Reservar => "al reservar espacio",
            Self::Sincronizar => "al sincronizar con el disco",
            Self::Clonar => "al clonar",
            Self::CopiarEnNucleo => "al copiar en el núcleo",
            Self::Renombrar => "al renombrar",
            Self::Borrar => "al borrar",
            Self::Listar => "al listar",
            Self::Estado => "al consultar",
            Self::Metadatos => "al copiar metadatos",
            Self::CrearCarpeta => "al crear la carpeta",
            Self::Enlace => "con el enlace simbólico",
            Self::Volumen => "al consultar el volumen",
        })
    }
}

/// Por qué un nombre no vale en el sistema de ficheros de destino.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum MotivoNombre {
    /// Contiene `< > : " | ? *`, `\` o caracteres de control (NTFS, FAT, exFAT).
    CaracterProhibido,
    /// `CON`, `PRN`, `AUX`, `NUL`, `COM1`-`COM9`, `LPT1`-`LPT9` (con o sin extensión).
    NombreReservado,
    /// Acaba en punto o espacio (Windows los quita en silencio).
    PuntoOEspacioFinal,
    /// El nombre supera el máximo del sistema de ficheros (255 bytes, 255 UTF-16…).
    NombreDemasiadoLargo,
    /// La ruta completa supera el máximo del destino.
    RutaDemasiadoLarga,
    /// No se puede representar en el destino (p. ej. bytes no UTF-8 hacia NTFS).
    CodificacionNoRepresentable,
    /// Vacío, `.` o `..`.
    Vacio,
    /// «._X» en un volumen donde macOS guarda los xattrs de «X» en «._X»
    /// (AppleDouble: exFAT, FAT…) y «X» también va: no pueden convivir.
    AppleDouble,
}

impl fmt::Display for MotivoNombre {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::CaracterProhibido => "contiene un carácter no permitido",
            Self::NombreReservado => "es un nombre reservado de Windows",
            Self::PuntoOEspacioFinal => "acaba en punto o espacio",
            Self::NombreDemasiadoLargo => "el nombre es demasiado largo",
            Self::RutaDemasiadoLarga => "la ruta es demasiado larga",
            Self::CodificacionNoRepresentable => "el nombre no se puede representar en el destino",
            Self::Vacio => "el nombre está vacío o es «.» o «..»",
            Self::AppleDouble => {
                "en este volumen macOS usa ese nombre para los metadatos (AppleDouble) de otro fichero"
            }
        })
    }
}

/// Clase de un error, independiente del sistema. copyza-core la usa para
/// decidir si reintenta, si pausa (disco lleno) y qué solución sugerir.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ClaseError {
    /// ENOENT, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND.
    NoExiste,
    /// EACCES, EPERM, EROFS, ERROR_ACCESS_DENIED.
    SinPermiso,
    /// ENOSPC, ERROR_DISK_FULL, ERROR_HANDLE_DISK_FULL.
    SinEspacio,
    /// EDQUOT.
    CuotaExcedida,
    /// ETXTBSY, EBUSY, ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION.
    EnUso,
    /// EIO, ERROR_CRC, ERROR_IO_DEVICE: fallo del disco o del medio.
    Dispositivo,
    /// ESTALE, ETIMEDOUT, ECONNRESET, ERROR_NETNAME_DELETED…
    Red,
    /// EFBIG o el límite de 4 GiB de FAT32.
    DemasiadoGrande,
    /// ENAMETOOLONG, EILSEQ, ERROR_INVALID_NAME.
    NombreInvalido,
    /// EOPNOTSUPP, ENOTSUP, EXDEV, EINVAL en clonado o copia en el núcleo.
    NoSoportado,
    /// El origen cambió de tamaño o de fecha mientras se leía.
    OrigenCambiado,
    /// EEXIST al renombrar sin reemplazar.
    YaExiste,
    /// EINTR o ERROR_OPERATION_ABORTED que no vino de una cancelación nuestra.
    Interrumpido,
    /// Cancelado por el observador ([`crate::Control::Cancelar`]).
    Cancelado,
    /// Parte del contrato sin implementar.
    NoImplementado,
    /// Cualquier otro.
    Otro,
}

/// Error de copyza-io. Siempre lleva la operación y la ruta, salvo los
/// internos (`NoImplementado`, `Cancelado`).
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ErrorIo {
    /// Parte del contrato sin implementar todavía.
    #[error("no implementado todavía: {0}")]
    NoImplementado(&'static str),

    /// Error devuelto por el sistema operativo.
    #[error("{operacion} «{}»: {fuente}", ruta.display())]
    Sistema {
        /// Qué se estaba haciendo.
        operacion: Operacion,
        /// Sobre qué ruta.
        ruta: PathBuf,
        /// Error original (con el código del sistema en `raw_os_error`).
        #[source]
        fuente: io::Error,
    },

    /// El sistema de ficheros o la plataforma no ofrece esta operación.
    /// El backend lo usa para degradar (clonar → flujo) sin avisar al motor.
    #[error("no soportado: {0}")]
    NoSoportado(&'static str),

    /// El origen cambió de tamaño o de fecha de modificación durante la copia.
    #[error("el origen cambió mientras se copiaba: «{}»", ruta.display())]
    OrigenCambiado {
        /// Fichero de origen.
        ruta: PathBuf,
    },

    /// Nombre no válido en el destino.
    #[error("nombre no válido en el destino «{}»: {motivo}", ruta.display())]
    NombreInvalido {
        /// Ruta de destino.
        ruta: PathBuf,
        /// Por qué.
        motivo: MotivoNombre,
    },

    /// El observador pidió cancelar. El backend ya ha borrado el temporal.
    #[error("cancelado")]
    Cancelado,
}

impl ErrorIo {
    /// Atajo para construir [`ErrorIo::Sistema`].
    pub fn sistema(operacion: Operacion, ruta: impl Into<PathBuf>, fuente: io::Error) -> Self {
        Self::Sistema {
            operacion,
            ruta: ruta.into(),
            fuente,
        }
    }

    /// Clase del error. Primero mira el código del sistema (`raw_os_error`)
    /// con la tabla de `docs/diseno/fase1.md` (§5.2), que distingue casos que
    /// `io::ErrorKind` mezcla (EIO, EXDEV, EINVAL al clonar…); si el código no
    /// está en la tabla, decide por `io::ErrorKind`.
    pub fn clase(&self) -> ClaseError {
        match self {
            Self::NoImplementado(_) => ClaseError::NoImplementado,
            Self::NoSoportado(_) => ClaseError::NoSoportado,
            Self::OrigenCambiado { .. } => ClaseError::OrigenCambiado,
            Self::NombreInvalido { .. } => ClaseError::NombreInvalido,
            Self::Cancelado => ClaseError::Cancelado,
            Self::Sistema {
                operacion, fuente, ..
            } => fuente
                .raw_os_error()
                .and_then(|codigo| clase_por_codigo(codigo, *operacion))
                .unwrap_or_else(|| clase_por_tipo(fuente.kind())),
        }
    }

    /// Código del sistema (`errno` o `GetLastError`), si lo hay.
    pub fn codigo_so(&self) -> Option<i32> {
        match self {
            Self::Sistema { fuente, .. } => fuente.raw_os_error(),
            _ => None,
        }
    }
}

/// Clase según `io::ErrorKind`, para errores sin código del sistema o con un
/// código que no está en la tabla.
fn clase_por_tipo(tipo: io::ErrorKind) -> ClaseError {
    match tipo {
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => ClaseError::NoExiste,
        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => {
            ClaseError::SinPermiso
        }
        io::ErrorKind::StorageFull => ClaseError::SinEspacio,
        io::ErrorKind::QuotaExceeded => ClaseError::CuotaExcedida,
        io::ErrorKind::ResourceBusy | io::ErrorKind::ExecutableFileBusy => ClaseError::EnUso,
        io::ErrorKind::FileTooLarge => ClaseError::DemasiadoGrande,
        io::ErrorKind::InvalidFilename => ClaseError::NombreInvalido,
        io::ErrorKind::AlreadyExists => ClaseError::YaExiste,
        io::ErrorKind::Unsupported | io::ErrorKind::CrossesDevices => ClaseError::NoSoportado,
        io::ErrorKind::StaleNetworkFileHandle
        | io::ErrorKind::TimedOut
        | io::ErrorKind::ConnectionReset
        | io::ErrorKind::ConnectionAborted
        | io::ErrorKind::NotConnected
        | io::ErrorKind::NetworkDown
        | io::ErrorKind::NetworkUnreachable
        | io::ErrorKind::HostUnreachable => ClaseError::Red,
        io::ErrorKind::Interrupted => ClaseError::Interrumpido,
        _ => ClaseError::Otro,
    }
}

/// `true` si la operación prueba una vía opcional (clonar, copia en el
/// núcleo): ahí EINVAL o ERROR_INVALID_FUNCTION significan «este sistema de
/// ficheros no lo hace», no un fallo del fichero.
fn es_via_opcional(operacion: Operacion) -> bool {
    matches!(operacion, Operacion::Clonar | Operacion::CopiarEnNucleo)
}

/// Tabla §5.2 para Unix (Linux y macOS).
#[cfg(unix)]
fn clase_por_codigo(codigo: i32, operacion: Operacion) -> Option<ClaseError> {
    use libc as c;
    Some(match codigo {
        c::ENOENT | c::ENOTDIR => ClaseError::NoExiste,
        c::EACCES | c::EPERM | c::EROFS => ClaseError::SinPermiso,
        c::ENOSPC => ClaseError::SinEspacio,
        c::EDQUOT => ClaseError::CuotaExcedida,
        c::EBUSY | c::ETXTBSY => ClaseError::EnUso,
        // EBADMSG: Btrfs lo devuelve cuando falla la suma de comprobación.
        c::EIO | c::ENXIO | c::EBADMSG => ClaseError::Dispositivo,
        c::ESTALE | c::ETIMEDOUT | c::ECONNRESET | c::EHOSTDOWN => ClaseError::Red,
        c::EFBIG => ClaseError::DemasiadoGrande,
        c::ENAMETOOLONG | c::EILSEQ => ClaseError::NombreInvalido,
        c::EOPNOTSUPP | c::EXDEV | c::ENOSYS => ClaseError::NoSoportado,
        // ENOTSUP es igual que EOPNOTSUPP en Linux, pero no en macOS.
        #[cfg(target_os = "macos")]
        c::ENOTSUP => ClaseError::NoSoportado,
        c::EINVAL | c::ENOTTY if es_via_opcional(operacion) => ClaseError::NoSoportado,
        c::EEXIST => ClaseError::YaExiste,
        c::EINTR => ClaseError::Interrumpido,
        _ => return None,
    })
}

/// Tabla §5.2 para Windows.
#[cfg(windows)]
fn clase_por_codigo(codigo: i32, operacion: Operacion) -> Option<ClaseError> {
    use windows_sys::Win32::Foundation as f;
    let Ok(codigo) = u32::try_from(codigo) else {
        return None;
    };
    Some(match codigo {
        f::ERROR_FILE_NOT_FOUND | f::ERROR_PATH_NOT_FOUND | f::ERROR_INVALID_DRIVE => {
            ClaseError::NoExiste
        }
        f::ERROR_ACCESS_DENIED | f::ERROR_WRITE_PROTECT | f::ERROR_PRIVILEGE_NOT_HELD => {
            ClaseError::SinPermiso
        }
        f::ERROR_DISK_FULL | f::ERROR_HANDLE_DISK_FULL => ClaseError::SinEspacio,
        f::ERROR_DISK_QUOTA_EXCEEDED => ClaseError::CuotaExcedida,
        f::ERROR_SHARING_VIOLATION | f::ERROR_LOCK_VIOLATION | f::ERROR_USER_MAPPED_FILE => {
            ClaseError::EnUso
        }
        f::ERROR_CRC | f::ERROR_IO_DEVICE | f::ERROR_DEVICE_NOT_CONNECTED => {
            ClaseError::Dispositivo
        }
        f::ERROR_NETNAME_DELETED | f::ERROR_UNEXP_NET_ERR | f::ERROR_SEM_TIMEOUT => ClaseError::Red,
        f::ERROR_FILE_TOO_LARGE => ClaseError::DemasiadoGrande,
        f::ERROR_INVALID_NAME | f::ERROR_FILENAME_EXCED_RANGE => ClaseError::NombreInvalido,
        f::ERROR_NOT_SUPPORTED | f::ERROR_NOT_SAME_DEVICE => ClaseError::NoSoportado,
        f::ERROR_INVALID_FUNCTION | f::ERROR_INVALID_PARAMETER if es_via_opcional(operacion) => {
            ClaseError::NoSoportado
        }
        f::ERROR_ALREADY_EXISTS | f::ERROR_FILE_EXISTS => ClaseError::YaExiste,
        f::ERROR_OPERATION_ABORTED => ClaseError::Interrumpido,
        _ => return None,
    })
}

#[cfg(not(any(unix, windows)))]
fn clase_por_codigo(_codigo: i32, _operacion: Operacion) -> Option<ClaseError> {
    None
}
