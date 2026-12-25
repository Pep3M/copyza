// SPDX-License-Identifier: GPL-3.0-or-later

//! macOS: `clonefile` (clonar; exige que el destino no exista y copia también
//! los metadatos), `fcopyfile` con COPYFILE_DATA (en el núcleo) y con
//! COPYFILE_XATTR/COPYFILE_ACL (ACL, xattrs, resource fork, etiquetas de
//! Finder), `fcntl_nocache` + `msync(MS_INVALIDATE)` (sin caché, mejor
//! esfuerzo), `F_PREALLOCATE`, `renamex_np(RENAME_EXCL)` y `setattrlist` para
//! la fecha de creación. Funciones de libc que rustix no tiene.

use std::ffi::{CStr, CString};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::macos::fs::MetadataExt as _;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

mod carpetas;

pub(crate) use carpetas::{invalidar_carpetas, renombrar_en_carpeta};

use super::LecturaAbierta;
use super::unix::{anotar, aplicar_fechas, aplicar_permisos, aplicar_propietario};
pub(crate) use super::unix::{
    borrar_fichero, crear_enlace, es_rechazo_sin_cache, escribir_en, estado, leer_en, listar,
    marcar_disperso, regiones_datos, renombrar_reemplazando, renombrar_sin_reemplazo,
    sincronizar_carpeta, sincronizar_ruta,
};
use crate::{
    ErrorIo, IdVolumen, InfoVolumen, InformeMetadatos, OpcionesMetadatos, Operacion,
    ParteMetadatos, ReglasNombres, TipoSistemaFicheros,
};

fn ruta_c(ruta: &Path) -> io::Result<CString> {
    CString::new(ruta.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "ruta con un byte nulo"))
}

