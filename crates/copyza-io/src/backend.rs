// SPDX-License-Identifier: GPL-3.0-or-later

use std::fs::File;
#[cfg(not(target_os = "linux"))]
use std::fs::OpenOptions;
use std::io;
use std::path::Path;
use std::time::SystemTime;

use crate::plataforma;
use crate::{
    BufferAlineado, ClaseError, Control, ErrorIo, Estrategia, Hecho, IdTrabajo, InfoVolumen,
    Lectura, Observador, Operacion, PoolDeBuffers, TAMANO_BUFFER, TipoSistemaFicheros, Trabajo,
    Via,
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
    if via == Via::EnNucleo {
        // No hemos visto los datos, pero al menos el tamaño tiene que cuadrar
        // (`copy_file_range` para si el origen encoge). FICLONE clona el
        // fichero entero o nada, y el motor vuelve a mirar el tamaño del
        // temporal antes de renombrarlo.
        let tamano = destino
            .metadata()
            .map_err(|e| ErrorIo::sistema(Operacion::Estado, &t.destino, e))?
            .len();
        if tamano != t.tamano {
            return Err(origen_cambiado(&t.origen));
        }
    }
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
    if escrito.is_none() {
        // Clonado o en el núcleo: no hemos visto los datos, pero al menos el
        // tamaño tiene que cuadrar.
        let tamano = std::fs::metadata(&t.destino)
            .map_err(|e| ErrorIo::sistema(Operacion::Estado, &t.destino, e))?
            .len();
        if tamano != t.tamano {
            return Err(origen_cambiado(&t.origen));
        }
    }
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
        },
        None,
    ))
}

/// Flujo propio: lee cada trozo, se lo da al observador y lo escribe. Con
/// huecos, solo lee y escribe las regiones con datos y avisa de los huecos.
fn copiar_en_flujo(
    origen: &File,
    destino: &File,
    t: &Trabajo,
    buffers: &mut PoolDeBuffers,
    obs: &mut dyn Observador,
) -> Result<(), ErrorIo> {
    plataforma::preparar_origen(origen);
    let regiones = if t.conservar_huecos {
        plataforma::regiones_datos(origen, t.tamano)
            .map_err(|e| ErrorIo::sistema(Operacion::Leer, &t.origen, e))?
    } else {
        None
    };
    let reservar =
        |r: io::Result<()>| r.map_err(|e| ErrorIo::sistema(Operacion::Reservar, &t.destino, e));
    match &regiones {
        Some(_) => {
            // Si no se puede marcar como disperso, los huecos quedan como
            // ceros reservados: el contenido es el mismo.
            let _ = plataforma::marcar_disperso(destino);
            reservar(destino.set_len(t.tamano))?;
        }
        None => reservar(plataforma::reservar(destino, t.tamano))?,
    }
    let regiones = regiones.unwrap_or_else(|| vec![(0, t.tamano)]);
    let mut buffer = buffers.tomar();
    if buffer.is_empty() {
        buffer = BufferAlineado::nuevo(TAMANO_BUFFER, buffers.alineacion());
    }
    let r = copiar_regiones(origen, destino, t, &regiones, &mut buffer, obs);
    buffers.devolver(buffer);
    r
}

