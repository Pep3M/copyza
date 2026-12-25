// SPDX-License-Identifier: GPL-3.0-or-later

//! Errores de la red: los de la conexión (paran la transferencia) y los de un
//! fichero (viajan en una confirmación y no paran nada).

use std::io;

/// Error que para la transferencia entera: la conexión, el protocolo o el
/// lado de enfrente. Lo que falla en un solo fichero no es esto: es un
/// [`crate::mensaje::Resultado::Fallido`] dentro de una confirmación.
#[derive(Debug, thiserror::Error)]
pub enum ErrorRed {
    /// Error de E/S del transporte (tubería rota, conexión cortada…).
    #[error("conexión: {0}")]
    Conexion(#[source] io::Error),

    /// El otro lado cerró la conexión antes de tiempo.
    #[error("el otro equipo cerró la conexión antes de terminar")]
    Cerrada,

    /// Lo primero que llegó no es el saludo de Copyza: casi siempre, texto que
    /// la sesión SSH escribe en la salida (un `echo` en `.bashrc`) o un
    /// `copyza` remoto que no existe.
    #[error(
        "el otro lado no habla el protocolo de Copyza (llegó «{0}»); comprueba que copyza \
         está instalado allí y que la sesión SSH no escribe nada en la salida"
    )]
    NoEsCopyza(String),

    /// Versiones del protocolo sin ninguna en común.
    #[error(
        "versiones del protocolo incompatibles: aquí {local_min}-{local_max}, allí \
         {remota_min}-{remota_max}; actualiza copyza en los dos equipos"
    )]
    VersionIncompatible {
        /// Versión mínima de este lado.
        local_min: u16,
        /// Versión máxima de este lado.
        local_max: u16,
        /// Versión mínima del otro lado.
        remota_min: u16,
        /// Versión máxima del otro lado.
        remota_max: u16,
    },

    /// Trama con la suma de comprobación mal, más larga de lo permitido o
    /// con un cuerpo que no se puede leer.
    #[error("trama dañada: {0}")]
    TramaDanada(String),

    /// Mensaje bien formado pero que no toca ahora o con valores imposibles.
    #[error("protocolo: {0}")]
    Protocolo(String),

    /// El otro lado avisó de un error fatal (mensaje `Error`).
    #[error("el otro equipo dice: {0}")]
    Remoto(String),

    /// El otro lado avisó de un error por el que vale la pena reintentar
    /// (su conexión se cortó).
    #[error("el otro equipo dice: {0}")]
    RemotoReanudable(String),

    /// Un error local que impide seguir (destino inválido, diario ilegible…).
    #[error("{0}")]
    Local(String),

    /// La conexión se rechazó por seguridad: el otro equipo no está
    /// emparejado, su identidad cambió o pidió algo fuera de lo permitido.
    /// No se reintenta.
    #[error("{0}")]
    Seguridad(String),
}

impl ErrorRed {
    /// `true` si cortar y volver a lanzar la misma orden puede terminar la
    /// transferencia (corte de la conexión), frente a errores que se repiten
    /// (versión, protocolo).
    pub fn reanudable(&self) -> bool {
        matches!(
            self,
            Self::Conexion(_) | Self::Cerrada | Self::TramaDanada(_) | Self::RemotoReanudable(_)
        )
    }
}

impl ErrorRed {
    /// Una copia equivalente (mismo texto y si es reanudable), para avisar
    /// a otro hilo sin perder el original.
    pub fn copia(&self) -> Self {
        match self {
            Self::Conexion(e) => Self::Conexion(io::Error::new(e.kind(), e.to_string())),
            Self::Cerrada => Self::Cerrada,
            Self::NoEsCopyza(t) => Self::NoEsCopyza(t.clone()),
            Self::VersionIncompatible {
                local_min,
                local_max,
                remota_min,
                remota_max,
            } => Self::VersionIncompatible {
                local_min: *local_min,
                local_max: *local_max,
                remota_min: *remota_min,
                remota_max: *remota_max,
            },
            Self::TramaDanada(t) => Self::TramaDanada(t.clone()),
            Self::Protocolo(t) => Self::Protocolo(t.clone()),
            Self::Remoto(t) => Self::Remoto(t.clone()),
            Self::RemotoReanudable(t) => Self::RemotoReanudable(t.clone()),
            Self::Local(t) => Self::Local(t.clone()),
            Self::Seguridad(t) => Self::Seguridad(t.clone()),
        }
    }
}

impl From<io::Error> for ErrorRed {
    fn from(e: io::Error) -> Self {
        if e.kind() == io::ErrorKind::UnexpectedEof {
            Self::Cerrada
        } else if let Some(r) = e
            .get_ref()
            .and_then(|i| i.downcast_ref::<crate::quic::Rechazo>())
        {
            Self::Seguridad(r.0.clone())
        } else {
            Self::Conexion(e)
        }
    }
}

impl From<redb::Error> for ErrorRed {
    fn from(e: redb::Error) -> Self {
        Self::Local(format!("diario de la red: {e}"))
    }
}

macro_rules! desde_redb {
    ($($t:ty),*) => {$(
        impl From<$t> for ErrorRed {
            fn from(e: $t) -> Self {
                Self::from(redb::Error::from(e))
            }
        }
    )*};
}
desde_redb!(
    redb::DatabaseError,
    redb::TransactionError,
    redb::TableError,
    redb::StorageError,
    redb::CommitError,
    redb::SetDurabilityError
);
