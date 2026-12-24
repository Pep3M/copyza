// SPDX-License-Identifier: GPL-3.0-or-later

//! Historia de la velocidad de los últimos 60 s y su dibujo para la gráfica
//! del detalle de cada copia (un `Path` de Slint con `commands` en sintaxis
//! SVG, como en el spike).
//!
//! La historia guarda una muestra por evento `progreso` (cada 100 ms) con el
//! tiempo de la tarea (`ms` del evento), así que reproducir una traza da la
//! misma historia que el motor en vivo. Ocupa como mucho [`MAX_MUESTRAS`]
//! muestras pase lo que pase.
//!
//! **R3 (fase3-rediseno §1 y §2.4):** cada muestra lleva además qué limitaba
//! la copia (`limita` del `progreso`) y, cuando el motor las da, las
//! capacidades del origen y del destino. De ahí salen [`HistoriaVelocidad::dibujo`]
//! (la línea real, las dos capacidades en discontinua y el punto de ahora),
//! la escala de los ejes ([`escala_ejes`]) y la franja de tramos de qué frenaba
//! ([`HistoriaVelocidad::tramos`]).

use std::collections::VecDeque;
use std::fmt::Write as _;

use copyza_core::Limitante;

/// Ventana del gráfico.
pub const VENTANA_MS: u64 = 60_000;

/// Muestras guardadas como mucho (60 s a 10 Hz, con holgura).
pub const MAX_MUESTRAS: usize = 1200;

/// Muestras más juntas que esto se funden en una (la última manda).
const SEPARACION_MINIMA_MS: u64 = 40;

/// Una muestra: tiempo de la tarea, velocidad y, si se saben, qué limitaba
/// y las capacidades de cada lado.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Muestra {
    /// Milisegundos desde el inicio de la tarea.
    pub ms: u64,
    /// Bytes/s.
    pub velocidad: u64,
    // --- R3: franja de tramos y capacidades ---
    /// Qué limitaba la copia (el `limita` del `progreso`).
    pub limita: Option<Limitante>,
    /// Lo que da el origen leyendo, bytes/s (`capacidad_lectura`).
    pub lectura: Option<u64>,
    /// Lo que da el destino escribiendo, bytes/s (`capacidad_escritura`).
    pub escritura: Option<u64>,
    // --- fin R3 ---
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
    /// Velocidad que corresponde a la parte de arriba del gráfico (bytes/s):
    /// el tope de [`escala_ejes`], para que la escala no cambie a cada tic.
    pub escala: u64,
}

impl HistoriaVelocidad {
    /// Historia vacía.
    pub fn nueva() -> Self {
        Self::default()
    }

    /// Anota una muestra con solo la velocidad.
    pub fn anotar(&mut self, ms: u64, velocidad: u64) {
        self.anotar_muestra(Muestra {
            ms,
            velocidad,
            ..Muestra::default()
        });
    }

    /// Anota una muestra. Las muestras que llegan desordenadas (no debería
    /// pasar) se ignoran.
    pub fn anotar_muestra(&mut self, m: Muestra) {
        let ms = m.ms;
        if let Some(ultima) = self.muestras.back_mut() {
            if ms < ultima.ms {
                return;
            }
            if ms - ultima.ms < SEPARACION_MINIMA_MS {
                *ultima = m;
                return;
            }
        }
        self.muestras.push_back(m);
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
        let escala = escala_ejes(self.maxima()).tope;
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

// --- R3: gráfica con ejes, capacidades y franja de tramos ---

/// Divisiones del eje vertical como mucho.
pub const MAX_DIVISIONES: u64 = 5;

/// Escala del eje vertical: de 0 a `tope` en `divisiones` pasos de `paso`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Escala {
    /// Valor de la parte de arriba (bytes/s).
    pub tope: u64,
    /// Distancia entre dos líneas (bytes/s): 1, 2 o 5 × 10ⁿ.
    pub paso: u64,
    /// Número de pasos (1 a [`MAX_DIVISIONES`]).
    pub divisiones: u64,
}

impl Escala {
    /// Los valores de las líneas, de arriba (el tope) a abajo (0).
    pub fn valores(&self) -> Vec<u64> {
        (0..=self.divisiones)
            .rev()
            .map(|i| self.paso.saturating_mul(i))
            .collect()
    }
}

/// Escala «bonita» para `maximo` (bytes/s): el menor paso de 1, 2 o 5 × 10ⁿ
/// con el que `maximo` cabe en [`MAX_DIVISIONES`] pasos o menos. Al menos
/// 1 MB/s de tope, para que una copia parada no dibuje ruido a toda altura.
pub fn escala_ejes(maximo: u64) -> Escala {
    const MINIMO: u64 = 1_000_000;
    let v = maximo.max(MINIMO);
    let mut base: u64 = 1;
    loop {
        for f in [1u64, 2, 5] {
            let paso = base.saturating_mul(f);
            let n = v.div_ceil(paso);
            if n <= MAX_DIVISIONES {
                let n = n.max(1);
                return Escala {
                    tope: paso.saturating_mul(n),
                    paso,
                    divisiones: n,
                };
            }
        }
        if base > u64::MAX / 10 {
            return Escala {
                tope: u64::MAX,
                paso: u64::MAX,
                divisiones: 1,
            };
        }
        base *= 10;
    }
}

/// Un tramo de la franja: de `desde` a `hasta` (fracciones del ancho, 0 a la
/// izquierda, hace 60 s; 1 a la derecha, ahora) frenaba `limita`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tramo {
    /// Principio, fracción del ancho.
    pub desde: f32,
    /// Fin, fracción del ancho.
    pub hasta: f32,
    /// Qué frenaba.
    pub limita: Limitante,
}

