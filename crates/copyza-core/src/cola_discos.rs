// SPDX-License-Identifier: GPL-3.0-or-later

//! Colas por disco físico (`docs/diseno/fase2.md`, §3.5).
//!
//! - **Dentro de una tarea**: cada lote lleva el grupo de su clave de cola
//!   (discos de origen ∪ discos de destino). Cada grupo tiene sus ejecutores,
//!   tantos como el paralelismo de la clase más lenta de la clave
//!   ([`paralelismo`]), y su canal de lotes. Las claves disjuntas van en
//!   paralelo. Si dos claves comparten un disco, el disco manda: cada disco
//!   tiene un semáforo con su paralelismo, y [`BackendEnCola`] toma un
//!   permiso de cada disco de la clave (en orden, sin interbloqueos) antes de
//!   cada lote. `--hilos N` sustituye al paralelismo de todas las clases.
//!   Un grupo de un HDD empieza con 1 ejecutor si su origen aún no sale en
//!   orden físico y pasa a 2 cuando lo sabe ([`Discos::ordenar`],
//!   [`Colas::completar`]): el primer fichero puede planificarse antes de
//!   que la ventana de orden haya visto ninguna posición (un fichero vacío,
//!   que no la tiene).
//! - **Entre tareas** (dos `copyza cp`, dos ventanas): en discos HDD y USB,
//!   un cerrojo por disco ([`esperar_discos`]). La segunda tarea espera en
//!   estado `en_cola` y empieza cuando la primera suelta el disco. En SSD y
//!   NVMe no se encadena. Dentro de un mismo proceso manda un árbitro de
//!   turnos con prioridad («Empezar ya», `Motor::priorizar`; R6, ver su
//!   sección), y el cerrojo queda para los demás procesos.
//!
//! Con la feature `pruebas` la clase real del disco no cuenta (sale
//! `desconocido`, como si no se hubiera detectado) salvo en los discos
//! simulados de los tests ([`crate::pruebas::disco_simulado`]) o si la
//! variable [`crate::pruebas::VARIABLE_CLASE_DISCO`] fuerza una: así los
//! tests no dependen del disco de la máquina que los ejecuta (hay runners de
//! la CI que se detectan como HDD).

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::{File, OpenOptions, TryLockError};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use copyza_io::{
    Backend, Capacidades, ClaseDisco, DiscoFisico, ErrorIo, IdDisco, InfoVolumen, Lectura,
    Observador, PoolDeBuffers, Trabajo,
};

use crate::IdTarea;
use crate::mando::EstadoMando;
use crate::util::bloquear;

/// Clase con la que se decide la cola de un disco (ver el módulo).
pub(crate) fn clase_efectiva(disco: &DiscoFisico) -> ClaseDisco {
    #[cfg(feature = "pruebas")]
    {
        if let Some(c) = crate::pruebas::clase_forzada() {
            return c;
        }
        if !disco
            .id
            .0
            .starts_with(crate::pruebas::PREFIJO_DISCO_SIMULADO)
        {
            return ClaseDisco::Desconocido;
        }
    }
    disco.clase
}

/// Ejecutores a la vez en un disco de esta clase (fase2 §3.5). `ordenado`:
/// el origen sale en orden físico (paquete F), y un HDD admite 2.
/// Es el perfil inicial de la Fase 6 ([`copyza_opt::perfil::hilos`]).
pub(crate) fn paralelismo(clase: ClaseDisco, ordenado: bool) -> usize {
    copyza_opt::perfil::hilos(clase, ordenado)
}

/// Orden de lentitud: menor = más lento (manda en una clave).
fn rango(clase: ClaseDisco) -> u8 {
    match clase {
        ClaseDisco::Hdd => 0,
        ClaseDisco::Usb => 1,
        ClaseDisco::Red => 2,
        ClaseDisco::Ssd => 3,
        ClaseDisco::Desconocido => 4,
        ClaseDisco::Nvme => 5,
        ClaseDisco::Memoria => 6,
        _ => 4,
    }
}

/// La clase más lenta de `discos` (efectiva), si hay alguno.
pub(crate) fn mas_lenta(discos: &[DiscoFisico]) -> Option<ClaseDisco> {
    discos.iter().map(clase_efectiva).min_by_key(|c| rango(*c))
}

/// `true` si las tareas se encadenan en esta clase de disco.
fn exclusiva(clase: ClaseDisco) -> bool {
    matches!(clase, ClaseDisco::Hdd | ClaseDisco::Usb)
}

// ---- semáforos por disco ----

/// Un disco de la tarea: su semáforo y lo que se ha leído y escrito en él
/// (para el detector de ritmo de G).
#[derive(Debug)]
#[allow(dead_code, reason = "los campos los leen G y H")]
pub(crate) struct DiscoEnCola {
    pub id: IdDisco,
    pub clase: ClaseDisco,
    /// `(en uso, permisos)`.
    estado: Mutex<(usize, usize)>,
    libre: Condvar,
    /// Bytes de los lotes terminados que leían de este disco.
    pub bytes_leidos: AtomicU64,
    /// Bytes de los lotes terminados que escribían en este disco.
    pub bytes_escritos: AtomicU64,
    /// Tope de ejecutores a la vez que pone el optimizador (Fase 6), común
    /// a todos los discos de la tarea ([`Discos::fijar_tope`]). Se suma a
    /// los permisos, que cambian el modo discreto y la caída en USB: manda
    /// el menor.
    tope: Arc<AtomicUsize>,
}

