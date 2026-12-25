// SPDX-License-Identifier: GPL-3.0-or-later

//! Destinos en la nube (Fase 8, `docs/diseno/fase8.md` §10): `copyza cp
//! ORIGEN s3://cubo/prefijo` a Amazon S3 y a los compatibles (Cloudflare R2,
//! MinIO, Backblaze B2, Wasabi…).
//!
//! No es un sistema de ficheros: es un destino propio, con su propia
//! garantía de integridad:
//!
//! - Cada petición va firmada con SigV4 **incluyendo el SHA-256 del cuerpo**
//!   (`x-amz-content-sha256`): el servidor rechaza un cuerpo que no
//!   coincida, así que lo que se corrompa por el camino no se guarda.
//! - Cada objeto y cada parte llevan además `x-amz-checksum-sha256`, que S3
//!   guarda con el objeto. Al terminar se pide (`HEAD` con
//!   `x-amz-checksum-mode`) y se compara con el calculado al leer el origen:
//!   el de un objeto entero, o el compuesto de las partes
//!   (`sha256(sha256(p1) ‖ … ‖ sha256(pN))-N`) en uno por partes.
//! - Los ficheros grandes se suben por partes y cada parte confirmada se
//!   anota en un diario (redb): si la subida se corta, volver a lanzar la
//!   misma orden sigue por la parte siguiente.
//! - Nunca se sobrescribe un objeto que ya existe salvo con `--si-existe
//!   reemplazar` (y se pide `If-None-Match: *` para que el servidor lo
//!   garantice aunque otro lo cree a la vez).
//! - Las credenciales (de las variables de entorno o de los ficheros de AWS)
//!   no salen en ningún mensaje, error ni diario: [`credenciales::Secreto`]
//!   no se puede imprimir.
//!
//! Módulos: [`destino`] (`s3://`), [`credenciales`] (entorno y ficheros de
//! AWS), [`firma`] (SigV4 y SHA-256), [`cliente`] (las peticiones de S3),
//! [`diario`] y [`subida`] (recorrer, subir, reanudar y verificar).

pub mod cliente;
pub mod credenciales;
pub mod destino;
pub mod diario;
pub mod firma;
pub mod subida;
mod xml;

pub use cliente::Cliente;
pub use credenciales::{Configuracion, Credenciales, Secreto};
pub use destino::DestinoS3;
pub use subida::{EventoNube, InformeNube, OpcionesSubida, subir};

/// Errores de la nube. Ninguno lleva credenciales ni cabeceras.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// Valor no válido (URL, nombre de cubo, opción).
    #[error("{0}")]
    Valor(String),
    /// Faltan las credenciales.
    #[error(
        "no hay credenciales de S3: pon AWS_ACCESS_KEY_ID y AWS_SECRET_ACCESS_KEY, o un perfil en ~/.aws/credentials"
    )]
    SinCredenciales,
    /// Error de E/S con una ruta local.
    #[error("{ruta}: {fuente}")]
    Io {
        /// Ruta.
        ruta: String,
        /// Error del sistema.
        #[source]
        fuente: std::io::Error,
    },
    /// No se pudo hablar con el servidor.
    #[error("{operacion}: no se pudo conectar con el servidor: {detalle}")]
    Red {
        /// Qué se hacía.
        operacion: String,
        /// El error de la conexión.
        detalle: String,
    },
    /// El servidor respondió con un error.
    #[error("{operacion}: el servidor respondió {estado}{}{}", codigo.as_deref().map(|c| format!(" {c}")).unwrap_or_default(), mensaje.as_deref().map(|m| format!(": {m}")).unwrap_or_default())]
    S3 {
        /// Qué se hacía.
        operacion: String,
        /// Código HTTP.
        estado: u16,
        /// Código de S3 (`NoSuchBucket`, `AccessDenied`…).
        codigo: Option<String>,
        /// Mensaje de S3.
        mensaje: Option<String>,
    },
    /// La verificación del objeto subido no cuadra.
    #[error("{clave}: la verificación falló: {detalle}")]
    Verificacion {
        /// Clave del objeto.
        clave: String,
        /// Qué no cuadra.
        detalle: String,
    },
    /// El origen cambió mientras se subía.
    #[error("{0}: el origen cambió mientras se subía")]
    OrigenCambiado(String),
    /// El diario de la subida.
    #[error("diario de la subida: {0}")]
    Diario(String),
    /// Cancelada.
    #[error("cancelada")]
    Cancelada,
}

impl Error {
    pub(crate) fn io(ruta: &std::path::Path, fuente: std::io::Error) -> Self {
        Self::Io {
            ruta: ruta.display().to_string(),
            fuente,
        }
    }

    /// Código de S3, si lo hay.
    pub fn codigo_s3(&self) -> Option<&str> {
        match self {
            Self::S3 { codigo, .. } => codigo.as_deref(),
            _ => None,
        }
    }
}
