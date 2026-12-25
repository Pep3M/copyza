// SPDX-License-Identifier: GPL-3.0-or-later

//! Copias programadas (Fase 8, `docs/diseno/fase8.md` §7).
//!
//! Copyza no tiene demonio propio: una copia programada es una
//! [`TareaProgramada`] guardada en `programadas.json` (en la carpeta de
//! configuración) y registrada en el programador del sistema, que a su hora
//! lanza `copyza programar ejecutar ID` sin ventana:
//!
//! - Linux: un temporizador de systemd del usuario (`systemctl --user`) o,
//!   si no hay systemd de usuario, una línea en el `crontab` del usuario.
//! - macOS: un LaunchAgent (`~/Library/LaunchAgents`, `launchctl`).
//! - Windows: una tarea del Programador de tareas (`schtasks /XML`) del
//!   usuario, sin administrador.
//!
//! Todo lo que toca el sistema pasa por [`Ordenes`] (las órdenes que se
//! lanzan) y por [`EntornoProgramador`] (las carpetas): los tests usan unas
//! falsas y carpetas temporales, así que nunca registran nada de verdad.
//!
//! - [`horario`]: cuándo se ejecuta y cómo se escribe para cada programador.
//! - [`almacen`]: las tareas guardadas (JSON con temporal y renombrado, con
//!   cerrojo entre procesos).
//! - [`sistema`]: registrar y quitar en el programador del sistema.

pub mod almacen;
pub mod horario;
pub mod sistema;

use serde::{Deserialize, Serialize};

pub use almacen::{Almacen, carpeta_configuracion};
pub use horario::{Dia, Horario};
pub use sistema::{
    EntornoProgramador, Ordenes, OrdenesReales, Plataforma, Registro, SalidaOrden, quitar,
    registrar,
};

/// Errores de las copias programadas.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// Error de E/S con una ruta.
    #[error("{ruta}: {fuente}")]
    Io {
        /// Ruta implicada.
        ruta: String,
        /// Error del sistema.
        #[source]
        fuente: std::io::Error,
    },
    /// El fichero de tareas no se entiende.
    #[error("el fichero de copias programadas «{ruta}» no es válido: {motivo}")]
    Formato {
        /// Ruta del fichero.
        ruta: String,
        /// Qué falla.
        motivo: String,
    },
    /// El fichero es de un Copyza más nuevo: no se toca.
    #[error(
        "el fichero de copias programadas es de una versión más nueva de Copyza ({0}); no se toca"
    )]
    Incompatible(u32),
    /// No hay ninguna tarea con ese identificador.
    #[error("no hay ninguna copia programada «{0}» (mira «copyza programar lista»)")]
    NoExiste(String),
    /// El principio del identificador vale para varias.
    #[error("«{0}» coincide con varias copias programadas: escribe más letras del identificador")]
    Ambiguo(String),
    /// Un valor no válido (horario, ruta…).
    #[error("{0}")]
    Valor(String),
    /// El programador del sistema rechazó la orden.
    #[error("el programador del sistema falló ({orden}): {detalle}")]
    Programador {
        /// La orden que falló (sin argumentos sensibles: no los hay).
        orden: String,
        /// Lo que dijo.
        detalle: String,
    },
}

impl Error {
    pub(crate) fn io(ruta: &std::path::Path, fuente: std::io::Error) -> Self {
        Self::Io {
            ruta: ruta.display().to_string(),
            fuente,
        }
    }
}

/// Versión del formato de `programadas.json`.
pub const VERSION_PROGRAMADAS: u32 = 1;

/// Una copia programada.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TareaProgramada {
    /// Identificador: 8 cifras hexadecimales.
    pub id: String,
    /// Nombre para mostrar (por defecto, el del origen y el destino).
    pub nombre: String,
    /// Cuándo se ejecuta.
    pub horario: Horario,
    /// Qué hace.
    pub trabajo: Trabajo,
    /// Cuándo se creó, en ms desde 1970 (UTC).
    pub creada_ms: i64,
    /// En qué programador del sistema está registrada.
    #[serde(default)]
    pub registro: Registro,
    /// Si, al crearla, el destino estaba en otro volumen que la raíz del
    /// sistema (`/`). Si en una ejecución está en la raíz, el disco no está
    /// montado (queda la carpeta vacía del punto de montaje) y no se copia:
    /// se llenaría el disco del sistema. Solo en Unix.
    #[serde(default)]
    pub destino_fuera_de_la_raiz: bool,
    /// La última ejecución, si la hubo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ultima: Option<Ejecucion>,
}