impl DiscoEnCola {
    /// Permisos actuales (ejecutores a la vez en el disco).
    #[cfg_attr(not(test), allow(dead_code, reason = "lo usan G y H"))]
    pub(crate) fn permisos(&self) -> usize {
        bloquear(&self.estado).1
    }

    /// Toma un permiso. `false` si la tarea se cancela mientras espera.
    fn adquirir(&self, mando: &EstadoMando) -> bool {
        let mut e = bloquear(&self.estado);
        loop {
            if mando.cancelado() {
                return false;
            }
            if e.0 < e.1.min(self.tope.load(Ordering::Relaxed).max(1)) {
                e.0 += 1;
                return true;
            }
            e = match self.libre.wait_timeout(e, Duration::from_millis(50)) {
                Ok((g, _)) => g,
                Err(p) => p.into_inner().0,
            };
        }
    }

    fn soltar(&self) {
        let mut e = bloquear(&self.estado);
        e.0 = e.0.saturating_sub(1);
        drop(e);
        self.libre.notify_one();
    }

    fn fijar_permisos(&self, n: usize) {
        bloquear(&self.estado).1 = n.max(1);
        self.libre.notify_all();
    }

    fn subir_permisos(&self, n: usize) {
        let mut e = bloquear(&self.estado);
        if n > e.1 {
            e.1 = n;
            drop(e);
            self.libre.notify_all();
        }
    }
}

/// Un grupo de ejecutores: los de una clave de cola.
#[derive(Debug)]
pub(crate) struct Grupo {
    /// Posición en [`Discos::grupos`]; es lo que lleva cada pieza.
    pub indice: usize,
    /// Discos de la clave, ordenados y sin repetir.
    pub clave: Vec<IdDisco>,
    /// Clase más lenta de la clave (la que fija el paralelismo).
    pub clase: ClaseDisco,
    pub clase_origen: Option<ClaseDisco>,
    pub clase_destino: Option<ClaseDisco>,
    /// Ejecutores del grupo (sube de 1 a 2 en un HDD al saberse que su
    /// origen sale en orden físico: [`Discos::ordenar`]).
    hilos: AtomicUsize,
    /// Su origen sale en orden físico (o ya no se mira: `--hilos N`).
    ordenado: AtomicBool,
    /// Discos de la clave, en el orden de `clave`, con `true` si es de
    /// destino.
    discos: Vec<(Arc<DiscoEnCola>, bool, bool)>,
}

/// Permisos tomados para un lote; se sueltan al soltar el valor.
struct Permisos<'a>(&'a [(Arc<DiscoEnCola>, bool, bool)], usize);

impl Drop for Permisos<'_> {
    fn drop(&mut self) {
        for (d, _, _) in self.0.iter().take(self.1) {
            d.soltar();
        }
    }
}

impl Grupo {
    /// Ejecutores del grupo.
    pub(crate) fn hilos(&self) -> usize {
        self.hilos.load(Ordering::SeqCst)
    }

    fn adquirir(&self, mando: &EstadoMando) -> Option<Permisos<'_>> {
        let mut p = Permisos(&self.discos, 0);
        for (d, _, _) in &self.discos {
            if !d.adquirir(mando) {
                return None;
            }
            p.1 += 1;
        }
        Some(p)
    }

    fn contar(&self, bytes: u64) {
        for (d, origen, destino) in &self.discos {
            if *origen {
                d.bytes_leidos.fetch_add(bytes, Ordering::Relaxed);
            }
            if *destino {
                d.bytes_escritos.fetch_add(bytes, Ordering::Relaxed);
            }
        }
    }
}

/// Registro de discos y grupos de una tarea (va en el `Contexto`).
#[derive(Debug)]
pub(crate) struct Discos {
    /// `--hilos N`: sustituye al paralelismo de todas las clases.
    hilos_fijos: Option<usize>,
    discos: Mutex<HashMap<IdDisco, Arc<DiscoEnCola>>>,
    grupos: Mutex<Vec<Arc<Grupo>>>,
    /// Ejecutores lanzados en total.
    pub ejecutores: AtomicU64,
    /// Límite de velocidad de la tarea (H: modo discreto).
    pub freno: Arc<crate::limitador::Freno>,
    // --- Fase 6: optimizador y presupuesto entre copias ---
    /// Tope de ejecutores a la vez del optimizador (`usize::MAX`: sin tope).
    tope: Arc<AtomicUsize>,
    /// Tamaño de bloque del optimizador (0: el del perfil de cada grupo).
    bloque: AtomicUsize,
    /// Copias a la vez en el proceso al empezar esta (reparte los hilos).
    tareas: AtomicUsize,
    // --- fin Fase 6 ---
}

impl Discos {
    pub(crate) fn nuevo(hilos: u32) -> Self {
        Self {
            hilos_fijos: (hilos != 0).then_some(hilos as usize),
            discos: Mutex::default(),
            grupos: Mutex::default(),
            ejecutores: AtomicU64::new(0),
            freno: Arc::default(),
            tope: Arc::new(AtomicUsize::new(usize::MAX)),
            bloque: AtomicUsize::new(0),
            tareas: AtomicUsize::new(1),
        }
    }

    // --- Fase 6: optimizador y presupuesto entre copias ---

    /// Copias a la vez en el proceso (al empezar esta tarea): los grupos que
    /// se creen después reparten los hilos ([`copyza_opt::perfil::hilos_con_tareas`]).
    pub(crate) fn fijar_tareas(&self, n: usize) {
        self.tareas.store(n.max(1), Ordering::Relaxed);
    }

    /// Tope de ejecutores a la vez en cada disco de la tarea (optimizador).
    pub(crate) fn fijar_tope(&self, n: usize) {
        self.tope.store(n.max(1), Ordering::Relaxed);
        for d in bloquear(&self.discos).values() {
            d.libre.notify_all();
        }
    }

