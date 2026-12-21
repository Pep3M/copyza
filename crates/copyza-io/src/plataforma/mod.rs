// SPDX-License-Identifier: GPL-3.0-or-later

//! Código específico de cada sistema. Solo `BackendBloqueante` y
//! `SistemaNativo` llaman a estos módulos; nada de aquí es público.
//! Qué llamada usar en cada caso: `docs/diseno/fase1.md` (§10).
//!
//! Cada sistema ofrece las mismas funciones con las mismas firmas:
//!
//! - Datos: `preparar_origen`, `reservar`, `regiones_datos`,
//!   `marcar_disperso`, `leer_en`, `escribir_en`, `abrir_lectura`,
//!   `expulsar_cache`, `es_rechazo_sin_cache`, `vaciar_rango`. Linux trabaja sobre
//!   descriptores (`abrir_origen`, `crear_temporal`, `clonar_en`,
//!   `copiar_en_nucleo_en`, `planear_metadatos`/`aplicar_metadatos`,
//!   `borrar_temporal`; ver `linux/rapido.rs`); macOS y Windows, por ruta
//!   (`clonar`, `copiar_en_nucleo`, `sincronizar_ruta`).
//! - Sistema de ficheros: `estado`, `listar`, `volumen`, `crear_enlace`,
//!   `renombrar_sin_reemplazo`, `renombrar_reemplazando`, `borrar_fichero`,
//!   `sincronizar_carpeta`, `copiar_metadatos`.

use std::fs::File;
#[cfg(not(target_os = "linux"))]
use std::fs::OpenOptions;
#[cfg(not(target_os = "linux"))]
use std::io;
#[cfg(not(target_os = "linux"))]
use std::path::Path;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
pub(crate) use linux::*;
#[cfg(target_os = "macos")]
pub(crate) use macos::*;
#[cfg(windows)]
pub(crate) use windows::*;

/// Arranca la escritura al disco de `[desde, desde + longitud)` y, con
/// `esperar`, espera a que termine (`Trabajo::escritura_suave`). Fuera de
/// Linux no hace nada.
#[cfg(not(target_os = "linux"))]
#[allow(
    clippy::unnecessary_wraps,
    reason = "misma firma en todos los sistemas"
)]
pub(crate) fn vaciar_rango(
    _fichero: &File,
    _desde: u64,
    _longitud: u64,
    _esperar: bool,
) -> std::io::Result<()> {
    Ok(())
}

/// Un fichero abierto para leer, con lo que hace falta para leerlo bien.
pub(crate) struct LecturaAbierta {
    /// El fichero.
    pub(crate) fichero: File,
    /// Múltiplo al que alinear buffers, desplazamientos y longitudes
    /// (1 si no hace falta).
    pub(crate) alineacion: usize,
    /// `true` si la lectura no pasa por la caché del sistema.
    pub(crate) sin_cache: bool,
}

/// Si en `ruta` hay un enlace simbólico (o una unión de Windows), lo quita:
/// un fichero que se va a crear o truncar nunca se abre a través de un
/// enlace, que podría apuntar fuera del destino o al propio origen.
#[cfg(not(target_os = "linux"))]
pub(crate) fn quitar_enlace(ruta: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(ruta) {
        Ok(m) if m.file_type().is_symlink() => borrar_fichero(ruta),
        _ => Ok(()),
    }
}

/// Abrir sin seguir un enlace en el último componente: `O_NOFOLLOW` en Unix
/// (falla con `ELOOP`), `FILE_FLAG_OPEN_REPARSE_POINT` en Windows (abre el
/// propio punto de análisis, nunca su objetivo). Defensa para la carrera
/// entre [`quitar_enlace`] y la apertura.
#[cfg(not(target_os = "linux"))]
pub(crate) fn sin_seguir_enlaces(o: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.custom_flags(libc::O_NOFOLLOW)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        o.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT)
    }
    #[cfg(not(any(unix, windows)))]
    {
        o
    }
}
