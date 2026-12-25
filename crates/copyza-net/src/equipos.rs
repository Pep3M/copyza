// SPDX-License-Identifier: GPL-3.0-or-later

//! Identidad de este equipo y equipos emparejados (fase5 §12).
//!
//! - **Identidad**: un par de claves Ed25519 y su certificado autofirmado,
//!   generados la primera vez y guardados en `<config>/identidad` con
//!   permisos 0600. La **huella** de un equipo es el BLAKE3 de su
//!   certificado: es lo que se fija al emparejar y lo que se comprueba en
//!   cada conexión (TLS mutuo sin autoridades de certificación).
//! - **Equipos**: `<config>/equipos.json`, con el nombre de este equipo, las
//!   carpetas que comparte y los equipos emparejados (nombre, huella fijada y
//!   última dirección conocida).
//!
//! `<config>` es la carpeta de configuración de Copyza (la misma que la de
//! `ajustes.json`): `$XDG_CONFIG_HOME/copyza` o `~/.config/copyza` en Linux,
//! `~/Library/Application Support/Copyza` en macOS y `%APPDATA%\Copyza` en
//! Windows.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::ErrorRed;
use crate::codec::{Escritor, Lector};

/// Huella de un equipo: BLAKE3 de su certificado.
pub type Huella = [u8; 32];

/// Nombre del fichero de la identidad.
pub const FICHERO_IDENTIDAD: &str = "identidad";
/// Nombre del fichero de los equipos.
pub const FICHERO_EQUIPOS: &str = "equipos.json";

/// Puerto UDP del agente que escucha (`copyza agent --escuchar`).
pub const PUERTO_AGENTE: u16 = 47017;
/// Puerto UDP del emparejamiento (`copyza equipos emparejar --esperar`).
pub const PUERTO_EMPAREJAR: u16 = 47018;

/// Cabecera del fichero de la identidad.
const MAGIA_IDENTIDAD: &[u8; 8] = b"CPZID\x00\x00\x01";

/// Carpeta de configuración de Copyza (ver el módulo).
pub fn carpeta_config() -> Option<PathBuf> {
    if cfg!(windows) {
        std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("Copyza"))
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join("Library/Application Support/Copyza"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|x| Path::new(x).is_absolute())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .map(|d| d.join("copyza"))
    }
}

/// Huella de un certificado.
pub fn huella_de(certificado: &[u8]) -> Huella {
    let h = copyza_hash::hash_bytes(copyza_hash::Algoritmo::Blake3, certificado);
    let mut v = [0u8; 32];
    let b = h.como_bytes();
    v[..b.len().min(32)].copy_from_slice(&b[..b.len().min(32)]);
    v
}

/// Huella en hexadecimal (64 caracteres).
pub fn huella_hex(h: &Huella) -> String {
    h.iter().map(|b| format!("{b:02x}")).collect()
}

