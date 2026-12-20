// SPDX-License-Identifier: GPL-3.0-or-later

//! Ctrl+C (SIGINT/SIGTERM en Unix, Ctrl+C/Ctrl+Break en Windows).
//!
//! La primera pulsación cancela la tarea de forma ordenada con el [`Mando`]:
//! el motor abandona lo que está en curso, borra sus temporales y deja el
//! diario como `cancelada`, así que `copyza resume` la puede terminar. La
//! segunda sale al momento con el código 130; el diario permite reanudar
//! igualmente.

use std::io::Write;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, PoisonError};

use copyza_core::Mando;

use crate::codigos;

static MANDO: Mutex<Option<Mando>> = Mutex::new(None);
static PULSACIONES: AtomicU32 = AtomicU32::new(0);

/// Instala el manejador. Si no se puede (muy raro), Ctrl+C sale sin más,
/// como cualquier programa, y el diario sigue permitiendo reanudar.
pub fn instalar() {
    let _ = ctrlc::set_handler(|| {
        let n = PULSACIONES.fetch_add(1, Ordering::SeqCst) + 1;
        let mando = MANDO.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let mut err = std::io::stderr().lock();
        match mando {
            Some(m) if n == 1 && m.cancelar().is_ok() => {
                let _ = writeln!(
                    err,
                    "\ncopyza: cancelando… Lo ya copiado se queda y la tarea se puede reanudar. \
                     Pulsa Ctrl+C otra vez para salir ya."
                );
            }
            _ => {
                let _ = writeln!(err, "\ncopyza: interrumpido.");
                std::process::exit(i32::from(codigos::INTERRUMPIDA));
            }
        }
    });
}

/// Ctrl+C cancelará esta tarea.
pub fn vigilar(mando: Mando) {
    *MANDO.lock().unwrap_or_else(PoisonError::into_inner) = Some(mando);
}
