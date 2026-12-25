// SPDX-License-Identifier: GPL-3.0-or-later

//! Integración con Explorador, Finder, Nautilus, Dolphin, Thunar y Nemo
//! (Fase 4, `docs/diseno/fase4.md`).
//!
//! Todo lo que se instala es **del usuario** (su carpeta personal o
//! `HKEY_CURRENT_USER`), sin permisos de administrador, y lleva la marca
//! [`MARCA`]: `quitar` solo borra lo que la lleva, así que lo del usuario
//! queda como estaba aunque tenga el mismo nombre.
//!
//! - [`Gestor::Escritorio`]: el `.desktop` de la aplicación (menús de Linux,
//!   «Abrir con» y soltar sobre su icono).
//! - [`Gestor::Nautilus`], [`Gestor::Dolphin`], [`Gestor::Thunar`] y
//!   [`Gestor::Nemo`]: acciones del menú contextual.
//! - [`Gestor::Finder`]: Servicios («acciones rápidas») de macOS.
//! - [`Gestor::Explorador`]: verbos del menú contextual en el registro y, si
//!   se pide, la sustitución de Ctrl+V del Explorador ([`explorador`]).
//!
//! Lo que es de ficheros (todo menos el Explorador) se puede instalar en
//! cualquier sistema, para probarlo con un `HOME` temporal.

mod comillas;
pub mod dropfiles;
mod ficheros;
mod finder;
mod freedesktop;
mod thunar;

#[cfg(windows)]
pub mod explorador;

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

pub use finder::info_plist_paquete;

/// Marca de todo lo que instala Copyza. En los `.desktop` es una clave
/// propia (las que empiezan por `X-` se permiten); en los scripts, un
/// comentario; en `uca.xml`, el principio del `unique-id`.
pub const MARCA: &str = "X-Copyza-Integracion";

/// Dónde se integra Copyza.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Gestor {
    /// `copyza.desktop`: la aplicación en los menús, «Abrir con» y soltar
    /// ficheros sobre su icono (Linux y BSD).
    Escritorio,
    /// GNOME Files: extensión de nautilus-python si está, scripts si no.
    Nautilus,
    /// KDE: menú de servicio en `kio/servicemenus`.
    Dolphin,
    /// Xfce: acciones propias en `Thunar/uca.xml`.
    Thunar,
    /// Cinnamon: acciones en `nemo/actions`.
    Nemo,
    /// macOS: Servicios de Finder en `~/Library/Services`.
    Finder,
    /// Windows: menú contextual y, si se pide, el pegado del Explorador.
    Explorador,
}

impl Gestor {
    /// Todos, en el orden en que se enseñan.
    pub const TODOS: [Gestor; 7] = [
        Gestor::Escritorio,
        Gestor::Nautilus,
        Gestor::Dolphin,
        Gestor::Thunar,
        Gestor::Nemo,
        Gestor::Finder,
        Gestor::Explorador,
    ];

    /// Nombre para la CLI.
    pub fn nombre(self) -> &'static str {
        match self {
            Gestor::Escritorio => "escritorio",
            Gestor::Nautilus => "nautilus",
            Gestor::Dolphin => "dolphin",
            Gestor::Thunar => "thunar",
            Gestor::Nemo => "nemo",
            Gestor::Finder => "finder",
            Gestor::Explorador => "explorador",
        }
    }

    /// Los de este sistema.
    pub fn de_este_sistema() -> &'static [Gestor] {
        if cfg!(windows) {
            &[Gestor::Explorador]
        } else if cfg!(target_os = "macos") {
            &[Gestor::Finder]
        } else {
            &[
                Gestor::Escritorio,
                Gestor::Nautilus,
                Gestor::Dolphin,
                Gestor::Thunar,
                Gestor::Nemo,
            ]
        }
    }

    /// Si el gestor está en este equipo: su programa en el `PATH` (los de
    /// Linux) o el sistema que toca.
    pub fn detectado(self) -> bool {
        match self {
            // Con un paquete del sistema (.deb, .rpm, AUR) ya hay un
            // `.desktop` en /usr/share/applications (fase7 §4.2): otro del
            // usuario saldría repetido en los menús.
            Gestor::Escritorio => {
                !cfg!(any(windows, target_os = "macos")) && !hay_desktop_del_sistema()
            }
            Gestor::Finder => cfg!(target_os = "macos"),
            Gestor::Explorador => cfg!(windows),
            Gestor::Nautilus => en_el_path("nautilus"),
            Gestor::Dolphin => en_el_path("dolphin"),
            Gestor::Thunar => en_el_path("thunar"),
            Gestor::Nemo => en_el_path("nemo"),
        }
    }
}

