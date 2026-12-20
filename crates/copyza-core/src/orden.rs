// SPDX-License-Identifier: GPL-3.0-or-later

//! Orden físico de lectura en HDD (`docs/diseno/fase2.md`, §3.7). **Paquete
//! F**: este fichero es suyo; D solo dejó el esqueleto con las firmas que usa
//! el planificador. El esqueleto no ordena nada: cada entrada sale tal cual
//! entra.
//!
//! Cómo lo usa el planificador (`planificador.rs`):
//!
//! ```text
//! entrada del escáner ─▶ orden.entrar(ctx, e, clase_origen)
//!                        while let Some(e) = orden.siguiente(false) { planificar(e) }
//! sin nada a la vista ─▶ while let Some(e) = orden.siguiente(true) { planificar(e) }
//!                        (escáner en espera o cerrado: hay que soltar toda la ventana)
//! al crear un grupo   ─▶ orden.ordenado(volumen): `true` da 2 ejecutores en un HDD
//! ```
//!
//! Las entradas reinyectadas (renombrado con `ya_existe`) no pasan por aquí.
//! Ojo: el planificador cuenta con el preorden del escáner (una carpeta llega
//! antes que su contenido); solo se pueden reordenar ficheros entre sí.

use copyza_io::{ClaseDisco, IdVolumen};

use crate::contexto::{Contexto, Entrada};

/// Ventana de orden del planificador.
pub(crate) struct Orden {
    lista: Option<Entrada>,
}

impl Orden {
    /// Al crear el planificador.
    pub(crate) fn nuevo(_ctx: &Contexto) -> Self {
        Self { lista: None }
    }

    /// Una entrada del escáner. `clase_origen`: la más lenta de los discos
    /// de su volumen de origen (efectiva: la de las colas).
    pub(crate) fn entrar(&mut self, _ctx: &Contexto, e: Entrada, _clase_origen: ClaseDisco) {
        self.lista = Some(e);
    }

    /// Siguiente entrada lista para planificar. Con `vaciar`, todo lo que
    /// quede en la ventana.
    pub(crate) fn siguiente(&mut self, _vaciar: bool) -> Option<Entrada> {
        self.lista.take()
    }

    /// `true` si las entradas de este volumen de origen salen en orden
    /// físico (un HDD admite entonces 2 ejecutores, §3.5).
    pub(crate) fn ordenado(&self, _volumen: IdVolumen) -> bool {
        false
    }
}
