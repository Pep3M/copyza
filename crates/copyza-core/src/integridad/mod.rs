// SPDX-License-Identifier: GPL-3.0-or-later

//! Integridad avanzada (Fase 8, `docs/diseno/fase8.md`): manifiestos de una
//! carpeta, registros de recuperación estilo PAR2, rescate de discos dañados
//! y espejo con vista previa obligatoria de borrados.
//!
//! Nada de esto pasa por el camino de la copia normal: son funciones
//! síncronas que usan `std::fs` directamente (el espejo usa el [`Motor`] para
//! las copias). La regla común es la del proyecto: ninguna sobrescribe ni
//! borra un dato bueno, ni siquiera ante un fallo a mitad.
//!
//! [`Motor`]: crate::Motor

pub mod espejo;
pub mod manifiesto;
pub mod recuperacion;
pub mod rescate;

use std::ffi::OsStr;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

/// Errores de las funciones de integridad.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ErrorIntegridad {
    /// Error de E/S con la ruta afectada.
    #[error("«{}»: {fuente}", ruta.display())]
    Io {
        /// Ruta afectada.
        ruta: PathBuf,
        /// Error del sistema.
        #[source]
        fuente: io::Error,
    },
    /// Error de copyza-hash (manifiesto mal formado…).
    #[error(transparent)]
    Hash(#[from] copyza_hash::ErrorHash),
    /// Una ruta de un manifiesto o un registro saldría de la carpeta.
    #[error("ruta peligrosa en «{}»: «{ruta}» ({motivo})", fichero.display())]
    RutaPeligrosa {
        /// Manifiesto o registro de donde viene.
        fichero: PathBuf,
        /// La ruta, tal cual (con pérdidas si no es UTF-8).
        ruta: String,
        /// Por qué se rechaza.
        motivo: &'static str,
    },
    /// Registro de recuperación ilegible o de otra versión.
    #[error("registro de recuperación «{}»: {motivo}", ruta.display())]
    Registro {
        /// Fichero del registro.
        ruta: PathBuf,
        /// Qué falla.
        motivo: String,
    },
    /// Petición sin sentido (carpeta que no es carpeta, porcentaje fuera de
    /// rango…).
    #[error("{0}")]
    Peticion(String),
    /// El espejo se niega a seguir: el motivo explica qué confirmar.
    #[error("{0}")]
    Rechazado(String),
    /// Error del motor en una copia del espejo.
    #[error(transparent)]
    Motor(#[from] crate::ErrorMotor),
}

impl ErrorIntegridad {
    pub(crate) fn io(ruta: &Path, fuente: io::Error) -> Self {
        Self::Io {
            ruta: ruta.to_path_buf(),
            fuente,
        }
    }
}

/// Tipo de una entrada del recorrido (sin seguir enlaces).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TipoArbol {
    /// Fichero normal.
    Fichero,
    /// Carpeta.
    Carpeta,
    /// Enlace simbólico (o unión de Windows).
    Enlace,
    /// Dispositivo, tubería, socket…
    Especial,
}

/// Una entrada del recorrido.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntradaArbol {
    /// Ruta relativa a la raíz.
    pub rel: PathBuf,
    /// Tipo.
    pub tipo: TipoArbol,
    /// Tamaño (0 en carpetas).
    pub tamano: u64,
    /// Fecha de modificación.
    pub modificado: Option<SystemTime>,
}

/// Resultado de [`recorrer`].
#[derive(Debug, Default)]
pub struct Arbol {
    /// Entradas ordenadas por la ruta relativa (bytes nativos, `/` antes que
    /// cualquier otro carácter: los hijos de una carpeta van seguidos).
    pub entradas: Vec<EntradaArbol>,
    /// Carpetas o entradas que no se pudieron leer.
    pub errores: Vec<(PathBuf, io::Error)>,
}

fn tipo_de(ft: std::fs::FileType) -> TipoArbol {
    if ft.is_symlink() {
        TipoArbol::Enlace
    } else if ft.is_dir() {
        TipoArbol::Carpeta
    } else if ft.is_file() {
        TipoArbol::Fichero
    } else {
        TipoArbol::Especial
    }
}

