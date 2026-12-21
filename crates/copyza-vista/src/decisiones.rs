// SPDX-License-Identifier: GPL-3.0-or-later

//! Conflictos y errores sin ventanas modales (fase3 §4.3, paquete E), sin
//! Slint.
//!
//! - **Qué decisión y con qué alcance**: cada botón del panel es una
//!   [`Decision`] con un [`Alcance`] («para este», «para todos los de esta
//!   copia» o «recordar siempre»). [`orden`] lo traduce a lo que recibe el
//!   `Mando` (`decidir(id, decisión, para_todos)`) y, con «recordar siempre»,
//!   a la [`Resolucion`] que se guarda como política por defecto.
//! - **A quién se manda**: el trait [`Decisor`], que implementa el `Mando` del
//!   motor y que los tests sustituyen por uno falso.
//! - **Política recordada**: [`Recordadas`] guarda en memoria la política que
//!   eligió el usuario (la siguiente copia ya la usa) y la escribe en
//!   `ajustes.json` (las siguientes sesiones también).
//! - **Lista virtual**: [`ListaConflictos`] compara la lista de conflictos de
//!   cada instantánea con la que enseña el panel y devuelve solo los cambios
//!   (quitar una fila, añadir las nuevas al final). Así, aplicar una
//!   instantánea cuesta lo que cambió, no lo que hay: con 1 000 conflictos,
//!   un conflicto nuevo es una fila añadida.
//! - **Reintentar los fallidos**: [`reintentos`] agrupa los ficheros que
//!   fallaron en tareas nuevas, una por carpeta de destino.
//! - **Textos**: resumen («3 conflictos, 2 errores»), cada lado de un
//!   conflicto (tamaño y fecha) y el aviso de `esperando_decisiones`.

use std::collections::{BTreeMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use copyza_core::{
    DatosLado, Decision, Destino, ErrorCopia, ErrorMotor, EstadoTarea, IdConflicto, Mando,
    Operacion, Resolucion,
};

use crate::ajustes;
use crate::estado::{ConflictoVista, Instantanea, InstantaneaTarea};
use crate::formato::{self, Idioma};
use crate::textos;

// ---------------------------------------------------------------------------
// Decisiones
// ---------------------------------------------------------------------------

/// A qué conflictos se aplica una decisión.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Alcance {
    /// Solo a este conflicto.
    Este,
    /// A todos los de esta copia: los pendientes y los que vengan
    /// (`para_todos` del motor, que lo guarda en el diario).
    TodosDeEstaCopia,
    /// Como [`Alcance::TodosDeEstaCopia`] y, además, se guarda como política
    /// por defecto de las copias siguientes.
    Siempre,
}

/// Lo que hay que hacer al pulsar un botón del panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Orden {
    /// Conflicto sobre el que se pulsó (con `para_todos`, el motor lo usa
    /// solo para el evento `conflicto_decidido`).
    pub id: IdConflicto,
    /// Decisión.
    pub decision: Decision,
    /// `true` si vale para todos los de esta copia.
    pub para_todos: bool,
    /// Política que hay que recordar para las copias siguientes, si la hay.
    pub recordar: Option<Resolucion>,
}

/// La orden de un botón: decisión `decision` con alcance `alcance` sobre el
/// conflicto `id`.
pub fn orden(id: IdConflicto, decision: Decision, alcance: Alcance) -> Orden {
    Orden {
        id,
        decision,
        para_todos: alcance != Alcance::Este,
        recordar: (alcance == Alcance::Siempre).then(|| resolucion(decision)),
    }
}

/// La política que equivale a una decisión.
pub fn resolucion(d: Decision) -> Resolucion {
    match d {
        Decision::Saltar => Resolucion::Saltar,
        Decision::Reemplazar => Resolucion::Reemplazar,
        Decision::ReemplazarSiMasNuevo => Resolucion::ReemplazarSiMasNuevo,
        Decision::ConservarAmbos => Resolucion::ConservarAmbos,
    }
}

/// Las cuatro decisiones, en el orden de los botones del panel. El índice es
/// el código que usa la interfaz ([`decision_de_codigo`]).
pub const DECISIONES: [Decision; 4] = [
    Decision::Saltar,
    Decision::Reemplazar,
    Decision::ReemplazarSiMasNuevo,
    Decision::ConservarAmbos,
];

