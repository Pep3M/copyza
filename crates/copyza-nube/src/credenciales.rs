// SPDX-License-Identifier: GPL-3.0-or-later

//! Credenciales, región y servidor, de donde los busca cualquier
//! herramienta de AWS (sin inventar un formato propio):
//!
//! 1. Variables de entorno: `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY` y
//!    `AWS_SESSION_TOKEN`; `AWS_REGION` o `AWS_DEFAULT_REGION`;
//!    `AWS_ENDPOINT_URL_S3` o `AWS_ENDPOINT_URL`.
//! 2. Ficheros: `~/.aws/credentials` (o `AWS_SHARED_CREDENTIALS_FILE`) y
//!    `~/.aws/config` (o `AWS_CONFIG_FILE`), con el perfil de `--perfil`,
//!    `AWS_PROFILE` o `default`: `aws_access_key_id`,
//!    `aws_secret_access_key`, `aws_session_token`, `region` y
//!    `endpoint_url`.
//!
//! Con un servidor propio (R2, MinIO…) se usan rutas `servidor/cubo/clave`
//! (todos los compatibles las aceptan); con el de AWS, `cubo.s3.región…`
//! salvo si el cubo lleva puntos (el certificado no los cubre). Para R2 sin
//! región, la región es `auto`.
//!
//! El secreto y el token van en un [`Secreto`], que no se imprime nunca
//! (`Debug` y `Display` dan `***`).

use std::collections::HashMap;
use std::path::PathBuf;

use crate::Error;

/// Un valor que no se puede imprimir.
#[derive(Clone, PartialEq, Eq)]
pub struct Secreto(String);

impl Secreto {
    /// Lo guarda.
    pub fn nuevo(s: impl Into<String>) -> Self {
        Self(s.into())
    }

    /// El valor, solo para firmar.
    pub(crate) fn revelar(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secreto {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("***")
    }
}

impl std::fmt::Display for Secreto {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("***")
    }
}

/// Clave de acceso, secreto y token de sesión.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Credenciales {
    /// `AWS_ACCESS_KEY_ID` (no es secreta: sale en la firma).
    pub clave: String,
    /// `AWS_SECRET_ACCESS_KEY`.
    pub secreto: Secreto,
    /// `AWS_SESSION_TOKEN`, si hay.
    pub token: Option<Secreto>,
}

/// Todo lo que hace falta para hablar con el servidor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Configuracion {
    /// Credenciales.
    pub credenciales: Credenciales,
    /// Región (`us-east-1` si no se dice; `auto` en R2).
    pub region: String,
    /// Servidor (`https://…`); `None` es AWS.
    pub servidor: Option<String>,
    /// Rutas `servidor/cubo/clave` en vez de `cubo.servidor/clave`.
    pub estilo_ruta: bool,
}

/// Lo que se puede pedir desde la orden.
#[derive(Debug, Clone, Default)]
pub struct Pedido {
    /// `--servidor URL`.
    pub servidor: Option<String>,
    /// `--region R`.
    pub region: Option<String>,
    /// `--perfil P`.
    pub perfil: Option<String>,
}

/// Secciones de un fichero INI de AWS: nombre → (clave → valor).
fn ini(texto: &str) -> HashMap<String, HashMap<String, String>> {
    let mut r: HashMap<String, HashMap<String, String>> = HashMap::new();
    let mut actual = String::new();
    for l in texto.lines() {
        let l = l.trim();
        if l.is_empty() || l.starts_with('#') || l.starts_with(';') {
            continue;
        }
        if let Some(s) = l.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            actual = s.trim().to_owned();
            continue;
        }
        if let Some((k, v)) = l.split_once('=') {
            r.entry(actual.clone())
                .or_default()
                .insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }
    r
}

