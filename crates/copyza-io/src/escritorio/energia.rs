// SPDX-License-Identifier: GPL-3.0-or-later

//! Suspender y apagar el equipo.
//!
//! - **Linux**: `org.freedesktop.login1.Manager`, por D-Bus. Antes se pregunta
//!   con `CanSuspend`/`CanPowerOff`, y se llama con `interactive = true` para
//!   que polkit pueda pedir la contraseña. Si otro programa tiene un bloqueo
//!   (`systemd-inhibit`), logind se niega y se devuelve su motivo.
//! - **macOS**: `pmset sleepnow` no pide permisos. Para apagar, System Events
//!   (`osascript`) hace lo mismo que el menú Apple: cada programa puede pedir
//!   que se guarde lo pendiente. `shutdown -h` exige ser root. La primera vez,
//!   macOS pregunta si Copyza puede controlar System Events.
//! - **Windows**: `SetSuspendState` e `InitiateShutdownW`, con el privilegio
//!   `SeShutdownPrivilege` activado en el proceso. Sin
//!   `SHUTDOWN_FORCE_OTHERS`: con otro usuario dentro, Windows se niega.

use super::ErrorAccion;

/// Suspende el equipo **de verdad**. Vuelve cuando el sistema lo acepta.
pub fn suspender() -> Result<(), ErrorAccion> {
    sistema::suspender()
}

/// Apaga el equipo **de verdad**. Vuelve cuando el sistema lo acepta.
pub fn apagar() -> Result<(), ErrorAccion> {
    sistema::apagar()
}

#[cfg(target_os = "linux")]
mod sistema {
    use super::super::error_dbus;
    use super::ErrorAccion;

    const DESTINO: &str = "org.freedesktop.login1";
    const RUTA: &str = "/org/freedesktop/login1";
    const INTERFAZ: &str = "org.freedesktop.login1.Manager";

    pub(super) fn suspender() -> Result<(), ErrorAccion> {
        pedir("CanSuspend", "Suspend", "suspender")
    }

    pub(super) fn apagar() -> Result<(), ErrorAccion> {
        pedir("CanPowerOff", "PowerOff", "apagar")
    }

    fn pedir(consulta: &str, accion: &str, verbo: &str) -> Result<(), ErrorAccion> {
        let bus = zbus::blocking::Connection::system().map_err(|e| error_dbus(&e))?;
        let respuesta = bus
            .call_method(Some(DESTINO), RUTA, Some(INTERFAZ), consulta, &())
            .map_err(|e| error_dbus(&e))?;
        let puede: String = respuesta.body().deserialize().map_err(|e| error_dbus(&e))?;
        permitido(&puede, verbo)?;
        bus.call_method(Some(DESTINO), RUTA, Some(INTERFAZ), accion, &(true,))
            .map_err(|e| error_dbus(&e))?;
        Ok(())
    }