    /// Tamaño de bloque del optimizador (0: el del perfil).
    pub(crate) fn fijar_bloque(&self, n: usize) {
        self.bloque.store(n, Ordering::Relaxed);
    }

    /// Tamaño de bloque para un grupo de esta clase: el del optimizador o el
    /// del perfil.
    pub(crate) fn bloque(&self, clase: ClaseDisco) -> usize {
        match self.bloque.load(Ordering::Relaxed) {
            0 => crate::ritmo::tamano_bloque(clase),
            n => n,
        }
    }

    /// Ejecutores lanzados por el grupo más grande (el máximo del tope).
    pub(crate) fn max_hilos_grupo(&self) -> usize {
        bloquear(&self.grupos)
            .iter()
            .map(|g| g.hilos())
            .max()
            .unwrap_or(0)
    }

    /// Clase del primer grupo (la de la copia, casi siempre la única).
    pub(crate) fn clase_principal(&self) -> Option<ClaseDisco> {
        bloquear(&self.grupos).first().map(|g| g.clase)
    }

    // --- fin Fase 6 ---

    /// Paralelismo de una clase en esta tarea.
    pub(crate) fn paralelismo(&self, clase: ClaseDisco, ordenado: bool) -> usize {
        self.hilos_fijos.unwrap_or_else(|| {
            copyza_opt::perfil::hilos_con_tareas(
                paralelismo(clase, ordenado),
                self.tareas.load(Ordering::Relaxed),
            )
        })
    }

    /// Clave de cola de unos discos de origen y de destino: los
    /// identificadores ordenados y sin repetir.
    pub(crate) fn clave(origen: &[DiscoFisico], destino: &[DiscoFisico]) -> Vec<IdDisco> {
        let mut clave: Vec<IdDisco> = origen.iter().chain(destino).map(|d| d.id.clone()).collect();
        clave.sort();
        clave.dedup();
        clave
    }

    /// El grupo de la clave de estos discos (lo crea si no existe).
    pub(crate) fn grupo(
        &self,
        origen: &[DiscoFisico],
        destino: &[DiscoFisico],
        ordenado: bool,
    ) -> Arc<Grupo> {
        let clave = Self::clave(origen, destino);
        let mut grupos = bloquear(&self.grupos);
        if let Some(g) = grupos.iter().find(|g| g.clave == clave) {
            return Arc::clone(g);
        }
        let todos: Vec<&DiscoFisico> = origen.iter().chain(destino).collect();
        let clase = todos
            .iter()
            .map(|d| clase_efectiva(d))
            .min_by_key(|c| rango(*c))
            .unwrap_or(ClaseDisco::Desconocido);
        let mut registro = bloquear(&self.discos);
        let discos = clave
            .iter()
            .map(|id| {
                let d = todos
                    .iter()
                    .find(|d| &d.id == id)
                    .map_or(ClaseDisco::Desconocido, |d| clase_efectiva(d));
                let permisos = self.paralelismo(d, ordenado);
                let disco = registro
                    .entry(id.clone())
                    .or_insert_with(|| {
                        Arc::new(DiscoEnCola {
                            id: id.clone(),
                            clase: d,
                            estado: Mutex::new((0, permisos)),
                            libre: Condvar::new(),
                            bytes_leidos: AtomicU64::new(0),
                            bytes_escritos: AtomicU64::new(0),
                            tope: Arc::clone(&self.tope),
                        })
                    })
                    .clone();
                disco.subir_permisos(permisos);
                (
                    disco,
                    origen.iter().any(|o| &o.id == id),
                    destino.iter().any(|o| &o.id == id),
                )
            })
            .collect();
        drop(registro);
        let g = Arc::new(Grupo {
            indice: grupos.len(),
            clave,
            clase,
            clase_origen: mas_lenta(origen),
            clase_destino: mas_lenta(destino),
            hilos: AtomicUsize::new(self.paralelismo(clase, ordenado)),
            ordenado: AtomicBool::new(ordenado || self.hilos_fijos.is_some()),
            discos,
        });
        grupos.push(Arc::clone(&g));
        g
    }

    /// El origen del grupo `i`, creado sin orden físico, resulta salir
    /// ordenado: sus discos pasan al paralelismo de «ordenado» (un HDD, de 1
    /// a 2). `true` si el grupo tiene ahora más ejecutores; hay que
    /// lanzarlos ([`Colas::completar`]). Solo cambia algo la primera vez.
    pub(crate) fn ordenar(&self, i: usize) -> bool {
        let Some(g) = self.grupo_numero(i) else {
            return false;
        };
        if g.ordenado.swap(true, Ordering::SeqCst) {
            return false;
        }
        for (d, _, _) in &g.discos {
            d.subir_permisos(self.paralelismo(d.clase, true));
        }
        let nuevos = self.paralelismo(g.clase, true);
        g.hilos.fetch_max(nuevos, Ordering::SeqCst) < nuevos
    }

    /// El grupo número `i`.
    pub(crate) fn grupo_numero(&self, i: usize) -> Option<Arc<Grupo>> {
        bloquear(&self.grupos).get(i).cloned()
    }

    /// Discos de la tarea, para el detector de ritmo (G) y el limitador (H).
    #[cfg_attr(not(test), allow(dead_code, reason = "lo usan G y H"))]
    pub(crate) fn discos(&self) -> Vec<Arc<DiscoEnCola>> {
        bloquear(&self.discos).values().cloned().collect()
    }

