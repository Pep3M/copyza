// SPDX-License-Identifier: GPL-3.0-or-later

//! Actualizaciones opcionales y firmadas (fase7 §5).
//!
//! 1. **Comprobar**: se baja `copyza-actualizacion.json` y su firma
//!    `.minisig` del último release de GitHub. La firma (minisign, Ed25519
//!    sobre el BLAKE2b del fichero) se verifica con la clave pública
//!    incrustada en el binario ([`clave_publica`]). Sin clave, no se
//!    comprueba nada.
//! 2. **Descargar**: el JSON firmado trae el SHA-256 y el tamaño de cada
//!    artefacto; lo descargado que no case se borra y no se usa.
//! 3. **Aplicar** según cómo se instaló ([`Instalacion`]): abrir el
//!    instalador (MSI, DMG), sustituir el ejecutable (AppImage, zip o tar
//!    portables) o, si lo instaló un gestor de paquetes, solo avisar.
//!
//! Nada de telemetría: la única petición es la descarga del JSON, igual
//! para todos, sin identificadores ni cabeceras propias, y solo si el usuario
//! lo activó (desactivado por defecto) o pulsó «Buscar ahora».

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::version::Version;

/// Nombre del JSON de actualizaciones en cada release.
pub const NOMBRE_MANIFIESTO: &str = "copyza-actualizacion.json";

/// Dirección del JSON del último release. `latest` no incluye borradores ni
/// releases marcados como «pre-release»: las betas se publican sin esa marca
/// (fase7 §8) para que les llegue a quienes ya usan la beta.
pub fn url_manifiesto() -> String {
    format!(
        "{}/releases/latest/download/{NOMBRE_MANIFIESTO}",
        crate::REPOSITORIO
    )
}

/// Tamaño máximo del JSON y de su firma: ni un servidor roto ni uno malicioso
/// llenan la memoria.
const MAX_MANIFIESTO: u64 = 256 * 1024;

/// Tamaño máximo de un artefacto (el más grande, el DMG universal, ronda los
/// 40 MiB).
const MAX_ARTEFACTO: u64 = 512 * 1024 * 1024;

/// Fichero, junto a los ejecutables, que dice cómo se instaló Copyza. Lo
/// escribe cada formato de paquete (`empaquetado/`).
pub const FICHERO_INSTALACION: &str = "copyza-instalacion";

/// Errores de las actualizaciones. Los mensajes van al usuario.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("esta compilación no trae clave para verificar actualizaciones")]
    SinClave,
    #[error("no se pudo descargar {url}: {motivo}")]
    Descarga { url: String, motivo: String },
    #[error("la firma de las actualizaciones no es válida: {0}")]
    Firma(String),
    #[error("el JSON de actualizaciones no es válido: {0}")]
    Manifiesto(String),
    #[error("no hay versión para este sistema ({0})")]
    SinArtefacto(String),
    #[error("lo descargado no coincide con lo firmado ({0})")]
    Huella(String),
    #[error("esta instalación se actualiza con {0}")]
    Gestionada(String),
    #[error("error de E/S: {0}")]
    Io(#[from] io::Error),
}

// ---------------------------------------------------------------------------
// Clave pública
// ---------------------------------------------------------------------------

/// Clave de `clave-publica.txt`, o la de `COPYZA_CLAVE_PUBLICA` al compilar.
const CLAVE_INCRUSTADA: &str = match option_env!("COPYZA_CLAVE_PUBLICA") {
    Some(c) => c,
    None => include_str!("../clave-publica.txt"),
};

/// La clave pública de las actualizaciones, si esta compilación trae una.
pub fn clave_publica() -> Option<minisign_verify::PublicKey> {
    leer_clave(CLAVE_INCRUSTADA)
}

/// Busca en `texto` la línea de una clave pública de minisign (la de base64;
/// las demás, comentarios, se ignoran).
pub fn leer_clave(texto: &str) -> Option<minisign_verify::PublicKey> {
    texto
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with("untrusted comment"))
        .find_map(|l| minisign_verify::PublicKey::from_base64(l).ok())
}

// ---------------------------------------------------------------------------
// El JSON firmado
// ---------------------------------------------------------------------------

