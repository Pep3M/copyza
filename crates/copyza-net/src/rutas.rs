// SPDX-License-Identifier: GPL-3.0-or-later

//! Rutas en el protocolo y especificaciones remotas (`usuario@host:ruta`).
//!
//! En el protocolo una ruta relativa es una lista de componentes separados por
//! `/`. En Unix, cada componente son los bytes del nombre tal cual (puede no
//! ser UTF-8); en Windows, su UTF-8. El receptor **no se fía** de lo que le
//! llega: un emisor malicioso (o un agente remoto comprometido, cuando el
//! origen es remoto) podría intentar escribir fuera del destino con `..`, una
//! ruta absoluta o un separador escondido en un nombre. [`a_ruta_local`]
//! rechaza todo eso.

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

use crate::ErrorRed;

/// Ruta relativa → bytes del protocolo. `None` si en Windows algún
/// componente no es Unicode válido.
pub fn a_protocolo(relativa: &Path) -> Option<Vec<u8>> {
    let mut v = Vec::new();
    for c in relativa.components() {
        let Component::Normal(nombre) = c else {
            continue;
        };
        if !v.is_empty() {
            v.push(b'/');
        }
        v.extend_from_slice(&bytes_de(nombre)?);
    }
    Some(v)
}

/// Un nombre o una ruta del sistema → bytes del protocolo.
pub fn bytes_de(nombre: &std::ffi::OsStr) -> Option<Vec<u8>> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Some(nombre.as_bytes().to_vec())
    }
    #[cfg(not(unix))]
    {
        nombre.to_str().map(|s| s.as_bytes().to_vec())
    }
}

/// Bytes del protocolo → nombre del sistema.
pub fn os_de(bytes: &[u8]) -> Result<OsString, ErrorRed> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Ok(std::ffi::OsStr::from_bytes(bytes).to_os_string())
    }
    #[cfg(not(unix))]
    {
        std::str::from_utf8(bytes).map(OsString::from).map_err(|_| {
            ErrorRed::Local("nombre que no es UTF-8 en un sistema que lo exige".into())
        })
    }
}

/// Bytes del protocolo → ruta relativa segura (solo componentes normales).
pub fn a_ruta_local(bytes: &[u8]) -> Result<PathBuf, String> {
    if bytes.is_empty() {
        return Err("ruta vacía".to_owned());
    }
    let mut ruta = PathBuf::new();
    for componente in bytes.split(|b| *b == b'/') {
        if componente.is_empty() || componente == b"." || componente == b".." {
            return Err(format!(
                "ruta no válida «{}»",
                String::from_utf8_lossy(bytes)
            ));
        }
        if componente.contains(&0) || (cfg!(windows) && componente.contains(&b'\\')) {
            return Err(format!(
                "nombre no válido «{}»",
                String::from_utf8_lossy(componente)
            ));
        }
        let nombre = os_de(componente).map_err(|e| e.to_string())?;
        let mut c = Path::new(&nombre).components();
        // Un componente tiene que ser exactamente un nombre normal (en Windows,
        // «C:» sería un prefijo).
        match (c.next(), c.next()) {
            (Some(Component::Normal(_)), None) => {}
            _ => {
                return Err(format!(
                    "nombre no válido «{}»",
                    String::from_utf8_lossy(componente)
                ));
            }
        }
        ruta.push(nombre);
    }
    Ok(ruta)
}

/// Un extremo remoto de `copyza cp`: `[usuario@]host:ruta`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remoto {
    /// `usuario@host` o `host`, tal cual se pasa a ssh.
    pub destino_ssh: String,
    /// Ruta en el otro equipo (relativa a su carpeta personal si no es
    /// absoluta).
    pub ruta: String,
}

/// Interpreta una ruta de la línea de órdenes como remota, al estilo de
/// rsync y scp: `host:ruta`, `usuario@host:ruta` o `usuario@[::1]:ruta`.
///
/// No es remota si no hay `:` antes del primer `/`, si existe en local tal
/// cual (para un fichero llamado `a:b`, escribe `./a:b`) o, en Windows, si
/// es una letra de unidad (`C:\…`).
pub fn remoto(ruta: &Path) -> Option<Remoto> {
    let texto = ruta.to_str()?;
    if ruta.exists() || texto.starts_with(PREFIJO_EQUIPO) {
        return None;
    }
    let (host, resto) = if let Some(abre) = texto.find('[') {
        // usuario@[ipv6]:ruta
        let cierra = texto.find("]:")?;
        if abre > cierra || texto[..abre].contains(['/', ':']) {
            return None;
        }
        (&texto[..=cierra], &texto[cierra + 2..])
    } else {
        let dos_puntos = texto.find(':')?;
        let host = &texto[..dos_puntos];
        if host.contains(['/', '\\']) || host.is_empty() {
            return None;
        }
        (host, &texto[dos_puntos + 1..])
    };
    let solo_host = host.rsplit('@').next().unwrap_or(host);
    if solo_host.is_empty() || host.ends_with('@') {
        return None;
    }
    // Letra de unidad de Windows: «C:\…» o «C:/…».
    if cfg!(windows) && solo_host.len() == 1 && host.len() == 1 {
        return None;
    }
    Some(Remoto {
        destino_ssh: host.to_owned(),
        ruta: if resto.is_empty() {
            ".".to_owned()
        } else {
            resto.to_owned()
        },
    })
}

