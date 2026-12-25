// SPDX-License-Identifier: GPL-3.0-or-later

//! Ayudas para los tests de integridad (feature `pruebas`). No entra en el
//! binario publicado.
//!
//! - [`SistemaStd`] y [`BackendStd`]: implementaciones mínimas con `std::fs`
//!   para probar el motor sin depender de copyza-io. El backend cuenta los
//!   bytes leídos por ruta y los ficheros escritos.
//! - [`SistemaConFallos`] y [`BackendConFallos`]: envuelven otra
//!   implementación y devuelven el error pedido (ENOSPC, EIO, EACCES…),
//!   corrompen un byte o entran en pánico en la operación n-ésima o en las
//!   rutas que casen con un patrón ([`Regla`]).
//! - [`PuntoDeFallo`]: puntos del ciclo de vida donde el motor puede abortar el
//!   proceso (`SIGKILL` a sí mismo, como un `kill -9`) si la variable de
//!   entorno [`VARIABLE_PUNTO_DE_FALLO`] lo pide ([`punto_de_fallo`]), o entrar
//!   en pánico si se configuró en el motor con
//!   [`crate::Motor::con_punto_de_fallo`] (corte simulado sin procesos).

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use copyza_io::{
    Backend, Capacidades, EntradaCarpeta, ErrorIo, EstadoEntrada, Hecho, IdTrabajo, IdVolumen,
    InfoVolumen, InformeMetadatos, Lectura, Observador, OpcionesMetadatos, Operacion,
    ParteMetadatos, PoolDeBuffers, Reemplazo, ReglasNombres, SincronizacionVolumen,
    SistemaFicheros, Soporte, TipoEntrada, TipoSistemaFicheros, Trabajo, Via,
};
use serde::{Deserialize, Serialize};

use crate::util::bloquear;

/// Variable de entorno: `COPYZA_PUNTO_DE_FALLO=<punto>:<n>` aborta el proceso
/// la n-ésima vez (desde 1) que se pasa por `<punto>` (nombre en snake_case).
pub const VARIABLE_PUNTO_DE_FALLO: &str = "COPYZA_PUNTO_DE_FALLO";

/// Puntos del ciclo de vida de un fichero y del diario donde simular un corte.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum PuntoDeFallo {
    /// Temporal creado, a medio escribir (en el primer trozo que entrega el
    /// backend).
    MitadDeEscritura,
    /// Datos escritos, antes del `fsync`. El `fsync` lo hace el backend dentro
    /// de `copiar_lote`, así que el motor solo puede cortar justo después de
    /// que vuelva: el temporal está completo pero sin verificar ni renombrar.
    /// Con sincronización agrupada, el temporal no está sincronizado.
    AntesDeSincronizar,
    /// Sincronización agrupada: grupo de temporales completos, antes de
    /// sincronizarlo (`syncfs`).
    AntesDeSincronizarGrupo,
    /// Sincronización agrupada: grupo sincronizado, antes de verificarlo y
    /// renombrarlo.
    TrasSincronizarGrupo,
    /// Tras verificar, antes de los metadatos y el renombrado.
    AntesDeRenombrar,
    /// Renombrado, antes del `fsync` de la carpeta.
    TrasRenombrar,
    /// Carpeta sincronizada, antes de confirmar el diario.
    AntesDeConfirmarDiario,
    /// Diario confirmado, antes de borrar el origen (mover).
    AntesDeBorrarOrigen,
    /// Origen borrado, antes de anotarlo.
    TrasBorrarOrigen,
}

impl PuntoDeFallo {
    /// Todos los puntos, en orden del ciclo de vida.
    pub const TODOS: [Self; 9] = [
        Self::MitadDeEscritura,
        Self::AntesDeSincronizar,
        Self::AntesDeSincronizarGrupo,
        Self::TrasSincronizarGrupo,
        Self::AntesDeRenombrar,
        Self::TrasRenombrar,
        Self::AntesDeConfirmarDiario,
        Self::AntesDeBorrarOrigen,
        Self::TrasBorrarOrigen,
    ];

    /// Nombre en snake_case (el de la variable de entorno).
    pub fn nombre(self) -> &'static str {
        match self {
            Self::MitadDeEscritura => "mitad_de_escritura",
            Self::AntesDeSincronizar => "antes_de_sincronizar",
            Self::AntesDeSincronizarGrupo => "antes_de_sincronizar_grupo",
            Self::TrasSincronizarGrupo => "tras_sincronizar_grupo",
            Self::AntesDeRenombrar => "antes_de_renombrar",
            Self::TrasRenombrar => "tras_renombrar",
            Self::AntesDeConfirmarDiario => "antes_de_confirmar_diario",
            Self::AntesDeBorrarOrigen => "antes_de_borrar_origen",
            Self::TrasBorrarOrigen => "tras_borrar_origen",
        }
    }
}

/// Corta el proceso en seco (ver [`copyza_io::terminar_en_seco`]) si [`VARIABLE_PUNTO_DE_FALLO`] pide este punto y es la
/// n-ésima vez que se pasa por él. Sin la variable no hace nada.
pub fn punto_de_fallo(punto: PuntoDeFallo) {
    static CONFIG: OnceLock<Option<(String, u64)>> = OnceLock::new();
    static CUENTA: AtomicU64 = AtomicU64::new(0);
    let config = CONFIG.get_or_init(|| {
        let v = std::env::var(VARIABLE_PUNTO_DE_FALLO).ok()?;
        let (nombre, n) = v.split_once(':').unwrap_or((v.as_str(), "1"));
        Some((nombre.to_owned(), n.parse().ok()?))
    });
    if let Some((nombre, n)) = config
        && nombre == punto.nombre()
        && CUENTA.fetch_add(1, Ordering::SeqCst) + 1 == *n
    {
        copyza_io::terminar_en_seco();
    }
}

/// Punto de fallo de un motor concreto: entra en pánico (no aborta) la
/// n-ésima vez que se pasa por él. El motor trata el pánico como un corte:
/// para todo lo que puede, no limpia nada y no toca el diario.
#[derive(Debug)]
pub struct PuntosDeFallo {
    punto: PuntoDeFallo,
    n: u64,
    cuenta: AtomicU64,
}

impl PuntosDeFallo {
    /// Pánico la n-ésima vez (desde 1) que se pase por `punto`.
    pub fn nuevo(punto: PuntoDeFallo, n: u64) -> Self {
        Self {
            punto,
            n,
            cuenta: AtomicU64::new(0),
        }
    }

