// SPDX-License-Identifier: GPL-3.0-or-later

//! Modo discreto y límite de velocidad (`docs/diseno/fase2.md`, §3.8).
//! **Paquete H**.
//!
//! Tres piezas:
//!
//! - [`al_arrancar_hilo`]: cada hilo del motor, al arrancar, baja su
//!   prioridad de E/S y de CPU con `--discreto`
//!   ([`copyza_io::bajar_prioridad_hilo`]; si el sistema no deja, sigue
//!   igual) y se queda con el [`Freno`] de su tarea.
//! - [`Freno`]: cubo de testigos de la tarea. Los ejecutores pagan cada trozo
//!   copiado y los lectores de la verificación cada trozo releído
//!   ([`con_freno`], desde [`crate::cola_discos::BackendEnCola`]); si hay
//!   tasa, esperan lo que toque (la relectura solo con competencia). Con
//!   competencia, cada fichero copiado paga además un coste fijo por sus
//!   metadatos ([`Uso::Metadatos`]). La tasa es la menor de
//!   `Opciones::limite_bytes_s` (siempre) y la del limitador (solo con otra
//!   E/S en el disco).
//! - [`Limitador`]: lo muestrea el coordinador. Con `--discreto`, en los
//!   discos cuyo planificador ignora la prioridad de E/S (todos salvo `bfq`
//!   en Linux) compara la lectura del disco entero (`/proc/diskstats`) con
//!   la de este proceso (`/proc/self/io`). Si otro lee del disco, baja ese
//!   disco a 1 ejecutor y la tarea a `limite_bytes_s` o, sin él, al 30 % de
//!   lo que copiaba sin competencia. Cuando la otra E/S termina, lo deshace.
//!
//! Solo se detecta la **lectura** ajena: la escritura de este proceso pasa
//! por la caché y llega al disco segundos después, mezclada con la de los
//! demás, así que en `/proc/diskstats` no se puede separar la nuestra de la
//! ajena. Fuera de Linux no hay contadores por disco y basta la prioridad
//! nativa (macOS y Windows la respetan en todos los discos).

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use copyza_io::{
    BytesEs, Control, ErrorIo, Hecho, IdDisco, IdTrabajo, InformeMetadatos, Observador, Via,
};

use crate::contexto::Contexto;
use crate::limitante::{TiemposEtapa, sumar_tiempo};
use crate::mando::EstadoMando;
use crate::util::bloquear;

/// Adelanto que el freno deja gastar de golpe (en tiempo a la tasa actual).
const RAFAGA: Duration = Duration::from_millis(100);
/// Cada cuánto despierta como mucho un ejecutor frenado (para ver una
/// cancelación o un cambio de tasa).
const TRAMO_ESPERA: Duration = Duration::from_millis(50);
/// Cada cuánto mira el limitador los contadores. Con 500 ms, entre que otro
/// programa empezaba a leer y el freno se ponía pasaba hasta un segundo, y
/// en ese tiempo la copia, a toda velocidad, le quitaba el disco.
const PERIODO: Duration = Duration::from_millis(200);
/// Con competencia, lo que paga cada fichero copiado por crear el temporal,
/// renombrarlo y escribir sus metadatos (el sistema de ficheros escribe
/// bloques de sus árboles aunque el fichero sea pequeño). Con la tasa
/// reducida de 30 MB/s, unos 450 ficheros por segundo.
const COSTE_FICHERO: u64 = 64 * 1024;
/// Lectura ajena (media móvil) a partir de la cual hay competencia.
const UMBRAL_OTROS: f64 = 4.0 * 1024.0 * 1024.0;
/// Tiempo sin competencia antes de quitar el freno.
const CALMA: Duration = Duration::from_secs(3);
/// Fracción de la velocidad sin competencia que se deja con competencia.
const FRACCION: f64 = 0.30;
/// Tasa mínima con competencia: la copia nunca se para.
const TASA_MINIMA: u64 = 1024 * 1024;
/// Tasa con competencia si aún no se midió nada sin ella.
const TASA_SIN_MEDIDA: u64 = 16 * 1024 * 1024;

// ---- prioridad de cada hilo ----