/// `copyza-actualizacion.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifiesto {
    /// Versión publicada.
    pub version: String,
    /// Fecha (AAAA-MM-DD).
    #[serde(default)]
    pub fecha: String,
    /// Página del release, con las notas.
    #[serde(default)]
    pub notas: String,
    /// Por clave de [`Instalacion::clave_artefacto`].
    pub artefactos: BTreeMap<String, Artefacto>,
}

/// Un fichero del release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artefacto {
    /// Dirección de descarga.
    pub url: String,
    /// SHA-256 en hexadecimal.
    pub sha256: String,
    /// Tamaño en bytes.
    pub tamano: u64,
}

/// Verifica la firma de `json` y lo lee. La firma cubre el fichero entero,
/// así que las huellas de los artefactos quedan firmadas con él.
pub fn verificar_manifiesto(
    json: &[u8],
    firma: &str,
    clave: &minisign_verify::PublicKey,
) -> Result<Manifiesto, Error> {
    let firma =
        minisign_verify::Signature::decode(firma).map_err(|e| Error::Firma(e.to_string()))?;
    // Sin firmas «legacy» (sin prehash): minisign las hace así desde 0.10.
    clave
        .verify(json, &firma, false)
        .map_err(|e| Error::Firma(e.to_string()))?;
    let m: Manifiesto =
        serde_json::from_slice(json).map_err(|e| Error::Manifiesto(e.to_string()))?;
    m.version
        .parse::<Version>()
        .map_err(|e| Error::Manifiesto(e.to_string()))?;
    for a in m.artefactos.values() {
        if !a.url.starts_with("https://") {
            return Err(Error::Manifiesto(format!("dirección sin https: {}", a.url)));
        }
        if a.sha256.len() != 64 || !a.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::Manifiesto(format!(
                "SHA-256 mal formado: {}",
                a.sha256
            )));
        }
    }
    Ok(m)
}

/// Una versión más nueva que la actual.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Novedad {
    pub manifiesto: Manifiesto,
    /// El artefacto para esta instalación, si lo hay.
    pub artefacto: Option<Artefacto>,
}

impl Novedad {
    /// La versión nueva.
    pub fn version(&self) -> &str {
        &self.manifiesto.version
    }
}

/// `Some` si `m` es más nueva que `actual`. Un JSON viejo (o repetido) nunca
/// lleva a una versión anterior.
pub fn novedad(m: Manifiesto, actual: &str, inst: &Instalacion) -> Option<Novedad> {
    let nueva = m.version.parse::<Version>().ok()?;
    let actual = actual.parse::<Version>().ok()?;
    if nueva <= actual {
        return None;
    }
    let artefacto = inst
        .clave_artefacto()
        .and_then(|k| m.artefactos.get(&k).cloned());
    Some(Novedad {
        manifiesto: m,
        artefacto,
    })
}

// ---------------------------------------------------------------------------
// Descargas
// ---------------------------------------------------------------------------

/// Cómo se baja algo de la red. El de verdad es [`Curl`]; los tests usan uno
/// que copia ficheros locales.
pub trait Descargador {
    /// Baja `url` a `destino`, sin pasar de `maximo` bytes.
    fn bajar(&self, url: &str, destino: &Path, maximo: u64) -> Result<(), Error>;
}

/// `curl` del sistema (Windows 10 1803+, macOS y cualquier Linux). Así no
/// hace falta una pila TLS en Copyza: usa la del sistema, sus certificados y
/// su configuración de proxy. Que el servidor o la conexión mientan no
/// importa: lo que vale es la firma.
#[derive(Debug, Clone, Copy, Default)]
pub struct Curl;

impl Descargador for Curl {
    fn bajar(&self, url: &str, destino: &Path, maximo: u64) -> Result<(), Error> {
        let mal = |motivo: String| Error::Descarga {
            url: url.to_owned(),
            motivo,
        };
        let mut c = Command::new(if cfg!(windows) { "curl.exe" } else { "curl" });
        c.args(["--fail", "--location", "--silent", "--show-error"])
            // Solo https, también en las redirecciones (las de GitHub van a
            // objects.githubusercontent.com).
            .args(["--proto", "=https", "--proto-redir", "=https"])
            .args(["--connect-timeout", "20", "--max-time", "900"])
            .arg("--max-filesize")
            .arg(maximo.to_string())
            .arg("--output")
            .arg(destino)
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            c.creation_flags(CREATE_NO_WINDOW);
        }
        let o = c.output().map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                mal("no se encontró curl en el sistema".to_owned())
            } else {
                mal(e.to_string())
            }
        })?;
        if !o.status.success() {
            let _ = fs::remove_file(destino);
            return Err(mal(String::from_utf8_lossy(&o.stderr).trim().to_owned()));
        }
        Ok(())
    }
}