/// La gráfica entera, en una caja de `ancho` × `alto`.
#[derive(Debug, Clone, PartialEq)]
pub struct Dibujo {
    /// Línea de la velocidad real; vacía sin muestras.
    pub linea: String,
    /// La misma, cerrada por abajo, para el área.
    pub area: String,
    /// Capacidad del origen, en discontinua; vacía si el motor no la da.
    pub origen: String,
    /// Capacidad del destino, en discontinua; vacía si el motor no la da.
    pub destino: String,
    /// Escala del eje vertical.
    pub escala: Escala,
    /// El punto de ahora (fracciones de la caja: x a la derecha, y desde
    /// arriba), si hay muestras.
    pub punto: Option<(f32, f32)>,
}

/// Largo de cada trazo y de cada hueco de la discontinua (en unidades de la
/// caja).
const TRAZO_DISCONTINUA: f32 = 6.0;
const HUECO_DISCONTINUA: f32 = 5.0;

impl HistoriaVelocidad {
    /// Lo más alto que tiene que caber: la velocidad y la capacidad del lado
    /// que frena (la del otro lado puede salirse por arriba, como en el
    /// boceto: un NVMe que da 3 GB/s no aplasta una copia a 100 MB/s).
    fn maximo_a_la_vista(&self) -> u64 {
        self.muestras
            .iter()
            .map(|m| {
                let cap = match (m.lectura, m.escritura) {
                    (Some(a), Some(b)) => a.min(b),
                    (Some(a), None) | (None, Some(a)) => a,
                    (None, None) => 0,
                };
                m.velocidad.max(cap)
            })
            .max()
            .unwrap_or(0)
    }

    /// Posición de una muestra en la caja.
    #[allow(clippy::cast_precision_loss)]
    fn punto(&self, m: &Muestra, valor: u64, ancho: f32, alto: f32, tope: u64) -> (f32, f32) {
        let ahora = self.muestras.back().map_or(m.ms, |u| u.ms);
        let edad = ahora.saturating_sub(m.ms) as f32;
        let x = (ancho * (1.0 - edad / VENTANA_MS as f32)).clamp(0.0, ancho);
        let y = alto * (1.0 - (valor as f32 / tope as f32).min(1.0));
        (x, y)
    }

