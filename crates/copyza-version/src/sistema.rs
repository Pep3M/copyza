// SPDX-License-Identifier: GPL-3.0-or-later

//! «Informar de un fallo» (fase7 §6): los datos del sistema que ayudan a
//! reproducir un fallo y la dirección de la plantilla de GitHub con ellos ya
//! puestos.
//!
//! **Nada personal**: ni el nombre del equipo, ni el del usuario, ni rutas,
//! ni direcciones de red. Solo la versión de Copyza, el sistema y su versión,
//! la arquitectura, el escritorio (en Linux) y cómo se instaló. Y nada se
//! manda solo: la aplicación los enseña y abre el navegador con el
//! formulario relleno, que el usuario puede cambiar antes de enviarlo.

use std::fmt::Write as _;
use std::process::Command;

use crate::actualizar::Instalacion;

/// Plantillas de `.github/ISSUE_TEMPLATE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plantilla {
    /// Algo no funciona como debería.
    Fallo,
    /// Se perdieron o dañaron ficheros: máxima prioridad.
    PerdidaDeDatos,
    /// Va más lento de lo esperado.
    Rendimiento,
    /// Una idea o petición.
    Idea,
}

impl Plantilla {
    /// Nombre del fichero de la plantilla.
    pub fn fichero(self) -> &'static str {
        match self {
            Plantilla::Fallo => "fallo.yml",
            Plantilla::PerdidaDeDatos => "perdida-de-datos.yml",
            Plantilla::Rendimiento => "rendimiento.yml",
            Plantilla::Idea => "idea.yml",
        }
    }

    /// Nombre para la CLI.
    pub fn nombre(self) -> &'static str {
        match self {
            Plantilla::Fallo => "fallo",
            Plantilla::PerdidaDeDatos => "perdida-de-datos",
            Plantilla::Rendimiento => "rendimiento",
            Plantilla::Idea => "idea",
        }
    }
}

/// Lo que va en un informe. Se puede construir a mano (tests).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatosSistema {
    /// Versión de Copyza.
    pub copyza: String,
    /// «Linux», «macOS», «Windows»…
    pub sistema: String,
    /// Distribución y versión del sistema, si se sabe.
    pub version_sistema: Option<String>,
    /// `x86_64`, `aarch64`…
    pub arquitectura: String,
    /// Escritorio y tipo de sesión (Linux): «GNOME, wayland».
    pub escritorio: Option<String>,
    /// Cómo se instaló (MSI, AppImage, paquete…).
    pub instalacion: String,
}

impl DatosSistema {
    /// Los de este equipo.
    pub fn recoger() -> Self {
        DatosSistema {
            copyza: crate::VERSION.to_owned(),
            sistema: nombre_sistema().to_owned(),
            version_sistema: version_sistema(),
            arquitectura: std::env::consts::ARCH.to_owned(),
            escritorio: escritorio(),
            instalacion: Instalacion::detectar().nombre().to_owned(),
        }
    }

    /// Texto para enseñar y para el informe: una línea por dato.
    pub fn texto(&self) -> String {
        let mut t = String::new();
        let _ = writeln!(t, "Copyza: {}", self.copyza);
        let sistema = match &self.version_sistema {
            Some(v) => format!("{} ({v})", self.sistema),
            None => self.sistema.clone(),
        };
        let _ = writeln!(t, "Sistema: {sistema}");
        let _ = writeln!(t, "Arquitectura: {}", self.arquitectura);
        if let Some(e) = &self.escritorio {
            let _ = writeln!(t, "Escritorio: {e}");
        }
        let _ = write!(t, "Instalación: {}", self.instalacion);
        t
    }

    /// Dirección del formulario de GitHub con la plantilla y los datos en el
    /// campo `entorno` (los formularios de incidencias aceptan rellenar un
    /// campo por su `id` desde la dirección).
    pub fn url_informe(&self, plantilla: Plantilla) -> String {
        format!(
            "{}/issues/new?template={}&entorno={}",
            crate::REPOSITORIO,
            plantilla.fichero(),
            codificar(&self.texto())
        )
    }
}

/// Codificación de URL (RFC 3986): todo menos lo no reservado va en `%XX`.
pub fn codificar(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// Abre `url` con el navegador del sistema. No espera a que se cierre.
pub fn abrir_en_navegador(url: &str) -> std::io::Result<()> {
    let mut c = if cfg!(windows) {
        // `explorer.exe URL` abre el navegador por defecto sin consola y sin
        // que una `&` de la dirección la parta como haría `cmd /c start`.
        let mut c = Command::new("explorer.exe");
        c.arg(url);
        c
    } else if cfg!(target_os = "macos") {
        let mut c = Command::new("open");
        c.arg(url);
        c
    } else {
        let mut c = Command::new("xdg-open");
        c.arg(url);
        c
    };
    c.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(drop)
}

fn nombre_sistema() -> &'static str {
    match std::env::consts::OS {
        "linux" => "Linux",
        "macos" => "macOS",
        "windows" => "Windows",
        "freebsd" => "FreeBSD",
        otro => otro,
    }
}

