// SPDX-License-Identifier: GPL-3.0-or-later

//! Estado puro de las tareas: pliega los [`Evento`]s del motor y da
//! [`Instantanea`]s con todo lo que enseñan los cuatro niveles de la tarjeta
//! (§4.2 del diseño de la Fase 3). No sabe nada de Slint ni de hilos: el
//! [`crate::puente`] lo alimenta y decide cuándo entregar.
//!
//! - **Memoria acotada**: de cada tarea se guardan como mucho
//!   [`MAX_ERRORES_GUARDADOS`] errores, [`MAX_CONFLICTOS_GUARDADOS`]
//!   conflictos pendientes y [`MAX_AVISOS_GUARDADOS`] avisos (los totales se
//!   cuentan todos; el informe final trae todos los errores), y los últimos
//!   [`MAX_EVENTOS_GUARDADOS`] eventos para exportarlos desde el nivel 3.
//! - **Determinista**: todo sale de los eventos, también el ritmo de las
//!   cifras que se leen (como mucho cada [`INTERVALO_CIFRAS_MS`] de tiempo de
//!   la tarea). Una traza grabada con `copyza cp --json` da exactamente las
//!   mismas instantáneas que el motor en vivo.
//! - **Barato de copiar**: las listas van en `Arc`, así que una instantánea
//!   de diez tareas con mil errores cada una cuesta unos pocos punteros.

use std::collections::VecDeque;
use std::sync::Arc;

use copyza_core::{
    Accion, ClaseDisco, CuerpoEvento, DatosAviso, DatosLado, Decision, DiscoFisico, DiscosRuta,
    ErrorCopia, EstadoCola, EstadoTarea, Evento, Fase, IdConflicto, IdTarea, Informe, Limitante,
    MetricasMotor, MotivoEstrategia, Operacion, Progreso, ResumenVistaPrevia, RutaEvento,
    TipoAviso,
};

use crate::grafico::{HistoriaVelocidad, Muestra};
use crate::restante::{self, Restante};

/// Errores guardados por tarea.
pub const MAX_ERRORES_GUARDADOS: usize = 1000;
/// Conflictos pendientes guardados por tarea.
pub const MAX_CONFLICTOS_GUARDADOS: usize = 1000;
/// Avisos guardados por tarea.
pub const MAX_AVISOS_GUARDADOS: usize = 1000;
/// Eventos guardados por tarea para «Exportar eventos (JSON)» (nivel 3).
pub const MAX_EVENTOS_GUARDADOS: usize = 10_000;
/// Estrategias distintas guardadas por tarea.
pub const MAX_ESTRATEGIAS: usize = 32;
/// Las cifras que se leen (velocidad, restante, ficheros) cambian como mucho
/// una vez cada tanto tiempo de la tarea (§2.3, punto 5).
pub const INTERVALO_CIFRAS_MS: u64 = 500;

/// Qué supuso un evento para la interfaz.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Cambio {
    /// Nada visible (un `plan` o un `fichero_terminado`, que solo van al
    /// registro de eventos).
    Ninguno,
    /// Cambió algo: se enseña en el próximo tic.
    Normal,
    /// Cambio de estado, conflicto pendiente, error nuevo o fin: se entrega
    /// sin esperar al tic.
    Urgente,
}

/// Barra de progreso (se pinta en cada tic).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Barra {
    /// Bytes llevados al destino.
    pub bytes_hechos: u64,
    /// Bytes conocidos.
    pub bytes_total: u64,
    /// Ficheros terminados.
    pub ficheros_hechos: u64,
    /// Ficheros conocidos.
    pub ficheros_total: u64,
    /// Bytes verificados.
    pub bytes_verificados: u64,
    /// `false` mientras el escaneo no ha terminado.
    pub total_definitivo: bool,
    /// Fracción hecha, en milésimas (0 a 1000). Por bytes; si no hay bytes
    /// (solo carpetas o ficheros vacíos), por ficheros.
    pub permil: u32,
}

