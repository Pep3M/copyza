// SPDX-License-Identifier: GPL-3.0-or-later

//! «Reducir movimiento» del sistema (fase3 §4.1 y §7.K).
//!
//! Slint 1.19 no lo expone a los `.slint` (solo lo lee en Windows, y solo
//! para el desplazamiento inercial), así que copyza-app lo pregunta aquí y lo
//! suma al ajuste propio.
//!
//! | | Dónde se lee |
//! |---|---|
//! | Linux | Portal de ajustes de XDG (`org.freedesktop.appearance` `reduced-motion` y, si no está, `org.gnome.desktop.interface` `enable-animations`) |
//! | macOS | `defaults read com.apple.universalaccess reduceMotion` |
//! | Windows | `SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION)` |
//!
//! Puede tardar (D-Bus, un proceso hijo): hay que llamarla fuera del hilo de
//! la interfaz. No cambia nada del sistema.

/// `Some(true)` si el sistema pide reducir el movimiento, `Some(false)` si
/// no, y `None` si no se puede saber.
pub fn movimiento_reducido() -> Option<bool> {
    sistema::movimiento_reducido()
}

#[cfg(target_os = "linux")]
mod sistema {
    use zbus::zvariant::OwnedValue;

    const DESTINO: &str = "org.freedesktop.portal.Desktop";
    const RUTA: &str = "/org/freedesktop/portal/desktop";
    const INTERFAZ: &str = "org.freedesktop.portal.Settings";

    pub(super) fn movimiento_reducido() -> Option<bool> {
        let bus = zbus::blocking::Connection::session().ok()?;
        // Clave estándar (xdg-desktop-portal 1.20): 0 = sin preferencia,
        // 1 = reducir.
        if let Some(v) = leer(&bus, "org.freedesktop.appearance", "reduced-motion")
            && let Ok(n) = u32::try_from(v)
        {
            return Some(n == 1);
        }
        // La de GNOME, que también sirven los portales de GTK y Hyprland.
        let v = leer(&bus, "org.gnome.desktop.interface", "enable-animations")?;
        bool::try_from(v).ok().map(|animar| !animar)
    }

    fn leer(bus: &zbus::blocking::Connection, espacio: &str, clave: &str) -> Option<OwnedValue> {
        let respuesta = bus
            .call_method(
                Some(DESTINO),
                RUTA,
                Some(INTERFAZ),
                "ReadOne",
                &(espacio, clave),
            )
            .ok()?;
        let mut valor: OwnedValue = respuesta.body().deserialize().ok()?;
        // Algunos portales devuelven la variante dentro de otra.
        while let zbus::zvariant::Value::Value(dentro) = &*valor {
            valor = OwnedValue::try_from(&**dentro).ok()?;
        }
        Some(valor)
    }
}

#[cfg(target_os = "macos")]
mod sistema {
    pub(super) fn movimiento_reducido() -> Option<bool> {
        let salida = std::process::Command::new("/usr/bin/defaults")
            .args(["read", "com.apple.universalaccess", "reduceMotion"])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()?;
        if !salida.status.success() {
            // Sin la clave: nunca se tocó, así que no se pide.
            return Some(false);
        }
        Some(String::from_utf8_lossy(&salida.stdout).trim() == "1")
    }
}

#[cfg(windows)]
mod sistema {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW,
    };

    pub(super) fn movimiento_reducido() -> Option<bool> {
        let mut animar: i32 = 1;
        // SAFETY: SPI_GETCLIENTAREAANIMATION escribe un BOOL (i32) en
        // `pvparam`, que apunta a `animar`, vivo durante la llamada.
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                (&raw mut animar).cast(),
                0,
            )
        };
        (ok != 0).then_some(animar == 0)
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod sistema {
    pub(super) fn movimiento_reducido() -> Option<bool> {
        None
    }
}