/// Hexadecimal → huella.
pub fn huella_desde_hex(t: &str) -> Option<Huella> {
    if t.len() != 64 || !t.is_ascii() {
        return None;
    }
    let mut v = [0u8; 32];
    for (i, b) in v.iter_mut().enumerate() {
        *b = u8::from_str_radix(&t[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(v)
}

/// Huella corta para enseñar: los 8 primeros bytes en grupos de 4
/// caracteres («a1b2-c3d4-e5f6-0718»).
pub fn huella_corta(h: &Huella) -> String {
    let hex = huella_hex(h);
    let g: Vec<&str> = (0..4).map(|i| &hex[4 * i..4 * i + 4]).collect();
    g.join("-")
}

/// Nombre de este equipo: el del sistema (hostname).
pub fn nombre_del_sistema() -> String {
    #[cfg(unix)]
    {
        let mut buf = [0u8; 256];
        // SAFETY: `buf` es válido para escribir `buf.len()` bytes y
        // `gethostname` no escribe más; el resultado acaba en NUL o se
        // trunca, y se lee solo hasta el primer NUL.
        let r = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
        if r == 0 {
            let n = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
            let s = String::from_utf8_lossy(&buf[..n]).trim().to_owned();
            if !s.is_empty() {
                return s;
            }
        }
    }
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "equipo".to_owned())
}

/// La identidad de este equipo: clave privada (PKCS#8) y certificado (DER).
#[derive(Clone)]
pub struct Identidad {
    /// Clave privada Ed25519 en PKCS#8.
    pub clave: Vec<u8>,
    /// Certificado autofirmado en DER.
    pub certificado: Vec<u8>,
}

impl std::fmt::Debug for Identidad {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Nunca la clave privada.
        f.debug_struct("Identidad")
            .field("huella", &huella_corta(&self.huella()))
            .finish_non_exhaustive()
    }
}

impl Identidad {
    /// Una identidad nueva.
    pub fn generar() -> Result<Self, ErrorRed> {
        let par = rcgen::KeyPair::generate_for(&rcgen::PKCS_ED25519)
            .map_err(|e| ErrorRed::Local(format!("no se pudo generar la clave: {e}")))?;
        let params = rcgen::CertificateParams::new(vec!["copyza".to_owned()])
            .map_err(|e| ErrorRed::Local(format!("certificado: {e}")))?;
        let cert = params
            .self_signed(&par)
            .map_err(|e| ErrorRed::Local(format!("certificado: {e}")))?;
        Ok(Self {
            clave: par.serialize_der(),
            certificado: cert.der().to_vec(),
        })
    }

    /// Huella de esta identidad.
    pub fn huella(&self) -> Huella {
        huella_de(&self.certificado)
    }

    fn codificar(&self) -> Vec<u8> {
        let mut e = Escritor::nuevo();
        e.crudo(MAGIA_IDENTIDAD)
            .bytes(&self.clave)
            .bytes(&self.certificado);
        e.terminar()
    }

    fn decodificar(datos: &[u8]) -> Option<Self> {
        let resto = datos.strip_prefix(MAGIA_IDENTIDAD.as_slice())?;
        let mut l = Lector::nuevo(resto);
        Some(Self {
            clave: l.bytes().ok()?.to_vec(),
            certificado: l.bytes().ok()?.to_vec(),
        })
    }

    /// Lee la identidad de `carpeta`, o la crea la primera vez.
    pub fn cargar_o_crear(carpeta: &Path) -> Result<Self, ErrorRed> {
        if let Some(id) = Self::cargar(carpeta)? {
            return Ok(id);
        }
        let id = Self::generar()?;
        escribir_privado(&carpeta.join(FICHERO_IDENTIDAD), &id.codificar())?;
        Ok(id)
    }

    /// Lee la identidad de `carpeta` (`None` si aún no hay).
    pub fn cargar(carpeta: &Path) -> Result<Option<Self>, ErrorRed> {
        let ruta = carpeta.join(FICHERO_IDENTIDAD);
        match std::fs::read(&ruta) {
            Ok(d) => Self::decodificar(&d).map(Some).ok_or_else(|| {
                ErrorRed::Local(format!(
                    "la identidad de este equipo («{}») está dañada; si la borras se crea \
                     otra y hay que volver a emparejar los equipos",
                    ruta.display()
                ))
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(ErrorRed::Local(format!(
                "no se puede leer la identidad de este equipo: {e}"
            ))),
        }
    }
}

/// Escribe un fichero con permisos solo para el usuario (0600), de forma
/// atómica (temporal y renombrado).
fn escribir_privado(ruta: &Path, datos: &[u8]) -> Result<(), ErrorRed> {
    use std::io::Write;
    let carpeta = ruta
        .parent()
        .ok_or_else(|| ErrorRed::Local("ruta sin carpeta".into()))?;
    std::fs::create_dir_all(carpeta)
        .map_err(|e| ErrorRed::Local(format!("no se puede crear «{}»: {e}", carpeta.display())))?;
    let tmp = ruta.with_extension("tmp-copyza");
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let r = o
        .open(&tmp)
        .and_then(|mut f| {
            f.write_all(datos)?;
            f.sync_all()
        })
        .and_then(|()| std::fs::rename(&tmp, ruta));
    r.map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        ErrorRed::Local(format!("no se puede escribir «{}»: {e}", ruta.display()))
    })
}

/// Un equipo emparejado.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Equipo {
    /// Nombre con el que se le llama (`copyza://<nombre>/…`).
    pub nombre: String,
    /// Huella fijada, en hexadecimal.
    pub huella: String,
    /// Última dirección conocida (`ip:puerto` del agente).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direccion: Option<String>,
    /// Cuándo se emparejó (segundos desde 1970).
    #[serde(default)]
    pub emparejado: u64,
}

