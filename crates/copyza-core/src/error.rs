// SPDX-License-Identifier: GPL-3.0-or-later

use std::path::PathBuf;

use copyza_io::{ClaseError, ErrorIo, MotivoNombre, Operacion};
use serde::{Deserialize, Serialize};

use crate::RutaEvento;

/// Etapa del motor en la que ocurrió un error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Etapa {
    /// Listando el origen.
    Escaneo,
    /// Planificando: comprobaciones previas, conflictos, estrategia.
    Plan,
    /// Comparando con un destino existente.
    Comparacion,
    /// Copiando datos al temporal.
    Copia,
    /// Releyendo el destino sin caché.
    Verificacion,
    /// Copiando metadatos.
    Metadatos,
    /// Renombrando el temporal al nombre final.
    Renombrado,
    /// Borrando el origen (mover entre volúmenes).
    BorradoOrigen,
}

/// Tipo de un error de un fichero. Decide si se reintenta y qué se sugiere.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum TipoError {
    /// El fichero o la carpeta no existe (desapareció tras el escaneo).
    NoExiste,
    /// Sin permiso de lectura o escritura, o destino de solo lectura.
    SinPermiso,
    /// Disco lleno. No se informa por fichero: pausa la tarea.
    SinEspacio,
    /// Cuota del usuario agotada. Igual que `SinEspacio`.
    CuotaExcedida,
    /// Otro programa lo tiene abierto o bloqueado.
    EnUso,
    /// Error del disco o del medio (EIO, CRC).
    Dispositivo,
    /// Error de red en un volumen remoto.
    Red,
    /// Más grande de lo que admite el destino (4 GiB en FAT32).
    DemasiadoGrande,
    /// Nombre no válido en el destino.
    NombreInvalido,
    /// Dos nombres del origen serían el mismo en un destino que no distingue
    /// mayúsculas.
    ColisionMayusculas,
    /// El origen cambió mientras se copiaba.
    OrigenCambiado,
    /// El hash del destino no coincide con el del origen.
    VerificacionFallida,
    /// FIFO, socket o dispositivo: no se copian.
    TipoNoSoportado,
    /// Operación que el sistema no admite (p. ej. crear enlaces en Windows sin
    /// privilegio).
    NoSoportado,
    /// En el destino hay algo de otro tipo con el mismo nombre (un fichero
    /// donde va una carpeta o al revés). Nunca se reemplaza una carpeta.
    YaExiste,
    /// Cancelado por el usuario.
    Cancelado,
    /// Parte del motor sin implementar.
    NoImplementado,
    /// Cualquier otro.
    Otro,
}

impl TipoError {
    /// Si merece la pena reintentar (con espera) antes de darlo por fallido.
    pub fn reintentable(self) -> bool {
        matches!(
            self,
            Self::EnUso
                | Self::Dispositivo
                | Self::Red
                | Self::OrigenCambiado
                | Self::VerificacionFallida
        )
    }

    /// Si el error no es de un fichero sino del destino entero: el motor pausa
    /// la tarea en vez de seguir con el siguiente fichero.
    pub fn pausa_la_tarea(self) -> bool {
        matches!(self, Self::SinEspacio | Self::CuotaExcedida)
    }
}

/// Solución sugerida, con un código estable para que la interfaz la traduzca.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum CodigoSugerencia {
    /// Liberar espacio en el destino y reanudar.
    LiberarEspacio,
    /// Revisar permisos o ejecutar con más privilegios.
    RevisarPermisos,
    /// Cerrar el programa que usa el fichero y reintentar.
    CerrarPrograma,
    /// Reintentar más tarde (red, dispositivo ocupado).
    ReintentarMasTarde,
    /// Revisar el disco (SMART, cable, otro puerto).
    RevisarDisco,
    /// Formatear el destino en exFAT o NTFS, o dividir el fichero.
    UsarExfatONtfs,
    /// Renombrar el fichero en el origen.
    RenombrarOrigen,
    /// Acortar la ruta o copiar a una carpeta menos profunda.
    AcortarRuta,
    /// No volver a modificar el origen mientras se copia.
    NoModificarOrigen,
    /// Activar el modo desarrollador o ejecutar como administrador (enlaces en
    /// Windows).
    ActivarEnlacesWindows,
    /// Revisar lo que ya hay en el destino con ese nombre.
    RevisarDestino,
    /// Nada que hacer.
    Ninguna,
}

/// Sugerencia para el usuario: código estable + texto en español.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sugerencia {
    /// Código estable.
    pub codigo: CodigoSugerencia,
    /// Texto por defecto (español); la interfaz puede traducir por el código.
    pub texto: String,
}

