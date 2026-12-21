// SPDX-License-Identifier: GPL-3.0-or-later

//! Tamaño de bloque por clase y detector de caída de velocidad
//! (`docs/diseno/fase2.md`, §3.6). **Paquete G**: este fichero es suyo; D
//! solo dejó el esqueleto con las firmas que usan el coordinador y las colas
//! de discos. El esqueleto no cambia nada (bloque de siempre, sin detector).
//!
//! - [`tamano_bloque`]: lo llama [`crate::cola_discos::BackendEnCola`] antes
//!   de cada lote de un ejecutor, con la clase más lenta de su grupo; si no
//!   coincide con el del `PoolDeBuffers` del ejecutor, lo sustituye por uno
//!   nuevo de ese tamaño (una vez por ejecutor).
//! - [`Ritmo::muestrear`]: el coordinador la llama en cada vuelta de su bucle
//!   (cada ~5 ms) mientras la tarea copia. Los bytes leídos y escritos por
//!   disco están en `ctx.discos.discos()` (contados al terminar cada lote) y
//!   el paralelismo de un disco se cambia con
//!   `ctx.discos.fijar_paralelismo(&id, n)`. El limitador de H
//!   (`limitador.rs`) se llama desde aquí.

use copyza_io::{ClaseDisco, TAMANO_BUFFER};

use crate::contexto::Contexto;

/// Tamaño de los buffers de lectura y escritura para un grupo de esta clase.
pub(crate) fn tamano_bloque(_clase: ClaseDisco) -> usize {
    TAMANO_BUFFER
}

/// Detector de caída de velocidad de una tarea.
pub(crate) struct Ritmo;

impl Ritmo {
    /// Al empezar a copiar (tras tomar los cerrojos de disco).
    pub(crate) fn nuevo(_ctx: &Contexto) -> Self {
        Self
    }

    /// En cada vuelta del coordinador.
    pub(crate) fn muestrear(&mut self, _ctx: &Contexto) {}
}
