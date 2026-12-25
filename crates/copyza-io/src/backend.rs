// SPDX-License-Identifier: GPL-3.0-or-later

use std::fs::File;
#[cfg(not(target_os = "linux"))]
use std::fs::OpenOptions;
use std::io;
use std::path::Path;
use std::time::SystemTime;

use crate::flujo::{copiar_en_flujo, leer_trozos};
use crate::plataforma;
use crate::{
    ClaseError, ErrorIo, Estrategia, Hecho, InfoVolumen, Lectura, Observador, Operacion,
    PoolDeBuffers, TipoSistemaFicheros, Trabajo, Via,
};

/// Si una capacidad está disponible entre dos volúmenes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Soporte {
    /// Seguro que sí.
    Si,
    /// Seguro que no.
    No,
    /// Puede que sí (p. ej. XFS sin saber si tiene reflink): se intenta con el
    /// primer fichero y el motor recuerda el resultado por pareja de volúmenes.
    Probar,
}

/// Lo que un backend puede hacer entre un volumen de origen y uno de destino.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capacidades {
    /// Clonado CoW (mismo volumen y sistema de ficheros con reflink).
    pub clonar: Soporte,
    /// Copia en el núcleo.
    pub en_nucleo: Soporte,
    /// Lectura sin caché en el destino.
    pub sin_cache: Soporte,
    /// Conservar huecos de ficheros dispersos.
    pub huecos: Soporte,
}

/// Backend de E/S: recibe lotes y devuelve cuando todos han terminado.
///
/// Síncrono a propósito: un hilo del pool de copyza-core llama a
/// `copiar_lote` y bloquea. Un backend io_uring (Fase 2) haría lo mismo con su
/// anillo, sin que el motor necesite `async`. Los pequeños llegan en lotes de
/// hasta 32; los grandes, de uno en uno.
pub trait Backend: Send + Sync {
    /// Nombre corto para el nivel 3 de información («bloqueante», «io_uring»…).
    fn nombre(&self) -> &'static str;

    /// Capacidades entre dos volúmenes. Barato: sin E/S.
    fn capacidades(&self, origen: &InfoVolumen, destino: &InfoVolumen) -> Capacidades;

    // --- F8B: copia en el servidor (docs/diseno/fase8.md §8) ---
    /// Si la copia en el núcleo ([`Estrategia::EnNucleo`]) entre estos dos
    /// volúmenes la puede hacer el servidor de ficheros sin pasar los datos
    /// por la red: NFS 4.2 (`COPY`) y SMB 2/3 (`FSCTL_SRV_COPYCHUNK`). Por
    /// defecto, no. Barato: como mucho, una consulta que se recuerda.
    fn copia_en_servidor(&self, _origen: &InfoVolumen, _destino: &InfoVolumen) -> Soporte {
        Soporte::No
    }
    // --- fin F8B ---

    /// Copia cada trabajo del lote a su temporal (ver [`Trabajo`] y las reglas
    /// de [`Observador`]). Nunca devuelve error: cada resultado va a
    /// `obs.terminado`. Si un trabajo falla, borra su temporal.
    fn copiar_lote(&self, lote: &[Trabajo], buffers: &mut PoolDeBuffers, obs: &mut dyn Observador);

    /// Lee cada fichero del lote y entrega sus datos al observador.
    fn leer_lote(&self, lote: &[Lectura], buffers: &mut PoolDeBuffers, obs: &mut dyn Observador);
}

/// Backend por defecto: llamadas bloqueantes (std, rustix, windows-sys) en el
/// hilo que lo llama. Es el «pool» del spike de E/S, sin el pool: los hilos los
/// pone copyza-core.
///
/// `Estrategia::Flujo { directo: true }` se trata como `directo: false`: en el
/// spike, O_DIRECT en la escritura fue más lento y en Btrfs desactiva la
/// compresión (`docs/diseno/fase1.md` §2.4).
#[derive(Debug, Default)]
pub struct BackendBloqueante {
    _privado: (),
}

impl BackendBloqueante {
    /// Backend nuevo.
    pub fn nuevo() -> Self {
        Self::default()
    }
}

