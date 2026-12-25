// SPDX-License-Identifier: GPL-3.0-or-later

//! La aplicación: conecta la ventana con el puente de copyza-vista, el motor
//! y el hilo de servicios (fase3 §2.2).
//!
//! - **Hilo de la interfaz**: solo aplica instantáneas a los modelos
//!   ([`crate::ventana`]) y llama al `Mando`, que no bloquea. Nunca hace E/S.
//! - **Puente**: vacía los canales de todas las tareas y deja una
//!   instantánea en el buzón; avisa con `upgrade_in_event_loop` y como mucho
//!   hay una entrega en vuelo (§2.3).
//! - **Servicios**: un hilo con una cola de trabajos para todo lo lento
//!   (`Motor::iniciar`, `reanudar`, `pendientes()`, exportar eventos); el
//!   resultado vuelve a la interfaz con `upgrade_in_event_loop`.
//!
//! Los paquetes E, F, G, H, I y J conectan lo suyo en [`App::conectar`], cada
//! uno en su sección marcada («// --- X: … ---»).

use std::collections::HashMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak as WeakArc};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use copyza_core::{
    Destino, ErrorMotor, IdTarea, Mando, Motor, Opciones, Operacion, Peticion, PoliticaConflictos,
    ResumenDiario, Tarea,
};
use copyza_vista::{Ajustes, Apertura, Buzon, Idioma, Puente, RelojReal, formato, textos};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel, Weak};
use std::sync::mpsc::Sender;

use crate::ventana;
use crate::{AjustesUi, PendienteUi, VentanaPrincipal};

/// Cuánto se espera al puente al exportar los eventos de una tarea.
const ESPERA_EXPORTAR: Duration = Duration::from_secs(5);

/// Fábrica de motores: el de verdad o, en los tests, uno con dobles.
pub type FabricaMotor = Arc<dyn Fn() -> Motor + Send + Sync>;

/// Con qué se arranca la aplicación.
#[derive(Clone)]
pub struct Config {
    /// Crea el motor de cada tarea.
    pub motor: FabricaMotor,
    /// Carpeta de los diarios; `None`, la de por defecto del motor.
    pub carpeta_diarios: Option<PathBuf>,
    /// Dónde se guardan los eventos exportados desde «Detalles técnicos»; `None`,
    /// `eventos/` junto a la carpeta de los diarios.
    pub carpeta_eventos: Option<PathBuf>,
    /// Ajustes (cómo se abre cada copia, política de conflictos…).
    pub ajustes: Ajustes,
    /// Idioma de los textos que salen de Rust.
    pub idioma: Idioma,
    // --- E: conflictos (política recordada) ---
    /// Política de conflictos elegida con «recordar siempre» (manda sobre la
    /// de `ajustes` en las copias siguientes) y dónde se guarda.
    pub recordadas: copyza_vista::decisiones::Recordadas,
    /// Límite de velocidad de las copias (`COPYZA_LIMITE`, para medir la
    /// interfaz durante una copia larga; los perfiles del paquete J lo
    /// ofrecerán en la interfaz).
    pub limite_bytes_s: Option<u64>,
    // --- F: nueva copia ---
    /// Cómo se piden rutas al usuario (orígenes y destino de una copia
    /// nueva); `None`, los diálogos del sistema (`rfd`).
    pub elegir: Option<crate::entrada::ElegirRutas>,
    // --- J: favoritos y perfiles ---
    /// Cómo se mira si un favorito se puede usar (si existe la carpeta y su
    /// disco); `None`, el sistema de verdad.
    pub sondeo: Option<crate::ajustes::SondeoCompartido>,
    /// Dónde se hacen los trabajos lentos de los ajustes (mirar discos, leer
    /// el historial, guardar `ajustes.json`): en el hilo de servicios o, en
    /// los tests sin bucle de eventos, en línea.
    pub trabajos_ajustes: crate::historial::Trabajos,
    // --- R6: turnos entre copias ---
    /// Qué se hace con el orden nuevo de la columna; `None`,
    /// `Motor::priorizar` (los tests miran las llamadas).
    pub priorizar: Option<Priorizar>,
    // --- fin R6 ---
}

// --- R6 ---
/// Recibe el orden de prioridad de las copias (el de la columna).
pub type Priorizar = Arc<dyn Fn(&[IdTarea]) + Send + Sync>;
// --- fin R6 ---

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("carpeta_diarios", &self.carpeta_diarios)
            .field("carpeta_eventos", &self.carpeta_eventos)
            .field("ajustes", &self.ajustes)
            .field("idioma", &self.idioma)
            .field("limite_bytes_s", &self.limite_bytes_s)
            .finish_non_exhaustive()
    }
}

impl Config {
    /// El motor de verdad, las carpetas de por defecto y estos ajustes.
    pub fn con_ajustes(ajustes: Ajustes) -> Self {
        // --- K: el de los ajustes o español. El del sistema lo pone
        // `ejecutar` (`idioma::elegido`): así los tests, que no lo piden,
        // salen en español en cualquier máquina.
        let idioma = ajustes.idioma.unwrap_or(Idioma::Es);
        Self {
            motor: Arc::new(Motor::nuevo),
            carpeta_diarios: None,
            carpeta_eventos: None,
            ajustes,
            idioma,
            // --- E: conflictos (política recordada) ---
            recordadas: copyza_vista::decisiones::Recordadas::por_defecto(),
            limite_bytes_s: std::env::var("COPYZA_LIMITE")
                .ok()
                .and_then(|v| v.trim().parse().ok())
                .filter(|&n: &u64| n > 0),
            // --- F: nueva copia ---
            elegir: None,
            // --- J: favoritos y perfiles ---
            sondeo: None,
            trabajos_ajustes: crate::historial::Trabajos::Hilos,
            // --- R6 ---
            priorizar: None,
        }
    }