fn copiar_regiones(
    origen: &File,
    destino: &File,
    t: &Trabajo,
    regiones: &[(u64, u64)],
    buffer: &mut BufferAlineado,
    obs: &mut dyn Observador,
) -> Result<(), ErrorIo> {
    let buffer = buffer.como_slice_mut();
    let mut pos = 0u64;
    for &(inicio, longitud) in regiones {
        if inicio > pos {
            avisar_hueco(obs, t.id, pos, inicio - pos)?;
        }
        let fin = inicio + longitud;
        let mut desplazamiento = inicio;
        while desplazamiento < fin {
            let pedir =
                usize::try_from(fin - desplazamiento).map_or(buffer.len(), |r| r.min(buffer.len()));
            let n = plataforma::leer_en(origen, &mut buffer[..pedir], desplazamiento)
                .map_err(|e| ErrorIo::sistema(Operacion::Leer, &t.origen, e))?;
            if n == 0 {
                // El origen encogió.
                return Err(origen_cambiado(&t.origen));
            }
            let datos = &buffer[..n];
            if obs.trozo(t.id, desplazamiento, datos) == Control::Cancelar {
                return Err(ErrorIo::Cancelado);
            }
            plataforma::escribir_en(destino, datos, desplazamiento)
                .map_err(|e| ErrorIo::sistema(Operacion::Escribir, &t.destino, e))?;
            desplazamiento += n as u64;
        }
        pos = fin;
    }
    if pos < t.tamano {
        avisar_hueco(obs, t.id, pos, t.tamano - pos)?;
    }
    Ok(())
}

fn avisar_hueco(
    obs: &mut dyn Observador,
    id: IdTrabajo,
    desplazamiento: u64,
    longitud: u64,
) -> Result<(), ErrorIo> {
    match obs.hueco(id, desplazamiento, longitud) {
        Control::Seguir => Ok(()),
        Control::Cancelar => Err(ErrorIo::Cancelado),
    }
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
    let mut buffer = buffer_para(buffers, lectura.alineacion);
    let r = leer_trozos(l, &mut lectura, &mut buffer, obs, &abrir);
    buffers.devolver(buffer);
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
    })
}

/// Un buffer del pool si cumple la alineación; si no, uno propio.
fn buffer_para(buffers: &mut PoolDeBuffers, alineacion: usize) -> BufferAlineado {
    let alineacion = alineacion.max(1);
    let valido = buffers.alineacion() >= alineacion
        && buffers.alineacion().is_multiple_of(alineacion)
        && buffers.tamano() >= alineacion
        && buffers.tamano().is_multiple_of(alineacion);
    if valido {
        buffers.tomar()
    } else {
        BufferAlineado::nuevo(TAMANO_BUFFER.next_multiple_of(alineacion), alineacion)
    }
}

fn leer_trozos(
    l: &Lectura,
    lectura: &mut plataforma::LecturaAbierta,
    buffer: &mut BufferAlineado,
    obs: &mut dyn Observador,
    abrir: &dyn Fn(bool) -> Result<plataforma::LecturaAbierta, ErrorIo>,
) -> Result<(), ErrorIo> {
    let buffer = buffer.como_slice_mut();
    let mut desplazamiento = 0u64;
    while desplazamiento < l.tamano {
        let resto = l.tamano - desplazamiento;
        let alineacion = lectura.alineacion.max(1) as u64;
        let pedir = usize::try_from(resto.next_multiple_of(alineacion))
            .map_or(buffer.len(), |p| p.min(buffer.len()));
        let n = match plataforma::leer_en(&lectura.fichero, &mut buffer[..pedir], desplazamiento) {
            Ok(n) => n,
            // Algunos FUSE aceptan O_DIRECT al abrir y lo rechazan al leer:
            // se vuelve a abrir con caché (tras intentar expulsarla).
            Err(e)
                if lectura.sin_cache
                    && desplazamiento == 0
                    && plataforma::es_rechazo_sin_cache(&e) =>
            {
                *lectura = abrir(false)?;
                plataforma::expulsar_cache(&lectura.fichero);
                continue;
            }
            Err(e) => return Err(ErrorIo::sistema(Operacion::Leer, &l.ruta, e)),
        };
        if n == 0 || n as u64 > resto {
            // Encogió o creció mientras se leía.
            return Err(origen_cambiado(&l.ruta));
        }
        if obs.trozo(l.id, desplazamiento, &buffer[..n]) == Control::Cancelar {
            return Err(ErrorIo::Cancelado);
        }
        desplazamiento += n as u64;
    }
    Ok(())
}