    /// La gráfica entera en una caja de `ancho` × `alto`.
    pub fn dibujo(&self, ancho: f32, alto: f32) -> Dibujo {
        let escala = escala_ejes(self.maximo_a_la_vista());
        let tope = escala.tope;
        let Some(ultima) = self.muestras.back() else {
            return Dibujo {
                linea: String::new(),
                area: String::new(),
                origen: String::new(),
                destino: String::new(),
                escala,
                punto: None,
            };
        };
        let puntos: Vec<(f32, f32)> = self
            .muestras
            .iter()
            .map(|m| self.punto(m, m.velocidad, ancho, alto, tope))
            .collect();
        let linea = polilinea(&puntos);
        let primera_x = puntos.first().map_or(ancho, |p| p.0);
        let (ultima_x, ultima_y) = self.punto(ultima, ultima.velocidad, ancho, alto, tope);
        let area = format!("{linea} L{ultima_x:.1} {alto:.1} L{primera_x:.1} {alto:.1} Z");
        let capacidad = |f: fn(&Muestra) -> Option<u64>| {
            let mut s = String::new();
            let mut tramo: Vec<(f32, f32)> = Vec::new();
            for m in &self.muestras {
                match f(m) {
                    Some(v) => tramo.push(self.punto(m, v, ancho, alto, tope)),
                    None => {
                        discontinua(&tramo, &mut s);
                        tramo.clear();
                    }
                }
            }
            discontinua(&tramo, &mut s);
            s.trim_end().to_owned()
        };
        Dibujo {
            linea,
            area,
            origen: capacidad(|m| m.lectura),
            destino: capacidad(|m| m.escritura),
            escala,
            punto: Some((
                if ancho > 0.0 { ultima_x / ancho } else { 1.0 },
                if alto > 0.0 { ultima_y / alto } else { 1.0 },
            )),
        }
    }

    /// La franja de qué frenaba: tramos seguidos con el mismo `limita`,
    /// fundidos, de izquierda a derecha. Lo que no tiene dato queda sin
    /// tramo (hueco).
    #[allow(clippy::cast_precision_loss)]
    pub fn tramos(&self) -> Vec<Tramo> {
        let Some(ultima) = self.muestras.back() else {
            return Vec::new();
        };
        let x = |ms: u64| {
            let edad = ultima.ms.saturating_sub(ms) as f32;
            (1.0 - edad / VENTANA_MS as f32).clamp(0.0, 1.0)
        };
        let mut out: Vec<Tramo> = Vec::new();
        let mut iter = self.muestras.iter().peekable();
        while let Some(m) = iter.next() {
            let desde = x(m.ms);
            let hasta = iter.peek().map_or(1.0, |s| x(s.ms));
            let Some(l) = m.limita else { continue };
            if hasta <= desde {
                continue;
            }
            match out.last_mut() {
                Some(t) if t.limita == l && (t.hasta - desde).abs() < f32::EPSILON => {
                    t.hasta = hasta;
                }
                _ => out.push(Tramo {
                    desde,
                    hasta,
                    limita: l,
                }),
            }
        }
        out
    }
}

/// `M x y L x y …` de unos puntos.
fn polilinea(puntos: &[(f32, f32)]) -> String {
    let mut s = String::with_capacity(puntos.len() * 16);
    for (i, (x, y)) in puntos.iter().enumerate() {
        let orden = if i == 0 { 'M' } else { 'L' };
        // Escribir en un String no falla.
        let _ = write!(s, "{orden}{x:.1} {y:.1} ");
    }
    s.trim_end().to_owned()
}

