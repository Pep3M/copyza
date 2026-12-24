// SPDX-License-Identifier: GPL-3.0-or-later

//! Qué limita la copia (`docs/diseno/fase3.md`, §3.2): una heurística
//! provisional sobre contadores de tiempo por etapa. La Fase 6 la sustituirá
//! por la detección del cuello de botella del optimizador, con el mismo campo
//! `limita` del evento `progreso`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// Lo que más frena la copia ahora mismo. La interfaz compone la frase en su
/// idioma desde el código (nunca desde un texto en español).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Limitante {
    /// El escáner no ha terminado y los ejecutores esperan trabajo: «Aún se
    /// están listando los ficheros».
    Escaneo,
    /// Los ejecutores pasan la mayor parte del tiempo leyendo: «El disco de
    /// origen».
    DiscoOrigen,
    /// La mayor parte, escribiendo o sincronizando: «El disco de destino».
    DiscoDestino,
    /// La mayor parte, calculando el hash: «La CPU (cálculo del hash)».
    Cpu,
    /// Cola de verificación llena y verificadores ocupados: «La verificación
    /// del destino».
    Verificacion,
    /// Muchos ficheros por segundo y tamaño medio pequeño, con el tiempo en
    /// metadatos (crear, renombrar, sincronizar): «Muchos ficheros pequeños:
    /// manda el sistema de ficheros».
    PorFichero,
    /// La espera al limitador de velocidad domina: «El límite de velocidad
    /// que pusiste».
    Limite,
    /// La espera del modo discreto domina: «Modo discreto: otro programa usa
    /// el disco».
    Discreto,
    /// La tarea espera el disco de otra copia (estado `en_cola`): «Otra copia
    /// usa el mismo disco».
    EnCola,
}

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

/// Lo que pasó en una ventana: diferencias de los contadores (ns) y de la
/// tarea. Es la entrada de [`decidir`].
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Reparto {
    /// Ejecutores ocupados.
    pub ocupado: u64,
    /// Ejecutores esperando trabajo.
    pub esperando_trabajo: u64,
    /// Leyendo.
    pub leyendo: u64,
    /// Escribiendo.
    pub escribiendo: u64,
    /// Hash.
    pub hasheando: u64,
    /// Freno por límite.
    pub limite: u64,
    /// Freno del modo discreto.
    pub discreto: u64,
    /// Bloqueados entregando a la cola siguiente.
    pub esperando_salida: u64,
    /// Verificadores ocupados.
    pub verificando: u64,
    /// Capacidad de los verificadores en la ventana (verificadores × ns).
    pub capacidad_verificacion: u64,
    /// Ficheros hechos en la ventana.
    pub ficheros: u64,
    /// Bytes hechos en la ventana.
    pub bytes: u64,
    /// Bytes copiados de verdad (flujo propio) en la ventana: los que pasan
    /// por leer y escribir (rediseño §2.4).
    pub bytes_copiados: u64,
    /// Tamaño medio de los ficheros conocidos (los escaneados); 0 si no se
    /// sabe, y entonces se usa el de la ventana.
    pub tamano_medio: u64,
    /// El escaneo ya terminó.
    pub escaneo_terminado: bool,
    /// La tarea está en `en_cola`.
    pub en_cola: bool,
}

/// Por debajo de este tamaño medio, el tiempo que no es leer, escribir ni
/// hashear es de metadatos por fichero (crear, sincronizar, renombrar).
const PEQUENO: u64 = 1024 * 1024;
/// Fracción del tiempo de los ejecutores esperando al freno a partir de la
/// cual manda el límite.
const UMBRAL_FRENO: f64 = 0.4;
/// Fracción de los ejecutores esperando trabajo a partir de la cual manda
/// el escaneo (si sigue) o lo de después.
const UMBRAL_OCIOSOS: f64 = 0.5;
/// Fracción bloqueada entregando a la cola siguiente.
const UMBRAL_SALIDA: f64 = 0.3;
/// Verificadores ocupados a partir de los que la verificación va justa.
const UMBRAL_VERIFICADORES: f64 = 0.7;
/// Ventana mínima para decidir.
const MINIMO_NS: u64 = 1_000_000;

