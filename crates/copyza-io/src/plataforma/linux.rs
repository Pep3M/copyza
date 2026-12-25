// SPDX-License-Identifier: GPL-3.0-or-later

//! Linux: `ioctl_ficlone` (clonar), `copy_file_range` (en el núcleo), O_DIRECT
//! con `STATX_DIOALIGN` (lectura sin caché; si da EINVAL, `fadvise(DONTNEED)`
//! tras `fsync` y lectura normal), `fallocate`, `renameat_with(NOREPLACE)`,
//! `statfs` (`f_type` → tipo de sistema de ficheros), xattrs con
//! `llistxattr`/`lgetxattr`/`lsetxattr` (las ACL POSIX viajan como
//! `system.posix_acl_access` y `system.posix_acl_default`).

use std::fs::{self, File};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use rustix::fs::{
    Advice, AtFlags, CWD, FallocateFlags, OFlags, StatVfsMountFlags, StatxFlags, XattrFlags,
};
use rustix::io::Errno;

mod rapido;

pub(crate) use rapido::{
    abrir_origen, aplicar_metadatos, borrar_temporal, clonar_en, copiar_en_nucleo_en,
    crear_temporal, invalidar_carpetas, planear_metadatos, renombrar_en_carpeta,
};

use super::LecturaAbierta;
use super::unix::{anotar, aplicar_fechas, aplicar_permisos, aplicar_propietario};
pub(crate) use super::unix::{
    borrar_fichero, crear_enlace, es_rechazo_sin_cache, escribir_en, estado, leer_en, listar,
    marcar_disperso, regiones_datos, renombrar_reemplazando, renombrar_sin_reemplazo,
    sincronizar_carpeta,
};
use crate::{
    ErrorIo, IdVolumen, InfoVolumen, InformeMetadatos, OpcionesMetadatos, Operacion,
    ParteMetadatos, ReglasNombres, TipoSistemaFicheros,
};

/// Lectura secuencial: el núcleo lee por delante con más ganas.
pub(crate) fn preparar_origen(origen: &File) {
    let _ = rustix::fs::fadvise(origen, 0, None, Advice::Sequential);
}

/// `fallocate(KEEP_SIZE)` para reservar el espacio de una vez. En Btrfs no se
/// usa: las extensiones reservadas no se comprimen y no ayudan a un sistema
/// CoW. En tmpfs y ramfs tampoco: no hay fragmentación que evitar y reservar
/// pone a cero cada página antes de que la copia la escriba (2 GiB costaban
/// 1,1 s en el portátil de desarrollo, una cuarta parte de copiar `grandes`).
/// Solo importa ENOSPC/EDQUOT (avisa antes de escribir); lo demás se ignora.
pub(crate) fn reservar(destino: &File, tamano: u64) -> io::Result<()> {
    if tamano < (1 << 20) {
        return Ok(());
    }
    if let Ok(sfs) = rustix::fs::fstatfs(destino)
        && matches!(magia(&sfs), BTRFS | TMPFS | RAMFS)
    {
        return Ok(());
    }
    match rustix::fs::fallocate(destino, FallocateFlags::KEEP_SIZE, 0, tamano) {
        Err(e @ (Errno::NOSPC | Errno::DQUOT)) => Err(e.into()),
        _ => Ok(()),
    }
}

