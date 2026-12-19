// SPDX-License-Identifier: GPL-3.0-or-later

//! Generador pseudoaleatorio determinista (SplitMix64).
//!
//! No es criptográfico: solo tiene que ser rápido y dar los mismos bytes en
//! cualquier sistema y versión, para que el corpus sea reproducible.

#[derive(Clone)]
pub struct Rng(u64);

impl Rng {
    #[cfg(test)]
    pub fn new(semilla: u64) -> Self {
        Self(semilla)
    }

    /// Deriva una semilla nueva a partir de esta y de un texto (por ejemplo, una ruta).
    pub fn derivar(semilla: u64, texto: &str) -> Self {
        // FNV-1a sobre el texto, mezclado con la semilla.
        let mut h: u64 = 0xcbf2_9ce4_8422_2325 ^ semilla;
        for b in texto.bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        let mut r = Self(h);
        r.next_u64();
        r
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// Entero uniforme en `[min, max]`.
    pub fn rango(&mut self, min: u64, max: u64) -> u64 {
        debug_assert!(min <= max);
        let ancho = max - min;
        if ancho == u64::MAX {
            return self.next_u64();
        }
        min + self.next_u64() % (ancho + 1)
    }

    /// Real uniforme en `[0, 1)`.
    pub fn unidad(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Tamaño con distribución log-uniforme en `[min, max]`: tantos ficheros de
    /// 1-10 KB como de 10-100 KB, como pasa en los discos reales.
    ///
    /// Solo usa enteros: `ln` y `exp` dependen de la libm de cada sistema y
    /// darían tamaños distintos en Linux, macOS y Windows. Elige una octava
    /// `[2^k, 2^(k+1))` al azar y un valor uniforme dentro de ella.
    pub fn log_uniforme(&mut self, min: u64, max: u64) -> u64 {
        let (min, max) = (min.max(1), max.max(1));
        debug_assert!(min <= max && max < 1 << 62);
        let (a, b) = (u64::from(min.ilog2()), u64::from(max.ilog2()));
        loop {
            let k = self.rango(a, b);
            let base = 1u64 << k;
            let x = base + self.rango(0, base - 1);
            if (min..=max).contains(&x) {
                return x;
            }
        }
    }

    pub fn llenar(&mut self, buf: &mut [u8]) {
        let (trozos, resto) = buf.as_chunks_mut::<8>();
        for t in trozos {
            *t = self.next_u64().to_le_bytes();
        }
        let ultimo = self.next_u64().to_le_bytes();
        resto.copy_from_slice(&ultimo[..resto.len()]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn es_determinista() {
        let mut a = Rng::derivar(42, "x/y.bin");
        let mut b = Rng::derivar(42, "x/y.bin");
        for _ in 0..100 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
        let mut c = Rng::derivar(42, "x/z.bin");
        assert_ne!(Rng::derivar(42, "x/y.bin").next_u64(), c.next_u64());
    }

    #[test]
    fn valor_fijo_entre_versiones() {
        // Si esto cambia, todos los corpus generados dejan de ser comparables.
        assert_eq!(Rng::new(0).next_u64(), 0xe220_a839_7b1d_cdaf);
    }

    #[test]
    fn rangos_dentro_de_los_limites() {
        let mut r = Rng::new(7);
        for _ in 0..10_000 {
            let x = r.log_uniforme(512, 16 * 1024);
            assert!((512..=16 * 1024).contains(&x));
            let y = r.rango(3, 9);
            assert!((3..=9).contains(&y));
        }
    }
}