impl fmt::Display for Gestor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.nombre())
    }
}

/// Nombre del `.desktop` que instalan los paquetes (el id de AppStream y de
/// Flatpak).
pub const DESKTOP_DEL_PAQUETE: &str = "io.github.pep3m.copyza.desktop";

/// Si algún paquete puso ya el `.desktop` de Copyza en `$XDG_DATA_DIRS`.
fn hay_desktop_del_sistema() -> bool {
    let dirs = std::env::var_os("XDG_DATA_DIRS")
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    std::env::split_paths(&dirs)
        .filter(|d| d.is_absolute())
        .any(|d| d.join("applications").join(DESKTOP_DEL_PAQUETE).is_file())
}

fn en_el_path(programa: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(programa).is_file()))
}

/// Idioma de los textos de los menús.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Idioma {
    /// Español.
    Es,
    /// Inglés.
    En,
}

impl Idioma {
    /// El del sistema: `LC_ALL`, `LC_MESSAGES` o `LANG` si están (Linux), o
    /// el de la configuración regional (Windows y macOS). Español si empieza
    /// por `es`; inglés si no.
    pub fn del_sistema() -> Self {
        let de_entorno = ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .filter_map(|v| std::env::var(v).ok())
            .find(|v| !v.is_empty());
        let etiqueta = de_entorno.or_else(sys_locale::get_locale);
        match etiqueta {
            Some(e) if e.to_ascii_lowercase().starts_with("es") => Idioma::Es,
            _ => Idioma::En,
        }
    }
}

/// Dónde se instala y con qué programa.
#[derive(Debug, Clone)]
pub struct Entorno {
    /// `copyza-app`, absoluto. Las acciones lo lanzan con sus argumentos
    /// (`--nueva`, `--mover`, `--pegar-en`).
    pub app: PathBuf,
    /// Idioma de los menús.
    pub idioma: Idioma,
    /// Carpeta personal (para `~/Library/Services` en macOS).
    pub home: PathBuf,
    /// `$XDG_DATA_HOME` (`~/.local/share`).
    pub datos: PathBuf,
    /// `$XDG_CONFIG_HOME` (`~/.config`).
    pub config: PathBuf,
    /// `$XDG_CONFIG_DIRS` (`/etc/xdg`): de ahí se copia el `uca.xml` del
    /// sistema si el usuario no tiene el suyo.
    pub config_sistema: Vec<PathBuf>,
    /// Si nautilus-python está instalado: extensión en vez de scripts.
    pub nautilus_python: bool,
    /// Avisar al sistema tras instalar o quitar (`pbs -update` en macOS) y
    /// arrancar el pegado del Explorador. Nunca en los tests.
    pub refrescar: bool,
    /// Claves del registro (en los tests, bajo una clave de pruebas).
    #[cfg(windows)]
    pub registro: explorador::Raices,
}