/// Cifras que se leen: cambian como mucho cada [`INTERVALO_CIFRAS_MS`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cifras {
    /// Velocidad suavizada del motor, bytes/s.
    pub velocidad: u64,
    /// Tiempo restante para leer.
    pub restante: Restante,
    /// Segundos restantes tal cual los da el motor (para la bandeja o una
    /// cuenta propia); `None` si no hay estimación.
    pub restante_s: Option<u64>,
    /// Ficheros terminados.
    pub ficheros_hechos: u64,
    /// Ficheros conocidos.
    pub ficheros_total: u64,
    /// Bytes llevados al destino.
    pub bytes_hechos: u64,
    /// Bytes conocidos.
    pub bytes_total: u64,
    /// Bytes verificados.
    pub bytes_verificados: u64,
    /// Fichero que se está copiando.
    pub fichero_actual: Option<RutaEvento>,
    /// Qué limita la copia (nivel 2; el motor ya le pone histéresis).
    pub limita: Option<Limitante>,
    // --- R3: las casillas «Origen lee / Por fichero / Destino escribe» ---
    /// Lo que da el origen leyendo (bytes/s); `None` mientras el motor no lo
    /// estime.
    pub capacidad_lectura: Option<u64>,
    /// Lo que da el destino escribiendo (bytes/s).
    pub capacidad_escritura: Option<u64>,
    /// Coste de metadatos por fichero, en µs.
    pub coste_por_fichero_us: Option<u64>,
    // --- fin R3 ---
}

impl Default for Cifras {
    fn default() -> Self {
        Self {
            velocidad: 0,
            restante: Restante::Calculando,
            restante_s: None,
            ficheros_hechos: 0,
            ficheros_total: 0,
            bytes_hechos: 0,
            bytes_total: 0,
            bytes_verificados: 0,
            fichero_actual: None,
            limita: None,
            // --- R3 ---
            capacidad_lectura: None,
            capacidad_escritura: None,
            coste_por_fichero_us: None,
        }
    }
}

// --- R3: lo que va en cada carril (fase3-rediseno §2.2 y §2.4) ---
/// El fichero grande que se está copiando, con lo que lleva.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnCurso {
    /// Ruta del origen.
    pub ruta: RutaEvento,
    /// Tamaño.
    pub tamano: u64,
    /// Bytes ya escritos.
    pub hechos: u64,
}

/// Cómo van los dos carriles de una copia: el fichero grande en curso y el
/// grupo de pequeños. Salen de la instantánea `cola` del motor; mientras el
/// motor no la mande, los dos son `None` y la ventana enseña «—».
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Carriles {
    /// El fichero grande en curso (el mayor de los activos).
    pub grande: Option<EnCurso>,
    /// Ficheros del grupo de pequeños hechos y en total.
    pub grupo: Option<(u64, u64)>,
}

// --- fin R3 ---

// --- R1: capacidades y carriles desde el motor (fase3-rediseno §2.4) ---
/// Las capacidades de cada lado y el coste por fichero de un `progreso`
/// (lectura, escritura y µs por fichero); `None` mientras el motor no tenga
/// datos.
fn capacidades(p: &Progreso) -> (Option<u64>, Option<u64>, Option<u64>) {
    (
        p.capacidad_lectura,
        p.capacidad_escritura,
        p.coste_por_fichero,
    )
}

/// Los carriles de una instantánea `cola`: el mayor de los grandes activos y
/// el grupo (hechos, total). Sin grupo (nada en él ni hecho), `None`.
fn carriles(c: &EstadoCola) -> Carriles {
    let grande = c
        .activos
        .iter()
        .filter(|a| !a.en_grupo)
        .max_by_key(|a| a.tamano)
        .map(|a| EnCurso {
            ruta: a.ruta.clone(),
            tamano: a.tamano,
            hechos: a.hechos.min(a.tamano),
        });
    let total = c.pequenos_hechos + c.pequenos_en_curso + c.pequenos_total;
    Carriles {
        grande,
        grupo: (total > 0).then_some((c.pequenos_hechos, total)),
    }
}
// --- fin R1 ---

// --- R6: turnos entre copias (fase3-rediseno §2.5) ---

