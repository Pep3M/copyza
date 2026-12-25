// SPDX-License-Identifier: GPL-3.0-or-later

//! Las peticiones de S3 que usa la subida: `HEAD` de un objeto, `PUT` de un
//! objeto entero y la subida por partes (`CreateMultipartUpload`,
//! `UploadPart`, `ListParts`, `CompleteMultipartUpload`,
//! `AbortMultipartUpload`).
//!
//! HTTP con ureq (síncrono, sin tokio) y rustls con el proveedor ring y las
//! raíces de Mozilla (`webpki-roots`); `AWS_CA_BUNDLE` añade un fichero PEM
//! con las de un servidor propio. Los errores de red y las respuestas 5xx o
//! 429 se reintentan con espera creciente, firmando otra vez cada intento.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ureq::tls::{PemItem, RootCerts, TlsConfig, TlsProvider};

use crate::credenciales::Configuracion;
use crate::firma::{self, PeticionFirmada};
use crate::{Error, xml};

/// Una respuesta: estado, cabeceras (en minúsculas) y cuerpo.
#[derive(Debug, Clone, Default)]
pub struct Respuesta {
    /// Código HTTP.
    pub estado: u16,
    /// Cabeceras, con el nombre en minúsculas.
    pub cabeceras: HashMap<String, String>,
    /// Cuerpo (las respuestas de S3 que se leen son XML pequeños).
    pub cuerpo: String,
}

/// Lo que dice `HEAD` de un objeto.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cabeza {
    /// Tamaño.
    pub tamano: u64,
    /// ETag (sin comillas).
    pub etag: Option<String>,
    /// `x-amz-checksum-sha256`, si el servidor la guarda (en una subida por
    /// partes, `…-N`).
    pub sha256: Option<String>,
}

/// Una parte subida.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parte {
    /// Número (desde 1).
    pub numero: u32,
    /// ETag que dio el servidor.
    pub etag: String,
    /// SHA-256 de la parte en base64.
    pub sha256: String,
}

/// Cliente de S3.
pub struct Cliente {
    agente: ureq::Agent,
    conf: Configuracion,
    /// Reintentos de cada petición (además del primer intento).
    pub reintentos: u32,
    /// Espera antes del primer reintento (se dobla en cada uno).
    pub espera: Duration,
}

impl std::fmt::Debug for Cliente {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cliente")
            .field("conf", &self.conf)
            .field("reintentos", &self.reintentos)
            .finish_non_exhaustive()
    }
}

/// El proveedor criptográfico de rustls: *ring*, el mismo que copyza-net.
/// rustls lo marca obsoleto desde la 0.23.48 porque no trae intercambio de
/// claves poscuántico (solo aws-lc-rs, que se compila con CMake y un
/// compilador de C); ver fase5 §12.5 y fase8 §10.
#[allow(deprecated)]
fn proveedor() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}

fn raices() -> Result<RootCerts, Error> {
    let Some(ruta) = std::env::var_os("AWS_CA_BUNDLE") else {
        return Ok(RootCerts::WebPki);
    };
    let ruta = std::path::PathBuf::from(ruta);
    let pem = std::fs::read(&ruta).map_err(|e| Error::io(&ruta, e))?;
    let mut certs = Vec::new();
    for item in ureq::tls::parse_pem(&pem) {
        match item {
            Ok(PemItem::Certificate(c)) => certs.push(c),
            Ok(_) => {}
            Err(e) => {
                return Err(Error::Valor(format!(
                    "AWS_CA_BUNDLE «{}» no es un PEM válido: {e}",
                    ruta.display()
                )));
            }
        }
    }
    Ok(RootCerts::new_with_certs(&certs))
}

impl Cliente {
    /// Cliente con esta configuración.
    pub fn nuevo(conf: Configuracion) -> Result<Self, Error> {
        let tls = TlsConfig::builder()
            .provider(TlsProvider::Rustls)
            .unversioned_rustls_crypto_provider(Arc::new(proveedor()))
            .root_certs(raices()?)
            .build();
        let agente: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .timeout_connect(Some(Duration::from_secs(30)))
            // Sin datos durante 5 minutos: la conexión se da por muerta.
            .timeout_per_read(Some(Duration::from_secs(300)))
            .timeout_per_write(Some(Duration::from_secs(300)))
            .user_agent(format!("copyza/{}", env!("CARGO_PKG_VERSION")))
            .tls_config(tls)
            .build()
            .into();
        Ok(Self {
            agente,
            conf,
            reintentos: 4,
            espera: Duration::from_millis(500),
        })
    }

    /// La configuración.
    pub fn configuracion(&self) -> &Configuracion {
        &self.conf
    }