#[allow(clippy::cast_precision_loss, reason = "proporciones")]
fn parte(a: u64, total: u64) -> f64 {
    if total == 0 {
        0.0
    } else {
        a as f64 / total as f64
    }
}

/// Tamaño medio de lo hecho en la ventana por debajo de [`PEQUENO`]. Sin
/// ficheros terminados (se cuentan al confirmarse, por grupos), por lo que
/// se lee.
fn son_pequenos(r: &Reparto) -> bool {
    match (r.tamano_medio, r.ficheros) {
        (0, 0) => false,
        (0, n) => r.bytes / n < PEQUENO,
        (m, _) => m < PEQUENO,
    }
}

/// Qué limita la copia según el reparto del tiempo de una ventana. Pura;
/// `None` si no hay datos para decir nada.
pub fn decidir(r: &Reparto) -> Option<Limitante> {
    if r.en_cola {
        return Some(Limitante::EnCola);
    }
    let activo = r.ocupado + r.esperando_trabajo;
    if activo < MINIMO_NS {
        return None;
    }
    let verificadores_llenos =
        parte(r.verificando, r.capacidad_verificacion) >= UMBRAL_VERIFICADORES;
    // Ejecutores sin trabajo: con el escaneo en marcha, manda el escaneo.
    // Con el escaneo terminado no dicen nada (sobran ejecutores para lo que
    // queda) y se decide por los que trabajan.
    if !r.escaneo_terminado && parte(r.esperando_trabajo, activo) >= UMBRAL_OCIOSOS {
        return Some(Limitante::Escaneo);
    }
    if r.ocupado < MINIMO_NS {
        // Nada que copiar: solo verificar (o nada que decir).
        return verificadores_llenos.then_some(Limitante::Verificacion);
    }
    let freno = r.limite + r.discreto;
    if parte(freno, r.ocupado) >= UMBRAL_FRENO {
        return Some(if r.discreto > r.limite {
            Limitante::Discreto
        } else {
            Limitante::Limite
        });
    }
    let pequenos = son_pequenos(r);
    if parte(r.esperando_salida, r.ocupado) >= UMBRAL_SALIDA {
        // La cola siguiente (sincronizador o verificadores) va llena: la
        // verificación si los verificadores no dan más; si no, sincronizar
        // el destino, que con ficheros pequeños es coste por fichero
        // (metadatos del sistema de ficheros).
        return Some(if verificadores_llenos {
            Limitante::Verificacion
        } else if pequenos {
            Limitante::PorFichero
        } else {
            Limitante::DiscoDestino
        });
    }
    let trabajo = r.ocupado.saturating_sub(freno + r.esperando_salida);
    let resto = trabajo.saturating_sub(r.leyendo + r.escribiendo + r.hasheando);
    let candidatos = [
        (r.leyendo, Limitante::DiscoOrigen),
        (r.escribiendo, Limitante::DiscoDestino),
        (r.hasheando, Limitante::Cpu),
        (
            resto,
            if pequenos {
                Limitante::PorFichero
            } else {
                // Crear, sincronizar y cerrar ficheros grandes, o la copia
                // en el núcleo (que no se puede desglosar): el destino.
                Limitante::DiscoDestino
            },
        ),
    ];
    candidatos
        .into_iter()
        .max_by_key(|(t, _)| *t)
        .filter(|(t, _)| *t > 0)
        .map(|(_, l)| l)
}

// --- R1: capacidades y reparto (rediseño §2.4) ---

