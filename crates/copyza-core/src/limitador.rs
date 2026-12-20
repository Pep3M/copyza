// SPDX-License-Identifier: GPL-3.0-or-later

//! Modo discreto (`docs/diseno/fase2.md`, §3.8). **Paquete H**: este fichero
//! es suyo; D solo dejó el esqueleto con la firma que usa el arranque de los
//! hilos. El esqueleto no hace nada.

use crate::contexto::Contexto;

/// Se llama al arrancar cada hilo del motor, en el propio hilo y antes de su
/// trabajo (desde `contexto::lanzar`). `nombre` es el del hilo sin el
/// prefijo `copyza-`: `escaner`, `planificador`, `ejecutor-<grupo>-<n>`,
/// `sincronizador`, `verificador-<n>`, `diario`; al verificar, `lector-<n>` y
/// `lista`. Con `ctx.peticion.opciones.discreto`, aquí va la prioridad baja
/// de E/S y CPU del hilo.
pub(crate) fn al_arrancar_hilo(_ctx: &Contexto, _nombre: &str) {}