/// La decisión de un botón por su código (índice en [`DECISIONES`]).
pub fn decision_de_codigo(codigo: i32) -> Option<Decision> {
    usize::try_from(codigo)
        .ok()
        .and_then(|i| DECISIONES.get(i).copied())
}

/// El alcance por su código: 0 este, 1 todos los de esta copia, 2 siempre.
pub fn alcance_de_codigo(codigo: i32) -> Option<Alcance> {
    match codigo {
        0 => Some(Alcance::Este),
        1 => Some(Alcance::TodosDeEstaCopia),
        2 => Some(Alcance::Siempre),
        _ => None,
    }
}

/// Quien recibe las decisiones: el `Mando` de la tarea o, en los tests, uno
/// falso que las apunta.
pub trait Decisor {
    /// Responde a un conflicto (como `Mando::decidir`).
    fn decidir(
        &self,
        id: IdConflicto,
        decision: Decision,
        para_todos: bool,
    ) -> Result<(), ErrorMotor>;
}

impl Decisor for Mando {
    fn decidir(
        &self,
        id: IdConflicto,
        decision: Decision,
        para_todos: bool,
    ) -> Result<(), ErrorMotor> {
        Mando::decidir(self, id, decision, para_todos)
    }
}

/// Manda la orden al decisor. Lo que haya que recordar lo hace quien llama
/// (con [`Recordadas`]), porque escribir `ajustes.json` es E/S.
pub fn enviar(decisor: &dyn Decisor, o: &Orden) -> Result<(), ErrorMotor> {
    decisor.decidir(o.id, o.decision, o.para_todos)
}

// ---------------------------------------------------------------------------
// Política recordada
// ---------------------------------------------------------------------------

/// La política de conflictos que el usuario eligió con «recordar siempre».
///
/// Se clona barato y se comparte entre el hilo de la interfaz (que la cambia
/// y la lee al lanzar cada copia) y el de servicios (que la guarda). Mientras
/// no se recuerde nada, manda la de los ajustes ([`Recordadas::politica`]).
#[derive(Debug, Clone, Default)]
pub struct Recordadas {
    elegida: Arc<Mutex<Option<Resolucion>>>,
    ruta: Option<PathBuf>,
}

impl Recordadas {
    /// Sin nada recordado; [`Recordadas::guardar`] escribe en `ruta`
    /// (`None`: no se guarda en disco).
    pub fn nueva(ruta: Option<PathBuf>) -> Self {
        Self {
            elegida: Arc::default(),
            ruta,
        }
    }

    /// Con la ruta de `ajustes.json` de este sistema.
    pub fn por_defecto() -> Self {
        Self::nueva(ajustes::ruta_por_defecto())
    }

    /// Dónde se guarda.
    pub fn ruta(&self) -> Option<&Path> {
        self.ruta.as_deref()
    }

    /// La política de la siguiente copia: la recordada o, si no hay, `base`
    /// (la de los ajustes con los que arrancó la aplicación).
    pub fn politica(&self, base: Resolucion) -> Resolucion {
        self.elegida
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .unwrap_or(base)
    }

    /// Lo recordado en esta sesión, si hay algo.
    pub fn elegida(&self) -> Option<Resolucion> {
        *self.elegida.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Recuerda `r` en memoria: la siguiente copia ya la usa. No hace E/S.
    pub fn recordar(&self, r: Resolucion) {
        *self.elegida.lock().unwrap_or_else(PoisonError::into_inner) = Some(r);
    }

    /// Escribe lo recordado en `ajustes.json` (relee el fichero para no pisar
    /// otros ajustes que hayan cambiado). Hace E/S: llamar desde el hilo de
    /// servicios. Sin ruta o sin nada recordado, no hace nada.
    pub fn guardar(&self) -> io::Result<()> {
        let (Some(ruta), Some(r)) = (self.ruta.as_deref(), self.elegida()) else {
            return Ok(());
        };
        let mut a = ajustes::cargar(ruta).ajustes;
        a.conflictos = r;
        ajustes::guardar(ruta, &a)
    }
}

// ---------------------------------------------------------------------------
// Lista virtual de conflictos
// ---------------------------------------------------------------------------

/// Un cambio en las filas del panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CambioLista {
    /// Quitar la fila `n` (vienen de mayor a menor, así que los índices
    /// siguen valiendo al aplicarlos en orden).
    Quitar(usize),
    /// Añadir estos conflictos al final.
    Anadir(Vec<ConflictoVista>),
    /// Quitar todas las filas.
    Vaciar,
}