impl Backend for BackendBloqueante {
    fn nombre(&self) -> &'static str {
        "bloqueante"
    }

    fn capacidades(&self, origen: &InfoVolumen, destino: &InfoVolumen) -> Capacidades {
        let mismo = origen.id == destino.id;
        let clonar = if mismo {
            soporte_clonado(&destino.tipo)
        } else {
            Soporte::No
        };
        let en_nucleo = if mismo || cfg!(not(target_os = "linux")) {
            Soporte::Si
        } else {
            // copy_file_range entre sistemas de ficheros distintos da EXDEV
            // según el núcleo y el sistema de ficheros.
            Soporte::Probar
        };
        let huecos = match (soporte_huecos(&origen.tipo), soporte_huecos(&destino.tipo)) {
            (Soporte::No, _) | (_, Soporte::No) => Soporte::No,
            (Soporte::Si, Soporte::Si) => Soporte::Si,
            _ => Soporte::Probar,
        };
        Capacidades {
            clonar,
            en_nucleo,
            sin_cache: soporte_sin_cache(&destino.tipo),
            huecos,
        }
    }

    // --- F8B ---
    fn copia_en_servidor(&self, origen: &InfoVolumen, destino: &InfoVolumen) -> Soporte {
        copia_en_servidor(origen, destino)
    }
    // --- fin F8B ---

    fn copiar_lote(&self, lote: &[Trabajo], buffers: &mut PoolDeBuffers, obs: &mut dyn Observador) {
        for t in lote {
            match copiar_uno(t, buffers, obs) {
                Ok((hecho, metadatos)) => {
                    if let Some(informe) = metadatos {
                        obs.metadatos(t.id, informe);
                    }
                    obs.terminado(t.id, Ok(hecho));
                }
                Err(e) => {
                    // El temporal es de la tarea: cualquier fallo lo borra.
                    let _ = borrar_temporal(&t.destino);
                    obs.terminado(t.id, Err(e));
                }
            }
        }
    }

    fn leer_lote(&self, lote: &[Lectura], buffers: &mut PoolDeBuffers, obs: &mut dyn Observador) {
        for l in lote {
            let resultado = leer_uno(l, buffers, obs);
            obs.terminado(l.id, resultado);
        }
    }
}

fn soporte_clonado(tipo: &TipoSistemaFicheros) -> Soporte {
    match tipo {
        TipoSistemaFicheros::Btrfs | TipoSistemaFicheros::Bcachefs | TipoSistemaFicheros::Apfs => {
            Soporte::Si
        }
        // XFS sin reflink, ZFS sin block_cloning, ReFS fuera de Dev Drive,
        // NFS 4.2 y SMB según el servidor: se prueba con el primer fichero.
        TipoSistemaFicheros::Xfs
        | TipoSistemaFicheros::Zfs
        | TipoSistemaFicheros::Refs
        | TipoSistemaFicheros::Nfs
        | TipoSistemaFicheros::Smb
        | TipoSistemaFicheros::Otro(_) => Soporte::Probar,
        _ => Soporte::No,
    }
}

// --- F8B: copia en el servidor ---
/// Copia en el servidor entre dos volúmenes de red del mismo tipo:
///
/// - Linux: `copy_file_range` la pide al servidor en NFS 4.2 (`COPY`) y en
///   SMB 2/3 (`cifs`, `FSCTL_SRV_COPYCHUNK`). Con NFS de antes de 4.2 o
///   SMB 1 no hay: se mira la versión en las opciones del montaje.
/// - Windows: `CopyFile2` usa copychunk (y ODX) por su cuenta en SMB 2/3.
/// - macOS: `fcopyfile` en smbfs; si el servidor copia o no lo decide el
///   cliente de Apple (sin verificar: la CI no tiene SMB en macOS).
pub fn copia_en_servidor(origen: &InfoVolumen, destino: &InfoVolumen) -> Soporte {
    match (&origen.tipo, &destino.tipo) {
        (TipoSistemaFicheros::Nfs, TipoSistemaFicheros::Nfs)
        | (TipoSistemaFicheros::Smb, TipoSistemaFicheros::Smb) => {
            plataforma::copia_en_servidor(destino)
        }
        _ => Soporte::No,
    }
}
// --- fin F8B ---