/// Por qué una copia en cola espera su turno a otra copia de la aplicación
/// (evento `turno` del motor).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnoVista {
    /// Aún no empezó (disco ocupado) o cedió el disco (prioridad).
    pub espera: copyza_core::EsperaTurno,
    /// La copia que va antes en ese disco, si se sabe.
    pub por: Option<IdTarea>,
}

// --- fin R6 ---

/// Avance del escaneo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Escaneo {
    /// Ficheros vistos.
    pub ficheros: u64,
    /// Carpetas vistas.
    pub carpetas: u64,
    /// Bytes vistos.
    pub bytes: u64,
    /// Escaneo terminado.
    pub terminado: bool,
}

/// Una estrategia elegida (nivel 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EstrategiaVista {
    /// Acción.
    pub accion: Accion,
    /// Por qué.
    pub motivo: MotivoEstrategia,
    /// Clase del disco de origen.
    pub clase_origen: Option<ClaseDisco>,
    /// Clase del disco de destino.
    pub clase_destino: Option<ClaseDisco>,
}

/// Un aviso.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvisoVista {
    /// Milisegundos de la tarea.
    pub ms: u64,
    /// Tipo (la interfaz compone la frase desde aquí, no desde `texto`).
    pub tipo: TipoAviso,
    /// Fichero, si es de uno.
    pub ruta: Option<RutaEvento>,
    /// Texto en español del motor (respaldo si el tipo es desconocido).
    pub texto: String,
    /// Las cifras del aviso, para componer la frase en cada idioma.
    pub datos: Option<DatosAviso>,
}

/// Un conflicto que espera decisión.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictoVista {
    /// Identificador para el `Mando`.
    pub id: IdConflicto,
    /// Origen.
    pub ruta: RutaEvento,
    /// Destino existente.
    pub destino: RutaEvento,
    /// Datos del origen.
    pub origen: DatosLado,
    /// Datos del destino.
    pub existente: DatosLado,
}

/// El destino se llenó.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EspacioVista {
    /// Volumen de destino.
    pub destino: RutaEvento,
    /// Bytes que faltan por escribir.
    pub necesario: u64,
    /// Bytes libres.
    pub libre: u64,
}

/// Todo lo que enseña la tarjeta de una tarea.
#[derive(Debug, Clone, PartialEq)]
pub struct InstantaneaTarea {
    /// Tarea.
    pub id: IdTarea,
    /// Cambia cada vez que cambia algo de esta tarea: la interfaz solo
    /// actualiza las filas cuya generación no conoce (`set_row_data`).
    pub generacion: u64,
    /// Milisegundos de la tarea del último evento.
    pub ms: u64,

    // --- Inicio ---
    /// Copiar o mover (`None` hasta el evento `inicio`).
    pub operacion: Option<Operacion>,
    /// Orígenes.
    pub origenes: Arc<Vec<RutaEvento>>,
    /// Destino.
    pub destino: Option<RutaEvento>,
    /// Viene de un diario.
    pub reanudada: bool,
    /// Backend de E/S (nivel 3).
    pub backend: String,
    /// Hilos ejecutores.
    pub hilos: u32,
    /// Discos de cada origen (nivel 2).
    pub discos_origenes: Arc<Vec<DiscosRuta>>,
    /// Discos del destino (nivel 2).
    pub discos_destino: Option<Arc<DiscosRuta>>,

    // --- Niveles 0 y 1 ---
    /// Estado.
    pub estado: EstadoTarea,
    /// Fase.
    pub fase: Fase,
    /// Barra (cada tic).
    pub barra: Barra,
    /// Cifras que se leen (como mucho dos veces por segundo).
    pub cifras: Cifras,
    /// Escaneo.
    pub escaneo: Escaneo,
    /// Avisos guardados (los primeros [`MAX_AVISOS_GUARDADOS`]).
    pub avisos: Arc<Vec<AvisoVista>>,
    /// Avisos totales.
    pub avisos_total: u64,