impl Sugerencia {
    /// Sugerencia por defecto para un tipo de error.
    pub fn para(tipo: TipoError) -> Self {
        let (codigo, texto) = match tipo {
            TipoError::SinEspacio | TipoError::CuotaExcedida => (
                CodigoSugerencia::LiberarEspacio,
                "Libera espacio en el destino y reanuda la copia.",
            ),
            TipoError::SinPermiso => (
                CodigoSugerencia::RevisarPermisos,
                "Revisa los permisos del origen y del destino.",
            ),
            TipoError::EnUso => (
                CodigoSugerencia::CerrarPrograma,
                "Cierra el programa que usa el fichero y reintenta.",
            ),
            TipoError::Red => (
                CodigoSugerencia::ReintentarMasTarde,
                "Comprueba la conexión y reintenta.",
            ),
            TipoError::Dispositivo | TipoError::VerificacionFallida => (
                CodigoSugerencia::RevisarDisco,
                "Revisa el disco: cable, puerto y estado SMART.",
            ),
            TipoError::DemasiadoGrande => (
                CodigoSugerencia::UsarExfatONtfs,
                "El destino es FAT32 y no admite ficheros de 4 GiB o más: usa exFAT o NTFS.",
            ),
            TipoError::NombreInvalido | TipoError::ColisionMayusculas => (
                CodigoSugerencia::RenombrarOrigen,
                "Renombra el fichero en el origen con un nombre válido en el destino.",
            ),
            TipoError::OrigenCambiado => (
                CodigoSugerencia::NoModificarOrigen,
                "El fichero cambió durante la copia: ciérralo y vuelve a copiarlo.",
            ),
            TipoError::NoSoportado => (
                CodigoSugerencia::ActivarEnlacesWindows,
                "El destino no admite esta operación.",
            ),
            TipoError::YaExiste => (
                CodigoSugerencia::RevisarDestino,
                "En el destino ya hay algo de otro tipo con ese nombre: muévelo o bórralo.",
            ),
            TipoError::NoExiste => (
                CodigoSugerencia::Ninguna,
                "El fichero desapareció durante la copia.",
            ),
            TipoError::TipoNoSoportado => (
                CodigoSugerencia::Ninguna,
                "Los FIFO, sockets y dispositivos no se copian: si hace falta, créalos a mano en el destino.",
            ),
            TipoError::Cancelado => (
                CodigoSugerencia::Ninguna,
                "Se canceló a petición del usuario: «copyza resume» sigue donde se quedó.",
            ),
            TipoError::NoImplementado => (
                CodigoSugerencia::Ninguna,
                "Esta versión de Copyza aún no sabe hacer esta operación.",
            ),
            // `Otro` y los que vengan: lo fallido se vuelve a intentar al
            // reanudar, así que eso es lo útil que se puede decir siempre.
            _ => (
                CodigoSugerencia::ReintentarMasTarde,
                "Revisa la causa del error; cuando esté resuelta, «copyza resume» vuelve a intentar lo que falló.",
            ),
        };
        Self {
            codigo,
            texto: texto.to_owned(),
        }
    }
}

/// Error de un fichero. **No detiene la copia**: se emite como evento, se
/// guarda en el diario y va al informe final.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorCopia {
    /// Ruta de origen (absoluta).
    pub ruta: RutaEvento,
    /// Ruta de destino final, si ya se conocía.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destino: Option<RutaEvento>,
    /// Etapa.
    pub etapa: Etapa,
    /// Tipo.
    pub tipo: TipoError,
    /// Motivo concreto del nombre no válido, si es el caso.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motivo_nombre: Option<MotivoNombre>,
    /// Operación de sistema que falló, si la hubo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operacion: Option<Operacion>,
    /// Causa legible (mensaje del sistema o del motor).
    pub causa: String,
    /// `errno` o `GetLastError`, si lo hay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codigo_so: Option<i32>,
    /// Qué puede hacer el usuario.
    pub sugerencia: Sugerencia,
    /// Si se va a reintentar (o se reintentó).
    pub reintentable: bool,
    /// Intentos hechos, contando el primero.
    pub intentos: u32,
}