    fn carpeta_eventos(&self) -> Option<PathBuf> {
        self.carpeta_eventos.clone().or_else(|| {
            self.carpeta_diarios
                .clone()
                .or_else(copyza_core::carpeta_diarios_por_defecto)
                .and_then(|d| d.parent().map(|p| p.join("eventos")))
        })
    }

    /// Opciones del motor para una copia nueva desde la interfaz.
    fn opciones(&self) -> Opciones {
        let o = Opciones {
            limite_bytes_s: self.limite_bytes_s,
            conflictos: PoliticaConflictos {
                saltar_identicos: true,
                // --- E: conflictos (política recordada) ---
                si_difieren: self.recordadas.politica(self.ajustes.conflictos),
            },
            carpeta_diarios: self.carpeta_diarios.clone(),
            ..Opciones::default()
        };
        // --- R7: los de los Ajustes del arranque (src/ajustes.rs pone
        // encima los de ahora) ---
        self.ajustes.opciones(&o)
    }
}

/// Lo que comparten la interfaz y el hilo de servicios.
struct Compartido {
    config: Config,
    puente: Puente,
    mandos: Mutex<HashMap<IdTarea, Mando>>,
    tareas: Mutex<Vec<Tarea>>,
    // --- R3: la copia de la que se pidió la historia al puente ---
    grafica: Mutex<Option<IdTarea>>,
    // --- R4: la copia de la que se pidió la cola al puente ---
    cola: Mutex<Option<IdTarea>>,
    // --- fin R4 ---
}

fn bloquear<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Compartido {
    fn mando(&self, id: IdTarea) -> Option<Mando> {
        bloquear(&self.mandos).get(&id).cloned()
    }

    /// Sigue una tarea recién creada: el puente lee sus eventos y la interfaz
    /// guarda su mando.
    fn registrar(&self, tarea: Tarea) {
        let id = tarea.id();
        bloquear(&self.mandos).insert(id, tarea.mando());
        self.puente.anadir(id, tarea.eventos().clone());
        // --- R3: la historia de la gráfica se pide al elegirla
        // (`sincronizar_grafica`) ---
        bloquear(&self.tareas).push(tarea);
    }

    // --- R3 ---
    /// Pide al puente la historia de la copia elegida si tiene la gráfica
    /// desplegada, y deja de pedir la de la anterior: solo se pide una.
    fn sincronizar_grafica(&self, ui: &VentanaPrincipal) {
        let quiere = ventana::grafica_pedida(ui);
        let mut pedida = bloquear(&self.grafica);
        if *pedida == quiere {
            return;
        }
        if let Some(vieja) = pedida.take() {
            self.puente.mostrar_grafico(vieja, false);
        }
        if let Some(nueva) = quiere {
            self.puente.mostrar_grafico(nueva, true);
        }
        *pedida = quiere;
    }

    // --- R6: turnos entre copias ---
    /// Pasa al motor el orden de prioridad de la columna (es global al
    /// proceso: vale cualquier motor de la fábrica).
    fn priorizar(&self, orden: &[IdTarea]) {
        match &self.config.priorizar {
            Some(f) => f(orden),
            None => (self.config.motor)().priorizar(orden),
        }
    }
    // --- fin R6 ---

    // --- R4: la cola de la copia ---
    /// Pide al puente la instantánea de la cola de la copia elegida si su
    /// panel de la cola se ve, y deja de pedir la de la anterior.
    fn sincronizar_cola(&self, ui: &VentanaPrincipal) {
        let quiere = crate::cola::pedida(ui);
        let mut pedida = bloquear(&self.cola);
        if *pedida == quiere {
            return;
        }
        if let Some(vieja) = pedida.take() {
            self.puente.mostrar_cola(vieja, false);
        }
        if let Some(nueva) = quiere {
            self.puente.mostrar_cola(nueva, true);
        }
        *pedida = quiere;
    }
    // --- fin R4 ---

    /// Saca una tarea terminada de la lista y espera a su hilo (desde el
    /// hilo de servicios).
    fn soltar(&self, id: IdTarea) -> Option<Tarea> {
        bloquear(&self.mandos).remove(&id);
        let mut tareas = bloquear(&self.tareas);
        let i = tareas.iter().position(|t| t.id() == id)?;
        Some(tareas.swap_remove(i))
    }
}

/// Las copias terminadas cuya tarea ya se soltó (hilo de la interfaz).
#[derive(Default)]
struct Liberar {
    app: std::rc::Weak<Interior>,
    liberadas: std::collections::HashSet<IdTarea>,
}

thread_local! {
    static LIBERAR: std::cell::RefCell<Liberar> = std::cell::RefCell::default();
}

