// SPDX-License-Identifier: GPL-3.0-or-later

//! Contadores de tiempo por etapa de una tarea (`docs/diseno/fase3.md`,
//! §3.2). Lo que se decide con ellos (qué limita la copia, capacidades,
//! reparto e histéresis) vive en copyza-opt desde la Fase 6
//! (`docs/diseno/fase6.md` §3); aquí quedan los sensores del motor.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub use copyza_opt::cuello::{
    Capacidades, HISTERESIS, Histeresis, Limitante, Muestras, Reparto, VENTANA_MINIMA, capacidades,
    decidir, repartir,
};

/// Contadores de tiempo por etapa de una tarea, en nanosegundos (relajados,
/// como los demás contadores). Los suman los hilos del motor; el
/// coordinador los muestrea.
#[derive(Debug, Default)]
pub(crate) struct TiemposEtapa {
    /// Ejecutores con un lote entre manos (todo el lote).
    pub ocupado: AtomicU64,
    /// Ejecutores esperando un lote (sin contar las pausas).
    pub esperando_trabajo: AtomicU64,
    /// Leyendo el origen (entre dos trozos del mismo fichero, menos lo
    /// escrito entre medias).
    pub leyendo: AtomicU64,
    /// Escribiendo el destino (lo que mide el flujo propio).
    pub escribiendo: AtomicU64,
    /// Dentro del observador de la copia: hash y contadores.
    pub hasheando: AtomicU64,
    /// Esperando al freno por el límite de velocidad.
    pub limite: AtomicU64,
    /// Esperando al freno del modo discreto (competencia en el disco).
    pub discreto: AtomicU64,
    /// Ejecutores bloqueados entregando lo escrito al sincronizador o a los
    /// verificadores (la cola siguiente está llena).
    pub esperando_salida: AtomicU64,
    /// Verificadores con un fichero entre manos.
    pub verificando: AtomicU64,
}

/// Suma a un contador de tiempo.
pub(crate) fn sumar_tiempo(a: &AtomicU64, d: Duration) {
    a.fetch_add(
        u64::try_from(d.as_nanos()).unwrap_or(u64::MAX),
        Ordering::Relaxed,
    );
}

/// Suma a `a` lo que dura `f`.
pub(crate) fn cronometrar<T>(a: &AtomicU64, f: impl FnOnce() -> T) -> T {
    let t = Instant::now();
    let r = f();
    sumar_tiempo(a, t.elapsed());
    r
}

thread_local! {
    /// Tiempo del lote en curso de este ejecutor ya sumado a `ocupado` (lo
    /// suma por tramos [`volcar_ocupado`] mientras el lote dura).
    static OCUPADO_CONTADO: std::cell::Cell<Duration> = const { std::cell::Cell::new(Duration::ZERO) };
}

/// Ejecuta el lote `f` de un ejecutor y suma su duración a `ocupado`, menos
/// lo que ya se fue sumando por tramos (un lote de un fichero grande dura
/// minutos y el coordinador tiene que ver el tiempo mientras pasa).
pub(crate) fn lote<T>(t: &TiemposEtapa, f: impl FnOnce() -> T) -> T {
    OCUPADO_CONTADO.with(|c| c.set(Duration::ZERO));
    let inicio = Instant::now();
    let r = f();
    let contado = OCUPADO_CONTADO.with(std::cell::Cell::take);
    sumar_tiempo(&t.ocupado, inicio.elapsed().saturating_sub(contado));
    r
}

/// Suma `d` de tiempo ocupado del lote en curso de este hilo.
pub(crate) fn volcar_ocupado(t: &TiemposEtapa, d: Duration) {
    sumar_tiempo(&t.ocupado, d);
    OCUPADO_CONTADO.with(|c| c.set(c.get() + d));
}

impl TiemposEtapa {
    /// Instantánea acumulada (sin ficheros, bytes ni estado).
    pub(crate) fn leer(&self) -> Reparto {
        let l = |a: &AtomicU64| a.load(Ordering::Relaxed);
        Reparto {
            ocupado: l(&self.ocupado),
            esperando_trabajo: l(&self.esperando_trabajo),
            leyendo: l(&self.leyendo),
            escribiendo: l(&self.escribiendo),
            hasheando: l(&self.hasheando),
            limite: l(&self.limite),
            discreto: l(&self.discreto),
            esperando_salida: l(&self.esperando_salida),
            verificando: l(&self.verificando),
            ..Reparto::default()
        }
    }
}