impl ErrorCopia {
    /// Construye el error de un fichero a partir de un error de copyza-io.
    pub fn desde_io(
        etapa: Etapa,
        ruta: PathBuf,
        destino: Option<PathBuf>,
        error: &ErrorIo,
        intentos: u32,
    ) -> Self {
        let tipo = match error.clase() {
            ClaseError::NoExiste => TipoError::NoExiste,
            ClaseError::SinPermiso => TipoError::SinPermiso,
            ClaseError::SinEspacio => TipoError::SinEspacio,
            ClaseError::CuotaExcedida => TipoError::CuotaExcedida,
            ClaseError::EnUso => TipoError::EnUso,
            ClaseError::Dispositivo => TipoError::Dispositivo,
            ClaseError::Red => TipoError::Red,
            ClaseError::DemasiadoGrande => TipoError::DemasiadoGrande,
            ClaseError::NombreInvalido => TipoError::NombreInvalido,
            ClaseError::NoSoportado => TipoError::NoSoportado,
            ClaseError::OrigenCambiado => TipoError::OrigenCambiado,
            ClaseError::Cancelado => TipoError::Cancelado,
            ClaseError::YaExiste => TipoError::YaExiste,
            ClaseError::NoImplementado => TipoError::NoImplementado,
            _ => TipoError::Otro,
        };
        let (operacion, motivo_nombre) = match error {
            ErrorIo::Sistema { operacion, .. } => (Some(*operacion), None),
            ErrorIo::NombreInvalido { motivo, .. } => (None, Some(*motivo)),
            _ => (None, None),
        };
        Self {
            ruta: RutaEvento(ruta),
            destino: destino.map(RutaEvento),
            etapa,
            tipo,
            motivo_nombre,
            operacion,
            causa: error.to_string(),
            codigo_so: error.codigo_so(),
            sugerencia: Sugerencia::para(tipo),
            reintentable: tipo.reintentable(),
            intentos,
        }
    }
}

impl ErrorCopia {
    /// Error de un fichero que no viene de copyza-io (verificación, plan…).
    pub fn nuevo(
        etapa: Etapa,
        tipo: TipoError,
        ruta: PathBuf,
        destino: Option<PathBuf>,
        causa: impl Into<String>,
        intentos: u32,
    ) -> Self {
        Self {
            ruta: RutaEvento(ruta),
            destino: destino.map(RutaEvento),
            etapa,
            tipo,
            motivo_nombre: None,
            operacion: None,
            causa: causa.into(),
            codigo_so: None,
            sugerencia: Sugerencia::para(tipo),
            reintentable: tipo.reintentable(),
            intentos,
        }
    }
}

/// Error que impide empezar o continuar una tarea entera (no de un fichero).
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ErrorMotor {
    /// Parte del motor sin implementar todavía.
    #[error("no implementado todavía: {0}")]
    NoImplementado(&'static str),

    /// La petición no tiene sentido (sin orígenes, destino vacío…).
    #[error("petición no válida: {0}")]
    PeticionInvalida(String),

    /// Un origen no existe.
    #[error("el origen no existe: «{}»", .0.display())]
    OrigenNoExiste(PathBuf),

    /// Copiar una carpeta dentro de sí misma.
    #[error("el destino «{}» está dentro del origen «{}»", destino.display(), origen.display())]
    DestinoDentroDeOrigen {
        /// Origen.
        origen: PathBuf,
        /// Destino.
        destino: PathBuf,
    },

    /// Error de E/S que afecta a toda la tarea (p. ej. no se puede crear la
    /// carpeta de destino).
    #[error(transparent)]
    Io(#[from] ErrorIo),

    /// Error de redb en el diario.
    #[error("diario: {0}")]
    Diario(#[from] redb::Error),

    /// Diario de una versión que este Copyza no entiende.
    #[error(
        "el diario es de la versión {encontrada} y este Copyza solo entiende hasta la {soportada}"
    )]
    DiarioIncompatible {
        /// Versión del fichero.
        encontrada: u32,
        /// Versión máxima soportada.
        soportada: u32,
    },

    /// Error de (de)serialización JSON (diario, eventos).
    #[error("JSON: {0}")]
    Json(#[from] serde_json::Error),

    /// La tarea ya terminó: el mando no puede hacer nada.
    #[error("la tarea ya terminó")]
    TareaTerminada,

    /// Un hilo del motor entró en pánico.
    #[error("fallo interno del motor: {0}")]
    Interno(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Todo tipo de error trae una sugerencia con texto, también `Otro`.
    #[test]
    fn toda_sugerencia_tiene_texto() {
        for tipo in [
            TipoError::NoExiste,
            TipoError::SinPermiso,
            TipoError::SinEspacio,
            TipoError::CuotaExcedida,
            TipoError::EnUso,
            TipoError::Dispositivo,
            TipoError::Red,
            TipoError::DemasiadoGrande,
            TipoError::NombreInvalido,
            TipoError::ColisionMayusculas,
            TipoError::OrigenCambiado,
            TipoError::VerificacionFallida,
            TipoError::TipoNoSoportado,
            TipoError::NoSoportado,
            TipoError::YaExiste,
            TipoError::Cancelado,
            TipoError::NoImplementado,
            TipoError::Otro,
        ] {
            assert!(!Sugerencia::para(tipo).texto.is_empty(), "{tipo:?}");
        }
        assert_eq!(
            Sugerencia::para(TipoError::Otro).codigo,
            CodigoSugerencia::ReintentarMasTarde
        );
    }
}
