// SPDX-License-Identifier: GPL-3.0-or-later

//! Cola viva de una tarea (`docs/diseno/fase3-rediseno.md`, §2.1-§2.4).
//!
//! Entre el planificador y los ejecutores. El planificador **mete** piezas ya
//! planificadas y los ejecutores **las piden** (modelo de extracción) en vez
//! de recibir lotes empujados por un canal. Por cada grupo de ejecutores (una
//! clave de cola de [`crate::cola_discos`]) hay dos colas:
//!
//! - **Grandes** (`tamano >= Opciones::umbral_pequeno`), con prioridad: por
//!   peso, de mayor a menor (`OrdenCola::Peso`), o en el orden en que llegan
//!   (`OrdenCola::Origen`). Cada ejecutor toma el primero de lo que haya en
//!   ese momento: no se espera al fin del escaneo.
//! - **Grupo de pequeños**, que se copia por lotes (hasta
//!   [`MAX_LOTE_FICHEROS`] o [`MAX_LOTE_BYTES`]) formados **al pedir
//!   trabajo**: un fichero que ya está en el grupo todavía se puede sacar de
//!   él. Siempre en orden de llegada, que es el del escaneo (y el físico en
//!   HDD): el diseño pedía «por peso» fuera de los HDD, pero así los lotes
//!   mezclan ficheros de muchas carpetas y en `pequenos` (100 000 ficheros,
//!   Btrfs) la copia tardaba hasta 3× más (33 s frente a 8-11 s). Entre
//!   pequeños el peso no le importa a nadie; la cercanía en el disco, sí.
//!
//! Los `P` ejecutores de un grupo se reparten en dos **carriles**
//! ([`carril_grandes`]): grandes, 1 si `P ≤ 4` y `P/4` redondeado hacia
//! arriba si es mayor; pequeños, el resto. Con `P = 1` el único ejecutor
//! vacía primero el grupo y luego sigue con los grandes (en un HDD mezclar
//! los dos carriles hace saltar el cabezal). Un carril vacío presta sus
//! ejecutores al otro: cada ejecutor toma de su carril y, si está vacío, del
//! otro.
//!
//! Las órdenes del [`crate::Mando`] (mover, meter o sacar del grupo, quitar,
//! devolver, orden automático) se aplican aquí mismo, con el cerrojo de la
//! cola, sobre lo que aún no ha empezado; los ids que ya salieron de la
//! cola se ignoran. Así valen también con la tarea en pausa o con el
//! planificador esperando sitio.
//!
//! El orden se guarda con **claves fraccionarias** (secuencias de bytes que
//! se comparan en orden lexicográfico): entre dos claves siempre cabe otra,
//! así que mover un fichero delante de otro no renumera nada. Las claves
//! automáticas son el peso (o la llegada) en big-endian; las de un fichero
//! movido a mano quedan entre las de sus vecinos, y los que llegan después
//! se siguen colocando por su clave automática.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use crate::cola_discos::Grupo;
use crate::contexto::{Contexto, Lote, Pieza};
use crate::mando::EstadoMando;
use crate::util::bloquear;
use crate::{EstadoCola, FicheroActivo, FicheroCola, IdFichero, OrdenCola, RutaEvento};

/// Ficheros de un lote del grupo de pequeños, como mucho.
pub(crate) const MAX_LOTE_FICHEROS: usize = 32;
/// Bytes de un lote del grupo de pequeños: se cierra al llegar a esto.
pub(crate) const MAX_LOTE_BYTES: u64 = 8 << 20;
/// Piezas que puede haber esperando en cada una de las dos colas (sumando
/// los grupos) antes de que el planificador espere sitio. Cada pieza ocupa
/// unos cientos de bytes (sus rutas): unos 10 MB por cola.
pub(crate) const MAX_PENDIENTES: usize = 16_384;
/// Grandes que van en el evento `cola`.
const MAX_GRANDES_EVENTO: usize = 500;
/// Pequeños que van en el evento `cola`.
const MAX_PEQUENOS_EVENTO: usize = 200;
/// Apartados que van en el evento `cola`.
const MAX_APARTADOS_EVENTO: usize = 500;

/// Ejecutores del carril de grandes de un grupo de `p` ejecutores
/// (rediseño §2.2). El resto son del carril de pequeños.
pub(crate) fn carril_grandes(p: usize) -> usize {
    if p <= 4 { 1 } else { p.div_ceil(4) }
}

// ---- claves fraccionarias ----

/// Una clave estrictamente entre `a` y `b` (`None`: sin cota superior). Las
/// claves nunca acaban en 0, y esta tampoco: así siempre cabe otra delante.
fn entre(a: &[u8], b: Option<&[u8]>) -> Vec<u8> {
    let mut k = Vec::with_capacity(a.len() + 2);
    let (mut con_b, b) = match b {
        Some(b) => (true, b),
        None => (false, &[][..]),
    };
    let mut i = 0;
    loop {
        if con_b && i >= b.len() {
            // `b` es prefijo de lo que va de `a`: no debería pasar (a < b y
            // ninguna clave acaba en 0). Se deja de acotar por arriba.
            con_b = false;
        }
        let da = u16::from(a.get(i).copied().unwrap_or(0));
        let db = if con_b { u16::from(b[i]) } else { 256 };
        if db > da + 1 {
            // da < media < db ≤ 256: cabe en un byte y no es 0.
            k.push(u8::try_from((da + db) / 2).unwrap_or(u8::MAX));
            return k;
        }
        k.push(u8::try_from(da).unwrap_or(u8::MAX));
        if db != da {
            // Desde aquí `k` ya es menor que `b`.
            con_b = false;
        }
        i += 1;
    }
}

/// `n` claves en orden, estrictamente entre `a` y `b`, repartidas para que
/// crezcan lo menos posible (unos `log2(n)/8` bytes).
fn claves_entre(a: &[u8], b: Option<&[u8]>, n: usize, fuera: &mut Vec<Vec<u8>>) {
    if n == 0 {
        return;
    }
    let m = entre(a, b);
    let izquierda = (n - 1) / 2;
    claves_entre(a, Some(&m), izquierda, fuera);
    fuera.push(m.clone());
    claves_entre(&m, b, n - 1 - izquierda, fuera);
}

/// Clave automática por peso: de mayor a menor tamaño y, a igual tamaño, por
/// llegada.
fn clave_peso(tamano: u64, seq: u64) -> Vec<u8> {
    let mut k = Vec::with_capacity(17);
    k.extend_from_slice(&(u64::MAX - tamano).to_be_bytes());
    k.extend_from_slice(&seq.to_be_bytes());
    k.push(1);
    k
}

