// SPDX-License-Identifier: GPL-3.0-or-later

//! Registro completo de una copia (§2.6 de `docs/diseno/fase3-rediseno.md`).
//!
//! Lo que el historial guarda de cada copia además del [`Informe`]: las
//! decisiones de conflictos, la línea de tiempo, la velocidad de toda la
//! copia, los tramos de lo que la frenó y el pico de velocidad.
//!
//! **Quién lo recoge.** El [`Recolector`] vive en el emisor de eventos de la
//! tarea y ve pasar cada evento (el emisor lo llama con el cerrojo de `seq`
//! ya tomado, así que el suyo nunca espera). Así sale igual en la CLI que en
//! la GUI y no hace falta ningún evento nuevo. Al terminar, el coordinador lo
//! cierra ([`Recolector::cerrar`]) y el resultado va a la entrada del
//! historial.
//!
//! **Coste.** Cada evento cuesta O(1): un `match`, a veces una suma o un
//! `push` con tope. La velocidad se reduce sobre la marcha a como mucho
//! [`MAX_MUESTRAS`] cubos (cuando se llenan, se funden de dos en dos y el
//! paso se dobla: O(1) amortizado). La memoria está acotada por los topes,
//! salvo el conjunto de conflictos decididos por el usuario que esperan su
//! `conflicto_resuelto`, que nunca es mayor que el de los conflictos
//! pendientes que el planificador ya tiene en memoria.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::util::bloquear;
use crate::{
    CuerpoEvento, Decision, EstadoTarea, Evento, IdConflicto, Limitante, Resolucion, Resultado,
    TipoAviso, TipoError,
};

/// Como mucho tantas muestras de velocidad por copia.
pub const MAX_MUESTRAS: usize = 600;

/// Como mucho tantos puntos en la línea de tiempo.
pub const MAX_LINEA: usize = 500;

/// Los sucesos menores (conflictos, errores, avisos) dejan de entrar en la
/// línea de tiempo al llegar a tantos puntos: el resto queda para los cambios
/// de estado y el fin.
const MAX_LINEA_MENORES: usize = 450;

/// Como mucho tantos tramos del limitante (con la histéresis de 2 s, una
/// copia de horas cambia de limitante unas decenas de veces).
pub const MAX_TRAMOS: usize = 1_000;

/// Anchura de cada muestra de velocidad al empezar. Se dobla cada vez que se
/// llenan las [`MAX_MUESTRAS`]: una copia de 150 s o menos guarda una
/// muestra cada 250 ms.
pub const PASO_INICIAL_MS: u64 = 250;

/// Registro completo de una copia (§2.6). Las entradas del historial
/// anteriores a él lo tienen vacío (`Default`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RegistroCopia {
    /// Decisiones de conflictos, agregadas por tipo y por quién las tomó.
    pub decisiones: Vec<DecisionesConflicto>,
    /// Línea de tiempo, en orden: inicio, cambios de estado (pausas,
    /// reanudaciones, sin espacio, en cola…), conflictos, errores, avisos y
    /// fin. Como mucho [`MAX_LINEA`] puntos; los sucesos iguales seguidos se
    /// juntan en uno ([`PuntoLinea::veces`]).
    pub linea: Vec<PuntoLinea>,
    /// Sucesos que no cupieron en la línea de tiempo.
    pub linea_omitidos: u64,
    /// Velocidad de toda la copia, como mucho [`MAX_MUESTRAS`] muestras de
    /// [`Self::paso_ms`] cada una. Mientras la tarea no está en curso
    /// (pausada, sin espacio, en cola…) la muestra vale 0.
    pub velocidad: Vec<MuestraVelocidad>,
    /// Anchura de cada muestra de velocidad, en ms.
    pub paso_ms: u64,
    /// Tramos del limitante, en rachas: cada uno dura hasta que empieza el
    /// siguiente. `limita` es `None` cuando no se sabía (al empezar, en
    /// pausa…).
    pub tramos: Vec<TramoLimitante>,
    /// `true` si hubo más de [`MAX_TRAMOS`] cambios y el último tramo se
    /// alargó hasta el final.
    pub tramos_recortados: bool,
    /// Fracción del tiempo con limitante conocido que frenó cada uno, de más
    /// a menos (suma 100).
    pub reparto: Vec<RepartoLimitante>,
    /// Pico de la velocidad (la suavizada que se vio en la ventana) y su
    /// momento.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pico: Option<PicoVelocidad>,
    // --- Fase 6: decisiones del optimizador (nivel 3) ---
    /// Lo que decidió el optimizador, con su motivo (`docs/diseno/fase6.md`
    /// §8): los valores del perfil, cada prueba, si mejoró o se deshizo, las
    /// palancas que se desactivaron y los cambios por batería o por haber
    /// otras copias.
    #[serde(skip_serializing_if = "copyza_opt::RegistroDecisiones::es_vacio")]
    pub ajustes: copyza_opt::RegistroDecisiones,
    // --- fin Fase 6 ---
}

