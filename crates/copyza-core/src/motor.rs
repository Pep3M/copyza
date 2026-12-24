// SPDX-License-Identifier: GPL-3.0-or-later

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::hash::{BuildHasher, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;

use copyza_io::{Backend, SistemaFicheros};
use crossbeam_channel::Receiver;

use crate::coordinador;
use crate::{
    Diario, ErrorMotor, EstadoTarea, Evento, Informe, Mando, Peticion, PeticionVerificacion,
    ResumenDiario,
};

/// Prefijo de los temporales de destino: `.copyza-<tarea>-<clave>.tmp`.
pub const PREFIJO_TEMPORAL: &str = ".copyza-";

/// Identificador de tarea: 64 bits aleatorios, 16 dígitos hex en JSON y en el
/// nombre del diario.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct IdTarea(pub u64);

impl IdTarea {
    /// Identificador nuevo, aleatorio (semilla de `RandomState` + hora).
    pub fn nuevo() -> Self {
        let mut h = std::hash::RandomState::new().build_hasher();
        if let Ok(d) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
            h.write_u128(d.as_nanos());
        }
        h.write_u32(std::process::id());
        Self(h.finish())
    }
}

impl fmt::Display for IdTarea {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:016x}", self.0)
    }
}

/// Nombre del temporal de un fichero: `.copyza-<tarea>-<xxh3-64 de la clave>.tmp`.
///
/// Determinista (la misma tarea y el mismo fichero dan el mismo nombre al
/// reanudar, así que un resto de un corte se sobrescribe), corto (siempre cabe
/// en 255 bytes, sea cual sea el nombre original) y oculto en Unix.
pub fn nombre_temporal(tarea: IdTarea, clave: &crate::ClaveRuta) -> OsString {
    let h = xxhash_rust::xxh3::xxh3_64(clave.como_bytes());
    OsString::from(format!("{PREFIJO_TEMPORAL}{tarea}-{h:016x}.tmp"))
}

/// `true` si el nombre es de un temporal de Copyza (de cualquier tarea).
pub fn es_temporal(nombre: &OsStr) -> bool {
    nombre
        .to_str()
        .is_some_and(|s| s.starts_with(PREFIJO_TEMPORAL) && s.ends_with(".tmp"))
}

/// Carpeta de diarios por defecto:
/// - Linux y otros Unix: `$XDG_STATE_HOME/copyza/diarios` o
///   `~/.local/state/copyza/diarios`.
/// - macOS: `~/Library/Application Support/Copyza/diarios`.
/// - Windows: `%LOCALAPPDATA%\Copyza\diarios`.
pub fn carpeta_diarios_por_defecto() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Copyza"))
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join("Library/Application Support/Copyza"))
    } else {
        std::env::var_os("XDG_STATE_HOME")
            .filter(|x| Path::new(x).is_absolute())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
            .map(|d| d.join("copyza"))
    }?;
    Some(base.join("diarios"))
}

/// Diarios de tareas no terminadas (reanudables) en `carpeta` (o en la de por
/// defecto), de la más reciente a la más antigua. Los diarios ilegibles o
/// abiertos por otra tarea en marcha se omiten.
pub fn pendientes(carpeta: Option<&Path>) -> Result<Vec<ResumenDiario>, ErrorMotor> {
    let carpeta = match carpeta {
        Some(c) => c.to_path_buf(),
        None => carpeta_diarios_por_defecto().ok_or_else(|| {
            ErrorMotor::PeticionInvalida("no se sabe dónde están los diarios".to_owned())
        })?,
    };
    let lector = match std::fs::read_dir(&carpeta) {
        Ok(l) => l,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(ErrorMotor::Io(copyza_io::ErrorIo::sistema(
                copyza_io::Operacion::Listar,
                carpeta,
                e,
            )));
        }
    };
    let mut v = Vec::new();
    for entrada in lector.flatten() {
        let ruta = entrada.path();
        if ruta.extension().is_none_or(|e| e != "redb") {
            continue;
        }
        let Ok(d) = Diario::abrir(&ruta) else {
            continue;
        };
        let Ok(r) = d.resumen() else {
            continue;
        };
        if matches!(
            r.estado,
            EstadoTarea::EnCurso
                | EstadoTarea::Pausada
                | EstadoTarea::SinEspacio
                | EstadoTarea::EsperandoDecisiones
                | EstadoTarea::Cancelando
                | EstadoTarea::Cancelada
        ) {
            v.push(r);
        }
    }
    v.sort_by_key(|r| std::cmp::Reverse(r.actualizado_ms));
    Ok(v)
}

/// Punto de entrada del motor. Barato de crear; cada tarea lanza sus hilos.
pub struct Motor {
    backend: Arc<dyn Backend>,
    sistema: Arc<dyn SistemaFicheros>,
    #[cfg(feature = "pruebas")]
    fallos: Option<Arc<crate::pruebas::PuntosDeFallo>>,
}

impl Default for Motor {
    fn default() -> Self {
        Self::nuevo()
    }
}

impl Motor {
    /// Motor con el backend y el sistema de ficheros nativos.
    pub fn nuevo() -> Self {
        Self::con(
            copyza_io::backend_por_defecto(),
            copyza_io::sistema_por_defecto(),
        )
    }

    /// Motor con un backend y un sistema concretos (tests, inyección de fallos,
    /// backends de la Fase 2).
    pub fn con(backend: Arc<dyn Backend>, sistema: Arc<dyn SistemaFicheros>) -> Self {
        Self {
            backend,
            sistema,
            #[cfg(feature = "pruebas")]
            fallos: None,
        }
    }