    /// Cambia cuántos ejecutores trabajan a la vez en un disco (G: caída de
    /// velocidad en USB; H: modo discreto). Mínimo 1. No lanza ni para
    /// hilos: los que sobran esperan su permiso.
    #[cfg_attr(not(test), allow(dead_code, reason = "lo usan G y H"))]
    pub(crate) fn fijar_paralelismo(&self, disco: &IdDisco, n: usize) {
        if let Some(d) = bloquear(&self.discos).get(disco) {
            d.fijar_permisos(n);
        }
    }
}

// ---- grupo del hilo actual ----

thread_local! {
    static GRUPO: RefCell<Option<Arc<Grupo>>> = const { RefCell::new(None) };
}

/// Ejecuta `f` como ejecutor del grupo `g`: sus llamadas al backend toman
/// los permisos de los discos del grupo y sus reintentos son los del grupo.
pub(crate) fn con_grupo<T>(g: Arc<Grupo>, f: impl FnOnce() -> T) -> T {
    GRUPO.with(|c| *c.borrow_mut() = Some(g));
    f()
}

/// Grupo del ejecutor que llama (ninguno en los demás hilos).
pub(crate) fn grupo_actual() -> Option<Arc<Grupo>> {
    GRUPO.with(|c| c.borrow().clone())
}

/// Número del grupo del ejecutor que llama.
pub(crate) fn indice_grupo_actual() -> Option<usize> {
    GRUPO.with(|c| c.borrow().as_ref().map(|g| g.indice))
}

// ---- backend ----

/// Envuelve el backend de la tarea. En los hilos de un grupo, cada lote toma
/// antes un permiso de cada disco de su clave y usa el tamaño de bloque de
/// su clase (gancho de G, [`crate::ritmo::tamano_bloque`]) y paga al freno
/// de la tarea (gancho de H, [`crate::limitador::con_freno`]). En los demás
/// hilos (verificadores, planificador) no cambia nada.
pub(crate) struct BackendEnCola {
    interior: Arc<dyn Backend>,
    mando: Arc<EstadoMando>,
    /// Discos de la tarea (el bloque del optimizador, Fase 6).
    discos: Arc<Discos>,
}

impl BackendEnCola {
    pub(crate) fn nuevo(
        interior: Arc<dyn Backend>,
        mando: Arc<EstadoMando>,
        discos: Arc<Discos>,
    ) -> Self {
        Self {
            interior,
            mando,
            discos,
        }
    }
}

impl Backend for BackendEnCola {
    fn nombre(&self) -> &'static str {
        self.interior.nombre()
    }

    fn capacidades(&self, origen: &InfoVolumen, destino: &InfoVolumen) -> Capacidades {
        self.interior.capacidades(origen, destino)
    }

    // --- F8B ---
    fn copia_en_servidor(&self, origen: &InfoVolumen, destino: &InfoVolumen) -> copyza_io::Soporte {
        self.interior.copia_en_servidor(origen, destino)
    }
    // --- fin F8B ---

    fn copiar_lote(&self, lote: &[Trabajo], buffers: &mut PoolDeBuffers, obs: &mut dyn Observador) {
        // --- R6: el turno de los discos entre copias del proceso ---
        let Some(_vuelo) = entrar_lote(&self.mando) else {
            for t in lote {
                obs.terminado(t.id, Err(ErrorIo::Cancelado));
            }
            return;
        };
        // --- fin R6 ---
        let Some(g) = grupo_actual() else {
            return self.interior.copiar_lote(lote, buffers, obs);
        };
        let bloque = self.discos.bloque(g.clase);
        if buffers.tamano() != bloque {
            *buffers = PoolDeBuffers::nuevo(bloque, buffers.alineacion());
        }
        let Some(_permisos) = g.adquirir(&self.mando) else {
            for t in lote {
                obs.terminado(t.id, Err(ErrorIo::Cancelado));
            }
            return;
        };
        crate::limitador::con_freno(obs, crate::limitador::Uso::Copia, |obs| {
            self.interior.copiar_lote(lote, buffers, obs);
        });
        g.contar(lote.iter().map(|t| t.tamano).sum());
    }

    fn leer_lote(&self, lote: &[Lectura], buffers: &mut PoolDeBuffers, obs: &mut dyn Observador) {
        // --- R6: el turno de los discos entre copias del proceso ---
        let Some(_vuelo) = entrar_lote(&self.mando) else {
            for l in lote {
                obs.terminado(l.id, Err(ErrorIo::Cancelado));
            }
            return;
        };
        // --- fin R6 ---
        let Some(g) = grupo_actual() else {
            return crate::limitador::con_freno(obs, crate::limitador::Uso::Relectura, |obs| {
                self.interior.leer_lote(lote, buffers, obs);
            });
        };
        let Some(_permisos) = g.adquirir(&self.mando) else {
            for l in lote {
                obs.terminado(l.id, Err(ErrorIo::Cancelado));
            }
            return;
        };
        crate::limitador::con_freno(obs, crate::limitador::Uso::Relectura, |obs| {
            self.interior.leer_lote(lote, buffers, obs);
        });
    }
}

// ---- canales de lotes por grupo ----
//
// Desde el rediseño (§2.1-§2.2) los ejecutores piden el trabajo a la cola
// viva de la tarea ([`crate::cola_viva`]), que también lanza los ejecutores
// de cada grupo ([`crate::cola_viva::Lanzadera`]).

// ---- cerrojos entre tareas ----