/// Abre para leer, relativo al descriptor de la carpeta y con `O_NOATIME`
/// (la verificación relee el temporal después de ponerle las fechas; si no
/// somos el dueño, EPERM y se abre sin ella). Sin caché: O_DIRECT con la
/// alineación de `STATX_DIOALIGN` (4096 si el núcleo no la da). Si el sistema
/// de ficheros no admite O_DIRECT (tmpfs: EINVAL al abrir, o alineación 0),
/// lectura normal tras [`expulsar_cache`].
pub(crate) fn abrir_lectura(ruta: &Path, sin_cache: bool) -> io::Result<LecturaAbierta> {
    let abrir = |extra: OFlags| match rapido::abrir_lectura_con(ruta, extra | OFlags::NOATIME) {
        Err(e) if e.raw_os_error() == Some(libc::EPERM) => rapido::abrir_lectura_con(ruta, extra),
        r => r,
    };
    if sin_cache {
        match abrir(OFlags::DIRECT) {
            Ok(fichero) => {
                // tmpfs admite O_DIRECT desde Linux 6.6, pero sus datos solo
                // viven en la caché: no hay disco del que releer.
                let en_memoria = rustix::fs::fstatfs(&fichero)
                    .is_ok_and(|sfs| matches!(magia(&sfs), TMPFS | RAMFS));
                let alineacion = alineacion_directa(&fichero);
                if alineacion > 0 && !en_memoria {
                    return Ok(LecturaAbierta {
                        fichero,
                        alineacion,
                        sin_cache: true,
                    });
                }
            }
            Err(e) if es_rechazo_sin_cache(&e) => {}
            Err(e) => return Err(e),
        }
    }
    let fichero = abrir(OFlags::empty())?;
    if sin_cache {
        expulsar_cache(&fichero);
    }
    Ok(LecturaAbierta {
        fichero,
        alineacion: 1,
        sin_cache: false,
    })
}

/// Mejor esfuerzo: vacía al disco y saca las páginas de la caché, para que la
/// lectura siguiente venga del disco si el sistema de ficheros lo permite.
pub(crate) fn expulsar_cache(fichero: &File) {
    let _ = rustix::fs::fdatasync(fichero);
    let _ = rustix::fs::fadvise(fichero, 0, None, Advice::DontNeed);
}

/// Alineación que exige O_DIRECT en este fichero: `STATX_DIOALIGN` (Linux ≥
/// 6.1); 0 si el fichero no admite E/S directa; 4096 si el núcleo no lo dice.
fn alineacion_directa(fichero: &File) -> usize {
    match rustix::fs::statx(fichero, "", AtFlags::EMPTY_PATH, StatxFlags::DIOALIGN) {
        Ok(st) if st.stx_mask & StatxFlags::DIOALIGN.bits() != 0 => {
            if st.stx_dio_offset_align == 0 {
                0
            } else {
                st.stx_dio_offset_align.max(st.stx_dio_mem_align).max(512) as usize
            }
        }
        _ => 4096,
    }
}

const BTRFS: u64 = 0x9123_683E;
const TMPFS: u64 = 0x0102_1994;
const RAMFS: u64 = 0x8584_58F6;

#[allow(clippy::unnecessary_cast)]
fn magia(sfs: &rustix::fs::StatFs) -> u64 {
    // `f_type` es i64, u32 o i32 según la arquitectura.
    (sfs.f_type as u64) & 0xFFFF_FFFF
}

fn tipo_por_magia(magia: u64) -> TipoSistemaFicheros {
    match magia {
        BTRFS => TipoSistemaFicheros::Btrfs,
        0x5846_5342 => TipoSistemaFicheros::Xfs,
        0xEF53 => TipoSistemaFicheros::Ext4,
        0x2FC1_2FC1 => TipoSistemaFicheros::Zfs,
        0xCA45_1A4E => TipoSistemaFicheros::Bcachefs,
        TMPFS | RAMFS => TipoSistemaFicheros::Tmpfs,
        0x4D44 => TipoSistemaFicheros::Fat32,
        0x2011_BAB0 => TipoSistemaFicheros::Exfat,
        0x5346_544E | 0x7366_746E => TipoSistemaFicheros::Ntfs,
        0x4244 | 0x482B => TipoSistemaFicheros::Hfs,
        0x517B | 0xFF53_4D42 | 0xFE53_4D42 => TipoSistemaFicheros::Smb,
        0x6969 => TipoSistemaFicheros::Nfs,
        0x6573_5546 => TipoSistemaFicheros::Fuse,
        0x794C_7630 => TipoSistemaFicheros::Otro("overlayfs".into()),
        0x9FA0 => TipoSistemaFicheros::Otro("proc".into()),
        otro => TipoSistemaFicheros::Otro(format!("0x{otro:x}")),
    }
}

