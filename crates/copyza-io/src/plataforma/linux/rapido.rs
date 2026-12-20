// SPDX-License-Identifier: GPL-3.0-or-later

//! Camino rápido por fichero en Linux (Fase 2, paquete E;
//! `docs/diseno/fase2.md` §3.3).
//!
//! - Los ficheros de origen y los temporales se abren con `openat` relativo
//!   al descriptor de su carpeta, guardado en una caché pequeña por hilo: el
//!   núcleo no vuelve a recorrer la ruta entera en cada fichero.
//! - El temporal se crea con `O_CREAT | O_EXCL | O_NOFOLLOW` (sin el `lstat`
//!   previo) y el clonado, la copia en el núcleo, el `fstat` final y el
//!   `fsync` van sobre ese descriptor, sin reabrirlo por ruta.
//! - Los metadatos se aplican sobre los descriptores abiertos (`fchown`,
//!   `fsetxattr`, `fchmod`, `futimens`), y solo lo necesario: los xattrs se
//!   listan con un `flistxattr` (vacío en el caso normal) y se piden solo
//!   los que se van a copiar.

use std::cell::RefCell;
use std::ffi::OsStr;
use std::fs::{File, Metadata};
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rustix::fs::{AtFlags, CWD, Mode, OFlags, Timespec, Timestamps, XattrFlags};
use rustix::io::Errno;

use super::super::unix::anotar;
use super::es_root;
use crate::{InformeMetadatos, OpcionesMetadatos, ParteMetadatos};

/// Carpetas abiertas por hilo. Pocas: los lotes llegan agrupados por carpeta
/// (orden del escáner) y así no se gastan descriptores (16 por hilo).
const CARPETAS_EN_CACHE: usize = 16;

/// Generación de la caché: cuando el motor renombra o borra una carpeta,
/// sube y cada hilo vacía la suya antes de usarla (ver
/// [`invalidar_carpetas`]).
static GENERACION: AtomicU64 = AtomicU64::new(0);

struct CacheCarpetas {
    generacion: u64,
    /// La más reciente, al final.
    entradas: Vec<(PathBuf, OwnedFd)>,
}

thread_local! {
    static CARPETAS: RefCell<CacheCarpetas> = const {
        RefCell::new(CacheCarpetas {
            generacion: 0,
            entradas: Vec::new(),
        })
    };
}

/// Olvida las carpetas abiertas de todos los hilos. Se llama al renombrar
/// entre carpetas distintas (puede mover una carpeta) y al borrar una
/// carpeta: un descriptor guardado seguiría apuntando a la carpeta vieja.
pub(crate) fn invalidar_carpetas() {
    GENERACION.fetch_add(1, Ordering::Relaxed);
}

impl CacheCarpetas {
    fn buscar(&mut self, ruta: &Path) -> Option<usize> {
        let generacion = GENERACION.load(Ordering::Relaxed);
        if generacion != self.generacion {
            self.entradas.clear();
            self.generacion = generacion;
            return None;
        }
        self.entradas.iter().rposition(|(r, _)| r == ruta)
    }

    /// Descriptor (`O_PATH`) de la carpeta `ruta`, abriéndola si hace falta.
    ///
    /// Si su madre ya está abierta, se abre relativa a ella **sin seguir**
    /// un enlace (`O_NOFOLLOW | O_DIRECTORY`): ese componente queda
    /// comprobado por construcción y, aunque después alguien lo cambie por
    /// un enlace, el descriptor sigue en la carpeta de verdad. Si es un
    /// enlace (ELOOP) o su madre no está, se abre por la ruta completa, como
    /// antes de la caché: por encima de la carpeta de destino puede haber
    /// enlaces legítimos (`/home` → `/var/home`), y lo de debajo ya lo
    /// comprueba el motor con `lstat` antes de cada fichero (§6.3 de fase1).
    fn carpeta(&mut self, ruta: &Path) -> Option<BorrowedFd<'_>> {
        let i = match self.buscar(ruta) {
            Some(i) => i,
            None => {
                let banderas = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
                let relativa = match (ruta.parent(), ruta.file_name()) {
                    (Some(madre), Some(nombre)) => self.buscar(madre).and_then(|j| {
                        rustix::fs::openat(
                            &self.entradas[j].1,
                            nombre,
                            banderas | OFlags::NOFOLLOW,
                            Mode::empty(),
                        )
                        .ok()
                    }),
                    _ => None,
                };
                let fd = match relativa {
                    Some(fd) => fd,
                    None => rustix::fs::open(ruta, banderas, Mode::empty()).ok()?,
                };
                if self.entradas.len() >= CARPETAS_EN_CACHE {
                    self.entradas.remove(0);
                }
                self.entradas.push((ruta.to_path_buf(), fd));
                self.entradas.len() - 1
            }
        };
        if i + 1 != self.entradas.len() {
            let e = self.entradas.remove(i);
            self.entradas.push(e);
        }
        self.entradas.last().map(|(_, fd)| fd.as_fd())
    }
}