/// Lo que hace una copia programada.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "tipo", rename_all = "snake_case")]
pub enum Trabajo {
    /// `copyza cp OPCIONES ORIGENES… DESTINO`.
    Copia {
        /// Orígenes (rutas absolutas).
        origenes: Vec<String>,
        /// Destino (ruta absoluta, `s3://…` o remoto).
        destino: String,
        /// Opciones de `copyza cp`, tal cual (ya comprobadas al crearla).
        #[serde(default)]
        opciones: Vec<String>,
    },
    /// `copyza espejo --aplicar ORIGEN DESTINO`, con las protecciones de
    /// [`Borrados`].
    Espejo {
        /// Origen (ruta absoluta).
        origen: String,
        /// Destino (ruta absoluta).
        destino: String,
        /// Comparar el contenido (no solo tamaño y fecha).
        #[serde(default)]
        comparar: bool,
        /// Si puede borrar (mover a la cuarentena) lo que sobra.
        borrados: Borrados,
    },
}

impl Trabajo {
    /// El destino, para comprobar antes de cada ejecución que está montado.
    pub fn destino(&self) -> &str {
        match self {
            Self::Copia { destino, .. } | Self::Espejo { destino, .. } => destino,
        }
    }

    /// Texto corto: «copia A → B» o «espejo A → B».
    pub fn texto(&self) -> String {
        match self {
            Self::Copia {
                origenes, destino, ..
            } => {
                let o = match origenes.as_slice() {
                    [uno] => uno.clone(),
                    v => format!("{} orígenes", v.len()),
                };
                format!("copia {o} → {destino}")
            }
            Self::Espejo {
                origen,
                destino,
                borrados,
                ..
            } => format!(
                "espejo {origen} → {destino} ({})",
                match borrados {
                    Borrados::No => "sin borrar",
                    Borrados::Confirmados { .. } => "con borrados confirmados",
                }
            ),
        }
    }
}

/// Qué puede borrar un espejo programado. Un espejo programado no puede
/// preguntar, así que lo decide quien lo crea, viendo la lista de borrados
/// de ese momento, y cada ejecución mantiene las protecciones del espejo:
/// con el origen vacío o inexistente no se hace nada, y si se borraría más
/// del 50 % del destino tampoco (no hay opción para saltarlo).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "modo", rename_all = "snake_case")]
pub enum Borrados {
    /// Copia y actualiza, pero nunca borra (como `--sin-borrar`). Por
    /// defecto.
    No,
    /// Se creó con la confirmación explícita de borrados
    /// (`--confirmar-borrados`) tras ver la lista.
    Confirmados {
        /// Cuándo se confirmó (ms desde 1970).
        confirmados_ms: i64,
        /// Cuántas entradas se iban a borrar al confirmarlo.
        vistos: u64,
        /// Huella de esa lista (la de `PlanEspejo::huella_borrados`).
        huella: String,
    },
}

/// Resultado de una ejecución.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResultadoProgramada {
    /// Todo bien.
    Completada,
    /// Bien, con avisos (p. ej. borrados que no se hicieron).
    ConAvisos,
    /// Algún fichero falló.
    ConErrores,
    /// No se hizo nada a propósito (destino desmontado, origen vacío,
    /// borrado masivo…).
    NoEjecutada,
    /// No pudo empezar.
    Fallida,
    /// Cancelada.
    Cancelada,
}

/// La última ejecución de una tarea.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ejecucion {
    /// Inicio, en ms desde 1970.
    pub inicio_ms: i64,
    /// Fin, en ms desde 1970.
    pub fin_ms: i64,
    /// Cómo acabó.
    pub resultado: ResultadoProgramada,
    /// Código de salida de la orden.
    pub codigo: u8,
    /// Una frase para la lista y la notificación.
    pub resumen: String,
}

/// Milisegundos desde 1970.
pub fn ahora_ms() -> i64 {
    match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_millis()).unwrap_or(i64::MAX),
        Err(_) => 0,
    }
}

