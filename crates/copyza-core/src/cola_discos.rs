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
//!   NVMe no se encadena.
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
pub(crate) fn paralelismo(clase: ClaseDisco, ordenado: bool) -> usize {
    match clase {
        ClaseDisco::Hdd if ordenado => 2,
        ClaseDisco::Hdd => 1,
        ClaseDisco::Usb => 2,
        ClaseDisco::Ssd | ClaseDisco::Red => 4,
        _ => 8,
    }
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
            if e.0 < e.1 {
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
}

impl Discos {
    pub(crate) fn nuevo(hilos: u32) -> Self {
        Self {
            hilos_fijos: (hilos != 0).then_some(hilos as usize),
            discos: Mutex::default(),
            grupos: Mutex::default(),
            ejecutores: AtomicU64::new(0),
            freno: Arc::default(),
        }
    }

    /// Paralelismo de una clase en esta tarea.
    pub(crate) fn paralelismo(&self, clase: ClaseDisco, ordenado: bool) -> usize {
        self.hilos_fijos
            .unwrap_or_else(|| paralelismo(clase, ordenado))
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
}

impl BackendEnCola {
    pub(crate) fn nuevo(interior: Arc<dyn Backend>, mando: Arc<EstadoMando>) -> Self {
        Self { interior, mando }
    }
}

impl Backend for BackendEnCola {
    fn nombre(&self) -> &'static str {
        self.interior.nombre()
    }

    fn capacidades(&self, origen: &InfoVolumen, destino: &InfoVolumen) -> Capacidades {
        self.interior.capacidades(origen, destino)
    }

    fn copiar_lote(&self, lote: &[Trabajo], buffers: &mut PoolDeBuffers, obs: &mut dyn Observador) {
        let Some(g) = grupo_actual() else {
            return self.interior.copiar_lote(lote, buffers, obs);
        };
        let bloque = crate::ritmo::tamano_bloque(g.clase);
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

/// Carpeta de los cerrojos de disco: `$XDG_RUNTIME_DIR/copyza` y, si no
/// existe (macOS, sesiones sin systemd), `copyza/cerrojos` en la carpeta de
/// estado del usuario (junto a los diarios) o en la temporal.
pub(crate) fn carpeta_cerrojos() -> PathBuf {
    #[cfg(feature = "pruebas")]
    if let Some(d) = std::env::var_os(crate::pruebas::VARIABLE_CERROJOS) {
        return PathBuf::from(d);
    }
    if let Some(d) = std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(d).join("copyza");
    }
    crate::carpeta_diarios_por_defecto()
        .and_then(|d| d.parent().map(|p| p.join("cerrojos")))
        .unwrap_or_else(|| std::env::temp_dir().join("copyza-cerrojos"))
}

/// Cerrojos de disco tomados; se sueltan al soltar el valor (y el sistema
/// los suelta solo si el proceso muere).
#[derive(Debug, Default)]
pub(crate) struct Cerrojos(
    #[allow(dead_code, reason = "se guardan para soltarlos al final")] Vec<File>,
);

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

/// Toma el cerrojo de cada disco de `ids`, en orden. Si otro proceso (u otra
/// tarea) tiene alguno, llama a `en_cola(true)` y espera, mirando cada
/// 100 ms; al tenerlos todos, `en_cola(false)`. Mientras espera, `tick` se
/// llama en cada vuelta (para emitir los cambios de estado). Si la tarea se
/// cancela, deja de esperar y devuelve lo que tenga.
///
/// Un cerrojo que no se puede crear (carpeta sin permisos) no se espera: la
/// tarea sigue sin encadenarse en ese disco.
pub(crate) fn esperar_discos(
    ids: &[IdDisco],
    discos: &[DiscoFisico],
    mando: &EstadoMando,
    mut tick: impl FnMut(),
) -> Cerrojos {
    let mut tomados = Vec::new();
    if ids.is_empty() {
        return Cerrojos(tomados);
    }
    let carpeta = carpeta_cerrojos();
    let _ = std::fs::create_dir_all(&carpeta);
    let mut esperando = false;
    for id in ids {
        let ruta = carpeta.join(format!("disco-{}.lock", id.como_nombre()));
        let Ok(f) = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&ruta)
        else {
            continue;
        };
        loop {
            match f.try_lock() {
                Ok(()) => break,
                Err(TryLockError::WouldBlock) => {}
                Err(TryLockError::Error(_)) => break,
            }
            if mando.cancelado() {
                if esperando {
                    mando.marcar_en_cola(false, None);
                    tick();
                }
                return Cerrojos(tomados);
            }
            if !esperando {
                esperando = true;
                // El disco que se espera, para la interfaz (Fase 3).
                let disco = discos.iter().find(|d| d.id == *id).cloned();
                mando.marcar_en_cola(true, disco);
            }
            tick();
            mando.dormir(Duration::from_millis(100));
        }
        tomados.push(f);
    }
    if esperando {
        mando.marcar_en_cola(false, None);
        tick();
    }
    Cerrojos(tomados)
}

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
