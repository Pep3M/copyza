// SPDX-License-Identifier: GPL-3.0-or-later

//! Un S3 falso en un hilo, para probar la subida sin cuentas ni MinIO:
//! `PUT`, `HEAD` y la subida por partes, con la firma SigV4 **comprobada**
//! (lo que llega por la red tiene que ser lo que se firmó), el SHA-256 del
//! cuerpo y las sumas `x-amz-checksum-sha256` comprobadas como haría S3, y
//! fallos inyectables.

#![allow(dead_code, reason = "cada test usa una parte")]

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use copyza_nube::credenciales::{Configuracion, Credenciales, Secreto};
use copyza_nube::firma::{self, PeticionFirmada};

pub const CLAVE: &str = "AKFALSA";
pub const SECRETO: &str = "secreto-que-nunca-debe-salir";
pub const REGION: &str = "eu-falsa-1";

#[derive(Debug, Clone)]
pub struct Objeto {
    pub datos: Vec<u8>,
    pub sha256: String,
}

#[derive(Debug, Default)]
pub struct Subida {
    pub clave: String,
    pub partes: BTreeMap<u32, (Vec<u8>, String, String)>,
}

#[derive(Debug, Default)]
pub struct Estado {
    pub objetos: BTreeMap<String, Objeto>,
    pub subidas: HashMap<String, Subida>,
    pub partes_subidas: u32,
    pub puts: u32,
    /// Esta parte da 500 siempre.
    pub fallar_parte: Option<u32>,
    /// No devuelve sumas en `HEAD` (como un compatible antiguo).
    pub sin_sumas: bool,
    /// Responde 403 a todo.
    pub prohibido: bool,
    pub firmas_malas: u32,
    siguiente: u32,
}

pub struct S3Falso {
    pub url: String,
    pub estado: Arc<Mutex<Estado>>,
    parar: Arc<AtomicBool>,
    hilo: Option<JoinHandle<()>>,
}

impl S3Falso {
    pub fn nuevo() -> Self {
        let l = TcpListener::bind("127.0.0.1:0").expect("escuchar");
        let url = format!("http://{}", l.local_addr().expect("dirección"));
        let estado = Arc::new(Mutex::new(Estado::default()));
        let parar = Arc::new(AtomicBool::new(false));
        let (e, p) = (estado.clone(), parar.clone());
        let hilo = std::thread::spawn(move || {
            for c in l.incoming() {
                if p.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(c) = c else { continue };
                let e = e.clone();
                std::thread::spawn(move || conexion(c, &e));
            }
        });
        Self {
            url,
            estado,
            parar,
            hilo: Some(hilo),
        }
    }

    pub fn configuracion(&self) -> Configuracion {
        Configuracion {
            credenciales: Credenciales {
                clave: CLAVE.to_owned(),
                secreto: Secreto::nuevo(SECRETO),
                token: None,
            },
            region: REGION.to_owned(),
            servidor: Some(self.url.clone()),
            estilo_ruta: true,
        }
    }

    pub fn con<R>(&self, f: impl FnOnce(&mut Estado) -> R) -> R {
        f(&mut self.estado.lock().expect("mutex"))
    }

    pub fn objeto(&self, ruta: &str) -> Option<Vec<u8>> {
        self.con(|e| e.objetos.get(ruta).map(|o| o.datos.clone()))
    }
}

impl Drop for S3Falso {
    fn drop(&mut self) {
        self.parar.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.url.trim_start_matches("http://"));
        if let Some(h) = self.hilo.take() {
            let _ = h.join();
        }
    }
}

struct Peticion {
    metodo: String,
    ruta: String,
    consulta: Vec<(String, String)>,
    cabeceras: HashMap<String, String>,
    cuerpo: Vec<u8>,
}

fn descodificar(s: &str) -> String {
    let b = s.as_bytes();
    let mut r = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let h = std::str::from_utf8(&b[i + 1..i + 3]).expect("hex");
            r.push(u8::from_str_radix(h, 16).expect("hex"));
            i += 3;
        } else {
            r.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(r).expect("utf-8")
}

fn leer(c: &mut BufReader<TcpStream>) -> Option<Peticion> {
    let mut linea = String::new();
    if c.read_line(&mut linea).ok()? == 0 {
        return None;
    }
    let mut partes = linea.split_whitespace();
    let metodo = partes.next()?.to_owned();
    let objetivo = partes.next()?.to_owned();
    let mut cabeceras = HashMap::new();
    loop {
        let mut l = String::new();
        c.read_line(&mut l).ok()?;
        let l = l.trim_end();
        if l.is_empty() {
            break;
        }
        let (k, v) = l.split_once(':')?;
        cabeceras.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
    }
    let largo: usize = cabeceras
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut cuerpo = vec![0; largo];
    c.read_exact(&mut cuerpo).ok()?;
    let (ruta, q) = objetivo.split_once('?').unwrap_or((&objetivo, ""));
    let consulta = q
        .split('&')
        .filter(|x| !x.is_empty())
        .map(|x| {
            let (k, v) = x.split_once('=').unwrap_or((x, ""));
            (descodificar(k), descodificar(v))
        })
        .collect();
    Some(Peticion {
        metodo,
        ruta: ruta.to_owned(),
        consulta,
        cabeceras,
        cuerpo,
    })
}

