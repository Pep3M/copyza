// SPDX-License-Identifier: GPL-3.0-or-later

//! Lo poco que hay que leer de las respuestas XML de S3 (`UploadId`, el
//! `Code` y el `Message` de un error, las partes de `ListParts`). Las
//! respuestas son pequeñas y planas: no hace falta un analizador entero.

/// Deshace las cinco entidades de XML.
fn texto(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#34;", "\"")
        .replace("&amp;", "&")
}

/// El texto de la primera `<nombre>…</nombre>`.
pub(crate) fn etiqueta(xml: &str, nombre: &str) -> Option<String> {
    bloques(xml, nombre)
        .into_iter()
        .next()
        .map(|b| texto(b.trim()))
}

/// El contenido (sin deshacer) de cada `<nombre>…</nombre>`.
pub(crate) fn bloques<'a>(xml: &'a str, nombre: &str) -> Vec<&'a str> {
    let abre = format!("<{nombre}>");
    let cierra = format!("</{nombre}>");
    let mut r = Vec::new();
    let mut resto = xml;
    while let Some(i) = resto.find(&abre) {
        let tras = &resto[i + abre.len()..];
        let Some(j) = tras.find(&cierra) else { break };
        r.push(&tras[..j]);
        resto = &tras[j + cierra.len()..];
    }
    r
}

/// Escapa un texto para meterlo en XML.
pub(crate) fn escapar(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leer() {
        let x = r#"<?xml version="1.0"?><Error><Code>NoSuchUpload</Code><Message>a &amp; b</Message></Error>"#;
        assert_eq!(etiqueta(x, "Code").as_deref(), Some("NoSuchUpload"));
        assert_eq!(etiqueta(x, "Message").as_deref(), Some("a & b"));
        assert_eq!(etiqueta(x, "Nada"), None);
        let p = "<L><Part><PartNumber>1</PartNumber><ETag>&quot;a&quot;</ETag></Part><Part><PartNumber>2</PartNumber></Part></L>";
        let b = bloques(p, "Part");
        assert_eq!(b.len(), 2);
        assert_eq!(etiqueta(b[0], "ETag").as_deref(), Some("\"a\""));
    }
}