/// Identificador nuevo: 8 cifras hexadecimales al azar (de la semilla
/// aleatoria de `RandomState`, sin dependencias), distinto de los de
/// `existentes`.
pub fn id_nuevo(existentes: &[TareaProgramada]) -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut n = 0u64;
    loop {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_i64(ahora_ms());
        h.write_u32(std::process::id());
        h.write_u64(n);
        let id = format!("{:08x}", h.finish() & 0xFFFF_FFFF);
        if !existentes.iter().any(|t| t.id == id) {
            return id;
        }
        n += 1;
    }
}

/// Busca una tarea por su identificador o su principio (sin distinguir
/// mayúsculas).
pub fn buscar<'a>(tareas: &'a [TareaProgramada], id: &str) -> Result<&'a TareaProgramada, Error> {
    let buscado = id.to_lowercase();
    if let Some(t) = tareas.iter().find(|t| t.id == buscado) {
        return Ok(t);
    }
    let mut v = tareas.iter().filter(|t| t.id.starts_with(&buscado));
    match (v.next(), v.next()) {
        _ if buscado.is_empty() => Err(Error::NoExiste(id.to_owned())),
        (Some(t), None) => Ok(t),
        (None, _) => Err(Error::NoExiste(id.to_owned())),
        (Some(_), Some(_)) => Err(Error::Ambiguo(id.to_owned())),
    }
}

/// Lo que hace una ejecución de un espejo programado con su plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecisionEspejo {
    /// No se hace nada: ni copias ni borrados. Lleva el motivo.
    NoEjecutar(String),
    /// Se aplica: copias y actualizaciones, y borrados solo si `borrar`.
    Aplicar {
        /// Si se mueven a la cuarentena las entradas que sobran.
        borrar: bool,
        /// Aviso para el resumen (borrados que no se hicieron).
        aviso: Option<String>,
    },
}

/// Decide qué hace un espejo programado con el plan de esta ejecución
/// (`a_borrar` entradas que sobran en el destino; `masivo`, más del 50 %).
///
/// - Un plan masivo no se aplica **en nada**, tampoco las copias: suele ser
///   el origen equivocado o a medio montar, y las actualizaciones
///   sustituirían ficheros buenos del destino.
/// - Sin la confirmación explícita de borrados al crearla, no se borra
///   nunca; lo que sobra se cuenta en el aviso.
pub fn decidir_espejo(borrados: &Borrados, a_borrar: u64, masivo: bool) -> DecisionEspejo {
    if masivo {
        return DecisionEspejo::NoEjecutar(format!(
            "se borraría más del 50 % del destino ({a_borrar} entradas): no se ha hecho nada. \
             ¿Está bien montado el origen? Revísalo con «copyza espejo»"
        ));
    }
    match borrados {
        Borrados::Confirmados { .. } => DecisionEspejo::Aplicar {
            borrar: a_borrar > 0,
            aviso: None,
        },
        Borrados::No => DecisionEspejo::Aplicar {
            borrar: false,
            aviso: (a_borrar > 0).then(|| {
                format!(
                    "{a_borrar} {} del destino no {} en el origen y no se {} (la tarea no borra)",
                    if a_borrar == 1 { "entrada" } else { "entradas" },
                    if a_borrar == 1 { "está" } else { "están" },
                    if a_borrar == 1 {
                        "ha movido"
                    } else {
                        "han movido"
                    },
                )
            }),
        },
    }
}

#[cfg(test)]
mod tests_decision {
    use super::*;

    #[test]
    fn espejo_programado_nunca_borra_sin_confirmacion_ni_en_masa() {
        let confirmados = Borrados::Confirmados {
            confirmados_ms: 1,
            vistos: 3,
            huella: "x".to_owned(),
        };
        // Masivo: nada, ni con confirmación.
        for b in [&Borrados::No, &confirmados] {
            assert!(matches!(
                decidir_espejo(b, 10, true),
                DecisionEspejo::NoEjecutar(_)
            ));
        }
        assert_eq!(
            decidir_espejo(&confirmados, 2, false),
            DecisionEspejo::Aplicar {
                borrar: true,
                aviso: None
            }
        );
        assert!(matches!(
            decidir_espejo(&Borrados::No, 2, false),
            DecisionEspejo::Aplicar {
                borrar: false,
                aviso: Some(_)
            }
        ));
        assert_eq!(
            decidir_espejo(&Borrados::No, 0, false),
            DecisionEspejo::Aplicar {
                borrar: false,
                aviso: None
            }
        );
    }
}