/// `statfs` + `statvfs` + `stat` (para `st_dev`) + `statx` (alineación).
pub(crate) fn volumen(ruta: &Path) -> io::Result<InfoVolumen> {
    let sfs = rustix::fs::statfs(ruta)?;
    let vfs = rustix::fs::statvfs(ruta)?;
    let id = IdVolumen(fs::metadata(ruta)?.dev());
    let tipo = tipo_por_magia(magia(&sfs));
    let alineacion_directa =
        match rustix::fs::statx(CWD, ruta, AtFlags::empty(), StatxFlags::DIOALIGN) {
            Ok(st)
                if st.stx_mask & StatxFlags::DIOALIGN.bits() != 0
                    && st.stx_dio_offset_align > 0 =>
            {
                st.stx_dio_offset_align.max(st.stx_dio_mem_align) as usize
            }
            _ => 4096,
        };
    let max_fichero = (tipo == TipoSistemaFicheros::Fat32).then_some(u32::MAX as u64);
    // Linux distingue mayúsculas salvo en FAT, exFAT, NTFS y HFS+ (las reglas
    // de `para` ya lo dicen) o con `casefold` en ext4 (no se detecta aún).
    let reglas = ReglasNombres::para(&tipo);
    Ok(InfoVolumen {
        id,
        libre: vfs.f_bavail.saturating_mul(vfs.f_frsize),
        total: vfs.f_blocks.saturating_mul(vfs.f_frsize),
        max_fichero,
        alineacion_directa,
        reglas,
        solo_lectura: vfs.f_flag.contains(StatVfsMountFlags::RDONLY),
        tipo,
    })
}

/// Lista de nombres de xattrs de `ruta` (sin seguir enlaces).
fn nombres_xattr(ruta: &Path) -> io::Result<Vec<Vec<u8>>> {
    let mut buffer = vec![0u8; 1024];
    loop {
        match rustix::fs::llistxattr(ruta, &mut buffer[..]) {
            Ok(n) => {
                return Ok(buffer[..n]
                    .split(|b| *b == 0)
                    .filter(|n| !n.is_empty())
                    .map(<[u8]>::to_vec)
                    .collect());
            }
            Err(Errno::RANGE) => buffer.resize(buffer.len() * 4, 0),
            Err(e) => return Err(e.into()),
        }
    }
}

fn valor_xattr(ruta: &Path, nombre: &[u8]) -> io::Result<Vec<u8>> {
    let mut buffer = vec![0u8; 4096];
    loop {
        match rustix::fs::lgetxattr(ruta, nombre, &mut buffer[..]) {
            Ok(n) => {
                buffer.truncate(n);
                return Ok(buffer);
            }
            Err(Errno::RANGE) => buffer.resize(buffer.len() * 4, 0),
            Err(e) => return Err(e.into()),
        }
    }
}

/// `true` si el proceso es root. Se pregunta una vez: el motor no cambia de
/// usuario mientras copia.
fn es_root() -> bool {
    static ROOT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    // SAFETY: `geteuid` no tiene precondiciones y no falla.
    *ROOT.get_or_init(|| unsafe { libc::geteuid() == 0 })
}