/// Suelta la [`Tarea`] de cada copia que acaba de terminar (su hilo, su
/// informe y su mando: la tarjeta sigue con la instantánea del puente) y
/// devuelve al sistema la memoria libre del asignador
/// ([`copyza_io::devolver_memoria_libre`]). Lo hace el hilo de servicios:
/// esperar al hilo de la tarea puede tardar lo que tarde en cerrar su diario.
/// Sin esto, cada copia terminada retiene su tarea hasta que se cierra la
/// tarjeta y la memoria liberada se queda en las arenas de glibc (fase
/// `cien` de medir.py, `docs/benchmarks.md`).
fn liberar_terminadas(inst: &copyza_vista::Instantanea) {
    let (app, nuevas) = LIBERAR.with_borrow_mut(|l| {
        let nuevas: Vec<IdTarea> = inst
            .tareas
            .iter()
            .filter(|t| t.terminada())
            .map(|t| t.id)
            .filter(|id| l.liberadas.insert(*id))
            .collect();
        // Las que ya no están (tarjeta cerrada) no hace falta recordarlas.
        l.liberadas.retain(|id| inst.tarea(*id).is_some());
        (l.app.upgrade(), nuevas)
    });
    let Some(app) = app else { return };
    if nuevas.is_empty() {
        return;
    }
    let c = Arc::clone(&app.compartido);
    app.servicios.encargar(move || {
        for id in nuevas {
            if let Some(t) = c.soltar(id)
                && let Err(e) = t.esperar()
            {
                eprintln!("copyza-app: {e}");
            }
        }
        copyza_io::devolver_memoria_libre();
    });
}

/// Hilo de servicios: una cola de trabajos lentos.
struct Servicios {
    cola: Option<Sender<Box<dyn FnOnce() + Send>>>,
    hilo: Option<JoinHandle<()>>,
}

impl Servicios {
    fn iniciar() -> std::io::Result<Self> {
        let (tx, rx) = std::sync::mpsc::channel::<Box<dyn FnOnce() + Send>>();
        let hilo = std::thread::Builder::new()
            .name("copyza-servicios".to_owned())
            .spawn(move || {
                for trabajo in rx {
                    trabajo();
                }
            })?;
        Ok(Self {
            cola: Some(tx),
            hilo: Some(hilo),
        })
    }

    fn encargar(&self, trabajo: impl FnOnce() + Send + 'static) {
        if let Some(c) = &self.cola {
            // Solo falla si el hilo ya terminó (al cerrar): no hay nada que
            // hacer con el trabajo.
            let _ = c.send(Box::new(trabajo));
        }
    }
}

impl Drop for Servicios {
    fn drop(&mut self) {
        self.cola = None;
        if let Some(h) = self.hilo.take() {
            // Un pánico del hilo ya se vio en su salida; aquí no se relanza
            // (un pánico dentro de un `Drop` puede abortar).
            let _ = h.join();
        }
    }
}

struct Interior {
    ui: Weak<VentanaPrincipal>,
    compartido: Arc<Compartido>,
    servicios: Servicios,
}

/// La aplicación en marcha. Se clona barato (es un `Rc`) y vive en el hilo
/// de la interfaz.
#[derive(Clone)]
pub struct App {
    interior: Rc<Interior>,
}

impl std::fmt::Debug for App {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("App").finish_non_exhaustive()
    }
}

