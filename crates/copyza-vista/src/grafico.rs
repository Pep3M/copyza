// SPDX-License-Identifier: GPL-3.0-or-later

//! Historia de la velocidad de los últimos 60 s y su trazo para el gráfico del
//! nivel 2 (un `Path` de Slint con `commands` en sintaxis SVG, como en el
//! spike).
//!
//! La historia guarda una muestra por evento `progreso` (cada 100 ms) con el
//! tiempo de la tarea (`ms` del evento), así que reproducir una traza da la
//! misma historia que el motor en vivo. Ocupa como mucho [`MAX_MUESTRAS`]
//! muestras pase lo que pase.

use std::collections::VecDeque;
use std::fmt::Write as _;

/// Ventana del gráfico.
pub const VENTANA_MS: u64 = 60_000;

/// Muestras guardadas como mucho (60 s a 10 Hz, con holgura).
pub const MAX_MUESTRAS: usize = 1200;

/// Muestras más juntas que esto se funden en una (la última manda).
const SEPARACION_MINIMA_MS: u64 = 40;

/// Una muestra: tiempo de la tarea y velocidad.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Muestra {
    /// Milisegundos desde el inicio de la tarea.
    pub ms: u64,
    /// Bytes/s.
    pub velocidad: u64,
}

/// Velocidad de los últimos [`VENTANA_MS`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HistoriaVelocidad {
    muestras: VecDeque<Muestra>,
}

/// Trazo listo para un `Path` de Slint.
#[derive(Debug, Clone, PartialEq)]
pub struct Trazo {
    /// Línea de la velocidad (`M x y L x y …`), vacía sin muestras.
    pub linea: String,
    /// La misma línea cerrada por abajo, para rellenar el área.
    pub area: String,
    /// Velocidad que corresponde a la parte de arriba del gráfico (bytes/s),
    /// redondeada a 1, 2 o 5 × 10ⁿ para que la escala no cambie a cada tic.
    pub escala: u64,
}

impl HistoriaVelocidad {
    /// Historia vacía.
    pub fn nueva() -> Self {
        Self::default()
    }

    /// Anota una muestra. Las muestras que llegan desordenadas (no debería
    /// pasar) se ignoran.
    pub fn anotar(&mut self, ms: u64, velocidad: u64) {
        if let Some(ultima) = self.muestras.back_mut() {
            if ms < ultima.ms {
                return;
            }
            if ms - ultima.ms < SEPARACION_MINIMA_MS {
                *ultima = Muestra { ms, velocidad };
                return;
            }
        }
        self.muestras.push_back(Muestra { ms, velocidad });
        // Se conserva una muestra anterior a la ventana para que la línea
        // empiece en el borde izquierdo.
        while self.muestras.len() > 2
            && self
                .muestras
                .get(1)
                .is_some_and(|m| ms.saturating_sub(m.ms) >= VENTANA_MS)
        {
            self.muestras.pop_front();
        }
        while self.muestras.len() > MAX_MUESTRAS {
            self.muestras.pop_front();
        }
    }

    /// Muestras, de la más antigua a la más reciente.
    pub fn muestras(&self) -> impl ExactSizeIterator<Item = &Muestra> {
        self.muestras.iter()
    }

    /// Número de muestras.
    pub fn len(&self) -> usize {
        self.muestras.len()
    }

    /// `true` sin muestras.
    pub fn is_empty(&self) -> bool {
        self.muestras.is_empty()
    }

    /// Velocidad máxima dentro de la ventana.
    pub fn maxima(&self) -> u64 {
        self.muestras.iter().map(|m| m.velocidad).max().unwrap_or(0)
    }

