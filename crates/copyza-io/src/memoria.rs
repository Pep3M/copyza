// SPDX-License-Identifier: GPL-3.0-or-later

//! Devolver al sistema la memoria que el asignador ya no usa.
//!
//! Con glibc, cada hilo que reserva memoria se queda con una «arena» propia
//! (hasta 8 por núcleo) y lo que se libera en ella no vuelve al sistema salvo
//! el último trozo de cada una. Un proceso que vive mucho y lanza copias
//! seguidas (la interfaz: un pool de hilos del motor por copia) acaba con
//! decenas de MiB libres pero retenidos (medido en la fase `cien` de
//! `crates/copyza-app/medir/medir.py`: +52 MiB tras 100 copias con sus
//! tarjetas cerradas, ver `docs/benchmarks.md`, «Interfaz (Fase 3)»).
//!
//! Dos remedios, solo para procesos que viven mucho (la interfaz; la CLI no
//! los necesita):
//!
//! - [`preparar_proceso_largo`], al arrancar: fija el umbral de `mmap` de
//!   glibc en [`UMBRAL_MMAP`]. Sin fijarlo, glibc lo sube solo (hasta 32 MiB)
//!   en cuanto se libera un bloque grande, y desde entonces los búferes de
//!   1-8 MiB del motor salen de las arenas y se quedan en ellas al
//!   liberarse. Fijo, cada búfer grande es su propio `mmap` y vuelve al
//!   sistema al soltarlo. Los búferes del motor se reservan una vez por
//!   hilo y copia (`PoolDeBuffers`), no por fichero: el `mmap` de más no se
//!   nota en la velocidad.
//! - [`devolver_memoria_libre`], al terminar cada copia y al cerrar su
//!   tarjeta, desde el hilo de servicios: `malloc_trim(0)` recorre todas las
//!   arenas y devuelve con `madvise` las páginas enteras libres. Unos
//!   milisegundos, fuera del camino caliente.
//!
//! No se limita el número de arenas (`M_ARENA_MAX`), que haría competir por
//! el cerrojo del asignador a los hilos del motor mientras copian.
//!
//! En el resto de sistemas (y con otra libc) no hace nada: sus asignadores
//! ya devuelven la memoria libre por su cuenta.

/// Umbral de `mmap` fijo para los procesos largos: lo que pida esto o más
/// va en su propio `mmap`.
pub const UMBRAL_MMAP: usize = 256 << 10;

/// Ajusta el asignador para un proceso que vive mucho y copia muchas veces
/// (ver el módulo). Llamar al arrancar, antes de crear hilos. Devuelve
/// `true` si lo ajustó (solo Linux con glibc; en el resto, `false`).
pub fn preparar_proceso_largo() -> bool {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        let umbral = libc::c_int::try_from(UMBRAL_MMAP).unwrap_or(libc::c_int::MAX);
        // SAFETY: `mallopt` solo cambia un parámetro del asignador; no recibe
        // punteros.
        let r = unsafe { libc::mallopt(libc::M_MMAP_THRESHOLD, umbral) };
        r == 1
    }
    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    {
        false
    }
}

/// Devuelve al sistema la memoria libre que retiene el asignador. Devuelve
/// `true` si soltó algo (solo Linux con glibc; en el resto, `false`).
pub fn devolver_memoria_libre() -> bool {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        // SAFETY: `malloc_trim` no recibe punteros ni toca memoria del
        // llamador; es segura desde cualquier hilo (toma el cerrojo de cada
        // arena).
        let r = unsafe { libc::malloc_trim(0) };
        r != 0
    }
    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preparar_proceso_largo_no_rompe_nada() {
        let hecho = preparar_proceso_largo();
        assert_eq!(hecho, cfg!(all(target_os = "linux", target_env = "gnu")));
        let v = vec![1u8; 2 * UMBRAL_MMAP];
        assert!(v.iter().all(|&b| b == 1));
    }

    #[test]
    fn devolver_memoria_no_rompe_nada() {
        // Reserva y suelta algo, y comprueba que después se puede seguir
        // reservando con normalidad.
        let v: Vec<Vec<u8>> = (0..64).map(|i| vec![i as u8; 64 * 1024]).collect();
        drop(v);
        let _ = devolver_memoria_libre();
        let w = vec![7u8; 1 << 20];
        assert!(w.iter().all(|&b| b == 7));
    }
}