    // --- Conflictos y errores ---
    /// Errores definitivos guardados (los primeros
    /// [`MAX_ERRORES_GUARDADOS`]).
    pub errores: Arc<Vec<ErrorCopia>>,
    /// Errores definitivos totales.
    pub errores_total: u64,
    /// Reintentos hechos.
    pub reintentos: u64,
    /// Conflictos pendientes guardados (los primeros
    /// [`MAX_CONFLICTOS_GUARDADOS`] que siguen sin decidir).
    pub conflictos: Arc<Vec<ConflictoVista>>,
    /// Conflictos pendientes totales.
    pub conflictos_pendientes: u64,
    /// Conflictos resueltos por la política sin preguntar.
    pub conflictos_resueltos: u64,
    /// Idénticos saltados (entre los resueltos).
    pub identicos: u64,
    /// Decisión «para todos» ya tomada en esta copia, si la hay.
    pub decision_para_todos: Option<Decision>,
    /// Destino lleno (mientras dure).
    pub espacio: Option<EspacioVista>,
    /// En `en_cola`, el disco que se espera (lo tiene otra copia), si se
    /// sabe.
    pub disco_en_cola: Option<DiscoFisico>,
    /// Resumen de la vista previa (tareas con `simular`).
    pub vista_previa: Option<ResumenVistaPrevia>,
    // --- R6: turnos entre copias ---
    /// En `en_cola`, si espera a otra copia de la aplicación: por qué y a
    /// cuál. `None` si tiene el turno o espera a otro proceso.
    pub turno: Option<TurnoVista>,
    // --- fin R6 ---

    // --- Nivel 2 ---
    /// Estrategias elegidas, sin repetir.
    pub estrategias: Arc<Vec<EstrategiaVista>>,
    /// Historia de la velocidad: solo con el gráfico pedido
    /// ([`EstadoTareas::mostrar_grafico`]).
    pub historia: Option<Arc<HistoriaVelocidad>>,
    // --- R3 ---
    /// El fichero grande en curso y el grupo de pequeños.
    pub carriles: Carriles,
    // --- R4: la cola de la copia ---
    /// La última instantánea `cola` del motor: solo con la cola pedida
    /// ([`EstadoTareas::mostrar_cola`]).
    pub cola: Option<Arc<EstadoCola>>,
    // --- fin R4 ---

    // --- Nivel 3 ---
    /// Métricas internas del último `progreso`.
    pub metricas: MetricasMotor,
    /// Eventos recibidos en total (incluidos los que ya no se guardan).
    pub eventos_total: u64,

    // --- Fin ---
    /// Informe final.
    pub informe: Option<Arc<Informe>>,
}

impl InstantaneaTarea {
    fn nueva(id: IdTarea) -> Self {
        Self {
            id,
            generacion: 0,
            ms: 0,
            operacion: None,
            origenes: Arc::default(),
            destino: None,
            reanudada: false,
            backend: String::new(),
            hilos: 0,
            discos_origenes: Arc::default(),
            discos_destino: None,
            estado: EstadoTarea::EnCurso,
            fase: Fase::Preparando,
            barra: Barra::default(),
            cifras: Cifras::default(),
            escaneo: Escaneo::default(),
            avisos: Arc::default(),
            avisos_total: 0,
            errores: Arc::default(),
            errores_total: 0,
            reintentos: 0,
            conflictos: Arc::default(),
            conflictos_pendientes: 0,
            conflictos_resueltos: 0,
            identicos: 0,
            decision_para_todos: None,
            espacio: None,
            disco_en_cola: None,
            vista_previa: None,
            // --- R6 ---
            turno: None,
            // --- fin R6 ---
            estrategias: Arc::default(),
            historia: None,
            carriles: Carriles::default(),
            // --- R4 ---
            cola: None,
            // --- fin R4 ---
            metricas: MetricasMotor::default(),
            eventos_total: 0,
            informe: None,
        }
    }

    /// `true` tras el evento `fin`.
    pub fn terminada(&self) -> bool {
        self.informe.is_some()
    }

    /// Clase del disco de origen: la de la última estrategia o, si no la
    /// trae, la del primer disco del primer origen.
    pub fn clase_origen(&self) -> Option<ClaseDisco> {
        self.estrategias
            .last()
            .and_then(|e| e.clase_origen)
            .or_else(|| {
                self.discos_origenes
                    .first()
                    .and_then(|d| d.discos.first())
                    .map(|d| d.clase)
            })
    }

