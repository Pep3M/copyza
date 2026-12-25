// SPDX-License-Identifier: GPL-3.0-or-later

//! Backends de E/S por sistema: clonado, copia en el núcleo, flujo propio,
//! lectura sin caché, metadatos y datos del volumen.
//!
//! Dos traits separan el motor (copyza-core) del sistema operativo:
//!
//! - [`Backend`]: mueve **datos** por lotes y de forma síncrona. Lo llama cada
//!   hilo del pool del motor. Entrega cada trozo leído a un [`Observador`]
//!   antes de reutilizar el buffer (lectura única: el hash se calcula fuera).
//! - [`SistemaFicheros`]: todo lo demás (listar, `lstat`, renombrar, borrar,
//!   `fsync` de carpetas, metadatos, volumen). Llamadas cortas y bloqueantes.
//!
//! Los dos son objetos (`dyn`) para que los tests de integridad puedan envolver
//! la implementación real con inyección de fallos (disco lleno, EIO, cortes).
//! Este crate no conoce el diario, los eventos ni el hash. Contrato completo en
//! `docs/diseno/fase1.md` (§9.B).

mod backend;
mod buffer;
mod corte;
mod dispositivo;
mod error;
#[cfg(feature = "escritorio")]
pub mod escritorio;
mod fisico;
mod flujo;
mod memoria;
mod metadatos;
mod nombres;
mod plataforma;
mod prioridad;
mod sistema;
mod trabajo;
mod volumen;

use std::sync::Arc;

pub use backend::{Backend, BackendBloqueante, Capacidades, Soporte, copia_en_servidor};
pub use buffer::{
    BLOQUE_MINIMO, BufferAlineado, PRESUPUESTO_BUFFERS, PoolDeBuffers, TAMANO_BUFFER,
    fijar_presupuesto_buffers, memoria_en_buffers, tamano_bloque, tamano_bloque_entre,
};
pub use corte::terminar_en_seco;
pub use dispositivo::{ClaseDisco, DiscoFisico, IdDisco, describir};
pub use error::{ClaseError, ErrorIo, MotivoNombre, Operacion};
pub use fisico::posicion_fisica;
pub use flujo::UMBRAL_DOBLE_BUFFER;
pub use memoria::{UMBRAL_MMAP, devolver_memoria_libre, preparar_proceso_largo};
pub use metadatos::{
    EstadoEntrada, InformeMetadatos, OpcionesMetadatos, ParteMetadatos, TipoEntrada,
};
pub use nombres::{clave_sin_mayusculas, validar_nombre, validar_ruta};
pub use prioridad::{
    BytesEs, PrioridadBaja, bajar_prioridad_hilo, bytes_disco, bytes_proceso, prioridad_hilo,
    prioridad_hilo_actual, respeta_prioridad,
};
pub use sistema::{
    EntradaCarpeta, IdentidadCarpeta, Reemplazo, SincronizacionVolumen, SistemaFicheros,
    SistemaNativo,
};
pub use trabajo::{Control, Estrategia, Hecho, IdTrabajo, Lectura, Observador, Trabajo, Via};
pub use volumen::{IdVolumen, InfoVolumen, ReglasNombres, TipoSistemaFicheros};

/// Backend por defecto de esta plataforma (pool de hilos con llamadas
/// bloqueantes; ver `docs/investigacion/06-spike-io.md`).
pub fn backend_por_defecto() -> Arc<dyn Backend> {
    Arc::new(BackendBloqueante::nuevo())
}

/// Sistema de ficheros nativo de esta plataforma.
pub fn sistema_por_defecto() -> Arc<dyn SistemaFicheros> {
    Arc::new(SistemaNativo::nuevo())
}