    /// `(url sin consulta, host, ruta codificada)` de un objeto.
    fn ubicacion(&self, cubo: &str, clave: &str) -> (String, String, String) {
        let clave = firma::codificar(clave, true);
        match &self.conf.servidor {
            Some(s) => {
                let (esquema, resto) = s.split_once("://").unwrap_or(("https", s));
                let host = resto.split('/').next().unwrap_or(resto).to_owned();
                let base = resto[host.len()..].trim_end_matches('/');
                let ruta = if self.conf.estilo_ruta {
                    format!("{base}/{}/{clave}", firma::codificar(cubo, false))
                } else {
                    format!("{base}/{clave}")
                };
                let host = if self.conf.estilo_ruta {
                    host
                } else {
                    format!("{cubo}.{host}")
                };
                (format!("{esquema}://{host}{ruta}"), host, ruta)
            }
            None => {
                let region = &self.conf.region;
                if cubo.contains('.') {
                    let host = format!("s3.{region}.amazonaws.com");
                    let ruta = format!("/{cubo}/{clave}");
                    (format!("https://{host}{ruta}"), host, ruta)
                } else {
                    let host = format!("{cubo}.s3.{region}.amazonaws.com");
                    let ruta = format!("/{clave}");
                    (format!("https://{host}{ruta}"), host, ruta)
                }
            }
        }
    }

    /// Envía una petición firmada, con reintentos.
    #[allow(clippy::too_many_arguments, reason = "función interna")]
    fn enviar(
        &self,
        operacion: &str,
        metodo: &str,
        cubo: &str,
        clave: &str,
        consulta: &[(String, String)],
        extra: &[(String, String)],
        cuerpo: &[u8],
    ) -> Result<Respuesta, Error> {
        let (base, host, ruta) = self.ubicacion(cubo, clave);
        let url = if consulta.is_empty() {
            base
        } else {
            format!("{base}?{}", firma::consulta_canonica(consulta))
        };
        let hash = firma::hex(&firma::sha256(cuerpo));
        let mut espera = self.espera;
        let mut intento = 0;
        loop {
            let segundos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            let (amz_fecha, dia) = firma::fecha_amz(segundos);
            let mut cab: Vec<(String, String)> = vec![
                ("host".to_owned(), host.clone()),
                ("x-amz-content-sha256".to_owned(), hash.clone()),
                ("x-amz-date".to_owned(), amz_fecha.clone()),
            ];
            if let Some(t) = &self.conf.credenciales.token {
                cab.push(("x-amz-security-token".to_owned(), t.revelar().to_owned()));
            }
            cab.extend(extra.iter().cloned());
            let autorizacion = firma::autorizacion(
                &PeticionFirmada {
                    metodo,
                    ruta: &ruta,
                    consulta,
                    cabeceras: &cab,
                    hash_cuerpo: &hash,
                },
                &self.conf.credenciales,
                &self.conf.region,
                &amz_fecha,
                &dia,
            );
            let r = self.una(metodo, &url, &cab, &autorizacion, cuerpo);
            let reintentar = match &r {
                Err(_) => true,
                Ok(x) => matches!(x.estado, 500 | 502 | 503 | 504 | 429),
            };
            if !reintentar || intento >= self.reintentos {
                return r.map_err(|e| Error::Red {
                    operacion: format!("{operacion} {clave}"),
                    detalle: e,
                });
            }
            intento += 1;
            std::thread::sleep(espera);
            espera = (espera * 2).min(Duration::from_secs(30));
        }
    }

    /// Un intento. El error es solo texto (ureq no pone cabeceras en sus
    /// mensajes; aun así, nunca se forma con las de la petición).
    fn una(
        &self,
        metodo: &str,
        url: &str,
        cab: &[(String, String)],
        autorizacion: &str,
        cuerpo: &[u8],
    ) -> Result<Respuesta, String> {
        macro_rules! con_cabeceras {
            ($p:expr) => {{
                let mut p = $p;
                for (k, v) in cab {
                    p = p.header(k.as_str(), v.as_str());
                }
                p.header("authorization", autorizacion)
            }};
        }
        let r = match metodo {
            "GET" => con_cabeceras!(self.agente.get(url)).call(),
            "HEAD" => con_cabeceras!(self.agente.head(url)).call(),
            "DELETE" => con_cabeceras!(self.agente.delete(url)).call(),
            "PUT" => con_cabeceras!(self.agente.put(url)).send(cuerpo),
            "POST" => con_cabeceras!(self.agente.post(url)).send(cuerpo),
            otro => return Err(format!("método no previsto {otro}")),
        };
        let mut r = r.map_err(|e| e.to_string())?;
        let estado = r.status().as_u16();
        let cabeceras = r
            .headers()
            .iter()
            .filter_map(|(k, v)| {
                v.to_str()
                    .ok()
                    .map(|v| (k.as_str().to_ascii_lowercase(), v.to_owned()))
            })
            .collect();
        let cuerpo = if metodo == "HEAD" {
            String::new()
        } else {
            r.body_mut()
                .with_config()
                .limit(16 << 20)
                .read_to_string()
                .map_err(|e| e.to_string())?
        };
        Ok(Respuesta {
            estado,
            cabeceras,
            cuerpo,
        })
    }