/// Lee un fichero pequeño de la red a memoria (pasando por `carpeta`).
fn leer(d: &dyn Descargador, url: &str, carpeta: &Path, nombre: &str) -> Result<Vec<u8>, Error> {
    let ruta = carpeta.join(nombre);
    d.bajar(url, &ruta, MAX_MANIFIESTO)?;
    let mut datos = Vec::new();
    fs::File::open(&ruta)?
        .take(MAX_MANIFIESTO + 1)
        .read_to_end(&mut datos)?;
    let _ = fs::remove_file(&ruta);
    if datos.len() as u64 > MAX_MANIFIESTO {
        return Err(Error::Manifiesto("demasiado grande".to_owned()));
    }
    Ok(datos)
}

/// Comprueba si hay una versión más nueva que [`crate::VERSION`]. `carpeta`
/// es una carpeta temporal donde dejar lo descargado.
pub fn comprobar(
    d: &dyn Descargador,
    clave: &minisign_verify::PublicKey,
    url: &str,
    actual: &str,
    inst: &Instalacion,
    carpeta: &Path,
) -> Result<Option<Novedad>, Error> {
    fs::create_dir_all(carpeta)?;
    let json = leer(d, url, carpeta, "manifiesto.json")?;
    let firma = leer(
        d,
        &format!("{url}.minisig"),
        carpeta,
        "manifiesto.json.minisig",
    )?;
    let firma = String::from_utf8(firma).map_err(|e| Error::Firma(e.to_string()))?;
    let m = verificar_manifiesto(&json, &firma, clave)?;
    Ok(novedad(m, actual, inst))
}

/// SHA-256 de un fichero, en hexadecimal.
pub fn sha256_fichero(ruta: &Path) -> io::Result<String> {
    let mut f = fs::File::open(ruta)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Baja el artefacto a `carpeta` y comprueba tamaño y SHA-256. Si no casan,
/// lo borra.
pub fn descargar(d: &dyn Descargador, a: &Artefacto, carpeta: &Path) -> Result<PathBuf, Error> {
    fs::create_dir_all(carpeta)?;
    let nombre = a
        .url
        .rsplit('/')
        .next()
        .filter(|n| !n.is_empty() && !n.contains(['\\', ':']) && *n != "." && *n != "..")
        .ok_or_else(|| Error::Manifiesto(format!("dirección sin nombre de fichero: {}", a.url)))?;
    let ruta = carpeta.join(nombre);
    d.bajar(&a.url, &ruta, a.tamano.min(MAX_ARTEFACTO))?;
    let tamano = fs::metadata(&ruta)?.len();
    let huella = sha256_fichero(&ruta)?;
    if tamano != a.tamano || !huella.eq_ignore_ascii_case(&a.sha256) {
        let _ = fs::remove_file(&ruta);
        return Err(Error::Huella(format!(
            "{nombre}: {tamano} bytes y SHA-256 {huella}"
        )));
    }
    Ok(ruta)
}

// ---------------------------------------------------------------------------
// Cómo se instaló y cómo se aplica
// ---------------------------------------------------------------------------

/// Cómo se instaló esta copia de Copyza.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Instalacion {
    /// Instalador MSI de Windows (también por winget).
    Msi,
    /// Zip portable de Windows.
    Portable,
    /// `Copyza.app` del DMG (también por Homebrew).
    MacApp,
    /// AppImage: la ruta del propio `.AppImage` (`$APPIMAGE`).
    AppImage(PathBuf),
    /// `.tar.gz` de Linux descomprimido a mano.
    Suelta,
    /// Lo actualiza otro: un gestor de paquetes (apt, dnf, pacman, Flatpak,
    /// Scoop…). Lleva su nombre.
    Gestionada(String),
    /// Compilada a mano: no se sabe; solo se avisa.
    Desconocida,
}

