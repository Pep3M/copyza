// SPDX-License-Identifier: GPL-3.0-or-later

//! Manifiestos en el formato de `b3sum` y `sha256sum`:
//! una línea por fichero, `<hex>  <ruta>` (dos espacios, modo texto).
//!
//! Rutas relativas a la raíz del manifiesto, con `/` como separador en todos
//! los sistemas. Si una ruta contiene `\` o un salto de línea, la línea empieza
//! por `\` y esos caracteres se escapan como `\\` y `\n`, igual que en GNU
//! coreutils y `b3sum`, para que `b3sum --check` y `sha256sum -c` los acepten.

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
    let _ = (destino, entradas);
    Err(ErrorHash::NoImplementado("manifiesto::escribir"))
}

/// Lee un manifiesto entero. Ignora las líneas vacías. Acepta también el modo
/// binario de coreutils (`<hex> *<ruta>`).
pub fn leer(
    origen: &mut dyn BufRead,
    algoritmo: Algoritmo,
) -> Result<Vec<EntradaManifiesto>, ErrorHash> {
    let _ = (origen, algoritmo);
    Err(ErrorHash::NoImplementado("manifiesto::leer"))
}
