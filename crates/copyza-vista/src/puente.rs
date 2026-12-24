// SPDX-License-Identifier: GPL-3.0-or-later

//! Puente entre los canales de eventos del motor y el hilo de la interfaz
//! (§2.2 y §2.3 del diseño de la Fase 3).
//!
//! Un solo hilo, «copyza-puente», escucha con un `Select` los `Receiver` de
//! todas las tareas y un canal de órdenes. **Vacía siempre los canales** (si
//! uno se llena, el motor espera), pliega cada evento en [`EstadoTareas`] y,
//! al ritmo que marca [`Ritmo`], deja una [`Instantanea`] en el [`Buzon`]:
//!
//! 1. Tic de [`TIC_VISIBLE`] con la ventana visible y de [`TIC_OCULTA`] si
//!    está oculta. Si no ha cambiado nada, no hay tic: en reposo el hilo
//!    duerme sin temporizador.
//! 2. Los cambios urgentes ([`Cambio::Urgente`]: estado, conflicto
//!    pendiente, error nuevo, fin) salen sin esperar al tic, con una
//!    separación mínima de [`SEPARACION_URGENTE`] entre entregas.
//! 3. Una sola entrega en vuelo: el puente deja la instantánea en el buzón y
//!    solo avisa ([`Entrega::avisar`]) si la anterior ya se recogió. Si la
//!    interfaz va lenta, las instantáneas se sustituyen en el buzón en vez de
//!    encolarse, y el puente nunca espera a la interfaz.
//!
//! La lógica del ritmo es pura ([`NucleoPuente`], con el tiempo como
//! argumento) y se prueba con un reloj simulado; el hilo solo la envuelve.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use copyza_core::{Evento, IdTarea};
use crossbeam_channel::{Receiver, Select, Sender};

use crate::estado::{Cambio, EstadoTareas, Instantanea};

/// Tic con la ventana visible.
pub const TIC_VISIBLE: Duration = Duration::from_millis(100);
/// Tic con la ventana oculta o minimizada (solo la bandeja y el título).
pub const TIC_OCULTA: Duration = Duration::from_secs(1);
/// Separación mínima entre dos entregas cuando hay un cambio urgente (un
/// fotograma a 60 Hz): una ráfaga de errores no se convierte en una entrega
/// por error, y un urgente nunca espera más que esto.
pub const SEPARACION_URGENTE: Duration = Duration::from_millis(16);
/// Eventos que se leen seguidos de un mismo canal antes de volver a mirar el
/// reloj y los demás canales.
const RAFAGA: usize = 1024;

// --- Reloj ---

/// Reloj monotónico inyectable: tiempo desde un origen cualquiera.
pub trait Reloj: Send + 'static {
    /// Tiempo actual.
    fn ahora(&self) -> Duration;
}

/// Reloj del sistema (`Instant`).
#[derive(Debug, Clone, Copy)]
pub struct RelojReal {
    origen: Instant,
}

impl RelojReal {
    /// Reloj con origen en este instante.
    pub fn nuevo() -> Self {
        Self {
            origen: Instant::now(),
        }
    }
}

impl Default for RelojReal {
    fn default() -> Self {
        Self::nuevo()
    }
}

impl Reloj for RelojReal {
    fn ahora(&self) -> Duration {
        self.origen.elapsed()
    }
}

/// Reloj que solo avanza cuando se le dice, para los tests. Se puede clonar:
/// todas las copias ven el mismo tiempo.
#[derive(Debug, Clone, Default)]
pub struct RelojSimulado {
    nanos: Arc<AtomicU64>,
}

impl RelojSimulado {
    /// Reloj en el instante 0.
    pub fn nuevo() -> Self {
        Self::default()
    }

    /// Avanza el reloj.
    pub fn avanzar(&self, d: Duration) {
        let n = u64::try_from(d.as_nanos()).unwrap_or(u64::MAX);
        self.nanos.fetch_add(n, Ordering::AcqRel);
    }
}

impl Reloj for RelojSimulado {
    fn ahora(&self) -> Duration {
        Duration::from_nanos(self.nanos.load(Ordering::Acquire))
    }
}

// --- Ritmo de entregas (puro) ---

/// Cuándo toca entregar.
#[derive(Debug, Clone)]
pub struct Ritmo {
    periodo: Duration,
    sucio: bool,
    urgente: bool,
    ultima: Option<Duration>,
}

impl Default for Ritmo {
    fn default() -> Self {
        Self::nuevo()
    }
}

impl Ritmo {
    /// Ritmo de ventana visible, sin nada pendiente.
    pub fn nuevo() -> Self {
        Self {
            periodo: TIC_VISIBLE,
            sucio: false,
            urgente: false,
            ultima: None,
        }
    }