impl Instalacion {
    /// La de este proceso: `$APPIMAGE` o el fichero [`FICHERO_INSTALACION`]
    /// junto al ejecutable.
    pub fn detectar() -> Self {
        if let Some(a) = std::env::var_os("APPIMAGE").map(PathBuf::from)
            && a.is_absolute()
        {
            return Instalacion::AppImage(a);
        }
        if Path::new("/.flatpak-info").exists() {
            return Instalacion::Gestionada("Flatpak".to_owned());
        }
        let Some(carpeta) = carpeta_ejecutable() else {
            return Instalacion::Desconocida;
        };
        // En macOS el fichero va en Contents/Resources (junto a MacOS).
        let candidatos = [
            carpeta.join(FICHERO_INSTALACION),
            carpeta.join("../Resources").join(FICHERO_INSTALACION),
            carpeta.join("../share/copyza").join(FICHERO_INSTALACION),
        ];
        candidatos
            .iter()
            .find_map(|c| fs::read_to_string(c).ok())
            .map_or(Instalacion::Desconocida, |t| Self::de_marca(&t))
    }

    /// Lee el contenido del fichero de instalación: `msi`, `portable`,
    /// `macos-app`, `suelta` o `gestionada <nombre>`.
    pub fn de_marca(texto: &str) -> Self {
        let t = texto.trim();
        match t {
            "msi" => Instalacion::Msi,
            "portable" => Instalacion::Portable,
            "macos-app" => Instalacion::MacApp,
            "suelta" => Instalacion::Suelta,
            _ => match t.strip_prefix("gestionada") {
                Some(g) if !g.trim().is_empty() => Instalacion::Gestionada(g.trim().to_owned()),
                Some(_) => Instalacion::Gestionada("el gestor de paquetes".to_owned()),
                None => Instalacion::Desconocida,
            },
        }
    }

    /// Nombre para los informes de fallos.
    pub fn nombre(&self) -> String {
        match self {
            Instalacion::Msi => "MSI".to_owned(),
            Instalacion::Portable => "zip portable".to_owned(),
            Instalacion::MacApp => "Copyza.app".to_owned(),
            Instalacion::AppImage(_) => "AppImage".to_owned(),
            Instalacion::Suelta => "tar.gz".to_owned(),
            Instalacion::Gestionada(g) => g.clone(),
            Instalacion::Desconocida => "compilada a mano".to_owned(),
        }
    }

    /// Clave del artefacto en [`Manifiesto::artefactos`]: `None` si esta
    /// instalación no se actualiza sola.
    pub fn clave_artefacto(&self) -> Option<String> {
        let arq = std::env::consts::ARCH;
        let k = match self {
            Instalacion::Msi => format!("windows-{arq}-msi"),
            Instalacion::Portable => format!("windows-{arq}-zip"),
            Instalacion::MacApp => "macos-dmg".to_owned(),
            Instalacion::AppImage(_) => format!("linux-{arq}-appimage"),
            Instalacion::Suelta => format!("linux-{arq}-tar"),
            Instalacion::Gestionada(_) | Instalacion::Desconocida => return None,
        };
        Some(k)
    }
}

fn carpeta_ejecutable() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(Path::to_path_buf))
}

/// Qué se hizo al aplicar una actualización.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Aplicada {
    /// Se abrió el instalador (MSI o DMG): el usuario sigue en él.
    InstaladorAbierto,
    /// Se sustituyeron los ejecutables: vale al volver a abrir Copyza.
    Sustituida,
}

/// Aplica lo descargado (ya verificado por [`descargar`]).
pub fn aplicar(inst: &Instalacion, fichero: &Path) -> Result<Aplicada, Error> {
    match inst {
        Instalacion::Msi => {
            lanzar(Command::new("msiexec").arg("/i").arg(fichero))?;
            Ok(Aplicada::InstaladorAbierto)
        }
        Instalacion::MacApp => {
            lanzar(Command::new("open").arg(fichero))?;
            Ok(Aplicada::InstaladorAbierto)
        }
        Instalacion::AppImage(destino) => {
            sustituir(fichero, destino)?;
            Ok(Aplicada::Sustituida)
        }
        Instalacion::Portable | Instalacion::Suelta => {
            let carpeta = carpeta_ejecutable()
                .ok_or_else(|| io::Error::other("no se sabe dónde está el ejecutable"))?;
            sustituir_desde_archivo(fichero, &carpeta)?;
            Ok(Aplicada::Sustituida)
        }
        Instalacion::Gestionada(g) => Err(Error::Gestionada(g.clone())),
        Instalacion::Desconocida => Err(Error::Gestionada(
            "el mismo método con el que se compiló".to_owned(),
        )),
    }
}