    /// Simula un corte (pánico controlado) la n-ésima vez que una tarea de
    /// este motor pase por `punto`. Solo con la feature `pruebas`.
    #[cfg(feature = "pruebas")]
    pub fn con_punto_de_fallo(mut self, punto: crate::pruebas::PuntoDeFallo, n: u64) -> Self {
        self.fallos = Some(Arc::new(crate::pruebas::PuntosDeFallo::nuevo(punto, n)));
        self
    }

    /// Cuántas veces se pasó por el punto de fallo configurado.
    #[cfg(feature = "pruebas")]
    pub fn pasadas_por_punto_de_fallo(&self) -> u64 {
        self.fallos.as_ref().map_or(0, |f| f.pasadas())
    }

    fn piezas(&self) -> coordinador::Piezas {
        coordinador::Piezas {
            backend: Arc::clone(&self.backend),
            sistema: Arc::clone(&self.sistema),
            #[cfg(feature = "pruebas")]
            fallos: self.fallos.clone(),
        }
    }

    /// Valida la petición, crea el diario (salvo al simular), lanza los hilos y
    /// vuelve enseguida. Los errores de un fichero no salen de aquí: van como
    /// eventos.
    pub fn iniciar(&self, peticion: Peticion) -> Result<Tarea, ErrorMotor> {
        coordinador::lanzar(self.piezas(), peticion, None)
    }

    /// Reanuda la tarea de un diario: vuelve a escanear, salta lo anotado como
    /// hecho y compara lo que haya en el destino sin anotar.
    pub fn reanudar(&self, diario: &Path) -> Result<Tarea, ErrorMotor> {
        let d = Diario::abrir(diario)?;
        let peticion = d.peticion()?;
        let id = d.id_tarea()?;
        coordinador::lanzar(self.piezas(), peticion, Some((id, d)))
    }

    /// Verifica sin copiar (`copyza verify`). Usa los mismos eventos; los
    /// ficheros distintos salen como errores `verificacion_fallida`.
    pub fn verificar(&self, peticion: PeticionVerificacion) -> Result<Tarea, ErrorMotor> {
        crate::verificar::lanzar(self.piezas(), peticion)
    }

    // --- R6: turnos entre copias (fase3-rediseno §2.5) ---
    /// Orden de prioridad entre las tareas de este proceso que comparten un
    /// disco HDD o USB (la primera, antes): el de la columna de copias. Vale
    /// para todas las tareas del proceso, sea cual sea el `Motor` que las
    /// lanzó. Sin llamarlo, el orden es el de llegada.
    ///
    /// - Solo reordena las tareas de `orden` entre ellas: las demás no se
    ///   mueven. Las que no usan discos con turno se ignoran, y las que aún
    ///   no han llegado al árbitro ocupan su sitio al llegar.
    /// - Si una tarea en espera pasa por encima de una que copia en el
    ///   mismo disco, la que copiaba se pausa sola al terminar el fichero en
    ///   curso (estado `en_cola` y evento `turno` con `prioridad`) y sigue
    ///   sola cuando el disco quede libre.
    /// - Entre procesos no hay prioridad: manda el cerrojo de cada disco.
    pub fn priorizar(&self, orden: &[IdTarea]) {
        crate::cola_discos::priorizar(orden);
    }
    // --- fin R6 ---
}

/// Una tarea en marcha.
pub struct Tarea {
    pub(crate) id: crate::IdTarea,
    pub(crate) eventos: Receiver<Evento>,
    pub(crate) mando: Mando,
    pub(crate) hilo: JoinHandle<Result<Informe, ErrorMotor>>,
}

impl Tarea {
    /// Identificador.
    pub fn id(&self) -> IdTarea {
        self.id
    }

    /// Canal de eventos. **Hay que vaciarlo**: si se llena, el motor espera
    /// (salvo los `progreso`, que se descartan). Se cierra tras el evento `fin`.
    pub fn eventos(&self) -> &Receiver<Evento> {
        &self.eventos
    }

    /// Mando para pausar, cancelar y decidir conflictos.
    pub fn mando(&self) -> Mando {
        self.mando.clone()
    }

    /// Espera a que termine y devuelve el informe. Los eventos que queden sin
    /// leer se descartan.
    pub fn esperar(self) -> Result<Informe, ErrorMotor> {
        drop(self.eventos);
        match self.hilo.join() {
            Ok(r) => r,
            Err(_) => Err(ErrorMotor::Interno(
                "el hilo coordinador entró en pánico".to_owned(),
            )),
        }
    }
}

// --- R4: reanudar con la cola a la vista (fase3-rediseno §3) ---
impl Motor {
    /// Como [`Motor::reanudar`], con el evento `cola` encendido aunque el
    /// diario no lo pidiera (el de una copia lanzada desde la CLI): la
    /// ventana lo necesita para enseñar la cola. Solo cambia lo que se emite,
    /// no lo que se copia.
    pub fn reanudar_con_cola(&self, diario: &Path) -> Result<Tarea, ErrorMotor> {
        let d = Diario::abrir(diario)?;
        let mut peticion = d.peticion()?;
        peticion.opciones.eventos_cola = true;
        let id = d.id_tarea()?;
        coordinador::lanzar(self.piezas(), peticion, Some((id, d)))
    }
}
// --- fin R4 ---