/// Con la feature `pruebas` (solo en los binarios de los tests), la de
/// [`crate::pruebas::VARIABLE_CERROJOS`] o una de la carpeta temporal: los
/// tests no dejan sus cerrojos en el `XDG_RUNTIME_DIR` del usuario ni, sin
/// él, junto a sus diarios.
#[cfg(feature = "pruebas")]
pub(crate) fn carpeta_cerrojos() -> PathBuf {
    std::env::var_os(crate::pruebas::VARIABLE_CERROJOS).map_or_else(
        || std::env::temp_dir().join("copyza-pruebas-cerrojos"),
        PathBuf::from,
    )
}

/// Carpeta de los cerrojos de disco: `$XDG_RUNTIME_DIR/copyza` y, si no
/// existe (macOS, sesiones sin systemd), `copyza/cerrojos` en la carpeta de
/// estado del usuario (junto a los diarios) o en la temporal.
#[cfg(not(feature = "pruebas"))]
pub(crate) fn carpeta_cerrojos() -> PathBuf {
    if let Some(d) = std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(d).join("copyza");
    }
    crate::carpeta_diarios_por_defecto()
        .and_then(|d| d.parent().map(|p| p.join("cerrojos")))
        .unwrap_or_else(|| std::env::temp_dir().join("copyza-cerrojos"))
}

/// Discos de `discos` que encadenan tareas (HDD y USB), ordenados y sin
/// repetir.
pub(crate) fn exclusivos(discos: &[DiscoFisico]) -> Vec<IdDisco> {
    let mut v: Vec<IdDisco> = discos
        .iter()
        .filter(|d| exclusiva(clase_efectiva(d)))
        .map(|d| d.id.clone())
        .collect();
    v.sort();
    v.dedup();
    v
}

// --- R6: turnos entre copias del proceso (fase3-rediseno §2.5) ---
//
// Dentro del proceso, un árbitro reparte el turno de cada disco exclusivo
// (HDD y USB) entre las tareas que lo usan, por orden de prioridad: el de
// llegada, salvo lo que cambie `Motor::priorizar`. Entre procesos (la CLI,
// otra instancia) sigue el cerrojo de cada disco, sin prioridad: el proceso
// lo tiene mientras alguna de sus tareas use el disco.
//
// - Una tarea tiene el turno si ninguna de las que van antes y comparten
//   alguno de sus discos lo quiere. Con «Empezar ya» (`Mando::empezar_ya`)
//   lo tiene siempre, y no echa a la que ya copiaba.
// - Si una tarea que copiaba deja de tenerlo (otra pasó delante), **cede**:
//   ningún lote suyo nuevo entra en el backend ([`BackendEnCola`]); los que
//   ya estaban terminan su fichero. Cuando no le queda ninguno dentro, suelta
//   el turno y la siguiente empieza. Queda en `en_cola` con su `disco`, y el
//   evento `turno` dice `prioridad`. Nada se cierra ni se borra: es la misma
//   espera que entre lotes, y vuelve sola cuando el disco queda libre.
// - Con una sola tarea por disco, cada lote toma el cerrojo del árbitro al
//   entrar y al salir (nada más); en discos sin turno (SSD, NVMe…) solo se
//   mira si la tarea está en el árbitro, sin cerrojo.

/// Una tarea del proceso con discos exclusivos.
#[derive(Debug)]
struct EnTurno {
    id: IdTarea,
    /// Sus discos exclusivos, ordenados y sin repetir.
    discos: Vec<IdDisco>,
    /// Los mismos, con su clase y modelo (para decir cuál espera).
    info: Vec<DiscoFisico>,
    mando: Arc<EstadoMando>,
    /// Prioridad: menor, antes.
    rango: u64,
    /// Tiene el turno (aunque esté cediéndolo: ver `cede`).
    activa: bool,
    /// Tiene que ceder el turno: no entra ningún lote suyo nuevo.
    cede: bool,
    /// Lotes suyos dentro del backend.
    en_vuelo: usize,
    /// Ha tenido el turno alguna vez: si espera, es por prioridad.
    empezada: bool,
}

impl EnTurno {
    fn comparte(&self, otra: &Self) -> bool {
        self.discos.iter().any(|d| otra.discos.contains(d))
    }

    /// El primero de sus discos que también usa `otra`.
    fn disco_comun(&self, otra: &Self) -> Option<DiscoFisico> {
        self.info
            .iter()
            .find(|d| otra.discos.contains(&d.id))
            .cloned()
    }
}

#[derive(Debug)]
struct Turnos {
    tareas: Vec<EnTurno>,
    /// Cerrojo entre procesos de cada disco que usa alguna tarea del
    /// proceso. `None`: no se pudo crear (carpeta sin permisos); ese disco no
    /// se encadena con otros procesos.
    cerrojos: Vec<(IdDisco, Option<File>)>,
    /// Rango de la siguiente que llegue.
    siguiente: u64,
    /// El último orden pedido: una tarea que llega después de que la
    /// interfaz la moviera ocupa el sitio que se le pidió.
    ultimo_orden: Vec<IdTarea>,
}

struct Arbitro {
    turnos: Mutex<Turnos>,
    cambio: Condvar,
}

static ARBITRO: Arbitro = Arbitro {
    turnos: Mutex::new(Turnos {
        tareas: Vec::new(),
        cerrojos: Vec::new(),
        siguiente: 0,
        ultimo_orden: Vec::new(),
    }),
    cambio: Condvar::new(),
};

/// Cada cuánto vuelve a mirar una tarea que espera (los cerrojos de otros
/// procesos no avisan, y la cancelación tampoco despierta al árbitro).
const VUELTA_TURNO: Duration = Duration::from_millis(100);