    /// Cuántas veces se pasó por el punto.
    pub fn pasadas(&self) -> u64 {
        self.cuenta.load(Ordering::SeqCst)
    }

    pub(crate) fn comprobar(&self, punto: PuntoDeFallo) {
        if punto == self.punto && self.cuenta.fetch_add(1, Ordering::SeqCst) + 1 == self.n {
            panic!("corte simulado en {}", punto.nombre());
        }
    }
}

fn io_err(op: Operacion, ruta: &Path) -> impl FnOnce(io::Error) -> ErrorIo + '_ {
    move |e| ErrorIo::sistema(op, ruta, e)
}

fn estado_de(m: &fs::Metadata) -> EstadoEntrada {
    let tipo = if m.file_type().is_symlink() {
        TipoEntrada::Enlace
    } else if m.is_dir() {
        TipoEntrada::Carpeta
    } else if m.is_file() {
        TipoEntrada::Fichero
    } else {
        TipoEntrada::Especial
    };
    #[cfg(unix)]
    let (volumen, id, disperso) = {
        use std::os::unix::fs::MetadataExt;
        (
            m.dev(),
            u128::from(m.ino()),
            m.blocks().saturating_mul(512) < m.len(),
        )
    };
    #[cfg(not(unix))]
    let (volumen, id, disperso) = (0u64, 0u128, false);
    EstadoEntrada {
        tipo,
        tamano: if tipo == TipoEntrada::Fichero {
            m.len()
        } else {
            0
        },
        modificado: m.modified().ok(),
        volumen: IdVolumen(volumen),
        id_fichero: id,
        disperso_probable: disperso,
        solo_lectura: m.permissions().readonly(),
    }
}

/// Sistema de ficheros mínimo con `std::fs`. Los volúmenes se pueden
/// sustituir por prefijo de ruta ([`SistemaStd::con_volumen`]) para simular
/// FAT32, destinos sin mayúsculas o volúmenes distintos.
///
/// Sincronización agrupada: por defecto dice tener sincronización de volumen
/// completa ([`SincronizacionVolumen::Completa`]) pero
/// [`SistemaFicheros::sincronizar_volumen`] no hace nada (std no tiene
/// `syncfs`): basta para los cortes de estos tests, que son pánicos dentro
/// del proceso y dejan la caché del sistema como está. Se puede elegir otro
/// modo con [`SistemaStd::con_sincronizacion`].
#[derive(Debug, Default)]
pub struct SistemaStd {
    volumenes: Vec<(PathBuf, InfoVolumen)>,
    sincronizacion: Option<SincronizacionVolumen>,
    /// Discos físicos simulados por prefijo (colas por disco, paquete D).
    discos: Vec<(PathBuf, Vec<copyza_io::DiscoFisico>)>,
    /// Orden físico (paquete F): de dónde sale la posición de cada fichero.
    posiciones: Option<fn(&Path) -> Option<u64>>,
}

impl SistemaStd {
    /// Sistema sin volúmenes simulados.
    pub fn nuevo() -> Self {
        Self::default()
    }

    /// Las rutas bajo `prefijo` están en el volumen `info` (también para el
    /// `volumen` de [`SistemaFicheros::estado`]).
    pub fn con_volumen(mut self, prefijo: impl Into<PathBuf>, info: InfoVolumen) -> Self {
        self.volumenes.push((prefijo.into(), info));
        self
    }

    /// Las rutas bajo `prefijo` están en estos discos físicos
    /// ([`SistemaFicheros::discos`]; ver [`disco_simulado`]). Sin esto, no
    /// hay discos (el motor los da por desconocidos).
    pub fn con_discos(
        mut self,
        prefijo: impl Into<PathBuf>,
        discos: Vec<copyza_io::DiscoFisico>,
    ) -> Self {
        self.discos.push((prefijo.into(), discos));
        self
    }

    /// Orden físico (paquete F): [`SistemaFicheros::posicion_fisica`]
    /// responde con `posicion`. Sin esto no hay posiciones (`None`, como en
    /// tmpfs), para que los tests no dependan del disco de la máquina.
    pub fn con_posiciones(mut self, posicion: fn(&Path) -> Option<u64>) -> Self {
        self.posiciones = Some(posicion);
        self
    }

    /// Orden físico con las posiciones de verdad del disco
    /// ([`copyza_io::posicion_fisica`]).
    pub fn con_posiciones_reales(self) -> Self {
        self.con_posiciones(|ruta| {
            File::open(ruta)
                .ok()
                .and_then(|f| copyza_io::posicion_fisica(&f))
        })
    }

    /// Qué responde a [`SistemaFicheros::sincronizacion_volumen`].
    pub fn con_sincronizacion(mut self, modo: SincronizacionVolumen) -> Self {
        self.sincronizacion = Some(modo);
        self
    }

    /// Volumen genérico (POSIX, sin límites) con el identificador dado.
    pub fn volumen_generico(id: u64) -> InfoVolumen {
        let tipo = TipoSistemaFicheros::Otro("std".to_owned());
        InfoVolumen {
            id: IdVolumen(id),
            reglas: ReglasNombres::para(&tipo),
            tipo,
            libre: u64::MAX / 4,
            total: u64::MAX / 4,
            max_fichero: None,
            alineacion_directa: 4096,
            solo_lectura: false,
        }
    }

    fn simulado(&self, ruta: &Path) -> Option<&InfoVolumen> {
        self.volumenes
            .iter()
            .filter(|(p, _)| ruta.starts_with(p))
            .max_by_key(|(p, _)| p.components().count())
            .map(|(_, i)| i)
    }
}

impl SistemaFicheros for SistemaStd {
    fn estado(&self, ruta: &Path) -> Result<EstadoEntrada, ErrorIo> {
        let m = fs::symlink_metadata(ruta).map_err(io_err(Operacion::Estado, ruta))?;
        let mut e = estado_de(&m);
        if let Some(v) = self.simulado(ruta) {
            e.volumen = v.id;
        }
        Ok(e)
    }

    fn listar(&self, carpeta: &Path) -> Result<Vec<EntradaCarpeta>, ErrorIo> {
        let mut v = Vec::new();
        for e in fs::read_dir(carpeta).map_err(io_err(Operacion::Listar, carpeta))? {
            let e = e.map_err(io_err(Operacion::Listar, carpeta))?;
            let ruta = e.path();
            v.push(EntradaCarpeta {
                nombre: e.file_name(),
                estado: self.estado(&ruta)?,
            });
        }
        Ok(v)
    }

