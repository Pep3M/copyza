// SPDX-License-Identifier: GPL-3.0-or-later

use std::io;
use std::path::PathBuf;

/// Errores de copyza-hash.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ErrorHash {
    /// Parte del contrato que todavía no tiene implementación.
    #[error("no implementado todavía: {0}")]
    NoImplementado(&'static str),

    /// Error de lectura al calcular la huella de un fichero o un lector.
    #[error("error de E/S{}: {fuente}", ruta.as_ref().map(|r| format!(" en «{}»", r.display())).unwrap_or_default())]
    Io {
        /// Fichero que se leía, si se conoce.
        ruta: Option<PathBuf>,
        /// Error del sistema.
        #[source]
        fuente: io::Error,
    },

    /// Texto hexadecimal mal formado.
    #[error("hexadecimal no válido: «{0}»")]
    HexInvalido(String),

    /// La huella no tiene la longitud que corresponde a su algoritmo.
    #[error("longitud de huella incorrecta: se esperaban {esperada} bytes y hay {recibida}")]
    LongitudInvalida {
        /// Bytes que exige el algoritmo.
        esperada: usize,
        /// Bytes recibidos.
        recibida: usize,
    },

    /// Nombre de algoritmo desconocido (en `blake3:…` o en un manifiesto).
    #[error("algoritmo de hash desconocido: «{0}»")]
    AlgoritmoDesconocido(String),

    /// Línea de manifiesto que no se puede interpretar.
    #[error("manifiesto, línea {linea}: {motivo}")]
    Manifiesto {
        /// Número de línea, empezando en 1.
        linea: usize,
        /// Qué falla.
        motivo: String,
    },
}