impl RegistroCopia {
    /// `true` si no tiene nada (una entrada de antes de que existiera).
    pub fn vacio(&self) -> bool {
        self.decisiones.is_empty()
            && self.linea.is_empty()
            && self.velocidad.is_empty()
            && self.tramos.is_empty()
    }

    /// El limitante que más tiempo frenó la copia, si se supo alguno.
    pub fn limitante_principal(&self) -> Option<&RepartoLimitante> {
        self.reparto.first()
    }
}

/// Tipo de una decisión de conflicto.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum TipoDecision {
    /// Idénticos por contenido: se saltó sin preguntar.
    SaltarIdenticos,
    /// No se tocó el destino.
    Saltar,
    /// Se sustituyó el destino.
    Reemplazar,
    /// Se sustituyó si el origen era más nuevo (y si no, se saltó).
    ReemplazarSiMasNuevo,
    /// Se copió con otro nombre.
    ConservarAmbos,
}

impl From<Decision> for TipoDecision {
    fn from(d: Decision) -> Self {
        match d {
            Decision::Saltar => Self::Saltar,
            Decision::Reemplazar => Self::Reemplazar,
            Decision::ConservarAmbos => Self::ConservarAmbos,
            Decision::ReemplazarSiMasNuevo => Self::ReemplazarSiMasNuevo,
        }
    }
}

impl TipoDecision {
    fn de(resolucion: Resolucion, identicos: bool) -> Self {
        match resolucion {
            Resolucion::Saltar if identicos => Self::SaltarIdenticos,
            Resolucion::Saltar | Resolucion::Preguntar => Self::Saltar,
            Resolucion::Reemplazar => Self::Reemplazar,
            Resolucion::ReemplazarSiMasNuevo => Self::ReemplazarSiMasNuevo,
            Resolucion::ConservarAmbos => Self::ConservarAmbos,
        }
    }
}

/// Quién tomó una decisión de conflicto.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuienDecide {
    /// La política de conflictos de la copia, sin preguntar.
    Automatico,
    /// El usuario: respondió a ese conflicto o eligió «para todos» (que
    /// vale también para los que vinieron después).
    Usuario,
}

/// Conflictos resueltos de un tipo por un mismo «quién».
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionesConflicto {
    /// Qué se hizo.
    pub tipo: TipoDecision,
    /// Quién lo decidió.
    pub quien: QuienDecide,
    /// Cuántos conflictos.
    pub cuantos: u64,
    /// El primero, en ms desde el inicio de la tarea.
    pub primera_ms: u64,
    /// El último, en ms desde el inicio de la tarea.
    pub ultima_ms: u64,
}

/// Un punto de la línea de tiempo.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PuntoLinea {
    /// Cuándo, en ms desde el inicio de la tarea.
    pub t_ms: u64,
    /// Si junta varios sucesos iguales seguidos, cuándo fue el último.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hasta_ms: Option<u64>,
    /// Cuántos sucesos junta (1 si es uno solo).
    #[serde(default = "uno")]
    pub veces: u64,
    /// El fichero del primero, si es de un fichero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ruta: Option<crate::RutaEvento>,
    /// Qué pasó.
    pub suceso: Suceso,
}

fn uno() -> u64 {
    1
}

/// Qué pasó en un punto de la línea de tiempo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "tipo", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Suceso {
    /// Empezó la tarea.
    Inicio {
        /// `true` si se reanudó desde un diario.
        reanudada: bool,
    },
    /// Cambio de estado: pausa (`pausada`, `sin_espacio`), reanudación
    /// (`en_curso`), `en_cola`, `esperando_decisiones`, `cancelando`. Los
    /// estados finales van en [`Suceso::Fin`].
    Estado {
        /// Estado nuevo.
        estado: EstadoTarea,
    },
    /// Un conflicto quedó esperando la decisión del usuario.
    ConflictoPendiente,
    /// El usuario respondió a un conflicto.
    ConflictoDecidido {
        /// Decisión.
        decision: TipoDecision,
        /// `true` si la eligió para todos.
        para_todos: bool,
    },
    /// La política resolvió un conflicto sin preguntar (los idénticos no
    /// salen aquí, solo en [`RegistroCopia::decisiones`]).
    ConflictoResuelto {
        /// Cómo.
        decision: TipoDecision,
    },
    /// Error definitivo de un fichero.
    Error {
        /// Tipo.
        error: TipoError,
    },
    /// Aviso.
    Aviso {
        /// Tipo.
        aviso: TipoAviso,
    },
    /// El destino se llenó.
    EspacioInsuficiente {
        /// Bytes que faltaban.
        necesario: u64,
        /// Bytes libres.
        libre: u64,
    },
    /// Terminó la tarea.
    Fin {
        /// Resultado.
        resultado: Resultado,
    },
    // --- R6: turnos entre copias ---
    /// Cambio de prioridad: otra copia pasó delante en un disco que
    /// comparten y esta se pausó sola al terminar el fichero en curso (la
    /// vuelta sale como `Estado { en_curso }`).
    CambioPrioridad,
    // --- fin R6 ---
}

