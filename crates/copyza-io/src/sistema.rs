// SPDX-License-Identifier: GPL-3.0-or-later

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::plataforma;
use crate::{
    DiscoFisico, ErrorIo, EstadoEntrada, IdVolumen, InfoVolumen, InformeMetadatos,
    OpcionesMetadatos, Operacion, TipoEntrada,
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

/// Identidad de una carpeta: su volumen y su identificador en él (los de
/// [`EstadoEntrada`]). Dos rutas con la misma identidad llevan a la misma
/// carpeta.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct IdentidadCarpeta {
    /// Volumen ([`EstadoEntrada::volumen`]).
    pub volumen: IdVolumen,
    /// Identificador en el volumen ([`EstadoEntrada::id_fichero`]).
    pub id_fichero: u128,
}

/// Qué hace [`SistemaFicheros::sincronizar_volumen`] en el volumen de una
/// ruta (sincronización agrupada, `docs/diseno/fase2.md` §3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SincronizacionVolumen {
    /// No hay sincronización de volumen: cada fichero se sincroniza por su
    /// cuenta (sistemas de red y FUSE, donde `syncfs` no llega al
    /// almacenamiento de verdad).
    No,
    /// Lo hace duradero todo lo escrito en el volumen: datos, metadatos y
    /// entradas de carpeta (Linux: `syncfs`; Windows con administrador:
    /// `FlushFileBuffers` del volumen).
    Completa,
    /// Solo vacía la caché del propio disco: lo que ya se le entregó con
    /// [`SistemaFicheros::sincronizar_fichero`] y
    /// [`SistemaFicheros::sincronizar_carpeta`] queda duradero (macOS: un
    /// `F_FULLFSYNC` tras `fsync` normales).
    CacheDelDisco,
    /// No hay sincronización de volumen y sincronizar varios ficheros a la
    /// vez se estorba: cada fichero por su cuenta, **de uno en uno** y fuera
    /// de los ejecutores (Windows sin ser administrador: en NTFS y ReFS,
    /// varios `FlushFileBuffers` a la vez van hasta 10 veces más lentos que
    /// en serie; `docs/diseno/fase2.md` §3.1).
    FicheroEnSerie,
}

/// Operaciones de sistema de ficheros que no mueven datos. Todas bloquean y
/// todas devuelven [`ErrorIo`] con la operación y la ruta.
pub trait SistemaFicheros: Send + Sync {
    /// `lstat`: no sigue enlaces.
    fn estado(&self, ruta: &Path) -> Result<EstadoEntrada, ErrorIo>;

    /// Lista una carpeta con el `lstat` de cada entrada, sin `.` ni `..`, en
    /// el orden del sistema.
    fn listar(&self, carpeta: &Path) -> Result<Vec<EntradaCarpeta>, ErrorIo>;

    /// Solo los nombres de una carpeta, sin `.` ni `..` y sin el `lstat` de
    /// cada entrada (para buscar temporales sin una llamada por fichero).
    fn listar_nombres(&self, carpeta: &Path) -> Result<Vec<OsString>, ErrorIo> {
        Ok(self
            .listar(carpeta)?
            .into_iter()
            .map(|e| e.nombre)
            .collect())
    }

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

    /// Renombra el temporal `de` a su nombre final `a`, los dos en la misma
    /// carpeta, **sin volver a resolver la ruta de la carpeta**: sobre un
    /// descriptor de la carpeta abierto antes (Linux: `renameat2`; macOS:
    /// `renameatx_np`) cuya identidad se comprobó al abrirlo y es `carpeta`.
    /// Si alguien cambia después una carpeta de la ruta por un enlace, el
    /// renombrado ocurre igual en la carpeta comprobada, nunca donde apunte
    /// el enlace: no hay carrera entre comprobar y renombrar.
    ///
    /// `Ok(false)` si no lo puede garantizar: la carpeta abierta no es
    /// `carpeta`, `de` no es un temporal del motor en la carpeta de `a`, la
    /// plataforma no sabe hacerlo (Windows) o el sistema de ficheros no
    /// admite el renombrado sin reemplazo sobre descriptores. Entonces no se
    /// ha tocado nada y quien llama tiene que comprobar la ruta (§6.3 de la
    /// Fase 1) y usar [`Self::renombrar`]. Es lo que hace la implementación
    /// por defecto.
    fn renombrar_en_carpeta(
        &self,
        de: &Path,
        a: &Path,
        carpeta: IdentidadCarpeta,
        reemplazo: Reemplazo,
    ) -> Result<bool, ErrorIo> {
        let _ = (de, a, carpeta, reemplazo);
        Ok(false)
    }