    /// Respuesta de `CanSuspend`/`CanPowerOff`: `yes`, `challenge` (pide la
    /// contraseña), `no` (no se permite) o `na` (el equipo no puede).
    fn permitido(respuesta: &str, verbo: &str) -> Result<(), ErrorAccion> {
        match respuesta {
            "yes" | "challenge" => Ok(()),
            "na" => Err(ErrorAccion::NoDisponible(format!(
                "este equipo no se puede {verbo}"
            ))),
            _ => Err(ErrorAccion::Rechazado(format!(
                "el sistema no permite {verbo} el equipo"
            ))),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn respuestas_de_logind() {
            assert_eq!(permitido("yes", "suspender"), Ok(()));
            assert_eq!(permitido("challenge", "suspender"), Ok(()));
            assert!(matches!(
                permitido("na", "suspender"),
                Err(ErrorAccion::NoDisponible(_))
            ));
            for r in ["no", "inhibited", ""] {
                assert!(matches!(
                    permitido(r, "apagar"),
                    Err(ErrorAccion::Rechazado(_))
                ));
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod sistema {
    use super::super::lanzar;
    use super::ErrorAccion;

    pub(super) fn suspender() -> Result<(), ErrorAccion> {
        lanzar("/usr/bin/pmset", &["sleepnow"])
    }

    pub(super) fn apagar() -> Result<(), ErrorAccion> {
        lanzar(
            "/usr/bin/osascript",
            &["-e", "tell application \"System Events\" to shut down"],
        )
    }
}

#[cfg(windows)]
mod sistema {
    use std::io;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Foundation::{ERROR_NOT_ALL_ASSIGNED, LUID};
    use windows_sys::Win32::Security as seg;
    use windows_sys::Win32::System::Power::SetSuspendState;
    use windows_sys::Win32::System::Shutdown as sh;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    use super::ErrorAccion;

    pub(super) fn suspender() -> Result<(), ErrorAccion> {
        activar_privilegio()?;
        // SAFETY: sin punteros. Suspender (no hibernar), sin forzar y con los
        // eventos de despertar activos.
        if unsafe { SetSuspendState(0, 0, 0) } == 0 {
            return Err(rechazado(io::Error::last_os_error()));
        }
        Ok(())
    }

    pub(super) fn apagar() -> Result<(), ErrorAccion> {
        activar_privilegio()?;
        // SAFETY: las dos cadenas pueden ser nulas (este equipo, sin mensaje).
        let codigo = unsafe {
            sh::InitiateShutdownW(
                null(),
                null(),
                0,
                sh::SHUTDOWN_POWEROFF,
                sh::SHTDN_REASON_MAJOR_APPLICATION | sh::SHTDN_REASON_FLAG_PLANNED,
            )
        };
        if codigo != 0 {
            return Err(rechazado(de_codigo(codigo)));
        }
        Ok(())
    }

    fn rechazado(e: io::Error) -> ErrorAccion {
        ErrorAccion::Rechazado(e.to_string())
    }

    fn de_codigo(codigo: u32) -> io::Error {
        io::Error::from_raw_os_error(codigo.cast_signed())
    }

    /// Activa `SeShutdownPrivilege` en el proceso: el usuario lo tiene, pero
    /// desactivado.
    fn activar_privilegio() -> Result<(), ErrorAccion> {
        let mut h = null_mut();
        // SAFETY: el seudohandle del proceso siempre vale y `h` es escribible.
        let ok = unsafe {
            OpenProcessToken(
                GetCurrentProcess(),
                seg::TOKEN_ADJUST_PRIVILEGES | seg::TOKEN_QUERY,
                &mut h,
            )
        };
        if ok == 0 {
            return Err(rechazado(io::Error::last_os_error()));
        }
        // SAFETY: OpenProcessToken acaba de dar este handle y nadie más lo cierra.
        let testigo = unsafe { OwnedHandle::from_raw_handle(h) };
        let mut luid = LUID {
            LowPart: 0,
            HighPart: 0,
        };
        // SAFETY: el nombre es una constante terminada en NUL y `luid` es
        // escribible.
        if unsafe { seg::LookupPrivilegeValueW(null(), seg::SE_SHUTDOWN_NAME, &mut luid) } == 0 {
            return Err(rechazado(io::Error::last_os_error()));
        }
        let privilegios = seg::TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            Privileges: [seg::LUID_AND_ATTRIBUTES {
                Luid: luid,
                Attributes: seg::SE_PRIVILEGE_ENABLED,
            }],
        };
        // SAFETY: el testigo está abierto con TOKEN_ADJUST_PRIVILEGES y la
        // estructura vive durante la llamada; no se pide el estado anterior.
        let ok = unsafe {
            seg::AdjustTokenPrivileges(
                testigo.as_raw_handle(),
                0,
                &privilegios,
                0,
                null_mut(),
                null_mut(),
            )
        };
        // Puede devolver «bien» sin haber activado nada: lo dice el código.
        let error = io::Error::last_os_error();
        if ok == 0 || error.raw_os_error() == Some(ERROR_NOT_ALL_ASSIGNED.cast_signed()) {
            return Err(rechazado(error));
        }
        Ok(())
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod sistema {
    use super::ErrorAccion;

    fn no() -> Result<(), ErrorAccion> {
        Err(ErrorAccion::NoDisponible(
            "no hay forma de hacerlo en este sistema".to_owned(),
        ))
    }

    pub(super) fn suspender() -> Result<(), ErrorAccion> {
        no()
    }

    pub(super) fn apagar() -> Result<(), ErrorAccion> {
        no()
    }
}
