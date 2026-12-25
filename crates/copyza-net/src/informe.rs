// SPDX-License-Identifier: GPL-3.0-or-later

//! Progreso en vivo e informe final de una transferencia. Los rellena el lado
//! local, sea el emisor o el receptor.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Contadores en vivo, para enseñar el progreso desde otro hilo.
#[derive(Debug, Default)]
pub struct Progreso {
    /// Ficheros anunciados en el manifiesto.
    pub ficheros_total: AtomicU64,
    /// Bytes de esos ficheros.
    pub bytes_total: AtomicU64,
    /// Ficheros resueltos (escritos, ya estaban, copiados en el destino,
    /// saltados o fallidos).
    pub ficheros_hechos: AtomicU64,
    /// Bytes de los ficheros resueltos.
    pub bytes_hechos: AtomicU64,
    /// Bytes de datos que han pasado por la red, sin comprimir.
    pub bytes_datos: AtomicU64,
    /// `true` (1) cuando el manifiesto está completo y el total es definitivo.
    pub total_definitivo: AtomicU64,
}

impl Progreso {
    /// Suma a un contador.
    pub fn sumar(contador: &AtomicU64, n: u64) {
        contador.fetch_add(n, Ordering::Relaxed);
    }

    /// Lee un contador.
    pub fn leer(contador: &AtomicU64) -> u64 {
        contador.load(Ordering::Relaxed)
    }
}

/// Un fichero que no se pudo copiar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fallo {
    /// Ruta relativa a la raíz de la transferencia.
    pub ruta: String,
    /// Motivo.
    pub mensaje: String,
}

/// Resultado de una transferencia.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Informe {
    /// Ficheros en el manifiesto.
    pub ficheros: u64,
    /// Bytes de esos ficheros.
    pub bytes: u64,
    /// Carpetas en el manifiesto.
    pub carpetas: u64,
    /// Ficheros escritos en el destino con datos de la red.
    pub escritos: u64,
    /// Ficheros que el destino ya tenía idénticos.
    pub ya_estaban: u64,
    /// Bytes de esos ficheros.
    pub bytes_ya_estaban: u64,
    /// Ficheros copiados dentro del destino desde otro con el mismo
    /// contenido (deduplicación).
    pub copiados_en_destino: u64,
    /// Bytes de esos ficheros.
    pub bytes_copiados_en_destino: u64,
    /// Ficheros que existían distintos y no se tocaron (política).
    pub saltados: u64,
    /// Bytes que no se volvieron a enviar porque estaban recibidos de una
    /// transferencia cortada.
    pub bytes_reanudados: u64,
    /// Bytes de ficheros modificados que no viajaron porque el destino los
    /// tenía en la versión anterior (delta).
    pub bytes_delta: u64,
    /// Bytes de datos enviados, sin comprimir.
    pub bytes_datos: u64,
    /// Esos mismos datos tal como viajaron (comprimidos o no).
    pub bytes_datos_en_red: u64,
    /// Todo lo que viajó en el sentido de los datos: datos, manifiesto,
    /// cabeceras de las tramas.
    pub bytes_red: u64,
    /// Ficheros que fallaron, con su motivo.
    pub fallidos: Vec<Fallo>,
    /// Duración.
    pub duracion: Duration,
    /// Decisiones del optimizador del emisor (Fase 6), con su motivo.
    pub ajustes: copyza_opt::RegistroDecisiones,
}

impl Informe {
    /// `true` si no falló nada.
    pub fn sin_errores(&self) -> bool {
        self.fallidos.is_empty()
    }
}
