// SPDX-License-Identifier: GPL-3.0-or-later

use serde::{Deserialize, Serialize};

use crate::{ErrorCopia, EstadoTarea};

/// Cómo acabó una tarea.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Resultado {
    /// Todo copiado (y verificado si se pidió).
    Completada,
    /// Terminada, pero algún fichero falló o quedó saltado por conflicto.
    ///
    /// Para distinguir los dos casos basta el propio informe: con
    /// `errores` vacío, solo hubo saltados (`acciones.saltados_existentes`).
    /// No hay un resultado aparte para «completada con saltados» porque
    /// separar este valor cambiaría el significado de `completada_con_errores`
    /// en el JSON versionado (§7.1 de `docs/diseno/fase1.md`).
    CompletadaConErrores,
    /// Cancelada por el usuario. Reanudable.
    Cancelada,
    /// Fallo de la tarea entera.
    Fallida,
}

/// Cuántos ficheros siguieron cada camino.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ResumenAcciones {
    /// Renombrados (mover en el mismo volumen).
    pub renombrados: u64,
    /// Clonados.
    pub clonados: u64,
    /// Copiados en el núcleo.
    pub en_nucleo: u64,
    /// Copiados con flujo propio.
    pub flujo: u64,
    /// Carpetas creadas.
    pub carpetas: u64,
    /// Enlaces recreados.
    pub enlaces: u64,
    /// Saltados por idénticos.
    pub saltados_identicos: u64,
    /// Saltados por la política de conflictos.
    pub saltados_existentes: u64,
    /// Entradas especiales saltadas.
    pub saltados_especiales: u64,
    // --- R1: cola viva (rediseño §2.3) ---
    /// Ficheros que el usuario quitó de la cola («saltados por ti»). No
    /// cambian el resultado: fue decisión suya. Ausente en el JSON si es 0.
    #[serde(skip_serializing_if = "es_cero")]
    pub saltados_por_usuario: u64,
    // --- fin R1 ---
}

// --- R1 ---
#[allow(clippy::trivially_copy_pass_by_ref, reason = "firma de serde")]
fn es_cero(n: &u64) -> bool {
    *n == 0
}
// --- fin R1 ---

/// Informe final. Va en el evento `fin` y lo devuelve `Tarea::esperar`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Informe {
    /// Tarea.
    pub id_tarea: String,
    /// Resultado.
    pub resultado: Resultado,
    /// Estado final que queda en el diario.
    pub estado: EstadoTarea,
    /// Inicio en milisegundos desde 1970 (UTC).
    pub inicio_ms: i64,
    /// Duración en milisegundos (de esta ejecución, no de las anteriores si
    /// se reanudó).
    pub duracion_ms: u64,
    /// Ficheros llevados al destino (copiados, clonados o renombrados).
    pub ficheros: u64,
    /// Bytes llevados al destino.
    pub bytes: u64,
    /// Bytes releídos y verificados.
    pub bytes_verificados: u64,
    /// Velocidad media, bytes/s.
    pub velocidad_media: u64,
    /// Desglose por acción.
    pub acciones: ResumenAcciones,
    /// Número de avisos.
    pub avisos: u64,
    /// Errores definitivos, con causa y sugerencia.
    pub errores: Vec<ErrorCopia>,
}
