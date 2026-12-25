// SPDX-License-Identifier: GPL-3.0-or-later

//! `s3://cubo/prefijo`.
//!
//! Como en `copyza cp`: si el prefijo está vacío o acaba en `/`, cada origen
//! se sube **dentro**, con su nombre (`s3://cubo/copias/` + `Fotos` →
//! `copias/Fotos/…`); si no, el único origen se sube **como** el prefijo
//! (un fichero, como ese objeto; una carpeta, con ese prefijo).

use crate::Error;

/// Un destino `s3://`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DestinoS3 {
    /// Nombre del cubo.
    pub cubo: String,
    /// Prefijo de las claves (puede estar vacío).
    pub prefijo: String,
}

/// Si el texto es un destino `s3://`.
pub fn es_s3(t: &str) -> bool {
    t.starts_with("s3://")
}

impl DestinoS3 {
    /// Lee `s3://cubo[/prefijo]`. Los nombres de cubo siguen las reglas de
    /// S3 (3-63 caracteres, minúsculas, cifras, `.` y `-`).
    pub fn leer(t: &str) -> Result<Self, Error> {
        let resto = t
            .strip_prefix("s3://")
            .ok_or_else(|| Error::Valor(format!("«{t}» no es un destino s3://")))?;
        let (cubo, prefijo) = resto.split_once('/').unwrap_or((resto, ""));
        let valido = (3..=63).contains(&cubo.len())
            && cubo
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
            && cubo
                .bytes()
                .next()
                .is_some_and(|b| b.is_ascii_alphanumeric())
            && cubo
                .bytes()
                .last()
                .is_some_and(|b| b.is_ascii_alphanumeric());
        if !valido {
            return Err(Error::Valor(format!(
                "nombre de cubo no válido «{cubo}» (3 a 63 minúsculas, cifras, puntos o guiones)"
            )));
        }
        if prefijo.split('/').any(|p| p == "." || p == "..") {
            return Err(Error::Valor(format!(
                "el prefijo «{prefijo}» no puede tener «.» ni «..»"
            )));
        }
        Ok(Self {
            cubo: cubo.to_owned(),
            prefijo: prefijo.to_owned(),
        })
    }

    /// Si los orígenes van dentro del prefijo, con su nombre.
    pub fn es_carpeta(&self, origenes: usize) -> bool {
        origenes > 1 || self.prefijo.is_empty() || self.prefijo.ends_with('/')
    }

    /// `s3://cubo/prefijo`.
    pub fn url(&self) -> String {
        format!("s3://{}/{}", self.cubo, self.prefijo)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leer() {
        let d = DestinoS3::leer("s3://mi-cubo/copias/fotos/").unwrap();
        assert_eq!(d.cubo, "mi-cubo");
        assert_eq!(d.prefijo, "copias/fotos/");
        assert!(d.es_carpeta(1));
        let d = DestinoS3::leer("s3://mi.cubo").unwrap();
        assert_eq!(d.prefijo, "");
        assert!(d.es_carpeta(1));
        assert!(!DestinoS3::leer("s3://c12/a").unwrap().es_carpeta(1));
        assert!(DestinoS3::leer("s3://c12/a").unwrap().es_carpeta(2));
        for mal in [
            "s3://",
            "s3://Mayus",
            "s3://ab",
            "s3://-ab",
            "s3://a_b",
            "s3://abc/../x",
            "/tmp",
        ] {
            assert!(DestinoS3::leer(mal).is_err(), "{mal}");
        }
    }
}
