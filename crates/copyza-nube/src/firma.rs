// SPDX-License-Identifier: GPL-3.0-or-later

//! Firma SigV4 de AWS (la de S3 y todos sus compatibles) y lo que necesita:
//! SHA-256 (de `sha2`, el de RustCrypto que ya usa el proyecto), HMAC-SHA256
//! (RFC 2104, diez líneas: no merece un crate), hexadecimal, base64 y la
//! fecha UTC sin dependencias.
//!
//! Se comprueba con los ejemplos de la documentación de S3 («Signature
//! Calculations for the Authorization Header»).

use sha2::{Digest, Sha256};

use crate::credenciales::Credenciales;

/// SHA-256 del cuerpo vacío, en hexadecimal.
pub const SHA256_VACIO: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

/// SHA-256.
pub fn sha256(datos: &[u8]) -> [u8; 32] {
    Sha256::digest(datos).into()
}

/// Hexadecimal en minúsculas.
pub fn hex(b: &[u8]) -> String {
    const D: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push(char::from(D[usize::from(x >> 4)]));
        s.push(char::from(D[usize::from(x & 15)]));
    }
    s
}

/// Base64 estándar con relleno (el de `x-amz-checksum-sha256`).
pub fn base64(b: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(b.len().div_ceil(3) * 4);
    for t in b.chunks(3) {
        let n = (u32::from(t[0]) << 16)
            | (u32::from(t.get(1).copied().unwrap_or(0)) << 8)
            | u32::from(t.get(2).copied().unwrap_or(0));
        let c = |i: u32| char::from(A[((n >> i) & 63) as usize]);
        s.push(c(18));
        s.push(c(12));
        s.push(if t.len() > 1 { c(6) } else { '=' });
        s.push(if t.len() > 2 { c(0) } else { '=' });
    }
    s
}

/// Deshace el base64 estándar. `None` si no es válido.
pub fn desde_base64(t: &str) -> Option<Vec<u8>> {
    let valor = |c: u8| -> Option<u32> {
        Some(u32::from(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        }))
    };
    let t = t.trim().as_bytes();
    if !t.len().is_multiple_of(4) {
        return None;
    }
    let mut r = Vec::with_capacity(t.len() / 4 * 3);
    for g in t.chunks(4) {
        let relleno = g.iter().rev().take_while(|c| **c == b'=').count();
        if relleno > 2 {
            return None;
        }
        let mut n = 0u32;
        for (i, c) in g.iter().enumerate() {
            let v = if i >= 4 - relleno { 0 } else { valor(*c)? };
            n = (n << 6) | v;
        }
        let b = n.to_be_bytes();
        r.extend_from_slice(&b[1..4 - relleno]);
    }
    Some(r)
}

/// HMAC-SHA256 (RFC 2104; bloque de 64 bytes).
pub fn hmac(clave: &[u8], mensaje: &[u8]) -> [u8; 32] {
    let mut k = [0u8; 64];
    if clave.len() > 64 {
        k[..32].copy_from_slice(&sha256(clave));
    } else {
        k[..clave.len()].copy_from_slice(clave);
    }
    let mut dentro = Sha256::new();
    dentro.update(k.map(|b| b ^ 0x36));
    dentro.update(mensaje);
    let mut fuera = Sha256::new();
    fuera.update(k.map(|b| b ^ 0x5c));
    fuera.update(dentro.finalize());
    fuera.finalize().into()
}

/// `UriEncode` de AWS: todo menos `A-Z a-z 0-9 - . _ ~` en `%XX`
/// (mayúsculas); la `/` se deja si `barras`.
pub fn codificar(s: &str, barras: bool) -> String {
    let mut r = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                r.push(char::from(b));
            }
            b'/' if barras => r.push('/'),
            _ => r.push_str(&format!("%{b:02X}")),
        }
    }
    r
}