impl Suceso {
    /// Los que se juntan si salen seguidos.
    fn se_junta(&self) -> bool {
        matches!(
            self,
            Self::ConflictoPendiente
                | Self::ConflictoDecidido { .. }
                | Self::ConflictoResuelto { .. }
                | Self::Error { .. }
                | Self::Aviso { .. }
        )
    }
}

/// Una muestra de la velocidad. En JSON, `[t_ms, bytes_s]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "(u64, u64)", into = "(u64, u64)")]
pub struct MuestraVelocidad {
    /// Principio de la muestra, en ms desde el inicio de la tarea (dura
    /// [`RegistroCopia::paso_ms`]).
    pub t_ms: u64,
    /// Velocidad media de la muestra, bytes/s (0 mientras la tarea no
    /// estaba en curso).
    pub bytes_s: u64,
}

impl From<(u64, u64)> for MuestraVelocidad {
    fn from((t_ms, bytes_s): (u64, u64)) -> Self {
        Self { t_ms, bytes_s }
    }
}

impl From<MuestraVelocidad> for (u64, u64) {
    fn from(m: MuestraVelocidad) -> Self {
        (m.t_ms, m.bytes_s)
    }
}

/// Una racha del mismo limitante.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TramoLimitante {
    /// Lo que frenaba, o `None` si no se sabía.
    pub limita: Option<Limitante>,
    /// Principio, en ms desde el inicio de la tarea.
    pub desde_ms: u64,
    /// Fin, en ms desde el inicio de la tarea.
    pub hasta_ms: u64,
}

/// Cuánto frenó un limitante en toda la copia.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RepartoLimitante {
    /// El limitante.
    pub limita: Limitante,
    /// Tiempo, en ms.
    pub ms: u64,
    /// Porcentaje del tiempo con limitante conocido (0-100).
    pub porcentaje: f32,
}

/// El pico de velocidad de una copia.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PicoVelocidad {
    /// Velocidad, bytes/s.
    pub bytes_s: u64,
    /// Cuándo, en ms desde el inicio de la tarea.
    pub t_ms: u64,
}

// ---- recogida ----

/// Lo que recoge el registro de una tarea mientras pasan sus eventos.
#[derive(Debug, Default)]
pub(crate) struct Recolector {
    estado: Mutex<Recogida>,
}

impl Recolector {
    pub(crate) fn nuevo() -> Self {
        Self::default()
    }

    /// Mira un evento. Lo llama el emisor con cada uno.
    pub(crate) fn observar(&self, e: &Evento) {
        bloquear(&self.estado).observar(e.ms, &e.cuerpo);
    }

    /// Termina el registro: añade el fin con `resultado` en `t_ms` y lo
    /// devuelve. Se puede volver a llamar (lo que llegue después se suma).
    pub(crate) fn cerrar(&self, resultado: Resultado, t_ms: u64) -> RegistroCopia {
        bloquear(&self.estado).cerrar(resultado, t_ms)
    }
}

/// Un cubo de la velocidad reducida.
#[derive(Debug, Clone, Copy)]
struct Cubo {
    /// Principio, múltiplo del paso.
    t0: u64,
    suma: u64,
    n: u64,
}

#[derive(Debug)]
struct Recogida {
    estado: EstadoTarea,
    ultimo_t: Option<u64>,
    cubos: Vec<Cubo>,
    paso: u64,
    tramos: Vec<TramoLimitante>,
    tramos_recortados: bool,
    reparto: Vec<(Limitante, u64)>,
    pico: Option<PicoVelocidad>,
    linea: Vec<PuntoLinea>,
    linea_omitidos: u64,
    /// `true` si el último suceso no cupo: el siguiente igual no se puede
    /// juntar con el último punto, que ya no es el de antes.
    omitido_el_ultimo: bool,
    decisiones: Vec<DecisionesConflicto>,
    /// Conflictos pendientes: id → huella de la ruta del origen.
    pendientes: HashMap<IdConflicto, u64>,
    /// Huellas de las rutas que decidió el usuario y aún no se resolvieron.
    decididos: HashSet<u64>,
    /// `true` si el usuario eligió una decisión «para todos».
    para_todos: bool,
    /// Decisiones del optimizador (Fase 6).
    ajustes: copyza_opt::RegistroDecisiones,
}