/// Añade a `s` la polilínea `puntos` en discontinua: trazos de
/// [`TRAZO_DISCONTINUA`] separados por huecos de [`HUECO_DISCONTINUA`]
/// (el `Path` de Slint no tiene `stroke-dasharray`).
fn discontinua(puntos: &[(f32, f32)], s: &mut String) {
    if puntos.len() < 2 {
        return;
    }
    // Por dónde va el patrón: dentro de un trazo (`pintando`) y cuánto le
    // queda.
    let mut pintando = true;
    let mut queda = TRAZO_DISCONTINUA;
    let mut abierto = false;
    for par in puntos.windows(2) {
        let [(x0, y0), (x1, y1)] = [par[0], par[1]];
        let largo = (x1 - x0).hypot(y1 - y0);
        if largo <= f32::EPSILON {
            continue;
        }
        let mut hecho = 0.0f32;
        while hecho < largo {
            let paso = queda.min(largo - hecho);
            let a = hecho / largo;
            let b = (hecho + paso) / largo;
            if pintando {
                if !abierto {
                    let _ = write!(s, "M{:.1} {:.1} ", x0 + (x1 - x0) * a, y0 + (y1 - y0) * a);
                    abierto = true;
                }
                let _ = write!(s, "L{:.1} {:.1} ", x0 + (x1 - x0) * b, y0 + (y1 - y0) * b);
            }
            hecho += paso;
            queda -= paso;
            if queda <= f32::EPSILON {
                pintando = !pintando;
                abierto = false;
                queda = if pintando {
                    TRAZO_DISCONTINUA
                } else {
                    HUECO_DISCONTINUA
                };
            }
        }
    }
}
// --- fin R3 ---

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

    // --- R3 ---
    #[test]
    fn escala_de_los_ejes() {
        let e = escala_ejes(410_000_000);
        assert_eq!(
            (e.tope, e.paso, e.divisiones),
            (500_000_000, 100_000_000, 5)
        );
        assert_eq!(
            e.valores(),
            vec![
                500_000_000,
                400_000_000,
                300_000_000,
                200_000_000,
                100_000_000,
                0
            ]
        );
        let e = escala_ejes(185_000_000);
        assert_eq!((e.tope, e.paso, e.divisiones), (200_000_000, 50_000_000, 4));
        let e = escala_ejes(65_000_000);
        assert_eq!((e.tope, e.paso, e.divisiones), (80_000_000, 20_000_000, 4));
        // Parada: 1 MB/s de tope en pasos de 200 kB/s.
        let e = escala_ejes(0);
        assert_eq!((e.tope, e.paso, e.divisiones), (1_000_000, 200_000, 5));
        let e = escala_ejes(3_000_000);
        assert_eq!((e.tope, e.paso, e.divisiones), (3_000_000, 1_000_000, 3));
        assert_eq!(escala_ejes(u64::MAX).tope, u64::MAX);
    }

    fn con(ms: u64, v: u64, l: Option<Limitante>, cap: Option<(u64, u64)>) -> Muestra {
        Muestra {
            ms,
            velocidad: v,
            limita: l,
            lectura: cap.map(|c| c.0),
            escritura: cap.map(|c| c.1),
        }
    }

    #[test]
    fn tramos_seguidos_se_funden_y_los_huecos_quedan() {
        let mut h = HistoriaVelocidad::nueva();
        assert!(h.tramos().is_empty());
        let d = Some(Limitante::DiscoDestino);
        let p = Some(Limitante::PorFichero);
        for (ms, l) in [
            (0, d),
            (15_000, d),
            (30_000, p),
            (45_000, None),
            (60_000, d),
        ] {
            h.anotar_muestra(con(ms, 1, l, None));
        }
        let t = h.tramos();
        assert_eq!(t.len(), 2, "{t:?}");
        assert_eq!(
            (t[0].desde, t[0].hasta, t[0].limita),
            (0.0, 0.5, Limitante::DiscoDestino)
        );
        assert_eq!(
            (t[1].desde, t[1].hasta, t[1].limita),
            (0.5, 0.75, Limitante::PorFichero)
        );
    }

    #[test]
    fn dibujo_con_capacidades_y_punto() {
        let mut h = HistoriaVelocidad::nueva();
        let sin = h.dibujo(100.0, 50.0);
        assert!(sin.linea.is_empty() && sin.origen.is_empty() && sin.punto.is_none());
        h.anotar_muestra(con(0, 0, None, None));
        h.anotar_muestra(con(
            30_000,
            100_000_000,
            None,
            Some((3_000_000_000, 180_000_000)),
        ));
        h.anotar_muestra(con(
            60_000,
            150_000_000,
            None,
            Some((3_000_000_000, 180_000_000)),
        ));
        let d = h.dibujo(100.0, 50.0);
        // Cabe la capacidad del destino (la que frena); la del origen se sale
        // por arriba.
        assert_eq!(d.escala.tope, 200_000_000);
        assert_eq!(d.linea, "M0.0 50.0 L50.0 25.0 L100.0 12.5");
        assert_eq!(d.punto, Some((1.0, 0.25)));
        assert!(
            d.origen.starts_with("M50.0 0.0 L56.0 0.0 M61.0 0.0"),
            "{}",
            d.origen
        );
        assert!(
            d.destino.starts_with("M50.0 5.0 L56.0 5.0"),
            "{}",
            d.destino
        );
        // Sin capacidades, sin líneas discontinuas.
        let mut h = HistoriaVelocidad::nueva();
        h.anotar(0, 5);
        h.anotar(1000, 5);
        let d = h.dibujo(100.0, 50.0);
        assert!(d.origen.is_empty() && d.destino.is_empty());
    }
    // --- fin R3 ---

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