/// Copia xattrs y ACL POSIX (que son xattrs `system.posix_acl_*`). Sin ser
/// root solo se copian los del espacio `user.`: los de `trusted.` no se ven y
/// los de `security.` (SELinux, capacidades) no se pueden escribir.
fn copiar_xattrs(
    origen: &Path,
    destino: &Path,
    opciones: &OpcionesMetadatos,
    informe: &mut InformeMetadatos,
) {
    let nombres = match nombres_xattr(origen) {
        Ok(n) => n,
        // El sistema de ficheros de origen no tiene xattrs: nada que copiar.
        Err(e) if e.raw_os_error() == Some(libc::EOPNOTSUPP) => return,
        Err(e) => {
            if opciones.xattrs {
                anotar(informe, ParteMetadatos::Xattrs, origen, e);
            }
            return;
        }
    };
    let root = es_root();
    let mut fallo_xattr = false;
    let mut fallo_acl = false;
    for nombre in nombres {
        let es_acl = nombre.starts_with(b"system.posix_acl_");
        let quiero = if es_acl {
            opciones.acl
        } else {
            opciones.xattrs && (nombre.starts_with(b"user.") || root)
        };
        if !quiero {
            continue;
        }
        let r = valor_xattr(origen, &nombre).and_then(|valor| {
            rustix::fs::lsetxattr(destino, &nombre[..], &valor, XattrFlags::empty())
                .map_err(Into::into)
        });
        if let Err(e) = r {
            let (parte, ya) = if es_acl {
                (ParteMetadatos::Acl, &mut fallo_acl)
            } else {
                (ParteMetadatos::Xattrs, &mut fallo_xattr)
            };
            // Un aviso por parte basta.
            if !*ya {
                *ya = true;
                anotar(informe, parte, destino, e);
            }
        }
    }
}

/// Orden: dueño (borra setuid), xattrs y ACL (necesitan permiso de escritura),
/// permisos y, al final, fechas.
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
    // Linux no admite xattrs de usuario ni permisos en enlaces simbólicos.
    if !enlace && (opciones.xattrs || opciones.acl) {
        copiar_xattrs(origen, destino, opciones, &mut informe);
    }
    if opciones.permisos
        && !enlace
        && let Err(e) = aplicar_permisos(&m, destino)
    {
        anotar(&mut informe, ParteMetadatos::Permisos, destino, e);
    }
    if opciones.fechas
        && let Err(e) = aplicar_fechas(&m, destino)
    {
        anotar(&mut informe, ParteMetadatos::Fechas, destino, e);
    }
    Ok(informe)
}

// ---- Sincronización agrupada (Fase 2, paquete A) ----

/// `syncfs` llega al almacenamiento en los sistemas de ficheros locales del
/// núcleo. En FUSE (ntfs-3g, sshfs…) y en red no: allí, fichero a fichero.
pub(crate) fn sincronizacion_volumen(ruta: &Path) -> crate::SincronizacionVolumen {
    match rustix::fs::statfs(ruta).map(|s| tipo_por_magia(magia(&s))) {
        Ok(
            TipoSistemaFicheros::Btrfs
            | TipoSistemaFicheros::Xfs
            | TipoSistemaFicheros::Ext4
            | TipoSistemaFicheros::Zfs
            | TipoSistemaFicheros::Bcachefs
            | TipoSistemaFicheros::Tmpfs
            | TipoSistemaFicheros::Fat32
            | TipoSistemaFicheros::Exfat
            | TipoSistemaFicheros::Ntfs,
        ) => crate::SincronizacionVolumen::Completa,
        _ => crate::SincronizacionVolumen::No,
    }
}

/// `syncfs` del sistema de ficheros de `ruta`. Informa de los errores de
/// escritura diferida que nadie haya visto aún (desde Linux 5.8).
pub(crate) fn sincronizar_volumen(ruta: &Path) -> io::Result<()> {
    let f = File::open(ruta)?;
    rustix::fs::syncfs(&f).map_err(Into::into)
}

/// `fdatasync`: datos y tamaño (lo que hace falta para leerlo tras un corte).
pub(crate) fn sincronizar_fichero(ruta: &Path) -> io::Result<()> {
    let f = File::open(ruta)?;
    rustix::fs::fdatasync(&f).map_err(Into::into)
}