fn soporte_huecos(tipo: &TipoSistemaFicheros) -> Soporte {
    match tipo {
        TipoSistemaFicheros::Fat32 | TipoSistemaFicheros::Exfat | TipoSistemaFicheros::Hfs => {
            Soporte::No
        }
        TipoSistemaFicheros::Btrfs
        | TipoSistemaFicheros::Xfs
        | TipoSistemaFicheros::Ext4
        | TipoSistemaFicheros::Zfs
        | TipoSistemaFicheros::Bcachefs
        | TipoSistemaFicheros::Tmpfs
        | TipoSistemaFicheros::Apfs
        | TipoSistemaFicheros::Ntfs
        | TipoSistemaFicheros::Refs => Soporte::Si,
        _ => Soporte::Probar,
    }
}

fn soporte_sin_cache(tipo: &TipoSistemaFicheros) -> Soporte {
    match tipo {
        TipoSistemaFicheros::Tmpfs => Soporte::No,
        // En macOS es mejor esfuerzo (F_NOCACHE + msync); en red y FUSE
        // depende del servidor.
        _ if cfg!(target_os = "macos") => Soporte::Probar,
        TipoSistemaFicheros::Fuse
        | TipoSistemaFicheros::Smb
        | TipoSistemaFicheros::Nfs
        | TipoSistemaFicheros::Otro(_) => Soporte::Probar,
        _ => Soporte::Si,
    }
}

/// Tamaño y fecha de modificación de un fichero abierto (`fstat`): si
/// cambian durante la copia, el origen cambió.
#[derive(Debug, PartialEq, Eq)]
struct Firma {
    tamano: u64,
    modificado: Option<SystemTime>,
}

impl Firma {
    fn de(fichero: &File, ruta: &Path) -> Result<Self, ErrorIo> {
        let m = fichero
            .metadata()
            .map_err(|e| ErrorIo::sistema(Operacion::Estado, ruta, e))?;
        Ok(Self::de_metadatos(&m))
    }

    fn de_metadatos(m: &std::fs::Metadata) -> Self {
        Self {
            tamano: m.len(),
            modificado: m.modified().ok(),
        }
    }
}

fn origen_cambiado(ruta: &Path) -> ErrorIo {
    ErrorIo::OrigenCambiado {
        ruta: ruta.to_path_buf(),
    }
}

/// Crea (o trunca) el temporal. Si existe y no se puede abrir para escribir
/// (resto de un corte con los permisos ya aplicados), se borra y se vuelve a
/// crear: el temporal es de la tarea. En Linux va por
/// `plataforma::crear_temporal` (`O_EXCL`, relativo a la carpeta).
#[cfg(not(target_os = "linux"))]
fn crear_temporal(ruta: &Path) -> io::Result<File> {
    plataforma::quitar_enlace(ruta)?;
    let abrir = || {
        plataforma::sin_seguir_enlaces(
            OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(true),
        )
        .open(ruta)
    };
    match abrir() {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            plataforma::borrar_fichero(ruta).map_err(|_| e)?;
            abrir()
        }
        r => r,
    }
}

/// Borra el temporal de un trabajo que falló (en Linux, `unlinkat` relativo
/// a su carpeta).
fn borrar_temporal(ruta: &Path) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        plataforma::borrar_temporal(ruta)
    }
    #[cfg(not(target_os = "linux"))]
    {
        plataforma::borrar_fichero(ruta)
    }
}

/// Resultado de una vía opcional (clonar o en el núcleo): `Ok(true)` si se
/// hizo, `Ok(false)` si el sistema no la admite y hay que degradar a flujo.
fn intentar(
    operacion: Operacion,
    destino: &Path,
    resultado: io::Result<()>,
) -> Result<bool, ErrorIo> {
    match resultado {
        Ok(()) => Ok(true),
        Err(e) => {
            let error = ErrorIo::sistema(operacion, destino, e);
            if error.clase() == ClaseError::NoSoportado {
                Ok(false)
            } else {
                Err(error)
            }
        }
    }
}