    /// Ventana visible (tic de 100 ms) u oculta (tic de 1 s).
    pub fn visible(&mut self, si: bool) {
        self.periodo = if si { TIC_VISIBLE } else { TIC_OCULTA };
    }

    /// Periodo del tic.
    pub fn periodo(&self) -> Duration {
        self.periodo
    }

    /// Anota un cambio del estado.
    pub fn cambio(&mut self, c: Cambio) {
        match c {
            Cambio::Ninguno => {}
            Cambio::Normal => self.sucio = true,
            Cambio::Urgente => {
                self.sucio = true;
                self.urgente = true;
            }
        }
    }

    /// Cuánto falta para la próxima entrega; `None` si no hay nada que
    /// entregar (no hace falta despertarse).
    pub fn espera(&self, ahora: Duration) -> Option<Duration> {
        if !self.sucio {
            return None;
        }
        let Some(ultima) = self.ultima else {
            return Some(Duration::ZERO);
        };
        let separacion = if self.urgente {
            SEPARACION_URGENTE
        } else {
            self.periodo
        };
        Some((ultima + separacion).saturating_sub(ahora))
    }

    /// `true` si toca entregar ya.
    pub fn toca(&self, ahora: Duration) -> bool {
        self.espera(ahora) == Some(Duration::ZERO)
    }

    /// Anota que se entregó.
    pub fn entregado(&mut self, ahora: Duration) {
        self.sucio = false;
        self.urgente = false;
        self.ultima = Some(ahora);
    }
}

/// El estado y el ritmo juntos, sin hilos: lo que hace el puente por dentro.
#[derive(Debug, Default)]
pub struct NucleoPuente {
    estado: EstadoTareas,
    ritmo: Ritmo,
    entregas: u64,
}

impl NucleoPuente {
    /// Núcleo vacío, con la ventana visible.
    pub fn nuevo() -> Self {
        Self::default()
    }

    /// Estado de las tareas.
    pub fn estado(&self) -> &EstadoTareas {
        &self.estado
    }

    /// Instantáneas entregadas hasta ahora.
    pub fn entregas(&self) -> u64 {
        self.entregas
    }

    /// Empieza a seguir una tarea.
    pub fn anadir(&mut self, id: IdTarea) {
        let c = self.estado.anadir(id);
        self.ritmo.cambio(c);
    }

    /// Deja de seguir una tarea.
    pub fn quitar(&mut self, id: IdTarea) {
        let c = self.estado.quitar(id);
        self.ritmo.cambio(c);
    }

    /// Ventana visible u oculta.
    pub fn visible(&mut self, si: bool) {
        self.ritmo.visible(si);
    }

    /// Pide o deja de pedir la historia de la velocidad de una tarea.
    pub fn mostrar_grafico(&mut self, id: IdTarea, si: bool) {
        let c = self.estado.mostrar_grafico(id, si);
        self.ritmo.cambio(c);
    }

    // --- R4: la cola de la copia ---
    /// Pide o deja de pedir la instantánea de la cola de una tarea.
    pub fn mostrar_cola(&mut self, id: IdTarea, si: bool) {
        let c = self.estado.mostrar_cola(id, si);
        self.ritmo.cambio(c);
    }
    // --- fin R4 ---

    /// Pliega un evento.
    pub fn plegar(&mut self, id: IdTarea, evento: &Evento) -> Cambio {
        let c = self.estado.plegar(id, evento);
        self.ritmo.cambio(c);
        c
    }

    /// Cuánto falta para la próxima entrega (`None`: nada pendiente).
    pub fn espera(&self, ahora: Duration) -> Option<Duration> {
        self.ritmo.espera(ahora)
    }

    /// La instantánea, si toca entregarla en `ahora`.
    pub fn tic(&mut self, ahora: Duration) -> Option<Instantanea> {
        if !self.ritmo.toca(ahora) {
            return None;
        }
        self.ritmo.entregado(ahora);
        self.entregas += 1;
        Some(self.estado.instantanea())
    }
}

// --- Buzón y entrega ---

/// Lo que avisa a la interfaz de que hay una instantánea en el buzón. En
/// copyza-app, un `upgrade_in_event_loop` que llama a [`Buzon::tomar`] en el
/// hilo de Slint. **No puede bloquear**: se llama desde el hilo del puente.
pub trait Entrega: Send + 'static {
    /// Hay una instantánea nueva y no había otra en vuelo.
    fn avisar(&self);
}

impl<F: Fn() + Send + 'static> Entrega for F {
    fn avisar(&self) {
        self()
    }
}

/// Donde el puente deja la última instantánea. Como mucho una en vuelo.
#[derive(Debug, Default)]
pub struct Buzon {
    instantanea: Mutex<Option<Instantanea>>,
    en_vuelo: AtomicBool,
    avisos: AtomicU64,
}