/// Clave automática por llegada.
fn clave_llegada(seq: u64) -> Vec<u8> {
    let mut k = Vec::with_capacity(9);
    k.extend_from_slice(&seq.to_be_bytes());
    k.push(1);
    k
}

// ---- estado ----

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lista {
    Grandes,
    Pequenos,
}

/// Clave de una cola: la fraccionaria y el id (por si dos coinciden).
type Clave = (Vec<u8>, IdFichero);

/// Una pieza en una de las colas.
#[derive(Debug)]
struct Elemento {
    pieza: Pieza,
    /// Orden de llegada a la cola.
    seq: u64,
}

impl Elemento {
    fn tamano(&self) -> u64 {
        self.pieza.entrada.estado.tamano
    }

    fn id(&self) -> IdFichero {
        self.pieza.entrada.id
    }

    fn fichero(&self) -> FicheroCola {
        FicheroCola {
            id: self.id(),
            ruta: RutaEvento(self.pieza.entrada.origen.clone()),
            tamano: self.tamano(),
        }
    }
}

#[derive(Debug, Default)]
struct ColaGrupo {
    grandes: BTreeMap<Clave, Elemento>,
    pequenos: BTreeMap<Clave, Elemento>,
    /// Comparaciones con el destino existente: no se ven en la cola ni se
    /// reordenan, y salen antes que nada.
    otros: VecDeque<Lote>,
    bytes_grandes: u64,
    bytes_pequenos: u64,
    /// Despierta a los ejecutores del grupo que esperan trabajo.
    despertar: Arc<Condvar>,
}

impl ColaGrupo {
    fn lista(&mut self, l: Lista) -> (&mut BTreeMap<Clave, Elemento>, &mut u64) {
        match l {
            Lista::Grandes => (&mut self.grandes, &mut self.bytes_grandes),
            Lista::Pequenos => (&mut self.pequenos, &mut self.bytes_pequenos),
        }
    }
}

/// Un fichero que el usuario quitó: dónde estaba, para devolverlo.
#[derive(Debug)]
struct Apartado {
    grupo: usize,
    lista: Lista,
    clave: Vec<u8>,
    elemento: Elemento,
}

#[derive(Debug, Default)]
struct Interno {
    grupos: Vec<ColaGrupo>,
    /// Dónde está cada pieza pendiente (no las apartadas).
    donde: HashMap<IdFichero, (usize, Lista, Vec<u8>)>,
    apartados: BTreeMap<IdFichero, Apartado>,
    bytes_apartados: u64,
    seq: u64,
    manual: bool,
    /// Ficheros sacados del grupo por los ejecutores en esta copia.
    pequenos_tomados: u64,
    /// El planificador terminó: no entra nada más y los ejecutores salen al
    /// vaciarse su grupo. Las órdenes ya no hacen nada.
    cerrado: bool,
    umbral: u64,
    orden: OrdenCola,
    n_grandes: usize,
    n_pequenos: usize,
    n_otros: usize,
}

impl Interno {
    fn grupo(&mut self, g: usize) -> &mut ColaGrupo {
        if self.grupos.len() <= g {
            self.grupos.resize_with(g + 1, ColaGrupo::default);
        }
        &mut self.grupos[g]
    }

    fn clave_natural(&self, lista: Lista, e: &Elemento) -> Vec<u8> {
        let por_llegada = self.orden == OrdenCola::Origen || lista == Lista::Pequenos;
        if por_llegada {
            clave_llegada(e.seq)
        } else {
            clave_peso(e.tamano(), e.seq)
        }
    }

    fn lista_natural(&self, e: &Elemento) -> Lista {
        if e.tamano() >= self.umbral {
            Lista::Grandes
        } else {
            Lista::Pequenos
        }
    }

    fn contar(&mut self, lista: Lista, mas: bool) {
        let n = match lista {
            Lista::Grandes => &mut self.n_grandes,
            Lista::Pequenos => &mut self.n_pequenos,
        };
        if mas {
            *n += 1;
        } else {
            *n = n.saturating_sub(1);
        }
    }

    /// Mete `e` en `lista` del grupo `g` con la clave `clave` (si ya hay otra
    /// con los mismos bytes, una justo detrás: las claves de una lista no se
    /// repiten).
    fn insertar(&mut self, g: usize, lista: Lista, clave: Vec<u8>, e: Elemento) {
        let id = e.id();
        let tamano = e.tamano();
        let (mapa, bytes) = self.grupo(g).lista(lista);
        let ocupada = mapa
            .range((clave.clone(), IdFichero(0))..=(clave.clone(), IdFichero(u64::MAX)))
            .next()
            .is_some();
        let clave = if ocupada {
            let siguiente = mapa
                .range((clave.clone(), IdFichero(u64::MAX))..)
                .find(|((k, _), _)| *k != clave)
                .map(|((k, _), _)| k.clone());
            entre(&clave, siguiente.as_deref())
        } else {
            clave
        };
        mapa.insert((clave.clone(), id), e);
        *bytes += tamano;
        self.contar(lista, true);
        self.donde.insert(id, (g, lista, clave));
    }

    /// Saca de su cola la pieza pendiente `id`.
    fn sacar(&mut self, id: IdFichero) -> Option<(usize, Lista, Vec<u8>, Elemento)> {
        let (g, lista, clave) = self.donde.remove(&id)?;
        let (mapa, bytes) = self.grupo(g).lista(lista);
        let e = mapa.remove(&(clave.clone(), id))?;
        *bytes = bytes.saturating_sub(e.tamano());
        self.contar(lista, false);
        Some((g, lista, clave, e))
    }

    /// La primera pieza de `lista` del grupo `g` (o un lote del grupo).
    fn sacar_lote(&mut self, g: usize, lista: Lista) -> Option<Lote> {
        let (mapa, bytes) = self.grupo(g).lista(lista);
        let mut piezas = Vec::new();
        let mut suma = 0u64;
        while let Some((_, e)) = mapa.pop_first() {
            *bytes = bytes.saturating_sub(e.tamano());
            suma += e.tamano();
            piezas.push(e.pieza);
            if lista == Lista::Grandes
                || piezas.len() >= MAX_LOTE_FICHEROS
                || suma >= MAX_LOTE_BYTES
            {
                break;
            }
        }
        if piezas.is_empty() {
            return None;
        }
        for p in &piezas {
            self.donde.remove(&p.entrada.id);
            self.contar(lista, false);
        }
        Some(Lote::Copia(piezas))
    }