impl Default for Recogida {
    fn default() -> Self {
        Self {
            estado: EstadoTarea::EnCurso,
            ultimo_t: None,
            cubos: Vec::with_capacity(MAX_MUESTRAS + 1),
            paso: PASO_INICIAL_MS,
            tramos: Vec::new(),
            tramos_recortados: false,
            reparto: Vec::new(),
            pico: None,
            linea: Vec::new(),
            linea_omitidos: 0,
            omitido_el_ultimo: false,
            decisiones: Vec::new(),
            pendientes: HashMap::new(),
            decididos: HashSet::new(),
            para_todos: false,
            ajustes: copyza_opt::RegistroDecisiones::nuevo(),
        }
    }
}

fn huella_ruta(p: &Path) -> u64 {
    let mut h = DefaultHasher::new();
    p.hash(&mut h);
    h.finish()
}

impl Recogida {
    fn observar(&mut self, t: u64, cuerpo: &CuerpoEvento) {
        match cuerpo {
            CuerpoEvento::Progreso(p) => self.progreso(t, p.velocidad, p.limita),
            CuerpoEvento::Inicio { reanudada, .. } => self.punto(
                t,
                None,
                Suceso::Inicio {
                    reanudada: *reanudada,
                },
            ),
            CuerpoEvento::Estado { estado, .. } => {
                self.estado = *estado;
                if !matches!(
                    estado,
                    EstadoTarea::Terminada | EstadoTarea::Cancelada | EstadoTarea::Fallida
                ) {
                    self.punto(t, None, Suceso::Estado { estado: *estado });
                }
            }
            CuerpoEvento::ConflictoPendiente { id, ruta, .. } => {
                self.pendientes.insert(*id, huella_ruta(&ruta.0));
                self.punto(t, Some(ruta), Suceso::ConflictoPendiente);
            }
            CuerpoEvento::ConflictoDecidido {
                id,
                decision,
                para_todos,
            } => {
                if *para_todos {
                    self.para_todos = true;
                    self.decididos
                        .extend(self.pendientes.drain().map(|(_, h)| h));
                } else if let Some(h) = self.pendientes.remove(id) {
                    self.decididos.insert(h);
                }
                self.punto(
                    t,
                    None,
                    Suceso::ConflictoDecidido {
                        decision: (*decision).into(),
                        para_todos: *para_todos,
                    },
                );
            }
            CuerpoEvento::ConflictoResuelto {
                ruta,
                resolucion,
                identicos,
                ..
            } => {
                let tipo = TipoDecision::de(*resolucion, *identicos);
                let quien = if tipo == TipoDecision::SaltarIdenticos {
                    QuienDecide::Automatico
                } else if (!self.decididos.is_empty()
                    && self.decididos.remove(&huella_ruta(&ruta.0)))
                    || self.para_todos
                {
                    QuienDecide::Usuario
                } else {
                    QuienDecide::Automatico
                };
                self.decision(t, tipo, quien);
                if quien == QuienDecide::Automatico && tipo != TipoDecision::SaltarIdenticos {
                    self.punto(t, Some(ruta), Suceso::ConflictoResuelto { decision: tipo });
                }
            }
            CuerpoEvento::Error { error } => {
                self.punto(t, Some(&error.ruta), Suceso::Error { error: error.tipo });
            }
            CuerpoEvento::Aviso { aviso, ruta, .. } => {
                self.punto(t, ruta.as_ref(), Suceso::Aviso { aviso: *aviso });
            }
            CuerpoEvento::EspacioInsuficiente {
                necesario, libre, ..
            } => self.punto(
                t,
                None,
                Suceso::EspacioInsuficiente {
                    necesario: *necesario,
                    libre: *libre,
                },
            ),
            // --- R6: turnos entre copias ---
            CuerpoEvento::Turno {
                espera: Some(crate::EsperaTurno::Prioridad),
                ..
            } => self.punto(t, None, Suceso::CambioPrioridad),
            // --- fin R6 ---
            // --- Fase 6 ---
            CuerpoEvento::Ajuste(d) => self.ajustes.anotar(d.clone()),
            // --- fin Fase 6 ---
            _ => {}
        }
    }

