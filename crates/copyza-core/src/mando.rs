// SPDX-License-Identifier: GPL-3.0-or-later

use crate::{Decision, ErrorMotor, IdConflicto};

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
    _privado: (),
}

impl Mando {
    /// Pausa la tarea. Idempotente.
    pub fn pausar(&self) -> Result<(), ErrorMotor> {
        Err(ErrorMotor::NoImplementado("Mando::pausar"))
    }

    /// Reanuda una tarea pausada (también la pausada por falta de espacio,
    /// que vuelve a comprobar el espacio libre). Idempotente.
    pub fn reanudar(&self) -> Result<(), ErrorMotor> {
        Err(ErrorMotor::NoImplementado("Mando::reanudar"))
    }

    /// Cancela la tarea. Idempotente.
    pub fn cancelar(&self) -> Result<(), ErrorMotor> {
        Err(ErrorMotor::NoImplementado("Mando::cancelar"))
    }

    /// Responde a un conflicto pendiente. Con `para_todos`, la decisión se
    /// aplica a los pendientes y a los que vengan, y se guarda en el diario.
    pub fn decidir(
        &self,
        id: IdConflicto,
        decision: Decision,
        para_todos: bool,
    ) -> Result<(), ErrorMotor> {
        let _ = (id, decision, para_todos);
        Err(ErrorMotor::NoImplementado("Mando::decidir"))
    }
}