/// Linux: todo sobre descriptores (Fase 2, §3.3). El origen y el temporal
/// se abren relativos a su carpeta; el clonado, la copia en el núcleo, el
/// flujo, los metadatos y el `fsync` van sobre el temporal abierto. Por
/// fichero clonado: `openat`, `statx` y `flistxattr` del origen, `openat` del
/// temporal, `FICLONE`, `statx` final del origen, `futimens` y los dos
/// `close` (y `fchmod` solo si el temporal no pudo nacer ya con su modo).
#[cfg(target_os = "linux")]
fn copiar_uno(
    t: &Trabajo,
    buffers: &mut PoolDeBuffers,
    obs: &mut dyn Observador,
) -> Result<(Hecho, Option<crate::InformeMetadatos>), ErrorIo> {
    let origen = plataforma::abrir_origen(&t.origen)
        .map_err(|e| ErrorIo::sistema(Operacion::Abrir, &t.origen, e))?;
    let m = origen
        .metadata()
        .map_err(|e| ErrorIo::sistema(Operacion::Estado, &t.origen, e))?;
    let inicial = Firma::de_metadatos(&m);
    if inicial.tamano != t.tamano {
        return Err(origen_cambiado(&t.origen));
    }
    let plan = plataforma::planear_metadatos(&origen, &m, t.metadatos.as_ref());
    // El temporal nunca se escribe a través de un enlace (O_EXCL | O_NOFOLLOW).
    let (destino, modo_fiable) = plataforma::crear_temporal(&t.destino, plan.modo_creacion)
        .map_err(|e| ErrorIo::sistema(Operacion::Crear, &t.destino, e))?;
    let via = match t.estrategia {
        Estrategia::Clonar => intentar(
            Operacion::Clonar,
            &t.destino,
            plataforma::clonar_en(&origen, &destino),
        )?
        .then_some(Via::Clonado),
        Estrategia::EnNucleo => intentar(
            Operacion::CopiarEnNucleo,
            &t.destino,
            plataforma::copiar_en_nucleo_en(&origen, &destino, t.tamano),
        )?
        .then_some(Via::EnNucleo),
        Estrategia::Flujo { .. } => None,
    };
    let via = match via {
        Some(via) => via,
        None => {
            if !matches!(t.estrategia, Estrategia::Flujo { .. }) {
                // Degradado: lo que haya dejado la vía que falló se descarta.
                destino
                    .set_len(0)
                    .map_err(|e| ErrorIo::sistema(Operacion::Escribir, &t.destino, e))?;
            }
            copiar_en_flujo(&origen, &destino, t, buffers, obs)?;
            Via::Flujo
        }
    };
    if Firma::de(&origen, &t.origen)? != inicial {
        return Err(origen_cambiado(&t.origen));
    }
    let tamano_destino = match via {
        // No hemos visto los datos, pero al menos el tamaño tiene que cuadrar
        // (`copy_file_range` para si el origen encoge).
        Via::EnNucleo => {
            let tamano = destino
                .metadata()
                .map_err(|e| ErrorIo::sistema(Operacion::Estado, &t.destino, e))?
                .len();
            if tamano != t.tamano {
                return Err(origen_cambiado(&t.origen));
            }
            Some(tamano)
        }
        // FICLONE clona el fichero entero o nada, de una vez (bloquea los dos
        // ficheros), y aquí el temporal era nuevo y vacío (`O_EXCL`): queda
        // con el tamaño del origen en el momento del clonado, que es
        // `t.tamano` porque la firma del origen (tamaño y fecha) es la misma
        // antes y después. Así el motor no lo vuelve a mirar con un `statx`.
        Via::Clonado => Some(t.tamano),
        _ => None,
    };
    let metadatos =
        plataforma::aplicar_metadatos(plan, &origen, &m, &destino, &t.destino, modo_fiable);
    if t.sincronizar {
        destino
            .sync_all()
            .map_err(|e| ErrorIo::sistema(Operacion::Sincronizar, &t.destino, e))?;
    }
    Ok((
        Hecho {
            bytes: t.tamano,
            via,
            datos_entregados: via == Via::Flujo,
            sincronizado: t.sincronizar,
            tamano_destino,
        },
        metadatos,
    ))
}