    fn volumen(&self, ruta: &Path) -> Result<InfoVolumen, ErrorIo> {
        let m = fs::metadata(ruta).map_err(io_err(Operacion::Volumen, ruta))?;
        if let Some(v) = self.simulado(ruta) {
            return Ok(v.clone());
        }
        Ok(Self::volumen_generico(estado_de(&m).volumen.0))
    }

    fn crear_carpeta(&self, ruta: &Path) -> Result<(), ErrorIo> {
        match fs::create_dir(ruta) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                match fs::symlink_metadata(ruta) {
                    Ok(m) if m.is_dir() => Ok(()),
                    _ => Err(ErrorIo::sistema(Operacion::CrearCarpeta, ruta, e)),
                }
            }
            Err(e) => Err(ErrorIo::sistema(Operacion::CrearCarpeta, ruta, e)),
        }
    }

    fn leer_enlace(&self, ruta: &Path) -> Result<PathBuf, ErrorIo> {
        fs::read_link(ruta).map_err(io_err(Operacion::Enlace, ruta))
    }

    fn crear_enlace(&self, objetivo: &Path, ruta: &Path, es_carpeta: bool) -> Result<(), ErrorIo> {
        #[cfg(unix)]
        let r = {
            let _ = es_carpeta;
            std::os::unix::fs::symlink(objetivo, ruta)
        };
        #[cfg(windows)]
        let r = if es_carpeta {
            std::os::windows::fs::symlink_dir(objetivo, ruta)
        } else {
            std::os::windows::fs::symlink_file(objetivo, ruta)
        };
        #[cfg(not(any(unix, windows)))]
        let r = {
            let _ = (objetivo, es_carpeta);
            Err(io::Error::from(io::ErrorKind::Unsupported))
        };
        r.map_err(io_err(Operacion::Enlace, ruta))
    }

    fn renombrar(&self, de: &Path, a: &Path, reemplazo: Reemplazo) -> Result<(), ErrorIo> {
        match reemplazo {
            Reemplazo::Si => fs::rename(de, a).map_err(io_err(Operacion::Renombrar, a)),
            // Sin reemplazar y sin carreras: `link` falla con EEXIST si el
            // destino existe; luego se quita el nombre viejo. Con carpetas
            // (sin enlaces duros) se comprueba antes, con una carrera que en
            // un doble de prueba no importa.
            Reemplazo::No => {
                let es_carpeta = fs::symlink_metadata(de).is_ok_and(|m| m.is_dir());
                if !es_carpeta {
                    match fs::hard_link(de, a) {
                        Ok(()) => {
                            return fs::remove_file(de).map_err(io_err(Operacion::Renombrar, de));
                        }
                        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                            return Err(ErrorIo::sistema(Operacion::Renombrar, a, e));
                        }
                        Err(_) => {}
                    }
                }
                if fs::symlink_metadata(a).is_ok() {
                    return Err(ErrorIo::sistema(
                        Operacion::Renombrar,
                        a,
                        io::Error::from(io::ErrorKind::AlreadyExists),
                    ));
                }
                fs::rename(de, a).map_err(io_err(Operacion::Renombrar, a))
            }
        }
    }

    fn borrar_fichero(&self, ruta: &Path) -> Result<(), ErrorIo> {
        fs::remove_file(ruta).map_err(io_err(Operacion::Borrar, ruta))
    }

    fn borrar_carpeta_vacia(&self, ruta: &Path) -> Result<(), ErrorIo> {
        fs::remove_dir(ruta).map_err(io_err(Operacion::Borrar, ruta))
    }

    fn sincronizar_carpeta(&self, carpeta: &Path) -> Result<(), ErrorIo> {
        #[cfg(unix)]
        {
            File::open(carpeta)
                .and_then(|f| f.sync_all())
                .map_err(io_err(Operacion::Sincronizar, carpeta))
        }
        #[cfg(not(unix))]
        {
            let _ = carpeta;
            Ok(())
        }
    }

    fn copiar_metadatos(
        &self,
        origen: &Path,
        destino: &Path,
        opciones: &OpcionesMetadatos,
    ) -> Result<InformeMetadatos, ErrorIo> {
        let m = fs::symlink_metadata(origen).map_err(io_err(Operacion::Metadatos, origen))?;
        let mut informe = InformeMetadatos::default();
        if m.file_type().is_symlink() {
            // std no puede fijar fechas de un enlace sin seguirlo.
            return Ok(informe);
        }
        if opciones.permisos
            && let Err(e) = fs::set_permissions(destino, m.permissions())
        {
            informe.fallos.push((
                ParteMetadatos::Permisos,
                ErrorIo::sistema(Operacion::Metadatos, destino, e),
            ));
        }
        if opciones.fechas {
            let mut tiempos = fs::FileTimes::new();
            if let Ok(t) = m.modified() {
                tiempos = tiempos.set_modified(t);
            }
            if let Ok(t) = m.accessed() {
                tiempos = tiempos.set_accessed(t);
            }
            let r = abrir_para_fechas(destino).and_then(|f| f.set_times(tiempos));
            if let Err(e) = r {
                informe.fallos.push((
                    ParteMetadatos::Fechas,
                    ErrorIo::sistema(Operacion::Metadatos, destino, e),
                ));
            }
        }
        Ok(informe)
    }

    fn discos(&self, ruta: &Path) -> Result<Vec<copyza_io::DiscoFisico>, ErrorIo> {
        Ok(self
            .discos
            .iter()
            .filter(|(p, _)| ruta.starts_with(p))
            .max_by_key(|(p, _)| p.components().count())
            .map(|(_, d)| d.clone())
            .unwrap_or_default())
    }

    // ---- Sincronización agrupada (Fase 2, paquete A) ----

    fn sincronizacion_volumen(&self, _ruta: &Path) -> SincronizacionVolumen {
        self.sincronizacion
            .unwrap_or(SincronizacionVolumen::Completa)
    }

    fn sincronizar_volumen(&self, ruta: &Path) -> Result<(), ErrorIo> {
        fs::symlink_metadata(ruta)
            .map(|_| ())
            .map_err(io_err(Operacion::Sincronizar, ruta))
    }

    fn sincronizar_fichero(&self, ruta: &Path) -> Result<(), ErrorIo> {
        OpenOptions::new()
            .write(true)
            .open(ruta)
            .and_then(|f| f.sync_data())
            .map_err(io_err(Operacion::Sincronizar, ruta))
    }

    // ---- Orden físico de lectura (Fase 2, paquete F) ----

    fn posicion_fisica(&self, ruta: &Path) -> Option<u64> {
        self.posiciones.and_then(|f| f(ruta))
    }
}