/// `sync_file_range` de `[desde, desde + longitud)`: arranca su escritura
/// al disco y, con `esperar`, espera a que termine (sin tocar metadatos: no
/// es un `fsync`).
pub(crate) fn vaciar_rango(
    fichero: &File,
    desde: u64,
    longitud: u64,
    esperar: bool,
) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let banderas = if esperar {
        libc::SYNC_FILE_RANGE_WAIT_BEFORE
            | libc::SYNC_FILE_RANGE_WRITE
            | libc::SYNC_FILE_RANGE_WAIT_AFTER
    } else {
        libc::SYNC_FILE_RANGE_WRITE
    };
    let (Ok(desde), Ok(longitud)) = (
        libc::off64_t::try_from(desde),
        libc::off64_t::try_from(longitud),
    ) else {
        return Ok(());
    };
    // SAFETY: `fichero` es un descriptor válido mientras dura la llamada;
    // `sync_file_range` no toca memoria del proceso.
    let r = unsafe { libc::sync_file_range(fichero.as_raw_fd(), desde, longitud, banderas) };
    if r < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// `Dirty` más `Writeback` de `/proc/meminfo`, en bytes.
pub(crate) fn bytes_sucios() -> Option<u64> {
    sucios_de(&std::fs::read_to_string("/proc/meminfo").ok()?)
}

fn sucios_de(meminfo: &str) -> Option<u64> {
    let kb = |clave: &str| -> Option<u64> {
        meminfo
            .lines()
            .find_map(|l| l.strip_prefix(clave))?
            .split_whitespace()
            .next()?
            .parse()
            .ok()
    };
    Some((kb("Dirty:")? + kb("Writeback:")?) * 1024)
}

/// `sync_file_range(SYNC_FILE_RANGE_WRITE)` del fichero entero: arranca la
/// escritura sin esperarla.
pub(crate) fn adelantar_escritura(ruta: &Path) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let f = File::open(ruta)?;
    // SAFETY: `f` es un descriptor válido mientras dura la llamada;
    // `sync_file_range` no toca memoria del proceso.
    let r = unsafe { libc::sync_file_range(f.as_raw_fd(), 0, 0, libc::SYNC_FILE_RANGE_WRITE) };
    if r < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sucios_de_meminfo() {
        let m = "MemTotal:       28000000 kB\nDirty:             43796 kB\nWriteback:            24 kB\n";
        assert_eq!(sucios_de(m), Some((43_796 + 24) * 1024));
        assert_eq!(sucios_de("MemTotal: 1 kB\n"), None);
        assert!(
            bytes_sucios().is_some(),
            "/proc/meminfo tiene Dirty y Writeback"
        );
    }

    /// En tmpfs no se reserva: reservar pondría a cero páginas de memoria que
    /// la copia va a escribir enseguida. Si `/dev/shm` no es tmpfs, no prueba
    /// nada.
    #[test]
    fn en_tmpfs_no_reserva() {
        let carpeta = Path::new("/dev/shm");
        let Ok(sfs) = rustix::fs::statfs(carpeta) else {
            return;
        };
        if magia(&sfs) != TMPFS {
            return;
        }
        let ruta = carpeta.join(format!("copyza-io-reserva-{}", std::process::id()));
        let Ok(fichero) = File::create(&ruta) else {
            return;
        };
        let r = reservar(&fichero, 8 << 20);
        let bloques = fichero.metadata().map(|m| m.blocks());
        let _ = fs::remove_file(&ruta);
        assert!(r.is_ok(), "{r:?}");
        assert_eq!(bloques.ok(), Some(0), "tmpfs no debe reservar páginas");
    }
}

// --- F8B: copia en el servidor (docs/diseno/fase8.md §8) ---