/// Toma el cerrojo entre procesos de cada disco de `discos` que el proceso
/// aún no tenga, en orden. `Err` con el disco que tiene otro proceso (los
/// tomados hasta ahí se quedan).
fn tomar_cerrojos(
    cerrojos: &mut Vec<(IdDisco, Option<File>)>,
    discos: &[IdDisco],
) -> Result<(), IdDisco> {
    let carpeta = carpeta_cerrojos();
    let mut carpeta_creada = false;
    for id in discos {
        if cerrojos.iter().any(|(d, _)| d == id) {
            continue;
        }
        if !carpeta_creada {
            let _ = std::fs::create_dir_all(&carpeta);
            carpeta_creada = true;
        }
        let ruta = carpeta.join(format!("disco-{}.lock", id.como_nombre()));
        let Ok(f) = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&ruta)
        else {
            cerrojos.push((id.clone(), None));
            continue;
        };
        match f.try_lock() {
            Ok(()) => cerrojos.push((id.clone(), Some(f))),
            Err(TryLockError::WouldBlock) => return Err(id.clone()),
            Err(TryLockError::Error(_)) => cerrojos.push((id.clone(), None)),
        }
    }
    Ok(())
}

/// Pone a las tareas de `orden` (las que estén) en ese orden, en los rangos
/// que ya ocupaban entre todas: las demás no se mueven.
fn aplicar_orden(t: &mut Turnos, orden: &[IdTarea]) {
    let mut indices: Vec<usize> = Vec::new();
    for id in orden {
        if let Some(i) = t.tareas.iter().position(|e| e.id == *id)
            && !indices.contains(&i)
        {
            indices.push(i);
        }
    }
    let mut rangos: Vec<u64> = indices.iter().map(|&i| t.tareas[i].rango).collect();
    rangos.sort_unstable();
    for (&i, r) in indices.iter().zip(rangos) {
        t.tareas[i].rango = r;
    }
}

/// Reparte los turnos y anota en cada mando su estado. `true` si alguna
/// tarea ganó, cedió o soltó el turno (hay que despertar a las que esperan).
fn recalcular(t: &mut Turnos) -> bool {
    let n = t.tareas.len();
    let antes_de: Vec<(bool, bool)> = t.tareas.iter().map(|e| (e.activa, e.cede)).collect();
    let mut orden: Vec<usize> = (0..n).collect();
    orden.sort_by_key(|&i| t.tareas[i].rango);

    // Quién quiere el turno: en orden de prioridad, la que no choca con
    // ninguna de las de antes que lo quieren. Una con «Empezar ya» no echa a
    // la que ya lo tenía, pero sí deja esperando a las que aún no empezaron.
    let mut quiere = vec![false; n];
    let mut tras: Vec<Option<usize>> = vec![None; n];
    let mut elegidas: Vec<usize> = Vec::new();
    for &i in &orden {
        let e = &t.tareas[i];
        if e.mando.cancelado() {
            continue;
        }
        let bloquea = elegidas.iter().copied().find(|&j| {
            let o = &t.tareas[j];
            e.comparte(o) && (!o.mando.empezar_ya_pedido() || !e.activa)
        });
        if e.mando.empezar_ya_pedido() || bloquea.is_none() {
            quiere[i] = true;
            elegidas.push(i);
        } else {
            tras[i] = bloquea;
        }
    }

    // Las que no lo quieren y lo tenían, ceden; lo sueltan al quedarse sin
    // lotes dentro.
    for (i, e) in t.tareas.iter_mut().enumerate() {
        if !quiere[i] && e.activa {
            e.cede = true;
            if e.en_vuelo == 0 {
                e.activa = false;
            }
        }
    }

    // Las que lo quieren, lo toman cuando las que lo ceden terminan su
    // fichero (salvo con «Empezar ya») y el proceso tiene los cerrojos.
    let mut fuera: Vec<Option<IdDisco>> = vec![None; n];
    for &i in &orden {
        if !quiere[i] {
            continue;
        }
        if t.tareas[i].activa {
            t.tareas[i].cede = false;
            continue;
        }
        if !t.tareas[i].mando.empezar_ya_pedido()
            && let Some(j) = (0..n).find(|&j| {
                j != i && t.tareas[j].activa && !quiere[j] && t.tareas[i].comparte(&t.tareas[j])
            })
        {
            tras[i] = Some(j);
            continue;
        }
        let discos = t.tareas[i].discos.clone();
        match tomar_cerrojos(&mut t.cerrojos, &discos) {
            Ok(()) => {
                let e = &mut t.tareas[i];
                e.activa = true;
                e.cede = false;
                e.empezada = true;
            }
            Err(d) => fuera[i] = Some(d),
        }
    }

    // Lo que ve cada tarea: el turno antes que el estado, para que la
    // interfaz sepa por qué espera en cuanto lo lea.
    for (i, e) in t.tareas.iter().enumerate() {
        if e.mando.cancelado() {
            continue;
        }
        if e.activa && !e.cede {
            e.mando.fijar_turno((None, None));
            e.mando.marcar_en_cola(false, None);
        } else if let Some(j) = tras[i] {
            let o = &t.tareas[j];
            let espera = if e.empezada {
                crate::EsperaTurno::Prioridad
            } else {
                crate::EsperaTurno::DiscoOcupado
            };
            e.mando.fijar_turno((Some(espera), Some(o.id)));
            e.mando.marcar_en_cola(true, e.disco_comun(o));
        } else if let Some(d) = &fuera[i] {
            // Lo tiene otro proceso: sin prioridad, como siempre.
            e.mando.fijar_turno((None, None));
            e.mando
                .marcar_en_cola(true, e.info.iter().find(|x| x.id == *d).cloned());
        }
    }

    // Los cerrojos de discos que ya no usa ninguna tarea del proceso.
    let tareas = &t.tareas;
    t.cerrojos
        .retain(|(d, _)| tareas.iter().any(|e| e.discos.contains(d)));

    t.tareas
        .iter()
        .zip(antes_de)
        .any(|(e, a)| (e.activa, e.cede) != a)
}

