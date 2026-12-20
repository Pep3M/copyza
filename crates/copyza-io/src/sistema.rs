// SPDX-License-Identifier: GPL-3.0-or-later

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::{ErrorIo, EstadoEntrada, InfoVolumen, InformeMetadatos, OpcionesMetadatos};

/// Una entrada de una carpeta.
#[derive(Debug, Clone)]
pub struct EntradaCarpeta {
    /// Nombre (un componente).
    pub nombre: OsString,
    /// Su `lstat`.
    pub estado: EstadoEntrada,
}

/// Qué hacer si el destino de un renombrado ya existe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reemplazo {
    /// Fallar con `YaExiste` (renameat2 RENAME_NOREPLACE, renamex_np
    /// RENAME_EXCL, MoveFileExW sin REPLACE_EXISTING). Sin carrera.
    No,
    /// Sustituir de forma atómica (rename, MoveFileExW con
    /// MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH). En Windows quita
    /// antes el atributo de solo lectura del destino.
    Si,
}

/// Operaciones de sistema de ficheros que no mueven datos. Todas bloquean y
/// todas devuelven [`ErrorIo`] con la operación y la ruta.
pub trait SistemaFicheros: Send + Sync {
    /// `lstat`: no sigue enlaces.
    fn estado(&self, ruta: &Path) -> Result<EstadoEntrada, ErrorIo>;

    /// Lista una carpeta con el `lstat` de cada entrada, sin `.` ni `..`, en
    /// el orden del sistema.
    fn listar(&self, carpeta: &Path) -> Result<Vec<EntradaCarpeta>, ErrorIo>;

    /// Datos del volumen que contiene `ruta` (que tiene que existir).
    fn volumen(&self, ruta: &Path) -> Result<InfoVolumen, ErrorIo>;

    /// Crea una carpeta. Si ya existe como carpeta, no es error.
    fn crear_carpeta(&self, ruta: &Path) -> Result<(), ErrorIo>;

    /// Lee el objetivo de un enlace simbólico.
    fn leer_enlace(&self, ruta: &Path) -> Result<PathBuf, ErrorIo>;

    /// Crea un enlace simbólico en `ruta` que apunta a `objetivo`. En Windows
    /// distingue enlace a fichero o a carpeta según `es_carpeta` y necesita el
    /// modo desarrollador o el privilegio SeCreateSymbolicLink.
    fn crear_enlace(&self, objetivo: &Path, ruta: &Path, es_carpeta: bool) -> Result<(), ErrorIo>;

    /// Renombra dentro de un mismo volumen. Ver [`Reemplazo`].
    fn renombrar(&self, de: &Path, a: &Path, reemplazo: Reemplazo) -> Result<(), ErrorIo>;

    /// Borra un fichero o un enlace (no sigue enlaces).
    fn borrar_fichero(&self, ruta: &Path) -> Result<(), ErrorIo>;

    /// Borra una carpeta solo si está vacía.
    fn borrar_carpeta_vacia(&self, ruta: &Path) -> Result<(), ErrorIo>;

    /// Hace duraderas las entradas de una carpeta (creaciones y renombrados):
    /// `fsync` de la carpeta en Unix. En Windows no hay equivalente y no hace
    /// nada (los renombrados ya van con MOVEFILE_WRITE_THROUGH).
    fn sincronizar_carpeta(&self, carpeta: &Path) -> Result<(), ErrorIo>;

    /// Copia los metadatos de `origen` a `destino` (fichero, carpeta o enlace).
    /// Las fechas se aplican al final, después de todo lo demás. Un fallo
    /// parcial no es error: va en [`InformeMetadatos::fallos`].
    fn copiar_metadatos(
        &self,
        origen: &Path,
        destino: &Path,
        opciones: &OpcionesMetadatos,
    ) -> Result<InformeMetadatos, ErrorIo>;
}

/// Implementación nativa: std + rustix en Unix, std + windows-sys en Windows.
#[derive(Debug, Default)]
pub struct SistemaNativo {
    _privado: (),
}

impl SistemaNativo {
    /// Sistema nativo.
    pub fn nuevo() -> Self {
        Self::default()
    }
}

impl SistemaFicheros for SistemaNativo {
    fn estado(&self, ruta: &Path) -> Result<EstadoEntrada, ErrorIo> {
        let _ = ruta;
        Err(ErrorIo::NoImplementado("SistemaNativo::estado"))
    }

    fn listar(&self, carpeta: &Path) -> Result<Vec<EntradaCarpeta>, ErrorIo> {
        let _ = carpeta;
        Err(ErrorIo::NoImplementado("SistemaNativo::listar"))
    }

    fn volumen(&self, ruta: &Path) -> Result<InfoVolumen, ErrorIo> {
        let _ = ruta;
        Err(ErrorIo::NoImplementado("SistemaNativo::volumen"))
    }

    fn crear_carpeta(&self, ruta: &Path) -> Result<(), ErrorIo> {
        let _ = ruta;
        Err(ErrorIo::NoImplementado("SistemaNativo::crear_carpeta"))
    }

    fn leer_enlace(&self, ruta: &Path) -> Result<PathBuf, ErrorIo> {
        let _ = ruta;
        Err(ErrorIo::NoImplementado("SistemaNativo::leer_enlace"))
    }

    fn crear_enlace(&self, objetivo: &Path, ruta: &Path, es_carpeta: bool) -> Result<(), ErrorIo> {
        let _ = (objetivo, ruta, es_carpeta);
        Err(ErrorIo::NoImplementado("SistemaNativo::crear_enlace"))
    }

    fn renombrar(&self, de: &Path, a: &Path, reemplazo: Reemplazo) -> Result<(), ErrorIo> {
        let _ = (de, a, reemplazo);
        Err(ErrorIo::NoImplementado("SistemaNativo::renombrar"))
    }

    fn borrar_fichero(&self, ruta: &Path) -> Result<(), ErrorIo> {
        let _ = ruta;
        Err(ErrorIo::NoImplementado("SistemaNativo::borrar_fichero"))
    }

    fn borrar_carpeta_vacia(&self, ruta: &Path) -> Result<(), ErrorIo> {
        let _ = ruta;
        Err(ErrorIo::NoImplementado(
            "SistemaNativo::borrar_carpeta_vacia",
        ))
    }

    fn sincronizar_carpeta(&self, carpeta: &Path) -> Result<(), ErrorIo> {
        let _ = carpeta;
        Err(ErrorIo::NoImplementado(
            "SistemaNativo::sincronizar_carpeta",
        ))
    }

    fn copiar_metadatos(
        &self,
        origen: &Path,
        destino: &Path,
        opciones: &OpcionesMetadatos,
    ) -> Result<InformeMetadatos, ErrorIo> {
        let _ = (origen, destino, opciones);
        Err(ErrorIo::NoImplementado("SistemaNativo::copiar_metadatos"))
    }
}