    /// Lo siguiente para el ejecutor `numero` de un grupo de `hilos`.
    fn siguiente(&mut self, g: usize, numero: usize, hilos: usize) -> Option<Tomado> {
        if let Some(l) = self.grupo(g).otros.pop_front() {
            self.n_otros = self.n_otros.saturating_sub(1);
            return Some(Tomado::Lote(l, false));
        }
        let orden = if hilos > 1 && numero < carril_grandes(hilos) {
            [Lista::Grandes, Lista::Pequenos]
        } else {
            [Lista::Pequenos, Lista::Grandes]
        };
        orden.into_iter().find_map(|lista| {
            self.sacar_lote(g, lista)
                .map(|l| Tomado::Lote(l, lista == Lista::Pequenos))
        })
    }
}

/// Lo que recibe un ejecutor al pedir trabajo.
#[derive(Debug)]
pub(crate) enum Tomado {
    /// Un lote; `true` si salió del grupo de pequeños.
    Lote(Lote, bool),
    /// Nada por ahora.
    Nada,
    /// La cola de su grupo está cerrada y vacía: el ejecutor termina.
    Cerrada,
}

// ---- ficheros activos ----

/// Lo que copia un ejecutor ahora mismo (para `EstadoCola::activos`).
#[derive(Debug, Default)]
pub(crate) struct Activo {
    datos: Mutex<Option<(IdFichero, PathBuf, u64, bool)>>,
    hechos: AtomicU64,
}

impl Activo {
    /// Empieza un fichero.
    pub(crate) fn empezar(&self, id: IdFichero, ruta: &Path, tamano: u64, en_grupo: bool) {
        self.hechos.store(0, Ordering::Relaxed);
        *bloquear(&self.datos) = Some((id, ruta.to_path_buf(), tamano, en_grupo));
    }

    /// Bytes copiados del fichero en curso.
    pub(crate) fn avanzar(&self, hechos: u64) {
        self.hechos.store(hechos, Ordering::Relaxed);
    }

    /// Sin fichero.
    pub(crate) fn terminar(&self) {
        *bloquear(&self.datos) = None;
    }

    fn leer(&self) -> Option<FicheroActivo> {
        let d = bloquear(&self.datos);
        let (id, ruta, tamano, en_grupo) = d.as_ref()?;
        Some(FicheroActivo {
            id: *id,
            ruta: RutaEvento(ruta.clone()),
            tamano: *tamano,
            hechos: self.hechos.load(Ordering::Relaxed).min(*tamano),
            en_grupo: *en_grupo,
        })
    }
}

// ---- la cola ----

/// Cola viva de una tarea. Va en el [`EstadoMando`] para que las órdenes del
/// mando lleguen a ella sin pasar por el planificador.
#[derive(Debug, Default)]
pub(crate) struct ColaViva {
    interno: Mutex<Interno>,
    /// Despierta al planificador cuando se libera sitio.
    sitio: Condvar,
    activos: Mutex<Vec<Arc<Activo>>>,
    /// Bytes y ficheros apartados (para el progreso, sin cerrojo).
    bytes_apartados: AtomicU64,
    ficheros_apartados: AtomicU64,
    /// Lotes pendientes, aproximados: grandes, lotes de pequeños y
    /// comparaciones (`MetricasMotor::cola_ejecucion`).
    lotes: AtomicI64,
    /// Ficheros del grupo ya copiados (o fallidos): `EstadoCola::pequenos_hechos`.
    pequenos_hechos: AtomicU64,
}

impl ColaViva {
    /// El ejecutor terminó un lote de `n` ficheros sacado del grupo.
    pub(crate) fn grupo_hecho(&self, n: usize) {
        self.pequenos_hechos.fetch_add(n as u64, Ordering::Relaxed);
    }