    /// Clase del disco de destino, como [`Self::clase_origen`].
    pub fn clase_destino(&self) -> Option<ClaseDisco> {
        self.estrategias
            .last()
            .and_then(|e| e.clase_destino)
            .or_else(|| {
                self.discos_destino
                    .as_ref()
                    .and_then(|d| d.discos.first())
                    .map(|d| d.clase)
            })
    }
}

/// Lo que se entrega a la interfaz: todas las tareas, en el orden en que se
/// añadieron.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Instantanea {
    /// Generación global: la mayor de las tareas (o la de la última vez que
    /// se quitó una).
    pub generacion: u64,
    /// Tareas.
    pub tareas: Vec<InstantaneaTarea>,
}

impl Instantanea {
    /// Una tarea por su identificador.
    pub fn tarea(&self, id: IdTarea) -> Option<&InstantaneaTarea> {
        self.tareas.iter().find(|t| t.id == id)
    }
}

/// Una tarea dentro del estado.
#[derive(Debug)]
struct Seguida {
    vista: InstantaneaTarea,
    /// Último `progreso`, para refrescar las cifras fuera de su ritmo (cambio
    /// de estado, fin).
    ultimo_progreso: Option<Progreso>,
    /// `ms` del último refresco de las cifras.
    ms_cifras: Option<u64>,
    /// Historia de la velocidad (se guarda siempre: es pequeña y así el
    /// gráfico sale completo al abrir el nivel 2).
    historia: Arc<HistoriaVelocidad>,
    grafico: bool,
    eventos: VecDeque<Evento>,
    // --- R4: la cola de la copia ---
    /// La última instantánea `cola` (se guarda siempre; va en la vista solo
    /// con la cola pedida).
    cola: Option<Arc<EstadoCola>>,
    ver_cola: bool,
    // --- fin R4 ---
}

/// Estado de todas las tareas.
#[derive(Debug, Default)]
pub struct EstadoTareas {
    tareas: Vec<Seguida>,
    generacion: u64,
}

impl EstadoTareas {
    /// Estado vacío.
    pub fn nuevo() -> Self {
        Self::default()
    }

    /// Empieza a seguir una tarea (si no se seguía ya). Cuenta como cambio
    /// urgente: la tarjeta sale enseguida.
    pub fn anadir(&mut self, id: IdTarea) -> Cambio {
        if self.posicion(id).is_some() {
            return Cambio::Ninguno;
        }
        self.generacion += 1;
        let mut vista = InstantaneaTarea::nueva(id);
        vista.generacion = self.generacion;
        self.tareas.push(Seguida {
            vista,
            ultimo_progreso: None,
            ms_cifras: None,
            historia: Arc::default(),
            grafico: false,
            eventos: VecDeque::new(),
            // --- R4 ---
            cola: None,
            ver_cola: false,
            // --- fin R4 ---
        });
        Cambio::Urgente
    }

    /// Deja de seguir una tarea (la tarjeta se cerró).
    pub fn quitar(&mut self, id: IdTarea) -> Cambio {
        match self.posicion(id) {
            Some(i) => {
                self.tareas.remove(i);
                self.generacion += 1;
                Cambio::Urgente
            }
            None => Cambio::Ninguno,
        }
    }