/// Capacidades estimadas de una ventana (campos de `Progreso`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Capacidades {
    /// Bytes/s que daría el origen.
    pub lectura: Option<u64>,
    /// Bytes/s que daría el destino.
    pub escritura: Option<u64>,
    /// Microsegundos de un ejecutor por fichero en metadatos.
    pub coste_por_fichero: Option<u64>,
}

/// Capacidades de lectura y escritura y coste por fichero de una ventana
/// de `ventana`. El tiempo de cada etapa es la suma de los ejecutores: se
/// divide entre los que trabajaron a la vez (al menos uno) para tenerlo en
/// tiempo de reloj. Pura.
pub(crate) fn capacidades(r: &Reparto, ventana: Duration) -> Capacidades {
    let ns = u64::try_from(ventana.as_nanos()).unwrap_or(u64::MAX);
    if ns == 0 || r.ocupado < MINIMO_NS {
        return Capacidades::default();
    }
    #[allow(clippy::cast_precision_loss, reason = "proporciones")]
    let a_la_vez = (r.ocupado as f64 / ns as f64).max(1.0);
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "estimaciones positivas, muy por debajo de u64::MAX"
    )]
    let tasa = |etapa: u64| {
        (etapa >= MINIMO_NS && r.bytes_copiados > 0)
            .then_some((r.bytes_copiados as f64 * 1e9 * a_la_vez / etapa as f64) as u64)
    };
    let freno = r.limite + r.discreto;
    let resto = r
        .ocupado
        .saturating_sub(freno + r.esperando_salida + r.leyendo + r.escribiendo + r.hasheando);
    Capacidades {
        lectura: tasa(r.leyendo),
        escritura: tasa(r.escribiendo),
        coste_por_fichero: (r.ficheros > 0).then(|| resto / r.ficheros / 1000),
    }
}

/// Fracción del tiempo de los ejecutores en la ventana que se lleva cada
/// [`Limitante`], con los mismos criterios que [`decidir`]: leer es el
/// origen; escribir, el destino; hashear, la CPU; esperar al freno, el
/// límite o el modo discreto; esperar trabajo con el escaneo en marcha, el
/// escaneo; esperar a la cola siguiente, la verificación (o el destino); y
/// el resto, el coste por fichero (o el destino con ficheros grandes). De
/// mayor a menor, sin los ceros. Pura.
pub(crate) fn repartir(r: &Reparto) -> Vec<crate::FraccionLimitante> {
    if r.en_cola {
        return vec![crate::FraccionLimitante {
            limitante: Limitante::EnCola,
            fraccion: 1.0,
        }];
    }
    let pequenos = son_pequenos(r);
    let verificadores_llenos =
        parte(r.verificando, r.capacidad_verificacion) >= UMBRAL_VERIFICADORES;
    let freno = r.limite + r.discreto;
    let resto = r
        .ocupado
        .saturating_sub(freno + r.esperando_salida + r.leyendo + r.escribiendo + r.hasheando);
    let resto_es = if pequenos {
        Limitante::PorFichero
    } else {
        Limitante::DiscoDestino
    };
    let salida_es = if verificadores_llenos {
        Limitante::Verificacion
    } else {
        resto_es
    };
    let mut partes: Vec<(Limitante, u64)> = Vec::with_capacity(8);
    let mut sumar = |l: Limitante, t: u64| {
        if t == 0 {
            return;
        }
        match partes.iter_mut().find(|(x, _)| *x == l) {
            Some((_, v)) => *v += t,
            None => partes.push((l, t)),
        }
    };
    sumar(Limitante::DiscoOrigen, r.leyendo);
    sumar(Limitante::DiscoDestino, r.escribiendo);
    sumar(Limitante::Cpu, r.hasheando);
    sumar(Limitante::Limite, r.limite);
    sumar(Limitante::Discreto, r.discreto);
    sumar(salida_es, r.esperando_salida);
    sumar(resto_es, resto);
    if !r.escaneo_terminado {
        sumar(Limitante::Escaneo, r.esperando_trabajo);
    }
    let total: u64 = partes.iter().map(|(_, t)| *t).sum();
    if total < MINIMO_NS {
        return Vec::new();
    }
    partes.sort_by_key(|a| std::cmp::Reverse(a.1));
    partes
        .into_iter()
        .map(|(limitante, t)| crate::FraccionLimitante {
            limitante,
            #[allow(clippy::cast_possible_truncation, reason = "fracción entre 0 y 1")]
            fraccion: parte(t, total) as f32,
        })
        .collect()
}

