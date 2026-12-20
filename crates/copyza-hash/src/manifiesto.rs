// SPDX-License-Identifier: GPL-3.0-or-later

//! Manifiestos en el formato de `b3sum` y `sha256sum`:
//! una línea por fichero, `<hex>  <ruta>` (dos espacios, modo texto).
//!
//! Rutas relativas a la raíz del manifiesto, con `/` como separador en todos
//! los sistemas. Si una ruta contiene `\` o un salto de línea, la línea empieza
//! por `\` y esos caracteres se escapan como `\\` y `\n`, igual que en GNU
//! coreutils y `b3sum`, para que `b3sum --check` y `sha256sum -c` los acepten.
//! Al leer se acepta además `\r` (coreutils 9 lo escapa); al escribir no se
//! usa porque `b3sum --check` lo rechaza.

use std::io::{BufRead, Write};

use crate::{Algoritmo, ErrorHash, Huella};

/// Una línea del manifiesto.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntradaManifiesto {
    /// Ruta relativa con `/` como separador. Puede no ser UTF-8 en Unix, por
    /// eso son bytes.
    pub ruta: Vec<u8>,
    /// Huella del contenido.
    pub huella: Huella,
}

/// Escribe las entradas en el orden dado. Todas tienen que usar el mismo
/// algoritmo, que solo puede ser BLAKE3 o SHA-256 (no hay `xxh3sum` estándar).
pub fn escribir(destino: &mut dyn Write, entradas: &[EntradaManifiesto]) -> Result<(), ErrorHash> {
    let Some(primera) = entradas.first() else {
        return Ok(());
    };
    let algoritmo = primera.huella.algoritmo();
    if algoritmo == Algoritmo::Xxh3_128 {
        return Err(ErrorHash::Manifiesto {
            linea: 1,
            motivo: "XXH3-128 no tiene formato de manifiesto estándar; usa BLAKE3 o SHA-256"
                .to_owned(),
        });
    }

    let mut linea = Vec::new();
    for (indice, entrada) in entradas.iter().enumerate() {
        let numero = indice + 1;
        if entrada.huella.algoritmo() != algoritmo {
            return Err(ErrorHash::Manifiesto {
                linea: numero,
                motivo: format!(
                    "la huella es {} y el manifiesto es {algoritmo}",
                    entrada.huella.algoritmo()
                ),
            });
        }
        if entrada.ruta.is_empty() {
            return Err(ErrorHash::Manifiesto {
                linea: numero,
                motivo: "ruta vacía".to_owned(),
            });
        }

        linea.clear();
        let escapar = entrada.ruta.iter().any(|&b| b == b'\\' || b == b'\n');
        if escapar {
            linea.push(b'\\');
        }
        linea.extend_from_slice(entrada.huella.a_hex().as_bytes());
        linea.extend_from_slice(b"  ");
        if escapar {
            for &b in &entrada.ruta {
                match b {
                    b'\\' => linea.extend_from_slice(b"\\\\"),
                    b'\n' => linea.extend_from_slice(b"\\n"),
                    otro => linea.push(otro),
                }
            }
        } else {
            linea.extend_from_slice(&entrada.ruta);
        }
        linea.push(b'\n');
        destino
            .write_all(&linea)
            .map_err(|fuente| ErrorHash::Io { ruta: None, fuente })?;
    }
    destino
        .flush()
        .map_err(|fuente| ErrorHash::Io { ruta: None, fuente })
}

/// Lee un manifiesto entero. Ignora las líneas vacías. Acepta también el modo
/// binario de coreutils (`<hex> *<ruta>`).
pub fn leer(
    origen: &mut dyn BufRead,
    algoritmo: Algoritmo,
) -> Result<Vec<EntradaManifiesto>, ErrorHash> {
    let mut entradas = Vec::new();
    let mut linea = Vec::new();
    let mut numero = 0;
    loop {
        linea.clear();
        let leidos = origen
            .read_until(b'\n', &mut linea)
            .map_err(|fuente| ErrorHash::Io { ruta: None, fuente })?;
        if leidos == 0 {
            return Ok(entradas);
        }
        numero += 1;
        if linea.last() == Some(&b'\n') {
            linea.pop();
        }
        if linea.is_empty() {
            continue;
        }
        let entrada =
            interpretar_linea(&linea, algoritmo).map_err(|motivo| ErrorHash::Manifiesto {
                linea: numero,
                motivo,
            })?;
        entradas.push(entrada);
    }
}

/// Interpreta una línea sin el salto final. El error es el motivo legible.
fn interpretar_linea(linea: &[u8], algoritmo: Algoritmo) -> Result<EntradaManifiesto, String> {
    let (escapada, resto) = match linea.split_first() {
        Some((b'\\', resto)) => (true, resto),
        _ => (false, linea),
    };

    let longitud_hex = algoritmo.longitud() * 2;
    let Some(hex) = resto.get(..longitud_hex) else {
        return Err(format!(
            "línea demasiado corta para una huella {algoritmo} ({longitud_hex} dígitos)"
        ));
    };
    let hex = std::str::from_utf8(hex).map_err(|_| "la huella no es hexadecimal".to_owned())?;
    let huella = Huella::desde_hex(algoritmo, hex).map_err(|e| e.to_string())?;

    let ruta = match &resto[longitud_hex..] {
        [b' ', b' ' | b'*', ruta @ ..] if !ruta.is_empty() => ruta,
        [b' ', b' ' | b'*'] => return Err("falta la ruta".to_owned()),
        _ => {
            return Err(format!(
                "tras {longitud_hex} dígitos de huella {algoritmo} se esperaba «  » o « *»"
            ));
        }
    };
    let ruta = if escapada {
        desescapar(ruta)?
    } else {
        ruta.to_vec()
    };
    Ok(EntradaManifiesto { ruta, huella })
}

/// Deshace el escape de coreutils: `\\`, `\n` y `\r`.
fn desescapar(ruta: &[u8]) -> Result<Vec<u8>, String> {
    let mut salida = Vec::with_capacity(ruta.len());
    let mut bytes = ruta.iter();
    while let Some(&b) = bytes.next() {
        if b != b'\\' {
            salida.push(b);
            continue;
        }
        match bytes.next() {
            Some(b'\\') => salida.push(b'\\'),
            Some(b'n') => salida.push(b'\n'),
            Some(b'r') => salida.push(b'\r'),
            Some(&otro) => {
                return Err(format!(
                    "escape desconocido «\\{}» en la ruta",
                    char::from(otro).escape_default()
                ));
            }
            None => return Err("la ruta termina en «\\» sin escapar".to_owned()),
        }
    }
    Ok(salida)
}