/// Abre un fichero o una carpeta para cambiarle las fechas.
///
/// En Unix basta un descriptor de lectura (`futimens` solo pide ser dueño),
/// también para carpetas. En Windows, `SetFileInformationByHandle` exige
/// `FILE_WRITE_ATTRIBUTES` (con un manejador de solo lectura da «Access is
/// denied») y una carpeta solo se abre con `FILE_FLAG_BACKUP_SEMANTICS`.
fn abrir_para_fechas(ruta: &Path) -> io::Result<File> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        OpenOptions::new()
            .access_mode(FILE_WRITE_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(ruta)
    }
    #[cfg(not(windows))]
    {
        File::open(ruta)
    }
}

/// Backend mínimo con `std::fs`: siempre flujo (degrada clonar y núcleo a
/// flujo y lo dice en `via`) y lectura con caché. Cuenta lo que lee y escribe.
#[derive(Debug)]
pub struct BackendStd {
    capacidades: Capacidades,
    lecturas: Mutex<HashMap<PathBuf, u64>>,
    escrituras: AtomicU64,
}

impl Default for BackendStd {
    fn default() -> Self {
        Self {
            capacidades: Capacidades {
                clonar: Soporte::No,
                en_nucleo: Soporte::No,
                sin_cache: Soporte::No,
                huecos: Soporte::No,
            },
            lecturas: Mutex::new(HashMap::new()),
            escrituras: AtomicU64::new(0),
        }
    }
}

impl BackendStd {
    /// Backend sin clonado ni copia en el núcleo.
    pub fn nuevo() -> Self {
        Self::default()
    }

    /// Mismo backend, pero anunciando estas capacidades (para probar la
    /// elección de estrategia y la degradación).
    pub fn con_capacidades(mut self, c: Capacidades) -> Self {
        self.capacidades = c;
        self
    }

    /// Bytes leídos de `ruta` (en copias y lecturas).
    pub fn bytes_leidos(&self, ruta: &Path) -> u64 {
        bloquear(&self.lecturas).get(ruta).copied().unwrap_or(0)
    }

    /// Bytes leídos de todas las rutas bajo `prefijo`.
    pub fn bytes_leidos_bajo(&self, prefijo: &Path) -> u64 {
        bloquear(&self.lecturas)
            .iter()
            .filter(|(p, _)| p.starts_with(prefijo))
            .map(|(_, n)| n)
            .sum()
    }

    /// Ficheros temporales escritos hasta ahora.
    pub fn escrituras(&self) -> u64 {
        self.escrituras.load(Ordering::SeqCst)
    }

    fn contar(&self, ruta: &Path, n: usize) {
        *bloquear(&self.lecturas)
            .entry(ruta.to_path_buf())
            .or_insert(0) += n as u64;
    }

    fn copiar_uno(
        &self,
        t: &Trabajo,
        buf: &mut [u8],
        obs: &mut dyn Observador,
    ) -> Result<Hecho, ErrorIo> {
        let mut f = File::open(&t.origen).map_err(io_err(Operacion::Abrir, &t.origen))?;
        let m0 = f.metadata().map_err(io_err(Operacion::Estado, &t.origen))?;
        if m0.len() != t.tamano {
            return Err(ErrorIo::OrigenCambiado {
                ruta: t.origen.clone(),
            });
        }
        let mut d = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&t.destino)
            .map_err(io_err(Operacion::Crear, &t.destino))?;
        self.escrituras.fetch_add(1, Ordering::SeqCst);
        let mut desp = 0u64;
        loop {
            let n = match f.read(buf) {
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(ErrorIo::sistema(Operacion::Leer, &t.origen, e)),
            };
            if n == 0 {
                break;
            }
            self.contar(&t.origen, n);
            let datos = &buf[..n];
            if obs.trozo(t.id, desp, datos) == copyza_io::Control::Cancelar {
                return Err(ErrorIo::Cancelado);
            }
            let antes = std::time::Instant::now();
            d.write_all(datos)
                .map_err(io_err(Operacion::Escribir, &t.destino))?;
            obs.escrito(t.id, antes.elapsed());
            desp += n as u64;
        }
        let m1 = f.metadata().map_err(io_err(Operacion::Estado, &t.origen))?;
        if m1.len() != m0.len() || desp != t.tamano || m1.modified().ok() != m0.modified().ok() {
            return Err(ErrorIo::OrigenCambiado {
                ruta: t.origen.clone(),
            });
        }
        if t.sincronizar {
            d.sync_all()
                .map_err(io_err(Operacion::Sincronizar, &t.destino))?;
        }
        Ok(Hecho {
            bytes: desp,
            via: Via::Flujo,
            datos_entregados: true,
            sincronizado: t.sincronizar,
            tamano_destino: None,
        })
    }

    fn leer_uno(
        &self,
        l: &Lectura,
        buf: &mut [u8],
        obs: &mut dyn Observador,
    ) -> Result<Hecho, ErrorIo> {
        let mut f = File::open(&l.ruta).map_err(io_err(Operacion::Abrir, &l.ruta))?;
        let m = f.metadata().map_err(io_err(Operacion::Estado, &l.ruta))?;
        if m.len() != l.tamano {
            return Err(ErrorIo::OrigenCambiado {
                ruta: l.ruta.clone(),
            });
        }
        let mut desp = 0u64;
        loop {
            let n = match f.read(buf) {
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(ErrorIo::sistema(Operacion::Leer, &l.ruta, e)),
            };
            if n == 0 {
                break;
            }
            self.contar(&l.ruta, n);
            if obs.trozo(l.id, desp, &buf[..n]) == copyza_io::Control::Cancelar {
                return Err(ErrorIo::Cancelado);
            }
            desp += n as u64;
        }
        if desp != l.tamano {
            return Err(ErrorIo::OrigenCambiado {
                ruta: l.ruta.clone(),
            });
        }
        Ok(Hecho {
            bytes: desp,
            via: Via::LecturaConCache,
            datos_entregados: true,
            sincronizado: false,
            tamano_destino: None,
        })
    }
}