/// Las filas que enseña el panel de una tarea y lo que el usuario ya decidió
/// sin que el motor lo haya confirmado todavía.
///
/// Los conflictos llegan en orden y solo se van (decididos), así que la lista
/// del panel siempre es una subsecuencia de la de la instantánea: basta un
/// recorrido para saber qué filas quitar y cuáles añadir al final. Si la
/// instantánea es la misma que la anterior (el mismo `Arc`), ni eso.
#[derive(Debug, Default)]
pub struct ListaConflictos {
    ids: Vec<IdConflicto>,
    decididos: HashSet<IdConflicto>,
    todos: bool,
    ultima: Option<Arc<Vec<ConflictoVista>>>,
}

impl ListaConflictos {
    /// Vacía.
    pub fn nueva() -> Self {
        Self::default()
    }

    /// Filas que enseña.
    pub fn filas(&self) -> usize {
        self.ids.len()
    }

    /// Identificador de la fila `n`.
    pub fn id(&self, n: usize) -> Option<IdConflicto> {
        self.ids.get(n).copied()
    }

    /// `true` si ya se decidió algo «para todos» en esta copia.
    pub fn todos_decididos(&self) -> bool {
        self.todos
    }

    /// Decididos aquí que el motor aún no ha confirmado: el contador de
    /// pendientes de la instantánea todavía los cuenta.
    pub fn sin_confirmar(&self) -> u64 {
        self.decididos.len() as u64
    }

    /// Pendientes que hay que enseñar: los de la instantánea menos los ya
    /// decididos aquí.
    pub fn pendientes(&self, de_la_instantanea: u64) -> u64 {
        if self.todos {
            0
        } else {
            de_la_instantanea.saturating_sub(self.sin_confirmar())
        }
    }

    /// Lleva las filas a la lista `conflictos` de una instantánea y devuelve
    /// los cambios que hay que hacer en el modelo.
    pub fn actualizar(&mut self, conflictos: &Arc<Vec<ConflictoVista>>) -> Vec<CambioLista> {
        if self
            .ultima
            .as_ref()
            .is_some_and(|u| Arc::ptr_eq(u, conflictos))
        {
            return Vec::new();
        }
        self.ultima = Some(Arc::clone(conflictos));
        if self.todos {
            return self.vaciar().into_iter().collect();
        }
        // Lo decidido que el motor ya confirmó ya no viene: se olvida.
        if !self.decididos.is_empty() {
            let presentes: HashSet<IdConflicto> = conflictos.iter().map(|c| c.id).collect();
            self.decididos.retain(|id| presentes.contains(id));
        }
        let nuevos: Vec<&ConflictoVista> = conflictos
            .iter()
            .filter(|c| !self.decididos.contains(&c.id))
            .collect();

        let mut quitar = Vec::new();
        let mut j = 0;
        for (i, id) in self.ids.iter().enumerate() {
            if nuevos.get(j).is_some_and(|c| c.id == *id) {
                j += 1;
            } else {
                quitar.push(i);
            }
        }
        let mut cambios: Vec<CambioLista> = Vec::new();
        if quitar.len() == self.ids.len() && !self.ids.is_empty() {
            cambios.push(CambioLista::Vaciar);
            self.ids.clear();
        } else {
            for &i in quitar.iter().rev() {
                self.ids.remove(i);
                cambios.push(CambioLista::Quitar(i));
            }
        }
        let resto = nuevos.get(j..).unwrap_or_default();
        if !resto.is_empty() {
            self.ids.extend(resto.iter().map(|c| c.id));
            cambios.push(CambioLista::Anadir(
                resto.iter().map(|c| (*c).clone()).collect(),
            ));
        }
        cambios
    }

    /// El usuario decidió el conflicto `id` solo para él: devuelve la fila
    /// que hay que quitar (si estaba).
    pub fn decidido(&mut self, id: IdConflicto) -> Option<usize> {
        self.decididos.insert(id);
        let i = self.ids.iter().position(|x| *x == id)?;
        self.ids.remove(i);
        Some(i)
    }

    /// El usuario decidió para todos los de esta copia: no queda ninguno ni
    /// vendrá ninguno. Devuelve [`CambioLista::Vaciar`] si había filas.
    pub fn decididos_todos(&mut self) -> Option<CambioLista> {
        self.todos = true;
        self.vaciar()
    }

