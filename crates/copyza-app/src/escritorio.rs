// SPDX-License-Identifier: GPL-3.0-or-later

//! Servicios del sistema detrás de un trait (fase3 §5.1, capa 3): notificar,
//! impedir la suspensión, expulsar, suspender, apagar, bandeja y diálogos.
//!
//! Los tests usan [`EscritorioFalso`], que solo apunta las llamadas. La
//! implementación real (paquetes G y H) compila en los tres sistemas pero
//! **ningún test la llama**: su constructor exige un [`Permiso`], y un
//! `Permiso` solo lo crea [`crate::ejecutar`], el `main` del binario. Así ni un
//! test mal escrito puede apagar el runner o la máquina del usuario.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Prueba de que quien construye el escritorio real es el binario, no un test.
///
/// No se puede construir fuera de este crate y no es `Clone`: el `main` crea
/// uno y se lo pasa al escritorio real.
#[derive(Debug)]
pub struct Permiso {
    _privado: (),
}

impl Permiso {
    /// Solo lo llama [`crate::ejecutar`].
    pub(crate) fn conceder() -> Self {
        Self { _privado: () }
    }
}

/// Error de un servicio del sistema, con un texto para el usuario.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorEscritorio {
    /// El sistema no ofrece el servicio (sin bandeja, sin D-Bus…).
    NoDisponible(String),
    /// El sistema se negó («dispositivo ocupado»…).
    Rechazado(String),
}

impl fmt::Display for ErrorEscritorio {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoDisponible(m) => write!(f, "no disponible: {m}"),
            Self::Rechazado(m) => write!(f, "rechazado: {m}"),
        }
    }
}

impl std::error::Error for ErrorEscritorio {}

/// Una notificación del sistema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notificacion {
    /// Título («Copia terminada»).
    pub titulo: String,
    /// Cuerpo («1 234 ficheros, 12,4 GB, verificados»).
    pub cuerpo: String,
}

/// Lo que enseña el icono de la bandeja.
#[derive(Debug, Clone, PartialEq)]
pub struct EstadoBandeja {
    /// Descripción emergente («Copyza · 42 %, quedan unos 3 min»).
    pub descripcion: String,
    /// Icono según el estado.
    pub icono: IconoBandeja,
}

/// Icono de la bandeja.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconoBandeja {
    /// Sin copias.
    Reposo,
    /// Copiando o verificando.
    Copiando,
    /// Alguna tarea espera decisiones del usuario.
    EsperandoDecisiones,
    /// Alguna tarea terminó con errores.
    Error,
}

/// Qué pide un diálogo de elegir rutas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dialogo {
    /// Uno o varios ficheros (orígenes).
    Ficheros,
    /// Una o varias carpetas (orígenes).
    Carpetas,
    /// Una carpeta de destino.
    Destino,
}

/// Respuesta de un diálogo: las rutas elegidas, o `None` si se canceló. Se
/// llama desde otro hilo; quien la recibe vuelve al de la interfaz con
/// `upgrade_in_event_loop`.
pub type RespuestaDialogo = Box<dyn FnOnce(Option<Vec<PathBuf>>) + Send>;

/// Servicios del sistema que usa la interfaz.
///
/// Ningún método bloquea el hilo de la interfaz más de unos milisegundos: lo
/// lento (expulsar, diálogos) va a otro hilo o es asíncrono.
pub trait Escritorio: Send + Sync {
    /// Enseña una notificación. Si el sistema no tiene, no hace nada.
    fn notificar(&self, notificacion: &Notificacion);

    /// Impide que el equipo se suspenda mientras haya copias en marcha.
    /// Llamarlo con la vigilia ya tomada no hace nada.
    fn impedir_suspension(&self, motivo: &str) -> Result<(), ErrorEscritorio>;

    /// Suelta la vigilia (sin efecto si no estaba tomada).
    fn permitir_suspension(&self);

    /// Expulsa el disco extraíble que contiene `ruta`.
    fn expulsar(&self, ruta: &Path) -> Result<(), ErrorEscritorio>;

    /// Suspende el equipo.
    fn suspender(&self) -> Result<(), ErrorEscritorio>;

    /// Apaga el equipo.
    fn apagar(&self) -> Result<(), ErrorEscritorio>;

    /// Actualiza el icono y la descripción de la bandeja.
    fn bandeja(&self, estado: &EstadoBandeja);

    /// `true` si hay bandeja del sistema (en GNOME sin extensión no la hay).
    fn hay_bandeja(&self) -> bool;

    /// Abre un diálogo de elegir rutas sin bloquear y llama a `respuesta` al
    /// cerrarse.
    fn elegir(&self, dialogo: Dialogo, respuesta: RespuestaDialogo);
}