impl App {
    /// Arranca el puente y el hilo de servicios y conecta los callbacks de
    /// la ventana. Llamar desde el hilo de la interfaz.
    pub fn conectar(ui: &VentanaPrincipal, config: Config) -> std::io::Result<Self> {
        let idioma = config.idioma;
        let celda: Arc<OnceLock<Arc<Buzon>>> = Arc::new(OnceLock::new());
        // --- R3: para pedir la historia de la gráfica tras cada entrega ---
        let celda_compartido: Arc<OnceLock<WeakArc<Compartido>>> = Arc::new(OnceLock::new());
        let entrega = {
            let celda = Arc::clone(&celda);
            let celda_compartido = Arc::clone(&celda_compartido);
            let debil = ui.as_weak();
            move || {
                let celda = Arc::clone(&celda);
                let celda_compartido = Arc::clone(&celda_compartido);
                // --- L: medida de la interfaz ---
                crate::medir::entrega();
                // Si el bucle de eventos ya terminó (al cerrar), no hay a
                // quién entregar.
                let _ = debil.upgrade_in_event_loop(move |ui| {
                    if let Some(b) = celda.get()
                        && let Some(inst) = b.tomar()
                    {
                        // --- L: medida de la interfaz ---
                        let antes = crate::medir::antes_de_aplicar();
                        // --- R3: «Cada copia nueva se abre», tal como esté
                        // ahora en los ajustes ---
                        let apertura =
                            Apertura::de_codigo(ui.global::<AjustesUi<'_>>().get_apertura());
                        ventana::aplicar(&ui, &inst, idioma, apertura);
                        if let Some(c) = celda_compartido.get().and_then(WeakArc::upgrade) {
                            c.sincronizar_grafica(&ui);
                            // --- R4: la cola de la elegida ---
                            c.sincronizar_cola(&ui);
                        }
                        // --- R4 ---
                        crate::cola::aplicar(&ui, &inst);
                        // --- E: conflictos ---
                        crate::conflictos::aplicar(&inst);
                        // --- G: bandeja ---
                        crate::bandeja::aplicar(&ui, &inst);
                        // --- H: al terminar ---
                        crate::al_terminar::observar(&ui, &inst);
                        // --- J: «al terminar» de los perfiles ---
                        crate::ajustes::observar(&ui, &inst);
                        // --- K: región viva (fin, errores y conflictos) ---
                        crate::accesibilidad::anunciar(&ui, &inst);
                        // Las terminadas sueltan su tarea y la memoria libre.
                        liberar_terminadas(&inst);
                        // --- L: medida de la interfaz ---
                        crate::medir::aplicada(&ui, &inst, antes);
                    }
                });
            }
        };
        // --- K: región viva ---
        crate::accesibilidad::conectar(idioma);
        let puente = Puente::iniciar(entrega, RelojReal::nuevo())?;
        let _ = celda.set(puente.buzon());
        let compartido = Arc::new(Compartido {
            config,
            puente,
            mandos: Mutex::default(),
            tareas: Mutex::default(),
            grafica: Mutex::default(),
            // --- R4 ---
            cola: Mutex::default(),
        });
        let _ = celda_compartido.set(Arc::downgrade(&compartido));
        let app = Self {
            interior: Rc::new(Interior {
                ui: ui.as_weak(),
                compartido,
                servicios: Servicios::iniciar()?,
            }),
        };
        LIBERAR.with_borrow_mut(|l| {
            l.app = Rc::downgrade(&app.interior);
            l.liberadas.clear();
        });
        app.conectar_tarjetas(ui);
        app.conectar_pendientes(ui);
        // --- E: conflictos ---
        app.conectar_conflictos(ui);
        // --- F: nueva copia, soltar, vista previa y atajos ---
        let elegir = app
            .compartido()
            .config
            .elegir
            .clone()
            .unwrap_or_else(crate::entrada::con_rfd);
        crate::entrada::conectar(ui, app.clone(), elegir);
        // --- Fase 5: equipos emparejados ---
        crate::equipos::conectar(ui, app.idioma());
        // --- F8B: copias programadas ---
        crate::programadas::conectar(ui, app.idioma());
        // --- G: bandeja, notificaciones e instancia única ---
        // (`conectar_escritorio`, aparte: los tests que no lo piden no lo tienen)
        // --- H: al terminar ---
        // Se conecta en `lib.rs` (`ventana`), que tiene el escritorio.
        // --- I: historial ---
        // --- R5: Repetir, Reintentar y Seguir donde se quedó lanzan tareas ---
        let (a, b) = (app.clone(), app.clone());
        let acciones = crate::historial::Acciones {
            iniciar: std::rc::Rc::new(move |p| a.iniciar(p)),
            reanudar: std::rc::Rc::new(move |d| b.reanudar(d)),
            carpeta_diarios: app.compartido().config.carpeta_diarios.clone(),
        };
        crate::historial::conectar_app(ui, acciones, idioma);
        // --- fin R5 ---
        // --- J: favoritos y perfiles ---
        crate::ajustes::conectar(ui, app.clone());
        // --- R4: la cola de la copia ---
        // Débil: el panel no alarga la vida de la aplicación.
        let c = Arc::downgrade(app.compartido());
        crate::cola::conectar(
            ui,
            Rc::new(move |id| {
                c.upgrade()?
                    .mando(id)
                    .map(|m| Box::new(m) as Box<dyn copyza_vista::cola::MandoCola>)
            }),
            idioma,
        );
        // --- fin R4 ---
        Ok(app)
    }

    // --- J: favoritos y perfiles ---
    /// Encarga un trabajo lento al hilo de servicios.
    pub(crate) fn encargar(&self, trabajo: impl FnOnce() + Send + 'static) {
        self.interior.servicios.encargar(trabajo);
    }

    /// La configuración con la que arrancó.
    pub(crate) fn config(&self) -> &Config {
        &self.compartido().config
    }

    /// Como [`App::iniciar`], y llama a `tras` con el identificador de la
    /// tarea (en el hilo de servicios) justo antes de que la siga el puente.
    pub(crate) fn iniciar_y(
        &self,
        mut peticion: Peticion,
        tras: impl FnOnce(IdTarea) + Send + 'static,
    ) {
        // --- R1: la ventana siempre quiere la instantánea de la cola ---
        peticion.opciones.eventos_cola = true;
        // --- fin R1 ---
        let c = Arc::clone(self.compartido());
        let ui = self.interior.ui.clone();
        self.interior.servicios.encargar(move || {
            let motor = (c.config.motor)();
            match motor.iniciar(peticion) {
                Ok(t) => {
                    tras(t.id());
                    c.registrar(t);
                }
                Err(e) => avisar(&ui, &texto_error_inicio(&e, c.config.idioma)),
            }
        });
    }
    // --- fin J ---

    // --- E: conflictos ---
    /// Panel de conflictos y errores (src/conflictos.rs): las decisiones van
    /// al `Mando` de cada tarea; «recordar siempre» cambia la política de
    /// las copias siguientes y la guarda en `ajustes.json` desde el hilo de
    /// servicios; «Reintentar los fallidos» lanza tareas nuevas.
    fn conectar_conflictos(&self, ui: &VentanaPrincipal) {
        use copyza_vista::decisiones::{Decisor, Reintento};
        let c = Arc::clone(self.compartido());
        let decisor: crate::conflictos::FabricaDecisor =
            Rc::new(move |id| c.mando(id).map(|m| Box::new(m) as Box<dyn Decisor>));
        let app = self.clone();
        let recordar = Rc::new(move |r| {
            let recordadas = app.compartido().config.recordadas.clone();
            recordadas.recordar(r);
            app.interior.servicios.encargar(move || {
                if let Err(e) = recordadas.guardar() {
                    eprintln!("copyza-app: no se pudo guardar la política de conflictos: {e}");
                }
            });
        });
        let app = self.clone();
        let reintentar = Rc::new(move |r: Reintento| {
            app.iniciar(Peticion {
                operacion: r.operacion,
                origenes: r.origenes,
                destino: r.destino,
                // --- R7: con los Ajustes de ahora ---
                opciones: crate::ajustes::generales(app.compartido().config.opciones()),
            });
        });
        crate::conflictos::conectar(
            ui,
            crate::conflictos::Enlaces {
                decisor,
                recordar,
                reintentar,
                idioma: self.idioma(),
                zona: copyza_vista::fecha::Zona::Sistema,
            },
        );
    }

    // --- F: nueva copia ---
    /// Opciones del motor para una copia nueva desde la interfaz.
    pub(crate) fn opciones_nueva(&self) -> Opciones {
        // --- J: con el perfil elegido en la nueva copia ---
        crate::ajustes::opciones(
            self.compartido().config.opciones(),
            crate::ajustes::Cual::Elegido,
        )
    }

    // --- R7: el límite de los Ajustes, en las copias en marcha ---
    /// Cambia el límite de velocidad de las copias en marcha, salvo las de
    /// `salvo` (su perfil trae uno propio). Con `COPYZA_LIMITE` no se toca.
    pub(crate) fn fijar_limite_en_marcha(
        &self,
        limite: Option<u64>,
        salvo: &std::collections::HashSet<IdTarea>,
    ) {
        if self.compartido().config.limite_bytes_s.is_some() {
            return;
        }
        for (id, m) in bloquear(&self.compartido().mandos).iter() {
            if !salvo.contains(id) {
                // Una copia que ya terminó dice que no: no importa.
                let _ = m.fijar_limite(limite);
            }
        }
    }
    // --- fin R7 ---

    /// La fábrica de motores (la vista previa crea el suyo).
    pub(crate) fn fabrica_motor(&self) -> FabricaMotor {
        Arc::clone(&self.compartido().config.motor)
    }
    // --- fin F ---

    // --- G: bandeja, notificaciones e instancia única ---
    /// Conecta el escritorio (bandeja, notificaciones y vigilia) y lo que pasa
    /// al cerrar la ventana o salir (fase3 §2.5).
    pub fn conectar_escritorio(
        &self,
        ui: &VentanaPrincipal,
        escritorio: Arc<dyn crate::escritorio::Escritorio>,
    ) {
        use crate::bandeja::{self, AlCerrar, Observador};
        let al_terminar = self.compartido().config.ajustes.al_terminar;
        let observador = Observador::nuevo(escritorio, self.idioma(), al_terminar);
        bandeja::conectar(observador, self.clone());

        let c = Arc::clone(self.compartido());
        let debil = ui.as_weak();
        ui.window().on_close_requested(move || {
            match bandeja::con_observador(Observador::al_cerrar) {
                Some(AlCerrar::Ocultar) => {
                    c.puente.visible(false);
                    if let Some(ui) = debil.upgrade() {
                        ui.set_confirmar_salida(false);
                    }
                    slint::CloseRequestResponse::HideWindow
                }
                Some(AlCerrar::Minimizar) => {
                    if let Some(ui) = debil.upgrade() {
                        ui.window().set_minimized(true);
                    }
                    slint::CloseRequestResponse::KeepWindowShown
                }
                Some(AlCerrar::Salir) | None => {
                    let _ = slint::quit_event_loop();
                    slint::CloseRequestResponse::HideWindow
                }
            }
        });

        let app = self.clone();
        ui.on_salir(move || app.salir());
        ui.on_salir_de_verdad(|| {
            // Al salir del bucle se cancelan las copias (`cerrar`).
            let _ = slint::quit_event_loop();
        });
    }

    /// La ventana, si sigue viva.
    pub(crate) fn ventana(&self) -> Option<VentanaPrincipal> {
        self.interior.ui.upgrade()
    }

    /// Enseña la ventana (oculta en la bandeja, minimizada o detrás de otras).
    pub fn mostrar(&self) {
        use slint::winit_030::WinitWindowAccessor;
        let Some(ui) = self.ventana() else { return };
        self.compartido().puente.visible(true);
        if let Err(e) = ui.show() {
            eprintln!("copyza-app: no se pudo enseñar la ventana: {e}");
            return;
        }
        ui.window().set_minimized(false);
        // En Wayland el compositor decide si la trae delante.
        ui.window().with_winit_window(|w| w.focus_window());
    }

    /// «Salir»: sin copias, sale; con copias, lo pregunta en la ventana.
    pub fn salir(&self) {
        let en_marcha = crate::bandeja::con_observador(|o| o.en_marcha()).unwrap_or(0);
        if en_marcha == 0 {
            let _ = slint::quit_event_loop();
        } else if let Some(ui) = self.ventana() {
            ui.set_confirmar_salida(true);
            self.mostrar();
        }
    }

    /// Lo que manda otra instancia: enseña la ventana y hace lo que pida.
    pub fn atender(&self, pedido: crate::argumentos::Pedido) {
        self.mostrar();
        self.hacer(pedido);
    }

    // --- Fase 4: lo que piden los menús de los exploradores (fase4 §6) ---
    /// Copia o mueve ya (orígenes y destino), o abre «Nueva copia» con los
    /// orígenes o hacia una carpeta.
    pub fn hacer(&self, pedido: crate::argumentos::Pedido) {
        use crate::argumentos::Encargo;
        let operacion = if pedido.mover {
            Operacion::Mover
        } else {
            Operacion::Copiar
        };
        let mut rutas = pedido.rutas;
        match pedido.encargo {
            Encargo::Directo => {
                if rutas.len() >= 2
                    && let Some(destino) = rutas.pop()
                {
                    self.copiar(operacion, rutas, destino);
                }
            }
            // Sin rutas (el menú de aplicaciones lanza `--nueva` sin
            // ficheros), solo la ventana.
            Encargo::Nueva if rutas.is_empty() => {}
            Encargo::Nueva => crate::entrada::nueva_con(rutas, pedido.mover),
            Encargo::Hacia => crate::entrada::nueva_hacia(rutas.pop(), pedido.mover),
        }
    }
    // --- fin Fase 4 ---
    // --- fin G ---

    fn compartido(&self) -> &Arc<Compartido> {
        &self.interior.compartido
    }

    /// Idioma de los textos de Rust.
    pub fn idioma(&self) -> Idioma {
        self.compartido().config.idioma
    }

    /// Lanza una tarea en el hilo de servicios (`Motor::iniciar` valida y
    /// crea el diario: puede tardar).
    pub fn iniciar(&self, peticion: Peticion) {
        // --- J: `iniciar_y` sabe además el identificador de la tarea ---
        self.iniciar_y(peticion, |_| {});
    }

    /// Copia (o mueve) `origenes` dentro de la carpeta `destino` con las
    /// opciones de los ajustes y el perfil por defecto (paquete J).
    pub fn copiar(&self, operacion: Operacion, origenes: Vec<PathBuf>, destino: PathBuf) {
        use crate::ajustes::{self, Cual};
        // --- J: perfil por defecto ---
        let p = Peticion {
            operacion,
            origenes,
            destino: Destino::Carpeta(destino),
            opciones: ajustes::opciones(self.compartido().config.opciones(), Cual::PorDefecto),
        };
        ajustes::iniciar(self, p, Cual::PorDefecto);
    }

    /// Reanuda la tarea de un diario.
    pub fn reanudar(&self, diario: PathBuf) {
        let c = Arc::clone(self.compartido());
        let ui = self.interior.ui.clone();
        // --- R4: con el evento `cola` aunque el diario sea de la CLI ---
        self.interior.servicios.encargar(move || {
            match (c.config.motor)().reanudar_con_cola(&diario) {
                Ok(t) => c.registrar(t),
                Err(e) => avisar(&ui, &texto_error_inicio(&e, c.config.idioma)),
            }
        });
    }

    /// Busca las tareas sin terminar de sesiones anteriores y las enseña con
    /// «Reanudar» y «Descartar».
    pub fn cargar_pendientes(&self) {
        let c = Arc::clone(self.compartido());
        let ui = self.interior.ui.clone();
        self.interior.servicios.encargar(move || {
            let idioma = c.config.idioma;
            let lista = match copyza_core::pendientes(c.config.carpeta_diarios.as_deref()) {
                Ok(l) => l,
                Err(e) => {
                    eprintln!("copyza-app: no se pudieron leer los diarios: {e}");
                    return;
                }
            };
            let ahora = ahora_ms();
            let filas: Vec<(String, String, String)> =
                lista.iter().map(|r| pendiente(r, ahora, idioma)).collect();
            let _ = ui.upgrade_in_event_loop(move |ui| {
                let filas: Vec<PendienteUi> = filas
                    .into_iter()
                    .map(|(ruta, titulo, detalle)| PendienteUi {
                        ruta: ruta.into(),
                        titulo: titulo.into(),
                        detalle: detalle.into(),
                    })
                    .collect();
                ui.set_pendientes(ModelRc::new(VecModel::from(filas)));
            });
        });
    }

    /// Cancela las tareas que siguen y espera a que todas terminen (al
    /// cerrar la ventana): quedan reanudables por su diario.
    pub fn cerrar(&self) {
        // --- F: la vista previa en marcha se para ---
        crate::entrada::cerrar();
        // --- Fase 5: un emparejamiento a medias se cancela ---
        crate::equipos::cerrar();
        let c = self.compartido();
        for m in bloquear(&c.mandos).values() {
            // Falla si la tarea ya terminó: no hay nada que cancelar.
            let _ = m.cancelar();
        }
        let tareas: Vec<Tarea> = std::mem::take(&mut *bloquear(&c.tareas));
        for t in tareas {
            if let Err(e) = t.esperar() {
                eprintln!("copyza-app: {e}");
            }
        }
    }

    /// Tareas que sigue la aplicación (para los tests).
    pub fn tareas(&self) -> usize {
        bloquear(&self.compartido().tareas).len()
    }

    fn conectar_tarjetas(&self, ui: &VentanaPrincipal) {
        let c = Arc::clone(self.compartido());
        let debil = ui.as_weak();
        ui.on_pausar(move |id| {
            let Some(id) = ventana::id_de_texto(&id) else {
                return;
            };
            let Some(ui) = debil.upgrade() else { return };
            let Some(m) = c.mando(id) else { return };
            let pausada = ventana::fila(&ui, &ventana::id_texto(id)).is_some_and(|f| f.pausada);
            let r = if pausada { m.reanudar() } else { m.pausar() };
            if let Err(e) = r {
                eprintln!("copyza-app: {e}");
            }
        });

        let c = Arc::clone(self.compartido());
        ui.on_cancelar(move |id| {
            if let Some(m) = ventana::id_de_texto(&id).and_then(|id| c.mando(id))
                && let Err(e) = m.cancelar()
            {
                eprintln!("copyza-app: {e}");
            }
        });

        let app = self.clone();
        ui.on_cerrar(move |id| {
            let Some(id) = ventana::id_de_texto(&id) else {
                return;
            };
            let c = Arc::clone(app.compartido());
            c.puente.quitar(id);
            app.interior.servicios.encargar(move || {
                if let Some(t) = c.soltar(id)
                    && let Err(e) = t.esperar()
                {
                    eprintln!("copyza-app: {e}");
                }
                // Lo que la tarjeta y el puente tenían de la copia ya se
                // soltó (o se está soltando): que vuelva al sistema.
                copyza_io::devolver_memoria_libre();
            });
        });

        // --- R3: elegir una copia y desplegar sus partes ---
        let c = Arc::clone(self.compartido());
        let debil = ui.as_weak();
        ui.on_elegir(move |id| {
            let Some(ui) = debil.upgrade() else { return };
            if ventana::elegir(&ui, &id) {
                c.sincronizar_grafica(&ui);
                // --- R4 ---
                c.sincronizar_cola(&ui);
            }
        });
        let c = Arc::clone(self.compartido());
        let debil = ui.as_weak();
        ui.on_desplegar(move |id, que, abierto| {
            let Some(ui) = debil.upgrade() else { return };
            if ventana::desplegar(&ui, &id, que, abierto) {
                c.sincronizar_grafica(&ui);
                // --- R4 ---
                c.sincronizar_cola(&ui);
            }
        });

        let app = self.clone();
        ui.on_exportar(move |id| app.exportar(id));

        let c = Arc::clone(self.compartido());
        let debil = ui.as_weak();
        ui.on_pausar_todas(move || {
            let Some(ui) = debil.upgrade() else { return };
            let reanudar = ui.get_todas_pausadas();
            for m in bloquear(&c.mandos).values() {
                // Las terminadas o en cola no se pueden pausar: se ignoran.
                let _ = if reanudar { m.reanudar() } else { m.pausar() };
            }
        });

        let c = Arc::clone(self.compartido());
        ui.on_cancelar_todas(move || {
            for m in bloquear(&c.mandos).values() {
                let _ = m.cancelar();
            }
        });

        // --- R6: turnos entre copias (fase3-rediseno §2.5) ---
        // Arrastrar en la columna o Alt+↑/↓: el orden nuevo es la prioridad.
        let c = Arc::clone(self.compartido());
        let debil = ui.as_weak();
        ui.on_mover_copia(move |id, antes| {
            let Some(ui) = debil.upgrade() else { return };
            if let Some(orden) = ventana::mover_copia(&ui, &id, &antes) {
                c.priorizar(&orden);
            }
        });
        let c = Arc::clone(self.compartido());
        ui.on_empezar_ya(move |id| {
            if let Some(m) = ventana::id_de_texto(&id).and_then(|id| c.mando(id))
                && let Err(e) = m.empezar_ya()
            {
                eprintln!("copyza-app: {e}");
            }
        });
        ui.set_empezar_ya_visible(true);
        // --- fin R6 ---
    }

    fn conectar_pendientes(&self, ui: &VentanaPrincipal) {
        let app = self.clone();
        let debil = ui.as_weak();
        ui.on_reanudar_pendiente(move |ruta| {
            if let Some(ui) = debil.upgrade() {
                quitar_pendiente(&ui, &ruta);
            }
            app.reanudar(PathBuf::from(ruta.as_str()));
        });

        let app = self.clone();
        let debil = ui.as_weak();
        ui.on_descartar_pendiente(move |ruta| {
            if let Some(ui) = debil.upgrade() {
                quitar_pendiente(&ui, &ruta);
            }
            let ruta = PathBuf::from(ruta.as_str());
            app.interior.servicios.encargar(move || {
                if let Err(e) = std::fs::remove_file(&ruta)
                    && e.kind() != std::io::ErrorKind::NotFound
                {
                    eprintln!("copyza-app: no se pudo borrar {}: {e}", ruta.display());
                }
            });
        });
    }

    /// «Exportar eventos (JSON)» de «Detalles técnicos»: los últimos eventos que guarda
    /// el puente, en JSON por líneas (como `copyza cp --json`).
    fn exportar(&self, id_txt: SharedString) {
        let Some(id) = ventana::id_de_texto(&id_txt) else {
            return;
        };
        let c = Arc::clone(self.compartido());
        let ui = self.interior.ui.clone();
        self.interior.servicios.encargar(move || {
            let idioma = c.config.idioma;
            let rx = c.puente.exportar_eventos(id);
            let texto = match rx.recv_timeout(ESPERA_EXPORTAR) {
                Ok(Some(eventos)) => match c.config.carpeta_eventos() {
                    Some(carpeta) => match escribir_eventos(&carpeta, id, &eventos) {
                        Ok(ruta) => match idioma {
                            Idioma::Es => format!(
                                "{} eventos guardados en {}",
                                formato::entero(eventos.len() as u64, idioma),
                                ruta.display()
                            ),
                            Idioma::En => format!(
                                "{} events saved to {}",
                                formato::entero(eventos.len() as u64, idioma),
                                ruta.display()
                            ),
                        },
                        Err(e) => match idioma {
                            Idioma::Es => format!("No se pudieron guardar los eventos: {e}"),
                            Idioma::En => format!("The events could not be saved: {e}"),
                        },
                    },
                    None => match idioma {
                        Idioma::Es => "No se sabe dónde guardar los eventos".to_owned(),
                        Idioma::En => "No folder to save the events to".to_owned(),
                    },
                },
                _ => match idioma {
                    Idioma::Es => "La tarea ya no tiene eventos guardados".to_owned(),
                    Idioma::En => "The task has no saved events any more".to_owned(),
                },
            };
            let _ = ui.upgrade_in_event_loop(move |ui| {
                ventana::anotar_exportado(&ui, &id_txt, &texto);
            });
        });
    }
}

/// Escribe los eventos en `carpeta/tarea-<id>-<ms>.jsonl` (con un temporal
/// y un renombrado, para no dejar medio fichero).
fn escribir_eventos(
    carpeta: &Path,
    id: IdTarea,
    eventos: &[copyza_core::Evento],
) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(carpeta)?;
    let nombre = format!("tarea-{:016x}-{}.jsonl", id.0, ahora_ms());
    let ruta = carpeta.join(&nombre);
    let temporal = carpeta.join(format!(".{nombre}.tmp"));
    {
        let mut f = std::io::BufWriter::new(std::fs::File::create(&temporal)?);
        for ev in eventos {
            serde_json::to_writer(&mut f, ev)?;
            f.write_all(b"\n")?;
        }
        f.into_inner().map_err(|e| e.into_error())?.sync_all()?;
    }
    std::fs::rename(&temporal, &ruta)?;
    Ok(ruta)
}