/// Comprueba el valor de una llamada de libc (−1 = error en `errno`).
fn comprobar(r: libc::c_int) -> io::Result<()> {
    if r < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn crear(ruta: &Path) -> io::Result<File> {
    super::sin_seguir_enlaces(OpenOptions::new().write(true).create(true).truncate(true)).open(ruta)
}

/// `fclonefileat` desde el descriptor ya abierto (sin carrera con la ruta
/// del origen). Exige que el destino no exista: se borra antes.
pub(crate) fn clonar(origen: &File, _ruta_origen: &Path, destino: &Path) -> io::Result<()> {
    match fs::remove_file(destino) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let destino = ruta_c(destino)?;
    // SAFETY: descriptor válido durante la llamada y cadena terminada en nulo.
    comprobar(unsafe {
        libc::fclonefileat(origen.as_raw_fd(), libc::AT_FDCWD, destino.as_ptr(), 0)
    })
}

/// `fcopyfile(COPYFILE_DATA)`: en APFS puede clonar por su cuenta.
pub(crate) fn copiar_en_nucleo(
    origen: &File,
    _ruta_origen: &Path,
    destino: &Path,
    _tamano: u64,
) -> io::Result<()> {
    let destino = crear(destino)?;
    // SAFETY: descriptores válidos; el estado nulo es válido para fcopyfile.
    comprobar(unsafe {
        libc::fcopyfile(
            origen.as_raw_fd(),
            destino.as_raw_fd(),
            std::ptr::null_mut(),
            libc::COPYFILE_DATA,
        )
    })
}

pub(crate) fn preparar_origen(_origen: &File) {}

/// `F_PREALLOCATE`. Solo importa ENOSPC; lo demás se ignora.
pub(crate) fn reservar(destino: &File, tamano: u64) -> io::Result<()> {
    if tamano < (1 << 20) {
        return Ok(());
    }
    let mut reserva = libc::fstore_t {
        fst_flags: libc::F_ALLOCATEALL,
        fst_posmode: libc::F_PEOFPOSMODE,
        fst_offset: 0,
        fst_length: i64::try_from(tamano).unwrap_or(i64::MAX),
        fst_bytesalloc: 0,
    };
    // SAFETY: descriptor válido y `reserva` vive durante la llamada.
    let r = unsafe { libc::fcntl(destino.as_raw_fd(), libc::F_PREALLOCATE, &raw mut reserva) };
    match comprobar(r) {
        Err(e) if e.raw_os_error() == Some(libc::ENOSPC) => Err(e),
        _ => Ok(()),
    }
}

/// Sin caché en macOS es **mejor esfuerzo**: `F_NOCACHE` no expulsa las
/// páginas que ya están en caché, así que se proyecta el fichero y se
/// expulsan con `msync(MS_SYNC | MS_INVALIDATE)`: primero escribe en el
/// disco las páginas sucias que hubiera y luego las descarta, y la lectura
/// siguiente va al disco. Si algo falla, se dice que fue con caché.
///
/// No hace `F_FULLFSYNC` (hasta la Fase 2 lo hacía, uno por fichero): vaciar
/// la caché de escritura del disco no cambia lo que se lee (el disco
/// devuelve lo mismo desde su caché que desde el medio) y la durabilidad ya
/// la da el sincronizador, con un `F_FULLFSYNC` por grupo **antes** de la
/// verificación. Era lo que hacía la relectura de ficheros pequeños de 3 a
/// 20 veces más lenta (docs/diseno/fase2.md, «macOS: relectura sin caché»).
pub(crate) fn abrir_lectura(ruta: &Path, sin_cache: bool) -> io::Result<LecturaAbierta> {
    let fichero = File::open(ruta)?;
    let mut sin_cache_ok = false;
    if sin_cache {
        let nocache = rustix::fs::fcntl_nocache(&fichero, true).is_ok();
        sin_cache_ok = nocache && invalidar_cache(&fichero);
    }
    Ok(LecturaAbierta {
        fichero,
        alineacion: 1,
        sin_cache: sin_cache_ok,
    })
}

/// `rmdir` solo si la carpeta está vacía. El de macOS, si la carpeta solo
/// tiene ficheros «._*», los toma por AppleDouble huérfanos, los borra y
/// borra la carpeta (`rmdir_remove_orphaned_appleDouble` en XNU, en cualquier
/// sistema de ficheros, APFS incluido): un fichero del usuario que se llame
/// así se perdería. Se mira antes que no quede nada; la ventana entre mirar y
/// borrar es la de cualquier escritura ajena concurrente.
pub(crate) fn borrar_carpeta_vacia(ruta: &Path) -> io::Result<()> {
    if fs::read_dir(ruta)?.next().is_some() {
        return Err(io::Error::from_raw_os_error(libc::ENOTEMPTY));
    }
    fs::remove_dir(ruta)
}

pub(crate) fn expulsar_cache(fichero: &File) {
    let _ = invalidar_cache(fichero);
}

fn invalidar_cache(fichero: &File) -> bool {
    let Ok(m) = fichero.metadata() else {
        return false;
    };
    let Ok(longitud) = usize::try_from(m.len()) else {
        return false;
    };
    if longitud == 0 {
        return true;
    }
    // SAFETY: proyección de solo lectura de un descriptor válido; se deshace
    // antes de salir y no se lee de ella.
    unsafe {
        let p = libc::mmap(
            std::ptr::null_mut(),
            longitud,
            libc::PROT_READ,
            libc::MAP_SHARED,
            fichero.as_raw_fd(),
            0,
        );
        if p == libc::MAP_FAILED {
            return false;
        }
        // MS_SYNC explícito: sin él, XNU también escribe las páginas sucias
        // antes de descartarlas (msync() sin MS_ASYNC es síncrono), pero así
        // no depende de ese detalle.
        let ok = libc::msync(p, longitud, libc::MS_SYNC | libc::MS_INVALIDATE) == 0;
        libc::munmap(p, longitud);
        ok
    }
}

fn tipo_por_nombre(nombre: &str) -> TipoSistemaFicheros {
    match nombre {
        "apfs" => TipoSistemaFicheros::Apfs,
        "hfs" => TipoSistemaFicheros::Hfs,
        "msdos" => TipoSistemaFicheros::Fat32,
        "exfat" => TipoSistemaFicheros::Exfat,
        "ntfs" => TipoSistemaFicheros::Ntfs,
        "smbfs" => TipoSistemaFicheros::Smb,
        "nfs" => TipoSistemaFicheros::Nfs,
        n if n.contains("fuse") => TipoSistemaFicheros::Fuse,
        otro => TipoSistemaFicheros::Otro(otro.to_owned()),
    }
}

/// Si el volumen montado en `montaje` guarda los xattrs él mismo
/// (`VOL_CAP_INT_EXTENDED_ATTR`). Si no, macOS los guarda en ficheros «._X»
/// (AppleDouble). `None` si no se sabe.
fn xattrs_nativos(montaje: &CStr) -> Option<bool> {
    #[repr(C, packed(4))]
    struct Respuesta {
        longitud: u32,
        capacidades: libc::vol_capabilities_attr_t,
    }
    // SAFETY: `attrlist` es POD; todo a cero es un valor válido.
    let mut lista: libc::attrlist = unsafe { std::mem::zeroed() };
    lista.bitmapcount = libc::ATTR_BIT_MAP_COUNT;
    lista.volattr = libc::ATTR_VOL_INFO | libc::ATTR_VOL_CAPABILITIES;
    // SAFETY: POD; todo a cero es un valor válido.
    let mut r: Respuesta = unsafe { std::mem::zeroed() };
    // SAFETY: cadena terminada en nulo; lista y buffer válidos durante la
    // llamada, con el tamaño correcto.
    let codigo = unsafe {
        libc::getattrlist(
            montaje.as_ptr(),
            (&raw mut lista).cast(),
            (&raw mut r).cast(),
            std::mem::size_of::<Respuesta>(),
            0,
        )
    };
    if codigo != 0 {
        return None;
    }
    let i = libc::VOL_CAPABILITIES_INTERFACES;
    let capacidades = r.capacidades;
    let bit = libc::VOL_CAP_INT_EXTENDED_ATTR;
    (capacidades.valid[i] & bit != 0).then_some(capacidades.capabilities[i] & bit != 0)
}

/// `statfs` (`f_fstypename`, espacio, solo lectura) y
/// `pathconf(_PC_CASE_SENSITIVE)`.
pub(crate) fn volumen(ruta: &Path) -> io::Result<InfoVolumen> {
    let sfs = rustix::fs::statfs(ruta)?;
    let id = IdVolumen(fs::metadata(ruta)?.dev());
    // SAFETY: `f_fstypename` es una cadena C terminada en nulo dentro del array.
    let nombre = unsafe { CStr::from_ptr(sfs.f_fstypename.as_ptr()) }
        .to_string_lossy()
        .into_owned();
    let tipo = tipo_por_nombre(&nombre);
    let mut reglas = ReglasNombres::para(&tipo);
    let c = ruta_c(ruta)?;
    // SAFETY: cadena terminada en nulo.
    match unsafe { libc::pathconf(c.as_ptr(), libc::_PC_CASE_SENSITIVE) } {
        1 => reglas.distingue_mayusculas = Some(true),
        0 => reglas.distingue_mayusculas = Some(false),
        _ => {}
    }
    // SAFETY: `f_mntonname` es una cadena C terminada en nulo dentro del array.
    let montaje = unsafe { CStr::from_ptr(sfs.f_mntonname.as_ptr()) };
    reglas.appledouble = match xattrs_nativos(montaje) {
        Some(nativos) => !nativos,
        None => !matches!(tipo, TipoSistemaFicheros::Apfs | TipoSistemaFicheros::Hfs),
    };
    let bloque = u64::from(sfs.f_bsize);
    Ok(InfoVolumen {
        id,
        libre: sfs.f_bavail.saturating_mul(bloque),
        total: sfs.f_blocks.saturating_mul(bloque),
        max_fichero: (tipo == TipoSistemaFicheros::Fat32).then_some(u64::from(u32::MAX)),
        alineacion_directa: 4096,
        reglas,
        solo_lectura: sfs.f_flags & libc::MNT_RDONLY as u32 != 0,
        tipo,
    })
}

/// `fcopyfile` con unas banderas de metadatos (COPYFILE_XATTR, COPYFILE_ACL).
fn fcopyfile_metadatos(
    origen: &Path,
    destino: &Path,
    banderas: libc::copyfile_flags_t,
) -> io::Result<()> {
    let o = File::open(origen)?;
    let d = File::open(destino)?;
    // SAFETY: descriptores válidos; el estado nulo es válido para fcopyfile.
    comprobar(unsafe {
        libc::fcopyfile(o.as_raw_fd(), d.as_raw_fd(), std::ptr::null_mut(), banderas)
    })
}

/// Fecha de creación con `setattrlist(ATTR_CMN_CRTIME)`, sin seguir enlaces.
fn aplicar_creacion(origen: &fs::Metadata, destino: &Path) -> io::Result<()> {
    let c = ruta_c(destino)?;
    // SAFETY: `attrlist` es POD; todo a cero es un valor válido.
    let mut lista: libc::attrlist = unsafe { std::mem::zeroed() };
    lista.bitmapcount = libc::ATTR_BIT_MAP_COUNT;
    lista.commonattr = libc::ATTR_CMN_CRTIME;
    let mut fecha = libc::timespec {
        tv_sec: origen.st_birthtime(),
        tv_nsec: origen.st_birthtime_nsec(),
    };
    // SAFETY: lista y buffer válidos durante la llamada, con el tamaño correcto.
    comprobar(unsafe {
        libc::setattrlist(
            c.as_ptr(),
            (&raw mut lista).cast(),
            (&raw mut fecha).cast(),
            std::mem::size_of::<libc::timespec>(),
            libc::FSOPT_NOFOLLOW,
        )
    })
}

/// Banderas de usuario (`uchg`, `hidden`…) con `lchflags`. Van al final:
/// con `uchg` ya no se podrían cambiar las fechas.
fn aplicar_banderas(origen: &fs::Metadata, destino: &Path) -> io::Result<()> {
    let banderas = origen.st_flags() & libc::UF_SETTABLE;
    if banderas == 0 {
        return Ok(());
    }
    let c = ruta_c(destino)?;
    // SAFETY: cadena terminada en nulo.
    comprobar(unsafe { libc::lchflags(c.as_ptr(), banderas) })
}

/// Orden: dueño, xattrs (con resource fork y etiquetas de Finder), ACL,
/// permisos, fechas (acceso, modificación y creación) y banderas.
pub(crate) fn copiar_metadatos(
    origen: &Path,
    destino: &Path,
    opciones: &OpcionesMetadatos,
) -> Result<InformeMetadatos, ErrorIo> {
    let m = fs::symlink_metadata(origen)
        .map_err(|e| ErrorIo::sistema(Operacion::Metadatos, origen, e))?;
    let enlace = m.file_type().is_symlink();
    let mut informe = InformeMetadatos::default();
    if opciones.propietario
        && let Err(e) = aplicar_propietario(&m, destino)
    {
        anotar(&mut informe, ParteMetadatos::Propietario, destino, e);
    }
    if !enlace {
        if (opciones.xattrs || opciones.flujos_alternativos)
            && let Err(e) = fcopyfile_metadatos(origen, destino, libc::COPYFILE_XATTR)
        {
            let parte = if opciones.xattrs {
                ParteMetadatos::Xattrs
            } else {
                ParteMetadatos::FlujosAlternativos
            };
            anotar(&mut informe, parte, destino, e);
        }
        if opciones.acl
            && let Err(e) = fcopyfile_metadatos(origen, destino, libc::COPYFILE_ACL)
        {
            anotar(&mut informe, ParteMetadatos::Acl, destino, e);
        }
        if opciones.permisos
            && let Err(e) = aplicar_permisos(&m, destino)
        {
            anotar(&mut informe, ParteMetadatos::Permisos, destino, e);
        }
    }
    if opciones.fechas
        && let Err(e) = aplicar_fechas(&m, destino).and_then(|()| aplicar_creacion(&m, destino))
    {
        anotar(&mut informe, ParteMetadatos::Fechas, destino, e);
    }
    if opciones.permisos
        && let Err(e) = aplicar_banderas(&m, destino)
    {
        anotar(&mut informe, ParteMetadatos::Permisos, destino, e);
    }
    Ok(informe)
}

// ---- Sincronización agrupada (Fase 2, paquete A) ----

/// En macOS no hay `syncfs`: cada fichero con un `fsync` normal (barato: no
/// vacía la caché del disco) y un `F_FULLFSYNC` por grupo.
pub(crate) fn sincronizacion_volumen(ruta: &Path) -> crate::SincronizacionVolumen {
    match volumen(ruta).map(|v| v.tipo) {
        Ok(
            TipoSistemaFicheros::Apfs
            | TipoSistemaFicheros::Hfs
            | TipoSistemaFicheros::Fat32
            | TipoSistemaFicheros::Exfat,
        ) => crate::SincronizacionVolumen::CacheDelDisco,
        _ => crate::SincronizacionVolumen::No,
    }
}

/// `F_FULLFSYNC` sobre `ruta`: vacía la caché de escritura del disco entero.
pub(crate) fn sincronizar_volumen(ruta: &Path) -> io::Result<()> {
    let f = File::open(ruta)?;
    rustix::fs::fcntl_fullfsync(&f).map_err(Into::into)
}

/// `fsync` normal (sin `F_FULLFSYNC`; `File::sync_all` en macOS lo es).
pub(crate) fn sincronizar_fichero(ruta: &Path) -> io::Result<()> {
    let f = File::open(ruta)?;
    rustix::fs::fsync(&f).map_err(Into::into)
}

pub(crate) fn adelantar_escritura(_ruta: &Path) -> io::Result<()> {
    Ok(())
}

/// El sistema no da una cifra barata de lo pendiente de escribir.
pub(crate) fn bytes_sucios() -> Option<u64> {
    None
}

// --- F8B: copia en el servidor (docs/diseno/fase8.md §8) ---
/// smbfs y NFS: `fcopyfile` (o el `clonefile` que se prueba antes). Si el
/// servidor copia por su cuenta lo decide el cliente de Apple; se prueba y el
/// motor recuerda si degradó a flujo.
pub(crate) fn copia_en_servidor(_destino: &InfoVolumen) -> crate::Soporte {
    crate::Soporte::Probar
}
// --- fin F8B ---