    fn cerrojo(&self) -> std::sync::MutexGuard<'_, Interno> {
        bloquear(&self.interno)
    }

    /// Cuenta lo que se lee sin cerrojo. Con el cerrojo tomado.
    fn recontar(&self, i: &Interno) {
        let lotes = i.n_grandes + i.n_pequenos.div_ceil(MAX_LOTE_FICHEROS) + i.n_otros;
        self.lotes
            .store(i64::try_from(lotes).unwrap_or(i64::MAX), Ordering::Relaxed);
        self.bytes_apartados
            .store(i.bytes_apartados, Ordering::Relaxed);
        self.ficheros_apartados
            .store(i.apartados.len() as u64, Ordering::Relaxed);
    }

    /// Umbral de los pequeños y orden de los grandes de la tarea.
    pub(crate) fn configurar(&self, umbral: u64, orden: OrdenCola) {
        let mut i = self.cerrojo();
        i.umbral = umbral;
        i.orden = orden;
    }

    /// Lotes pendientes (aproximados) para las métricas.
    pub(crate) fn lotes_pendientes(&self) -> i64 {
        self.lotes.load(Ordering::Relaxed)
    }

    /// Ficheros y bytes apartados por el usuario.
    pub(crate) fn apartados(&self) -> (u64, u64) {
        (
            self.ficheros_apartados.load(Ordering::Relaxed),
            self.bytes_apartados.load(Ordering::Relaxed),
        )
    }

    // ---- planificador ----

    /// Espera (con la tarea viva) a que haya sitio en las colas que van a
    /// recibir `grandes` y `pequenos` piezas.
    pub(crate) fn esperar_sitio(&self, mando: &EstadoMando, grandes: usize, pequenos: usize) {
        let mut i = self.cerrojo();
        while !mando.cancelado()
            && ((grandes > 0 && i.n_grandes >= MAX_PENDIENTES)
                || (pequenos > 0 && i.n_pequenos >= MAX_PENDIENTES))
        {
            i = match self.sitio.wait_timeout(i, Duration::from_millis(100)) {
                Ok((g, _)) => g,
                Err(p) => p.into_inner().0,
            };
        }
    }

    /// Mete piezas planificadas. Cada una va a la cola de grandes o al grupo
    /// según el umbral.
    pub(crate) fn meter(&self, piezas: Vec<Pieza>) {
        let mut i = self.cerrojo();
        let mut avisos: HashMap<usize, (usize, usize)> = HashMap::new();
        for pieza in piezas {
            let g = pieza.grupo;
            let seq = i.seq;
            i.seq += 1;
            let e = Elemento { pieza, seq };
            let lista = i.lista_natural(&e);
            let clave = i.clave_natural(lista, &e);
            i.insertar(g, lista, clave, e);
            let a = avisos.entry(g).or_default();
            match lista {
                Lista::Grandes => a.0 += 1,
                Lista::Pequenos => a.1 += 1,
            }
        }
        self.recontar(&i);
        for (g, (grandes, pequenos)) in avisos {
            let cv = &i.grupo(g).despertar;
            for _ in 0..grandes + pequenos.div_ceil(MAX_LOTE_FICHEROS) {
                cv.notify_one();
            }
        }
    }

    /// Mete una comparación con el destino existente.
    pub(crate) fn meter_otro(&self, lote: Lote) {
        let mut i = self.cerrojo();
        let g = lote.grupo();
        i.grupo(g).otros.push_back(lote);
        i.n_otros += 1;
        self.recontar(&i);
        i.grupo(g).despertar.notify_one();
    }

    /// Cierra la cola si solo quedan apartados (ningún otro fichero en vuelo
    /// según `en_vuelo`, que cuenta también los apartados). Con el cerrojo,
    /// para que un `devolver` no se cuele entre comprobar y cerrar.
    pub(crate) fn cerrar_si_solo_apartados(&self, en_vuelo: &AtomicI64) -> bool {
        let mut i = self.cerrojo();
        let apartados = i64::try_from(i.apartados.len()).unwrap_or(i64::MAX);
        if en_vuelo.load(Ordering::SeqCst) > apartados {
            return false;
        }
        i.cerrado = true;
        Self::despertar_todos(&i);
        true
    }

    /// Cierra la cola (idempotente; también al salir el planificador por un
    /// pánico, sin poder entrar en pánico).
    pub(crate) fn cerrar(&self) {
        let mut i = self.cerrojo();
        i.cerrado = true;
        Self::despertar_todos(&i);
    }

    fn despertar_todos(i: &Interno) {
        for g in &i.grupos {
            g.despertar.notify_all();
        }
    }

    /// Todo lo pendiente (al cancelar).
    pub(crate) fn vaciar_todo(&self) -> Vec<Lote> {
        let mut i = self.cerrojo();
        let n = i.grupos.len();
        let mut fuera = Vec::new();
        for g in 0..n {
            fuera.extend(Self::vaciar(&mut i, g));
        }
        self.recontar(&i);
        self.sitio.notify_all();
        fuera
    }

    /// Lo pendiente del grupo `g` (al cancelar).
    pub(crate) fn vaciar_grupo(&self, g: usize) -> Vec<Lote> {
        let mut i = self.cerrojo();
        let fuera = Self::vaciar(&mut i, g);
        self.recontar(&i);
        self.sitio.notify_all();
        fuera
    }

    fn vaciar(i: &mut Interno, g: usize) -> Vec<Lote> {
        let mut fuera: Vec<Lote> = i.grupo(g).otros.drain(..).collect();
        i.n_otros = i.n_otros.saturating_sub(fuera.len());
        for lista in [Lista::Grandes, Lista::Pequenos] {
            while let Some(l) = i.sacar_lote(g, lista) {
                fuera.push(l);
            }
        }
        fuera
    }

    /// Los apartados, ya con la cola cerrada: cuentan como saltados por el
    /// usuario.
    pub(crate) fn tomar_apartados(&self) -> Vec<Pieza> {
        let mut i = self.cerrojo();
        i.cerrado = true;
        i.bytes_apartados = 0;
        let fuera = std::mem::take(&mut i.apartados)
            .into_values()
            .map(|a| a.elemento.pieza)
            .collect();
        self.recontar(&i);
        fuera
    }

    // ---- ejecutores ----

    /// Trabajo para el ejecutor `numero` del grupo `g` (de `hilos`): de su
    /// carril o, si está vacío, del otro. Espera hasta `espera` si no hay.
    pub(crate) fn tomar(&self, g: usize, numero: usize, hilos: usize, espera: Duration) -> Tomado {
        let mut i = self.cerrojo();
        let mut esperado = false;
        loop {
            if let Some(t) = i.siguiente(g, numero, hilos) {
                if let Tomado::Lote(Lote::Copia(p), true) = &t {
                    i.pequenos_tomados += p.len() as u64;
                }
                self.recontar(&i);
                drop(i);
                self.sitio.notify_all();
                return t;
            }
            if i.cerrado {
                return Tomado::Cerrada;
            }
            if esperado {
                return Tomado::Nada;
            }
            esperado = true;
            let cv = Arc::clone(&i.grupo(g).despertar);
            i = match cv.wait_timeout(i, espera) {
                Ok((guarda, _)) => guarda,
                Err(p) => p.into_inner().0,
            };
        }
    }

    /// Registra un ejecutor para `EstadoCola::activos`.
    pub(crate) fn nuevo_activo(&self) -> Arc<Activo> {
        let a = Arc::new(Activo::default());
        bloquear(&self.activos).push(Arc::clone(&a));
        a
    }

    // ---- órdenes del mando (rediseño §2.3) ----

    /// Pone `ids` en la cola de grandes delante de `antes_de` (al final con
    /// `None`), en el orden dado, sacándolos del grupo si estaban en él. Si
    /// `antes_de` ya no está en la cola de grandes de su grupo (empezó), van
    /// al principio.
    pub(crate) fn mover(&self, ids: &[IdFichero], antes_de: Option<IdFichero>) {
        let mut i = self.cerrojo();
        if i.cerrado {
            return;
        }
        let mut por_grupo: BTreeMap<usize, Vec<Elemento>> = BTreeMap::new();
        let mut vistos = HashSet::new();
        for id in ids {
            if Some(*id) == antes_de || !vistos.insert(*id) {
                continue;
            }
            if let Some((g, _, _, e)) = i.sacar(*id) {
                por_grupo.entry(g).or_default().push(e);
            }
        }
        if por_grupo.is_empty() {
            return;
        }
        let ancla = antes_de.and_then(|x| i.donde.get(&x).cloned().map(|d| (x, d)));
        for (g, elementos) in por_grupo {
            let grandes = &i.grupo(g).grandes;
            let (abajo, arriba) = match &ancla {
                Some((x, (ga, Lista::Grandes, clave))) if *ga == g => {
                    let abajo = grandes
                        .range(..(clave.clone(), *x))
                        .next_back()
                        .map(|((k, _), _)| k.clone())
                        .unwrap_or_default();
                    (abajo, Some(clave.clone()))
                }
                // Delante de algo que ya no está en esta cola: al principio.
                _ if antes_de.is_some() => {
                    (Vec::new(), grandes.keys().next().map(|(k, _)| k.clone()))
                }
                _ => (
                    grandes
                        .keys()
                        .next_back()
                        .map(|(k, _)| k.clone())
                        .unwrap_or_default(),
                    None,
                ),
            };
            let mut claves = Vec::with_capacity(elementos.len());
            claves_entre(&abajo, arriba.as_deref(), elementos.len(), &mut claves);
            for (e, k) in elementos.into_iter().zip(claves) {
                i.insertar(g, Lista::Grandes, k, e);
            }
        }
        i.manual = true;
        self.recontar(&i);
    }

    /// Mete `ids` en el grupo de pequeños (en su sitio natural).
    pub(crate) fn al_grupo(&self, ids: &[IdFichero]) {
        let mut i = self.cerrojo();
        if i.cerrado {
            return;
        }
        let mut cambio = false;
        for id in ids {
            if !matches!(i.donde.get(id), Some((_, Lista::Grandes, _))) {
                continue;
            }
            if let Some((g, _, _, e)) = i.sacar(*id) {
                let k = i.clave_natural(Lista::Pequenos, &e);
                i.insertar(g, Lista::Pequenos, k, e);
                cambio = true;
            }
        }
        if cambio {
            i.manual = true;
            self.recontar(&i);
        }
    }

    /// Saca `ids` del grupo de pequeños: van al final de los grandes, en el
    /// orden dado.
    pub(crate) fn fuera_del_grupo(&self, ids: &[IdFichero]) {
        let mut i = self.cerrojo();
        if i.cerrado {
            return;
        }
        let mut por_grupo: BTreeMap<usize, Vec<Elemento>> = BTreeMap::new();
        for id in ids {
            if !matches!(i.donde.get(id), Some((_, Lista::Pequenos, _))) {
                continue;
            }
            if let Some((g, _, _, e)) = i.sacar(*id) {
                por_grupo.entry(g).or_default().push(e);
            }
        }
        if por_grupo.is_empty() {
            return;
        }
        for (g, elementos) in por_grupo {
            let ultima = i
                .grupo(g)
                .grandes
                .keys()
                .next_back()
                .map(|(k, _)| k.clone())
                .unwrap_or_default();
            let mut claves = Vec::with_capacity(elementos.len());
            claves_entre(&ultima, None, elementos.len(), &mut claves);
            for (e, k) in elementos.into_iter().zip(claves) {
                i.insertar(g, Lista::Grandes, k, e);
            }
        }
        i.manual = true;
        self.recontar(&i);
    }

    /// Aparta `ids` de la copia (se pueden devolver hasta que termine).
    pub(crate) fn quitar(&self, ids: &[IdFichero]) {
        let mut i = self.cerrojo();
        if i.cerrado {
            return;
        }
        for id in ids {
            if let Some((grupo, lista, clave, elemento)) = i.sacar(*id) {
                i.bytes_apartados += elemento.tamano();
                i.apartados.insert(
                    *id,
                    Apartado {
                        grupo,
                        lista,
                        clave,
                        elemento,
                    },
                );
            }
        }
        self.recontar(&i);
        drop(i);
        self.sitio.notify_all();
    }

    /// Devuelve a su sitio los apartados de `ids` (deshacer `quitar`).
    pub(crate) fn devolver(&self, ids: &[IdFichero]) {
        let mut i = self.cerrojo();
        if i.cerrado {
            return;
        }
        let mut grupos = HashSet::new();
        for id in ids {
            if let Some(a) = i.apartados.remove(id) {
                i.bytes_apartados = i.bytes_apartados.saturating_sub(a.elemento.tamano());
                grupos.insert(a.grupo);
                i.insertar(a.grupo, a.lista, a.clave, a.elemento);
            }
        }
        self.recontar(&i);
        for g in grupos {
            i.grupo(g).despertar.notify_all();
        }
    }

    /// Vuelve a ordenar por peso (o por llegada) y a repartir por el umbral
    /// todo lo pendiente, deshaciendo lo manual. Los apartados siguen
    /// apartados.
    pub(crate) fn orden_automatico(&self) {
        let mut i = self.cerrojo();
        if i.cerrado {
            return;
        }
        let mut todos = Vec::new();
        for (g, cola) in i.grupos.iter_mut().enumerate() {
            for (_, e) in std::mem::take(&mut cola.grandes)
                .into_iter()
                .chain(std::mem::take(&mut cola.pequenos))
            {
                todos.push((g, e));
            }
            cola.bytes_grandes = 0;
            cola.bytes_pequenos = 0;
        }
        i.donde.clear();
        i.n_grandes = 0;
        i.n_pequenos = 0;
        for (g, e) in todos {
            let lista = i.lista_natural(&e);
            let k = i.clave_natural(lista, &e);
            i.insertar(g, lista, k, e);
        }
        // Los apartados vuelven, si se devuelven, a su sitio natural.
        let umbral = i.umbral;
        let orden = i.orden;
        for a in i.apartados.values_mut() {
            a.lista = if a.elemento.tamano() >= umbral {
                Lista::Grandes
            } else {
                Lista::Pequenos
            };
            let por_llegada = orden == OrdenCola::Origen || a.lista == Lista::Pequenos;
            a.clave = if por_llegada {
                clave_llegada(a.elemento.seq)
            } else {
                clave_peso(a.elemento.tamano(), a.elemento.seq)
            };
        }
        i.manual = false;
        self.recontar(&i);
    }

    // ---- instantánea (evento `cola`) ----

    /// Estado de la cola para el evento `cola`.
    pub(crate) fn instantanea(&self) -> EstadoCola {
        let mut estado = {
            let i = self.cerrojo();
            // Grandes de todos los grupos, mezclados por clave.
            let mut grandes: Vec<(&Clave, &Elemento)> = i
                .grupos
                .iter()
                .flat_map(|g| g.grandes.iter().take(MAX_GRANDES_EVENTO))
                .collect();
            if i.grupos.len() > 1 {
                grandes.sort_by(|a, b| a.0.cmp(b.0));
            }
            // Pequeños: los primeros por peso.
            let mut pequenos: Vec<&Elemento> =
                i.grupos.iter().flat_map(|g| g.pequenos.values()).collect();
            let por_peso =
                |a: &&Elemento, b: &&Elemento| b.tamano().cmp(&a.tamano()).then(a.seq.cmp(&b.seq));
            if pequenos.len() > MAX_PEQUENOS_EVENTO {
                pequenos.select_nth_unstable_by(MAX_PEQUENOS_EVENTO, por_peso);
                pequenos.truncate(MAX_PEQUENOS_EVENTO);
            }
            pequenos.sort_by(por_peso);
            EstadoCola {
                grandes: grandes
                    .into_iter()
                    .take(MAX_GRANDES_EVENTO)
                    .map(|(_, e)| e.fichero())
                    .collect(),
                grandes_total: i.n_grandes as u64,
                grandes_bytes: i.grupos.iter().map(|g| g.bytes_grandes).sum(),
                pequenos: pequenos.into_iter().map(Elemento::fichero).collect(),
                pequenos_total: i.n_pequenos as u64,
                pequenos_bytes: i.grupos.iter().map(|g| g.bytes_pequenos).sum(),
                activos: Vec::new(),
                apartados: i
                    .apartados
                    .values()
                    .take(MAX_APARTADOS_EVENTO)
                    .map(|a| a.elemento.fichero())
                    .collect(),
                apartados_total: i.apartados.len() as u64,
                apartados_bytes: i.bytes_apartados,
                orden_manual: i.manual,
                umbral_pequeno: i.umbral,
                pequenos_hechos: 0,
                pequenos_en_curso: i.pequenos_tomados,
            }
        };
        // Después del cerrojo: lo hecho nunca pasa de lo tomado.
        estado.pequenos_hechos = self
            .pequenos_hechos
            .load(Ordering::Relaxed)
            .min(estado.pequenos_en_curso);
        estado.pequenos_en_curso -= estado.pequenos_hechos;
        estado.activos = bloquear(&self.activos)
            .iter()
            .filter_map(|a| a.leer())
            .collect();
        estado
    }
}