    /// Borra un fichero o un enlace (no sigue enlaces).
    fn borrar_fichero(&self, ruta: &Path) -> Result<(), ErrorIo>;

    /// Borra una carpeta solo si está vacía. Nunca borra nada de dentro
    /// (el `rmdir` de macOS borraría los «._*»: se comprueba antes).
    fn borrar_carpeta_vacia(&self, ruta: &Path) -> Result<(), ErrorIo>;

    /// Como [`Self::renombrar`], pero sin esperar a que el renombrado llegue
    /// al disco, para quien lo vaya a hacer duradero después con una
    /// sincronización de volumen [`SincronizacionVolumen::Completa`] (la
    /// sincronización agrupada). `Ok(true)` si renombró así; `Ok(false)` si
    /// la plataforma no distingue (en Unix ningún renombrado espera al disco:
    /// lo hace duradero el `fsync` de la carpeta) y no se ha tocado nada:
    /// quien llama usa [`Self::renombrar`]. Es lo que hace la implementación
    /// por defecto. En Windows, `renombrar` usa `MOVEFILE_WRITE_THROUGH` y
    /// esto no (unas 5 veces más barato).
    fn renombrar_sin_esperar(
        &self,
        de: &Path,
        a: &Path,
        reemplazo: Reemplazo,
    ) -> Result<bool, ErrorIo> {
        let _ = (de, a, reemplazo);
        Ok(false)
    }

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

    // ---- Sincronización agrupada (Fase 2, paquete A) ----
    //
    // Métodos con implementación por defecto: quien no los tenga sigue
    // sincronizando fichero a fichero como en la Fase 1.

    /// Qué hace [`Self::sincronizar_volumen`] en el volumen de `ruta`.
    fn sincronizacion_volumen(&self, ruta: &Path) -> SincronizacionVolumen {
        let _ = ruta;
        SincronizacionVolumen::No
    }

    /// Hace duradero lo escrito en el volumen que contiene `ruta` (una
    /// carpeta o un fichero que existe), con el alcance que diga
    /// [`Self::sincronizacion_volumen`]. Linux: `syncfs`; Windows:
    /// `FlushFileBuffers` del volumen (administrador); macOS:
    /// `F_FULLFSYNC`. Vacía también lo que hayan escrito otros procesos en
    /// el mismo sistema de ficheros, así que puede tardar.
    fn sincronizar_volumen(&self, ruta: &Path) -> Result<(), ErrorIo> {
        let _ = ruta;
        Err(ErrorIo::NoImplementado("sincronizar_volumen"))
    }

    /// Lleva al disco los datos y el tamaño de un fichero ya escrito y
    /// cerrado: `fdatasync` en Linux, `fsync` sin `F_FULLFSYNC` en macOS (no
    /// vacía la caché del disco: ver [`SincronizacionVolumen::CacheDelDisco`]),
    /// `FlushFileBuffers` en Windows.
    fn sincronizar_fichero(&self, ruta: &Path) -> Result<(), ErrorIo> {
        let _ = ruta;
        Err(ErrorIo::NoImplementado("sincronizar_fichero"))
    }

    /// Empieza a escribir en el disco lo pendiente de un fichero sin esperar
    /// (Linux: `sync_file_range(SYNC_FILE_RANGE_WRITE)`), para que la
    /// sincronización del grupo no se lo encuentre todo por hacer. Es una
    /// optimización: por defecto no hace nada.
    fn adelantar_escritura(&self, ruta: &Path) -> Result<(), ErrorIo> {
        let _ = ruta;
        Ok(())
    }

    /// Bytes que el sistema tiene en memoria sin haberlos escrito en el disco
    /// (de todos los procesos y discos). Linux: `Dirty` más `Writeback` de
    /// `/proc/meminfo`. `None` donde no se sabe (y por defecto).
    fn bytes_sucios(&self) -> Option<u64> {
        None
    }

    // ---- Orden físico de lectura (Fase 2, paquete F) ----