/// Recorre `raiz` entera sin seguir enlaces simbólicos. `excluir` recibe la
/// ruta relativa y decide si una entrada (y, si es carpeta, todo lo de
/// dentro) se salta. La raíz no sale en la lista.
pub fn recorrer(raiz: &Path, excluir: &dyn Fn(&Path) -> bool) -> Arbol {
    let mut arbol = Arbol::default();
    let mut pila = vec![PathBuf::new()];
    while let Some(rel) = pila.pop() {
        let carpeta = raiz.join(&rel);
        let lectura = match std::fs::read_dir(&carpeta) {
            Ok(l) => l,
            Err(e) => {
                arbol.errores.push((carpeta, e));
                continue;
            }
        };
        for hijo in lectura {
            let hijo = match hijo {
                Ok(h) => h,
                Err(e) => {
                    arbol.errores.push((carpeta.clone(), e));
                    continue;
                }
            };
            let rel_hijo = rel.join(hijo.file_name());
            if excluir(&rel_hijo) {
                continue;
            }
            let meta = match std::fs::symlink_metadata(hijo.path()) {
                Ok(m) => m,
                Err(e) => {
                    arbol.errores.push((hijo.path(), e));
                    continue;
                }
            };
            let tipo = tipo_de(meta.file_type());
            if tipo == TipoArbol::Carpeta {
                pila.push(rel_hijo.clone());
            }
            arbol.entradas.push(EntradaArbol {
                rel: rel_hijo,
                tipo,
                tamano: if tipo == TipoArbol::Fichero {
                    meta.len()
                } else {
                    0
                },
                modificado: meta.modified().ok(),
            });
        }
    }
    arbol.entradas.sort_by_cached_key(|e| clave_orden(&e.rel));
    arbol
}

/// Clave de orden de una ruta relativa: sus componentes en bytes, con `/`
/// entre ellos. Ordenar por componentes (y no por el texto) deja los hijos
/// de `a` antes que `a-b`.
pub(crate) fn clave_orden(rel: &Path) -> Vec<Vec<u8>> {
    rel.components()
        .map(|c| bytes_nativos(c.as_os_str()))
        .collect()
}

/// Ruta relativa como bytes con `/` entre componentes, en todos los sistemas
/// (formato de los manifiestos).
pub fn bytes_con_barras(rel: &Path) -> Vec<u8> {
    let mut v = Vec::new();
    for c in rel.components() {
        if let Component::Normal(parte) = c {
            if !v.is_empty() {
                v.push(b'/');
            }
            v.extend_from_slice(&bytes_nativos(parte));
        }
    }
    v
}

#[cfg(unix)]
pub(crate) fn bytes_nativos(s: &OsStr) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    s.as_bytes().to_vec()
}

#[cfg(not(unix))]
pub(crate) fn bytes_nativos(s: &OsStr) -> Vec<u8> {
    s.to_string_lossy().into_owned().into_bytes()
}

#[cfg(unix)]
fn os_de_bytes(b: &[u8]) -> std::ffi::OsString {
    use std::os::unix::ffi::OsStrExt;
    OsStr::from_bytes(b).to_os_string()
}

#[cfg(not(unix))]
fn os_de_bytes(b: &[u8]) -> std::ffi::OsString {
    std::ffi::OsString::from(String::from_utf8_lossy(b).into_owned())
}

