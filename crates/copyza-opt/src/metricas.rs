// SPDX-License-Identifier: GPL-3.0-or-later

//! Métricas por etapa cada 250 ms (`docs/diseno/fase6.md` §2).
//!
//! Dos piezas, las dos puras:
//!
//! - [`Buffer`]: lo que espera en un canal acotado entre dos etapas y su
//!   capacidad. La etapa con la **entrada llena y la salida vacía** es el
//!   cuello ([`cuello_por_buffers`]): un productor rápido llena su salida y
//!   se bloquea; un consumidor lento deja su entrada llena.
//! - [`Medidor`]: de contadores acumulados (bytes y ficheros hechos) a
//!   rendimiento por tramo de [`PERIODO`], que es lo que compara el bucle de
//!   control ([`crate::control`]).

use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Cada cuánto se toman las métricas.
pub const PERIODO: Duration = Duration::from_millis(250);

/// Una etapa de la tubería de una copia (local o por red).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Etapa {
    /// Recorre los orígenes.
    Escaneo,
    /// Decide la estrategia de cada fichero y arma los lotes.
    Planificacion,
    /// Ejecutores: leen el origen y escriben el destino.
    Ejecucion,
    /// Sincronización agrupada del volumen de destino.
    Sincronizacion,
    /// Relectura del destino y comparación de huellas.
    Verificacion,
    /// Diario: anota lo confirmado.
    Diario,
    /// Red: lee el origen y arma paquetes y trozos.
    Produccion,
    /// Red: comprime con zstd.
    Compresion,
    /// Red: escribe en el transporte.
    Envio,
}

/// Lo que espera en el buffer de entrada de una etapa.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Buffer {
    /// La etapa que lo vacía.
    pub etapa: Etapa,
    /// Elementos esperando.
    pub en_cola: u64,
    /// Cuántos caben (0 si no está acotado).
    pub capacidad: u64,
}

impl Buffer {
    /// Llenado, de 0 a 1 (0 si no está acotado).
    #[allow(clippy::cast_precision_loss, reason = "proporción")]
    pub fn llenado(&self) -> f32 {
        if self.capacidad == 0 {
            0.0
        } else {
            (self.en_cola as f32 / self.capacidad as f32).min(1.0)
        }
    }
}

/// Llenado a partir del que un buffer cuenta como lleno.
pub const LLENO: f32 = 0.8;
/// Llenado por debajo del que un buffer cuenta como vacío.
pub const VACIO: f32 = 0.2;

/// La etapa con la entrada llena y la salida no llena (la última de la
/// tubería no tiene salida). `buffers` va en el orden de la tubería: el de
/// la entrada de cada etapa, de la primera a la última. Si hay varias, la
/// de más abajo: un consumidor lento llena también las colas de antes
/// (cada etapa de antes se bloquea en su salida). `None` si ninguna
/// entrada está llena (la tubería va vacía: manda el principio, que es el
/// escaneo o el disco de origen, y eso lo dice el reparto del tiempo).
pub fn cuello_por_buffers(buffers: &[Buffer]) -> Option<Etapa> {
    for (i, b) in buffers.iter().enumerate().rev() {
        if b.capacidad == 0 || b.llenado() < LLENO {
            continue;
        }
        let salida_llena = buffers
            .get(i + 1)
            .is_some_and(|s| s.capacidad > 0 && s.llenado() >= LLENO);
        if !salida_llena {
            return Some(b.etapa);
        }
    }
    None
}

/// Una muestra de métricas de una tarea (cada [`PERIODO`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MuestraEtapas {
    /// Milisegundos desde el inicio de la tarea.
    pub t_ms: u64,
    /// Bytes/s del último tramo.
    pub bytes_s: u64,
    /// Ficheros/s del último tramo.
    pub ficheros_s: u64,
    /// Llenado de los buffers entre etapas, en el orden de la tubería.
    pub buffers: Vec<Buffer>,
    /// La etapa que frena según los buffers.
    pub cuello: Option<Etapa>,
}

/// Bytes que «vale» un fichero en el rendimiento que se optimiza: con
/// ficheros pequeños lo que cuesta es el fichero (crear, sincronizar,
/// renombrar), no sus bytes. 256 KiB es lo que se copia en el tiempo de
/// crear un fichero en un NVMe (~1 GB/s frente a ~4 000-12 000 ficheros/s).
pub const BYTES_POR_FICHERO: f64 = 256.0 * 1024.0;