    /// Posición física de los datos del fichero `ruta` en su disco (ver
    /// [`crate::posicion_fisica`]), para leer en orden en un HDD. Solo sirve
    /// para comparar ficheros del mismo volumen. Nunca falla: `None` si no se
    /// sabe (y por defecto, en los dobles de prueba).
    fn posicion_fisica(&self, ruta: &Path) -> Option<u64> {
        let _ = ruta;
        None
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

/// `true` si es el renombrado de un temporal del motor
/// (`.copyza-<tarea>-<clave>.tmp`, siempre un fichero) a su nombre final en
/// la misma carpeta: el único que no puede mover una carpeta y que no hace
/// falta que vacíe la caché de descriptores de carpeta (Linux y macOS).
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn es_temporal_a_su_nombre(de: &Path, a: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    de.parent() == a.parent()
        && de.file_name().is_some_and(|n| {
            let n = n.as_bytes();
            n.starts_with(b".copyza-") && n.ends_with(b".tmp")
        })
}

/// Abre un fichero solo para preguntar dónde están sus datos: sin seguir
/// enlaces y sin bloquear si alguien lo cambió por una FIFO.
fn abrir_para_posicion(ruta: &Path) -> io::Result<fs::File> {
    let mut o = fs::OpenOptions::new();
    o.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    o.open(ruta)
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

    fn listar_nombres(&self, carpeta: &Path) -> Result<Vec<OsString>, ErrorIo> {
        let error = con(Operacion::Listar, carpeta);
        fs::read_dir(carpeta)
            .and_then(|l| l.map(|e| e.map(|e| e.file_name())).collect())
            .map_err(error)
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
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if !es_temporal_a_su_nombre(de, a) {
            // Puede mover una carpeta: los descriptores de carpeta guardados
            // dejarían de corresponder a su ruta.
            plataforma::invalidar_carpetas();
        }
        match reemplazo {
            Reemplazo::No => plataforma::renombrar_sin_reemplazo(de, a),
            Reemplazo::Si => plataforma::renombrar_reemplazando(de, a),
        }
        .map_err(con(Operacion::Renombrar, a))
    }

    #[cfg(windows)]
    fn renombrar_sin_esperar(
        &self,
        de: &Path,
        a: &Path,
        reemplazo: Reemplazo,
    ) -> Result<bool, ErrorIo> {
        plataforma::renombrar_sin_esperar(de, a, reemplazo == Reemplazo::Si)
            .map(|()| true)
            .map_err(con(Operacion::Renombrar, a))
    }

    fn renombrar_en_carpeta(
        &self,
        de: &Path,
        a: &Path,
        carpeta: IdentidadCarpeta,
        reemplazo: Reemplazo,
    ) -> Result<bool, ErrorIo> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            if !es_temporal_a_su_nombre(de, a) {
                return Ok(false);
            }
            plataforma::renombrar_en_carpeta(de, a, carpeta, reemplazo == Reemplazo::Si)
                .map_err(con(Operacion::Renombrar, a))
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let _ = (de, a, carpeta, reemplazo);
            Ok(false)
        }
    }

    fn borrar_fichero(&self, ruta: &Path) -> Result<(), ErrorIo> {
        plataforma::borrar_fichero(ruta).map_err(con(Operacion::Borrar, ruta))
    }

    fn borrar_carpeta_vacia(&self, ruta: &Path) -> Result<(), ErrorIo> {
        // macOS: `rmdir` borra los «._*» que encuentre (ver `plataforma`).
        #[cfg(target_os = "macos")]
        let r = plataforma::borrar_carpeta_vacia(ruta);
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        plataforma::invalidar_carpetas();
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

    // ---- Sincronización agrupada (Fase 2, paquete A) ----

    fn sincronizacion_volumen(&self, ruta: &Path) -> SincronizacionVolumen {
        plataforma::sincronizacion_volumen(ruta)
    }

    fn sincronizar_volumen(&self, ruta: &Path) -> Result<(), ErrorIo> {
        plataforma::sincronizar_volumen(ruta).map_err(con(Operacion::Sincronizar, ruta))
    }

    fn sincronizar_fichero(&self, ruta: &Path) -> Result<(), ErrorIo> {
        plataforma::sincronizar_fichero(ruta).map_err(con(Operacion::Sincronizar, ruta))
    }

    fn adelantar_escritura(&self, ruta: &Path) -> Result<(), ErrorIo> {
        plataforma::adelantar_escritura(ruta).map_err(con(Operacion::Sincronizar, ruta))
    }

    fn bytes_sucios(&self) -> Option<u64> {
        plataforma::bytes_sucios()
    }

    // ---- Orden físico de lectura (Fase 2, paquete F) ----

    fn posicion_fisica(&self, ruta: &Path) -> Option<u64> {
        let fichero = abrir_para_posicion(ruta).ok()?;
        crate::posicion_fisica(&fichero)
    }
}