/// Fecha y hora UTC para SigV4: `(20130524T000000Z, 20130524)`.
pub fn fecha_amz(segundos_unix: u64) -> (String, String) {
    let dias = segundos_unix / 86_400;
    let s = segundos_unix % 86_400;
    let (a, m, d) = civil(i64::try_from(dias).unwrap_or(0));
    let dia = format!("{a:04}{m:02}{d:02}");
    (
        format!("{dia}T{:02}{:02}{:02}Z", s / 3600, s / 60 % 60, s % 60),
        dia,
    )
}

/// Días desde 1970 → (año, mes, día) del calendario gregoriano (algoritmo
/// `civil_from_days` de Howard Hinnant).
fn civil(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

/// Lo que se firma de una petición.
#[derive(Debug, Clone)]
pub struct PeticionFirmada<'a> {
    /// `GET`, `PUT`…
    pub metodo: &'a str,
    /// Ruta ya codificada (`/cubo/clave%20con%20espacios`).
    pub ruta: &'a str,
    /// Consulta, sin codificar (se codifica y se ordena aquí).
    pub consulta: &'a [(String, String)],
    /// Cabeceras que se firman (nombre, valor). Tienen que ir `host` y
    /// `x-amz-content-sha256` y `x-amz-date`.
    pub cabeceras: &'a [(String, String)],
    /// SHA-256 del cuerpo en hexadecimal.
    pub hash_cuerpo: &'a str,
}

/// La consulta canónica: claves y valores codificados, ordenados.
pub fn consulta_canonica(consulta: &[(String, String)]) -> String {
    let mut v: Vec<(String, String)> = consulta
        .iter()
        .map(|(k, v)| (codificar(k, false), codificar(v, false)))
        .collect();
    v.sort();
    v.iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&")
}