    /// Ids de las tareas seguidas, en orden.
    pub fn ids(&self) -> impl Iterator<Item = IdTarea> + '_ {
        self.tareas.iter().map(|t| t.vista.id)
    }

    /// Número de tareas seguidas.
    pub fn len(&self) -> usize {
        self.tareas.len()
    }

    /// `true` sin tareas.
    pub fn is_empty(&self) -> bool {
        self.tareas.is_empty()
    }

    fn posicion(&self, id: IdTarea) -> Option<usize> {
        self.tareas.iter().position(|t| t.vista.id == id)
    }

    /// Pide (o deja de pedir) la historia de la velocidad en las
    /// instantáneas de una tarea: solo hace falta con el nivel 2 abierto.
    pub fn mostrar_grafico(&mut self, id: IdTarea, si: bool) -> Cambio {
        let Some(i) = self.posicion(id) else {
            return Cambio::Ninguno;
        };
        let t = &mut self.tareas[i];
        if t.grafico == si {
            return Cambio::Ninguno;
        }
        t.grafico = si;
        t.vista.historia = si.then(|| Arc::clone(&t.historia));
        self.generacion += 1;
        t.vista.generacion = self.generacion;
        Cambio::Normal
    }

    // --- R4: la cola de la copia ---
    /// Pide (o deja de pedir) la instantánea de la cola en las de una tarea:
    /// solo hace falta con el panel de la cola a la vista. Sin pedirla, una
    /// cola nueva solo cuenta como cambio si mueve los carriles.
    pub fn mostrar_cola(&mut self, id: IdTarea, si: bool) -> Cambio {
        let Some(i) = self.posicion(id) else {
            return Cambio::Ninguno;
        };
        let t = &mut self.tareas[i];
        if t.ver_cola == si {
            return Cambio::Ninguno;
        }
        t.ver_cola = si;
        t.vista.cola = if si { t.cola.clone() } else { None };
        self.generacion += 1;
        t.vista.generacion = self.generacion;
        Cambio::Normal
    }
    // --- fin R4 ---

    /// La tarea seguida, tal como saldría en una instantánea.
    pub fn tarea(&self, id: IdTarea) -> Option<&InstantaneaTarea> {
        self.posicion(id).map(|i| &self.tareas[i].vista)
    }

    /// Últimos eventos guardados de una tarea (como mucho
    /// [`MAX_EVENTOS_GUARDADOS`]), del más antiguo al más reciente.
    pub fn eventos(&self, id: IdTarea) -> Option<impl ExactSizeIterator<Item = &Evento>> {
        self.posicion(id).map(|i| self.tareas[i].eventos.iter())
    }

    /// Instantánea de todas las tareas.
    pub fn instantanea(&self) -> Instantanea {
        Instantanea {
            generacion: self.generacion,
            tareas: self.tareas.iter().map(|t| t.vista.clone()).collect(),
        }
    }

    /// Pliega un evento de la tarea `id` (que se empieza a seguir si no se
    /// seguía).
    pub fn plegar(&mut self, id: IdTarea, evento: &Evento) -> Cambio {
        let nueva = self.anadir(id);
        let Some(i) = self.posicion(id) else {
            return Cambio::Ninguno;
        };
        let t = &mut self.tareas[i];
        // --- R4: las instantáneas de la cola no se guardan para exportar:
        // cada una lleva hasta 1 200 rutas (~100 kB) y salen cuatro por
        // segundo, así que llenarían la memoria. La última va en la vista.
        if !matches!(evento.cuerpo, CuerpoEvento::Cola(_)) {
            if t.eventos.len() >= MAX_EVENTOS_GUARDADOS {
                t.eventos.pop_front();
            }
            t.eventos.push_back(evento.clone());
        }
        // --- fin R4 ---
        t.vista.eventos_total += 1;
        let cambio = t.plegar(evento).max(nueva);
        if cambio != Cambio::Ninguno {
            self.generacion += 1;
            t.vista.generacion = self.generacion;
            t.vista.ms = evento.ms;
        }
        cambio
    }
}