/// Cierra la cola al soltarse (el planificador, también si entra en
/// pánico): los ejecutores no se quedan esperando trabajo que no llegará.
pub(crate) struct CerrarAlSalir<'a>(pub &'a ColaViva);

impl Drop for CerrarAlSalir<'_> {
    fn drop(&mut self) {
        self.0.cerrar();
    }
}

// ---- lanzadera de ejecutores ----

/// Lanza los ejecutores de un grupo: los números del rango (todos al
/// meter el primer trabajo del grupo; los que falten si luego sube).
pub(crate) type Lanzador = Box<dyn FnMut(Arc<Grupo>, Range<usize>) + Send>;

/// Crea los ejecutores de cada grupo cuando el planificador le manda su
/// primer trabajo (antes, `cola_discos::Colas`).
pub(crate) struct Lanzadera {
    /// Por grupo, cuántos ejecutores se han lanzado.
    lanzados: Vec<Option<usize>>,
    lanzar: Lanzador,
}

impl Lanzadera {
    pub(crate) fn nueva(lanzar: Lanzador) -> Self {
        Self {
            lanzados: Vec::new(),
            lanzar,
        }
    }

    /// `true` si el grupo `i` existe (lanza sus ejecutores si hace falta).
    pub(crate) fn preparar(&mut self, ctx: &Contexto, i: usize) -> bool {
        if self.lanzados.len() <= i {
            self.lanzados.resize(i + 1, None);
        }
        if self.lanzados[i].is_none() {
            let Some(g) = ctx.discos.grupo_numero(i) else {
                return false;
            };
            let hilos = g.hilos();
            (self.lanzar)(g, 0..hilos);
            self.lanzados[i] = Some(hilos);
        }
        true
    }

