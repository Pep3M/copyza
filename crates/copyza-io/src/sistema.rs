// SPDX-License-Identifier: GPL-3.0-or-later

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::plataforma;
use crate::{
    DiscoFisico, ErrorIo, EstadoEntrada, InfoVolumen, InformeMetadatos, OpcionesMetadatos,
    Operacion, TipoEntrada,
};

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

    /// Borra una carpeta solo si está vacía. Nunca borra nada de dentro
    /// (el `rmdir` de macOS borraría los «._*»: se comprueba antes).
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

    // --- Disco físico (Fase 2, §3.4) ---

    /// Discos físicos debajo del volumen que contiene `ruta`, con su clase
    /// (ver [`DiscoFisico`]). Si `ruta` no existe se usa la carpeta existente
    /// más cercana hacia arriba.
    ///
    /// No falla por no poder detectar: la implementación nativa devuelve un
    /// disco [`crate::ClaseDisco::Desconocido`]. La implementación por
    /// defecto (dobles de prueba) devuelve una lista vacía, que quien llama
    /// trata igual que «desconocido».
    fn discos(&self, ruta: &Path) -> Result<Vec<DiscoFisico>, ErrorIo> {
        let _ = ruta;
        Ok(Vec::new())
    }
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

/// Atajo para convertir un `io::Error` en [`ErrorIo::Sistema`].
fn con(operacion: Operacion, ruta: &Path) -> impl FnOnce(io::Error) -> ErrorIo + '_ {
    move |e| ErrorIo::sistema(operacion, ruta, e)
}

impl SistemaFicheros for SistemaNativo {
    fn estado(&self, ruta: &Path) -> Result<EstadoEntrada, ErrorIo> {
        plataforma::estado(ruta).map_err(con(Operacion::Estado, ruta))
    }

    fn listar(&self, carpeta: &Path) -> Result<Vec<EntradaCarpeta>, ErrorIo> {
        plataforma::listar(carpeta)
    }

    fn volumen(&self, ruta: &Path) -> Result<InfoVolumen, ErrorIo> {
        plataforma::volumen(ruta).map_err(con(Operacion::Volumen, ruta))
    }

    fn crear_carpeta(&self, ruta: &Path) -> Result<(), ErrorIo> {
        match fs::create_dir(ruta) {
            // Ya existe: vale solo si es una carpeta de verdad. Un enlace a
            // una carpeta (o una unión de Windows) no lo es: escribir dentro
            // sería escribir donde apunte.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => match plataforma::estado(ruta) {
                Ok(m) if m.tipo == TipoEntrada::Carpeta => Ok(()),
                _ => Err(ErrorIo::sistema(Operacion::CrearCarpeta, ruta, e)),
            },
            r => r.map_err(con(Operacion::CrearCarpeta, ruta)),
        }
    }

    fn leer_enlace(&self, ruta: &Path) -> Result<PathBuf, ErrorIo> {
        fs::read_link(ruta).map_err(con(Operacion::Enlace, ruta))
    }

    fn crear_enlace(&self, objetivo: &Path, ruta: &Path, es_carpeta: bool) -> Result<(), ErrorIo> {
        plataforma::crear_enlace(objetivo, ruta, es_carpeta).map_err(con(Operacion::Enlace, ruta))
    }

    fn renombrar(&self, de: &Path, a: &Path, reemplazo: Reemplazo) -> Result<(), ErrorIo> {
        match reemplazo {
            Reemplazo::No => plataforma::renombrar_sin_reemplazo(de, a),
            Reemplazo::Si => plataforma::renombrar_reemplazando(de, a),
        }
        .map_err(con(Operacion::Renombrar, a))
    }

    fn borrar_fichero(&self, ruta: &Path) -> Result<(), ErrorIo> {
        plataforma::borrar_fichero(ruta).map_err(con(Operacion::Borrar, ruta))
    }

    fn borrar_carpeta_vacia(&self, ruta: &Path) -> Result<(), ErrorIo> {
        // macOS: `rmdir` borra los «._*» que encuentre (ver `plataforma`).
        #[cfg(target_os = "macos")]
        let r = plataforma::borrar_carpeta_vacia(ruta);
        #[cfg(not(target_os = "macos"))]
        let r = fs::remove_dir(ruta);
        r.map_err(con(Operacion::Borrar, ruta))
    }

    fn sincronizar_carpeta(&self, carpeta: &Path) -> Result<(), ErrorIo> {
        plataforma::sincronizar_carpeta(carpeta).map_err(con(Operacion::Sincronizar, carpeta))
    }

    fn copiar_metadatos(
        &self,
        origen: &Path,
        destino: &Path,
        opciones: &OpcionesMetadatos,
    ) -> Result<InformeMetadatos, ErrorIo> {
        plataforma::copiar_metadatos(origen, destino, opciones)
    }

    // --- Disco físico (Fase 2, §3.4) ---

    fn discos(&self, ruta: &Path) -> Result<Vec<DiscoFisico>, ErrorIo> {
        Ok(crate::dispositivo::discos_nativos(ruta))
    }
}