    fn vaciar(&mut self) -> Option<CambioLista> {
        if self.ids.is_empty() {
            None
        } else {
            self.ids.clear();
            Some(CambioLista::Vaciar)
        }
    }
}

// ---------------------------------------------------------------------------
// Reintentar los fallidos
// ---------------------------------------------------------------------------

/// Una tarea nueva con ficheros que fallaron.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reintento {
    /// La operación de la tarea original.
    pub operacion: Operacion,
    /// Ficheros (o carpetas) de origen que fallaron.
    pub origenes: Vec<PathBuf>,
    /// Dónde van.
    pub destino: Destino,
}

/// `true` si la tarea terminó con errores que se pueden reintentar.
pub fn se_puede_reintentar(t: &InstantaneaTarea) -> bool {
    t.terminada() && t.operacion != Some(Operacion::Verificar) && !errores_de(t).is_empty()
}

/// Todos los errores de la tarea: los del informe final (están todos) o, si
/// aún no terminó, los guardados.
fn errores_de(t: &InstantaneaTarea) -> &[ErrorCopia] {
    t.informe
        .as_ref()
        .map_or(t.errores.as_slice(), |i| i.errores.as_slice())
}

/// Las tareas nuevas que reintentan los ficheros que fallaron en `t`: una
/// por carpeta de destino, con la misma operación. Un fichero cuyo destino
/// tiene otro nombre (p. ej. «conservar ambos») va en una tarea propia con
/// [`Destino::Ruta`].
///
/// El destino de cada fichero es el que trae su error; si no lo trae (falló
/// antes de planificarse), se calcula con los orígenes y el destino de la
/// tarea, que en la interfaz siempre es una carpeta. Los que no cuelgan de
/// ningún origen no se pueden ubicar y se dejan fuera.
pub fn reintentos(t: &InstantaneaTarea) -> Vec<Reintento> {
    let operacion = match t.operacion {
        Some(Operacion::Verificar) => return Vec::new(),
        Some(op) => op,
        None => Operacion::Copiar,
    };
    let mut por_carpeta: BTreeMap<PathBuf, Vec<PathBuf>> = BTreeMap::new();
    let mut sueltos: Vec<Reintento> = Vec::new();
    let mut vistos: HashSet<&Path> = HashSet::new();
    for e in errores_de(t) {
        let origen = e.ruta.ruta();
        if !vistos.insert(origen) {
            continue;
        }
        let destino = match &e.destino {
            Some(d) => Some(d.ruta().to_path_buf()),
            None => destino_calculado(t, origen),
        };
        let Some(destino) = destino else { continue };
        let carpeta = destino.parent().filter(|p| !p.as_os_str().is_empty());
        match carpeta {
            Some(c) if destino.file_name() == origen.file_name() => {
                por_carpeta
                    .entry(c.to_path_buf())
                    .or_default()
                    .push(origen.to_path_buf());
            }
            _ => sueltos.push(Reintento {
                operacion,
                origenes: vec![origen.to_path_buf()],
                destino: Destino::Ruta(destino),
            }),
        }
    }
    let mut v: Vec<Reintento> = por_carpeta
        .into_iter()
        .map(|(carpeta, origenes)| Reintento {
            operacion,
            origenes,
            destino: Destino::Carpeta(carpeta),
        })
        .collect();
    v.extend(sueltos);
    v
}

/// Destino de `origen` en una copia de los orígenes de `t` dentro de su
/// carpeta de destino.
fn destino_calculado(t: &InstantaneaTarea, origen: &Path) -> Option<PathBuf> {
    let destino = t.destino.as_ref()?.ruta();
    t.origenes.iter().find_map(|o| {
        let o = o.ruta();
        if !origen.starts_with(o) {
            return None;
        }
        let base = o.parent().unwrap_or(Path::new(""));
        origen.strip_prefix(base).ok().map(|rel| destino.join(rel))
    })
}

/// Ficheros que reintentan unos reintentos.
pub fn ficheros_de(r: &[Reintento]) -> usize {
    r.iter().map(|x| x.origenes.len()).sum()
}

// ---------------------------------------------------------------------------
// Aviso al final y bandeja
// ---------------------------------------------------------------------------

/// Conflictos de las tareas que solo esperan al usuario
/// (`esperando_decisiones`), para la bandeja y las notificaciones (paquete
/// G): cero si ninguna espera.
pub fn esperan_decisiones(inst: &Instantanea) -> u64 {
    inst.tareas
        .iter()
        .filter(|t| t.estado == EstadoTarea::EsperandoDecisiones)
        .map(|t| t.conflictos_pendientes.max(1))
        .sum()
}