/// Prefijo de las rutas de los equipos emparejados.
pub const PREFIJO_EQUIPO: &str = "copyza://";

/// Una ruta en un equipo emparejado: `copyza://equipo/ruta`, o
/// `copyza://equipo@ip:puerto/ruta` para no depender del descubrimiento.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnEquipo {
    /// Nombre del equipo, como se emparejó.
    pub nombre: String,
    /// Dirección explícita (`ip:puerto`, `[ipv6]:puerto` o `ip`).
    pub direccion: Option<String>,
    /// Ruta dentro de sus carpetas compartidas («Carpeta/sub/…»; vacía: la
    /// primera carpeta).
    pub ruta: String,
}

/// Interpreta `copyza://equipo[@dirección]/ruta`.
pub fn en_equipo(ruta: &Path) -> Option<EnEquipo> {
    let texto = ruta.to_str()?.strip_prefix(PREFIJO_EQUIPO)?;
    let (equipo, resto) = match texto.find('/') {
        Some(i) => (&texto[..i], &texto[i + 1..]),
        None => (texto, ""),
    };
    let (nombre, direccion) = match equipo.split_once('@') {
        Some((n, d)) => (n, Some(d.to_owned())),
        None => (equipo, None),
    };
    if nombre.is_empty() || direccion.as_deref() == Some("") {
        return None;
    }
    Some(EnEquipo {
        nombre: nombre.to_owned(),
        direccion,
        ruta: resto.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rutas_de_equipos() {
        assert_eq!(
            en_equipo(Path::new("copyza://sobremesa/Copyza/fotos/")),
            Some(EnEquipo {
                nombre: "sobremesa".into(),
                direccion: None,
                ruta: "Copyza/fotos/".into()
            })
        );
        let e = en_equipo(Path::new("copyza://portatil@127.0.0.1:47017")).unwrap();
        assert_eq!(e.direccion.as_deref(), Some("127.0.0.1:47017"));
        assert_eq!(e.ruta, "");
        assert!(en_equipo(Path::new("copyza:///x")).is_none());
        assert!(en_equipo(Path::new("equipo:/x")).is_none());
        // No es una ruta de SSH.
        assert!(remoto(Path::new("copyza://sobremesa/x")).is_none());
    }

    #[test]
    fn rutas_seguras() {
        assert_eq!(
            a_ruta_local(b"Fotos/2024/a.jpg").ok(),
            Some(PathBuf::from("Fotos").join("2024").join("a.jpg"))
        );
        for mala in [
            &b""[..],
            b"/etc/passwd",
            b"a/../../b",
            b"..",
            b"a//b",
            b"a/./b",
            b"a/",
            b"a\0b",
        ] {
            assert!(
                a_ruta_local(mala).is_err(),
                "{:?}",
                String::from_utf8_lossy(mala)
            );
        }
    }

    #[test]
    fn ida_y_vuelta() {
        let r = Path::new("a").join("b c").join("ñ.txt");
        let b = a_protocolo(&r).unwrap();
        assert_eq!(b, "a/b c/ñ.txt".as_bytes());
        assert_eq!(a_ruta_local(&b).unwrap(), r);
    }

    #[test]
    fn especificaciones_remotas() {
        let r = remoto(Path::new("pepe@nas:/srv/copias")).unwrap();
        assert_eq!(r.destino_ssh, "pepe@nas");
        assert_eq!(r.ruta, "/srv/copias");
        let r = remoto(Path::new("nas:")).unwrap();
        assert_eq!(r.ruta, ".");
        let r = remoto(Path::new("pepe@[fe80::1]:datos/x")).unwrap();
        assert_eq!(r.destino_ssh, "pepe@[fe80::1]");
        assert_eq!(r.ruta, "datos/x");
        assert!(remoto(Path::new("./a:b")).is_none());
        assert!(remoto(Path::new("/tmp/a:b")).is_none());
        assert!(remoto(Path::new("sin_dos_puntos")).is_none());
        assert!(remoto(Path::new(":ruta")).is_none());
        assert!(remoto(Path::new("pepe@:ruta")).is_none());
    }
}