fn responder(
    c: &mut TcpStream,
    estado: u16,
    cab: &[(&str, String)],
    cuerpo: &str,
    largo: Option<u64>,
) {
    let mut r = format!(
        "HTTP/1.1 {estado} X\r\nContent-Length: {}\r\n",
        largo.unwrap_or(cuerpo.len() as u64)
    );
    for (k, v) in cab {
        r += &format!("{k}: {v}\r\n");
    }
    r += "\r\n";
    r += cuerpo;
    let _ = c.write_all(r.as_bytes());
}

fn error(codigo: &str) -> String {
    format!(
        "<?xml version=\"1.0\"?><Error><Code>{codigo}</Code><Message>falso: {codigo}</Message></Error>"
    )
}

/// Comprueba la firma como S3: recalcula con lo que llegó.
fn firma_valida(p: &Peticion) -> bool {
    let Some(a) = p.cabeceras.get("authorization") else {
        return false;
    };
    let Some(firmadas) = a.split(", ").find_map(|x| x.strip_prefix("SignedHeaders=")) else {
        return false;
    };
    let cab: Vec<(String, String)> = firmadas
        .split(';')
        .map(|n| {
            (
                n.to_owned(),
                p.cabeceras.get(n).cloned().unwrap_or_default(),
            )
        })
        .collect();
    let Some(fecha) = p.cabeceras.get("x-amz-date") else {
        return false;
    };
    let hash = p
        .cabeceras
        .get("x-amz-content-sha256")
        .cloned()
        .unwrap_or_default();
    let esperada = firma::autorizacion(
        &PeticionFirmada {
            metodo: &p.metodo,
            ruta: &p.ruta,
            consulta: &p.consulta,
            cabeceras: &cab,
            hash_cuerpo: &hash,
        },
        &Credenciales {
            clave: CLAVE.to_owned(),
            secreto: Secreto::nuevo(SECRETO),
            token: None,
        },
        REGION,
        fecha,
        &fecha[..8],
    );
    esperada == *a
}

fn conexion(c: TcpStream, e: &Arc<Mutex<Estado>>) {
    let mut lector = BufReader::new(c.try_clone().expect("clonar"));
    let mut c = c;
    while let Some(p) = leer(&mut lector) {
        atender(&mut c, &p, e);
    }
}

fn q<'a>(p: &'a Peticion, k: &str) -> Option<&'a str> {
    p.consulta
        .iter()
        .find(|(a, _)| a == k)
        .map(|(_, v)| v.as_str())
}