impl Equipo {
    /// La huella fijada.
    pub fn huella(&self) -> Option<Huella> {
        huella_desde_hex(&self.huella)
    }
}

/// `equipos.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Equipos {
    /// Nombre de este equipo para los demás (`None`: el del sistema).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nombre: Option<String>,
    /// Puerto del agente de este equipo (`None`: [`PUERTO_AGENTE`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub puerto: Option<u16>,
    /// Carpetas que comparte el agente de este equipo; la primera es la de
    /// por defecto. Vacío: `~/Copyza`.
    #[serde(default)]
    pub carpetas: Vec<PathBuf>,
    /// Equipos emparejados.
    #[serde(default)]
    pub equipos: Vec<Equipo>,
}

impl Equipos {
    /// Lee `equipos.json` de `carpeta` (vacío si no existe).
    pub fn cargar(carpeta: &Path) -> Result<Self, ErrorRed> {
        let ruta = carpeta.join(FICHERO_EQUIPOS);
        match std::fs::read(&ruta) {
            Ok(d) => serde_json::from_slice(&d).map_err(|e| {
                ErrorRed::Local(format!("«{}» no se puede leer: {e}", ruta.display()))
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(ErrorRed::Local(format!(
                "no se puede leer «{}»: {e}",
                ruta.display()
            ))),
        }
    }

    /// Guarda en `carpeta`.
    pub fn guardar(&self, carpeta: &Path) -> Result<(), ErrorRed> {
        let texto = serde_json::to_vec_pretty(self)
            .map_err(|e| ErrorRed::Local(format!("equipos: {e}")))?;
        escribir_privado(&carpeta.join(FICHERO_EQUIPOS), &texto)
    }

    /// Nombre de este equipo.
    pub fn nombre_propio(&self) -> String {
        self.nombre.clone().unwrap_or_else(nombre_del_sistema)
    }

    /// Puerto del agente de este equipo.
    pub fn puerto_propio(&self) -> u16 {
        self.puerto.unwrap_or(PUERTO_AGENTE)
    }

    /// El equipo con ese nombre.
    pub fn buscar(&self, nombre: &str) -> Option<&Equipo> {
        self.equipos.iter().find(|e| e.nombre == nombre)
    }

    /// El equipo con esa huella.
    pub fn por_huella(&self, h: &Huella) -> Option<&Equipo> {
        self.equipos.iter().find(|e| e.huella().as_ref() == Some(h))
    }

    /// Fija un equipo tras emparejarlo. Si ya estaba (misma huella), se
    /// actualiza; si su nombre lo usa otro equipo, se le añade « (2)»…
    /// Devuelve el nombre con el que queda.
    pub fn fijar(&mut self, nombre: &str, huella: &Huella, direccion: Option<String>) -> String {
        let hex = huella_hex(huella);
        let ahora = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        self.equipos.retain(|e| e.huella != hex);
        let base = limpiar_nombre(nombre);
        let mut elegido = base.clone();
        let mut n = 2;
        while self.buscar(&elegido).is_some() {
            elegido = format!("{base} ({n})");
            n += 1;
        }
        self.equipos.push(Equipo {
            nombre: elegido.clone(),
            huella: hex,
            direccion,
            emparejado: ahora,
        });
        elegido
    }

    /// Olvida un equipo. `true` si estaba.
    pub fn olvidar(&mut self, nombre: &str) -> bool {
        let antes = self.equipos.len();
        self.equipos.retain(|e| e.nombre != nombre);
        self.equipos.len() != antes
    }

    /// Las carpetas que comparte este equipo, con su nombre.
    pub fn raices(&self) -> Vec<crate::Raiz> {
        let carpetas = if self.carpetas.is_empty() {
            carpeta_compartida_por_defecto().into_iter().collect()
        } else {
            self.carpetas.clone()
        };
        raices_de(&carpetas)
    }
}

/// Carpetas → raíces con nombre (el último componente; si se repite, se
/// añade « (2)»…).
pub fn raices_de(carpetas: &[PathBuf]) -> Vec<crate::Raiz> {
    let mut v: Vec<crate::Raiz> = Vec::new();
    for c in carpetas {
        let base = c
            .file_name()
            .map_or_else(|| "raiz".to_owned(), |n| n.to_string_lossy().into_owned());
        let mut nombre = base.clone();
        let mut n = 2;
        while v.iter().any(|r| r.nombre == nombre) {
            nombre = format!("{base} ({n})");
            n += 1;
        }
        v.push(crate::Raiz {
            nombre,
            ruta: c.clone(),
        });
    }
    v
}

/// `~/Copyza`: la carpeta compartida si no se configura otra.
pub fn carpeta_compartida_por_defecto() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|h| PathBuf::from(h).join("Copyza"))
}