impl Configuracion {
    /// La configuración desde el entorno (`entorno(nombre)`) y los ficheros
    /// de AWS. `entorno` se inyecta para los tests.
    pub fn cargar(
        pedido: &Pedido,
        entorno: &dyn Fn(&str) -> Option<String>,
    ) -> Result<Self, Error> {
        let var = |n: &str| entorno(n).filter(|v| !v.trim().is_empty());
        let casa = var("HOME")
            .or_else(|| var("USERPROFILE"))
            .map(PathBuf::from);
        let fichero =
            |variable: &str, por_defecto: &str| -> HashMap<String, HashMap<String, String>> {
                let ruta = var(variable)
                    .map(PathBuf::from)
                    .or_else(|| casa.as_ref().map(|c| c.join(".aws").join(por_defecto)));
                ruta.and_then(|r| std::fs::read_to_string(r).ok())
                    .map(|t| ini(&t))
                    .unwrap_or_default()
            };
        let perfil = pedido
            .perfil
            .clone()
            .or_else(|| var("AWS_PROFILE"))
            .unwrap_or_else(|| "default".to_owned());
        let credenciales_f = fichero("AWS_SHARED_CREDENTIALS_FILE", "credentials");
        let config_f = fichero("AWS_CONFIG_FILE", "config");
        let seccion_cred = credenciales_f.get(&perfil);
        let seccion_conf = config_f.get(&format!("profile {perfil}")).or_else(|| {
            (perfil == "default")
                .then(|| config_f.get("default"))
                .flatten()
        });
        let de = |s: Option<&HashMap<String, String>>, k: &str| {
            s.and_then(|s| s.get(k)).filter(|v| !v.is_empty()).cloned()
        };

        let credenciales = match (var("AWS_ACCESS_KEY_ID"), var("AWS_SECRET_ACCESS_KEY")) {
            (Some(clave), Some(secreto)) => Credenciales {
                clave,
                secreto: Secreto::nuevo(secreto),
                token: var("AWS_SESSION_TOKEN").map(Secreto::nuevo),
            },
            _ => {
                // El fichero de credenciales y, si no, el de configuración
                // (también admite las claves).
                let s = seccion_cred.or(seccion_conf);
                match (de(s, "aws_access_key_id"), de(s, "aws_secret_access_key")) {
                    (Some(clave), Some(secreto)) => Credenciales {
                        clave,
                        secreto: Secreto::nuevo(secreto),
                        token: de(s, "aws_session_token").map(Secreto::nuevo),
                    },
                    _ => return Err(Error::SinCredenciales),
                }
            }
        };
        let servidor = pedido
            .servidor
            .clone()
            .or_else(|| var("AWS_ENDPOINT_URL_S3"))
            .or_else(|| var("AWS_ENDPOINT_URL"))
            .or_else(|| de(seccion_conf, "endpoint_url"))
            .map(|s| s.trim_end_matches('/').to_owned());
        if let Some(s) = &servidor
            && !(s.starts_with("https://") || s.starts_with("http://"))
        {
            return Err(Error::Valor(format!(
                "servidor no válido «{s}»: se escribe con http:// o https://"
            )));
        }
        let es_r2 = servidor
            .as_deref()
            .is_some_and(|s| s.contains(".r2.cloudflarestorage.com"));
        let region = pedido
            .region
            .clone()
            .or_else(|| var("AWS_REGION"))
            .or_else(|| var("AWS_DEFAULT_REGION"))
            .or_else(|| de(seccion_conf, "region"))
            .unwrap_or_else(|| if es_r2 { "auto" } else { "us-east-1" }.to_owned());
        Ok(Self {
            credenciales,
            region,
            estilo_ruta: servidor.is_some(),
            servidor,
        })
    }

    /// La del proceso (variables de entorno de verdad).
    pub fn del_entorno(pedido: &Pedido) -> Result<Self, Error> {
        Self::cargar(pedido, &|n| std::env::var(n).ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn con(v: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let m: HashMap<String, String> = v
            .iter()
            .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
            .collect();
        move |n| m.get(n).cloned()
    }

    #[test]
    fn del_entorno() {
        let c = Configuracion::cargar(
            &Pedido::default(),
            &con(&[
                ("AWS_ACCESS_KEY_ID", "AK"),
                ("AWS_SECRET_ACCESS_KEY", "muy-secreto"),
                ("AWS_ENDPOINT_URL", "http://localhost:9000/"),
            ]),
        )
        .unwrap();
        assert_eq!(c.credenciales.clave, "AK");
        assert_eq!(c.region, "us-east-1");
        assert_eq!(c.servidor.as_deref(), Some("http://localhost:9000"));
        assert!(c.estilo_ruta);
        // Nunca se imprime el secreto.
        let d = format!("{c:?}");
        assert!(!d.contains("muy-secreto"), "{d}");
    }

    #[test]
    fn de_los_ficheros_con_perfil() {
        let dir = tempfile::tempdir().unwrap();
        let aws = dir.path().join(".aws");
        std::fs::create_dir_all(&aws).unwrap();
        std::fs::write(
            aws.join("credentials"),
            "[default]\naws_access_key_id = D\naws_secret_access_key = DS\n\n[r2]\naws_access_key_id=R\naws_secret_access_key=RS\n",
        )
        .unwrap();
        std::fs::write(
            aws.join("config"),
            "[default]\nregion = eu-west-1\n[profile r2]\nendpoint_url = https://cuenta.r2.cloudflarestorage.com\n",
        )
        .unwrap();
        let casa = dir.path().to_string_lossy().into_owned();
        let c = Configuracion::cargar(&Pedido::default(), &con(&[("HOME", &casa)])).unwrap();
        assert_eq!(c.credenciales.clave, "D");
        assert_eq!(c.region, "eu-west-1");
        assert_eq!(c.servidor, None);
        assert!(!c.estilo_ruta);
        let c = Configuracion::cargar(
            &Pedido {
                perfil: Some("r2".to_owned()),
                ..Pedido::default()
            },
            &con(&[("HOME", &casa)]),
        )
        .unwrap();
        assert_eq!(c.credenciales.clave, "R");
        assert_eq!(c.region, "auto");
        assert!(c.estilo_ruta);
    }

    #[test]
    fn sin_credenciales() {
        let dir = tempfile::tempdir().unwrap();
        let casa = dir.path().to_string_lossy().into_owned();
        assert!(matches!(
            Configuracion::cargar(&Pedido::default(), &con(&[("HOME", &casa)])),
            Err(Error::SinCredenciales)
        ));
        assert!(matches!(
            Configuracion::cargar(
                &Pedido {
                    servidor: Some("ftp://x".to_owned()),
                    ..Pedido::default()
                },
                &con(&[("AWS_ACCESS_KEY_ID", "a"), ("AWS_SECRET_ACCESS_KEY", "b")])
            ),
            Err(Error::Valor(_))
        ));
    }
}