// --- fin R1 ---

/// Histéresis de 3 s: un valor nuevo se publica cuando lleva 3 s siendo el
/// que sale. El primero sale enseguida y `en_cola` también (es un estado).
///
/// Los primeros 2 s tras el primer valor (lo que tarda en llenarse la
/// ventana) son provisionales: lo publicado sigue a lo decidido sin
/// esperar. La primera decisión sale con medio segundo de datos, a veces
/// solo el primer trozo de un fichero (que no cuenta como lectura), y
/// fijarla 3 s haría que una copia corta no dijera nunca lo que de verdad
/// la limita.
#[derive(Debug, Clone, Default)]
pub struct Histeresis {
    publicado: Option<Limitante>,
    candidato: Option<(Limitante, Duration)>,
    /// Cuándo salió el primer valor.
    primero: Option<Duration>,
}

/// Lo que dura el periodo provisional (el tamaño de la ventana).
pub const PROVISIONAL: Duration = Duration::from_secs(2);

/// Lo que tiene que durar un valor nuevo antes de publicarse.
pub const HISTERESIS: Duration = Duration::from_secs(3);

impl Histeresis {
    /// Sin nada publicado.
    pub fn nueva() -> Self {
        Self::default()
    }

    /// Lo decidido en el instante `t` (desde el inicio). Devuelve lo que se
    /// publica.
    pub fn muestra(&mut self, t: Duration, decidido: Option<Limitante>) -> Option<Limitante> {
        let Some(d) = decidido else {
            self.candidato = None;
            return self.publicado;
        };
        let primero = *self.primero.get_or_insert(t);
        // El primero (y los del periodo provisional), `en_cola` y la salida
        // de la cola, enseguida.
        if self.publicado.is_none()
            || t.saturating_sub(primero) < PROVISIONAL
            || d == Limitante::EnCola
            || self.publicado == Some(Limitante::EnCola)
            || self.publicado == Some(d)
        {
            self.publicado = Some(d);
            self.candidato = None;
            return self.publicado;
        }
        match self.candidato {
            Some((c, desde)) if c == d => {
                if t.saturating_sub(desde) >= HISTERESIS {
                    self.publicado = Some(d);
                    self.candidato = None;
                }
            }
            _ => self.candidato = Some((d, t)),
        }
        self.publicado
    }
}

/// Muestras del coordinador: instantáneas de los contadores para decidir
/// sobre una ventana de unos 2 s.
#[derive(Debug, Default)]
pub(crate) struct Muestras {
    /// `(t, contadores acumulados, ficheros, bytes)`.
    lista: std::collections::VecDeque<(Duration, Reparto)>,
}

/// Ventana sobre la que se decide.
const VENTANA: Duration = Duration::from_secs(2);