/// Salida de una orden, en una línea; `None` si falla. Sin consola en
/// Windows.
fn salida(programa: &str, args: &[&str]) -> Option<String> {
    let mut c = Command::new(programa);
    c.args(args).stdin(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    let o = c.output().ok()?;
    if !o.status.success() {
        return None;
    }
    let t = String::from_utf8_lossy(&o.stdout).trim().to_owned();
    (!t.is_empty()).then_some(t)
}

fn version_sistema() -> Option<String> {
    if cfg!(target_os = "linux") {
        let distro = std::fs::read_to_string("/etc/os-release")
            .ok()
            .and_then(|t| valor_os_release(&t, "PRETTY_NAME"));
        let nucleo = std::fs::read_to_string("/proc/sys/kernel/osrelease")
            .ok()
            .map(|s| s.trim().to_owned());
        match (distro, nucleo) {
            (Some(d), Some(n)) => Some(format!("{d}, núcleo {n}")),
            (d, n) => d.or(n),
        }
    } else if cfg!(target_os = "macos") {
        salida("sw_vers", &["-productVersion"])
    } else if cfg!(windows) {
        // «Microsoft Windows [Version 10.0.26100.2605]».
        salida("cmd", &["/d", "/c", "ver"]).map(|v| {
            v.rsplit_once(' ')
                .map(|(_, n)| n.trim_end_matches(']').to_owned())
                .unwrap_or(v)
        })
    } else {
        None
    }
}

/// Un valor de `/etc/os-release`, sin comillas.
pub fn valor_os_release(texto: &str, clave: &str) -> Option<String> {
    texto.lines().find_map(|l| {
        let (k, v) = l.split_once('=')?;
        (k.trim() == clave).then(|| v.trim().trim_matches('"').trim_matches('\'').to_owned())
    })
}

fn escritorio() -> Option<String> {
    if !cfg!(all(unix, not(target_os = "macos"))) {
        return None;
    }
    let partes: Vec<String> = ["XDG_CURRENT_DESKTOP", "XDG_SESSION_TYPE"]
        .iter()
        .filter_map(|v| std::env::var(v).ok())
        .map(|v| v.chars().filter(|c| !c.is_control()).take(60).collect())
        .filter(|v: &String| !v.is_empty())
        .collect();
    (!partes.is_empty()).then(|| partes.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn datos() -> DatosSistema {
        DatosSistema {
            copyza: "0.9.0-beta.1".into(),
            sistema: "Linux".into(),
            version_sistema: Some("Arch Linux, núcleo 6.12.1".into()),
            arquitectura: "x86_64".into(),
            escritorio: Some("Hyprland, wayland".into()),
            instalacion: "AppImage".into(),
        }
    }

    #[test]
    fn texto_una_linea_por_dato() {
        assert_eq!(
            datos().texto(),
            "Copyza: 0.9.0-beta.1\nSistema: Linux (Arch Linux, núcleo 6.12.1)\n\
             Arquitectura: x86_64\nEscritorio: Hyprland, wayland\nInstalación: AppImage"
        );
    }

    #[test]
    fn url_con_plantilla_y_datos_codificados() {
        let u = datos().url_informe(Plantilla::PerdidaDeDatos);
        assert!(u.starts_with(
            "https://github.com/Pep3M/copyza/issues/new?template=perdida-de-datos.yml&entorno=Copyza%3A%200.9.0-beta.1%0ASistema"
        ));
        // Ni espacios, ni saltos de línea, ni & sueltos tras el inicio.
        let (_, cola) = u.split_once("entorno=").unwrap_or_default();
        assert!(!cola.contains([' ', '\n', '&', '?', '#']), "{cola}");
        assert!(cola.contains("n%C3%BAcleo"));
    }

    #[test]
    fn los_de_este_equipo_no_llevan_nada_personal() {
        let d = DatosSistema::recoger();
        let t = d.texto();
        for var in [
            "USER",
            "USERNAME",
            "HOSTNAME",
            "COMPUTERNAME",
            "HOME",
            "USERPROFILE",
        ] {
            if let Ok(v) = std::env::var(var)
                && v.len() > 3
            {
                assert!(!t.contains(&v), "{var}={v} aparece en {t}");
            }
        }
        assert_eq!(d.copyza, crate::VERSION);
        assert!(!d.arquitectura.is_empty());
    }

    #[test]
    fn os_release() {
        let t = "NAME=\"Arch Linux\"\nPRETTY_NAME=\"Arch Linux\"\nID=arch\n";
        assert_eq!(
            valor_os_release(t, "PRETTY_NAME").as_deref(),
            Some("Arch Linux")
        );
        assert_eq!(valor_os_release(t, "ID").as_deref(), Some("arch"));
        assert_eq!(valor_os_release(t, "VERSION"), None);
    }
}