/// Cabecera `Authorization` de SigV4 para S3.
pub fn autorizacion(
    p: &PeticionFirmada<'_>,
    credenciales: &Credenciales,
    region: &str,
    amz_fecha: &str,
    dia: &str,
) -> String {
    let mut cab: Vec<(String, String)> = p
        .cabeceras
        .iter()
        .map(|(k, v)| {
            (
                k.to_ascii_lowercase(),
                v.split_whitespace().collect::<Vec<_>>().join(" "),
            )
        })
        .collect();
    cab.sort();
    let canonicas: String = cab.iter().map(|(k, v)| format!("{k}:{v}\n")).collect();
    let firmadas = cab
        .iter()
        .map(|(k, _)| k.as_str())
        .collect::<Vec<_>>()
        .join(";");
    let canonica = format!(
        "{}\n{}\n{}\n{}\n{}\n{}",
        p.metodo,
        p.ruta,
        consulta_canonica(p.consulta),
        canonicas,
        firmadas,
        p.hash_cuerpo
    );
    let ambito = format!("{dia}/{region}/s3/aws4_request");
    let a_firmar = format!(
        "AWS4-HMAC-SHA256\n{amz_fecha}\n{ambito}\n{}",
        hex(&sha256(canonica.as_bytes()))
    );
    let k = hmac(
        format!("AWS4{}", credenciales.secreto.revelar()).as_bytes(),
        dia.as_bytes(),
    );
    let k = hmac(&k, region.as_bytes());
    let k = hmac(&k, b"s3");
    let k = hmac(&k, b"aws4_request");
    let firma = hex(&hmac(&k, a_firmar.as_bytes()));
    format!(
        "AWS4-HMAC-SHA256 Credential={}/{ambito}, SignedHeaders={firmadas}, Signature={firma}",
        credenciales.clave
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::credenciales::Secreto;

    fn ejemplo() -> Credenciales {
        Credenciales {
            clave: "AKIAIOSFODNN7EXAMPLE".to_owned(),
            secreto: Secreto::nuevo("wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY"),
            token: None,
        }
    }

    fn cab(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter()
            .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
            .collect()
    }

    /// «Example: GET Object» de la documentación de SigV4 de S3.
    #[test]
    fn ejemplo_get_de_aws() {
        let c = cab(&[
            ("Host", "examplebucket.s3.amazonaws.com"),
            ("Range", "bytes=0-9"),
            ("x-amz-content-sha256", SHA256_VACIO),
            ("x-amz-date", "20130524T000000Z"),
        ]);
        let a = autorizacion(
            &PeticionFirmada {
                metodo: "GET",
                ruta: "/test.txt",
                consulta: &[],
                cabeceras: &c,
                hash_cuerpo: SHA256_VACIO,
            },
            &ejemplo(),
            "us-east-1",
            "20130524T000000Z",
            "20130524",
        );
        assert_eq!(
            a,
            "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request, \
             SignedHeaders=host;range;x-amz-content-sha256;x-amz-date, \
             Signature=f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"
        );
    }

    /// «Example: PUT Object» (con un `$` que se codifica en la ruta).
    #[test]
    fn ejemplo_put_de_aws() {
        let cuerpo = b"Welcome to Amazon S3.";
        let h = hex(&sha256(cuerpo));
        assert_eq!(
            h,
            "44ce7dd67c959e0d3524ffac1771dfbba87d2b6b4b4e99e42034a8b803f8b072"
        );
        let c = cab(&[
            ("Date", "Fri, 24 May 2013 00:00:00 GMT"),
            ("Host", "examplebucket.s3.amazonaws.com"),
            ("x-amz-date", "20130524T000000Z"),
            ("x-amz-storage-class", "REDUCED_REDUNDANCY"),
            ("x-amz-content-sha256", &h),
        ]);
        let ruta = codificar("/test$file.text", true);
        assert_eq!(ruta, "/test%24file.text");
        let a = autorizacion(
            &PeticionFirmada {
                metodo: "PUT",
                ruta: &ruta,
                consulta: &[],
                cabeceras: &c,
                hash_cuerpo: &h,
            },
            &ejemplo(),
            "us-east-1",
            "20130524T000000Z",
            "20130524",
        );
        assert!(
            a.ends_with(
                "SignedHeaders=date;host;x-amz-content-sha256;x-amz-date;x-amz-storage-class, \
                 Signature=98ad721746da40c64f1a55b78f14c238d841ea1380cd77a1b5971af0ece108bd"
            ),
            "{a}"
        );
    }

    /// «Example: GET Bucket Lifecycle» (consulta con valor vacío).
    #[test]
    fn ejemplo_consulta_de_aws() {
        let c = cab(&[
            ("Host", "examplebucket.s3.amazonaws.com"),
            ("x-amz-date", "20130524T000000Z"),
            ("x-amz-content-sha256", SHA256_VACIO),
        ]);
        let q = vec![("lifecycle".to_owned(), String::new())];
        let a = autorizacion(
            &PeticionFirmada {
                metodo: "GET",
                ruta: "/",
                consulta: &q,
                cabeceras: &c,
                hash_cuerpo: SHA256_VACIO,
            },
            &ejemplo(),
            "us-east-1",
            "20130524T000000Z",
            "20130524",
        );
        assert!(
            a.ends_with(
                "Signature=fea454ca298b7da1c68078a5d1bdbfbbe0d65c699e0f91ac7a200a0136783543"
            ),
            "{a}"
        );
    }

    #[test]
    fn piezas() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        for t in [&b""[..], b"f", b"fo", b"foo", b"foob", b"\xff\x00\x10"] {
            assert_eq!(desde_base64(&base64(t)).as_deref(), Some(t));
        }
        assert_eq!(desde_base64("Zm9"), None);
        assert_eq!(desde_base64("Zm9*"), None);
        assert_eq!(hex(&sha256(b"")), SHA256_VACIO);
        // RFC 4231, caso 2.
        assert_eq!(
            hex(&hmac(b"Jefe", b"what do ya want for nothing?")),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        assert_eq!(codificar("a b/ñ+*", true), "a%20b/%C3%B1%2B%2A");
        assert_eq!(codificar("a/b", false), "a%2Fb");
        assert_eq!(
            fecha_amz(1_369_353_600),
            ("20130524T000000Z".to_owned(), "20130524".to_owned())
        );
        assert_eq!(fecha_amz(951_782_400 + 3661).0, "20000229T010101Z");
    }
}