/// Lo que cada hilo del motor guarda de su tarea: el freno, el mando y los
/// contadores de tiempo por etapa (Fase 3, «qué limita la copia»).
type HiloFreno = (Arc<Freno>, Arc<EstadoMando>, Arc<TiemposEtapa>);

thread_local! {
    static FRENO: RefCell<Option<HiloFreno>> = const { RefCell::new(None) };
}

/// Se llama al arrancar cada hilo del motor, en el propio hilo y antes de su
/// trabajo (desde `contexto::lanzar`). `nombre` es el del hilo sin el
/// prefijo `copyza-`: `escaner`, `planificador`, `ejecutor-<grupo>-<n>`,
/// `sincronizador`, `verificador-<n>`, `diario`; al verificar, `lector-<n>` y
/// `lista`; y el propio `coordinador`, que lo llama al empezar. Con `ctx.peticion.opciones.discreto`, baja la prioridad de E/S y
/// CPU de todos ellos (todos tocan el disco).
pub(crate) fn al_arrancar_hilo(ctx: &Contexto, nombre: &str) {
    let op = &ctx.peticion.opciones;
    ctx.discos.freno.preparar(op.limite_bytes_s);
    FRENO.with(|f| {
        *f.borrow_mut() = Some((
            Arc::clone(&ctx.discos.freno),
            Arc::clone(&ctx.mando),
            Arc::clone(&ctx.tiempos),
        ));
    });
    if op.discreto {
        // Si el sistema no deja, el hilo sigue con su prioridad: el modo
        // discreto es una cortesía, nunca un motivo para fallar.
        let _ = copyza_io::bajar_prioridad_hilo();
    }
    let _ = nombre;
}

// ---- freno (cubo de testigos) ----

/// Límite de bytes por segundo de una tarea, compartido por sus ejecutores.
pub(crate) struct Freno {
    /// `Opciones::limite_bytes_s` (0 = sin límite).
    fijo: AtomicU64,
    preparado: AtomicBool,
    /// Tasa del limitador con competencia (0 = sin límite).
    dinamico: AtomicU64,
    /// Instante en que terminaría de pasar todo lo pagado a la tasa actual.
    siguiente: Mutex<Option<Instant>>,
    /// Bytes pagados en total (con o sin tasa): la velocidad de la tarea.
    pagados: AtomicU64,
}

