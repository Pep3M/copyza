// SPDX-License-Identifier: GPL-3.0-or-later

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::hash::{BuildHasher, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;

use copyza_io::{Backend, SistemaFicheros};
use crossbeam_channel::Receiver;

use crate::{ErrorMotor, Evento, Informe, Mando, Peticion, PeticionVerificacion, ResumenDiario};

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
/// defecto), de la más reciente a la más antigua.
pub fn pendientes(carpeta: Option<&Path>) -> Result<Vec<ResumenDiario>, ErrorMotor> {
    let _ = carpeta;
    Err(ErrorMotor::NoImplementado("pendientes"))
}

/// Punto de entrada del motor. Barato de crear; cada tarea lanza sus hilos.
pub struct Motor {
    #[allow(
        dead_code,
        reason = "esqueleto: lo usa la implementación del paquete C"
    )]
    backend: Arc<dyn Backend>,
    #[allow(
        dead_code,
        reason = "esqueleto: lo usa la implementación del paquete C"
    )]
    sistema: Arc<dyn SistemaFicheros>,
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
        Self { backend, sistema }
    }

    /// Valida la petición, crea el diario (salvo al simular), lanza los hilos y
    /// vuelve enseguida. Los errores de un fichero no salen de aquí: van como
    /// eventos.
    pub fn iniciar(&self, peticion: Peticion) -> Result<Tarea, ErrorMotor> {
        let _ = peticion;
        Err(ErrorMotor::NoImplementado("Motor::iniciar"))
    }

    /// Reanuda la tarea de un diario: vuelve a escanear, salta lo anotado como
    /// hecho y compara lo que haya en el destino sin anotar.
    pub fn reanudar(&self, diario: &Path) -> Result<Tarea, ErrorMotor> {
        let _ = diario;
        Err(ErrorMotor::NoImplementado("Motor::reanudar"))
    }

    /// Verifica sin copiar (`copyza verify`). Usa los mismos eventos; los
    /// ficheros distintos salen como errores `verificacion_fallida`.
    pub fn verificar(&self, peticion: PeticionVerificacion) -> Result<Tarea, ErrorMotor> {
        let _ = peticion;
        Err(ErrorMotor::NoImplementado("Motor::verificar"))
    }
}

/// Una tarea en marcha.
pub struct Tarea {
    id: crate::IdTarea,
    eventos: Receiver<Evento>,
    mando: Mando,
    hilo: JoinHandle<Result<Informe, ErrorMotor>>,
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