/// Convierte una ruta de manifiesto (bytes, `/` como separador) en una ruta
/// relativa segura: sin raíz, sin `..` ni `.`, sin componentes vacíos y, en
/// Windows, sin `\`, `:` ni prefijos de unidad. `fichero` es el manifiesto o
/// registro de donde viene, para el mensaje.
pub fn ruta_segura(bytes: &[u8], fichero: &Path) -> Result<PathBuf, ErrorIntegridad> {
    let rechazo = |motivo| ErrorIntegridad::RutaPeligrosa {
        fichero: fichero.to_path_buf(),
        ruta: String::from_utf8_lossy(bytes).into_owned(),
        motivo,
    };
    if bytes.is_empty() {
        return Err(rechazo("vacía"));
    }
    if bytes.contains(&0) {
        return Err(rechazo("tiene un byte nulo"));
    }
    if bytes.first() == Some(&b'/') {
        return Err(rechazo("es absoluta"));
    }
    let mut rel = PathBuf::new();
    for parte in bytes.split(|&b| b == b'/') {
        match parte {
            b"" => return Err(rechazo("tiene un componente vacío")),
            b"." | b".." => return Err(rechazo("tiene «.» o «..»")),
            _ => {}
        }
        if cfg!(windows) && parte.iter().any(|&b| b == b'\\' || b == b':') {
            return Err(rechazo("tiene «\\» o «:»"));
        }
        rel.push(os_de_bytes(parte));
    }
    // Defensa final: lo construido tiene que ser relativo y solo de
    // componentes normales (en Windows, `C:x` daría un prefijo).
    if rel.is_absolute()
        || rel.has_root()
        || !rel.components().all(|c| matches!(c, Component::Normal(_)))
    {
        return Err(rechazo("no es relativa"));
    }
    Ok(rel)
}

