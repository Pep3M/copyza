// SPDX-License-Identifier: GPL-3.0-or-later

//! Acciones del sistema «al terminar» (fase3 §7.H): expulsar un disco
//! extraíble, suspender y apagar. Detrás de la característica `escritorio`.
//!
//! **Son de verdad**: quien las llame expulsa un disco, suspende o apaga el
//! equipo. Ningún test las llama; copyza-app solo llega a ellas con su
//! `Permiso`, que crea el `main` del binario. Aquí se prueba lo que las rodea
//! (el plan de expulsión, los argumentos y la traducción de los errores).
//!
//! | | Linux | macOS | Windows |
//! |---|---|---|---|
//! | Expulsar | UDisks2: `Unmount`, `Lock`, `PowerOff` o `Eject` | `diskutil eject` | `CM_Request_Device_EjectW` |
//! | Suspender | logind `Suspend` | `pmset sleepnow` | `SetSuspendState` |
//! | Apagar | logind `PowerOff` | `osascript` (System Events) | `InitiateShutdownW` |
//!
//! Nunca se fuerza nada: si un programa usa el disco o hay otro usuario con
//! la sesión abierta, el sistema se niega y se devuelve el motivo. Todas
//! pueden tardar (al expulsar se vacía la caché del disco): hay que llamarlas
//! fuera del hilo de la interfaz.

mod energia;
mod expulsar;
// --- K: «reducir movimiento» del sistema ---
mod movimiento;

pub use energia::{apagar, suspender};
pub use expulsar::expulsar;
pub use movimiento::movimiento_reducido;

/// Por qué no se pudo hacer una acción del sistema.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ErrorAccion {
    /// El sistema no ofrece el servicio (sin UDisks2, sin logind…).
    #[error("{0}")]
    NoDisponible(String),
    /// Algún programa usa el disco.
    #[error("el disco está en uso: {0}")]
    Ocupado(String),
    /// El sistema se negó o la acción no procede.
    #[error("{0}")]
    Rechazado(String),
}

/// Lanza una herramienta del sistema por su ruta absoluta (nunca por el
/// `PATH`) y devuelve lo que escribió si falla.
#[cfg(target_os = "macos")]
fn lanzar(programa: &str, argumentos: &[&str]) -> Result<(), ErrorAccion> {
    let salida = std::process::Command::new(programa)
        .args(argumentos)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| ErrorAccion::NoDisponible(format!("{programa}: {e}")))?;
    if salida.status.success() {
        return Ok(());
    }
    let error = String::from_utf8_lossy(&salida.stderr);
    let normal = String::from_utf8_lossy(&salida.stdout);
    let texto = if error.trim().is_empty() {
        normal.trim()
    } else {
        error.trim()
    };
    Err(ErrorAccion::Rechazado(if texto.is_empty() {
        format!("{programa}: {}", salida.status)
    } else {
        texto.to_owned()
    }))
}

/// Traduce un error de D-Bus: `nombre` es el del error del servicio.
#[cfg(target_os = "linux")]
fn error_dbus(e: &zbus::Error) -> ErrorAccion {
    match e {
        zbus::Error::MethodError(nombre, detalle, _) => {
            clasificar_dbus(nombre.as_str(), detalle.as_deref())
        }
        otro => ErrorAccion::NoDisponible(format!("D-Bus: {otro}")),
    }
}

#[cfg(target_os = "linux")]
fn clasificar_dbus(nombre: &str, detalle: Option<&str>) -> ErrorAccion {
    let texto = detalle.unwrap_or(nombre).to_owned();
    match nombre {
        "org.freedesktop.UDisks2.Error.DeviceBusy" => ErrorAccion::Ocupado(texto),
        "org.freedesktop.DBus.Error.ServiceUnknown"
        | "org.freedesktop.DBus.Error.NameHasNoOwner"
        | "org.freedesktop.DBus.Error.UnknownMethod" => ErrorAccion::NoDisponible(texto),
        _ => ErrorAccion::Rechazado(texto),
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn errores_de_dbus() {
        assert_eq!(
            clasificar_dbus("org.freedesktop.UDisks2.Error.DeviceBusy", Some("busy")),
            ErrorAccion::Ocupado("busy".into())
        );
        assert!(matches!(
            clasificar_dbus("org.freedesktop.DBus.Error.ServiceUnknown", None),
            ErrorAccion::NoDisponible(_)
        ));
        assert!(matches!(
            clasificar_dbus("org.freedesktop.login1.BlockedByInhibitorLock", None),
            ErrorAccion::Rechazado(_)
        ));
    }
}
