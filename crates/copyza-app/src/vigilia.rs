// SPDX-License-Identifier: GPL-3.0-or-later

//! Vigilia: el equipo no se suspende solo mientras alguna tarea copia o
//! verifica (fase3 §7.G).
//!
//! - **Cuándo**: [`hace_falta`], pura. En pausa, en cola, sin espacio o
//!   esperando decisiones no se impide nada: puede durar horas.
//! - **Cómo**: [`Vigilia`], sobre `keepawake`: logind en Linux, una
//!   `IOPMAssertion` en macOS y `SetThreadExecutionState` en Windows. Nunca se
//!   pide que la pantalla siga encendida.
//!
//! La llamada al sistema va en un hilo propio: en Linux espera a D-Bus y en
//! Windows el estado es **del hilo que lo pide**, así que tomarla y soltarla
//! tiene que hacerlo el mismo y ese hilo tiene que seguir vivo.

use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use copyza_core::EstadoTarea;
use copyza_vista::Instantanea;

/// `true` si alguna tarea está copiando o verificando ahora mismo.
pub fn hace_falta(inst: &Instantanea) -> bool {
    inst.tareas
        .iter()
        .any(|t| !t.terminada() && t.estado == EstadoTarea::EnCurso)
}

type Trabajo<E> = Box<dyn FnOnce(&mut E) + Send>;

/// La cola del hilo y el aviso de que acabó.
type Marcha<E> = (Sender<Trabajo<E>>, Receiver<()>);

/// Un hilo con una cola de trabajos y un estado que nunca sale de él. No
/// arranca hasta el primer trabajo.
pub(crate) struct HiloPropio<E> {
    nombre: &'static str,
    marcha: Mutex<Option<Marcha<E>>>,
}

impl<E: Default + 'static> HiloPropio<E> {
    pub(crate) fn nuevo(nombre: &'static str) -> Self {
        Self {
            nombre,
            marcha: Mutex::new(None),
        }
    }

    /// Encarga un trabajo sin esperar a que se haga.
    pub(crate) fn encargar(
        &self,
        trabajo: impl FnOnce(&mut E) + Send + 'static,
    ) -> std::io::Result<()> {
        let mut marcha = self.marcha.lock().unwrap_or_else(PoisonError::into_inner);
        if marcha.is_none() {
            let (tx, rx) = channel::<Trabajo<E>>();
            let (fin_tx, fin_rx) = channel::<()>();
            std::thread::Builder::new()
                .name(self.nombre.to_owned())
                .spawn(move || {
                    let mut estado = E::default();
                    for t in rx {
                        // Un pánico de una biblioteca del sistema no puede
                        // dejar sin hacer los trabajos siguientes.
                        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            t(&mut estado);
                        }));
                    }
                    drop(estado);
                    let _ = fin_tx.send(());
                })?;
            *marcha = Some((tx, fin_rx));
        }
        if let Some((tx, _)) = &*marcha {
            // Solo falla si el hilo murió: no hay a quién encargárselo.
            let _ = tx.send(Box::new(trabajo));
        }
        Ok(())
    }

    /// Cierra la cola y espera, como mucho `plazo`, a que acabe lo encargado.
    /// `false` si no dio tiempo (el hilo sigue solo hasta que salga el
    /// proceso).
    pub(crate) fn terminar(&self, plazo: Duration) -> bool {
        let marcha = self
            .marcha
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        match marcha {
            Some((tx, fin)) => {
                drop(tx);
                fin.recv_timeout(plazo).is_ok()
            }
            None => true,
        }
    }
}

/// La vigilia de verdad. Se suelta con [`Vigilia::soltar`], con
/// [`Vigilia::terminar`] o al soltar el valor (y, si el proceso muere, la
/// suelta el sistema).
pub struct Vigilia {
    hilo: HiloPropio<Option<keepawake::KeepAwake>>,
}

impl std::fmt::Debug for Vigilia {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Vigilia").finish_non_exhaustive()
    }
}

impl Default for Vigilia {
    fn default() -> Self {
        Self::nueva()
    }
}

impl Vigilia {
    /// Sin tomar.
    pub fn nueva() -> Self {
        Self {
            hilo: HiloPropio::nuevo("copyza-vigilia"),
        }
    }

    /// Impide la suspensión. No espera al sistema: si este se niega, se dice
    /// por la salida de errores y la copia sigue igual.
    pub fn tomar(&self, motivo: &str) -> std::io::Result<()> {
        let motivo = motivo.to_owned();
        self.hilo.encargar(move |v| {
            if v.is_some() {
                return;
            }
            match pedir(&motivo) {
                Ok(k) => *v = Some(k),
                Err(e) => eprintln!("copyza-app: no se pudo impedir la suspensión: {e}"),
            }
        })
    }

    /// Vuelve a permitir la suspensión.
    pub fn soltar(&self) {
        let _ = self.hilo.encargar(|v| *v = None);
    }

    /// Suelta la vigilia y termina su hilo. `false` si el sistema no contestó
    /// en `plazo`.
    pub fn terminar(&self, plazo: Duration) -> bool {
        self.hilo.terminar(plazo)
    }
}

fn pedir(motivo: &str) -> keepawake::Result<keepawake::KeepAwake> {
    let mut b = keepawake::Builder::default();
    b.display(false)
        .idle(true)
        .reason(motivo)
        .app_name("Copyza")
        .app_reverse_domain("io.github.pep3m.copyza");
    // En Linux y macOS se impide también la suspensión pedida (un gestor de
    // inactividad que llama a `systemctl suspend`, por ejemplo). En Windows,
    // `sleep` sería el modo de ausencia, que no es lo que se quiere.
    if !cfg!(windows) {
        match b.clone().sleep(true).create() {
            Ok(k) => return Ok(k),
            // Sin permiso para lo segundo, al menos lo primero.
            Err(e) => eprintln!("copyza-app: solo se impide la suspensión por inactividad: {e}"),
        }
    }
    b.create()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[test]
    fn el_hilo_hace_los_trabajos_en_orden_y_sobrevive_a_un_panico() {
        let h = HiloPropio::<Vec<u32>>::nuevo("prueba");
        let suma = Arc::new(AtomicU32::new(0));
        h.encargar(|v| v.push(1)).expect("hilo");
        h.encargar(|_| std::panic::resume_unwind(Box::new("adrede")))
            .expect("hilo");
        let s = suma.clone();
        h.encargar(move |v| {
            v.push(2);
            s.store(v.iter().sum(), Ordering::SeqCst);
        })
        .expect("hilo");
        assert!(h.terminar(Duration::from_secs(30)));
        assert_eq!(suma.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn terminar_sin_haber_empezado_no_espera() {
        assert!(HiloPropio::<()>::nuevo("prueba").terminar(Duration::ZERO));
    }
}