impl fmt::Debug for Freno {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Freno")
            .field("tasa", &self.tasa())
            .field("pagados", &self.pagados.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl Default for Freno {
    fn default() -> Self {
        Self {
            fijo: AtomicU64::new(0),
            preparado: AtomicBool::new(false),
            dinamico: AtomicU64::new(0),
            siguiente: Mutex::new(None),
            pagados: AtomicU64::new(0),
        }
    }
}

impl Freno {
    /// Fija el límite de las opciones (la primera vez; las demás no hacen
    /// nada).
    fn preparar(&self, limite: Option<u64>) {
        if !self.preparado.swap(true, Ordering::AcqRel) {
            self.fijo.store(limite.unwrap_or(0), Ordering::Relaxed);
        }
    }

    // --- R1: límite en caliente (rediseño §2.7) ---
    /// Cambia el límite de las opciones con la tarea en marcha
    /// (`Mando::fijar_limite`). Quien espera con la tasa anterior deja de
    /// esperar y vuelve a pagar con la nueva.
    pub(crate) fn fijar_fijo(&self, limite: Option<u64>) {
        self.preparado.store(true, Ordering::Release);
        self.fijo.store(limite.unwrap_or(0), Ordering::Relaxed);
        *bloquear(&self.siguiente) = None;
    }
    // --- fin R1 ---

    /// Tasa del limitador con competencia (`None` = quitarla).
    fn fijar_dinamico(&self, tasa: Option<u64>) {
        self.dinamico
            .store(tasa.map_or(0, |t| t.max(1)), Ordering::Relaxed);
    }

    /// Tasa vigente en bytes/s; `None` = sin límite.
    pub(crate) fn tasa(&self) -> Option<u64> {
        let fijo = self.fijo.load(Ordering::Relaxed);
        let dinamico = self.dinamico.load(Ordering::Relaxed);
        [fijo, dinamico].into_iter().filter(|t| *t > 0).min()
    }

    /// Bytes pagados en total.
    pub(crate) fn pagados(&self) -> u64 {
        self.pagados.load(Ordering::Relaxed)
    }

    /// Tasa para un uso: la copia paga la vigente; la relectura de la
    /// verificación, solo la del limitador (con competencia).
    fn tasa_para(&self, uso: Uso) -> Option<u64> {
        match uso {
            Uso::Copia => self.tasa(),
            Uso::Relectura | Uso::Metadatos => {
                Some(self.dinamico.load(Ordering::Relaxed)).filter(|t| *t > 0)
            }
        }
    }

    /// Como [`Self::pagar`], y apunta en `reloj` lo que esperó: al límite
    /// o al modo discreto, según cuál de las dos tasas mande. Sin tasa no
    /// lee el reloj.
    fn pagar_medido(&self, bytes: u64, mando: &EstadoMando, uso: Uso, reloj: &mut Reloj) {
        if bytes == 0 || self.tasa_para(uso).is_none() {
            return self.pagar(bytes, mando, uso);
        }
        let antes = Instant::now();
        self.pagar(bytes, mando, uso);
        let espera = antes.elapsed();
        let fijo = self.fijo.load(Ordering::Relaxed);
        let dinamico = self.dinamico.load(Ordering::Relaxed);
        if dinamico > 0 && (fijo == 0 || dinamico < fijo) {
            reloj.discreto += espera;
        } else {
            reloj.limite += espera;
        }
        reloj.esperado = true;
    }

    /// Paga `bytes`: con tasa, espera hasta que quepan (sale antes si la
    /// tarea se cancela o se quita la tasa).
    pub(crate) fn pagar(&self, bytes: u64, mando: &EstadoMando, uso: Uso) {
        if bytes == 0 {
            return;
        }
        if uso == Uso::Copia {
            self.pagados.fetch_add(bytes, Ordering::Relaxed);
        }
        let Some(tasa) = self.tasa_para(uso) else {
            *bloquear(&self.siguiente) = None;
            return;
        };
        let ahora = Instant::now();
        let fin = {
            let mut s = bloquear(&self.siguiente);
            // Lo no gastado no se acumula más allá de la ráfaga.
            let desde = match *s {
                Some(t) => t.max(ahora.checked_sub(RAFAGA).unwrap_or(ahora)),
                None => ahora,
            };
            #[allow(clippy::cast_precision_loss, reason = "basta con aproximar")]
            let dura = Duration::from_secs_f64(bytes as f64 / tasa as f64);
            let fin = desde + dura;
            *s = Some(fin);
            fin
        };
        // Si la tasa sube o se quita (`Mando::fijar_limite`, el limitador),
        // deja de esperar: lo siguiente se paga ya con la nueva.
        while !mando.cancelado() && self.tasa_para(uso).is_some_and(|t| t <= tasa) {
            let ahora = Instant::now();
            if ahora >= fin {
                break;
            }
            mando.dormir((fin - ahora).min(TRAMO_ESPERA));
        }
    }
}

/// Para qué se paga al freno.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Uso {
    /// Datos copiados: `limite_bytes_s` y el limitador.
    Copia,
    /// Relectura de la verificación: solo el limitador. Sin frenarla, con
    /// competencia la relectura sin caché se lleva el disco que la copia
    /// deja libre.
    Relectura,
    /// Coste fijo de cada fichero copiado ([`COSTE_FICHERO`]): solo el
    /// limitador. Sin él, con muchos ficheros pequeños la copia sigue
    /// escribiendo metadatos a toda velocidad aunque mueva pocos datos.
    Metadatos,
}

/// Ejecuta `copiar` (un lote de un ejecutor o de un lector de la
/// verificación) pagando al freno de la tarea cada trozo que pasa por el
/// observador y, al final, lo que se copió sin trozos (copia en el núcleo).
/// Lo clonado no paga: no mueve datos. En hilos sin freno (fuera del motor)
/// solo llama a `copiar`.
pub(crate) fn con_freno(
    obs: &mut dyn Observador,
    uso: Uso,
    copiar: impl FnOnce(&mut dyn Observador),
) {
    let Some((freno, mando, tiempos)) = FRENO.with(|f| f.borrow().clone()) else {
        return copiar(obs);
    };
    // Solo la copia reparte su tiempo por etapas (la relectura es de los
    // verificadores, que se cuentan aparte).
    let tiempos = (uso == Uso::Copia).then_some(&*tiempos);
    let mut o = ObservadorConFreno {
        interior: obs,
        freno: &freno,
        mando: &mando,
        uso,
        sin_trozos: 0,
        tiempos,
        reloj: Reloj::nuevo(),
    };
    copiar(&mut o);
    let resto = o.sin_trozos;
    let mut reloj = o.reloj;
    if tiempos.is_some() {
        freno.pagar_medido(resto, &mando, uso, &mut reloj);
    } else {
        freno.pagar(resto, &mando, uso);
    }
    if let Some(t) = tiempos {
        reloj.volcar(t, Instant::now());
    }
}

/// Cada cuánto se suma lo medido a los contadores compartidos durante un
/// lote largo (ficheros grandes).
const TRAMO_VOLCADO: Duration = Duration::from_millis(100);

/// Reparto del tiempo de un lote entre leer, escribir y hashear (Fase 3):
/// lo que pasa entre dos trozos del mismo fichero es E/S, y de ella lo que
/// el backend dice que tardó en escribir ([`Observador::escrito`]) es
/// escritura y el resto lectura. Lo que pasa antes del primer trozo de cada
/// fichero (abrir, crear el temporal) y después del último (sincronizar,
/// cerrar, metadatos) no se cuenta aquí: queda como coste por fichero.
///
/// Se acumula aquí, en el hilo, y se suma a los contadores compartidos una
/// vez por lote: sumar en cada trozo, desde varios ejecutores a la vez, a
/// los mismos atómicos costaba más que medir.
struct Reloj {
    /// Fin de lo último medido.
    ultimo: Instant,
    /// Trabajo del último trozo.
    id: Option<IdTrabajo>,
    /// Escrito desde el último trozo.
    escrito: Duration,
    /// El freno hizo esperar en el último pago (hay que volver a leer el
    /// reloj).
    esperado: bool,
    leyendo: Duration,
    escribiendo: Duration,
    hasheando: Duration,
    limite: Duration,
    discreto: Duration,
    /// Último volcado a los contadores (o el principio del lote).
    volcado: Instant,
}

impl Reloj {
    fn nuevo() -> Self {
        let ahora = Instant::now();
        Self {
            volcado: ahora,
            ultimo: ahora,
            id: None,
            escrito: Duration::ZERO,
            esperado: false,
            leyendo: Duration::ZERO,
            escribiendo: Duration::ZERO,
            hasheando: Duration::ZERO,
            limite: Duration::ZERO,
            discreto: Duration::ZERO,
        }
    }