/// Rendimiento por tramo desde contadores acumulados.
#[derive(Debug, Clone, Default)]
pub struct Medidor {
    anterior: Option<(Duration, u64, u64)>,
}

/// Rendimiento de un tramo.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Tramo {
    /// Bytes/s.
    pub bytes_s: f64,
    /// Ficheros/s.
    pub ficheros_s: f64,
}

impl Tramo {
    /// Lo que se optimiza: bytes/s más ficheros/s por [`BYTES_POR_FICHERO`].
    pub fn trabajo_s(&self) -> f64 {
        self.bytes_s + self.ficheros_s * BYTES_POR_FICHERO
    }
}

impl Medidor {
    /// Medidor sin muestras.
    pub fn nuevo() -> Self {
        Self::default()
    }

    /// Contadores acumulados en el instante `t`; el rendimiento desde la
    /// muestra anterior (`None` la primera vez o si no pasó tiempo).
    #[allow(clippy::cast_precision_loss, reason = "tasas")]
    pub fn muestra(&mut self, t: Duration, bytes: u64, ficheros: u64) -> Option<Tramo> {
        let previa = self.anterior.replace((t, bytes, ficheros));
        let (t0, b0, f0) = previa?;
        let dt = t.saturating_sub(t0).as_secs_f64();
        if dt <= 0.0 {
            self.anterior = Some((t0, b0, f0));
            return None;
        }
        Some(Tramo {
            bytes_s: bytes.saturating_sub(b0) as f64 / dt,
            ficheros_s: ficheros.saturating_sub(f0) as f64 / dt,
        })
    }

    /// Olvida la muestra anterior (tras una pausa: el tramo no vale).
    pub fn reiniciar(&mut self) {
        self.anterior = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(etapa: Etapa, en_cola: u64, capacidad: u64) -> Buffer {
        Buffer {
            etapa,
            en_cola,
            capacidad,
        }
    }

    #[test]
    fn entrada_llena_y_salida_vacia() {
        // Escaneo → [e] → ejecución → [v] → verificación → [d] → diario.
        let tuberia = |e, v, d| {
            [
                b(Etapa::Ejecucion, e, 100),
                b(Etapa::Verificacion, v, 100),
                b(Etapa::Diario, d, 100),
            ]
        };
        assert_eq!(
            cuello_por_buffers(&tuberia(100, 0, 0)),
            Some(Etapa::Ejecucion)
        );
        assert_eq!(
            cuello_por_buffers(&tuberia(100, 95, 0)),
            Some(Etapa::Verificacion)
        );
        // La verificación lenta llena también lo de antes: manda la de más
        // abajo.
        assert_eq!(
            cuello_por_buffers(&tuberia(100, 100, 10)),
            Some(Etapa::Verificacion)
        );
        assert_eq!(
            cuello_por_buffers(&tuberia(100, 100, 100)),
            Some(Etapa::Diario)
        );
        assert_eq!(cuello_por_buffers(&tuberia(10, 50, 0)), None);
        // Sin acotar no cuenta.
        assert_eq!(cuello_por_buffers(&[b(Etapa::Envio, 1000, 0)]), None);
        assert!((b(Etapa::Envio, 5, 10).llenado() - 0.5).abs() < 1e-6);
        assert!((b(Etapa::Envio, 50, 10).llenado() - 1.0).abs() < 1e-6);
    }

    #[test]
    fn medidor_por_tramos() {
        let mut m = Medidor::nuevo();
        let t = Duration::from_millis;
        assert_eq!(m.muestra(t(0), 0, 0), None);
        let r = m.muestra(t(250), 250_000, 25).unwrap();
        assert!((r.bytes_s - 1_000_000.0).abs() < 1.0);
        assert!((r.ficheros_s - 100.0).abs() < 1e-9);
        assert!((r.trabajo_s() - (1_000_000.0 + 100.0 * BYTES_POR_FICHERO)).abs() < 1.0);
        // Sin tiempo no hay tramo y la muestra anterior se conserva.
        assert_eq!(m.muestra(t(250), 300_000, 30), None);
        let r = m.muestra(t(500), 500_000, 50).unwrap();
        assert!((r.bytes_s - 1_000_000.0).abs() < 1.0);
        m.reiniciar();
        assert_eq!(m.muestra(t(750), 600_000, 60), None);
    }
}
