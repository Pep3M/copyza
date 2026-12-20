// SPDX-License-Identifier: GPL-3.0-or-later

use crate::{ErrorIo, InfoVolumen, Lectura, Observador, PoolDeBuffers, Trabajo};

/// Si una capacidad está disponible entre dos volúmenes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Soporte {
    /// Seguro que sí.
    Si,
    /// Seguro que no.
    No,
    /// Puede que sí (p. ej. XFS sin saber si tiene reflink): se intenta con el
    /// primer fichero y el motor recuerda el resultado por pareja de volúmenes.
    Probar,
}

/// Lo que un backend puede hacer entre un volumen de origen y uno de destino.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capacidades {
    /// Clonado CoW (mismo volumen y sistema de ficheros con reflink).
    pub clonar: Soporte,
    /// Copia en el núcleo.
    pub en_nucleo: Soporte,
    /// Lectura sin caché en el destino.
    pub sin_cache: Soporte,
    /// Conservar huecos de ficheros dispersos.
    pub huecos: Soporte,
}

/// Backend de E/S: recibe lotes y devuelve cuando todos han terminado.
///
/// Síncrono a propósito: un hilo del pool de copyza-core llama a
/// `copiar_lote` y bloquea. Un backend io_uring (Fase 2) haría lo mismo con su
/// anillo, sin que el motor necesite `async`. Los pequeños llegan en lotes de
/// hasta 32; los grandes, de uno en uno.
pub trait Backend: Send + Sync {
    /// Nombre corto para el nivel 3 de información («bloqueante», «io_uring»…).
    fn nombre(&self) -> &'static str;

    /// Capacidades entre dos volúmenes. Barato: sin E/S.
    fn capacidades(&self, origen: &InfoVolumen, destino: &InfoVolumen) -> Capacidades;

    /// Copia cada trabajo del lote a su temporal (ver [`Trabajo`] y las reglas
    /// de [`Observador`]). Nunca devuelve error: cada resultado va a
    /// `obs.terminado`. Si un trabajo falla, borra su temporal.
    fn copiar_lote(&self, lote: &[Trabajo], buffers: &mut PoolDeBuffers, obs: &mut dyn Observador);

    /// Lee cada fichero del lote y entrega sus datos al observador.
    fn leer_lote(&self, lote: &[Lectura], buffers: &mut PoolDeBuffers, obs: &mut dyn Observador);
}

/// Backend por defecto: llamadas bloqueantes (std, rustix, windows-sys) en el
/// hilo que lo llama. Es el «pool» del spike de E/S, sin el pool: los hilos los
/// pone copyza-core.
#[derive(Debug, Default)]
pub struct BackendBloqueante {
    _privado: (),
}

impl BackendBloqueante {
    /// Backend nuevo.
    pub fn nuevo() -> Self {
        Self::default()
    }
}

impl Backend for BackendBloqueante {
    fn nombre(&self) -> &'static str {
        "bloqueante"
    }

    fn capacidades(&self, origen: &InfoVolumen, destino: &InfoVolumen) -> Capacidades {
        let _ = (origen, destino);
        Capacidades {
            clonar: Soporte::No,
            en_nucleo: Soporte::No,
            sin_cache: Soporte::No,
            huecos: Soporte::No,
        }
    }

    fn copiar_lote(&self, lote: &[Trabajo], buffers: &mut PoolDeBuffers, obs: &mut dyn Observador) {
        let _ = buffers;
        for t in lote {
            obs.terminado(
                t.id,
                Err(ErrorIo::NoImplementado("BackendBloqueante::copiar_lote")),
            );
        }
    }

    fn leer_lote(&self, lote: &[Lectura], buffers: &mut PoolDeBuffers, obs: &mut dyn Observador) {
        let _ = buffers;
        for l in lote {
            obs.terminado(
                l.id,
                Err(ErrorIo::NoImplementado("BackendBloqueante::leer_lote")),
            );
        }
    }
}