    fn progreso(&mut self, t: u64, velocidad: u64, limita: Option<Limitante>) {
        let en_curso = self.estado == EstadoTarea::EnCurso;
        let v = if en_curso { velocidad } else { 0 };
        // Velocidad, reducida en cubos alineados al paso.
        let t0 = t - t % self.paso;
        match self.cubos.last_mut() {
            Some(c) if c.t0 == t0 => {
                c.suma = c.suma.saturating_add(v);
                c.n += 1;
            }
            _ => {
                self.cubos.push(Cubo { t0, suma: v, n: 1 });
                if self.cubos.len() > MAX_MUESTRAS {
                    self.doblar_paso();
                }
            }
        }
        if en_curso && self.pico.is_none_or(|p| v > p.bytes_s) {
            self.pico = Some(PicoVelocidad {
                bytes_s: v,
                t_ms: t,
            });
        }
        // Reparto: el tiempo desde la muestra anterior es de lo que limita
        // en esta.
        if let (Some(l), Some(antes)) = (limita, self.ultimo_t) {
            let dt = t.saturating_sub(antes);
            match self.reparto.iter_mut().find(|(x, _)| *x == l) {
                Some((_, ms)) => *ms += dt,
                None => self.reparto.push((l, dt)),
            }
        }
        // Tramos en rachas.
        let lleno = self.tramos.len() >= MAX_TRAMOS;
        match self.tramos.last_mut() {
            Some(u) if u.limita == limita || self.tramos_recortados => u.hasta_ms = t,
            Some(u) if lleno => {
                u.hasta_ms = t;
                self.tramos_recortados = true;
            }
            otro => {
                if let Some(u) = otro {
                    u.hasta_ms = t;
                }
                self.tramos.push(TramoLimitante {
                    limita,
                    desde_ms: t,
                    hasta_ms: t,
                });
            }
        }
        self.ultimo_t = Some(t);
    }

    /// Funde los cubos de dos en dos (por el paso doble) y dobla el paso.
    fn doblar_paso(&mut self) {
        self.paso *= 2;
        let paso = self.paso;
        let mut fundidos: Vec<Cubo> = Vec::with_capacity(MAX_MUESTRAS + 1);
        for c in self.cubos.drain(..) {
            let t0 = c.t0 - c.t0 % paso;
            match fundidos.last_mut() {
                Some(f) if f.t0 == t0 => {
                    f.suma = f.suma.saturating_add(c.suma);
                    f.n += c.n;
                }
                _ => fundidos.push(Cubo { t0, ..c }),
            }
        }
        self.cubos = fundidos;
    }

    fn decision(&mut self, t: u64, tipo: TipoDecision, quien: QuienDecide) {
        match self
            .decisiones
            .iter_mut()
            .find(|d| d.tipo == tipo && d.quien == quien)
        {
            Some(d) => {
                d.cuantos += 1;
                d.ultima_ms = t;
            }
            None => self.decisiones.push(DecisionesConflicto {
                tipo,
                quien,
                cuantos: 1,
                primera_ms: t,
                ultima_ms: t,
            }),
        }
    }

    fn punto(&mut self, t: u64, ruta: Option<&crate::RutaEvento>, suceso: Suceso) {
        if suceso.se_junta()
            && !self.omitido_el_ultimo
            && let Some(u) = self.linea.last_mut()
            && u.suceso == suceso
        {
            u.veces += 1;
            u.hasta_ms = Some(t);
            return;
        }
        let tope = match suceso {
            Suceso::Fin { .. } => MAX_LINEA,
            s if s.se_junta() => MAX_LINEA_MENORES,
            _ => MAX_LINEA - 1,
        };
        self.omitido_el_ultimo = self.linea.len() >= tope;
        if self.omitido_el_ultimo {
            self.linea_omitidos += 1;
            return;
        }
        self.linea.push(PuntoLinea {
            t_ms: t,
            hasta_ms: None,
            veces: 1,
            ruta: ruta.cloned(),
            suceso,
        });
    }