/// Algo cambió fuera del árbitro («Empezar ya»): reparte de nuevo.
pub(crate) fn turnos_cambiados() {
    let mut t = bloquear(&ARBITRO.turnos);
    recalcular(&mut t);
    drop(t);
    ARBITRO.cambio.notify_all();
}

/// El orden de prioridad de las tareas de `orden` entre ellas (la primera,
/// antes). Las que no estén en el árbitro se ignoran (no usan discos con
/// turno, o aún no han llegado: entonces ocupan su sitio al llegar).
pub(crate) fn priorizar(orden: &[IdTarea]) {
    let mut t = bloquear(&ARBITRO.turnos);
    t.ultimo_orden = orden.to_vec();
    aplicar_orden(&mut t, orden);
    recalcular(&mut t);
    drop(t);
    ARBITRO.cambio.notify_all();
}

/// Lote de una tarea dentro del backend; al soltarlo, sale.
pub(crate) struct EnVuelo(Option<IdTarea>);

impl Drop for EnVuelo {
    fn drop(&mut self) {
        let Some(id) = self.0.take() else { return };
        let mut t = bloquear(&ARBITRO.turnos);
        let Some(e) = t.tareas.iter_mut().find(|e| e.id == id) else {
            return;
        };
        e.en_vuelo = e.en_vuelo.saturating_sub(1);
        if e.en_vuelo == 0 && e.cede {
            // Terminó su fichero: suelta el turno.
            recalcular(&mut t);
            drop(t);
            ARBITRO.cambio.notify_all();
        }
    }
}

/// Antes de cada lote: espera a que la tarea tenga el turno (si usa discos
/// con turno). `None` si se cancela mientras espera.
pub(crate) fn entrar_lote(mando: &EstadoMando) -> Option<EnVuelo> {
    let Some(&id) = mando.turno.get() else {
        return Some(EnVuelo(None));
    };
    let mut t = bloquear(&ARBITRO.turnos);
    loop {
        if mando.cancelado() {
            return None;
        }
        let Some(e) = t.tareas.iter_mut().find(|e| e.id == id) else {
            return Some(EnVuelo(None));
        };
        if e.activa && !e.cede {
            e.en_vuelo += 1;
            return Some(EnVuelo(Some(id)));
        }
        t = match ARBITRO.cambio.wait_timeout(t, VUELTA_TURNO) {
            Ok((g, _)) => g,
            Err(p) => p.into_inner().0,
        };
        if recalcular(&mut t) {
            ARBITRO.cambio.notify_all();
        }
    }
}

/// La tarea está en el árbitro mientras viva este valor; al soltarlo sale,
/// el turno pasa a la siguiente y el proceso suelta los cerrojos de los
/// discos que ya no usa (el sistema los suelta solo si el proceso muere).
#[derive(Debug, Default)]
pub(crate) struct Cerrojos(Option<IdTarea>);

impl Drop for Cerrojos {
    fn drop(&mut self) {
        let Some(id) = self.0.take() else { return };
        let mut t = bloquear(&ARBITRO.turnos);
        t.tareas.retain(|e| e.id != id);
        recalcular(&mut t);
        drop(t);
        ARBITRO.cambio.notify_all();
    }
}

/// Da de alta la tarea `id` en el árbitro con sus discos exclusivos `ids` y
/// espera su turno. Mientras espera, el estado es `en_cola` (con el disco
/// que espera) y `tick` se llama cada 100 ms como mucho (para emitir los
/// cambios de estado); al tenerlo, vuelve. Si la tarea se cancela, deja de
/// esperar.
///
/// Un cerrojo entre procesos que no se puede crear (carpeta sin permisos)
/// no se espera: la tarea sigue sin encadenarse en ese disco con otros
/// procesos.
pub(crate) fn esperar_discos(
    id: IdTarea,
    ids: &[IdDisco],
    discos: &[DiscoFisico],
    mando: &Arc<EstadoMando>,
    mut tick: impl FnMut(),
) -> Cerrojos {
    if ids.is_empty() {
        return Cerrojos::default();
    }
    let info = ids
        .iter()
        .map(|i| {
            discos
                .iter()
                .find(|d| d.id == *i)
                .cloned()
                .unwrap_or_else(|| DiscoFisico::nuevo(i.0.clone(), ClaseDisco::Desconocido))
        })
        .collect();
    {
        let mut t = bloquear(&ARBITRO.turnos);
        let rango = t.siguiente;
        t.siguiente += 1;
        t.tareas.push(EnTurno {
            id,
            discos: ids.to_vec(),
            info,
            mando: Arc::clone(mando),
            rango,
            activa: false,
            cede: false,
            en_vuelo: 0,
            empezada: false,
        });
        if t.ultimo_orden.contains(&id) {
            let orden = t.ultimo_orden.clone();
            aplicar_orden(&mut t, &orden);
        }
    }
    let guarda = Cerrojos(Some(id));
    let _ = mando.turno.set(id);
    let mut esperando = false;
    loop {
        let mut t = bloquear(&ARBITRO.turnos);
        if recalcular(&mut t) {
            ARBITRO.cambio.notify_all();
        }
        if mando.cancelado() || t.tareas.iter().any(|e| e.id == id && e.activa) {
            break;
        }
        esperando = true;
        drop(match ARBITRO.cambio.wait_timeout(t, VUELTA_TURNO) {
            Ok((g, _)) => g,
            Err(p) => p.into_inner().0,
        });
        tick();
    }
    if esperando {
        if mando.cancelado() {
            mando.marcar_en_cola(false, None);
        }
        tick();
    }
    guarda
}