/// El aviso de una tarea que terminó todo lo demás y espera decisiones.
pub fn aviso_esperando(pendientes: u64, idioma: Idioma) -> String {
    let n = formato::entero(pendientes, idioma);
    match (idioma, pendientes) {
        (Idioma::Es, 1) => {
            "Todo lo demás está copiado. Falta decidir qué hacer con 1 conflicto.".to_owned()
        }
        (Idioma::Es, _) => {
            format!("Todo lo demás está copiado. Falta decidir qué hacer con {n} conflictos.")
        }
        (Idioma::En, 1) => {
            "Everything else is copied. 1 conflict is waiting for your decision.".to_owned()
        }
        (Idioma::En, _) => {
            format!("Everything else is copied. {n} conflicts are waiting for your decision.")
        }
    }
}

// ---------------------------------------------------------------------------
// Textos del panel
// ---------------------------------------------------------------------------

/// «3 conflictos, 2 errores»; «Sin conflictos ni errores» si no hay nada.
pub fn resumen(conflictos: u64, errores: u64, idioma: Idioma) -> String {
    let n = |x: u64| formato::entero(x, idioma);
    let c = match (idioma, conflictos) {
        (_, 0) => None,
        (Idioma::Es, 1) => Some("1 conflicto".to_owned()),
        (Idioma::Es, x) => Some(format!("{} conflictos", n(x))),
        (Idioma::En, 1) => Some("1 conflict".to_owned()),
        (Idioma::En, x) => Some(format!("{} conflicts", n(x))),
    };
    let e = match (idioma, errores) {
        (_, 0) => None,
        (Idioma::Es, 1) => Some("1 error".to_owned()),
        (Idioma::Es, x) => Some(format!("{} errores", n(x))),
        (Idioma::En, 1) => Some("1 error".to_owned()),
        (Idioma::En, x) => Some(format!("{} errors", n(x))),
    };
    match (c, e) {
        (Some(c), Some(e)) => format!("{c}, {e}"),
        (Some(c), None) => c,
        (None, Some(e)) => e,
        (None, None) => match idioma {
            Idioma::Es => "Sin conflictos ni errores".to_owned(),
            Idioma::En => "No conflicts or errors".to_owned(),
        },
    }
}

/// «Y 2 345 más: saldrán al decidir estos»; vacío si se enseñan todos.
pub fn mas(pendientes: u64, en_lista: u64, idioma: Idioma) -> String {
    let resto = pendientes.saturating_sub(en_lista);
    if resto == 0 {
        return String::new();
    }
    let n = formato::entero(resto, idioma);
    match idioma {
        Idioma::Es => format!("Y {n} más: decide para todos o en la siguiente copia"),
        Idioma::En => format!("And {n} more: decide for all, or in the next copy"),
    }
}

/// «Y 1 234 errores más en el informe»; vacío si se ven todos.
pub fn mas_errores(total: u64, en_lista: u64, idioma: Idioma) -> String {
    let resto = total.saturating_sub(en_lista);
    if resto == 0 {
        return String::new();
    }
    let n = formato::entero(resto, idioma);
    match idioma {
        Idioma::Es => format!("Y {n} más en el informe de la copia"),
        Idioma::En => format!("And {n} more in the copy report"),
    }
}

/// «Reintentando 3 ficheros en una copia nueva».
pub fn aviso_reintento(ficheros: usize, tareas: usize, idioma: Idioma) -> String {
    let f = formato::entero(ficheros as u64, idioma);
    match (idioma, ficheros, tareas) {
        (Idioma::Es, 0, _) => "No hay ficheros que se puedan reintentar.".to_owned(),
        (Idioma::En, 0, _) => "There are no files that can be retried.".to_owned(),
        (Idioma::Es, 1, _) => "Reintentando 1 fichero en una copia nueva.".to_owned(),
        (Idioma::Es, _, 1) => format!("Reintentando {f} ficheros en una copia nueva."),
        (Idioma::Es, _, t) => format!("Reintentando {f} ficheros en {t} copias nuevas."),
        (Idioma::En, 1, _) => "Retrying 1 file in a new copy.".to_owned(),
        (Idioma::En, _, 1) => format!("Retrying {f} files in a new copy."),
        (Idioma::En, _, t) => format!("Retrying {f} files in {t} new copies."),
    }
}

