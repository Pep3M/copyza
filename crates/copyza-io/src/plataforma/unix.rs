// SPDX-License-Identifier: GPL-3.0-or-later

//! Común a Linux, macOS y otros Unix (rustix): `openat`, `read`/`write`,
//! `fsync`, `fchmod`, `utimensat`, `symlinkat`, `readlinkat`, `unlinkat`,
//! SEEK_DATA/SEEK_HOLE y `fsync` de carpetas.

use std::fs::{self, File, Metadata, Permissions};
use std::io;
use std::os::unix::fs::{FileExt, MetadataExt, PermissionsExt};
use std::path::Path;

use rustix::fs::{AtFlags, CWD, RenameFlags, SeekFrom, Timespec, Timestamps};
use rustix::io::Errno;

use crate::{
    EntradaCarpeta, ErrorIo, EstadoEntrada, IdVolumen, InformeMetadatos, Operacion, ParteMetadatos,
    TipoEntrada,
};

/// Lee en `desplazamiento` sin mover el cursor (`pread`), reintentando EINTR.
pub(crate) fn leer_en(fichero: &File, buffer: &mut [u8], desplazamiento: u64) -> io::Result<usize> {
    loop {
        match fichero.read_at(buffer, desplazamiento) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            r => return r,
        }
    }
}

/// Escribe todo `datos` en `desplazamiento` (`pwrite` en bucle).
pub(crate) fn escribir_en(fichero: &File, datos: &[u8], desplazamiento: u64) -> io::Result<()> {
    fichero.write_all_at(datos, desplazamiento)
}

/// `lstat` convertido al contrato.
pub(crate) fn estado_desde(m: &Metadata) -> EstadoEntrada {
    let tipo_fichero = m.file_type();
    let tipo = if tipo_fichero.is_symlink() {
        TipoEntrada::Enlace
    } else if tipo_fichero.is_dir() {
        TipoEntrada::Carpeta
    } else if tipo_fichero.is_file() {
        TipoEntrada::Fichero
    } else {
        TipoEntrada::Especial
    };
    let tamano = if tipo == TipoEntrada::Carpeta {
        0
    } else {
        m.len()
    };
    EstadoEntrada {
        tipo,
        tamano,
        modificado: m.modified().ok(),
        volumen: IdVolumen(m.dev()),
        id_fichero: u128::from(m.ino()),
        disperso_probable: tipo == TipoEntrada::Fichero && m.blocks().saturating_mul(512) < tamano,
        solo_lectura: m.mode() & 0o200 == 0,
    }
}

pub(crate) fn estado(ruta: &Path) -> io::Result<EstadoEntrada> {
    fs::symlink_metadata(ruta).map(|m| estado_desde(&m))
}

