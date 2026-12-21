// SPDX-License-Identifier: GPL-3.0-or-later

//! Renombrado de temporales por descriptor de carpeta en macOS
//! (`renameatx_np`), con una caché pequeña de carpetas abiertas por hilo.
//! Es lo mismo que hace Linux con su caché de descriptores `O_PATH`, pero
//! solo para renombrar: el resto del camino de macOS sigue por ruta.

use std::cell::RefCell;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rustix::fs::RenameFlags;
use rustix::io::Errno;

use crate::{IdVolumen, IdentidadCarpeta};

/// Carpetas abiertas por hilo (los temporales llegan agrupados por carpeta).
const CARPETAS_EN_CACHE: usize = 16;

/// Generación de la caché: sube cuando el motor renombra algo que no es un
/// temporal o borra una carpeta, y cada hilo vacía la suya antes de usarla.
static GENERACION: AtomicU64 = AtomicU64::new(0);

struct Carpeta {
    ruta: PathBuf,
    fichero: File,
    /// Identidad de la carpeta abierta (la del descriptor, no la de la ruta).
    identidad: Option<IdentidadCarpeta>,
}

struct Cache {
    generacion: u64,
    /// La más reciente, al final.
    entradas: Vec<Carpeta>,
}

thread_local! {
    static CARPETAS: RefCell<Cache> = const {
        RefCell::new(Cache {
            generacion: 0,
            entradas: Vec::new(),
        })
    };
}

/// Olvida las carpetas abiertas de todos los hilos.
pub(crate) fn invalidar_carpetas() {
    GENERACION.fetch_add(1, Ordering::Relaxed);
}

impl Cache {
    /// Índice de la carpeta `ruta`, abriéndola si hace falta (`O_DIRECTORY |
    /// O_NOFOLLOW`: si la propia carpeta es un enlace, no se abre).
    fn abrir(&mut self, ruta: &Path) -> Option<usize> {
        let generacion = GENERACION.load(Ordering::Relaxed);
        if generacion != self.generacion {
            self.entradas.clear();
            self.generacion = generacion;
        }
        if let Some(i) = self.entradas.iter().rposition(|c| c.ruta == ruta) {
            return Some(i);
        }
        let fichero = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(ruta)
            .ok()?;
        // Misma cuenta que `estado` (`MetadataExt` de std), sobre el descriptor.
        let identidad = fichero
            .metadata()
            .ok()
            .filter(std::fs::Metadata::is_dir)
            .map(|m| IdentidadCarpeta {
                volumen: IdVolumen(m.dev()),
                id_fichero: u128::from(m.ino()),
            });
        if self.entradas.len() >= CARPETAS_EN_CACHE {
            self.entradas.remove(0);
        }
        self.entradas.push(Carpeta {
            ruta: ruta.to_path_buf(),
            fichero,
            identidad,
        });
        Some(self.entradas.len() - 1)
    }
}

/// Renombra el temporal `de` a `a` (misma carpeta) con `renameatx_np` sobre
/// el descriptor de la carpeta, si ese descriptor es la carpeta `carpeta`.
/// `Ok(false)` sin tocar nada si no se puede garantizar (ver
/// [`crate::SistemaFicheros::renombrar_en_carpeta`]).
pub(crate) fn renombrar_en_carpeta(
    de: &Path,
    a: &Path,
    carpeta: IdentidadCarpeta,
    reemplazar: bool,
) -> io::Result<bool> {
    let (Some(madre), Some(nombre_de), Some(nombre_a)) =
        (a.parent(), de.file_name(), a.file_name())
    else {
        return Ok(false);
    };
    if de.parent() != Some(madre) || !madre.is_absolute() {
        return Ok(false);
    }
    CARPETAS.with(|c| {
        let mut c = c.borrow_mut();
        let Some(i) = c.abrir(madre) else {
            return Ok(false);
        };
        if c.entradas[i].identidad != Some(carpeta) {
            c.entradas.remove(i);
            return Ok(false);
        }
        let dir = &c.entradas[i].fichero;
        let r = if reemplazar {
            rustix::fs::renameat(dir, nombre_de, dir, nombre_a)
        } else {
            rustix::fs::renameat_with(dir, nombre_de, dir, nombre_a, RenameFlags::NOREPLACE)
        };
        match r {
            Ok(()) => Ok(true),
            // Sin RENAME_EXCL (algunos sistemas de red o FAT): lo resuelve el
            // renombrado por ruta, con sus alternativas.
            Err(Errno::INVAL | Errno::OPNOTSUPP | Errno::NOSYS | Errno::NOTSUP) if !reemplazar => {
                Ok(false)
            }
            Err(e) => Err(e.into()),
        }
    })
}