fn ahora_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// Aviso de la ventana (desde cualquier hilo).
fn avisar(ui: &Weak<VentanaPrincipal>, texto: &str) {
    let texto = SharedString::from(texto);
    let _ = ui.upgrade_in_event_loop(move |ui| ui.set_aviso(texto));
}

fn texto_error_inicio(e: &ErrorMotor, idioma: Idioma) -> String {
    match idioma {
        Idioma::Es => format!("No se pudo empezar la copia: {e}"),
        Idioma::En => format!("The copy could not start: {e}"),
    }
}

fn quitar_pendiente(ui: &VentanaPrincipal, ruta: &str) {
    let actual = ui.get_pendientes();
    let filas: Vec<PendienteUi> = actual.iter().filter(|p| p.ruta != ruta).collect();
    ui.set_pendientes(ModelRc::new(VecModel::from(filas)));
}

/// Ruta, título y detalle de una tarea pendiente.
fn pendiente(r: &ResumenDiario, ahora_ms: i64, idioma: Idioma) -> (String, String, String) {
    let destino = r.destino.file_name().map_or_else(
        || r.destino.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    let titulo = match (r.operacion, idioma) {
        (Operacion::Mover, Idioma::Es) => format!("Movimiento a «{destino}»"),
        (Operacion::Mover, Idioma::En) => format!("Move to “{destino}”"),
        (_, Idioma::Es) => format!("Copia a «{destino}»"),
        (_, Idioma::En) => format!("Copy to “{destino}”"),
    };
    let estado = match r.estado {
        copyza_core::EstadoTarea::Cancelada => textos::estado(r.estado, Some(r.operacion), idioma),
        _ => match idioma {
            Idioma::Es => "Interrumpida",
            Idioma::En => "Interrupted",
        },
    };
    let hechos = match idioma {
        Idioma::Es => format!(
            "{} ficheros ({}) hechos",
            formato::entero(r.ficheros_hechos, idioma),
            formato::bytes(r.bytes_hechos, idioma)
        ),
        Idioma::En => format!(
            "{} files ({}) done",
            formato::entero(r.ficheros_hechos, idioma),
            formato::bytes(r.bytes_hechos, idioma)
        ),
    };
    let hace = hace(ahora_ms.saturating_sub(r.actualizado_ms), idioma);
    (
        r.ruta.display().to_string(),
        titulo,
        format!("{estado} {hace} · {hechos}"),
    )
}

/// «hace 5 min», «hace 3 h», «hace 2 días».
fn hace(ms: i64, idioma: Idioma) -> String {
    let s = u64::try_from(ms / 1000).unwrap_or(0);
    let (n, es, en) = if s < 60 {
        return match idioma {
            Idioma::Es => "hace un momento".to_owned(),
            Idioma::En => "a moment ago".to_owned(),
        };
    } else if s < 3600 {
        (s / 60, "min", "min")
    } else if s < 86_400 {
        (s / 3600, "h", "h")
    } else {
        (s / 86_400, "días", "days")
    };
    match (idioma, n) {
        (Idioma::Es, 1) if es == "días" => "hace 1 día".to_owned(),
        (Idioma::En, 1) if en == "days" => "1 day ago".to_owned(),
        (Idioma::Es, _) => format!("hace {n}{}{es}", formato::ESPACIO_FIJO),
        (Idioma::En, _) => format!("{n} {en} ago"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hace_en_palabras() {
        assert_eq!(hace(10_000, Idioma::Es), "hace un momento");
        assert_eq!(hace(5 * 60_000, Idioma::Es), "hace 5\u{a0}min");
        assert_eq!(hace(3 * 3_600_000, Idioma::Es), "hace 3\u{a0}h");
        assert_eq!(hace(86_400_000, Idioma::Es), "hace 1 día");
        assert_eq!(hace(2 * 86_400_000, Idioma::En), "2 days ago");
    }
}