    /// Lanza los ejecutores que le falten al grupo `i` si ya tiene (si no,
    /// se lanzan todos con su primer trabajo).
    pub(crate) fn completar(&mut self, ctx: &Contexto, i: usize) {
        let (Some(Some(lanzados)), Some(g)) =
            (self.lanzados.get_mut(i), ctx.discos.grupo_numero(i))
        else {
            return;
        };
        let hilos = g.hilos();
        if *lanzados < hilos {
            let rango = *lanzados..hilos;
            *lanzados = hilos;
            (self.lanzar)(g, rango);
        }
    }
}

#[cfg(test)]
mod tests {
    use copyza_io::{EstadoEntrada, Estrategia, IdVolumen, Reemplazo, TipoEntrada};

    use super::*;
    use crate::ClaveRuta;
    use crate::contexto::Entrada;

    const MIB: u64 = 1 << 20;

    fn pieza(id: u64, tamano: u64, grupo: usize) -> Pieza {
        let relativa = PathBuf::from(format!("f{id}"));
        Pieza {
            entrada: Entrada {
                indice: 0,
                origen: PathBuf::from("/o").join(&relativa),
                estado: EstadoEntrada {
                    tipo: TipoEntrada::Fichero,
                    tamano,
                    modificado: None,
                    volumen: IdVolumen(1),
                    id_fichero: u128::from(id),
                    disperso_probable: false,
                    solo_lectura: false,
                },
                profundidad: 1,
                replanificada: 0,
                sabido_distinto: false,
                id: IdFichero(id),
                relativa: relativa.clone(),
            },
            clave: ClaveRuta::nueva(0, &relativa),
            destino: PathBuf::from("/d").join(&relativa),
            temporal: PathBuf::from("/d/tmp"),
            estrategia: Estrategia::Flujo { directo: false },
            reemplazo: Reemplazo::No,
            borrar_origen: false,
            intentos: 0,
            nombre_final: None,
            par: (IdVolumen(1), IdVolumen(2)),
            reanudacion: false,
            grupo,
        }
    }

    /// Cola con los ficheros `(id, tamaño)` en el grupo 0.
    fn cola(ficheros: &[(u64, u64)], orden: OrdenCola) -> ColaViva {
        let c = ColaViva::default();
        c.configurar(MIB, orden);
        c.meter(ficheros.iter().map(|&(id, t)| pieza(id, t, 0)).collect());
        c
    }

    fn ids(l: &[FicheroCola]) -> Vec<u64> {
        l.iter().map(|f| f.id.0).collect()
    }

    /// Lo que toma el ejecutor `numero` de `hilos`: los ids del lote y si
    /// salió del grupo.
    fn tomar(c: &ColaViva, numero: usize, hilos: usize) -> Option<(Vec<u64>, bool)> {
        match c.tomar(0, numero, hilos, Duration::ZERO) {
            Tomado::Lote(Lote::Copia(p), g) => {
                Some((p.iter().map(|p| p.entrada.id.0).collect(), g))
            }
            _ => None,
        }
    }