impl Muestras {
    /// Añade la instantánea acumulada `a` del instante `t` y devuelve el
    /// reparto de la ventana (diferencias con la más antigua que sirve) y lo
    /// que dura la ventana.
    pub(crate) fn muestra(&mut self, t: Duration, a: Reparto) -> (Reparto, Duration) {
        self.lista.push_back((t, a));
        while self.lista.len() > 2
            && self
                .lista
                .get(1)
                .is_some_and(|(t1, _)| t.saturating_sub(*t1) >= VENTANA)
        {
            self.lista.pop_front();
        }
        let (t0, b) = self.lista.front().copied().unwrap_or((t, a));
        let ventana = t.saturating_sub(t0);
        let ns = u64::try_from(ventana.as_nanos()).unwrap_or(u64::MAX);
        let d = |x: u64, y: u64| x.saturating_sub(y);
        let r = Reparto {
            ocupado: d(a.ocupado, b.ocupado),
            esperando_trabajo: d(a.esperando_trabajo, b.esperando_trabajo),
            leyendo: d(a.leyendo, b.leyendo),
            escribiendo: d(a.escribiendo, b.escribiendo),
            hasheando: d(a.hasheando, b.hasheando),
            limite: d(a.limite, b.limite),
            discreto: d(a.discreto, b.discreto),
            esperando_salida: d(a.esperando_salida, b.esperando_salida),
            verificando: d(a.verificando, b.verificando),
            // Aquí `capacidad_verificacion` llega como número de
            // verificadores.
            capacidad_verificacion: a.capacidad_verificacion.saturating_mul(ns),
            ficheros: d(a.ficheros, b.ficheros),
            bytes: d(a.bytes, b.bytes),
            bytes_copiados: d(a.bytes_copiados, b.bytes_copiados),
            tamano_medio: a.tamano_medio,
            escaneo_terminado: a.escaneo_terminado,
            en_cola: a.en_cola,
        };
        (r, ventana)
    }
}

/// Ventana mínima antes de decidir nada (salvo `en_cola`, que es un
/// estado): con menos, el primer valor, que sale sin histéresis, sería el
/// de los primeros milisegundos.
pub(crate) const VENTANA_MINIMA: Duration = Duration::from_millis(500);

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

#[cfg(test)]
mod tests {
    use super::*;

    const S: u64 = 1_000_000_000;

    fn base() -> Reparto {
        Reparto {
            ocupado: 8 * S,
            escaneo_terminado: true,
            ficheros: 100,
            bytes: 100 * 10 * 1024 * 1024,
            capacidad_verificacion: 4 * S,
            ..Reparto::default()
        }
    }

    #[test]
    fn cada_caso() {
        let r = Reparto {
            leyendo: 6 * S,
            escribiendo: S,
            ..base()
        };
        assert_eq!(decidir(&r), Some(Limitante::DiscoOrigen));
        let r = Reparto {
            leyendo: S,
            escribiendo: 6 * S,
            ..base()
        };
        assert_eq!(decidir(&r), Some(Limitante::DiscoDestino));
        let r = Reparto {
            hasheando: 6 * S,
            ..base()
        };
        assert_eq!(decidir(&r), Some(Limitante::Cpu));
        let r = Reparto {
            limite: 5 * S,
            ..base()
        };
        assert_eq!(decidir(&r), Some(Limitante::Limite));
        let r = Reparto {
            discreto: 5 * S,
            ..base()
        };
        assert_eq!(decidir(&r), Some(Limitante::Discreto));
        let r = Reparto {
            esperando_salida: 4 * S,
            verificando: 4 * S,
            ..base()
        };
        assert_eq!(decidir(&r), Some(Limitante::Verificacion));
        let r = Reparto {
            esperando_salida: 4 * S,
            verificando: S,
            ..base()
        };
        assert_eq!(decidir(&r), Some(Limitante::DiscoDestino));
        let r = Reparto {
            ocupado: S,
            esperando_trabajo: 7 * S,
            escaneo_terminado: false,
            ..base()
        };
        assert_eq!(decidir(&r), Some(Limitante::Escaneo));
        // Con el escaneo terminado, los ejecutores que sobran no cuentan: 3
        // de 8 copiando ficheros grandes con un límite.
        let r = Reparto {
            ocupado: 3 * S,
            esperando_trabajo: 5 * S,
            limite: 3 * S - S / 100,
            ..base()
        };
        assert_eq!(decidir(&r), Some(Limitante::Limite));
        // Sin nada que copiar y con los verificadores llenos: la verificación.
        let r = Reparto {
            ocupado: 0,
            esperando_trabajo: 8 * S,
            verificando: 4 * S,
            ..base()
        };
        assert_eq!(decidir(&r), Some(Limitante::Verificacion));
        // Muchos ficheros pequeños: lo que no es leer ni escribir.
        let r = Reparto {
            leyendo: S,
            escribiendo: S,
            ficheros: 10_000,
            bytes: 10_000 * 4096,
            ..base()
        };
        assert_eq!(decidir(&r), Some(Limitante::PorFichero));
        // El mismo reparto con ficheros grandes: el destino.
        let r = Reparto {
            leyendo: S,
            escribiendo: S,
            ..base()
        };
        assert_eq!(decidir(&r), Some(Limitante::DiscoDestino));
        let r = Reparto {
            en_cola: true,
            ..Reparto::default()
        };
        assert_eq!(decidir(&r), Some(Limitante::EnCola));
        assert_eq!(decidir(&Reparto::default()), None);
    }