    /// Suma lo medido a los contadores de la tarea (y lo pone a cero), con
    /// el tiempo ocupado desde el volcado anterior.
    fn volcar(&mut self, t: &TiemposEtapa, ahora: Instant) {
        crate::limitante::volcar_ocupado(t, ahora.saturating_duration_since(self.volcado));
        self.volcado = ahora;
        for (a, d) in [
            (&t.leyendo, self.leyendo),
            (&t.escribiendo, self.escribiendo),
            (&t.hasheando, self.hasheando),
            (&t.limite, self.limite),
            (&t.discreto, self.discreto),
        ] {
            if !d.is_zero() {
                sumar_tiempo(a, d);
            }
        }
        self.leyendo = Duration::ZERO;
        self.escribiendo = Duration::ZERO;
        self.hasheando = Duration::ZERO;
        self.limite = Duration::ZERO;
        self.discreto = Duration::ZERO;
    }
}

struct ObservadorConFreno<'a> {
    interior: &'a mut dyn Observador,
    freno: &'a Freno,
    mando: &'a EstadoMando,
    uso: Uso,
    sin_trozos: u64,
    tiempos: Option<&'a TiemposEtapa>,
    reloj: Reloj,
}

impl Observador for ObservadorConFreno<'_> {
    fn trozo(&mut self, id: IdTrabajo, desplazamiento: u64, datos: &[u8]) -> Control {
        if self.tiempos.is_none() {
            let c = self.interior.trozo(id, desplazamiento, datos);
            self.freno.pagar(datos.len() as u64, self.mando, self.uso);
            return c;
        }
        let r = &mut self.reloj;
        let entrada = Instant::now();
        if r.id == Some(id) {
            let es = entrada.saturating_duration_since(r.ultimo);
            r.leyendo += es.saturating_sub(r.escrito);
        }
        r.id = Some(id);
        r.escrito = Duration::ZERO;
        let c = self.interior.trozo(id, desplazamiento, datos);
        let tras_hash = Instant::now();
        let r = &mut self.reloj;
        r.hasheando += tras_hash.saturating_duration_since(entrada);
        r.esperado = false;
        self.freno
            .pagar_medido(datos.len() as u64, self.mando, self.uso, r);
        // Sin espera del freno no hace falta otra lectura del reloj.
        r.ultimo = if r.esperado {
            Instant::now()
        } else {
            tras_hash
        };
        if r.ultimo.saturating_duration_since(r.volcado) >= TRAMO_VOLCADO
            && let Some(t) = self.tiempos
        {
            let ahora = r.ultimo;
            r.volcar(t, ahora);
        }
        c
    }

    fn escrito(&mut self, id: IdTrabajo, duracion: Duration) {
        if self.tiempos.is_some() {
            self.reloj.escribiendo += duracion;
            self.reloj.escrito += duracion;
        }
        self.interior.escrito(id, duracion);
    }

    fn hueco(&mut self, id: IdTrabajo, desplazamiento: u64, longitud: u64) -> Control {
        self.interior.hueco(id, desplazamiento, longitud)
    }

    fn terminado(&mut self, id: IdTrabajo, resultado: Result<Hecho, ErrorIo>) {
        if let Ok(h) = &resultado
            && h.via == Via::EnNucleo
            && !h.datos_entregados
        {
            self.sin_trozos += h.bytes;
        }
        let copiado = resultado.is_ok() && self.uso == Uso::Copia;
        self.interior.terminado(id, resultado);
        if copiado {
            if self.tiempos.is_some() {
                self.freno
                    .pagar_medido(COSTE_FICHERO, self.mando, Uso::Metadatos, &mut self.reloj);
            } else {
                self.freno.pagar(COSTE_FICHERO, self.mando, Uso::Metadatos);
            }
        }
        self.reloj.id = None;
    }

    fn metadatos(&mut self, id: IdTrabajo, informe: InformeMetadatos) {
        self.interior.metadatos(id, informe);
    }
}