impl Buzon {
    /// Recoge la instantánea (desde el hilo de la interfaz, al recibir el
    /// aviso). Puede devolver `None` si otro aviso ya la recogió: no pasa
    /// nada.
    pub fn tomar(&self) -> Option<Instantanea> {
        // Primero se baja la bandera y luego se toma: si el puente deja otra
        // entre medias, ve la bandera bajada y vuelve a avisar, y no se queda
        // ninguna instantánea sin entregar.
        self.en_vuelo.store(false, Ordering::Release);
        self.instantanea
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    /// Avisos hechos a la interfaz (entregas de verdad).
    pub fn avisos(&self) -> u64 {
        self.avisos.load(Ordering::Acquire)
    }

    /// `true` si hay una entrega avisada y sin recoger.
    pub fn en_vuelo(&self) -> bool {
        self.en_vuelo.load(Ordering::Acquire)
    }

    fn poner(&self, inst: Instantanea, entrega: &dyn Entrega) {
        *self
            .instantanea
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(inst);
        if !self.en_vuelo.swap(true, Ordering::AcqRel) {
            self.avisos.fetch_add(1, Ordering::AcqRel);
            entrega.avisar();
        }
    }
}

// --- Hilo ---

/// Órdenes al hilo del puente.
enum Orden {
    Anadir(IdTarea, Receiver<Evento>),
    Quitar(IdTarea),
    Visible(bool),
    Grafico(IdTarea, bool),
    // --- R4 ---
    Cola(IdTarea, bool),
    // --- fin R4 ---
    Exportar(IdTarea, Sender<Option<Vec<Evento>>>),
    Despertar,
    Terminar,
}

/// El puente en marcha. Al soltarlo, el hilo termina (y se le espera).
pub struct Puente {
    ordenes: Sender<Orden>,
    buzon: Arc<Buzon>,
    hilo: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for Puente {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Puente")
            .field("buzon", &self.buzon)
            .finish_non_exhaustive()
    }
}

impl Puente {
    /// Arranca el hilo del puente.
    pub fn iniciar(entrega: impl Entrega, reloj: impl Reloj) -> std::io::Result<Self> {
        let (ordenes, rx) = crossbeam_channel::unbounded();
        let buzon = Arc::new(Buzon::default());
        let b = Arc::clone(&buzon);
        let hilo = std::thread::Builder::new()
            .name("copyza-puente".to_owned())
            .spawn(move || bucle(&rx, &b, &entrega, &reloj))?;
        Ok(Self {
            ordenes,
            buzon,
            hilo: Some(hilo),
        })
    }

    /// El buzón donde se recogen las instantáneas.
    pub fn buzon(&self) -> Arc<Buzon> {
        Arc::clone(&self.buzon)
    }

    fn enviar(&self, o: Orden) {
        // Solo falla si el hilo ya terminó, y entonces no hay nada que hacer.
        let _ = self.ordenes.send(o);
    }

    /// Sigue una tarea: `eventos` es una copia de `Tarea::eventos()`.
    pub fn anadir(&self, id: IdTarea, eventos: Receiver<Evento>) {
        self.enviar(Orden::Anadir(id, eventos));
    }

    /// Deja de seguir una tarea (si su canal sigue abierto, se deja de leer:
    /// quítala solo tras el `fin`).
    pub fn quitar(&self, id: IdTarea) {
        self.enviar(Orden::Quitar(id));
    }

    /// La ventana se ve (tic de 100 ms) o está oculta (tic de 1 s).
    pub fn visible(&self, si: bool) {
        self.enviar(Orden::Visible(si));
    }

    /// Pide la historia de la velocidad de una tarea (nivel 2 abierto).
    pub fn mostrar_grafico(&self, id: IdTarea, si: bool) {
        self.enviar(Orden::Grafico(id, si));
    }

    // --- R4: la cola de la copia ---
    /// Pide la instantánea de la cola de una tarea (su panel a la vista).
    pub fn mostrar_cola(&self, id: IdTarea, si: bool) {
        self.enviar(Orden::Cola(id, si));
    }
    // --- fin R4 ---

    /// Pide los últimos eventos guardados de una tarea («Exportar eventos»
    /// del nivel 3). La respuesta llega por el canal devuelto (`None` si la
    /// tarea no se sigue); esperarla desde el hilo de servicios, no desde el
    /// de la interfaz.
    pub fn exportar_eventos(&self, id: IdTarea) -> Receiver<Option<Vec<Evento>>> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.enviar(Orden::Exportar(id, tx));
        rx
    }

    /// Hace que el hilo vuelva a mirar el reloj (para tests con
    /// [`RelojSimulado`]: tras avanzarlo).
    pub fn despertar(&self) {
        self.enviar(Orden::Despertar);
    }
}

