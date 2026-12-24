// SPDX-License-Identifier: GPL-3.0-or-later

//! Lógica de la interfaz de Copyza, sin Slint (§2.2, §2.3 y §5.1 del diseño de
//! la Fase 3, `docs/diseno/fase3.md`).
//!
//! - [`estado`]: pliega los eventos del motor en [`EstadoTareas`] y da
//!   [`Instantanea`]s con lo que enseñan los cuatro niveles de la tarjeta.
//! - [`puente`]: el hilo que vacía los canales de todas las tareas y entrega
//!   instantáneas a la interfaz a un ritmo acotado ([`Puente`]), con la
//!   lógica pura en [`NucleoPuente`] y un reloj inyectable.
//! - [`formato`] y [`restante`]: cifras para leer en español y en inglés y el
//!   tiempo restante redondeado.
//! - [`textos`]: catálogo de textos desde los códigos del motor.
//! - [`grafico`]: historia de la velocidad de los últimos 60 s y su trazo.
//! - [`ajustes`]: `ajustes.json`, que nunca impide arrancar.
//! - [`historial`]: lista, búsqueda, detalle e informe en texto del
//!   historial de copias.
//! - [`anuncios`]: lo que se anuncia al lector de pantalla (fin, errores
//!   nuevos agrupados y conflictos pendientes; nunca el progreso).
//! - [`decisiones`]: conflictos y errores sin ventanas modales: qué decisión
//!   y con qué alcance, la política recordada, la lista virtual del panel y
//!   «Reintentar los fallidos».
//! - [`perfiles`] y [`destinos`]: perfiles de copia (de perfil a `Opciones` y
//!   vuelta), destinos favoritos con su disco y destinos recientes.
//!
//! - [`cola`]: la cola de la copia en la ventana (rediseño R4): filas,
//!   selección por id, cambios optimistas y órdenes para el `Mando`.
//!
//! Todo se prueba sin pantalla y sin Slint; copyza-app solo traslada las
//! instantáneas a sus modelos.

pub mod ajustes;
// --- R4: la cola de la copia ---
pub mod cola;
// --- fin R4 ---
// --- K: región viva para el lector de pantalla ---
pub mod anuncios;
pub mod decisiones;
pub mod destinos;
pub mod estado;
pub mod fecha;
pub mod formato;
pub mod grafico;
pub mod historial;
pub mod perfiles;
pub mod puente;
pub mod restante;
pub mod textos;

pub use ajustes::{
    Ajustes, AlTerminar, AlTerminarTodas, Apertura, Carga, Nivel, ProblemaAjustes, Tema,
};
pub use estado::{Cambio, EstadoTareas, Instantanea, InstantaneaTarea};
pub use formato::Idioma;
pub use grafico::{HistoriaVelocidad, Trazo};
pub use puente::{Buzon, Entrega, NucleoPuente, Puente, Reloj, RelojReal, RelojSimulado, Ritmo};
pub use restante::Restante;
// --- J: perfiles y favoritos ---
pub use destinos::{Disponibilidad, Favorito};
pub use perfiles::Perfil;