// --- fin R6 ---

#[cfg(all(test, feature = "pruebas"))]
mod tests {
    use super::*;

    #[test]
    fn paralelismo_por_clase() {
        assert_eq!(paralelismo(ClaseDisco::Nvme, false), 8);
        assert_eq!(paralelismo(ClaseDisco::Ssd, false), 4);
        assert_eq!(paralelismo(ClaseDisco::Hdd, false), 1);
        assert_eq!(paralelismo(ClaseDisco::Hdd, true), 2);
        assert_eq!(paralelismo(ClaseDisco::Usb, false), 2);
        assert_eq!(paralelismo(ClaseDisco::Red, false), 4);
        assert_eq!(paralelismo(ClaseDisco::Memoria, false), 8);
        assert_eq!(paralelismo(ClaseDisco::Desconocido, false), 8);
    }

    #[test]
    fn clave_y_disco_compartido() {
        let p = crate::pruebas::PREFIJO_DISCO_SIMULADO;
        let a = DiscoFisico::nuevo(format!("{p}a"), ClaseDisco::Hdd);
        let b = DiscoFisico::nuevo(format!("{p}b"), ClaseDisco::Nvme);
        let c = DiscoFisico::nuevo(format!("{p}c"), ClaseDisco::Ssd);
        let d = Discos::nuevo(0);
        let g1 = d.grupo(std::slice::from_ref(&a), std::slice::from_ref(&c), false);
        let g2 = d.grupo(std::slice::from_ref(&b), std::slice::from_ref(&c), false);
        let g3 = d.grupo(std::slice::from_ref(&a), std::slice::from_ref(&c), false);
        assert_eq!(g1.indice, g3.indice);
        assert_ne!(g1.indice, g2.indice);
        assert_eq!((g1.clase, g1.hilos()), (ClaseDisco::Hdd, 1));
        assert_eq!((g2.clase, g2.hilos()), (ClaseDisco::Ssd, 4));
        assert_eq!(g1.clase_origen, Some(ClaseDisco::Hdd));
        assert_eq!(g1.clase_destino, Some(ClaseDisco::Ssd));
        // El SSD compartido tiene un solo semáforo con 4 permisos.
        let ssd: Vec<_> = d.discos().into_iter().filter(|x| x.id == c.id).collect();
        assert_eq!(ssd.len(), 1);
        assert_eq!(ssd[0].permisos(), 4);
        d.fijar_paralelismo(&c.id, 1);
        assert_eq!(ssd[0].permisos(), 1);
        // --hilos manda.
        let fijo = Discos::nuevo(3);
        let g = fijo.grupo(&[a], &[c], false);
        assert_eq!(g.hilos(), 3);
        // Con --hilos, saber que el origen va ordenado no cambia nada.
        assert!(!fijo.ordenar(g.indice));
        assert_eq!(g.hilos(), 3);
    }

    /// Un grupo de un HDD creado sin orden (el primer fichero planificado no
    /// tenía posición) sube a 2 ejecutores y 2 permisos al saberse ordenado,
    /// una sola vez; uno de un SSD no cambia.
    #[test]
    fn un_hdd_sube_a_dos_al_saberse_ordenado() {
        let p = crate::pruebas::PREFIJO_DISCO_SIMULADO;
        let hdd = DiscoFisico::nuevo(format!("{p}hdd"), ClaseDisco::Hdd);
        let nvme = DiscoFisico::nuevo(format!("{p}nvme"), ClaseDisco::Nvme);
        let ssd = DiscoFisico::nuevo(format!("{p}ssd"), ClaseDisco::Ssd);
        let d = Discos::nuevo(0);
        let g = d.grupo(
            std::slice::from_ref(&hdd),
            std::slice::from_ref(&nvme),
            false,
        );
        assert_eq!(g.hilos(), 1);
        assert!(d.ordenar(g.indice));
        assert_eq!(g.hilos(), 2);
        let semaforo = |id: &IdDisco| {
            d.discos()
                .into_iter()
                .find(|x| &x.id == id)
                .map(|x| x.permisos())
        };
        assert_eq!(semaforo(&hdd.id), Some(2));
        assert_eq!(semaforo(&nvme.id), Some(8));
        assert!(!d.ordenar(g.indice), "solo la primera vez");
        let g2 = d.grupo(
            std::slice::from_ref(&ssd),
            std::slice::from_ref(&nvme),
            false,
        );
        assert!(!d.ordenar(g2.indice));
        assert_eq!(g2.hilos(), 4);
        // Creado ya ordenado: nada que subir.
        let otro = Discos::nuevo(0);
        let g3 = otro.grupo(&[hdd], &[nvme], true);
        assert_eq!(g3.hilos(), 2);
        assert!(!otro.ordenar(g3.indice));
    }

    #[test]
    fn sin_simular_la_clase_real_no_cuenta() {
        // Con la feature `pruebas` y sin forzar la clase, un disco real sale
        // desconocido (salvo que la CI fuerce una clase con la variable).
        if crate::pruebas::clase_forzada().is_none() {
            let real = DiscoFisico::nuevo("8:0", ClaseDisco::Hdd);
            assert_eq!(clase_efectiva(&real), ClaseDisco::Desconocido);
            assert!(exclusivos(&[real]).is_empty());
        }
    }
}