impl Backend for BackendStd {
    fn nombre(&self) -> &'static str {
        "std"
    }

    fn capacidades(&self, _origen: &InfoVolumen, _destino: &InfoVolumen) -> Capacidades {
        self.capacidades
    }

    fn copiar_lote(&self, lote: &[Trabajo], buffers: &mut PoolDeBuffers, obs: &mut dyn Observador) {
        let mut buf = buffers.tomar();
        for t in lote {
            let r = self.copiar_uno(t, buf.como_slice_mut(), obs);
            if r.is_err() {
                // Contrato: si un trabajo falla, el backend borra su temporal.
                let _ = fs::remove_file(&t.destino);
            }
            obs.terminado(t.id, r);
        }
        buffers.devolver(buf);
    }

    fn leer_lote(&self, lote: &[Lectura], buffers: &mut PoolDeBuffers, obs: &mut dyn Observador) {
        let mut buf = buffers.tomar();
        for l in lote {
            let r = self.leer_uno(l, buf.como_slice_mut(), obs);
            obs.terminado(l.id, r);
        }
        buffers.devolver(buf);
    }
}

/// Operación en la que inyectar un fallo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum OpFallo {
    /// `Backend::copiar_lote` (por trabajo; la ruta es el origen).
    Copiar,
    /// `Backend::leer_lote` (por lectura).
    Leer,
    /// `SistemaFicheros::estado`.
    Estado,
    /// `SistemaFicheros::listar`.
    Listar,
    /// `SistemaFicheros::renombrar` (la ruta es el destino).
    Renombrar,
    /// `SistemaFicheros::borrar_fichero`.
    BorrarFichero,
    /// `SistemaFicheros::sincronizar_carpeta`.
    SincronizarCarpeta,
    /// `SistemaFicheros::sincronizar_volumen`.
    SincronizarVolumen,
    /// `SistemaFicheros::sincronizar_fichero`.
    SincronizarFichero,
    /// `SistemaFicheros::crear_carpeta`.
    CrearCarpeta,
    /// `SistemaFicheros::copiar_metadatos` (la ruta es el destino).
    Metadatos,
}

/// Qué hace un fallo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Efecto {
    /// Devuelve un `ErrorIo::Sistema` de esta clase.
    Error(io::ErrorKind),
    /// Solo en [`OpFallo::Copiar`]: copia bien y luego invierte el primer
    /// byte del temporal (un disco que corrompe al escribir).
    Corromper,
    /// Entra en pánico (corte simulado).
    Panico,
    /// Espera este tiempo y sigue sin fallar (un disco o un listado lentos;
    /// Fase 3, «qué limita la copia»).
    Esperar(std::time::Duration),
}

/// Una regla de inyección de fallos.
#[derive(Debug, Clone)]
pub struct Regla {
    op: OpFallo,
    efecto: Efecto,
    patron: Option<String>,
    desde: u64,
    veces: Option<u64>,
    vistas: u64,
    disparos: u64,
}

impl Regla {
    /// Falla en todas las operaciones `op`.
    pub fn nueva(op: OpFallo, efecto: Efecto) -> Self {
        Self {
            op,
            efecto,
            patron: None,
            desde: 1,
            veces: None,
            vistas: 0,
            disparos: 0,
        }
    }

    /// Solo en rutas que contengan `patron` (sin contar la carpeta temporal).
    pub fn en_ruta(mut self, patron: &str) -> Self {
        self.patron = Some(patron.to_owned());
        self
    }

    /// A partir de la n-ésima operación que case (desde 1).
    pub fn desde(mut self, n: u64) -> Self {
        self.desde = n.max(1);
        self
    }

    /// Como mucho `n` veces (por defecto, siempre).
    pub fn veces(mut self, n: u64) -> Self {
        self.veces = Some(n);
        self
    }

    fn casa(&mut self, op: OpFallo, ruta: &Path) -> Option<Efecto> {
        if op != self.op {
            return None;
        }
        if let Some(p) = &self.patron
            && !ruta_sin_temporal(ruta)
                .to_string_lossy()
                .contains(p.as_str())
        {
            return None;
        }
        self.vistas += 1;
        if self.vistas < self.desde || self.veces.is_some_and(|v| self.disparos >= v) {
            return None;
        }
        self.disparos += 1;
        Some(self.efecto)
    }
}

/// La ruta sin la carpeta temporal del sistema ni la carpeta aleatoria que
/// crea `tempfile::tempdir()` dentro de ella: su nombre es aleatorio y puede
/// contener el patrón por casualidad (`.tmpXf3ab` casa con «f3»).
fn ruta_sin_temporal(ruta: &Path) -> &Path {
    let tmp = std::env::temp_dir();
    match ruta.strip_prefix(&tmp) {
        Ok(resto) => {
            let mut c = resto.components();
            c.next();
            c.as_path()
        }
        Err(_) => ruta,
    }
}

#[derive(Debug, Default)]
struct Reglas(Mutex<Vec<Regla>>);

impl Reglas {
    fn efecto(&self, op: OpFallo, ruta: &Path) -> Option<Efecto> {
        let e = bloquear(&self.0).iter_mut().find_map(|r| r.casa(op, ruta));
        // Las esperas se cumplen aquí, sin el cerrojo, y siguen como si nada.
        if let Some(Efecto::Esperar(d)) = e {
            std::thread::sleep(d);
            return None;
        }
        e
    }

    fn comprobar(&self, op: OpFallo, op_io: Operacion, ruta: &Path) -> Result<(), ErrorIo> {
        match self.efecto(op, ruta) {
            Some(Efecto::Error(k)) => Err(ErrorIo::sistema(op_io, ruta, io::Error::from(k))),
            Some(Efecto::Panico) => panic!("fallo inyectado: {op:?} en «{}»", ruta.display()),
            Some(Efecto::Corromper | Efecto::Esperar(_)) | None => Ok(()),
        }
    }
}

/// Envuelve un [`SistemaFicheros`] e inyecta fallos según sus [`Regla`]s.
pub struct SistemaConFallos {
    interior: Arc<dyn SistemaFicheros>,
    reglas: Reglas,
}

impl SistemaConFallos {
    /// Envoltorio sin reglas.
    pub fn nuevo(interior: Arc<dyn SistemaFicheros>) -> Self {
        Self {
            interior,
            reglas: Reglas::default(),
        }
    }

    /// Añade una regla.
    pub fn con(self, regla: Regla) -> Self {
        bloquear(&self.reglas.0).push(regla);
        self
    }
}