/// Llama a `f` con el descriptor de la carpeta de `ruta` y su último
/// componente. Si la ruta no es absoluta o la carpeta no se puede abrir, con
/// `CWD` y la ruta entera: el error, si lo hay, sale igual que antes. `f` no
/// puede volver a llamar a esta función (la caché está prestada).
fn en_carpeta<R>(
    ruta: &Path,
    f: impl FnOnce(BorrowedFd<'_>, &OsStr) -> rustix::io::Result<R>,
) -> io::Result<R> {
    let (Some(madre), Some(nombre)) = (ruta.parent(), ruta.file_name()) else {
        return f(CWD, ruta.as_os_str()).map_err(Into::into);
    };
    if !madre.is_absolute() {
        return f(CWD, ruta.as_os_str()).map_err(Into::into);
    }
    CARPETAS
        .with(|c| {
            let mut c = c.borrow_mut();
            match c.carpeta(madre) {
                Some(dir) => Ok(f(dir, nombre)),
                None => Err(f),
            }
        })
        .unwrap_or_else(|f| f(CWD, ruta.as_os_str()))
        .map_err(Into::into)
}

/// Abre un fichero de origen para leer (`openat` relativo a su carpeta).
pub(crate) fn abrir_origen(ruta: &Path) -> io::Result<File> {
    en_carpeta(ruta, |dir, nombre| {
        rustix::fs::openat(dir, nombre, OFlags::RDONLY | OFlags::CLOEXEC, Mode::empty())
    })
    .map(File::from)
}

/// Abre un fichero para leer con banderas extra (`O_DIRECT`, `O_NOATIME`),
/// relativo a su carpeta.
pub(crate) fn abrir_lectura_con(ruta: &Path, extra: OFlags) -> io::Result<File> {
    en_carpeta(ruta, |dir, nombre| {
        rustix::fs::openat(
            dir,
            nombre,
            OFlags::RDONLY | OFlags::CLOEXEC | extra,
            Mode::empty(),
        )
    })
    .map(File::from)
}

/// Crea el temporal con `O_CREAT | O_EXCL | O_NOFOLLOW` relativo a su
/// carpeta y con `modo` (al que el núcleo quita la `umask`). Si ya existe
/// (resto de un corte, o un enlace que alguien puso con su nombre), se borra
/// con `unlinkat` y se crea otra vez: el temporal es de la tarea. Con
/// `O_EXCL` nunca se sigue un enlace ni se trunca un fichero ajeno: un enlace
/// duro con el nombre del temporal se desengancha, no se pisa.
pub(crate) fn crear_temporal(ruta: &Path, modo: u32) -> io::Result<File> {
    en_carpeta(ruta, |dir, nombre| {
        let banderas =
            OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let modo = Mode::from_raw_mode(modo);
        match rustix::fs::openat(dir, nombre, banderas, modo) {
            Err(Errno::EXIST) => {
                rustix::fs::unlinkat(dir, nombre, AtFlags::empty())?;
                rustix::fs::openat(dir, nombre, banderas, modo)
            }
            r => r,
        }
    })
    .map(File::from)
}

/// Borra un temporal (`unlinkat` relativo a su carpeta; no sigue enlaces).
pub(crate) fn borrar_temporal(ruta: &Path) -> io::Result<()> {
    en_carpeta(ruta, |dir, nombre| {
        rustix::fs::unlinkat(dir, nombre, AtFlags::empty())
    })
}

/// Clonado CoW con `ioctl(FICLONE)` sobre el temporal ya abierto: Btrfs, XFS
/// con reflink, bcachefs, ZFS ≥ 2.2.
pub(crate) fn clonar_en(origen: &File, destino: &File) -> io::Result<()> {
    rustix::fs::ioctl_ficlone(destino, origen).map_err(Into::into)
}

/// `copy_file_range` en bucle sobre el temporal ya abierto. Puede clonar en
/// Btrfs y XFS; entre sistemas de ficheros distintos da EXDEV y el backend
/// degrada a flujo.
pub(crate) fn copiar_en_nucleo_en(origen: &File, destino: &File, tamano: u64) -> io::Result<()> {
    let mut desde = 0u64;
    let mut hasta = 0u64;
    while desde < tamano {
        let pedir = usize::try_from((tamano - desde).min(1 << 30)).unwrap_or(1 << 30);
        match rustix::fs::copy_file_range(
            origen,
            Some(&mut desde),
            destino,
            Some(&mut hasta),
            pedir,
        ) {
            // El origen encogió: lo detecta la comprobación final del backend.
            Ok(0) => break,
            Ok(_) => {}
            Err(Errno::INTR) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// Modo con el que se crean los temporales sin metadatos propios (el de
/// `File::create`).
pub(crate) const MODO_POR_DEFECTO: u32 = 0o666;

/// Qué metadatos aplica el backend y con qué modo se crea el temporal. Se
/// decide con el `fstat` del origen, antes de crear el temporal.
pub(crate) struct PlanMetadatos {
    /// Modo para `openat(O_CREAT)`.
    pub(crate) modo_creacion: u32,
    /// `None`: el backend no aplica nada (lo hace el motor por ruta tras
    /// verificar, como en la Fase 1).
    opciones: Option<OpcionesMetadatos>,
    /// Nombres de los xattrs del origen que hay que copiar.
    xattrs: Vec<Vec<u8>>,
    /// Fallo al listar los xattrs del origen (se informa).
    fallo_listar: Option<io::Error>,
}

/// Decide el plan con el origen abierto y su `fstat`. Lista los xattrs del
/// origen sobre el descriptor (`flistxattr`: una llamada, vacía en el caso
/// normal).
pub(crate) fn planear_metadatos(
    origen: &File,
    m: &Metadata,
    opciones: Option<&OpcionesMetadatos>,
) -> PlanMetadatos {
    let modo = m.mode() & 0o7777;
    let nada = PlanMetadatos {
        modo_creacion: MODO_POR_DEFECTO,
        opciones: None,
        xattrs: Vec::new(),
        fallo_listar: None,
    };
    let Some(opciones) = opciones.copied() else {
        return nada;
    };
    // Sin permiso de lectura para el dueño, el temporal no se podría releer
    // para verificarlo: los metadatos se aplican después, por ruta.
    if opciones.permisos && modo & 0o400 == 0 {
        return nada;
    }
    let (xattrs, fallo_listar) = if opciones.xattrs || opciones.acl {
        match nombres_xattr(origen) {
            Ok(n) => (filtrar_xattrs(n, &opciones), None),
            // El sistema de ficheros de origen no tiene xattrs.
            Err(e) if e.raw_os_error() == Some(libc::EOPNOTSUPP) => (Vec::new(), None),
            Err(e) => (Vec::new(), opciones.xattrs.then_some(e)),
        }
    } else {
        (Vec::new(), None)
    };
    // Con permisos, el temporal nace 0600 (solo el dueño: nadie más lo ve a
    // medias, se pueden escribir xattrs y setuid no se pierde al escribir) y
    // el modo de verdad llega al final con `fchmod`. Saltarse ese `fchmod`
    // cuando el modo de creación ya coincide no es seguro: una ACL por
    // defecto en la carpeta sustituye a la `umask` y el modo saldría otro.
    let modo_creacion = if opciones.permisos {
        0o600
    } else {
        MODO_POR_DEFECTO
    };
    PlanMetadatos {
        modo_creacion,
        opciones: Some(opciones),
        xattrs,
        fallo_listar,
    }
}

fn nombres_xattr(fichero: &File) -> io::Result<Vec<Vec<u8>>> {
    let mut buffer = vec![0u8; 1024];
    loop {
        match rustix::fs::flistxattr(fichero, &mut buffer[..]) {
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

/// Los xattrs que se copian: las ACL POSIX si se piden; del resto, los de
/// `user.` (o todos siendo root). Como [`super::copiar_metadatos`].
fn filtrar_xattrs(nombres: Vec<Vec<u8>>, opciones: &OpcionesMetadatos) -> Vec<Vec<u8>> {
    if nombres.is_empty() {
        return nombres;
    }
    let root = es_root();
    nombres
        .into_iter()
        .filter(|n| {
            if n.starts_with(b"system.posix_acl_") {
                opciones.acl
            } else {
                opciones.xattrs && (n.starts_with(b"user.") || root)
            }
        })
        .collect()
}

fn valor_xattr(fichero: &File, nombre: &[u8]) -> io::Result<Vec<u8>> {
    let mut buffer = vec![0u8; 4096];
    loop {
        match rustix::fs::fgetxattr(fichero, nombre, &mut buffer[..]) {
            Ok(n) => {
                buffer.truncate(n);
                return Ok(buffer);
            }
            Err(Errno::RANGE) => buffer.resize(buffer.len() * 4, 0),
            Err(e) => return Err(e.into()),
        }
    }
}

/// Aplica el plan sobre el temporal abierto, en el orden de
/// [`super::copiar_metadatos`]: dueño, xattrs y ACL, permisos y, al final,
/// fechas. `None` si
/// el plan no aplica nada.
pub(crate) fn aplicar_metadatos(
    plan: PlanMetadatos,
    origen: &File,
    m: &Metadata,
    destino: &File,
    ruta_destino: &Path,
) -> Option<InformeMetadatos> {
    let o = plan.opciones?;
    let mut informe = InformeMetadatos::default();
    if let Some(e) = plan.fallo_listar {
        anotar(&mut informe, ParteMetadatos::Xattrs, ruta_destino, e);
    }
    if o.propietario
        && let Err(e) = rustix::fs::fchown(
            destino,
            Some(rustix::fs::Uid::from_raw(m.uid())),
            Some(rustix::fs::Gid::from_raw(m.gid())),
        )
    {
        anotar(
            &mut informe,
            ParteMetadatos::Propietario,
            ruta_destino,
            e.into(),
        );
    }
    let mut fallo_xattr = false;
    let mut fallo_acl = false;
    for nombre in &plan.xattrs {
        let es_acl = nombre.starts_with(b"system.posix_acl_");
        let r = valor_xattr(origen, nombre).and_then(|valor| {
            rustix::fs::fsetxattr(destino, &nombre[..], &valor, XattrFlags::empty())
                .map_err(Into::into)
        });
        match r {
            Ok(()) => {}
            Err(e) => {
                let (parte, ya) = if es_acl {
                    (ParteMetadatos::Acl, &mut fallo_acl)
                } else {
                    (ParteMetadatos::Xattrs, &mut fallo_xattr)
                };
                // Un aviso por parte basta.
                if !*ya {
                    *ya = true;
                    anotar(&mut informe, parte, ruta_destino, e);
                }
            }
        }
    }
    if o.permisos {
        let quiero = m.mode() & 0o7777;
        if let Err(e) = rustix::fs::fchmod(destino, Mode::from_raw_mode(quiero)) {
            anotar(
                &mut informe,
                ParteMetadatos::Permisos,
                ruta_destino,
                e.into(),
            );
        }
    }
    if o.fechas {
        let fechas = Timestamps {
            last_access: Timespec {
                tv_sec: m.atime(),
                tv_nsec: m.atime_nsec() as _,
            },
            last_modification: Timespec {
                tv_sec: m.mtime(),
                tv_nsec: m.mtime_nsec() as _,
            },
        };
        if let Err(e) = rustix::fs::futimens(destino, &fechas) {
            anotar(&mut informe, ParteMetadatos::Fechas, ruta_destino, e.into());
        }
    }
    Some(informe)
}