    #[test]
    fn grandes_por_peso_y_pequenos_aparte() {
        let c = cola(
            &[
                (0, 2 * MIB),
                (1, 100),
                (2, 8 * MIB),
                (3, 5 * MIB),
                (4, 300),
                (5, 8 * MIB),
            ],
            OrdenCola::Peso,
        );
        let e = c.instantanea();
        assert_eq!(ids(&e.grandes), [2, 5, 3, 0]);
        assert_eq!((e.grandes_total, e.grandes_bytes), (4, 23 * MIB));
        // La instantánea enseña los mayores del grupo, pero el grupo se copia
        // por llegada.
        assert_eq!(ids(&e.pequenos), [4, 1]);
        assert_eq!(tomar(&c, 0, 1), Some((vec![1, 4], true)));
        assert_eq!((e.pequenos_total, e.pequenos_bytes), (2, 400));
        assert!(!e.orden_manual);
        assert_eq!(e.umbral_pequeno, MIB);
        // Por origen: en el orden de llegada.
        let c = cola(
            &[(0, 2 * MIB), (1, 8 * MIB), (2, 5 * MIB)],
            OrdenCola::Origen,
        );
        assert_eq!(ids(&c.instantanea().grandes), [0, 1, 2]);
    }

    #[test]
    fn carriles_y_prestamo() {
        let ficheros: Vec<(u64, u64)> = (0..4)
            .map(|i| (i, 2 * MIB + i))
            .chain((10..80).map(|i| (i, 1000)))
            .collect();
        // P = 1: primero el grupo entero, luego los grandes.
        let c = cola(&ficheros, OrdenCola::Peso);
        let (l, g) = tomar(&c, 0, 1).expect("lote");
        assert!(g, "con un ejecutor, primero los pequeños");
        assert_eq!(l, (10..42).collect::<Vec<_>>(), "por llegada, de 32 en 32");
        assert_eq!(tomar(&c, 0, 1).map(|x| x.0.len()), Some(32));
        assert_eq!(tomar(&c, 0, 1).map(|x| x.0), Some((74..80).collect()));
        assert_eq!(
            tomar(&c, 0, 1),
            Some((vec![3], false)),
            "luego el grande mayor"
        );
        // P = 8: los ejecutores 0 y 1 son del carril de grandes.
        let c = cola(&ficheros, OrdenCola::Peso);
        assert_eq!(tomar(&c, 0, 8), Some((vec![3], false)));
        assert_eq!(tomar(&c, 1, 8), Some((vec![2], false)));
        assert_eq!(tomar(&c, 2, 8).map(|x| x.1), Some(true));
        assert_eq!(tomar(&c, 7, 8).map(|x| x.1), Some(true));
        // P = 4: solo el 0 es de grandes.
        assert_eq!(tomar(&c, 1, 4).map(|x| x.1), Some(true));
        assert_eq!(tomar(&c, 0, 4), Some((vec![1], false)));
        // Préstamo: sin pequeños, el carril de pequeños toma grandes…
        assert_eq!(tomar(&c, 5, 8), Some((vec![0], false)));
        // …y sin grandes, el de grandes toma pequeños.
        c.meter(vec![pieza(90, 100, 0)]);
        assert_eq!(tomar(&c, 0, 8), Some((vec![90], true)));
        assert_eq!(tomar(&c, 0, 8), None);
        assert!(matches!(c.tomar(0, 0, 8, Duration::ZERO), Tomado::Nada));
        c.cerrar();
        assert!(matches!(c.tomar(0, 0, 8, Duration::ZERO), Tomado::Cerrada));
    }

    #[test]
    fn lotes_de_pequenos_hasta_8_mib() {
        // 20 de 512 KiB con umbral 1 MiB: lotes de 16 (8 MiB).
        let ficheros: Vec<(u64, u64)> = (0..20).map(|i| (i, MIB / 2)).collect();
        let c = cola(&ficheros, OrdenCola::Peso);
        assert_eq!(tomar(&c, 0, 1).map(|x| x.0.len()), Some(16));
        let e = c.instantanea();
        assert_eq!(
            (e.pequenos_hechos, e.pequenos_en_curso, e.pequenos_total),
            (0, 16, 4)
        );
        c.grupo_hecho(16);
        let e = c.instantanea();
        assert_eq!(
            (e.pequenos_hechos, e.pequenos_en_curso, e.pequenos_total),
            (16, 0, 4)
        );
        assert_eq!(tomar(&c, 0, 1).map(|x| x.0.len()), Some(4));
    }

    #[test]
    fn mover_y_volver_al_automatico() {
        let c = cola(
            &[
                (0, 2 * MIB),
                (1, 3 * MIB),
                (2, 4 * MIB),
                (3, 5 * MIB),
                (4, 100),
            ],
            OrdenCola::Peso,
        );
        // [3, 2, 1, 0]: el 0 delante del 2, y un pequeño al final.
        c.mover(&[IdFichero(0)], Some(IdFichero(2)));
        assert_eq!(ids(&c.instantanea().grandes), [3, 0, 2, 1]);
        c.mover(&[IdFichero(4), IdFichero(3)], None);
        let e = c.instantanea();
        assert_eq!(ids(&e.grandes), [0, 2, 1, 4, 3]);
        assert_eq!(e.pequenos_total, 0, "mover saca del grupo");
        assert!(e.orden_manual);
        // Delante de uno que ya empezó: al principio.
        assert_eq!(tomar(&c, 0, 2), Some((vec![0], false)));
        c.mover(&[IdFichero(1)], Some(IdFichero(0)));
        assert_eq!(ids(&c.instantanea().grandes), [1, 2, 4, 3]);
        // Ids empezados o desconocidos: nada.
        c.mover(&[IdFichero(0), IdFichero(99)], None);
        assert_eq!(ids(&c.instantanea().grandes), [1, 2, 4, 3]);
        // Los que llegan después van por su peso entre los que no se movieron
        // (el 1, puesto a mano al principio, sigue ahí).
        c.meter(vec![pieza(5, 10 * MIB, 0)]);
        assert_eq!(ids(&c.instantanea().grandes), [1, 5, 2, 4, 3]);
        c.orden_automatico();
        let e = c.instantanea();
        assert_eq!(ids(&e.grandes), [5, 3, 2, 1]);
        assert_eq!(ids(&e.pequenos), [4]);
        assert!(!e.orden_manual);
    }

