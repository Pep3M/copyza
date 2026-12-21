// SPDX-License-Identifier: GPL-3.0-or-later

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use crate::util::bloquear;
use crate::{Decision, ErrorMotor, EstadoTarea, IdConflicto};

/// Mando de una tarea: pausa, reanudación, cancelación y respuestas a
/// conflictos. Se puede clonar y usar desde cualquier hilo (el de la interfaz,
/// un manejador de Ctrl+C…). Cada orden produce un evento `estado` o
/// `conflicto_decidido` cuando el motor la aplica.
///
/// Cómo actúa (ver `docs/diseno/fase1.md`, §8):
/// - **Pausar**: los ejecutores y verificadores se bloquean en el siguiente
///   trozo (≤ 1 MiB) o entre lotes; el escáner y el planificador, en su
///   siguiente envío. Nada se cierra ni se borra. El estado se anota en el
///   diario.
/// - **Cancelar**: el observador devuelve `Control::Cancelar`, el backend borra
///   el temporal en curso, se vacían las colas sin ejecutarlas y se confirma
///   el diario como `cancelada`. Lo ya terminado se queda.
#[derive(Debug, Clone)]
pub struct Mando {
    pub(crate) interno: Arc<EstadoMando>,
}

/// Estado compartido entre el mando y los hilos del motor: un `Mutex` con la
/// pausa y las decisiones, una `Condvar` para despertar a los que esperan y un
/// `AtomicBool` de cancelación que se lee sin cerrojo en cada trozo.
#[derive(Debug, Default)]
pub(crate) struct EstadoMando {
    estado: Mutex<Interno>,
    despertar: Condvar,
    cancelado: AtomicBool,
    terminada: AtomicBool,
}

#[derive(Debug, Default)]
struct Interno {
    pausada: bool,
    sin_espacio: bool,
    /// Esperando el cerrojo de un disco que usa otra tarea (fase2 §3.5).
    en_cola: bool,
    /// El disco que se espera en `en_cola`, si se sabe (Fase 3).
    disco_en_cola: Option<copyza_io::DiscoFisico>,
    decisiones: Vec<(IdConflicto, Decision, bool)>,
    /// Cambios de estado aún sin emitir, en orden. El coordinador los vacía
    /// con [`EstadoMando::tomar_transiciones`]: así ninguno se pierde aunque
    /// dos ocurran entre dos de sus vueltas (p. ej. `reanudar` y el siguiente
    /// ENOSPC en menos de un milisegundo).
    transiciones: Vec<EstadoTarea>,
}

impl Interno {
    fn estado(&self, cancelado: bool) -> EstadoTarea {
        if cancelado {
            EstadoTarea::Cancelando
        } else if self.sin_espacio {
            EstadoTarea::SinEspacio
        } else if self.pausada {
            EstadoTarea::Pausada
        } else if self.en_cola {
            EstadoTarea::EnCola
        } else {
            EstadoTarea::EnCurso
        }
    }

    /// Aplica `cambio` y apunta la transición si el estado cambió.
    fn cambiar(&mut self, cancelado: bool, cambio: impl FnOnce(&mut Self)) {
        let antes = self.estado(cancelado);
        cambio(self);
        let despues = self.estado(cancelado);
        if antes != despues {
            self.transiciones.push(despues);
        }
    }
}

impl Mando {
    pub(crate) fn nuevo() -> Self {
        Self {
            interno: Arc::new(EstadoMando::default()),
        }
    }

    fn comprobar_viva(&self) -> Result<(), ErrorMotor> {
        if self.interno.terminada.load(Ordering::Acquire) {
            Err(ErrorMotor::TareaTerminada)
        } else {
            Ok(())
        }
    }

    /// Pausa la tarea. Idempotente.
    pub fn pausar(&self) -> Result<(), ErrorMotor> {
        self.comprobar_viva()?;
        let cancelado = self.interno.cancelado();
        bloquear(&self.interno.estado).cambiar(cancelado, |e| e.pausada = true);
        Ok(())
    }

    /// Reanuda una tarea pausada (también la pausada por falta de espacio,
    /// que vuelve a comprobar el espacio libre). Idempotente.
    pub fn reanudar(&self) -> Result<(), ErrorMotor> {
        self.comprobar_viva()?;
        let cancelado = self.interno.cancelado();
        bloquear(&self.interno.estado).cambiar(cancelado, |e| {
            e.pausada = false;
            e.sin_espacio = false;
        });
        self.interno.despertar.notify_all();
        Ok(())
    }

    /// Cancela la tarea. Idempotente.
    pub fn cancelar(&self) -> Result<(), ErrorMotor> {
        self.comprobar_viva()?;
        self.interno.cancelar();
        Ok(())
    }

    /// Responde a un conflicto pendiente. Con `para_todos`, la decisión se
    /// aplica a los pendientes y a los que vengan, y se guarda en el diario.
    pub fn decidir(
        &self,
        id: IdConflicto,
        decision: Decision,
        para_todos: bool,
    ) -> Result<(), ErrorMotor> {
        self.comprobar_viva()?;
        bloquear(&self.interno.estado)
            .decisiones
            .push((id, decision, para_todos));
        self.interno.despertar.notify_all();
        Ok(())
    }
}