/// macOS y Windows: clonar y copiar en el núcleo crean el destino por ruta
/// (`clonefile`, `CopyFile2`…), así que el temporal se crea solo si hace
/// falta el flujo. Los metadatos los aplica el motor después.
#[cfg(not(target_os = "linux"))]
fn copiar_uno(
    t: &Trabajo,
    buffers: &mut PoolDeBuffers,
    obs: &mut dyn Observador,
) -> Result<(Hecho, Option<crate::InformeMetadatos>), ErrorIo> {
    let origen =
        File::open(&t.origen).map_err(|e| ErrorIo::sistema(Operacion::Abrir, &t.origen, e))?;
    let inicial = Firma::de(&origen, &t.origen)?;
    if inicial.tamano != t.tamano {
        return Err(origen_cambiado(&t.origen));
    }
    // El temporal nunca se escribe a través de un enlace (todas las vías).
    plataforma::quitar_enlace(&t.destino)
        .map_err(|e| ErrorIo::sistema(Operacion::Crear, &t.destino, e))?;
    let via = match t.estrategia {
        Estrategia::Clonar => intentar(
            Operacion::Clonar,
            &t.destino,
            plataforma::clonar(&origen, &t.origen, &t.destino),
        )?
        .then_some(Via::Clonado),
        Estrategia::EnNucleo => intentar(
            Operacion::CopiarEnNucleo,
            &t.destino,
            plataforma::copiar_en_nucleo(&origen, &t.origen, &t.destino, t.tamano),
        )?
        .then_some(Via::EnNucleo),
        Estrategia::Flujo { .. } => None,
    };
    let (via, escrito) = match via {
        Some(via) => (via, None),
        None => {
            let destino = crear_temporal(&t.destino)
                .map_err(|e| ErrorIo::sistema(Operacion::Crear, &t.destino, e))?;
            copiar_en_flujo(&origen, &destino, t, buffers, obs)?;
            (Via::Flujo, Some(destino))
        }
    };
    if Firma::de(&origen, &t.origen)? != inicial {
        return Err(origen_cambiado(&t.origen));
    }
    let tamano_destino = if escrito.is_none() {
        // Clonado o en el núcleo: no hemos visto los datos, pero al menos el
        // tamaño tiene que cuadrar.
        let tamano = std::fs::metadata(&t.destino)
            .map_err(|e| ErrorIo::sistema(Operacion::Estado, &t.destino, e))?
            .len();
        if tamano != t.tamano {
            return Err(origen_cambiado(&t.origen));
        }
        Some(tamano)
    } else {
        None
    };
    if t.sincronizar {
        match &escrito {
            Some(destino) => destino.sync_all(),
            None => plataforma::sincronizar_ruta(&t.destino),
        }
        .map_err(|e| ErrorIo::sistema(Operacion::Sincronizar, &t.destino, e))?;
    }
    Ok((
        Hecho {
            bytes: t.tamano,
            via,
            datos_entregados: escrito.is_some(),
            sincronizado: t.sincronizar,
            tamano_destino,
        },
        None,
    ))
}

/// Lee un fichero entero y entrega los trozos. Sin caché, con buffers,
/// desplazamientos y longitudes alineados; el último trozo se pide alineado y
/// el sistema devuelve menos (el final del fichero).
fn leer_uno(
    l: &Lectura,
    buffers: &mut PoolDeBuffers,
    obs: &mut dyn Observador,
) -> Result<Hecho, ErrorIo> {
    let abrir = |sin_cache| {
        plataforma::abrir_lectura(&l.ruta, sin_cache)
            .map_err(|e| ErrorIo::sistema(Operacion::Abrir, &l.ruta, e))
    };
    let mut lectura = abrir(l.sin_cache)?;
    let inicial = Firma::de(&lectura.fichero, &l.ruta)?;
    if inicial.tamano != l.tamano {
        return Err(origen_cambiado(&l.ruta));
    }
    let r = leer_trozos(l, &mut lectura, buffers, obs, &abrir);
    r?;
    if Firma::de(&lectura.fichero, &l.ruta)? != inicial {
        return Err(origen_cambiado(&l.ruta));
    }
    Ok(Hecho {
        bytes: l.tamano,
        via: if lectura.sin_cache {
            Via::LecturaSinCache
        } else {
            Via::LecturaConCache
        },
        datos_entregados: true,
        sincronizado: false,
        tamano_destino: None,
    })
}