    #[test]
    fn muchos_movimientos_al_mismo_sitio() {
        let ficheros: Vec<(u64, u64)> = (0..200).map(|i| (i, 2 * MIB + i)).collect();
        let c = cola(&ficheros, OrdenCola::Peso);
        // Una y otra vez, el último delante del primero.
        for _ in 0..500 {
            let g = ids(&c.instantanea().grandes);
            let (primero, ultimo) = (g[0], g[g.len() - 1]);
            c.mover(&[IdFichero(ultimo)], Some(IdFichero(primero)));
            let g2 = ids(&c.instantanea().grandes);
            assert_eq!(g2[0], ultimo);
            assert_eq!(g2[1], primero);
            assert_eq!(g2.len(), 200);
        }
        // Mover todos a la vez conserva el orden pedido.
        let todos: Vec<IdFichero> = (0..200).rev().map(IdFichero).collect();
        c.mover(&todos, None);
        assert_eq!(
            ids(&c.instantanea().grandes),
            (0..200).rev().collect::<Vec<_>>()
        );
    }

    #[test]
    fn grupo_dentro_y_fuera() {
        let c = cola(
            &[(0, 2 * MIB), (1, 3 * MIB), (2, 100), (3, 200)],
            OrdenCola::Peso,
        );
        c.al_grupo(&[IdFichero(1), IdFichero(2)]);
        let e = c.instantanea();
        assert_eq!(ids(&e.grandes), [0]);
        assert_eq!(ids(&e.pequenos), [1, 3, 2], "la instantánea, por peso");
        c.fuera_del_grupo(&[IdFichero(2), IdFichero(0)]);
        let e = c.instantanea();
        assert_eq!(
            ids(&e.grandes),
            [0, 2],
            "al final de los grandes; el 0 no estaba en el grupo"
        );
        assert_eq!(ids(&e.pequenos), [1, 3]);
        assert!(e.orden_manual);
        assert_eq!(tomar(&c, 0, 1), Some((vec![1, 3], true)));
    }

    #[test]
    fn quitar_y_devolver() {
        let c = cola(
            &[(0, 2 * MIB), (1, 3 * MIB), (2, 4 * MIB), (3, 100)],
            OrdenCola::Peso,
        );
        c.mover(&[IdFichero(0)], Some(IdFichero(2)));
        c.quitar(&[IdFichero(0), IdFichero(3), IdFichero(42)]);
        let e = c.instantanea();
        assert_eq!(ids(&e.grandes), [2, 1]);
        assert_eq!(e.pequenos_total, 0);
        assert_eq!(ids(&e.apartados), [0, 3]);
        assert_eq!((e.apartados_total, e.apartados_bytes), (2, 2 * MIB + 100));
        assert_eq!(c.apartados(), (2, 2 * MIB + 100));
        // Las órdenes no tocan a los apartados.
        c.mover(&[IdFichero(0)], None);
        assert_eq!(ids(&c.instantanea().grandes), [2, 1]);
        // Deshacer: cada uno a su sitio.
        c.devolver(&[IdFichero(0), IdFichero(3)]);
        let e = c.instantanea();
        assert_eq!(ids(&e.grandes), [0, 2, 1]);
        assert_eq!(ids(&e.pequenos), [3]);
        assert_eq!(e.apartados_total, 0);
        assert_eq!(c.apartados(), (0, 0));
        // Al cerrar, los apartados salen para contarlos y ya no se devuelven.
        c.quitar(&[IdFichero(1)]);
        let en_vuelo = AtomicI64::new(4);
        assert!(!c.cerrar_si_solo_apartados(&en_vuelo));
        en_vuelo.store(1, Ordering::SeqCst);
        assert!(c.cerrar_si_solo_apartados(&en_vuelo));
        c.devolver(&[IdFichero(1)]);
        let fuera = c.tomar_apartados();
        assert_eq!(fuera.len(), 1);
        assert_eq!(fuera[0].entrada.id, IdFichero(1));
    }

    #[test]
    fn activos_en_la_instantanea() {
        let c = ColaViva::default();
        let a = c.nuevo_activo();
        let _b = c.nuevo_activo();
        assert!(c.instantanea().activos.is_empty());
        a.empezar(IdFichero(7), Path::new("/o/x"), 1000, false);
        a.avanzar(400);
        let e = c.instantanea();
        assert_eq!(e.activos.len(), 1);
        assert_eq!((e.activos[0].id, e.activos[0].hechos), (IdFichero(7), 400));
        a.terminar();
        assert!(c.instantanea().activos.is_empty());
    }

    #[test]
    fn carriles() {
        assert_eq!(carril_grandes(1), 1);
        assert_eq!(carril_grandes(2), 1);
        assert_eq!(carril_grandes(4), 1);
        assert_eq!(carril_grandes(5), 2);
        assert_eq!(carril_grandes(8), 2);
        assert_eq!(carril_grandes(9), 3);
        assert_eq!(carril_grandes(16), 4);
    }

    #[test]
    fn entre_queda_entre() {
        let casos: Vec<(Vec<u8>, Option<Vec<u8>>)> = vec![
            (vec![], None),
            (vec![], Some(vec![1])),
            (vec![], Some(vec![0, 0, 1])),
            (vec![5], Some(vec![5, 3])),
            (vec![5], Some(vec![6])),
            (vec![5, 255, 255], Some(vec![6])),
            (vec![255, 255], None),
            (clave_peso(10, 3), Some(clave_peso(9, 0))),
            (clave_peso(10, 3), Some(clave_peso(10, 4))),
        ];
        for (a, b) in casos {
            let k = entre(&a, b.as_deref());
            assert!(k.as_slice() > a.as_slice(), "{a:?} < {k:?}");
            if let Some(b) = &b {
                assert!(k.as_slice() < b.as_slice(), "{k:?} < {b:?}");
            }
            assert_ne!(k.last(), Some(&0));
        }
    }

    #[test]
    fn muchas_claves_entre_dos_vecinas() {
        let a = clave_peso(10, 3);
        let b = clave_peso(10, 4);
        let mut v = Vec::new();
        claves_entre(&a, Some(&b), 10_000, &mut v);
        assert_eq!(v.len(), 10_000);
        assert!(v.first().is_some_and(|k| *k > a));
        assert!(v.last().is_some_and(|k| *k < b));
        assert!(v.windows(2).all(|w| w[0] < w[1]));
        // Crecen poco: log2(10 000) ≈ 14 bits.
        assert!(v.iter().all(|k| k.len() <= a.len() + 16), "claves cortas");
        // Mil veces delante de la misma: tampoco se agotan.
        let mut arriba = b.clone();
        for _ in 0..1000 {
            let k = entre(&a, Some(&arriba));
            assert!(k > a && k < arriba);
            arriba = k;
        }
    }
}
