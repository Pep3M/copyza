// SPDX-License-Identifier: GPL-3.0-or-later

//! Piezas pequeñas compartidas por el motor.

use std::sync::{Mutex, MutexGuard};

use copyza_hash::{Algoritmo, HashEnFlujo, Huella};

/// Toma un cerrojo aunque otro hilo haya entrado en pánico con él tomado: los
/// datos protegidos son contadores y listas que siguen siendo válidos.
pub(crate) fn bloquear<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Milisegundos desde 1970 (UTC).
pub(crate) fn ahora_ms() -> i64 {
    match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_millis()).unwrap_or(i64::MAX),
        Err(_) => 0,
    }
}

/// Milisegundos desde 1970 de una fecha del sistema de ficheros.
pub(crate) fn ms_de(t: Option<std::time::SystemTime>) -> Option<i64> {
    let t = t?;
    Some(match t.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_millis()).unwrap_or(i64::MAX),
        Err(e) => -i64::try_from(e.duration().as_millis()).unwrap_or(i64::MAX),
    })
}

/// Lee `"<algoritmo>:<hex>"` (formato de `Huella` en el diario).
pub(crate) fn huella_desde_texto(texto: &str) -> Option<Huella> {
    texto.parse().ok()
}

/// Hash en flujo del algoritmo pedido. Es la única puerta del motor a
/// copyza-hash para calcular huellas, así que cambiar de implementación (p. ej.
/// el BLAKE3 por subárboles del paquete A) se hace solo aquí.
///
/// Un fichero grande puede repartir su BLAKE3 entre los hilos de hash del
/// proceso (`HashEnFlujo::para_fichero`), salvo en modo discreto: esos
/// hilos no llevan la prioridad baja, y el modo discreto no debe ocupar más
/// núcleos.
pub(crate) fn nuevo_hash(alg: Algoritmo, tamano: u64, discreto: bool) -> HashEnFlujo {
    if discreto {
        HashEnFlujo::nuevo(alg)
    } else {
        HashEnFlujo::para_fichero(alg, tamano)
    }
}
