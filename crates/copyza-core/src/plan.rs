// SPDX-License-Identifier: GPL-3.0-or-later

use serde::{Deserialize, Serialize};

/// Qué hace el motor con una entrada del origen. La decide el planificador y
/// sale en los eventos `plan`, `estrategia` y `fichero_terminado`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Accion {
    /// Mover dentro del mismo volumen: un `rename`.
    Renombrar,
    /// Clonado CoW.
    Clonar,
    /// Copia en el núcleo (solo sin verificación).
    EnNucleo,
    /// Flujo propio con lectura única y hash.
    Flujo,
    /// Crear una carpeta.
    CrearCarpeta,
    /// Recrear un enlace simbólico.
    CrearEnlace,
    /// Comparar con el destino existente para saber si son idénticos.
    Comparar,
    /// Saltado: el destino es idéntico.
    SaltarIdentico,
    /// Saltado por la política de conflictos.
    SaltarExistente,
    /// Saltado: FIFO, socket o dispositivo.
    SaltarEspecial,
    /// Saltado porque el usuario lo quitó de la cola (`Mando::quitar`).
    /// Rediseño §2.3.
    SaltarPorUsuario,
}

/// Por qué se eligió una estrategia (nivel 2: «clonado instantáneo»…).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum MotivoEstrategia {
    /// Mover en el mismo volumen.
    MismoVolumen,
    /// Origen y destino en el mismo volumen con clonado.
    ClonadoDisponible,
    /// El clonado se intentó y el sistema no lo admite: flujo propio.
    ClonadoNoSoportado,
    /// Sin verificación y sin clonado: el núcleo copia mejor.
    SinVerificacion,
    /// Hace falta el hash del origen (verificación o conflictos): flujo propio.
    HaceFaltaHash,
    /// Volúmenes distintos.
    VolumenesDistintos,
    /// La estrategia la forzó el usuario (`Opciones::estrategia`).
    Forzada,
    /// La estrategia forzada no es posible para esta pareja de volúmenes: se
    /// copian los datos con flujo propio.
    ForzadaNoPosible,
    // --- F8B: copia en el servidor (fase8 §8) ---
    /// Origen y destino en el mismo tipo de sistema de ficheros de red (NFS
    /// 4.2, SMB 2/3): copia en el núcleo, que pide al servidor que copie sin
    /// pasar los datos por la red. Se verifica igual.
    CopiaEnServidor,
    // --- fin F8B ---
}

impl MotivoEstrategia {
    /// Frase para la interfaz (nivel 2), en español.
    pub fn texto(self) -> &'static str {
        match self {
            Self::MismoVolumen => "Mismo volumen: se renombra al instante.",
            Self::ClonadoDisponible => {
                "Clonado instantáneo: el sistema de ficheros comparte los datos."
            }
            Self::ClonadoNoSoportado => {
                "El sistema de ficheros no admite clonado: se copian los datos."
            }
            Self::SinVerificacion => "Sin verificación: copia en el núcleo del sistema.",
            Self::HaceFaltaHash => "Lectura única con hash BLAKE3 para verificar.",
            Self::VolumenesDistintos => "Volúmenes distintos: se copian los datos.",
            Self::Forzada => "Estrategia elegida por el usuario.",
            Self::ForzadaNoPosible => {
                "La estrategia forzada no es posible aquí: se copian los datos con flujo propio."
            }
            Self::CopiaEnServidor => {
                "Origen y destino en la red: el servidor copia sin pasar los datos por la red."
            }
        }
    }
}