impl SistemaFicheros for SistemaConFallos {
    fn estado(&self, ruta: &Path) -> Result<EstadoEntrada, ErrorIo> {
        self.reglas
            .comprobar(OpFallo::Estado, Operacion::Estado, ruta)?;
        self.interior.estado(ruta)
    }

    fn listar(&self, carpeta: &Path) -> Result<Vec<EntradaCarpeta>, ErrorIo> {
        self.reglas
            .comprobar(OpFallo::Listar, Operacion::Listar, carpeta)?;
        self.interior.listar(carpeta)
    }

    fn volumen(&self, ruta: &Path) -> Result<InfoVolumen, ErrorIo> {
        self.interior.volumen(ruta)
    }

    fn crear_carpeta(&self, ruta: &Path) -> Result<(), ErrorIo> {
        self.reglas
            .comprobar(OpFallo::CrearCarpeta, Operacion::CrearCarpeta, ruta)?;
        self.interior.crear_carpeta(ruta)
    }

    fn leer_enlace(&self, ruta: &Path) -> Result<PathBuf, ErrorIo> {
        self.interior.leer_enlace(ruta)
    }

    fn crear_enlace(&self, objetivo: &Path, ruta: &Path, es_carpeta: bool) -> Result<(), ErrorIo> {
        self.interior.crear_enlace(objetivo, ruta, es_carpeta)
    }

    fn renombrar(&self, de: &Path, a: &Path, reemplazo: Reemplazo) -> Result<(), ErrorIo> {
        self.reglas
            .comprobar(OpFallo::Renombrar, Operacion::Renombrar, a)?;
        self.interior.renombrar(de, a, reemplazo)
    }

    fn borrar_fichero(&self, ruta: &Path) -> Result<(), ErrorIo> {
        self.reglas
            .comprobar(OpFallo::BorrarFichero, Operacion::Borrar, ruta)?;
        self.interior.borrar_fichero(ruta)
    }

    fn borrar_carpeta_vacia(&self, ruta: &Path) -> Result<(), ErrorIo> {
        self.interior.borrar_carpeta_vacia(ruta)
    }

    fn sincronizar_carpeta(&self, carpeta: &Path) -> Result<(), ErrorIo> {
        self.reglas
            .comprobar(OpFallo::SincronizarCarpeta, Operacion::Sincronizar, carpeta)?;
        self.interior.sincronizar_carpeta(carpeta)
    }

    fn copiar_metadatos(
        &self,
        origen: &Path,
        destino: &Path,
        opciones: &OpcionesMetadatos,
    ) -> Result<InformeMetadatos, ErrorIo> {
        self.reglas
            .comprobar(OpFallo::Metadatos, Operacion::Metadatos, destino)?;
        self.interior.copiar_metadatos(origen, destino, opciones)
    }

    // ---- Sincronización agrupada (Fase 2, paquete A) ----

    fn sincronizacion_volumen(&self, ruta: &Path) -> SincronizacionVolumen {
        self.interior.sincronizacion_volumen(ruta)
    }

    fn sincronizar_volumen(&self, ruta: &Path) -> Result<(), ErrorIo> {
        self.reglas
            .comprobar(OpFallo::SincronizarVolumen, Operacion::Sincronizar, ruta)?;
        self.interior.sincronizar_volumen(ruta)
    }

    fn sincronizar_fichero(&self, ruta: &Path) -> Result<(), ErrorIo> {
        self.reglas
            .comprobar(OpFallo::SincronizarFichero, Operacion::Sincronizar, ruta)?;
        self.interior.sincronizar_fichero(ruta)
    }

    fn adelantar_escritura(&self, ruta: &Path) -> Result<(), ErrorIo> {
        self.interior.adelantar_escritura(ruta)
    }

    fn bytes_sucios(&self) -> Option<u64> {
        self.interior.bytes_sucios()
    }

    // ---- Orden físico de lectura (Fase 2, paquete F) ----

    fn posicion_fisica(&self, ruta: &Path) -> Option<u64> {
        self.interior.posicion_fisica(ruta)
    }
}

/// Envuelve un [`Backend`] e inyecta fallos según sus [`Regla`]s. Procesa los
/// lotes de uno en uno para poder actuar sobre cada trabajo.
pub struct BackendConFallos {
    interior: Arc<dyn Backend>,
    reglas: Reglas,
}

impl BackendConFallos {
    /// Envoltorio sin reglas.
    pub fn nuevo(interior: Arc<dyn Backend>) -> Self {
        Self {
            interior,
            reglas: Reglas::default(),
        }
    }

    /// Añade una regla.
    pub fn con(self, regla: Regla) -> Self {
        bloquear(&self.reglas.0).push(regla);
        self
    }
}

/// Observador que intercepta `terminado` para actuar antes de reenviarlo.
struct Interceptor<'a> {
    obs: &'a mut dyn Observador,
    resultado: Option<Result<Hecho, ErrorIo>>,
}

impl Observador for Interceptor<'_> {
    fn trozo(&mut self, id: IdTrabajo, desplazamiento: u64, datos: &[u8]) -> copyza_io::Control {
        self.obs.trozo(id, desplazamiento, datos)
    }

    fn hueco(&mut self, id: IdTrabajo, desplazamiento: u64, longitud: u64) -> copyza_io::Control {
        self.obs.hueco(id, desplazamiento, longitud)
    }

    fn terminado(&mut self, _id: IdTrabajo, resultado: Result<Hecho, ErrorIo>) {
        self.resultado = Some(resultado);
    }

    fn escrito(&mut self, id: IdTrabajo, duracion: std::time::Duration) {
        self.obs.escrito(id, duracion);
    }
}

fn corromper(ruta: &Path) -> io::Result<()> {
    let mut f = OpenOptions::new().read(true).write(true).open(ruta)?;
    let mut b = [0u8; 1];
    if f.read(&mut b)? == 1 {
        f.seek(SeekFrom::Start(0))?;
        f.write_all(&[b[0] ^ 0xff])?;
        f.sync_all()?;
    }
    Ok(())
}