/// Una llamada apuntada por [`EscritorioFalso`].
#[derive(Debug, Clone, PartialEq)]
pub enum Llamada {
    /// [`Escritorio::notificar`].
    Notificar(Notificacion),
    /// [`Escritorio::impedir_suspension`].
    ImpedirSuspension(String),
    /// [`Escritorio::permitir_suspension`].
    PermitirSuspension,
    /// [`Escritorio::expulsar`].
    Expulsar(PathBuf),
    /// [`Escritorio::suspender`].
    Suspender,
    /// [`Escritorio::apagar`].
    Apagar,
    /// [`Escritorio::bandeja`].
    Bandeja(EstadoBandeja),
    /// [`Escritorio::elegir`].
    Elegir(Dialogo),
}

/// Escritorio de mentira para los tests: apunta cada llamada y no toca el
/// sistema. Las respuestas se configuran antes de usarlo.
#[derive(Default)]
pub struct EscritorioFalso {
    llamadas: Mutex<Vec<Llamada>>,
    /// Si es `Some`, `expulsar` devuelve este error.
    error_expulsar: Mutex<Option<ErrorEscritorio>>,
    /// Lo que devuelve cada diálogo (`None` = cancelado).
    respuesta_dialogo: Mutex<Option<Vec<PathBuf>>>,
    /// `false` simula un sistema sin bandeja.
    sin_bandeja: bool,
}

/// Toma un `Mutex` aunque otro hilo de test haya entrado en pánico con él
/// tomado: lo apuntado sigue valiendo y así un fallo no arrastra a otro.
fn tomar<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl EscritorioFalso {
    /// Escritorio falso con bandeja y sin errores.
    pub fn nuevo() -> Self {
        Self::default()
    }

    /// Simula un sistema sin bandeja.
    pub fn sin_bandeja() -> Self {
        Self {
            sin_bandeja: true,
            ..Self::default()
        }
    }

    /// Hace que `expulsar` falle con `error`.
    pub fn con_error_al_expulsar(self, error: ErrorEscritorio) -> Self {
        *tomar(&self.error_expulsar) = Some(error);
        self
    }

    /// Fija lo que devuelven los diálogos.
    pub fn con_respuesta_dialogo(self, rutas: Option<Vec<PathBuf>>) -> Self {
        *tomar(&self.respuesta_dialogo) = rutas;
        self
    }

    /// Las llamadas apuntadas hasta ahora, en orden.
    pub fn llamadas(&self) -> Vec<Llamada> {
        tomar(&self.llamadas).clone()
    }

    fn apuntar(&self, llamada: Llamada) {
        tomar(&self.llamadas).push(llamada);
    }
}

impl Escritorio for EscritorioFalso {
    fn notificar(&self, notificacion: &Notificacion) {
        self.apuntar(Llamada::Notificar(notificacion.clone()));
    }

    fn impedir_suspension(&self, motivo: &str) -> Result<(), ErrorEscritorio> {
        self.apuntar(Llamada::ImpedirSuspension(motivo.to_owned()));
        Ok(())
    }

    fn permitir_suspension(&self) {
        self.apuntar(Llamada::PermitirSuspension);
    }

    fn expulsar(&self, ruta: &Path) -> Result<(), ErrorEscritorio> {
        self.apuntar(Llamada::Expulsar(ruta.to_owned()));
        match tomar(&self.error_expulsar).clone() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    fn suspender(&self) -> Result<(), ErrorEscritorio> {
        self.apuntar(Llamada::Suspender);
        Ok(())
    }

    fn apagar(&self) -> Result<(), ErrorEscritorio> {
        self.apuntar(Llamada::Apagar);
        Ok(())
    }

    fn bandeja(&self, estado: &EstadoBandeja) {
        self.apuntar(Llamada::Bandeja(estado.clone()));
    }

    fn hay_bandeja(&self) -> bool {
        !self.sin_bandeja
    }

    fn elegir(&self, dialogo: Dialogo, respuesta: RespuestaDialogo) {
        self.apuntar(Llamada::Elegir(dialogo));
        let rutas = tomar(&self.respuesta_dialogo).clone();
        respuesta(rutas);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn el_falso_apunta_las_llamadas_en_orden() {
        let e = EscritorioFalso::nuevo()
            .con_error_al_expulsar(ErrorEscritorio::Rechazado("ocupado".into()));
        assert_eq!(e.impedir_suspension("copiando"), Ok(()));
        assert!(e.expulsar(Path::new("/media/usb")).is_err());
        e.permitir_suspension();
        assert_eq!(
            e.llamadas(),
            vec![
                Llamada::ImpedirSuspension("copiando".into()),
                Llamada::Expulsar(PathBuf::from("/media/usb")),
                Llamada::PermitirSuspension,
            ]
        );
    }

    #[test]
    fn el_dialogo_falso_responde_lo_configurado() {
        let e = EscritorioFalso::nuevo().con_respuesta_dialogo(Some(vec!["/tmp/a".into()]));
        let recibido = std::sync::Arc::new(Mutex::new(None));
        let r = recibido.clone();
        e.elegir(
            Dialogo::Ficheros,
            Box::new(move |rutas| *tomar(&r) = Some(rutas)),
        );
        assert_eq!(*tomar(&recibido), Some(Some(vec![PathBuf::from("/tmp/a")])));
        assert!(e.hay_bandeja());
        assert!(!EscritorioFalso::sin_bandeja().hay_bandeja());
    }
}