    /// Trazo en un rectángulo de `ancho` × `alto` (píxeles lógicos), con el
    /// presente en el borde derecho y hace 60 s en el izquierdo.
    pub fn trazo(&self, ancho: f32, alto: f32) -> Trazo {
        let escala = escala_bonita(self.maxima());
        let Some(ultima) = self.muestras.back() else {
            return Trazo {
                linea: String::new(),
                area: String::new(),
                escala,
            };
        };
        #[allow(clippy::cast_precision_loss)]
        let punto = |m: &Muestra| -> (f32, f32) {
            let edad = ultima.ms.saturating_sub(m.ms) as f32;
            let x = (ancho * (1.0 - edad / VENTANA_MS as f32)).clamp(0.0, ancho);
            let y = alto * (1.0 - (m.velocidad as f32 / escala as f32).min(1.0));
            (x, y)
        };
        let mut linea = String::with_capacity(self.muestras.len() * 16);
        let mut primera_x = ancho;
        for (i, m) in self.muestras.iter().enumerate() {
            let (x, y) = punto(m);
            if i == 0 {
                primera_x = x;
            }
            let orden = if i == 0 { 'M' } else { 'L' };
            // Escribir en un String no falla.
            let _ = write!(linea, "{orden}{x:.1} {y:.1} ");
        }
        let linea = linea.trim_end().to_owned();
        let (ultima_x, _) = punto(ultima);
        let area = format!("{linea} L{ultima_x:.1} {alto:.1} L{primera_x:.1} {alto:.1} Z");
        Trazo {
            linea,
            area,
            escala,
        }
    }
}

/// El menor de 1, 2 o 5 × 10ⁿ que es ≥ `v` (al menos 1 MB/s, para que una
/// copia parada no dibuje ruido a toda altura).
pub fn escala_bonita(v: u64) -> u64 {
    const MINIMO: u64 = 1_000_000;
    let v = v.max(MINIMO);
    let mut base: u64 = 1;
    loop {
        for f in [1u64, 2, 5] {
            let c = base.saturating_mul(f);
            if c >= v {
                return c;
            }
        }
        if base > u64::MAX / 10 {
            return u64::MAX;
        }
        base *= 10;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escalas() {
        assert_eq!(escala_bonita(0), 1_000_000);
        assert_eq!(escala_bonita(1_000_001), 2_000_000);
        assert_eq!(escala_bonita(2_500_000), 5_000_000);
        assert_eq!(escala_bonita(480_000_000), 500_000_000);
        assert_eq!(escala_bonita(501_000_000), 1_000_000_000);
        assert_eq!(escala_bonita(u64::MAX), u64::MAX);
    }

    #[test]
    fn ventana_y_tope() {
        let mut h = HistoriaVelocidad::nueva();
        for i in 0..2000u64 {
            h.anotar(i * 100, i);
        }
        // 60 s a 10 Hz más la muestra anterior al borde.
        assert_eq!(h.len(), 601);
        let primera = h.muestras().next().copied();
        assert_eq!(primera.map(|m| m.ms), Some(199_900 - 60_000));
        // Muestras muy juntas se funden; desordenadas, se ignoran.
        h.anotar(199_910, 7);
        assert_eq!(h.len(), 601);
        h.anotar(10, 7);
        assert_eq!(h.muestras().last().map(|m| m.velocidad), Some(7));
        let mut h = HistoriaVelocidad::nueva();
        for i in 0..5000u64 {
            h.anotar(i * 41, i);
        }
        assert!(h.len() <= MAX_MUESTRAS);
    }

    #[test]
    fn trazo() {
        let mut h = HistoriaVelocidad::nueva();
        assert_eq!(h.trazo(100.0, 50.0).linea, "");
        h.anotar(0, 0);
        h.anotar(30_000, 500_000);
        h.anotar(60_000, 1_000_000);
        let t = h.trazo(100.0, 50.0);
        assert_eq!(t.escala, 1_000_000);
        assert_eq!(t.linea, "M0.0 50.0 L50.0 25.0 L100.0 0.0");
        assert_eq!(
            t.area,
            "M0.0 50.0 L50.0 25.0 L100.0 0.0 L100.0 50.0 L0.0 50.0 Z"
        );
    }
}