/// Si `copy_file_range` hacia `destino` lo puede copiar el servidor: NFS
/// 4.2 o SMB 2/3. Lo dicen las opciones del montaje en
/// `/proc/self/mountinfo` (la línea con el `st_dev` del volumen), que se
/// leen una vez por volumen y proceso.
pub(crate) fn copia_en_servidor(destino: &InfoVolumen) -> crate::Soporte {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static VISTOS: OnceLock<Mutex<HashMap<u64, crate::Soporte>>> = OnceLock::new();
    let vistos = VISTOS.get_or_init(Mutex::default);
    let dev = destino.id.0;
    if let Ok(v) = vistos.lock()
        && let Some(s) = v.get(&dev)
    {
        return *s;
    }
    let s = match fs::read_to_string("/proc/self/mountinfo") {
        Ok(m) => soporte_por_montaje(&m, rustix::fs::major(dev), rustix::fs::minor(dev)),
        Err(_) => crate::Soporte::Probar,
    };
    if let Ok(mut v) = vistos.lock() {
        v.insert(dev, s);
    }
    s
}

/// La regla, sobre el texto de `mountinfo`: `nfs4` con `vers=4.2`, o `cifs`
/// con una versión que no sea la 1.0. Si no se encuentra el montaje, se
/// prueba (y el motor recuerda si degradó).
pub(crate) fn soporte_por_montaje(mountinfo: &str, major: u32, minor: u32) -> crate::Soporte {
    let buscado = format!("{major}:{minor}");
    for linea in mountinfo.lines() {
        let mut campos = linea.split(' ');
        if campos.nth(2) != Some(buscado.as_str()) {
            continue;
        }
        let Some((_, despues)) = linea.split_once(" - ") else {
            continue;
        };
        let mut d = despues.split(' ');
        let tipo = d.next().unwrap_or("");
        let _fuente = d.next();
        let opciones = d.next().unwrap_or("");
        let vers = opciones
            .split(',')
            .find_map(|o| o.strip_prefix("vers="))
            .unwrap_or("");
        return match tipo {
            "nfs" | "nfs4" if vers.is_empty() || vers == "4.2" => crate::Soporte::Probar,
            "nfs" | "nfs4" => crate::Soporte::No,
            "cifs" | "smb3" if vers == "1.0" => crate::Soporte::No,
            "cifs" | "smb3" => crate::Soporte::Probar,
            _ => crate::Soporte::No,
        };
    }
    crate::Soporte::Probar
}

#[cfg(test)]
mod tests_servidor {
    use super::soporte_por_montaje;
    use crate::Soporte;

    const MONTAJES: &str = "\
22 1 259:2 / / rw,relatime shared:1 - btrfs /dev/nvme0n1p2 rw,ssd
40 22 0:52 / /mnt/nfs42 rw,relatime shared:20 - nfs4 nas:/srv rw,vers=4.2,rsize=1048576,addr=10.0.0.2
41 22 0:53 / /mnt/nfs40 rw,relatime shared:21 - nfs4 nas:/srv rw,vers=4.0,addr=10.0.0.2
42 22 0:54 / /mnt/nfs3 rw,relatime shared:22 - nfs nas:/srv rw,vers=3,addr=10.0.0.2
43 22 0:55 / /mnt/smb3 rw,relatime shared:23 - cifs //nas/datos rw,vers=3.1.1,cache=strict
44 22 0:56 / /mnt/smb1 rw,relatime shared:24 - cifs //viejo/datos rw,vers=1.0,cache=strict
";

    #[test]
    fn versiones_que_copian_en_el_servidor() {
        assert_eq!(soporte_por_montaje(MONTAJES, 0, 52), Soporte::Probar);
        assert_eq!(soporte_por_montaje(MONTAJES, 0, 53), Soporte::No);
        assert_eq!(soporte_por_montaje(MONTAJES, 0, 54), Soporte::No);
        assert_eq!(soporte_por_montaje(MONTAJES, 0, 55), Soporte::Probar);
        assert_eq!(soporte_por_montaje(MONTAJES, 0, 56), Soporte::No);
        assert_eq!(soporte_por_montaje(MONTAJES, 259, 2), Soporte::No);
        // No está: se prueba.
        assert_eq!(soporte_por_montaje(MONTAJES, 0, 99), Soporte::Probar);
    }
}
// --- fin F8B ---