/// Nombre del fichero de una ruta (o la ruta entera si no tiene).
pub fn nombre(ruta: &Path) -> String {
    ruta.file_name().map_or_else(
        || ruta.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// Un lado de un conflicto: «1,2 MB · 21/12/2026 14:03 UTC».
pub fn lado(d: &DatosLado, idioma: Idioma) -> String {
    let tamano = formato::bytes(d.tamano, idioma);
    match d.modificado_ms {
        Some(ms) => format!("{tamano} · {}", fecha(ms, idioma)),
        None => tamano,
    }
}

/// Qué lado es más nuevo, para decidir «reemplazar si es más nuevo».
pub fn comparacion(origen: &DatosLado, existente: &DatosLado, idioma: Idioma) -> String {
    let t = |es: &str, en: &str| match idioma {
        Idioma::Es => es.to_owned(),
        Idioma::En => en.to_owned(),
    };
    match (origen.modificado_ms, existente.modificado_ms) {
        (Some(o), Some(e)) if o > e => {
            t("El que se copia es más nuevo", "The incoming file is newer")
        }
        (Some(o), Some(e)) if o < e => {
            t("El del destino es más nuevo", "The existing file is newer")
        }
        (Some(_), Some(_)) => t(
            "Misma fecha, distinto contenido",
            "Same date, different content",
        ),
        _ => t("No se sabe cuál es más nuevo", "Unknown which one is newer"),
    }
}

/// `true` si el que se copia es más nuevo que el del destino.
pub fn origen_mas_nuevo(origen: &DatosLado, existente: &DatosLado) -> bool {
    matches!((origen.modificado_ms, existente.modificado_ms), (Some(o), Some(e)) if o > e)
}

/// Fecha y hora en UTC (la interfaz no conoce la zona horaria del sistema
/// sin más dependencias): «21/12/2026 14:03 UTC» o «2026-12-21 14:03 UTC».
pub fn fecha(ms: i64, idioma: Idioma) -> String {
    let s = ms.div_euclid(1000);
    let dias = s.div_euclid(86_400);
    let resto = s.rem_euclid(86_400);
    let (a, m, d) = civil(dias);
    let (h, min) = (resto / 3600, (resto % 3600) / 60);
    match idioma {
        Idioma::Es => format!("{d:02}/{m:02}/{a} {h:02}:{min:02} UTC"),
        Idioma::En => format!("{a}-{m:02}-{d:02} {h:02}:{min:02} UTC"),
    }
}

/// Año, mes y día de los días desde 1970-01-01 (algoritmo de Howard
/// Hinnant, calendario gregoriano proléptico).
fn civil(dias: i64) -> (i64, i64, i64) {
    let z = dias + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let a = yoe + era * 400 + i64::from(m <= 2);
    (a, m, d)
}

/// Una fila de error: título (el nombre), qué pasó y qué hacer.
pub fn fila_error(e: &ErrorCopia, idioma: Idioma) -> (String, String, String) {
    let titulo = nombre(e.ruta.ruta());
    let que = format!(
        "{} {}: {}",
        textos::tipo_error(e.tipo, idioma),
        textos::etapa(e.etapa, idioma),
        e.causa
    );
    let sugerencia = textos::sugerencia(e.sugerencia.codigo, idioma).to_owned();
    (titulo, que, sugerencia)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fechas_conocidas() {
        assert_eq!(fecha(0, Idioma::Es), "01/01/1970 00:00 UTC");
        // 2026-12-21 14:03:00 UTC
        assert_eq!(fecha(1_797_861_780_000, Idioma::Es), "21/12/2026 14:03 UTC");
        assert_eq!(fecha(1_797_861_780_000, Idioma::En), "2026-12-21 14:03 UTC");
        // 29 de febrero de un bisiesto.
        assert_eq!(fecha(951_782_400_000, Idioma::Es), "29/02/2000 00:00 UTC");
        assert_eq!(fecha(-1000, Idioma::Es), "31/12/1969 23:59 UTC");
    }

    #[test]
    fn codigos() {
        for (i, d) in DECISIONES.iter().enumerate() {
            assert_eq!(decision_de_codigo(i as i32), Some(*d));
        }
        assert_eq!(decision_de_codigo(4), None);
        assert_eq!(decision_de_codigo(-1), None);
        assert_eq!(alcance_de_codigo(2), Some(Alcance::Siempre));
        assert_eq!(alcance_de_codigo(3), None);
    }
}