impl Backend for BackendConFallos {
    fn nombre(&self) -> &'static str {
        self.interior.nombre()
    }

    fn capacidades(&self, origen: &InfoVolumen, destino: &InfoVolumen) -> Capacidades {
        self.interior.capacidades(origen, destino)
    }

    fn copia_en_servidor(&self, origen: &InfoVolumen, destino: &InfoVolumen) -> Soporte {
        self.interior.copia_en_servidor(origen, destino)
    }

    fn copiar_lote(&self, lote: &[Trabajo], buffers: &mut PoolDeBuffers, obs: &mut dyn Observador) {
        for t in lote {
            let efecto = self.reglas.efecto(OpFallo::Copiar, &t.origen);
            match efecto {
                Some(Efecto::Error(k)) => {
                    let op = match k {
                        io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound => {
                            Operacion::Abrir
                        }
                        _ => Operacion::Escribir,
                    };
                    let ruta = if op == Operacion::Abrir {
                        &t.origen
                    } else {
                        &t.destino
                    };
                    obs.terminado(t.id, Err(ErrorIo::sistema(op, ruta, io::Error::from(k))));
                }
                Some(Efecto::Panico) => {
                    panic!("fallo inyectado al copiar «{}»", t.origen.display())
                }
                Some(Efecto::Corromper | Efecto::Esperar(_)) | None => {
                    let mut i = Interceptor {
                        obs: &mut *obs,
                        resultado: None,
                    };
                    self.interior
                        .copiar_lote(std::slice::from_ref(t), buffers, &mut i);
                    let mut r = i.resultado.unwrap_or(Err(ErrorIo::NoImplementado(
                        "el backend no llamó a terminado",
                    )));
                    if efecto == Some(Efecto::Corromper)
                        && r.is_ok()
                        && let Err(e) = corromper(&t.destino)
                    {
                        r = Err(ErrorIo::sistema(Operacion::Escribir, &t.destino, e));
                    }
                    obs.terminado(t.id, r);
                }
            }
        }
    }

    fn leer_lote(&self, lote: &[Lectura], buffers: &mut PoolDeBuffers, obs: &mut dyn Observador) {
        for l in lote {
            match self.reglas.efecto(OpFallo::Leer, &l.ruta) {
                Some(Efecto::Error(k)) => obs.terminado(
                    l.id,
                    Err(ErrorIo::sistema(
                        Operacion::Leer,
                        &l.ruta,
                        io::Error::from(k),
                    )),
                ),
                Some(Efecto::Panico) => panic!("fallo inyectado al leer «{}»", l.ruta.display()),
                Some(Efecto::Corromper | Efecto::Esperar(_)) | None => {
                    self.interior
                        .leer_lote(std::slice::from_ref(l), buffers, obs);
                }
            }
        }
    }
}

// ---- Colas por disco físico (Fase 2, paquete D) ----

/// Variable de entorno: fuerza la clase de **todos** los discos para las
/// colas por disco (`nvme`, `ssd`, `hdd`, `usb`, `red`, `memoria`,
/// `desconocido`). Sirve para probar con procesos (dos `copyza cp` sobre el
/// mismo «HDD»). Sin ella, con la feature `pruebas` los discos reales cuentan
/// como desconocidos y solo los de [`disco_simulado`] tienen clase: así los
/// tests no dependen del disco de la máquina.
pub const VARIABLE_CLASE_DISCO: &str = "COPYZA_PRUEBAS_CLASE_DISCO";

/// Variable de entorno: carpeta de los cerrojos de disco entre tareas. Sin
/// ella, los tests usan `copyza-pruebas-cerrojos` en la carpeta temporal, y
/// nunca la de las copias de verdad (`$XDG_RUNTIME_DIR/copyza`).
pub const VARIABLE_CERROJOS: &str = "COPYZA_PRUEBAS_CERROJOS";

/// Variable de entorno: milisegundos que tarda de más cada fichero copiado
/// (envuelve el backend en un [`BackendConLatencia`]). Para que una tarea de
/// un test de procesos tenga un disco ocupado el tiempo que haga falta.
pub const VARIABLE_LATENCIA: &str = "COPYZA_PRUEBAS_LATENCIA_MS";

/// Prefijo del identificador de los discos simulados.
pub const PREFIJO_DISCO_SIMULADO: &str = "prueba:";

/// Un disco simulado para [`SistemaStd::con_discos`]: su clase cuenta para
/// las colas aunque no se fuerce con [`VARIABLE_CLASE_DISCO`]. El
/// identificador es `prueba:<pid>-<nombre>`, también el nombre de su cerrojo
/// entre tareas: el nombre conviene que sea único por test, y el número de
/// proceso evita que dos ejecuciones a la vez de los tests (otra copia del
/// repositorio, otra terminal) compartan los cerrojos (en la carpeta temporal,
/// ver [`VARIABLE_CERROJOS`]).
pub fn disco_simulado(nombre: &str, clase: copyza_io::ClaseDisco) -> copyza_io::DiscoFisico {
    copyza_io::DiscoFisico::nuevo(
        format!("{PREFIJO_DISCO_SIMULADO}{}-{nombre}", std::process::id()),
        clase,
    )
}

/// Clase forzada por [`VARIABLE_CLASE_DISCO`], si la hay.
pub fn clase_forzada() -> Option<copyza_io::ClaseDisco> {
    use copyza_io::ClaseDisco;
    let v = std::env::var(VARIABLE_CLASE_DISCO).ok()?;
    Some(match v.trim().to_ascii_lowercase().as_str() {
        "nvme" => ClaseDisco::Nvme,
        "ssd" => ClaseDisco::Ssd,
        "hdd" => ClaseDisco::Hdd,
        "usb" => ClaseDisco::Usb,
        "red" => ClaseDisco::Red,
        "memoria" => ClaseDisco::Memoria,
        "desconocido" => ClaseDisco::Desconocido,
        _ => return None,
    })
}

/// Latencia pedida con [`VARIABLE_LATENCIA`], si la hay.
pub(crate) fn latencia_forzada() -> Option<std::time::Duration> {
    let ms: u64 = std::env::var(VARIABLE_LATENCIA).ok()?.trim().parse().ok()?;
    (ms > 0).then(|| std::time::Duration::from_millis(ms))
}

/// Compuerta para [`BackendConLatencia::con_compuerta`]: los lotes esperan
/// en ella hasta que se abre, y el test puede esperar a que llegue el
/// primero. Así un test retiene una tarea a mitad de copia (con sus discos
/// tomados) el tiempo que necesite, sin depender del ritmo de la máquina.
#[derive(Debug, Default)]
pub struct Compuerta {
    /// `(lotes que han llegado, abierta)`.
    estado: Mutex<(u64, bool)>,
    cambio: Condvar,
}

impl Compuerta {
    /// Cerrada.
    pub fn nueva() -> Arc<Self> {
        Arc::default()
    }