fn lanzar(c: &mut Command) -> Result<(), Error> {
    c.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(())
}

/// Pone `nuevo` en lugar de `destino` sin dejarlo nunca a medias: se copia a
/// un temporal en la misma carpeta, se sincroniza y se renombra encima. En
/// Windows, un ejecutable en uso no se puede sobrescribir pero sí renombrar:
/// el viejo pasa a `.old` y se borra en el siguiente arranque
/// ([`limpiar_restos`]).
pub fn sustituir(nuevo: &Path, destino: &Path) -> Result<(), Error> {
    let carpeta = destino
        .parent()
        .ok_or_else(|| io::Error::other("destino sin carpeta"))?;
    let nombre = destino
        .file_name()
        .ok_or_else(|| io::Error::other("destino sin nombre"))?
        .to_string_lossy()
        .into_owned();
    let temporal = carpeta.join(format!(".{nombre}.copyza-nuevo"));
    fs::copy(nuevo, &temporal)?;
    // Con permiso de escritura: en Windows, FlushFileBuffers sobre un
    // fichero abierto solo para leer da «Acceso denegado».
    fs::OpenOptions::new()
        .write(true)
        .open(&temporal)?
        .sync_all()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&temporal, fs::Permissions::from_mode(0o755))?;
    }
    if cfg!(windows) && destino.exists() {
        let viejo = carpeta.join(format!("{nombre}.old"));
        let _ = fs::remove_file(&viejo);
        if let Err(e) = fs::rename(destino, &viejo) {
            let _ = fs::remove_file(&temporal);
            return Err(e.into());
        }
    }
    if let Err(e) = fs::rename(&temporal, destino) {
        let _ = fs::remove_file(&temporal);
        return Err(e.into());
    }
    Ok(())
}

/// Ejecutables que trae cada archivo portable.
fn ejecutables() -> [&'static str; 2] {
    if cfg!(windows) {
        ["copyza.exe", "copyza-app.exe"]
    } else {
        ["copyza", "copyza-app"]
    }
}

/// Descomprime el zip o el tar.gz en una carpeta temporal dentro de
/// `carpeta` (el mismo volumen, para renombrar) y sustituye cada ejecutable.
/// `tar` sabe abrir los dos formatos (en Windows, el bsdtar del sistema).
pub fn sustituir_desde_archivo(archivo: &Path, carpeta: &Path) -> Result<(), Error> {
    let temporal = carpeta.join(".copyza-actualizacion");
    let _ = fs::remove_dir_all(&temporal);
    fs::create_dir_all(&temporal)?;
    let resultado = (|| {
        let estado = Command::new(if cfg!(windows) { "tar.exe" } else { "tar" })
            .arg("-xf")
            .arg(archivo)
            .arg("-C")
            .arg(&temporal)
            .stdin(Stdio::null())
            .status()?;
        if !estado.success() {
            return Err(io::Error::other("no se pudo descomprimir la actualización").into());
        }
        // Primero se buscan todos: si falta alguno, no se toca nada.
        let mut pares = Vec::new();
        for e in ejecutables() {
            let nuevo = buscar(&temporal, e, 3)
                .ok_or_else(|| Error::Manifiesto(format!("el archivo no trae {e}")))?;
            pares.push((nuevo, carpeta.join(e)));
        }
        for (nuevo, destino) in pares {
            sustituir(&nuevo, &destino)?;
        }
        Ok(())
    })();
    let _ = fs::remove_dir_all(&temporal);
    resultado
}

/// Busca un fichero por nombre hasta `profundidad` carpetas abajo.
fn buscar(carpeta: &Path, nombre: &str, profundidad: u32) -> Option<PathBuf> {
    let directo = carpeta.join(nombre);
    if directo.is_file() {
        return Some(directo);
    }
    if profundidad == 0 {
        return None;
    }
    fs::read_dir(carpeta)
        .ok()?
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .find_map(|e| buscar(&e.path(), nombre, profundidad - 1))
}

/// Borra los `.old` que dejó una actualización en Windows. Se llama al
/// arrancar; si siguen en uso, ya se borrarán la próxima vez.
pub fn limpiar_restos() {
    let Some(carpeta) = carpeta_ejecutable() else {
        return;
    };
    for e in ejecutables() {
        let viejo = carpeta.join(format!("{e}.old"));
        if viejo.exists() {
            let _ = fs::remove_file(viejo);
        }
    }
}