impl Seguida {
    fn plegar(&mut self, evento: &Evento) -> Cambio {
        let v = &mut self.vista;
        match &evento.cuerpo {
            CuerpoEvento::Inicio {
                operacion,
                origenes,
                destino,
                reanudada,
                backend,
                hilos,
                discos_origenes,
                discos_destino,
                ..
            } => {
                v.operacion = Some(*operacion);
                v.origenes = Arc::new(origenes.clone());
                v.destino = Some(destino.clone());
                v.reanudada = *reanudada;
                v.backend.clone_from(backend);
                v.hilos = *hilos;
                v.discos_origenes = Arc::new(discos_origenes.clone());
                v.discos_destino = discos_destino.clone().map(Arc::new);
                Cambio::Urgente
            }
            CuerpoEvento::Escaneo {
                ficheros,
                carpetas,
                bytes,
                terminado,
            } => {
                v.escaneo = Escaneo {
                    ficheros: *ficheros,
                    carpetas: *carpetas,
                    bytes: *bytes,
                    terminado: *terminado,
                };
                Cambio::Normal
            }
            CuerpoEvento::Estrategia {
                accion,
                motivo,
                clase_origen,
                clase_destino,
                ..
            } => {
                let e = EstrategiaVista {
                    accion: *accion,
                    motivo: *motivo,
                    clase_origen: *clase_origen,
                    clase_destino: *clase_destino,
                };
                if v.estrategias.contains(&e) || v.estrategias.len() >= MAX_ESTRATEGIAS {
                    return Cambio::Ninguno;
                }
                Arc::make_mut(&mut v.estrategias).push(e);
                Cambio::Normal
            }
            CuerpoEvento::Progreso(p) => {
                self.plegar_progreso(evento.ms, p);
                Cambio::Normal
            }
            CuerpoEvento::ConflictoResuelto { identicos, .. } => {
                v.conflictos_resueltos += 1;
                if *identicos {
                    v.identicos += 1;
                }
                Cambio::Normal
            }
            CuerpoEvento::ConflictoPendiente {
                id,
                ruta,
                destino,
                origen,
                existente,
            } => {
                v.conflictos_pendientes += 1;
                if v.conflictos.len() < MAX_CONFLICTOS_GUARDADOS {
                    Arc::make_mut(&mut v.conflictos).push(ConflictoVista {
                        id: *id,
                        ruta: ruta.clone(),
                        destino: destino.clone(),
                        origen: origen.clone(),
                        existente: existente.clone(),
                    });
                }
                Cambio::Urgente
            }
            CuerpoEvento::ConflictoDecidido {
                id,
                decision,
                para_todos,
            } => {
                if *para_todos {
                    // El motor aplica la decisión a todos los aparcados y a
                    // los que vengan.
                    v.decision_para_todos = Some(*decision);
                    v.conflictos_pendientes = 0;
                    v.conflictos = Arc::default();
                } else {
                    v.conflictos_pendientes = v.conflictos_pendientes.saturating_sub(1);
                    if let Some(i) = v.conflictos.iter().position(|c| c.id == *id) {
                        Arc::make_mut(&mut v.conflictos).remove(i);
                    }
                }
                Cambio::Normal
            }
            CuerpoEvento::Reintento { .. } => {
                v.reintentos += 1;
                Cambio::Normal
            }
            CuerpoEvento::Error { error } => {
                v.errores_total += 1;
                if v.errores.len() < MAX_ERRORES_GUARDADOS {
                    Arc::make_mut(&mut v.errores).push(error.clone());
                }
                Cambio::Urgente
            }
            CuerpoEvento::Aviso {
                aviso,
                ruta,
                texto,
                datos,
            } => {
                v.avisos_total += 1;
                if v.avisos.len() < MAX_AVISOS_GUARDADOS {
                    Arc::make_mut(&mut v.avisos).push(AvisoVista {
                        ms: evento.ms,
                        tipo: *aviso,
                        ruta: ruta.clone(),
                        texto: texto.clone(),
                        datos: *datos,
                    });
                }
                Cambio::Normal
            }
            CuerpoEvento::Estado { estado, disco } => {
                let disco = disco.clone().filter(|_| *estado == EstadoTarea::EnCola);
                if v.estado == *estado && v.disco_en_cola == disco {
                    return Cambio::Ninguno;
                }
                v.estado = *estado;
                v.disco_en_cola = disco;
                if *estado != EstadoTarea::SinEspacio {
                    v.espacio = None;
                }
                self.refrescar_cifras(evento.ms);
                Cambio::Urgente
            }
            CuerpoEvento::EspacioInsuficiente {
                destino,
                necesario,
                libre,
            } => {
                v.espacio = Some(EspacioVista {
                    destino: destino.clone(),
                    necesario: *necesario,
                    libre: *libre,
                });
                Cambio::Urgente
            }
            CuerpoEvento::VistaPrevia(resumen) => {
                v.vista_previa = Some(*resumen);
                Cambio::Normal
            }
            // --- R6: turnos entre copias ---
            CuerpoEvento::Turno { espera, por } => {
                let turno = espera.map(|espera| TurnoVista {
                    espera,
                    por: por
                        .as_deref()
                        .and_then(|p| u64::from_str_radix(p, 16).ok())
                        .map(IdTarea),
                });
                if v.turno == turno {
                    return Cambio::Ninguno;
                }
                v.turno = turno;
                Cambio::Urgente
            }
            // --- fin R6 ---
            CuerpoEvento::Fin(informe) => {
                v.estado = informe.estado;
                v.informe = Some(Arc::new(informe.clone()));
                v.conflictos_pendientes = 0;
                v.conflictos = Arc::default();
                v.espacio = None;
                v.disco_en_cola = None;
                // --- R6 ---
                v.turno = None;
                // --- fin R6 ---
                self.refrescar_cifras(evento.ms);
                Cambio::Urgente
            }
            // --- R1 ---
            CuerpoEvento::Cola(c) => {
                // --- R4: la cola entera, para el panel ---
                let cola = Arc::new(c.clone());
                let a_la_vista = self.ver_cola;
                if a_la_vista {
                    v.cola = Some(Arc::clone(&cola));
                }
                self.cola = Some(cola);
                // --- fin R4 ---
                let nuevos = carriles(c);
                if v.carriles == nuevos {
                    // --- R4 ---
                    return if a_la_vista {
                        Cambio::Normal
                    } else {
                        Cambio::Ninguno
                    };
                }
                v.carriles = nuevos;
                Cambio::Normal
            }
            // --- fin R1 ---
            // `plan` y `fichero_terminado` solo van al registro (nivel 3); los
            // tipos que traigan versiones futuras del motor, también.
            _ => Cambio::Ninguno,
        }
    }