    fn error(operacion: &str, clave: &str, r: &Respuesta) -> Error {
        // `HEAD` no trae cuerpo: se explica el código más corriente.
        let mensaje = xml::etiqueta(&r.cuerpo, "Message").or_else(|| match r.estado {
            301 => Some("el cubo está en otra región (usa --region)".to_owned()),
            403 => Some(
                "acceso denegado: revisa las credenciales, la región y los permisos del cubo"
                    .to_owned(),
            ),
            404 => Some("no existe (¿el nombre del cubo está bien?)".to_owned()),
            _ => None,
        });
        Error::S3 {
            operacion: format!("{operacion} {clave}"),
            estado: r.estado,
            codigo: xml::etiqueta(&r.cuerpo, "Code"),
            mensaje,
        }
    }

    /// `HEAD`: `None` si no existe. Pide las sumas de comprobación.
    pub fn cabeza(&self, cubo: &str, clave: &str) -> Result<Option<Cabeza>, Error> {
        let r = self.enviar(
            "HEAD",
            "HEAD",
            cubo,
            clave,
            &[],
            &[("x-amz-checksum-mode".to_owned(), "ENABLED".to_owned())],
            &[],
        )?;
        match r.estado {
            200 => Ok(Some(Cabeza {
                tamano: r
                    .cabeceras
                    .get("content-length")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0),
                etag: r
                    .cabeceras
                    .get("etag")
                    .map(|e| e.trim_matches('"').to_owned()),
                sha256: r.cabeceras.get("x-amz-checksum-sha256").cloned(),
            })),
            404 => Ok(None),
            _ => Err(Self::error("HEAD", clave, &r)),
        }
    }

    /// `PUT` de un objeto entero con su SHA-256 (`x-amz-checksum-sha256`).
    /// Con `si_no_existe`, `If-None-Match: *`: si ya existe, `Ok(None)`.
    pub fn poner(
        &self,
        cubo: &str,
        clave: &str,
        datos: &[u8],
        sha256_b64: &str,
        si_no_existe: bool,
    ) -> Result<Option<String>, Error> {
        let mut extra = vec![
            ("x-amz-checksum-sha256".to_owned(), sha256_b64.to_owned()),
            (
                "content-type".to_owned(),
                "application/octet-stream".to_owned(),
            ),
        ];
        if si_no_existe {
            extra.push(("if-none-match".to_owned(), "*".to_owned()));
        }
        let r = self.enviar("PUT", "PUT", cubo, clave, &[], &extra, datos)?;
        match r.estado {
            200 => Ok(Some(
                r.cabeceras
                    .get("etag")
                    .map(|e| e.trim_matches('"').to_owned())
                    .unwrap_or_default(),
            )),
            412 => Ok(None),
            _ => Err(Self::error("PUT", clave, &r)),
        }
    }

    /// Empieza una subida por partes con sumas SHA-256. Devuelve su
    /// identificador.
    pub fn iniciar_partes(&self, cubo: &str, clave: &str) -> Result<String, Error> {
        let r = self.enviar(
            "CreateMultipartUpload",
            "POST",
            cubo,
            clave,
            &[("uploads".to_owned(), String::new())],
            &[
                ("x-amz-checksum-algorithm".to_owned(), "SHA256".to_owned()),
                (
                    "content-type".to_owned(),
                    "application/octet-stream".to_owned(),
                ),
            ],
            &[],
        )?;
        if r.estado != 200 {
            return Err(Self::error("CreateMultipartUpload", clave, &r));
        }
        xml::etiqueta(&r.cuerpo, "UploadId").ok_or_else(|| Error::S3 {
            operacion: format!("CreateMultipartUpload {clave}"),
            estado: r.estado,
            codigo: None,
            mensaje: Some("respuesta sin UploadId".to_owned()),
        })
    }

    /// Sube una parte. Devuelve su ETag.
    pub fn subir_parte(
        &self,
        cubo: &str,
        clave: &str,
        id: &str,
        numero: u32,
        datos: &[u8],
        sha256_b64: &str,
    ) -> Result<String, Error> {
        let r = self.enviar(
            "UploadPart",
            "PUT",
            cubo,
            clave,
            &[
                ("partNumber".to_owned(), numero.to_string()),
                ("uploadId".to_owned(), id.to_owned()),
            ],
            &[("x-amz-checksum-sha256".to_owned(), sha256_b64.to_owned())],
            datos,
        )?;
        if r.estado != 200 {
            return Err(Self::error("UploadPart", clave, &r));
        }
        Ok(r.cabeceras
            .get("etag")
            .map(|e| e.trim_matches('"').to_owned())
            .unwrap_or_default())
    }

    /// Las partes que el servidor tiene de una subida (número y ETag).
    /// `Ok(None)` si la subida ya no existe (`NoSuchUpload`).
    pub fn partes(
        &self,
        cubo: &str,
        clave: &str,
        id: &str,
    ) -> Result<Option<Vec<(u32, String)>>, Error> {
        let mut r_partes = Vec::new();
        let mut marca = 0u32;
        loop {
            let mut consulta = vec![
                ("uploadId".to_owned(), id.to_owned()),
                ("max-parts".to_owned(), "1000".to_owned()),
            ];
            if marca > 0 {
                consulta.push(("part-number-marker".to_owned(), marca.to_string()));
            }
            let r = self.enviar("ListParts", "GET", cubo, clave, &consulta, &[], &[])?;
            if r.estado == 404 {
                return Ok(None);
            }
            if r.estado != 200 {
                return Err(Self::error("ListParts", clave, &r));
            }
            for p in xml::bloques(&r.cuerpo, "Part") {
                if let (Some(n), Some(e)) = (
                    xml::etiqueta(p, "PartNumber").and_then(|n| n.parse().ok()),
                    xml::etiqueta(p, "ETag"),
                ) {
                    r_partes.push((n, e.trim_matches('"').to_owned()));
                }
            }
            let truncada = xml::etiqueta(&r.cuerpo, "IsTruncated").is_some_and(|t| t == "true");
            match xml::etiqueta(&r.cuerpo, "NextPartNumberMarker").and_then(|m| m.parse().ok()) {
                Some(m) if truncada && m > marca => marca = m,
                _ => return Ok(Some(r_partes)),
            }
        }
    }

    /// Termina una subida por partes. Con `si_no_existe`, si el objeto
    /// apareció mientras tanto, `Ok(None)` (y la subida sigue abierta).
    /// Devuelve la suma compuesta que da el servidor, si la da.
    pub fn completar(
        &self,
        cubo: &str,
        clave: &str,
        id: &str,
        partes: &[Parte],
        si_no_existe: bool,
    ) -> Result<Option<Option<String>>, Error> {
        let mut x = String::from(
            "<CompleteMultipartUpload xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">",
        );
        for p in partes {
            x += &format!(
                "<Part><PartNumber>{}</PartNumber><ETag>\"{}\"</ETag><ChecksumSHA256>{}</ChecksumSHA256></Part>",
                p.numero,
                xml::escapar(&p.etag),
                xml::escapar(&p.sha256)
            );
        }
        x += "</CompleteMultipartUpload>";
        let mut extra = vec![("content-type".to_owned(), "application/xml".to_owned())];
        if si_no_existe {
            extra.push(("if-none-match".to_owned(), "*".to_owned()));
        }
        let r = self.enviar(
            "CompleteMultipartUpload",
            "POST",
            cubo,
            clave,
            &[("uploadId".to_owned(), id.to_owned())],
            &extra,
            x.as_bytes(),
        )?;
        if r.estado == 412 {
            return Ok(None);
        }
        // S3 puede responder 200 con un error dentro del cuerpo.
        if r.estado != 200 || xml::etiqueta(&r.cuerpo, "Code").is_some() {
            return Err(Self::error("CompleteMultipartUpload", clave, &r));
        }
        Ok(Some(xml::etiqueta(&r.cuerpo, "ChecksumSHA256")))
    }

    /// Cancela una subida por partes (el servidor borra las partes).
    pub fn abortar(&self, cubo: &str, clave: &str, id: &str) -> Result<(), Error> {
        let r = self.enviar(
            "AbortMultipartUpload",
            "DELETE",
            cubo,
            clave,
            &[("uploadId".to_owned(), id.to_owned())],
            &[],
            &[],
        )?;
        match r.estado {
            200 | 204 | 404 => Ok(()),
            _ => Err(Self::error("AbortMultipartUpload", clave, &r)),
        }
    }
}