impl Entorno {
    /// El del usuario que ejecuta, con las variables de XDG y sus valores por
    /// defecto. En Windows, `COPYZA_PRUEBAS_REGISTRO` (una subclave de
    /// `HKEY_CURRENT_USER\Software`) lleva el registro a una clave de pruebas.
    pub fn del_sistema(app: PathBuf) -> Result<Self, Error> {
        let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or(Error::SinCarpetaPersonal)?;
        let xdg = |var: &str, defecto: &str| {
            std::env::var_os(var)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .unwrap_or_else(|| home.join(defecto))
        };
        let datos = if cfg!(target_os = "macos") {
            home.join("Library/Application Support")
        } else {
            xdg("XDG_DATA_HOME", ".local/share")
        };
        let config_sistema = std::env::var_os("XDG_CONFIG_DIRS")
            .map(|v| {
                std::env::split_paths(&v)
                    .filter(|p| p.is_absolute())
                    .collect::<Vec<_>>()
            })
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| vec![PathBuf::from("/etc/xdg")]);
        Ok(Self {
            app,
            idioma: Idioma::del_sistema(),
            config: xdg("XDG_CONFIG_HOME", ".config"),
            datos,
            home,
            config_sistema,
            nautilus_python: freedesktop::hay_nautilus_python(),
            refrescar: true,
            #[cfg(windows)]
            registro: match std::env::var("COPYZA_PRUEBAS_REGISTRO") {
                Ok(p) if !p.is_empty() => explorador::Raices::de_pruebas(&p),
                _ => explorador::Raices::default(),
            },
        })
    }

    /// Para los tests: todo dentro de `raiz`, sin tocar el sistema.
    pub fn de_pruebas(raiz: &Path, app: PathBuf) -> Self {
        Self {
            app,
            idioma: Idioma::Es,
            home: raiz.join("home"),
            datos: raiz.join("home/.local/share"),
            config: raiz.join("home/.config"),
            config_sistema: vec![raiz.join("etc/xdg")],
            nautilus_python: false,
            refrescar: false,
            #[cfg(windows)]
            registro: explorador::Raices::default(),
        }
    }

    /// La ruta de `copyza-app` como texto, comprobada: absoluta, UTF-8 y sin
    /// caracteres de control (irían a parar a ficheros de configuración).
    fn app_texto(&self) -> Result<&str, Error> {
        let texto = self
            .app
            .to_str()
            .ok_or_else(|| Error::AppNoValida(self.app.clone()))?;
        if !self.app.is_absolute() || texto.chars().any(char::is_control) {
            return Err(Error::AppNoValida(self.app.clone()));
        }
        Ok(texto)
    }
}

/// Opciones de `instalar`.
#[derive(Debug, Clone, Copy, Default)]
pub struct Opciones {
    /// Explorador: que Ctrl+V con ficheros copiados pegue con Copyza
    /// (fase4 §3.3). Desactivado por defecto.
    pub sustituir_pegado: bool,
}

/// Cómo está instalado un gestor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Estado {
    /// No hay nada de Copyza.
    No,
    /// Falta algo (o algo se quitó a mano): `instalar` lo completa.
    Parcial,
    /// Todo puesto.
    Si,
}

/// Estado y su detalle.
#[derive(Debug, Clone)]
pub struct Informe {
    /// Cómo está.
    pub estado: Estado,
    /// Una línea por pieza: qué es y si está.
    pub detalle: Vec<String>,
}

/// Lo que puede fallar.
#[derive(Debug)]
pub enum Error {
    /// Sin `HOME` (o `USERPROFILE`) absoluto.
    SinCarpetaPersonal,
    /// La ruta de `copyza-app` no se puede poner en un menú.
    AppNoValida(PathBuf),
    /// El gestor no es de este sistema (el Explorador fuera de Windows).
    NoDisponible(Gestor),
    /// Error de E/S en una ruta (o clave del registro).
    Io(String, io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::SinCarpetaPersonal => f.write_str("no se sabe cuál es la carpeta personal"),
            Error::AppNoValida(p) => write!(
                f,
                "la ruta de copyza-app no vale para un menú (tiene que ser absoluta, UTF-8 y sin \
                 saltos de línea): {}",
                p.display()
            ),
            Error::NoDisponible(g) => write!(f, "{g} no es de este sistema"),
            Error::Io(donde, e) => write!(f, "{donde}: {e}"),
        }
    }
}

impl std::error::Error for Error {}

fn io_en(ruta: &Path) -> impl FnOnce(io::Error) -> Error + '_ {
    move |e| Error::Io(ruta.display().to_string(), e)
}

/// Instala la integración con `gestor`. Se puede repetir: reescribe lo suyo
/// (por ejemplo, si `copyza-app` cambió de sitio). Devuelve una línea por
/// cosa escrita.
pub fn instalar(e: &Entorno, gestor: Gestor, o: &Opciones) -> Result<Vec<String>, Error> {
    match gestor {
        Gestor::Thunar => thunar::instalar(e),
        Gestor::Explorador => explorador_instalar(e, o),
        _ => {
            let hechos = ficheros::instalar(e, &piezas(e, gestor)?)?;
            if gestor == Gestor::Finder {
                finder::refrescar(e);
            }
            Ok(hechos)
        }
    }
}