    fn plegar_progreso(&mut self, ms: u64, p: &Progreso) {
        let v = &mut self.vista;
        let fase_cambia = v.fase != p.fase;
        v.fase = p.fase;
        let permil = if p.bytes_total > 0 {
            crate::formato::permil(p.bytes_hechos, p.bytes_total)
        } else {
            crate::formato::permil(p.ficheros_hechos, p.ficheros_total)
        };
        v.barra = Barra {
            bytes_hechos: p.bytes_hechos,
            bytes_total: p.bytes_total,
            ficheros_hechos: p.ficheros_hechos,
            ficheros_total: p.ficheros_total,
            bytes_verificados: p.bytes_verificados,
            total_definitivo: p.total_definitivo,
            permil,
        };
        v.metricas = p.motor;
        // --- R3: con qué limitaba y las capacidades, para la franja y las
        // líneas discontinuas ---
        let (lectura, escritura, _) = capacidades(p);
        Arc::make_mut(&mut self.historia).anotar_muestra(Muestra {
            ms,
            velocidad: p.velocidad,
            limita: p.limita,
            lectura,
            escritura,
        });
        if self.grafico {
            v.historia = Some(Arc::clone(&self.historia));
        }
        self.ultimo_progreso = Some(p.clone());
        let toca = self
            .ms_cifras
            .is_none_or(|anterior| ms.saturating_sub(anterior) >= INTERVALO_CIFRAS_MS);
        if toca || fase_cambia {
            self.refrescar_cifras(ms);
        }
    }

    /// Copia las cifras del último `progreso` a la vista.
    fn refrescar_cifras(&mut self, ms: u64) {
        let Some(p) = &self.ultimo_progreso else {
            return;
        };
        self.ms_cifras = Some(ms);
        // --- R3 ---
        let (capacidad_lectura, capacidad_escritura, coste_por_fichero_us) = capacidades(p);
        self.vista.cifras = Cifras {
            velocidad: p.velocidad,
            restante: restante::elegir(p.restante_s, p.restante_minimo_s),
            restante_s: p.restante_s,
            ficheros_hechos: p.ficheros_hechos,
            ficheros_total: p.ficheros_total,
            bytes_hechos: p.bytes_hechos,
            bytes_total: p.bytes_total,
            bytes_verificados: p.bytes_verificados,
            fichero_actual: p.fichero_actual.clone(),
            limita: p.limita,
            // --- R3 ---
            capacidad_lectura,
            capacidad_escritura,
            coste_por_fichero_us,
        };
    }
}
