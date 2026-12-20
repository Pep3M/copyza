// SPDX-License-Identifier: GPL-3.0-or-later

//! `ErrorIo::clase` con los códigos de cada sistema (§5.2).

use std::io;

use copyza_io::{ClaseError, ErrorIo, Operacion};

fn clase(codigo: i32, operacion: Operacion) -> ClaseError {
    ErrorIo::sistema(operacion, "x", io::Error::from_raw_os_error(codigo)).clase()
}

#[cfg(unix)]
#[test]
fn clases_de_errno() {
    use libc as c;
    let casos = [
        (c::ENOENT, ClaseError::NoExiste),
        (c::ENOTDIR, ClaseError::NoExiste),
        (c::EACCES, ClaseError::SinPermiso),
        (c::EPERM, ClaseError::SinPermiso),
        (c::EROFS, ClaseError::SinPermiso),
        (c::ENOSPC, ClaseError::SinEspacio),
        (c::EDQUOT, ClaseError::CuotaExcedida),
        (c::EBUSY, ClaseError::EnUso),
        (c::ETXTBSY, ClaseError::EnUso),
        (c::EIO, ClaseError::Dispositivo),
        (c::EBADMSG, ClaseError::Dispositivo),
        (c::ESTALE, ClaseError::Red),
        (c::ETIMEDOUT, ClaseError::Red),
        (c::EFBIG, ClaseError::DemasiadoGrande),
        (c::ENAMETOOLONG, ClaseError::NombreInvalido),
        (c::EXDEV, ClaseError::NoSoportado),
        (c::EOPNOTSUPP, ClaseError::NoSoportado),
        (c::ENOTSUP, ClaseError::NoSoportado),
        (c::EEXIST, ClaseError::YaExiste),
        (c::EINTR, ClaseError::Interrumpido),
    ];
    for (codigo, esperada) in casos {
        assert_eq!(
            clase(codigo, Operacion::Escribir),
            esperada,
            "errno {codigo}"
        );
    }
    // EINVAL solo es «no soportado» al clonar o copiar en el núcleo.
    assert_eq!(clase(c::EINVAL, Operacion::Clonar), ClaseError::NoSoportado);
    assert_eq!(
        clase(c::EINVAL, Operacion::CopiarEnNucleo),
        ClaseError::NoSoportado
    );
    assert_eq!(clase(c::EINVAL, Operacion::Escribir), ClaseError::Otro);
}

#[cfg(windows)]
#[test]
fn clases_de_getlasterror() {
    use windows_sys::Win32::Foundation as f;
    let casos = [
        (f::ERROR_FILE_NOT_FOUND, ClaseError::NoExiste),
        (f::ERROR_PATH_NOT_FOUND, ClaseError::NoExiste),
        (f::ERROR_ACCESS_DENIED, ClaseError::SinPermiso),
        (f::ERROR_WRITE_PROTECT, ClaseError::SinPermiso),
        (f::ERROR_PRIVILEGE_NOT_HELD, ClaseError::SinPermiso),
        (f::ERROR_DISK_FULL, ClaseError::SinEspacio),
        (f::ERROR_HANDLE_DISK_FULL, ClaseError::SinEspacio),
        (f::ERROR_DISK_QUOTA_EXCEEDED, ClaseError::CuotaExcedida),
        (f::ERROR_SHARING_VIOLATION, ClaseError::EnUso),
        (f::ERROR_LOCK_VIOLATION, ClaseError::EnUso),
        (f::ERROR_CRC, ClaseError::Dispositivo),
        (f::ERROR_IO_DEVICE, ClaseError::Dispositivo),
        (f::ERROR_DEVICE_NOT_CONNECTED, ClaseError::Dispositivo),
        (f::ERROR_NETNAME_DELETED, ClaseError::Red),
        (f::ERROR_UNEXP_NET_ERR, ClaseError::Red),
        (f::ERROR_SEM_TIMEOUT, ClaseError::Red),
        (f::ERROR_FILE_TOO_LARGE, ClaseError::DemasiadoGrande),
        (f::ERROR_INVALID_NAME, ClaseError::NombreInvalido),
        (f::ERROR_FILENAME_EXCED_RANGE, ClaseError::NombreInvalido),
        (f::ERROR_NOT_SUPPORTED, ClaseError::NoSoportado),
        (f::ERROR_NOT_SAME_DEVICE, ClaseError::NoSoportado),
        (f::ERROR_ALREADY_EXISTS, ClaseError::YaExiste),
        (f::ERROR_FILE_EXISTS, ClaseError::YaExiste),
    ];
    for (codigo, esperada) in casos {
        assert_eq!(
            clase(codigo as i32, Operacion::Escribir),
            esperada,
            "código {codigo}"
        );
    }
    assert_eq!(
        clase(f::ERROR_INVALID_FUNCTION as i32, Operacion::Clonar),
        ClaseError::NoSoportado
    );
    assert_eq!(
        clase(f::ERROR_INVALID_FUNCTION as i32, Operacion::Escribir),
        ClaseError::Otro
    );
}

#[test]
fn clases_sin_codigo_del_sistema() {
    let otro = ErrorIo::sistema(Operacion::Leer, "x", io::Error::other("raro"));
    assert_eq!(otro.clase(), ClaseError::Otro);
    let lleno = ErrorIo::sistema(Operacion::Escribir, "x", io::ErrorKind::StorageFull.into());
    assert_eq!(lleno.clase(), ClaseError::SinEspacio);
    assert_eq!(ErrorIo::Cancelado.clase(), ClaseError::Cancelado);
    assert_eq!(
        ErrorIo::OrigenCambiado { ruta: "x".into() }.clase(),
        ClaseError::OrigenCambiado
    );
    assert_eq!(ErrorIo::NoSoportado("x").clase(), ClaseError::NoSoportado);
}