fn atender(c: &mut TcpStream, p: &Peticion, e: &Arc<Mutex<Estado>>) {
    let mut e = e.lock().expect("mutex");
    if e.prohibido {
        return responder(c, 403, &[], &error("AccessDenied"), None);
    }
    if !firma_valida(p) {
        e.firmas_malas += 1;
        return responder(c, 403, &[], &error("SignatureDoesNotMatch"), None);
    }
    if p.cabeceras.get("x-amz-content-sha256").map(String::as_str)
        != Some(&firma::hex(&firma::sha256(&p.cuerpo)))
    {
        return responder(c, 400, &[], &error("XAmzContentSHA256Mismatch"), None);
    }
    let suma_cuerpo = firma::base64(&firma::sha256(&p.cuerpo));
    if let Some(s) = p.cabeceras.get("x-amz-checksum-sha256")
        && *s != suma_cuerpo
    {
        return responder(c, 400, &[], &error("BadDigest"), None);
    }
    let ruta = descodificar(p.ruta.trim_start_matches('/'));
    let existe = e.objetos.contains_key(&ruta);
    let si_no_existe = p.cabeceras.get("if-none-match").is_some_and(|v| v == "*");
    match (
        p.metodo.as_str(),
        q(p, "uploads"),
        q(p, "uploadId"),
        q(p, "partNumber"),
    ) {
        ("HEAD", None, None, None) => match e.objetos.get(&ruta) {
            Some(o) => {
                let mut cab = vec![(
                    "ETag",
                    format!("\"{}\"", &firma::hex(&firma::sha256(&o.datos))[..32]),
                )];
                if !e.sin_sumas
                    && p.cabeceras
                        .get("x-amz-checksum-mode")
                        .is_some_and(|v| v == "ENABLED")
                {
                    cab.push(("x-amz-checksum-sha256", o.sha256.clone()));
                }
                responder(c, 200, &cab, "", Some(o.datos.len() as u64));
            }
            None => responder(c, 404, &[], "", Some(0)),
        },
        ("PUT", None, None, None) => {
            if si_no_existe && existe {
                return responder(c, 412, &[], &error("PreconditionFailed"), None);
            }
            e.puts += 1;
            e.objetos.insert(
                ruta,
                Objeto {
                    datos: p.cuerpo.clone(),
                    sha256: suma_cuerpo.clone(),
                },
            );
            responder(c, 200, &[("ETag", "\"e\"".to_owned())], "", None);
        }
        ("POST", Some(_), None, None) => {
            e.siguiente += 1;
            let id = format!("subida-{}", e.siguiente);
            e.subidas.insert(
                id.clone(),
                Subida {
                    clave: ruta,
                    partes: BTreeMap::new(),
                },
            );
            responder(
                c,
                200,
                &[],
                &format!(
                    "<InitiateMultipartUploadResult><UploadId>{id}</UploadId></InitiateMultipartUploadResult>"
                ),
                None,
            );
        }
        ("PUT", None, Some(id), Some(n)) => {
            let n: u32 = n.parse().expect("número");
            if e.fallar_parte == Some(n) {
                return responder(c, 500, &[], &error("InternalError"), None);
            }
            e.partes_subidas += 1;
            let etag = format!("etag-{n}-{}", &firma::hex(&firma::sha256(&p.cuerpo))[..8]);
            let Some(s) = e.subidas.get_mut(id) else {
                return responder(c, 404, &[], &error("NoSuchUpload"), None);
            };
            s.partes
                .insert(n, (p.cuerpo.clone(), suma_cuerpo.clone(), etag.clone()));
            responder(c, 200, &[("ETag", format!("\"{etag}\""))], "", None);
        }
        ("GET", None, Some(id), None) => {
            let Some(s) = e.subidas.get(id) else {
                return responder(c, 404, &[], &error("NoSuchUpload"), None);
            };
            let mut x = String::from("<ListPartsResult><IsTruncated>false</IsTruncated>");
            for (n, (_, _, etag)) in &s.partes {
                x += &format!(
                    "<Part><PartNumber>{n}</PartNumber><ETag>&quot;{etag}&quot;</ETag></Part>"
                );
            }
            x += "</ListPartsResult>";
            responder(c, 200, &[], &x, None);
        }
        ("POST", None, Some(id), None) => {
            if si_no_existe && existe {
                return responder(c, 412, &[], &error("PreconditionFailed"), None);
            }
            let cuerpo = String::from_utf8_lossy(&p.cuerpo).into_owned();
            let Some(s) = e.subidas.get(id) else {
                return responder(c, 404, &[], &error("NoSuchUpload"), None);
            };
            let mut datos = Vec::new();
            let mut sumas = Vec::new();
            let mut n_partes = 0;
            for b in cuerpo.split("<Part>").skip(1) {
                let campo = |n: &str| {
                    b.split(&format!("<{n}>"))
                        .nth(1)
                        .and_then(|x| x.split(&format!("</{n}>")).next())
                        .map(|x| x.replace("&quot;", "\"").trim_matches('"').to_owned())
                };
                let n: u32 = campo("PartNumber").and_then(|x| x.parse().ok()).expect("n");
                let Some((d, sha, etag)) = s.partes.get(&n) else {
                    return responder(c, 400, &[], &error("InvalidPart"), None);
                };
                if campo("ETag").as_deref() != Some(etag.as_str())
                    || campo("ChecksumSHA256").as_deref() != Some(sha.as_str())
                {
                    return responder(c, 400, &[], &error("InvalidPart"), None);
                }
                datos.extend_from_slice(d);
                sumas.extend(firma::desde_base64(sha).expect("b64"));
                n_partes += 1;
            }
            let compuesta = format!("{}-{n_partes}", firma::base64(&firma::sha256(&sumas)));
            let clave = s.clave.clone();
            e.subidas.remove(id);
            e.objetos.insert(
                clave,
                Objeto {
                    datos,
                    sha256: compuesta.clone(),
                },
            );
            responder(
                c,
                200,
                &[],
                &format!(
                    "<CompleteMultipartUploadResult><ChecksumSHA256>{compuesta}</ChecksumSHA256></CompleteMultipartUploadResult>"
                ),
                None,
            );
        }
        ("DELETE", None, Some(id), None) => {
            e.subidas.remove(id);
            responder(c, 204, &[], "", None);
        }
        _ => responder(c, 400, &[], &error("NoImplementado"), None),
    }
}