    fn cerrar(&mut self, resultado: Resultado, t: u64) -> RegistroCopia {
        if let Some(u) = self.tramos.last_mut() {
            u.hasta_ms = u.hasta_ms.max(t);
        }
        self.punto(t, None, Suceso::Fin { resultado });
        let total: u64 = self.reparto.iter().map(|(_, ms)| ms).sum();
        let mut reparto: Vec<RepartoLimitante> = self
            .reparto
            .iter()
            .filter(|(_, ms)| *ms > 0)
            .map(|&(limita, ms)| RepartoLimitante {
                limita,
                ms,
                porcentaje: (ms as f64 * 100.0 / total as f64) as f32,
            })
            .collect();
        reparto.sort_by_key(|a| std::cmp::Reverse(a.ms));
        RegistroCopia {
            decisiones: self.decisiones.clone(),
            linea: self.linea.clone(),
            linea_omitidos: self.linea_omitidos,
            velocidad: self
                .cubos
                .iter()
                .map(|c| MuestraVelocidad {
                    t_ms: c.t0,
                    bytes_s: c.suma / c.n.max(1),
                })
                .collect(),
            paso_ms: self.paso,
            tramos: self.tramos.clone(),
            tramos_recortados: self.tramos_recortados,
            reparto,
            pico: self.pico,
            ajustes: self.ajustes.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::RutaEvento;

    fn ruta(s: &str) -> RutaEvento {
        RutaEvento(PathBuf::from(s))
    }

    #[test]
    fn la_velocidad_se_reduce_a_600_muestras_con_las_pausas_a_cero() {
        let mut r = Recogida::default();
        // 10 000 s de copia, una muestra cada 100 ms: 100 000 muestras.
        for i in 0..100_000u64 {
            let t = i * 100;
            if t == 5_000_000 {
                r.observar(
                    t,
                    &CuerpoEvento::Estado {
                        estado: EstadoTarea::Pausada,
                        disco: None,
                    },
                );
            }
            if t == 6_000_000 {
                r.observar(
                    t,
                    &CuerpoEvento::Estado {
                        estado: EstadoTarea::EnCurso,
                        disco: None,
                    },
                );
            }
            r.progreso(t, 1_000 + i % 7, Some(Limitante::DiscoDestino));
            assert!(r.cubos.len() <= MAX_MUESTRAS);
        }
        let reg = r.cerrar(Resultado::Completada, 10_000_000);
        assert!(reg.velocidad.len() <= MAX_MUESTRAS);
        assert!(
            reg.velocidad.len() > MAX_MUESTRAS / 2,
            "{}",
            reg.velocidad.len()
        );
        assert_eq!(reg.paso_ms, PASO_INICIAL_MS << 7);
        // En orden, sin huecos y alineadas al paso.
        for (i, m) in reg.velocidad.iter().enumerate() {
            assert_eq!(m.t_ms, i as u64 * reg.paso_ms);
        }
        let en = |t: u64| {
            reg.velocidad
                .iter()
                .find(|m| m.t_ms <= t && t < m.t_ms + reg.paso_ms)
                .map(|m| m.bytes_s)
        };
        assert_eq!(en(5_500_000), Some(0), "la pausa se ve a cero");
        assert!(en(1_000_000).is_some_and(|v| (1_000..1_007).contains(&v)));
        // Reparto y tramos.
        assert_eq!(reg.reparto.len(), 1);
        assert!((reg.reparto[0].porcentaje - 100.0).abs() < 0.01);
        assert_eq!(reg.pico.map(|p| p.bytes_s), Some(1_006));
        // Pausa y reanudación en la línea de tiempo.
        let estados: Vec<_> = reg
            .linea
            .iter()
            .filter_map(|p| match p.suceso {
                Suceso::Estado { estado } => Some((p.t_ms, estado)),
                _ => None,
            })
            .collect();
        assert_eq!(
            estados,
            [
                (5_000_000, EstadoTarea::Pausada),
                (6_000_000, EstadoTarea::EnCurso)
            ]
        );
        assert_eq!(
            reg.linea.last().map(|p| p.suceso),
            Some(Suceso::Fin {
                resultado: Resultado::Completada
            })
        );
    }

    #[test]
    fn tramos_en_rachas_y_reparto_en_porcentaje() {
        let mut r = Recogida::default();
        let d = Some(Limitante::DiscoDestino);
        let o = Some(Limitante::DiscoOrigen);
        // 0-1 s sin dato, 1-4 s destino, 4-5 s origen, 5-6 s destino.
        let secuencia = [
            (0, None),
            (500, None),
            (1_000, d),
            (2_000, d),
            (3_000, d),
            (4_000, o),
            (5_000, d),
            (6_000, d),
        ];
        for (t, l) in secuencia {
            r.progreso(t, 10, l);
        }
        let reg = r.cerrar(Resultado::Completada, 6_500);
        let tramos: Vec<_> = reg
            .tramos
            .iter()
            .map(|t| (t.limita, t.desde_ms, t.hasta_ms))
            .collect();
        assert_eq!(
            tramos,
            [
                (None, 0, 1_000),
                (d, 1_000, 4_000),
                (o, 4_000, 5_000),
                (d, 5_000, 6_500)
            ]
        );
        // Cada muestra se lleva el tiempo desde la anterior. Destino: 500
        // (de 500 a 1 000) + 1 000 + 1 000 + 1 000 + 1 000 = 4 500 ms;
        // origen, 1 000 ms. Lo de antes, sin dato, no cuenta.
        assert_eq!(reg.reparto[0].limita, Limitante::DiscoDestino);
        assert_eq!(reg.reparto[0].ms, 4_500);
        assert!((reg.reparto[0].porcentaje - 4_500.0 * 100.0 / 5_500.0).abs() < 0.01);
        assert_eq!(reg.reparto[1].limita, Limitante::DiscoOrigen);
        assert_eq!(reg.reparto[1].ms, 1_000);
        let suma: f32 = reg.reparto.iter().map(|r| r.porcentaje).sum();
        assert!((suma - 100.0).abs() < 0.01);
        assert_eq!(reg.limitante_principal().map(|x| x.limita), d);
    }

    #[test]
    fn los_tramos_tienen_tope() {
        let mut r = Recogida::default();
        for i in 0..(MAX_TRAMOS as u64 * 3) {
            let l = if i % 2 == 0 {
                Limitante::Cpu
            } else {
                Limitante::Escaneo
            };
            r.progreso(i * 10, 1, Some(l));
        }
        let reg = r.cerrar(Resultado::Completada, 99_999);
        assert_eq!(reg.tramos.len(), MAX_TRAMOS);
        assert!(reg.tramos_recortados);
        assert_eq!(reg.tramos.last().map(|t| t.hasta_ms), Some(99_999));
    }

    #[test]
    fn decisiones_por_tipo_y_quien() {
        let mut r = Recogida::default();
        let resuelto = |o: &str, resolucion, identicos| CuerpoEvento::ConflictoResuelto {
            ruta: ruta(o),
            destino: ruta("/d"),
            resolucion,
            identicos,
            huella: None,
            nombre_final: None,
        };
        let pendiente = |id, o: &str| CuerpoEvento::ConflictoPendiente {
            id: IdConflicto(id),
            ruta: ruta(o),
            destino: ruta("/d"),
            origen: crate::DatosLado {
                tamano: 1,
                modificado_ms: None,
            },
            existente: crate::DatosLado {
                tamano: 2,
                modificado_ms: None,
            },
        };
        // Dos idénticos y uno saltado por la política.
        r.observar(10, &resuelto("/a", Resolucion::Saltar, true));
        r.observar(20, &resuelto("/b", Resolucion::Saltar, true));
        r.observar(30, &resuelto("/c", Resolucion::Saltar, false));
        // Tres pendientes; el usuario reemplaza uno.
        r.observar(40, &pendiente(1, "/p1"));
        r.observar(41, &pendiente(2, "/p2"));
        r.observar(42, &pendiente(3, "/p3"));
        r.observar(
            100,
            &CuerpoEvento::ConflictoDecidido {
                id: IdConflicto(2),
                decision: Decision::Reemplazar,
                para_todos: false,
            },
        );
        r.observar(101, &resuelto("/p2", Resolucion::Reemplazar, false));
        // Y conserva ambos para todos: los dos pendientes y uno que llega
        // después.
        r.observar(
            200,
            &CuerpoEvento::ConflictoDecidido {
                id: IdConflicto(1),
                decision: Decision::ConservarAmbos,
                para_todos: true,
            },
        );
        r.observar(201, &resuelto("/p1", Resolucion::ConservarAmbos, false));
        r.observar(202, &resuelto("/p3", Resolucion::ConservarAmbos, false));
        r.observar(300, &resuelto("/nuevo", Resolucion::ConservarAmbos, false));
        let reg = r.cerrar(Resultado::Completada, 400);
        let v: Vec<_> = reg
            .decisiones
            .iter()
            .map(|d| (d.tipo, d.quien, d.cuantos, d.primera_ms, d.ultima_ms))
            .collect();
        assert_eq!(
            v,
            [
                (
                    TipoDecision::SaltarIdenticos,
                    QuienDecide::Automatico,
                    2,
                    10,
                    20
                ),
                (TipoDecision::Saltar, QuienDecide::Automatico, 1, 30, 30),
                (TipoDecision::Reemplazar, QuienDecide::Usuario, 1, 101, 101),
                (
                    TipoDecision::ConservarAmbos,
                    QuienDecide::Usuario,
                    3,
                    201,
                    300
                ),
            ]
        );
        assert!(r.decididos.is_empty() && r.pendientes.is_empty());
        // En la línea: el saltado por la política, los tres pendientes
        // juntos, las dos decisiones y el fin.
        let sucesos: Vec<_> = reg.linea.iter().map(|p| (p.suceso, p.veces)).collect();
        assert_eq!(
            sucesos,
            [
                (
                    Suceso::ConflictoResuelto {
                        decision: TipoDecision::Saltar
                    },
                    1
                ),
                (Suceso::ConflictoPendiente, 3),
                (
                    Suceso::ConflictoDecidido {
                        decision: TipoDecision::Reemplazar,
                        para_todos: false
                    },
                    1
                ),
                (
                    Suceso::ConflictoDecidido {
                        decision: TipoDecision::ConservarAmbos,
                        para_todos: true
                    },
                    1
                ),
                (
                    Suceso::Fin {
                        resultado: Resultado::Completada
                    },
                    1
                ),
            ]
        );
        assert_eq!(reg.linea[1].ruta, Some(ruta("/p1")));
        assert_eq!(reg.linea[1].hasta_ms, Some(42));
    }

    #[test]
    fn la_linea_de_tiempo_tiene_tope_y_siempre_cabe_el_fin() {
        let mut r = Recogida::default();
        r.observar(
            0,
            &CuerpoEvento::Inicio {
                id_tarea: "x".to_owned(),
                operacion: crate::Operacion::Copiar,
                origenes: vec![],
                destino: ruta("/d"),
                reanudada: false,
                backend: String::new(),
                hilos: 1,
                diario: None,
                discos_origenes: vec![],
                discos_destino: None,
            },
        );
        // Avisos alternos (no se juntan) hasta pasarse del tope.
        for i in 0..2_000u64 {
            let aviso = if i % 2 == 0 {
                TipoAviso::MetadatosParciales
            } else {
                TipoAviso::VerificacionConCache
            };
            r.observar(
                i,
                &CuerpoEvento::Aviso {
                    aviso,
                    ruta: None,
                    texto: String::new(),
                    datos: None,
                },
            );
        }
        r.observar(
            5_000,
            &CuerpoEvento::Estado {
                estado: EstadoTarea::Pausada,
                disco: None,
            },
        );
        let reg = r.cerrar(Resultado::Cancelada, 6_000);
        assert_eq!(reg.linea.len(), MAX_LINEA_MENORES + 2);
        assert!(reg.linea.len() <= MAX_LINEA);
        assert_eq!(reg.linea_omitidos, 2_000 - (MAX_LINEA_MENORES as u64 - 1));
        assert_eq!(
            reg.linea[MAX_LINEA_MENORES].suceso,
            Suceso::Estado {
                estado: EstadoTarea::Pausada
            }
        );
        assert_eq!(
            reg.linea.last().map(|p| p.suceso),
            Some(Suceso::Fin {
                resultado: Resultado::Cancelada
            })
        );
    }

    #[test]
    fn errores_seguidos_del_mismo_tipo_se_juntan() {
        let mut r = Recogida::default();
        let error = |o: &str, tipo| CuerpoEvento::Error {
            error: crate::ErrorCopia {
                ruta: ruta(o),
                destino: None,
                etapa: crate::Etapa::Copia,
                tipo,
                motivo_nombre: None,
                operacion: None,
                causa: String::new(),
                codigo_so: None,
                sugerencia: crate::Sugerencia::para(tipo),
                reintentable: false,
                intentos: 1,
            },
        };
        r.observar(1, &error("/a", TipoError::SinPermiso));
        r.observar(2, &error("/b", TipoError::SinPermiso));
        r.observar(3, &error("/c", TipoError::NoExiste));
        let reg = r.cerrar(Resultado::CompletadaConErrores, 4);
        assert_eq!(reg.linea.len(), 3);
        assert_eq!(reg.linea[0].veces, 2);
        assert_eq!(reg.linea[0].ruta, Some(ruta("/a")));
        assert_eq!(reg.linea[1].veces, 1);
    }

    #[test]
    fn json_compacto_y_de_ida_y_vuelta() {
        let mut r = Recogida::default();
        r.progreso(0, 5, Some(Limitante::Cpu));
        r.progreso(300, 7, Some(Limitante::Cpu));
        let reg = r.cerrar(Resultado::Completada, 400);
        let j = serde_json::to_value(&reg).expect("json");
        assert_eq!(j["velocidad"], serde_json::json!([[0, 5], [250, 7]]));
        let vuelta: RegistroCopia = serde_json::from_value(j).expect("leer");
        assert_eq!(vuelta, reg);
        // Un registro vacío se lee de `{}`.
        let vacio: RegistroCopia = serde_json::from_str("{}").expect("vacío");
        assert!(vacio.vacio());
    }
}