// ---------------------------------------------------------------------------
// Preferencias
// ---------------------------------------------------------------------------

/// Cada cuánto se comprueba, como mucho, si está activado.
pub const INTERVALO: Duration = Duration::from_secs(24 * 3600);

/// `actualizaciones.json`, junto a `ajustes.json`: si se buscan y cuándo
/// fue la última vez. Aparte de los ajustes porque la fecha no es un ajuste
/// y cambia sola.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferencias {
    /// Buscar actualizaciones al abrir la ventana. **Desactivado por
    /// defecto** (fase7 §5.1).
    pub buscar: bool,
    /// Segundos desde 1970 de la última comprobación.
    pub ultima: Option<u64>,
}

/// Nombre del fichero de las preferencias.
pub const NOMBRE_PREFERENCIAS: &str = "actualizaciones.json";

impl Preferencias {
    /// Lee las preferencias; si no están o están mal, las de por defecto
    /// (desactivadas).
    pub fn cargar(ruta: &Path) -> Self {
        fs::read(ruta)
            .ok()
            .and_then(|t| serde_json::from_slice(&t).ok())
            .unwrap_or_default()
    }

    /// Las guarda (temporal y renombrar).
    pub fn guardar(&self, ruta: &Path) -> io::Result<()> {
        if let Some(c) = ruta.parent() {
            fs::create_dir_all(c)?;
        }
        let temporal = ruta.with_extension("json.tmp");
        let texto = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        fs::write(&temporal, texto)?;
        fs::rename(&temporal, ruta)
    }

    /// Si toca comprobar ahora: activado y hace más de [`INTERVALO`].
    pub fn toca(&self, ahora: SystemTime) -> bool {
        if !self.buscar {
            return false;
        }
        let ahora = ahora.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        match self.ultima {
            None => true,
            // Un reloj que va hacia atrás también cuenta como «toca».
            Some(u) => ahora < u || ahora - u >= INTERVALO.as_secs(),
        }
    }

    /// Apunta que se comprobó en `ahora`.
    pub fn apuntar(&mut self, ahora: SystemTime) {
        self.ultima = ahora.duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marcas_de_instalacion() {
        assert_eq!(Instalacion::de_marca("msi\n"), Instalacion::Msi);
        assert_eq!(Instalacion::de_marca("portable"), Instalacion::Portable);
        assert_eq!(Instalacion::de_marca("macos-app"), Instalacion::MacApp);
        assert_eq!(Instalacion::de_marca("suelta"), Instalacion::Suelta);
        assert_eq!(
            Instalacion::de_marca("gestionada apt o dnf\n"),
            Instalacion::Gestionada("apt o dnf".into())
        );
        assert_eq!(
            Instalacion::de_marca("gestionada"),
            Instalacion::Gestionada("el gestor de paquetes".into())
        );
        assert_eq!(Instalacion::de_marca("otra"), Instalacion::Desconocida);
        assert_eq!(
            Instalacion::Gestionada("Scoop".into()).clave_artefacto(),
            None
        );
        assert_eq!(
            Instalacion::MacApp.clave_artefacto().as_deref(),
            Some("macos-dmg")
        );
    }

    #[test]
    fn preferencias_desactivadas_por_defecto() {
        let p = Preferencias::default();
        assert!(!p.buscar);
        assert!(!p.toca(SystemTime::now()));
    }

    #[test]
    fn toca_una_vez_al_dia() {
        let t0 = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let mut p = Preferencias {
            buscar: true,
            ultima: None,
        };
        assert!(p.toca(t0));
        p.apuntar(t0);
        assert!(!p.toca(t0 + Duration::from_secs(3600)));
        assert!(p.toca(t0 + INTERVALO));
        assert!(p.toca(t0 - Duration::from_secs(10)));
    }

    #[test]
    fn la_clave_del_repositorio_se_lee_o_falta_sin_romper() {
        // Sin clave todavía: None, y la aplicación lo dice. Con clave, válida.
        let _ = clave_publica();
        assert!(leer_clave("# solo comentarios\n").is_none());
        assert!(leer_clave("RWQ-no-es-base64\n").is_none());
    }
}
