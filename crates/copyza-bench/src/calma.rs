// SPDX-License-Identifier: GPL-3.0-or-later

//! Orden de las medidas y espera a que el disco de destino se calme.
//!
//! Tras escribir muchos datos, un SSD QLC sigue ocupado un buen rato pasando
//! su caché SLC a QLC, y el sistema de ficheros, terminando de borrar lo
//! anterior. Desde fuera no se ve (después de `sync`, `/proc/diskstats` no
//! muestra nada), pero la copia siguiente lo paga: en el portátil de
//! desarrollo, justo después de escribir 8 GiB, una escritura tardaba 51 ms de
//! media y `pequenos` clonando, 15,4 s en lugar de 7,5 s; la latencia volvió a
//! menos de 2 ms al cabo de un minuto. Cuando las repeticiones iban seguidas
//! por herramienta, la primera de cada conjunto (`copyza`) se llevaba siempre
//! ese castigo: de ahí salió la «anomalía» de la verificación normal en la
//! tanda del 2026-12-21 (ver `docs/benchmarks.md`).
//!
//! Dos defensas:
//! - [`orden`]: las repeticiones se intercalan (una ronda con todas las
//!   herramientas, después la siguiente) y cada ronda empieza por una
//!   herramienta distinta, así que nadie va siempre primero.
//! - [`Sonda`]: antes de cada medida se escribe un trozo pequeño con
//!   `fdatasync` en el destino hasta que la latencia vuelve a su mínimo.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Orden de las medidas de un conjunto: `(repetición, índice de la
/// herramienta)`. Ronda a ronda, con la lista girada una posición en cada
/// ronda.
pub fn orden(herramientas: usize, repeticiones: u32) -> Vec<(u32, usize)> {
    let mut v = Vec::with_capacity(herramientas * repeticiones as usize);
    for rep in 0..repeticiones {
        for i in 0..herramientas {
            v.push((rep + 1, (i + rep as usize) % herramientas));
        }
    }
    v
}

/// Bytes que escribe cada sonda.
const BYTES_SONDA: usize = 256 << 10;
/// Sondas seguidas que tienen que salir en calma.
const SEGUIDAS: usize = 3;
/// Pausa entre sondas.
const PAUSA: Duration = Duration::from_millis(250);
/// Espera máxima antes de cada medida.
const ESPERA_MAXIMA: Duration = Duration::from_secs(90);

/// `true` si las últimas [`SEGUIDAS`] latencias están cerca del mínimo
/// visto: como mucho el doble, o el mínimo más 5 ms (un HDD o un USB
/// varían más en términos relativos que un NVMe).
pub fn en_calma(ultimas: &[Duration], minimo: Duration) -> bool {
    if ultimas.len() < SEGUIDAS {
        return false;
    }
    let tope = (minimo * 2).max(minimo + Duration::from_millis(5));
    ultimas[ultimas.len() - SEGUIDAS..]
        .iter()
        .all(|l| *l <= tope)
}

/// Sonda de latencia de escritura en el disco de destino. Recuerda el
/// mínimo visto en toda la tanda.
pub struct Sonda {
    ruta: PathBuf,
    datos: Vec<u8>,
    minimo: Option<Duration>,
}

/// Resultado de una espera.
#[derive(Debug, Clone, Copy)]
pub struct Espera {
    /// Segundos esperados.
    pub segundos: f64,
    /// Latencia de la última sonda, en milisegundos.
    pub latencia_ms: f64,
}

impl Sonda {
    /// Sonda que escribe en `carpeta` (el destino de la tanda).
    pub fn nueva(carpeta: &Path) -> Self {
        Self {
            ruta: carpeta.join(".copyza-bench-sonda"),
            datos: vec![0x5a; BYTES_SONDA],
            minimo: None,
        }
    }

    fn una(&self) -> io::Result<Duration> {
        let t = Instant::now();
        let mut f = File::create(&self.ruta)?;
        f.write_all(&self.datos)?;
        f.sync_data()?;
        Ok(t.elapsed())
    }

    /// Espera a que la latencia de escritura vuelva a su mínimo, como mucho
    /// [`ESPERA_MAXIMA`]. Si la sonda falla, no espera.
    pub fn esperar(&mut self) -> Espera {
        let inicio = Instant::now();
        let mut ultimas = Vec::new();
        let mut ultima = Duration::ZERO;
        // Si la sonda falla, no se espera.
        while let Ok(l) = self.una() {
            ultima = l;
            ultimas.push(l);
            let m = self.minimo.map_or(l, |m| m.min(l));
            self.minimo = Some(m);
            if en_calma(&ultimas, m) || inicio.elapsed() >= ESPERA_MAXIMA {
                break;
            }
            std::thread::sleep(PAUSA);
        }
        let _ = fs::remove_file(&self.ruta);
        Espera {
            segundos: inicio.elapsed().as_secs_f64(),
            latencia_ms: ultima.as_secs_f64() * 1000.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(v: &[u64]) -> Vec<Duration> {
        v.iter().map(|&x| Duration::from_millis(x)).collect()
    }

    #[test]
    fn nadie_va_siempre_primero() {
        let o = orden(3, 3);
        assert_eq!(
            o,
            vec![
                (1, 0),
                (1, 1),
                (1, 2),
                (2, 1),
                (2, 2),
                (2, 0),
                (3, 2),
                (3, 0),
                (3, 1)
            ]
        );
        // Cada herramienta, una vez por ronda y `repeticiones` en total.
        for h in 0..3 {
            assert_eq!(o.iter().filter(|(_, i)| *i == h).count(), 3);
        }
        assert!(orden(0, 3).is_empty());
        assert_eq!(orden(2, 1), vec![(1, 0), (1, 1)]);
    }

    #[test]
    fn calma_cerca_del_minimo() {
        let m = Duration::from_millis(2);
        // Pocas sondas: aún no se sabe.
        assert!(!en_calma(&ms(&[2, 2]), m));
        // Tras la escritura masiva: 51 ms, bajando.
        assert!(!en_calma(&ms(&[51, 40, 30]), m));
        assert!(!en_calma(&ms(&[51, 3, 30, 4]), m));
        assert!(en_calma(&ms(&[51, 30, 3, 4, 6]), m));
        // Disco lento (HDD): el mínimo más 5 ms.
        let h = Duration::from_millis(20);
        assert!(en_calma(&ms(&[25, 30, 40]), h));
        assert!(!en_calma(&ms(&[25, 30, 41]), h));
    }
}