// ---- limitador (competencia en el disco) ----

/// Lo que se sabe de un disco de la tarea.
struct Seguimiento {
    /// Contadores del disco entero en la muestra anterior.
    previo: BytesEs,
    /// Media móvil de la lectura ajena, en bytes/s.
    otros: f64,
    /// Con competencia: permisos que tenía el disco antes de bajarlo a 1.
    permisos_antes: Option<usize>,
    /// Última vez que hubo competencia.
    ultima: Instant,
}

/// Muestrea la E/S de los discos de la tarea y frena si hay competencia
/// (ver el módulo). Lo llama el coordinador en cada vuelta de su bucle.
pub(crate) struct Limitador {
    activo: bool,
    limite: Option<u64>,
    ultimo: Instant,
    propio: Option<BytesEs>,
    pagados: u64,
    /// Media móvil de la velocidad de la tarea sin competencia (bytes/s).
    sola: f64,
    discos: HashMap<IdDisco, Option<Seguimiento>>,
}

impl Limitador {
    pub(crate) fn nuevo(ctx: &Contexto) -> Self {
        let op = &ctx.peticion.opciones;
        Self {
            activo: op.discreto && copyza_io::bytes_proceso().is_some(),
            limite: op.limite_bytes_s,
            ultimo: Instant::now(),
            propio: copyza_io::bytes_proceso(),
            pagados: ctx.discos.freno.pagados(),
            sola: 0.0,
            discos: HashMap::new(),
        }
    }