/// Lista una carpeta con un `lstat` por entrada (`fstatat` con
/// `AT_SYMLINK_NOFOLLOW` sobre la carpeta abierta). Las entradas que
/// desaparecen entre la lectura y el `lstat` se omiten.
pub(crate) fn listar(carpeta: &Path) -> Result<Vec<EntradaCarpeta>, ErrorIo> {
    let error = |e| ErrorIo::sistema(Operacion::Listar, carpeta, e);
    let mut entradas = Vec::new();
    for entrada in fs::read_dir(carpeta).map_err(error)? {
        let entrada = entrada.map_err(error)?;
        match entrada.metadata() {
            Ok(m) => entradas.push(EntradaCarpeta {
                nombre: entrada.file_name(),
                estado: estado_desde(&m),
            }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(ErrorIo::sistema(Operacion::Estado, entrada.path(), e)),
        }
    }
    Ok(entradas)
}

/// Regiones con datos de un fichero disperso, con SEEK_DATA/SEEK_HOLE.
/// `None` si no tiene huecos o el sistema de ficheros no sabe decirlo.
pub(crate) fn regiones_datos(fichero: &File, tamano: u64) -> io::Result<Option<Vec<(u64, u64)>>> {
    if tamano == 0 {
        return Ok(None);
    }
    let mut regiones = Vec::new();
    let mut pos = 0;
    while pos < tamano {
        let datos = match rustix::fs::seek(fichero, SeekFrom::Data(pos)) {
            Ok(d) => d,
            // ENXIO: no hay más datos desde `pos` (el resto es hueco).
            Err(Errno::NXIO) => break,
            Err(e) if no_sabe_de_huecos(e) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        if datos >= tamano {
            break;
        }
        let hueco = match rustix::fs::seek(fichero, SeekFrom::Hole(datos)) {
            Ok(h) => h.min(tamano),
            Err(e) if no_sabe_de_huecos(e) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        if hueco <= datos {
            // No debería pasar; mejor copiar todo que perder datos.
            return Ok(None);
        }
        regiones.push((datos, hueco - datos));
        pos = hueco;
    }
    if regiones.len() == 1 && regiones[0] == (0, tamano) {
        return Ok(None);
    }
    Ok(Some(regiones))
}

/// Errores de SEEK_DATA/SEEK_HOLE que significan «este sistema de ficheros
/// no sabe de huecos»: se copia entero. ENOTTY es el de HFS+ en macOS: XNU
/// atiende SEEK_DATA/SEEK_HOLE con un ioctl del sistema de ficheros
/// (`FSIOC_FIOSEEKDATA`/`FSIOC_FIOSEEKHOLE`) que HFS+ no implementa.
fn no_sabe_de_huecos(e: Errno) -> bool {
    // ENOTSUP es otro código en macOS (en Linux es el mismo que EOPNOTSUPP).
    matches!(
        e,
        Errno::INVAL | Errno::OPNOTSUPP | Errno::NOSYS | Errno::NOTTY
    ) || (cfg!(target_os = "macos") && e == Errno::NOTSUP)
}

/// En Unix basta con no escribir los huecos y fijar el tamaño.
pub(crate) fn marcar_disperso(_fichero: &File) -> io::Result<()> {
    Ok(())
}

/// Error de abrir sin caché que significa «este sistema de ficheros no lo
/// admite» (EINVAL con O_DIRECT en tmpfs y algunos FUSE).
pub(crate) fn es_rechazo_sin_cache(e: &io::Error) -> bool {
    e.raw_os_error() == Some(libc::EINVAL)
}

pub(crate) fn crear_enlace(objetivo: &Path, ruta: &Path, _es_carpeta: bool) -> io::Result<()> {
    std::os::unix::fs::symlink(objetivo, ruta)
}

/// `unlink`: no sigue enlaces.
pub(crate) fn borrar_fichero(ruta: &Path) -> io::Result<()> {
    fs::remove_file(ruta)
}

/// `fsync` de un fichero por su ruta (para clonados y copias en el núcleo,
/// que no dejan el descriptor abierto). Basta con abrirlo para leer.
#[cfg(not(target_os = "linux"))]
pub(crate) fn sincronizar_ruta(ruta: &Path) -> io::Result<()> {
    File::open(ruta)?.sync_all()
}

pub(crate) fn renombrar_reemplazando(de: &Path, a: &Path) -> io::Result<()> {
    fs::rename(de, a)
}

/// Renombrado sin reemplazo: `renameat2(RENAME_NOREPLACE)` en Linux y
/// `renamex_np(RENAME_EXCL)` en macOS. Si el sistema de ficheros no lo
/// admite, `link` + `unlink`, que tampoco reemplaza.
pub(crate) fn renombrar_sin_reemplazo(de: &Path, a: &Path) -> io::Result<()> {
    match rustix::fs::renameat_with(CWD, de, CWD, a, RenameFlags::NOREPLACE) {
        Ok(()) => Ok(()),
        Err(Errno::INVAL | Errno::OPNOTSUPP | Errno::NOSYS) => renombrar_con_enlace(de, a),
        #[cfg(target_os = "macos")]
        Err(Errno::NOTSUP) => renombrar_con_enlace(de, a),
        Err(e) => Err(e.into()),
    }
}

fn renombrar_con_enlace(de: &Path, a: &Path) -> io::Result<()> {
    match rustix::fs::linkat(CWD, de, CWD, a, AtFlags::empty()) {
        Ok(()) => rustix::fs::unlinkat(CWD, de, AtFlags::empty()).map_err(Into::into),
        // Sin enlaces duros (FAT, carpetas): último recurso con una carrera
        // pequeña entre la comprobación y el renombrado.
        Err(Errno::PERM | Errno::OPNOTSUPP | Errno::MLINK) => match fs::symlink_metadata(a) {
            Ok(_) => Err(io::Error::from_raw_os_error(libc::EEXIST)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => fs::rename(de, a),
            Err(e) => Err(e),
        },
        Err(e) => Err(e.into()),
    }
}

/// `fsync` de una carpeta: hace duraderas sus entradas.
pub(crate) fn sincronizar_carpeta(carpeta: &Path) -> io::Result<()> {
    let fichero = File::open(carpeta)?;
    rustix::fs::fsync(&fichero).map_err(Into::into)
}

/// Apunta un fallo de una parte de los metadatos.
pub(crate) fn anotar(
    informe: &mut InformeMetadatos,
    parte: ParteMetadatos,
    ruta: &Path,
    error: io::Error,
) {
    informe
        .fallos
        .push((parte, ErrorIo::sistema(Operacion::Metadatos, ruta, error)));
}

/// `lchown` con el dueño y el grupo del origen.
pub(crate) fn aplicar_propietario(origen: &Metadata, destino: &Path) -> io::Result<()> {
    rustix::fs::chownat(
        CWD,
        destino,
        Some(rustix::fs::Uid::from_raw(origen.uid())),
        Some(rustix::fs::Gid::from_raw(origen.gid())),
        AtFlags::SYMLINK_NOFOLLOW,
    )
    .map_err(Into::into)
}

/// `chmod` con el modo completo (setuid, setgid y sticky incluidos). No se
/// aplica a enlaces simbólicos (seguiría el enlace).
pub(crate) fn aplicar_permisos(origen: &Metadata, destino: &Path) -> io::Result<()> {
    fs::set_permissions(destino, Permissions::from_mode(origen.mode() & 0o7777))
}

/// `utimensat` con `AT_SYMLINK_NOFOLLOW`: fechas de acceso y modificación
/// en nanosegundos; en un enlace, las del enlace.
pub(crate) fn aplicar_fechas(origen: &Metadata, destino: &Path) -> io::Result<()> {
    let fechas = Timestamps {
        last_access: Timespec {
            tv_sec: origen.atime(),
            tv_nsec: origen.atime_nsec() as _,
        },
        last_modification: Timespec {
            tv_sec: origen.mtime(),
            tv_nsec: origen.mtime_nsec() as _,
        },
    };
    rustix::fs::utimensat(CWD, destino, &fechas, AtFlags::SYMLINK_NOFOLLOW).map_err(Into::into)
}
