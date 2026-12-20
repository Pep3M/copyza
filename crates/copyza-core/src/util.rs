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

/// Lee `"<algoritmo>:<hex>"`.
///
/// PENDIENTE (integración con el paquete A): sustituir por
/// `texto.parse::<Huella>()` cuando `Huella::desde_hex` esté implementado. Se
/// hace aquí para que el diario se pueda leer sin esperar a copyza-hash.
pub(crate) fn huella_desde_texto(texto: &str) -> Option<Huella> {
    let (alg, hex) = texto.split_once(':')?;
    let alg: Algoritmo = alg.parse().ok()?;
    huella_desde_hex(alg, hex)
}

/// Huella a partir de su hexadecimal (mayúsculas o minúsculas).
pub(crate) fn huella_desde_hex(alg: Algoritmo, hex: &str) -> Option<Huella> {
    if !hex.len().is_multiple_of(2) {
        return None;
    }
    let bytes: Option<Vec<u8>> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok())
        .collect();
    Huella::nueva(alg, &bytes?).ok()
}

/// Hash en flujo del algoritmo pedido. Es la única puerta del motor a
/// copyza-hash para calcular huellas, así que cambiar de implementación (p. ej.
/// el BLAKE3 por subárboles del paquete A) se hace solo aquí.
pub(crate) fn nuevo_hash(alg: Algoritmo) -> HashEnFlujo {
    HashEnFlujo::nuevo(alg)
}