impl Drop for Puente {
    fn drop(&mut self) {
        let _ = self.ordenes.send(Orden::Terminar);
        if let Some(h) = self.hilo.take() {
            // Si el hilo entró en pánico ya se vio en su salida; aquí no se
            // vuelve a lanzar (un pánico dentro de un `Drop` puede abortar).
            let _ = h.join();
        }
    }
}

/// Lo que sale de una vuelta del `Select`.
enum Paso {
    Nada,
    Orden(Orden),
    Cerrado(IdTarea),
    Fin,
}

fn bucle(ordenes: &Receiver<Orden>, buzon: &Buzon, entrega: &dyn Entrega, reloj: &dyn Reloj) {
    let mut nucleo = NucleoPuente::nuevo();
    let mut fuentes: Vec<(IdTarea, Receiver<Evento>)> = Vec::new();
    loop {
        if let Some(inst) = nucleo.tic(reloj.ahora()) {
            buzon.poner(inst, entrega);
        }
        let paso = escuchar(ordenes, &fuentes, &mut nucleo, reloj);
        match paso {
            Paso::Nada => {}
            Paso::Fin | Paso::Orden(Orden::Terminar) => return,
            // Canal cerrado (tras el `fin`): se deja de escuchar; la tarjeta
            // sigue hasta que la interfaz la quite.
            Paso::Cerrado(id) => fuentes.retain(|(f, _)| *f != id),
            Paso::Orden(Orden::Anadir(id, rx)) => {
                nucleo.anadir(id);
                fuentes.retain(|(f, _)| *f != id);
                fuentes.push((id, rx));
            }
            Paso::Orden(Orden::Quitar(id)) => {
                fuentes.retain(|(f, _)| *f != id);
                nucleo.quitar(id);
            }
            Paso::Orden(Orden::Visible(si)) => nucleo.visible(si),
            Paso::Orden(Orden::Grafico(id, si)) => nucleo.mostrar_grafico(id, si),
            // --- R4 ---
            Paso::Orden(Orden::Cola(id, si)) => nucleo.mostrar_cola(id, si),
            Paso::Orden(Orden::Exportar(id, tx)) => {
                let ev = nucleo.estado().eventos(id).map(|e| e.cloned().collect());
                let _ = tx.try_send(ev);
            }
            Paso::Orden(Orden::Despertar) => {}
        }
    }
}

/// Espera (como mucho hasta la próxima entrega) a una orden o a un evento de
/// cualquier tarea, y pliega los eventos que lleguen.
fn escuchar(
    ordenes: &Receiver<Orden>,
    fuentes: &[(IdTarea, Receiver<Evento>)],
    nucleo: &mut NucleoPuente,
    reloj: &dyn Reloj,
) -> Paso {
    let espera = nucleo.espera(reloj.ahora());
    let mut sel = Select::new();
    sel.recv(ordenes);
    for (_, rx) in fuentes {
        sel.recv(rx);
    }
    let op = match espera {
        None => sel.select(),
        Some(d) => match sel.select_timeout(d) {
            Ok(op) => op,
            Err(_) => return Paso::Nada,
        },
    };
    let i = op.index();
    if i == 0 {
        // Solo falla si el `Puente` se soltó sin mandar `Terminar`: no hay
        // nadie a quien entregar.
        return op.recv(ordenes).map_or(Paso::Fin, Paso::Orden);
    }
    let Some((id, rx)) = fuentes.get(i - 1) else {
        return Paso::Nada;
    };
    match op.recv(rx) {
        Ok(ev) => {
            nucleo.plegar(*id, &ev);
            // Se vacía una ráfaga del mismo canal sin rehacer el `Select`.
            for ev in rx.try_iter().take(RAFAGA) {
                nucleo.plegar(*id, &ev);
            }
            Paso::Nada
        }
        Err(_) => Paso::Cerrado(*id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ritmo_sin_cambios_no_despierta() {
        let mut r = Ritmo::nuevo();
        assert_eq!(r.espera(Duration::ZERO), None);
        r.cambio(Cambio::Ninguno);
        assert_eq!(r.espera(Duration::from_secs(5)), None);
        r.cambio(Cambio::Normal);
        assert_eq!(r.espera(Duration::ZERO), Some(Duration::ZERO));
        r.entregado(Duration::ZERO);
        assert_eq!(r.espera(Duration::from_millis(10)), None);
        r.cambio(Cambio::Normal);
        assert_eq!(
            r.espera(Duration::from_millis(10)),
            Some(Duration::from_millis(90))
        );
        r.cambio(Cambio::Urgente);
        assert_eq!(
            r.espera(Duration::from_millis(10)),
            Some(Duration::from_millis(6))
        );
        r.visible(false);
        r.entregado(Duration::from_millis(16));
        r.cambio(Cambio::Normal);
        assert_eq!(
            r.espera(Duration::from_millis(16)),
            Some(Duration::from_secs(1))
        );
    }
}
