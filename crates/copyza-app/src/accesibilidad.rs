// SPDX-License-Identifier: GPL-3.0-or-later

//! Accesibilidad que necesita Rust (fase3 §7.K):
//!
//! - **Región viva**: la ventana tiene un texto con
//!   `accessible-live-region: polite` (`VentanaPrincipal.anuncio`). Con cada
//!   instantánea del puente, [`anunciar`] le pone lo que diga
//!   [`copyza_vista::anuncios::Anunciador`]: el fin de cada tarea, los
//!   errores nuevos agrupados y los conflictos pendientes. Nunca el progreso.
//! - **«Reducir movimiento» del sistema**: [`leer_movimiento_del_sistema`]
//!   lo pregunta tras el primer fotograma (puede tardar: D-Bus, un proceso
//!   hijo) y lo suma al ajuste propio en el global `Tema`.
//!
//! El resto (roles, nombres, foco, contraste) está en los `.slint` y lo
//! comprueban `tests/accesibilidad.rs` y `tests/idiomas.rs`.

use std::cell::RefCell;
use std::time::Instant;

use copyza_vista::anuncios::Anunciador;
use copyza_vista::{Idioma, Instantanea};
use slint::ComponentHandle;

use crate::{Tema, VentanaPrincipal};

struct Estado {
    anunciador: Anunciador,
    inicio: Instant,
    /// Alterna un espacio de anchura cero al final para que el lector
    /// vuelva a leer una frase igual a la anterior.
    alterna: bool,
}

thread_local! {
    static ESTADO: RefCell<Option<Estado>> = const { RefCell::new(None) };
}

/// Empieza a anunciar en `idioma` (una vez por ventana, desde
/// `App::conectar`).
pub fn conectar(idioma: Idioma) {
    ESTADO.with(|e| {
        *e.borrow_mut() = Some(Estado {
            anunciador: Anunciador::nuevo(idioma),
            inicio: Instant::now(),
            alterna: false,
        });
    });
}

/// Pone en la región viva lo que haya que anunciar tras esta instantánea.
pub fn anunciar(ui: &VentanaPrincipal, inst: &Instantanea) {
    let frase = ESTADO.with(|e| {
        let mut e = e.borrow_mut();
        let e = e.as_mut()?;
        let ahora = u64::try_from(e.inicio.elapsed().as_millis()).unwrap_or(u64::MAX);
        let mut frase = e.anunciador.observar(inst, ahora)?;
        e.alterna = !e.alterna;
        if e.alterna {
            frase.push('\u{200b}');
        }
        Some(frase)
    });
    if let Some(f) = frase {
        ui.set_anuncio(f.into());
    }
}

/// Pregunta al sistema si pide reducir el movimiento (en otro hilo) y, si lo
/// pide, quita las animaciones. Llamar tras el primer fotograma.
pub fn leer_movimiento_del_sistema(ui: &VentanaPrincipal) {
    let debil = ui.as_weak();
    let lanzado = std::thread::Builder::new()
        .name("copyza-movimiento".to_owned())
        .spawn(move || {
            if copyza_io::escritorio::movimiento_reducido() == Some(true) {
                // Si la ventana ya se cerró, no hay nada que cambiar.
                let _ = debil.upgrade_in_event_loop(|ui| {
                    ui.global::<Tema<'_>>()
                        .set_movimiento_reducido_sistema(true);
                });
            }
        });
    if let Err(e) = lanzado {
        eprintln!("copyza-app: no se pudo leer «reducir movimiento» del sistema: {e}");
    }
}
