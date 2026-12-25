// SPDX-License-Identifier: GPL-3.0-or-later

//! Motor de Copyza: escaneo, plan, cola, ejecución, verificación, diario e
//! informe.
//!
//! El núcleo no sabe nada de la interfaz. Quien lo usa (CLI o GUI):
//!
//! 1. Construye una [`Peticion`] con sus [`Opciones`].
//! 2. Llama a [`Motor::iniciar`] (o [`Motor::reanudar`] con un diario) y recibe
//!    una [`Tarea`].
//! 3. Lee los [`Evento`]s de [`Tarea::eventos`] hasta el evento `fin`. Todos
//!    se pueden serializar a JSON estable ([`Evento::a_json`],
//!    [`VERSION_EVENTOS`]).
//! 4. Pausa, reanuda, cancela o responde conflictos con el [`Mando`].
//! 5. Recoge el [`Informe`] con [`Tarea::esperar`].
//!
//! Diseño completo, hilos, ciclo de vida de un fichero y formato del diario en
//! `docs/diseno/fase1.md`.

mod cola_discos;
mod cola_viva;
mod conflicto;
mod contexto;
mod coordinador;
mod diario;
mod ejecutor;
mod error;
mod escaner;
mod estimador;
mod evento;
mod hilo_diario;
pub mod historial;
mod informe;
// --- F8A: integridad avanzada (docs/diseno/fase8.md) ---
pub mod integridad;
// --- fin F8A ---
mod lectura;
mod limitador;
mod limitante;
mod mando;
mod motor;
mod opciones;
mod orden;
mod plan;
mod planificador;
// --- R2: registro completo (fase3-rediseno §2.6) ---
pub mod registro;
// --- fin R2 ---
mod optimizador;
mod ritmo;
mod ruta;
mod seguridad;
mod sincronizador;
mod util;
mod verificar;

#[cfg(feature = "pruebas")]
pub mod pruebas;

pub use conflicto::{Decision, IdConflicto, PoliticaConflictos, Resolucion, nombre_alternativo};
pub use diario::{ClaveRuta, Diario, EstadoFichero, Registro, ResumenDiario, VERSION_DIARIO};
pub use error::{CodigoSugerencia, ErrorCopia, ErrorMotor, Etapa, Sugerencia, TipoError};
pub use estimador::{EntradaEstimador, Estimacion, Estimador};
pub use evento::{
    ConflictosPrevistos, CopiaPrevista, CuentaPrevista, CuerpoEvento, DatosAviso, DatosLado,
    DiscosRuta, EspacioPrevisto, EstadoTarea, Evento, Fase, IdenticosPrevistos, MetricasMotor,
    ProblemasPrevistos, Progreso, ResumenVistaPrevia, TipoAviso, VERSION_EVENTOS,
};
// --- R6: turnos entre copias ---
pub use evento::EsperaTurno;
// --- fin R6 ---
pub use informe::{Informe, Resultado, ResumenAcciones};
pub use limitante::{HISTERESIS, Histeresis, Limitante, Reparto, decidir as decidir_limitante};
pub use mando::Mando;
pub use motor::{
    IdTarea, Motor, PREFIJO_TEMPORAL, Tarea, carpeta_diarios_por_defecto, es_temporal,
    nombre_temporal, pendientes,
};
pub use opciones::{
    Destino, Enlaces, EstrategiaPedida, Opciones, Operacion, OrdenFisico, Peticion,
    PeticionVerificacion, PoliticaReintentos, Referencia, Sincronizacion, Verificacion,
};
pub use plan::{Accion, MotivoEstrategia};
pub use ruta::RutaEvento;

// --- R1: cola viva (rediseño §2.1-§2.4) ---
pub use evento::{EstadoCola, FicheroActivo, FicheroCola, FraccionLimitante, IdFichero};
pub use opciones::OrdenCola;
// --- fin R1 ---

// --- I: historial (fase3 §3.4) ---
pub use historial::{
    EnMemoria, Entorno, EntradaHistorial, ErrorHistorial, Filtro, Historial, InformeExportado,
};
// --- fin I ---
// --- R2: registro completo ---
pub use registro::RegistroCopia;
// --- fin R2 ---
// --- Fase 6: optimizador (docs/diseno/fase6.md) ---
pub use copyza_opt::metricas::Etapa as EtapaMotor;
pub use copyza_opt::{
    Decision as DecisionOptimizador, IdPalanca, Motivo as MotivoAjuste, RegistroDecisiones,
};
pub use evento::LlenadoBuffers;
// --- fin Fase 6 ---

// Tipos de los crates de abajo que aparecen en la API pública.
pub use copyza_hash::{Algoritmo, Huella};
pub use copyza_io::{
    ClaseDisco, DiscoFisico, IdDisco, OpcionesMetadatos, Operacion as OperacionIo,
};