/// Quita lo que instaló [`instalar`] y deja lo demás como estaba. Lo que
/// tiene el nombre de Copyza pero no su marca se deja (y se dice).
pub fn quitar(e: &Entorno, gestor: Gestor) -> Result<Vec<String>, Error> {
    match gestor {
        Gestor::Thunar => thunar::quitar(e),
        Gestor::Explorador => explorador_quitar(e),
        _ => {
            let hechos = ficheros::quitar(e, &piezas(e, gestor)?)?;
            if gestor == Gestor::Finder {
                finder::refrescar(e);
            }
            Ok(hechos)
        }
    }
}

/// Cómo está la integración con `gestor`.
pub fn estado(e: &Entorno, gestor: Gestor) -> Result<Informe, Error> {
    match gestor {
        Gestor::Thunar => thunar::estado(e),
        Gestor::Explorador => explorador_estado(e),
        _ => Ok(ficheros::estado(&piezas(e, gestor)?)),
    }
}

/// Los ficheros de un gestor que se instala con ficheros enteros.
fn piezas(e: &Entorno, gestor: Gestor) -> Result<Vec<ficheros::Fichero>, Error> {
    match gestor {
        Gestor::Escritorio => freedesktop::escritorio(e),
        Gestor::Nautilus => freedesktop::nautilus(e),
        Gestor::Dolphin => freedesktop::dolphin(e),
        Gestor::Nemo => freedesktop::nemo(e),
        Gestor::Finder => finder::servicios(e),
        Gestor::Thunar | Gestor::Explorador => Err(Error::NoDisponible(gestor)),
    }
}

#[cfg(windows)]
fn explorador_instalar(e: &Entorno, o: &Opciones) -> Result<Vec<String>, Error> {
    explorador::instalar(e, o)
}
#[cfg(windows)]
fn explorador_quitar(e: &Entorno) -> Result<Vec<String>, Error> {
    explorador::quitar(e)
}
#[cfg(windows)]
fn explorador_estado(e: &Entorno) -> Result<Informe, Error> {
    explorador::estado(e)
}
#[cfg(not(windows))]
fn explorador_instalar(_: &Entorno, _: &Opciones) -> Result<Vec<String>, Error> {
    Err(Error::NoDisponible(Gestor::Explorador))
}
#[cfg(not(windows))]
fn explorador_quitar(_: &Entorno) -> Result<Vec<String>, Error> {
    Err(Error::NoDisponible(Gestor::Explorador))
}
#[cfg(not(windows))]
fn explorador_estado(_: &Entorno) -> Result<Informe, Error> {
    Err(Error::NoDisponible(Gestor::Explorador))
}

/// Textos de los menús.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Textos {
    pub copiar: &'static str,
    pub mover: &'static str,
    pub aqui: &'static str,
    // Solo los usa el Explorador.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub pegar: &'static str,
    #[cfg_attr(not(windows), allow(dead_code))]
    pub mover_aqui: &'static str,
    pub comentario: &'static str,
    pub generico: &'static str,
}

impl Textos {
    pub(crate) fn de(idioma: Idioma) -> Self {
        match idioma {
            Idioma::Es => Self {
                copiar: "Copiar con Copyza…",
                mover: "Mover con Copyza…",
                aqui: "Copiar aquí con Copyza…",
                pegar: "Pegar con Copyza",
                mover_aqui: "Mover aquí con Copyza",
                comentario: "Copia, mueve y verifica ficheros",
                generico: "Copiador de ficheros",
            },
            Idioma::En => Self {
                copiar: "Copy with Copyza…",
                mover: "Move with Copyza…",
                aqui: "Copy here with Copyza…",
                pegar: "Paste with Copyza",
                mover_aqui: "Move here with Copyza",
                comentario: "Copy, move and verify files",
                generico: "File copier",
            },
        }
    }
}
