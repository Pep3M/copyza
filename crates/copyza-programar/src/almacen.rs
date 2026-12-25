// SPDX-License-Identifier: GPL-3.0-or-later

//! Las copias programadas guardadas: `programadas.json` en la carpeta de
//! configuración (la misma que `ajustes.json`).
//!
//! Lo leen y lo escriben la CLI, la ventana y cada ejecución programada (que
//! anota su resultado), así que cada cambio se hace con un cerrojo entre
//! procesos (`programadas.cerrojo`, `File::lock`) y se escribe en un
//! temporal que se sincroniza y se renombra: un corte a mitad deja el
//! fichero anterior entero. Un fichero de una versión más nueva no se toca.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{Error, TareaProgramada, VERSION_PROGRAMADAS};

const FICHERO: &str = "programadas.json";
const CERROJO: &str = "programadas.cerrojo";

/// Carpeta de configuración de Copyza (la de `copyza_vista::ajustes`):
/// - Linux y otros Unix: `$XDG_CONFIG_HOME/copyza` o `~/.config/copyza`.
/// - macOS: `~/Library/Application Support/Copyza`.
/// - Windows: `%APPDATA%\Copyza`.
pub fn carpeta_configuracion() -> Option<PathBuf> {
    if cfg!(windows) {
        std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("Copyza"))
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join("Library/Application Support/Copyza"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|x| Path::new(x).is_absolute())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .map(|d| d.join("copyza"))
    }
}

#[derive(Serialize, Deserialize)]
struct Fichero {
    version: u32,
    #[serde(default)]
    tareas: Vec<TareaProgramada>,
}

/// Las tareas guardadas en una carpeta.
#[derive(Debug, Clone)]
pub struct Almacen {
    carpeta: PathBuf,
}

impl Almacen {
    /// El almacén de `carpeta` (no se crea hasta que se escribe).
    pub fn en(carpeta: impl Into<PathBuf>) -> Self {
        Self {
            carpeta: carpeta.into(),
        }
    }

    /// El de la carpeta de configuración del usuario.
    pub fn por_defecto() -> Option<Self> {
        carpeta_configuracion().map(Self::en)
    }

    /// Ruta de `programadas.json`.
    pub fn ruta(&self) -> PathBuf {
        self.carpeta.join(FICHERO)
    }

    /// Las tareas (vacío si no hay fichero).
    pub fn cargar(&self) -> Result<Vec<TareaProgramada>, Error> {
        leer(&self.ruta())
    }

    /// Lee, cambia y escribe, con el cerrojo tomado. Si `f` falla, no se
    /// escribe nada.
    pub fn modificar<R>(
        &self,
        f: impl FnOnce(&mut Vec<TareaProgramada>) -> Result<R, Error>,
    ) -> Result<R, Error> {
        fs::create_dir_all(&self.carpeta).map_err(|e| Error::io(&self.carpeta, e))?;
        let ruta_cerrojo = self.carpeta.join(CERROJO);
        let cerrojo = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&ruta_cerrojo)
            .map_err(|e| Error::io(&ruta_cerrojo, e))?;
        cerrojo.lock().map_err(|e| Error::io(&ruta_cerrojo, e))?;
        let ruta = self.ruta();
        let mut tareas = leer(&ruta)?;
        let r = f(&mut tareas)?;
        escribir(&ruta, &tareas)?;
        // El cerrojo se suelta al cerrar el fichero.
        drop(cerrojo);
        Ok(r)
    }
}

fn leer(ruta: &Path) -> Result<Vec<TareaProgramada>, Error> {
    let texto = match fs::read(ruta) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(Error::io(ruta, e)),
    };
    let formato = |motivo: String| Error::Formato {
        ruta: ruta.display().to_string(),
        motivo,
    };
    // Primero la versión: uno más nuevo puede no entenderse entero.
    let v: serde_json::Value =
        serde_json::from_slice(&texto).map_err(|e| formato(e.to_string()))?;
    let version = v
        .get("version")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| formato("falta «version»".to_owned()))?;
    if version > u64::from(VERSION_PROGRAMADAS) {
        return Err(Error::Incompatible(
            u32::try_from(version).unwrap_or(u32::MAX),
        ));
    }
    let f: Fichero = serde_json::from_value(v).map_err(|e| formato(e.to_string()))?;
    Ok(f.tareas)
}

fn escribir(ruta: &Path, tareas: &[TareaProgramada]) -> Result<(), Error> {
    let f = Fichero {
        version: VERSION_PROGRAMADAS,
        tareas: tareas.to_vec(),
    };
    let mut texto = serde_json::to_vec_pretty(&f).map_err(|e| Error::Formato {
        ruta: ruta.display().to_string(),
        motivo: e.to_string(),
    })?;
    texto.push(b'\n');
    let temporal = ruta.with_extension("json.tmp");
    let mut t = File::create(&temporal).map_err(|e| Error::io(&temporal, e))?;
    t.write_all(&texto).map_err(|e| Error::io(&temporal, e))?;
    t.sync_all().map_err(|e| Error::io(&temporal, e))?;
    drop(t);
    fs::rename(&temporal, ruta).map_err(|e| Error::io(ruta, e))?;
    #[cfg(unix)]
    if let Some(c) = ruta.parent()
        && let Ok(d) = File::open(c)
    {
        let _ = d.sync_all();
    }
    Ok(())
}