/// Comprueba que cada carpeta entre `raiz` (excluida) y la madre de
/// `raiz/rel` es una carpeta de verdad y no un enlace (o no existe todavía).
/// Antes de escribir o mover algo dentro de una carpeta del usuario: un enlace
/// en medio de la ruta llevaría la escritura fuera.
pub fn sin_enlaces_intermedios(raiz: &Path, rel: &Path) -> Result<(), ErrorIntegridad> {
    let mut actual = raiz.to_path_buf();
    let componentes: Vec<_> = rel.components().collect();
    let Some((_, intermedios)) = componentes.split_last() else {
        return Ok(());
    };
    for c in intermedios {
        actual.push(c.as_os_str());
        match std::fs::symlink_metadata(&actual) {
            Ok(m) if m.file_type().is_dir() => {}
            Ok(_) => {
                return Err(ErrorIntegridad::io(
                    &actual,
                    io::Error::other("no es una carpeta (¿un enlace simbólico?)"),
                ));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(ErrorIntegridad::io(&actual, e)),
        }
    }
    Ok(())
}

/// Ruta canónica (enlaces resueltos) aunque `p` no exista todavía: se
/// resuelve el antepasado más cercano que existe y se le añade el resto. En
/// Windows se quita el prefijo `\\?\` de las rutas de unidad y de red, para
/// poder comparar con rutas normales y pasárselas al motor.
pub(crate) fn canonica(p: &Path) -> io::Result<PathBuf> {
    let p = std::path::absolute(p)?;
    let mut resto = Vec::new();
    let mut actual = p.as_path();
    loop {
        match std::fs::canonicalize(actual) {
            Ok(mut c) => {
                for parte in resto.iter().rev() {
                    c.push(parte);
                }
                return Ok(sin_verbatim(c));
            }
            Err(e) => {
                let (Some(madre), Some(nombre)) = (actual.parent(), actual.file_name()) else {
                    return Err(e);
                };
                resto.push(nombre.to_os_string());
                actual = madre;
            }
        }
    }
}

#[cfg(windows)]
fn sin_verbatim(p: PathBuf) -> PathBuf {
    let s = p.as_os_str().to_string_lossy();
    if let Some(r) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{r}"));
    }
    if let Some(r) = s.strip_prefix(r"\\?\")
        && r.as_bytes().get(1) == Some(&b':')
    {
        return PathBuf::from(r);
    }
    p
}

#[cfg(not(windows))]
fn sin_verbatim(p: PathBuf) -> PathBuf {
    p
}

/// Nombre de un temporal junto a `ruta`: `.<nombre>.<sufijo>.tmp`.
pub(crate) fn temporal_junto_a(ruta: &Path, sufijo: &str) -> PathBuf {
    let nombre = ruta
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    ruta.with_file_name(format!(".{nombre}.copyza-{sufijo}.tmp"))
}

/// Sincroniza la carpeta que contiene `ruta` (en Unix; en Windows no hace
/// falta ni se puede abrir una carpeta así).
pub(crate) fn sincronizar_carpeta_de(ruta: &Path) {
    #[cfg(unix)]
    if let Some(madre) = ruta.parent()
        && let Ok(f) = std::fs::File::open(madre)
    {
        let _ = f.sync_all();
    }
    #[cfg(not(unix))]
    let _ = ruta;
}

/// Fecha UTC `AAAA-MM-DD_HHMMSS` de un instante (para la cuarentena del
/// espejo). Sin crates de fechas: el algoritmo de días civiles de Howard
/// Hinnant.
pub(crate) fn fecha_utc(t: SystemTime) -> String {
    let s = t
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let dias = i64::try_from(s / 86_400).unwrap_or(0);
    let resto = s % 86_400;
    let z = dias + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let dia = doy - (153 * mp + 2) / 5 + 1;
    let mes = if mp < 10 { mp + 3 } else { mp - 9 };
    let ano = yoe + era * 400 + i64::from(mes <= 2);
    format!(
        "{ano:04}-{mes:02}-{dia:02}_{:02}{:02}{:02}",
        resto / 3600,
        (resto / 60) % 60,
        resto % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rutas_peligrosas() {
        let f = Path::new("m.blake3");
        for mala in [
            &b""[..],
            b"/etc/passwd",
            b"../fuera",
            b"a/../../b",
            b"a//b",
            b"./a",
            b"a/.",
            b"a\0b",
        ] {
            assert!(ruta_segura(mala, f).is_err(), "{mala:?}");
        }
        assert_eq!(
            ruta_segura(b"a/b c/d.txt", f).expect("buena"),
            ["a", "b c", "d.txt"].iter().collect::<PathBuf>()
        );
        #[cfg(windows)]
        {
            assert!(ruta_segura(b"C:/x", f).is_err());
            assert!(ruta_segura(b"a\\..\\b", f).is_err());
        }
    }

    #[test]
    fn fechas() {
        let t = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_766_664_225);
        assert_eq!(fecha_utc(t), "2025-12-25_120345");
        assert_eq!(fecha_utc(SystemTime::UNIX_EPOCH), "1970-01-01_000000");
        let bisiesto = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(951_782_400);
        assert_eq!(fecha_utc(bisiesto), "2000-02-29_000000");
    }

    #[test]
    fn orden_por_componentes() {
        let t = tempfile::tempdir().expect("tmp");
        for r in ["a/x", "a-b", "a/y/z", "b"] {
            let p = t.path().join(r);
            std::fs::create_dir_all(p.parent().expect("madre")).expect("carpeta");
            std::fs::write(&p, b"1").expect("escribir");
        }
        let arbol = recorrer(t.path(), &|_| false);
        let rels: Vec<String> = arbol
            .entradas
            .iter()
            .map(|e| String::from_utf8(bytes_con_barras(&e.rel)).expect("utf8"))
            .collect();
        assert_eq!(rels, ["a", "a/x", "a/y", "a/y/z", "a-b", "b"]);
    }

    #[cfg(unix)]
    #[test]
    fn enlace_intermedio() {
        let t = tempfile::tempdir().expect("tmp");
        let fuera = t.path().join("fuera");
        std::fs::create_dir_all(&fuera).expect("fuera");
        let raiz = t.path().join("raiz");
        std::fs::create_dir_all(raiz.join("real")).expect("raiz");
        std::os::unix::fs::symlink(&fuera, raiz.join("enlace")).expect("enlace");
        assert!(sin_enlaces_intermedios(&raiz, Path::new("real/x")).is_ok());
        assert!(sin_enlaces_intermedios(&raiz, Path::new("nueva/x")).is_ok());
        assert!(sin_enlaces_intermedios(&raiz, Path::new("enlace/x")).is_err());
        // La propia entrada puede ser un enlace (se mueve el enlace).
        assert!(sin_enlaces_intermedios(&raiz, Path::new("enlace")).is_ok());
    }
}
