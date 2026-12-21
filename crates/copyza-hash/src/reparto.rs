// SPDX-License-Identifier: GPL-3.0-or-later

//! Reparto del BLAKE3 de un fichero grande entre varios hilos.
//!
//! BLAKE3 es un árbol: los subárboles de un trozo se pueden hashear en
//! paralelo y combinarse después, y la huella es la misma que en serie.
//! `blake3::Hasher::update_rayon` lo hace con Rayon; aquí se le da un pool
//! propio y pequeño ([`MAX_HILOS`]) y solo lo usan a la vez
//! [`MAX_REPARTOS`] hashes, y solo mientras no haya más de [`MAX_ACTIVOS`]
//! ficheros grandes hasheando. Con muchos ficheros grandes en vuelo, el
//! paralelismo entre ficheros ya ocupa los núcleos: los que no consiguen
//! plaza hashean en su hilo, como antes, sin esperar a nadie.
//!
//! El orden no cambia: cada trozo se termina de hashear antes de volver al
//! observador, así que la lectura única y el orden de entrega siguen igual.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Tamaño de fichero desde el que su hash puede repartirse (64 MiB). Por
/// debajo, el fichero se hashea en poco más de 30 ms en un núcleo y el
/// reparto no compensa.
pub const UMBRAL_REPARTO: u64 = 64 << 20;

/// Trozo mínimo que se reparte. `blake3` avisa de que en x86_64 el reparto
/// es más lento que en serie por debajo de unos 128 KiB; con 512 KiB cada
/// uno de los hilos recibe al menos 128 KiB.
const TROZO_MINIMO: usize = 512 << 10;

/// Hilos del pool de hash de todo el proceso (como mucho los núcleos).
const MAX_HILOS: usize = 4;

/// Hashes que pueden usar el pool a la vez. El hilo que llama espera a que
/// el pool termine su trozo, así que con dos plazas el pool no se queda
/// parado entre trozo y trozo de un fichero y nunca hay más de
/// [`MAX_HILOS`] hilos de hash de más en el proceso.
const MAX_REPARTOS: usize = 2;

static REPARTOS: AtomicUsize = AtomicUsize::new(0);

/// Si hay más de estos ficheros grandes hasheando a la vez, nadie reparte:
/// el paralelismo entre ficheros ya ocupa los núcleos y el pool solo
/// añadiría CPU (despertar hilos, repartir y esperar). Con `video` hacia
/// tmpfs (8 ficheros grandes a la vez), repartir siempre que había plaza
/// costaba un 8 % más de CPU de usuario sin ganar tiempo.
const MAX_ACTIVOS: usize = 4;

static ACTIVOS: AtomicUsize = AtomicUsize::new(0);

/// Este hilo está hasheando un trozo grande de un fichero grande; se
/// descuenta al soltar el valor.
struct Activo;

impl Activo {
    /// Se apunta y devuelve cuántos hay hasheando, contando este.
    fn apuntar() -> (Self, usize) {
        (Self, ACTIVOS.fetch_add(1, Ordering::AcqRel) + 1)
    }
}

impl Drop for Activo {
    fn drop(&mut self) {
        ACTIVOS.fetch_sub(1, Ordering::AcqRel);
    }
}

static POOL: OnceLock<Option<rayon_core::ThreadPool>> = OnceLock::new();

/// Pool de hash, creado la primera vez. `None` con un solo núcleo o si el
/// sistema no deja crear los hilos: entonces todo va en serie.
fn pool() -> Option<&'static rayon_core::ThreadPool> {
    POOL.get_or_init(|| {
        let nucleos = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
        let hilos = nucleos.min(MAX_HILOS);
        if hilos < 2 {
            return None;
        }
        rayon_core::ThreadPoolBuilder::new()
            .num_threads(hilos)
            .thread_name(|i| format!("copyza-hash-{i}"))
            .build()
            .ok()
    })
    .as_ref()
}

/// Plaza en el pool de hash; se suelta al soltar el valor.
struct Plaza;

impl Plaza {
    fn pedir() -> Option<Self> {
        let previo = REPARTOS.fetch_add(1, Ordering::AcqRel);
        if previo < MAX_REPARTOS {
            Some(Self)
        } else {
            REPARTOS.fetch_sub(1, Ordering::AcqRel);
            None
        }
    }
}

impl Drop for Plaza {
    fn drop(&mut self) {
        REPARTOS.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Añade `datos` al hash: repartido entre los hilos del pool si el trozo es
/// grande, no hay más de [`MAX_ACTIVOS`] ficheros grandes hasheando y hay
/// plaza; si no, en este hilo. La huella es la misma.
pub(crate) fn actualizar(h: &mut blake3::Hasher, datos: &[u8]) {
    if datos.len() < TROZO_MINIMO {
        h.update(datos);
        return;
    }
    let (_activo, activos) = Activo::apuntar();
    if activos <= MAX_ACTIVOS
        && let Some(_plaza) = Plaza::pedir()
        && let Some(pool) = pool()
    {
        pool.install(|| {
            h.update_rayon(datos);
        });
    } else {
        h.update(datos);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Datos sin patrón (para que un error de orden cambie la huella).
    fn datos(n: usize) -> Vec<u8> {
        let mut x = 0x9e37_79b9_7f4a_7c15u64;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x as u8
            })
            .collect()
    }

    fn en_serie(d: &[u8]) -> blake3::Hash {
        blake3::hash(d)
    }

    fn repartido(d: &[u8], trozo: usize) -> blake3::Hash {
        let mut h = blake3::Hasher::new();
        for t in d.chunks(trozo.max(1)) {
            actualizar(&mut h, t);
        }
        h.finalize()
    }

    #[test]
    fn misma_huella_que_en_serie_en_tamanos_limite() {
        const KIB: usize = 1024;
        const MIB: usize = 1024 * KIB;
        let tamanos = [
            0,
            1,
            KIB,
            TROZO_MINIMO - 1,
            TROZO_MINIMO,
            TROZO_MINIMO + 1,
            MIB - 1,
            MIB,
            MIB + 1,
            8 * MIB - 1,
            8 * MIB,
            8 * MIB + 1,
            3 * 8 * MIB + 12_345,
        ];
        let todo = datos(3 * 8 * MIB + 12_345);
        for &n in &tamanos {
            let d = &todo[..n];
            let esperado = en_serie(d);
            // Trozos de 1 MiB (copia), 8 MiB (relectura sin caché), del
            // tamaño entero y uno raro que no es potencia de dos.
            for trozo in [MIB, 8 * MIB, n, 777 * KIB] {
                assert_eq!(repartido(d, trozo), esperado, "tamaño {n}, trozo {trozo}");
            }
        }
    }

    #[test]
    fn misma_huella_con_varios_hilos_a_la_vez() {
        // Más hashes que plazas: unos reparten y otros van en serie.
        let d = datos(20 << 20);
        let esperado = en_serie(&d);
        std::thread::scope(|s| {
            let hilos: Vec<_> = (0..6)
                .map(|i| {
                    let d = &d;
                    s.spawn(move || repartido(d, (1 << 20) + i * 4096))
                })
                .collect();
            for h in hilos {
                assert_eq!(h.join().ok(), Some(esperado));
            }
        });
    }
}