    /// Espera a que llegue un lote (hasta `limite`; `false` si no llega).
    pub fn esperar_lote(&self, limite: std::time::Duration) -> bool {
        let e = bloquear(&self.estado);
        let (e, _) = self
            .cambio
            .wait_timeout_while(e, limite, |e| e.0 == 0)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        e.0 > 0
    }

    /// Deja pasar a todos los lotes, los que esperan y los que lleguen.
    pub fn abrir(&self) {
        bloquear(&self.estado).1 = true;
        self.cambio.notify_all();
    }

    fn pasar(&self) {
        let mut e = bloquear(&self.estado);
        e.0 += 1;
        self.cambio.notify_all();
        while !e.1 {
            e = self
                .cambio
                .wait(e)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
}

/// Lo que [`BackendConLatencia`] ha visto de un disco.
#[derive(Debug, Default)]
struct UsoDisco {
    en_curso: usize,
    maximo: usize,
    lotes: u64,
    /// Primer lote empezado y último terminado.
    ventana: Option<(std::time::Instant, std::time::Instant)>,
}

/// Envuelve un [`Backend`]: cada fichero copiado tarda `latencia` de más y
/// se cuenta cuántos lotes hay a la vez en cada «disco» simulado (por
/// prefijo de ruta, de origen o de destino). Sirve para comprobar que las
/// colas por disco paralelizan entre discos y serializan en un HDD.
pub struct BackendConLatencia {
    interior: Arc<dyn Backend>,
    latencia: std::time::Duration,
    discos: Vec<(PathBuf, String)>,
    /// Por disco.
    uso: Mutex<HashMap<String, UsoDisco>>,
    compuerta: Option<Arc<Compuerta>>,
}

impl BackendConLatencia {
    /// Sin discos: solo latencia.
    pub fn nuevo(interior: Arc<dyn Backend>, latencia: std::time::Duration) -> Self {
        Self {
            interior,
            latencia,
            discos: Vec::new(),
            uso: Mutex::default(),
            compuerta: None,
        }
    }

    /// Cada lote espera en `compuerta` hasta que se abra (antes de la
    /// latencia y de copiar).
    #[must_use]
    pub fn con_compuerta(mut self, compuerta: Arc<Compuerta>) -> Self {
        self.compuerta = Some(compuerta);
        self
    }

    /// Las rutas bajo `prefijo` están en el disco `nombre`.
    pub fn con_disco(mut self, prefijo: impl Into<PathBuf>, nombre: &str) -> Self {
        self.discos.push((prefijo.into(), nombre.to_owned()));
        self
    }

    /// Máximo de lotes a la vez que ha tenido el disco `nombre`.
    pub fn max_a_la_vez(&self, nombre: &str) -> usize {
        bloquear(&self.uso).get(nombre).map_or(0, |u| u.maximo)
    }

    /// Fracción (0 a 1) de la ventana de trabajo más corta de los discos `a`
    /// y `b` (del primer lote al último) en la que el otro también
    /// trabajaba. ≈ 1 si fueron a la vez; ≈ 0 si uno esperó al otro. No
    /// depende de lo que tarde la máquina en lo demás.
    pub fn solape(&self, a: &str, b: &str) -> f64 {
        let uso = bloquear(&self.uso);
        let (Some((ia, fa)), Some((ib, fb))) = (
            uso.get(a).and_then(|u| u.ventana),
            uso.get(b).and_then(|u| u.ventana),
        ) else {
            return 0.0;
        };
        let comun = fa.min(fb).saturating_duration_since(ia.max(ib));
        let corta = (fa - ia).min(fb - ib);
        if corta.is_zero() {
            return 0.0;
        }
        comun.as_secs_f64() / corta.as_secs_f64()
    }

    /// Lotes que han pasado por el disco `nombre`.
    pub fn lotes(&self, nombre: &str) -> u64 {
        bloquear(&self.uso).get(nombre).map_or(0, |u| u.lotes)
    }

    fn disco(&self, ruta: &Path) -> Option<&str> {
        self.discos
            .iter()
            .filter(|(p, _)| ruta.starts_with(p))
            .max_by_key(|(p, _)| p.components().count())
            .map(|(_, n)| n.as_str())
    }

    fn entrar(&self, lote: &[Trabajo]) -> Vec<String> {
        let mut v: Vec<String> = lote
            .iter()
            .flat_map(|t| [self.disco(&t.origen), self.disco(&t.destino)])
            .flatten()
            .map(str::to_owned)
            .collect();
        v.sort();
        v.dedup();
        let mut uso = bloquear(&self.uso);
        for d in &v {
            let u = uso.entry(d.clone()).or_default();
            u.en_curso += 1;
            u.maximo = u.maximo.max(u.en_curso);
            u.lotes += 1;
            if u.ventana.is_none() {
                let ahora = std::time::Instant::now();
                u.ventana = Some((ahora, ahora));
            }
        }
        v
    }

    fn salir(&self, discos: &[String]) {
        let mut uso = bloquear(&self.uso);
        let ahora = std::time::Instant::now();
        for d in discos {
            if let Some(u) = uso.get_mut(d) {
                u.en_curso -= 1;
                u.ventana = u.ventana.map(|(i, _)| (i, ahora));
            }
        }
    }
}

impl Backend for BackendConLatencia {
    fn nombre(&self) -> &'static str {
        self.interior.nombre()
    }

    fn capacidades(&self, origen: &InfoVolumen, destino: &InfoVolumen) -> Capacidades {
        self.interior.capacidades(origen, destino)
    }

    fn copia_en_servidor(&self, origen: &InfoVolumen, destino: &InfoVolumen) -> Soporte {
        self.interior.copia_en_servidor(origen, destino)
    }

    fn copiar_lote(&self, lote: &[Trabajo], buffers: &mut PoolDeBuffers, obs: &mut dyn Observador) {
        if let Some(c) = &self.compuerta {
            c.pasar();
        }
        let discos = self.entrar(lote);
        std::thread::sleep(
            self.latencia
                .saturating_mul(u32::try_from(lote.len()).unwrap_or(1)),
        );
        self.interior.copiar_lote(lote, buffers, obs);
        self.salir(&discos);
    }

    fn leer_lote(&self, lote: &[Lectura], buffers: &mut PoolDeBuffers, obs: &mut dyn Observador) {
        self.interior.leer_lote(lote, buffers, obs);
    }
}