impl EstadoMando {
    pub(crate) fn cancelar(&self) {
        // Con el cerrojo tomado: nadie se queda dormido entre comprobar la
        // cancelación y esperar en la `Condvar`, y la transición queda en
        // orden con las demás.
        let mut e = bloquear(&self.estado);
        if !self.cancelado.swap(true, Ordering::AcqRel) {
            e.transiciones.push(EstadoTarea::Cancelando);
        }
        drop(e);
        self.despertar.notify_all();
    }

    pub(crate) fn cancelado(&self) -> bool {
        self.cancelado.load(Ordering::Acquire)
    }

    pub(crate) fn marcar_terminada(&self) {
        self.terminada.store(true, Ordering::Release);
    }

    /// Bloquea mientras la tarea esté pausada (por el usuario o por falta de
    /// espacio). Devuelve `false` si la tarea está cancelada.
    pub(crate) fn esperar_si_pausa(&self) -> bool {
        let mut e = bloquear(&self.estado);
        while (e.pausada || e.sin_espacio) && !self.cancelado() {
            e = match self.despertar.wait_timeout(e, Duration::from_millis(100)) {
                Ok((g, _)) => g,
                Err(p) => p.into_inner().0,
            };
        }
        !self.cancelado()
    }

    /// Como [`Self::esperar_si_pausa`], pero solo para la pausa del usuario:
    /// verificar y renombrar no ocupan espacio, así que los verificadores
    /// siguen con el disco lleno (y sus temporales desaparecen antes).
    pub(crate) fn esperar_si_pausa_usuario(&self) -> bool {
        let mut e = bloquear(&self.estado);
        while e.pausada && !self.cancelado() {
            e = match self.despertar.wait_timeout(e, Duration::from_millis(100)) {
                Ok((g, _)) => g,
                Err(p) => p.into_inner().0,
            };
        }
        !self.cancelado()
    }

    /// Para quien escribe datos (el observador de la copia): `false` si hay
    /// que abandonar lo que se escribe (cancelada o sin espacio); si está en
    /// pausa del usuario, espera. Todo con el cerrojo tomado: si la tarea
    /// pasa a `sin_espacio` mientras espera, deja de esperar y abandona, en
    /// vez de quedarse dormido con el temporal abierto hasta `reanudar`.
    pub(crate) fn seguir_escribiendo(&self) -> bool {
        let mut e = bloquear(&self.estado);
        loop {
            if self.cancelado() || e.sin_espacio {
                return false;
            }
            if !e.pausada {
                return true;
            }
            e = match self.despertar.wait_timeout(e, Duration::from_millis(100)) {
                Ok((g, _)) => g,
                Err(p) => p.into_inner().0,
            };
        }
    }

    /// Pasa a `sin_espacio`. Devuelve `true` si no lo estaba ya.
    pub(crate) fn marcar_sin_espacio(&self) -> bool {
        let cancelado = self.cancelado();
        let mut e = bloquear(&self.estado);
        let nuevo = !e.sin_espacio;
        e.cambiar(cancelado, |e| e.sin_espacio = true);
        drop(e);
        // Quien espera en una pausa con un temporal abierto lo abandona ya.
        self.despertar.notify_all();
        nuevo
    }

    /// Entra en la cola de un disco (`true`) o sale de ella (`false`): el
    /// estado pasa a `en_cola` o vuelve al que toque.
    pub(crate) fn marcar_en_cola(&self, en_cola: bool, disco: Option<copyza_io::DiscoFisico>) {
        let cancelado = self.cancelado();
        bloquear(&self.estado).cambiar(cancelado, |e| {
            e.en_cola = en_cola;
            e.disco_en_cola = disco;
        });
    }

    /// El disco que se espera en `en_cola`.
    pub(crate) fn disco_en_cola(&self) -> Option<copyza_io::DiscoFisico> {
        bloquear(&self.estado).disco_en_cola.clone()
    }

    /// Espera hasta `tiempo` o hasta que algo despierte a los que esperan
    /// (cancelar, reanudar). Para la espera de la cola de discos.
    pub(crate) fn dormir(&self, tiempo: Duration) {
        let e = bloquear(&self.estado);
        if !self.cancelado() {
            let _ = self.despertar.wait_timeout(e, tiempo);
        }
    }

    /// Cambios de estado ocurridos desde la última llamada, en orden.
    pub(crate) fn tomar_transiciones(&self) -> Vec<EstadoTarea> {
        std::mem::take(&mut bloquear(&self.estado).transiciones)
    }

    pub(crate) fn tomar_decisiones(&self) -> Vec<(IdConflicto, Decision, bool)> {
        std::mem::take(&mut bloquear(&self.estado).decisiones)
    }

    /// Estado que piden el mando y el motor ahora mismo (sin contar
    /// `esperando_decisiones`, que lo decide el planificador).
    pub(crate) fn estado(&self) -> EstadoTarea {
        let cancelado = self.cancelado();
        bloquear(&self.estado).estado(cancelado)
    }
}