    #[test]
    fn histeresis_de_3_s() {
        let mut h = Histeresis::nueva();
        let t = Duration::from_millis;
        assert_eq!(h.muestra(t(0), None), None);
        assert_eq!(
            h.muestra(t(100), Some(Limitante::Escaneo)),
            Some(Limitante::Escaneo)
        );
        // Los 2 s primeros son provisionales: sigue a lo decidido.
        assert_eq!(
            h.muestra(t(200), Some(Limitante::PorFichero)),
            Some(Limitante::PorFichero)
        );
        assert_eq!(
            h.muestra(t(2000), Some(Limitante::Escaneo)),
            Some(Limitante::Escaneo)
        );
        // Después, otro valor: hasta 3 s después no cambia, y una muestra
        // suelta no lo cambia nunca.
        assert_eq!(
            h.muestra(t(2200), Some(Limitante::PorFichero)),
            Some(Limitante::Escaneo)
        );
        assert_eq!(
            h.muestra(t(2300), Some(Limitante::DiscoOrigen)),
            Some(Limitante::Escaneo)
        );
        for ms in (2400..5400).step_by(100) {
            assert_eq!(
                h.muestra(t(ms), Some(Limitante::PorFichero)),
                Some(Limitante::Escaneo),
                "{ms} ms"
            );
        }
        assert_eq!(
            h.muestra(t(5400), Some(Limitante::PorFichero)),
            Some(Limitante::PorFichero)
        );
        // `en_cola` sale enseguida y al salir de la cola también.
        assert_eq!(
            h.muestra(t(5500), Some(Limitante::EnCola)),
            Some(Limitante::EnCola)
        );
        assert_eq!(
            h.muestra(t(5600), Some(Limitante::DiscoDestino)),
            Some(Limitante::DiscoDestino)
        );
        // Sin datos se mantiene lo publicado.
        assert_eq!(h.muestra(t(5700), None), Some(Limitante::DiscoDestino));
    }

    #[test]
    fn ventana_de_2_s() {
        let mut m = Muestras::default();
        let t = Duration::from_millis;
        let acumulado = |ms: u64| Reparto {
            ocupado: ms * 1_000_000,
            leyendo: ms * 500_000,
            capacidad_verificacion: 2,
            ..Reparto::default()
        };
        let mut r = Reparto::default();
        for ms in (0..=5000).step_by(100) {
            r = m.muestra(t(ms), acumulado(ms)).0;
        }
        // Ventana de 2 a 2,1 s.
        assert!(
            (2_000_000_000..=2_100_000_000).contains(&r.ocupado),
            "{r:?}"
        );
        assert_eq!(r.leyendo * 2, r.ocupado);
        assert_eq!(r.capacidad_verificacion, 2 * r.ocupado);
    }
}