    // --- R1: límite en caliente ---
    /// El límite de la tarea cambió (`Mando::fijar_limite`): es también la
    /// tasa con competencia del modo discreto.
    pub(crate) fn fijar_limite(&mut self, limite: Option<u64>) {
        self.limite = limite;
    }
    // --- fin R1 ---

    /// En cada vuelta del coordinador; trabaja cada [`PERIODO`].
    pub(crate) fn muestrear(&mut self, ctx: &Contexto) {
        if !self.activo {
            return;
        }
        let ahora = Instant::now();
        let dt = ahora.duration_since(self.ultimo);
        if dt < PERIODO {
            return;
        }
        self.ultimo = ahora;
        let segundos = dt.as_secs_f64();
        let Some(propio) = copyza_io::bytes_proceso() else {
            return;
        };
        let leido_propio = self
            .propio
            .map_or(0, |p| propio.leidos.saturating_sub(p.leidos));
        self.propio = Some(propio);
        let pagados = ctx.discos.freno.pagados();
        #[allow(clippy::cast_precision_loss, reason = "basta con aproximar")]
        let velocidad = pagados.saturating_sub(self.pagados) as f64 / segundos;
        self.pagados = pagados;

        let mut hay_competencia = false;
        for disco in ctx.discos.discos() {
            let seg = self
                .discos
                .entry(disco.id.clone())
                .or_insert_with(|| seguir(&disco.id, ahora));
            let Some(seg) = seg else { continue };
            let Some(actual) = copyza_io::bytes_disco(&disco.id) else {
                continue;
            };
            // Lo que este proceso leyó se resta de cada disco: con varios
            // discos de origen puede esconder algo de competencia, nunca
            // inventarla.
            let ajeno = actual
                .leidos
                .saturating_sub(seg.previo.leidos)
                .saturating_sub(leido_propio);
            seg.previo = actual;
            #[allow(clippy::cast_precision_loss, reason = "basta con aproximar")]
            let tasa_ajena = ajeno as f64 / segundos;
            seg.otros = 0.5 * seg.otros + 0.5 * tasa_ajena;
            if seg.otros > UMBRAL_OTROS {
                seg.ultima = ahora;
                if seg.permisos_antes.is_none() {
                    seg.permisos_antes = Some(disco.permisos());
                    ctx.discos.fijar_paralelismo(&disco.id, 1);
                }
            } else if let Some(antes) = seg.permisos_antes
                && ahora.duration_since(seg.ultima) >= CALMA
            {
                seg.permisos_antes = None;
                ctx.discos.fijar_paralelismo(&disco.id, antes);
            }
            hay_competencia |= seg.permisos_antes.is_some();
        }

        if hay_competencia {
            ctx.discos
                .freno
                .fijar_dinamico(Some(self.limite.unwrap_or_else(|| self.tasa_reducida())));
        } else {
            ctx.discos.freno.fijar_dinamico(None);
            if velocidad > 0.0 {
                self.sola = if self.sola == 0.0 {
                    velocidad
                } else {
                    0.7 * self.sola + 0.3 * velocidad
                };
            }
        }
    }

    /// El 30 % de lo medido sin competencia, con un mínimo.
    fn tasa_reducida(&self) -> u64 {
        if self.sola <= 0.0 {
            return TASA_SIN_MEDIDA;
        }
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "positivo y muy por debajo de u64::MAX"
        )]
        let t = (self.sola * FRACCION) as u64;
        t.max(TASA_MINIMA)
    }
}