/// Nombre de un equipo tal como se guarda: sin `/`, `:` ni `@` (separan la
/// ruta `copyza://nombre/…`), sin controles y de 64 caracteres como mucho.
pub fn limpiar_nombre(nombre: &str) -> String {
    let n: String = nombre
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '/' | '\\' | ':' | '@'))
        .take(64)
        .collect();
    let n = n.trim().to_owned();
    if n.is_empty() { "equipo".to_owned() } else { n }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identidad_persistente_y_privada() {
        let d = tempfile::tempdir().unwrap();
        let a = Identidad::cargar_o_crear(d.path()).ok();
        let b = Identidad::cargar_o_crear(d.path()).ok();
        assert!(a.is_some());
        assert_eq!(
            a.as_ref().map(Identidad::huella),
            b.as_ref().map(Identidad::huella)
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let m = std::fs::metadata(d.path().join(FICHERO_IDENTIDAD))
                .map(|m| m.permissions().mode() & 0o777)
                .ok();
            assert_eq!(m, Some(0o600));
        }
    }

    #[test]
    fn fijar_olvidar_y_nombres_repetidos() {
        let mut e = Equipos::default();
        let n1 = e.fijar("sobre/mesa", &[1; 32], None);
        assert_eq!(n1, "sobremesa");
        let n2 = e.fijar("sobremesa", &[2; 32], Some("10.0.0.2:47017".into()));
        assert_eq!(n2, "sobremesa (2)");
        // Volver a emparejar el mismo equipo lo actualiza, no lo duplica.
        e.fijar("sobremesa", &[1; 32], None);
        assert_eq!(e.equipos.len(), 2);
        assert!(e.por_huella(&[2; 32]).is_some());
        assert!(e.olvidar("sobremesa (2)"));
        assert!(e.por_huella(&[2; 32]).is_none());
        let h = [0xab; 32];
        assert_eq!(huella_desde_hex(&huella_hex(&h)), Some(h));
        assert_eq!(huella_corta(&h), "abab-abab-abab-abab");
    }
}