/// Empieza a seguir un disco si hace falta el limitador en él: su
/// planificador ignora la prioridad de E/S y hay contadores.
fn seguir(id: &IdDisco, ahora: Instant) -> Option<Seguimiento> {
    if copyza_io::respeta_prioridad(id) == Some(true) {
        return None;
    }
    Some(Seguimiento {
        previo: copyza_io::bytes_disco(id)?,
        otros: 0.0,
        permisos_antes: None,
        ultima: ahora,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn la_tasa_es_la_menor() {
        let f = Freno::default();
        assert_eq!(f.tasa(), None);
        f.preparar(Some(1000));
        f.preparar(Some(5)); // Solo cuenta la primera.
        assert_eq!(f.tasa(), Some(1000));
        f.fijar_dinamico(Some(300));
        assert_eq!(f.tasa(), Some(300));
        f.fijar_dinamico(Some(5000));
        assert_eq!(f.tasa(), Some(1000));
        f.fijar_dinamico(None);
        assert_eq!(f.tasa(), Some(1000));
        let g = Freno::default();
        g.fijar_dinamico(Some(7));
        assert_eq!(g.tasa(), Some(7));
    }

    #[test]
    fn sin_tasa_no_espera() {
        let f = Freno::default();
        let mando = EstadoMando::default();
        let t = Instant::now();
        f.pagar(1 << 40, &mando, Uso::Copia);
        assert!(t.elapsed() < Duration::from_millis(50));
        assert_eq!(f.pagados(), 1 << 40);
    }

    #[test]
    fn con_tasa_espera_lo_que_toca() {
        let f = Freno::default();
        f.preparar(Some(10 << 20)); // 10 MiB/s
        let mando = EstadoMando::default();
        let t = Instant::now();
        for _ in 0..5 {
            f.pagar(1 << 20, &mando, Uso::Copia);
        }
        // 5 MiB a 10 MiB/s: 0,5 s (menos la ráfaga).
        let e = t.elapsed();
        assert!(e >= Duration::from_millis(350), "{e:?}");
        assert!(e < Duration::from_secs(3), "{e:?}");
    }

    #[test]
    fn la_relectura_solo_paga_con_competencia() {
        let f = Freno::default();
        f.preparar(Some(1)); // 1 byte/s: la copia esperaría para siempre.
        let mando = EstadoMando::default();
        let t = Instant::now();
        f.pagar(1 << 30, &mando, Uso::Relectura);
        assert!(t.elapsed() < Duration::from_millis(50));
        assert_eq!(f.pagados(), 0, "la relectura no cuenta como copia");
        assert_eq!(f.tasa_para(Uso::Relectura), None);
        f.fijar_dinamico(Some(1000));
        assert_eq!(f.tasa_para(Uso::Relectura), Some(1000));
        assert_eq!(f.tasa_para(Uso::Copia), Some(1));
    }

    /// El coste fijo de cada fichero solo se paga con competencia y no
    /// cuenta como velocidad de la copia.
    #[test]
    fn los_metadatos_solo_pagan_con_competencia() {
        let f = Freno::default();
        f.preparar(Some(1)); // El límite fijo no frena los metadatos.
        let mando = EstadoMando::default();
        let t = Instant::now();
        f.pagar(1 << 30, &mando, Uso::Metadatos);
        assert!(t.elapsed() < Duration::from_millis(50));
        assert_eq!(f.pagados(), 0);
        assert_eq!(f.tasa_para(Uso::Metadatos), None);
        f.fijar_dinamico(Some(4096));
        assert_eq!(f.tasa_para(Uso::Metadatos), Some(4096));
    }

    #[test]
    fn cancelar_corta_la_espera() {
        let f = Freno::default();
        f.preparar(Some(1)); // 1 byte/s
        let mando = Arc::new(EstadoMando::default());
        let m = Arc::clone(&mando);
        let h = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            m.cancelar();
        });
        let t = Instant::now();
        f.pagar(1 << 20, &mando, Uso::Copia);
        assert!(t.elapsed() < Duration::from_secs(5));
        h.join().expect("hilo");
    }

    #[test]
    fn tasa_reducida() {
        let mut l = Limitador {
            activo: true,
            limite: None,
            ultimo: Instant::now(),
            propio: None,
            pagados: 0,
            sola: 0.0,
            discos: HashMap::new(),
        };
        assert_eq!(l.tasa_reducida(), TASA_SIN_MEDIDA);
        l.sola = 100.0 * 1024.0 * 1024.0;
        assert!((30 * 1024 * 1024 - 1..=30 * 1024 * 1024).contains(&l.tasa_reducida()));
        l.sola = 1000.0;
        assert_eq!(l.tasa_reducida(), TASA_MINIMA);
    }
}
