// SPDX-License-Identifier: GPL-3.0-or-later

//! «Al terminar» (fase3 §7.H): expulsar el disco de destino de una copia y
//! suspender o apagar el equipo cuando terminen todas.
//!
//! Tres piezas:
//!
//! - [`Gestor`]: decide cuándo se hace cada cosa. No conoce Slint, ni el reloj,
//!   ni el sistema: recibe instantáneas del puente y segundos, y devuelve
//!   [`Orden`]es. Aquí está toda la lógica y aquí se prueba.
//! - [`conectar`] y [`observar`]: la ventana. Pintan el panel y ejecutan las
//!   órdenes en otro hilo, porque expulsar vacía la caché del disco y puede
//!   tardar.
//! - [`ConAccionesReales`]: el escritorio que de verdad expulsa, suspende y
//!   apaga. Exige el [`Permiso`] del binario, así que ningún test lo crea.
//!
//! # Reglas
//!
//! - **Expulsar** solo se ofrece si el destino está en un único disco
//!   extraíble. Espera al `fin` de todas las copias que leen o escriben en ese
//!   disco (con el `fin`, el motor ya ha sincronizado y cerrado el diario). Una
//!   copia de la que aún no se sabe qué discos usa también hace esperar.
//! - Si la copia acaba **con errores o cancelada**, el disco no se expulsa: hace
//!   falta para reintentar o reanudar.
//! - Si el sistema se niega (disco en uso), se dice el motivo y no se reintenta.
//! - **Suspender y apagar** esperan a que no quede ninguna copia sin terminar:
//!   una en pausa, en cola, sin espacio o esperando decisiones lo impide.
//! - **No ocurren si alguna copia acabó con errores**, para que el usuario los
//!   vea. Los ficheros que decidió saltar no son errores. Una copia cancelada
//!   no lo impide, pero alguna tiene que haber terminado bien.
//! - Antes hay una **cuenta atrás** de [`SEGUNDOS_CUENTA`] s que se puede
//!   cancelar. Una copia nueva la detiene, y vuelve a empezar desde el
//!   principio cuando esa termine. Si se está expulsando un disco, espera.
//! - La elección vale **una vez** y no se guarda: tras hacerlo, cancelarlo o
//!   descartarlo, vuelve a «Nada». Así una copia de otro día no apaga el equipo
//!   por sorpresa.
//! - **R7:** los Ajustes pueden fijar «cuando terminen todas» de partida: el
//!   panel lo toma al empezar cada tanda de copias (cuando no queda ninguna
//!   sin terminar y sale una nueva), con la misma cuenta atrás cancelable.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

use copyza_core::{DiscoFisico, IdTarea, Resultado};
use copyza_io::IdDisco;
use copyza_io::escritorio::{self as sistema, ErrorAccion};
use copyza_vista::estado::InstantaneaTarea;
use copyza_vista::{AlTerminar, Idioma, Instantanea};
use slint::{ComponentHandle, ModelRc, TimerMode, VecModel};

use crate::escritorio::{
    Dialogo, ErrorEscritorio, Escritorio, EstadoBandeja, Notificacion, Permiso, RespuestaDialogo,
};
use crate::ventana::{id_de_texto, id_texto, nombre_corto};
use crate::{FilaAlTerminarUi, VentanaPrincipal};

/// Segundos para arrepentirse antes de suspender o apagar.
pub const SEGUNDOS_CUENTA: u32 = 60;

/// Qué hacer con el equipo cuando terminen todas las copias.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AccionEquipo {
    /// Nada.
    #[default]
    Nada,
    /// Suspender.
    Suspender,
    /// Apagar.
    Apagar,
}

/// Lo que hay que pedirle al sistema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Orden {
    /// Enseñar una notificación.
    Notificar(Notificacion),
    /// Expulsar el disco que contiene `ruta`. El resultado se cuenta con
    /// [`Gestor::expulsado`].
    Expulsar {
        /// El destino de la copia.
        ruta: PathBuf,
        /// Nombre del disco para el usuario.
        nombre: String,
    },
    /// Suspender o apagar. Un fallo se cuenta con
    /// [`Gestor::equipo_rechazado`].
    Equipo(AccionEquipo),
}

/// Cómo terminó una tarea, para lo que importa aquí.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fin {
    Bien,
    ConErrores,
    Cancelada,
    /// Era una vista previa: no copió nada.
    Previa,
}

impl Fin {
    fn de(t: &InstantaneaTarea) -> Option<Self> {
        let informe = t.informe.as_ref()?;
        Some(if t.vista_previa.is_some() {
            Self::Previa
        } else if informe.resultado == Resultado::Cancelada {
            Self::Cancelada
        } else if informe.resultado == Resultado::Fallida || !informe.errores.is_empty() {
            Self::ConErrores
        } else {
            Self::Bien
        })
    }
}

#[derive(Debug)]
struct Seguida {
    id: IdTarea,
    accion: AlTerminar,
    nombre: String,
    destino: PathBuf,
    /// El disco de destino, si se puede expulsar.
    expulsable: Option<DiscoFisico>,
    /// Discos de origen y de destino; `None` hasta que se sabe.
    discos: Option<Vec<IdDisco>>,
    fin: Option<Fin>,
    /// Terminó (o sigue) después de la última vez que acabaron todas.
    en_lote: bool,
}

#[derive(Debug)]
struct Expulsion {
    disco: IdDisco,
    ruta: PathBuf,
    nombre: String,
}

/// Una copia sin terminar en el panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fila {
    /// Tarea.
    pub id: IdTarea,
    /// Nombre del destino.
    pub nombre: String,
    /// Lo elegido.
    pub accion: AlTerminar,
    /// Si se puede ofrecer «Expulsar».
    pub expulsable: bool,
}

/// Lo que enseña el panel.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Vista {
    /// Copias sin terminar.
    pub filas: Vec<Fila>,
    /// Lo elegido para cuando terminen todas.
    pub equipo: AccionEquipo,
    /// Segundos que quedan, durante la cuenta atrás.
    pub cuenta: Option<u32>,
    /// Último resultado («Ya puedes desconectar…»).
    pub aviso: String,
}

/// Decide qué se hace al terminar y cuándo (reglas en la cabecera del módulo).
#[derive(Debug)]
pub struct Gestor {
    por_defecto: AlTerminar,
    idioma: Idioma,
    tareas: Vec<Seguida>,
    expulsiones: Vec<Expulsion>,
    /// Expulsiones pedidas al sistema que aún no han respondido.
    expulsando: usize,
    equipo: AccionEquipo,
    cuenta: Option<u32>,
    aviso: String,
    // --- R7: lo de los Ajustes para cada tanda nueva ---
    equipo_por_defecto: AccionEquipo,
}

impl Gestor {
    /// `por_defecto` es la acción de cada copia nueva (la de los ajustes).
    pub fn nuevo(por_defecto: AlTerminar, idioma: Idioma) -> Self {
        Self {
            por_defecto,
            idioma,
            tareas: Vec::new(),
            expulsiones: Vec::new(),
            expulsando: 0,
            equipo: AccionEquipo::Nada,
            cuenta: None,
            aviso: String::new(),
            equipo_por_defecto: AccionEquipo::Nada,
        }
    }

    // --- R7: los Ajustes, en caliente ---
    /// Cambia lo de los Ajustes: `accion`, para las copias que aún no ha
    /// visto; `equipo`, para la próxima tanda (la que va sigue con lo suyo).
    pub fn fijar_por_defecto(&mut self, accion: AlTerminar, equipo: AccionEquipo) {
        self.por_defecto = accion;
        self.equipo_por_defecto = equipo;
    }
    // --- fin R7 ---

    /// Mira una instantánea del puente y dice qué hay que hacer ya.
    pub fn observar(&mut self, inst: &Instantanea) -> Vec<Orden> {
        let mut ordenes = Vec::new();
        self.tareas.retain(|t| inst.tarea(t.id).is_some());
        // --- R7 ---
        let habia_activas = self.hay_activas();
        for t in &inst.tareas {
            self.seguir(t, &mut ordenes);
        }
        // --- R7: empieza una tanda: lo de los Ajustes, si no hay elección ---
        if !habia_activas && self.hay_activas() && self.equipo == AccionEquipo::Nada {
            self.equipo = self.equipo_por_defecto;
        }
        self.expulsar_libres(&mut ordenes);
        if self.hay_activas() {
            self.cuenta = None;
        } else if self.tareas.iter().any(|t| t.en_lote) {
            self.todas_terminadas(&mut ordenes);
        }
        ordenes
    }

    fn hay_activas(&self) -> bool {
        self.tareas.iter().any(|t| t.fin.is_none())
    }

    fn seguir(&mut self, t: &InstantaneaTarea, ordenes: &mut Vec<Orden>) {
        let i = match self.tareas.iter().position(|s| s.id == t.id) {
            Some(i) => i,
            None => {
                self.aviso.clear();
                self.tareas.push(Seguida {
                    id: t.id,
                    accion: self.por_defecto,
                    nombre: String::new(),
                    destino: PathBuf::new(),
                    expulsable: None,
                    discos: None,
                    fin: None,
                    en_lote: true,
                });
                self.tareas.len() - 1
            }
        };
        let s = &mut self.tareas[i];
        if s.fin.is_some() {
            return;
        }
        if s.discos.is_none()
            && let (Some(destino), Some(discos)) = (&t.destino, &t.discos_destino)
        {
            s.nombre = nombre_corto(destino);
            s.destino = destino.ruta().to_path_buf();
            s.expulsable = match discos.discos.as_slice() {
                [d] if d.extraible => Some(d.clone()),
                _ => None,
            };
            s.discos = Some(
                t.discos_origenes
                    .iter()
                    .chain([discos.as_ref()])
                    .flat_map(|r| &r.discos)
                    .map(|d| d.id.clone())
                    .collect(),
            );
        }
        s.fin = Fin::de(t);
        let (Some(fin), AlTerminar::Expulsar, Some(disco)) = (s.fin, s.accion, &s.expulsable)
        else {
            return;
        };
        let nombre = nombre_disco(disco);
        match fin {
            Fin::Bien => {
                if !self.expulsiones.iter().any(|e| e.disco == disco.id) {
                    self.expulsiones.push(Expulsion {
                        disco: disco.id.clone(),
                        ruta: s.destino.clone(),
                        nombre,
                    });
                }
            }
            Fin::ConErrores => {
                let cuerpo = match self.idioma {
                    Idioma::Es => {
                        format!("No se expulsa «{nombre}»: la copia terminó con errores.")
                    }
                    Idioma::En => {
                        format!("“{nombre}” was not ejected: the copy finished with errors.")
                    }
                };
                self.avisar(cuerpo, ordenes);
            }
            Fin::Cancelada | Fin::Previa => {}
        }
    }

    /// Pide expulsar los discos que ya no usa ninguna copia.
    fn expulsar_libres(&mut self, ordenes: &mut Vec<Orden>) {
        let tareas = &self.tareas;
        let (esperan, libres): (Vec<_>, Vec<_>) = self.expulsiones.drain(..).partition(|e| {
            tareas.iter().filter(|t| t.fin.is_none()).any(|t| {
                // Sin saber sus discos, podría ser este.
                t.discos.as_ref().is_none_or(|d| d.contains(&e.disco))
            })
        });
        self.expulsiones = esperan;
        self.expulsando += libres.len();
        ordenes.extend(libres.into_iter().map(|e| Orden::Expulsar {
            ruta: e.ruta,
            nombre: e.nombre,
        }));
    }

    /// Ha terminado la última copia: empieza la cuenta atrás, si procede.
    fn todas_terminadas(&mut self, ordenes: &mut Vec<Orden>) {
        let mut con_errores = false;
        let mut bien = false;
        let mut cancelada = false;
        for t in self.tareas.iter_mut().filter(|t| t.en_lote) {
            t.en_lote = false;
            con_errores |= t.fin == Some(Fin::ConErrores);
            bien |= t.fin == Some(Fin::Bien);
            cancelada |= t.fin == Some(Fin::Cancelada);
        }
        if self.equipo == AccionEquipo::Nada {
            return;
        }
        if bien && !con_errores {
            self.cuenta = Some(SEGUNDOS_CUENTA);
            let cuerpo = match (self.equipo, self.idioma) {
                (AccionEquipo::Apagar, Idioma::Es) => format!(
                    "El equipo se apagará en {SEGUNDOS_CUENTA} s. Abre Copyza para cancelarlo."
                ),
                (_, Idioma::Es) => format!(
                    "El equipo se suspenderá en {SEGUNDOS_CUENTA} s. Abre Copyza para cancelarlo."
                ),
                (AccionEquipo::Apagar, Idioma::En) => format!(
                    "The computer will shut down in {SEGUNDOS_CUENTA} s. Open Copyza to cancel."
                ),
                (_, Idioma::En) => format!(
                    "The computer will go to sleep in {SEGUNDOS_CUENTA} s. Open Copyza to cancel."
                ),
            };
            ordenes.push(self.notificacion(cuerpo));
        } else if con_errores || cancelada {
            let cuerpo = match (self.equipo, con_errores, self.idioma) {
                (AccionEquipo::Apagar, true, Idioma::Es) => {
                    "El equipo no se apaga: alguna copia terminó con errores."
                }
                (AccionEquipo::Apagar, false, Idioma::Es) => {
                    "El equipo no se apaga: se cancelaron las copias."
                }
                (_, true, Idioma::Es) => {
                    "El equipo no se suspende: alguna copia terminó con errores."
                }
                (_, false, Idioma::Es) => "El equipo no se suspende: se cancelaron las copias.",
                (AccionEquipo::Apagar, true, Idioma::En) => {
                    "The computer was not shut down: a copy finished with errors."
                }
                (AccionEquipo::Apagar, false, Idioma::En) => {
                    "The computer was not shut down: the copies were cancelled."
                }
                (_, true, Idioma::En) => {
                    "The computer was not put to sleep: a copy finished with errors."
                }
                (_, false, Idioma::En) => {
                    "The computer was not put to sleep: the copies were cancelled."
                }
            };
            self.equipo = AccionEquipo::Nada;
            self.avisar(cuerpo.to_owned(), ordenes);
        }
        // Si solo hubo vistas previas, la elección sigue en pie.
    }

    /// Ha pasado un segundo de la cuenta atrás.
    pub fn segundo(&mut self) -> Option<Orden> {
        let queda = self.cuenta?.saturating_sub(1);
        // En cero, espera a que se vacíe la caché del disco que se expulsa.
        if queda > 0 || self.expulsando > 0 {
            self.cuenta = Some(queda);
            return None;
        }
        self.cuenta = None;
        Some(Orden::Equipo(std::mem::take(&mut self.equipo)))
    }

    /// `true` durante la cuenta atrás.
    pub fn contando(&self) -> bool {
        self.cuenta.is_some()
    }

    /// Cancela la cuenta atrás: el equipo sigue encendido.
    pub fn cancelar_cuenta(&mut self) {
        self.cuenta = None;
        self.equipo = AccionEquipo::Nada;
    }

    /// Elige qué hacer con el equipo. Sin copias en marcha no hace nada: no
    /// habría a qué esperar.
    pub fn elegir_equipo(&mut self, accion: AccionEquipo) {
        if self.hay_activas() {
            self.equipo = accion;
        }
    }

    /// Elige qué hacer al terminar una copia que sigue en marcha.
    pub fn elegir_tarea(&mut self, id: IdTarea, accion: AlTerminar) {
        if let Some(t) = self
            .tareas
            .iter_mut()
            .find(|t| t.id == id && t.fin.is_none())
        {
            t.accion = accion;
        }
    }

    /// Lo elegido para una copia (la de los ajustes si no se conoce).
    pub fn accion(&self, id: IdTarea) -> AlTerminar {
        self.tareas
            .iter()
            .find(|t| t.id == id)
            .map_or(self.por_defecto, |t| t.accion)
    }

    /// El sistema respondió a una expulsión.
    pub fn expulsado(&mut self, nombre: &str, resultado: Result<(), ErrorEscritorio>) -> Orden {
        self.expulsando = self.expulsando.saturating_sub(1);
        let cuerpo = match (resultado, self.idioma) {
            (Ok(()), Idioma::Es) => format!("Ya puedes desconectar «{nombre}»."),
            (Ok(()), Idioma::En) => format!("You can now unplug “{nombre}”."),
            (Err(e), Idioma::Es) => format!("No se pudo expulsar «{nombre}»: {}", motivo(&e)),
            (Err(e), Idioma::En) => format!("“{nombre}” could not be ejected: {}", motivo(&e)),
        };
        self.aviso.clone_from(&cuerpo);
        self.notificacion(cuerpo)
    }

    /// El sistema no quiso suspender o apagar.
    pub fn equipo_rechazado(&mut self, accion: AccionEquipo, e: &ErrorEscritorio) -> Orden {
        let m = motivo(e);
        let cuerpo = match (accion, self.idioma) {
            (AccionEquipo::Apagar, Idioma::Es) => format!("No se pudo apagar el equipo: {m}"),
            (_, Idioma::Es) => format!("No se pudo suspender el equipo: {m}"),
            (AccionEquipo::Apagar, Idioma::En) => {
                format!("The computer could not be shut down: {m}")
            }
            (_, Idioma::En) => format!("The computer could not be put to sleep: {m}"),
        };
        self.aviso.clone_from(&cuerpo);
        self.notificacion(cuerpo)
    }

    /// Lo que enseña el panel ahora.
    pub fn vista(&self) -> Vista {
        Vista {
            filas: self
                .tareas
                .iter()
                .filter(|t| t.fin.is_none() && t.discos.is_some())
                .map(|t| Fila {
                    id: t.id,
                    nombre: t.nombre.clone(),
                    accion: match t.accion {
                        // Lo que de verdad pasará si no se puede expulsar.
                        AlTerminar::Expulsar if t.expulsable.is_none() => AlTerminar::Notificar,
                        a => a,
                    },
                    expulsable: t.expulsable.is_some(),
                })
                .collect(),
            equipo: self.equipo,
            cuenta: self.cuenta,
            aviso: self.aviso.clone(),
        }
    }

    fn avisar(&mut self, cuerpo: String, ordenes: &mut Vec<Orden>) {
        self.aviso.clone_from(&cuerpo);
        ordenes.push(self.notificacion(cuerpo));
    }

    fn notificacion(&self, cuerpo: String) -> Orden {
        Orden::Notificar(Notificacion {
            titulo: match self.idioma {
                Idioma::Es => "Al terminar",
                Idioma::En => "When finished",
            }
            .to_owned(),
            cuerpo,
        })
    }
}

fn nombre_disco(d: &DiscoFisico) -> String {
    d.modelo
        .clone()
        .unwrap_or_else(|| d.clase.nombre().to_owned())
}

/// El motivo sin el prefijo de la clase de error.
fn motivo(e: &ErrorEscritorio) -> &str {
    match e {
        ErrorEscritorio::NoDisponible(m) | ErrorEscritorio::Rechazado(m) => m,
    }
}

// ---- Ventana ----

/// Dónde se ejecutan las órdenes lentas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Modo {
    /// En un hilo por orden; el resultado vuelve por el bucle de eventos.
    Hilo,
    /// En el acto, para los tests sin bucle de eventos.
    EnElActo,
}

struct Panel {
    gestor: RefCell<Gestor>,
    ui: slint::Weak<VentanaPrincipal>,
    escritorio: Arc<dyn Escritorio>,
    modo: Modo,
    reloj: slint::Timer,
    reloj_en_marcha: Cell<bool>,
    pintada: RefCell<Vista>,
}

thread_local! {
    /// El panel de la ventana de este hilo, para [`observar`]. Es débil: el
    /// panel vive en los callbacks de la ventana y muere con ella.
    static PANEL: RefCell<Weak<Panel>> = const { RefCell::new(Weak::new()) };
}

/// Conecta el panel «Al terminar» a la ventana. Llamar desde el hilo de la
/// interfaz, una vez por ventana. Sin llamarla, el panel no sale y no se hace
/// nada al terminar.
pub fn conectar(
    ui: &VentanaPrincipal,
    escritorio: Arc<dyn Escritorio>,
    por_defecto: AlTerminar,
    idioma: Idioma,
    modo: Modo,
) {
    let panel = Rc::new(Panel {
        gestor: RefCell::new(Gestor::nuevo(por_defecto, idioma)),
        ui: ui.as_weak(),
        escritorio,
        modo,
        reloj: slint::Timer::default(),
        reloj_en_marcha: Cell::new(false),
        pintada: RefCell::default(),
    });
    PANEL.with(|p| *p.borrow_mut() = Rc::downgrade(&panel));
    // --- R7: lo de los Ajustes de partida (se conectan antes) ---
    if let Some(a) = crate::ajustes::ajustes_actuales() {
        panel
            .gestor
            .borrow_mut()
            .fijar_por_defecto(por_defecto, equipo_de(a.al_terminar_todas));
    }

    let p = Rc::clone(&panel);
    ui.on_al_terminar_tarea(move |id, opcion| {
        let accion = match opcion {
            0 => AlTerminar::Nada,
            2 => AlTerminar::Expulsar,
            _ => AlTerminar::Notificar,
        };
        if let Some(id) = id_de_texto(&id) {
            p.cambiar(|g| g.elegir_tarea(id, accion));
        }
    });
    let p = Rc::clone(&panel);
    ui.on_al_terminar_todas(move |opcion| {
        p.cambiar(|g| {
            g.elegir_equipo(match opcion {
                1 => AccionEquipo::Suspender,
                2 => AccionEquipo::Apagar,
                _ => AccionEquipo::Nada,
            });
        });
    });
    ui.on_cancelar_cuenta(move || panel.cambiar(Gestor::cancelar_cuenta));
}

/// Mira cada instantánea que se aplica a la ventana (la llama `src/app.rs`).
/// No bloquea ni hace E/S: lo lento va a otro hilo.
pub fn observar(ui: &VentanaPrincipal, inst: &Instantanea) {
    if let Some(p) = panel()
        && p.ui.upgrade().is_some_and(|v| {
            std::ptr::eq(
                slint::ComponentHandle::window(&v),
                slint::ComponentHandle::window(ui),
            )
        })
    {
        let ordenes = p.gestor.borrow_mut().observar(inst);
        p.seguir(ordenes);
    }
}

/// Lo elegido para una copia: con [`AlTerminar::Nada`], el usuario no quiere
/// una notificación al terminar (la manda el paquete G). `None` si el panel no
/// está conectado.
pub fn accion(id: IdTarea) -> Option<AlTerminar> {
    panel().map(|p| p.gestor.borrow().accion(id))
}

// --- R7: los Ajustes, en caliente ---
/// Lo que dicen los Ajustes de «al terminar»: vale para las copias nuevas y
/// la próxima tanda. Sin el panel conectado no hace nada.
pub fn fijar_por_defecto(accion: AlTerminar, equipo: AccionEquipo) {
    if let Some(p) = panel() {
        p.cambiar(|g| g.fijar_por_defecto(accion, equipo));
    }
}

/// El de los Ajustes para «cuando terminen todas».
pub fn equipo_de(a: copyza_vista::AlTerminarTodas) -> AccionEquipo {
    match a {
        copyza_vista::AlTerminarTodas::Nada => AccionEquipo::Nada,
        copyza_vista::AlTerminarTodas::Suspender => AccionEquipo::Suspender,
        copyza_vista::AlTerminarTodas::Apagar => AccionEquipo::Apagar,
    }
}
// --- fin R7 ---

fn panel() -> Option<Rc<Panel>> {
    PANEL.with(|p| p.borrow().upgrade())
}

impl Panel {
    fn cambiar(self: &Rc<Self>, f: impl FnOnce(&mut Gestor)) {
        f(&mut self.gestor.borrow_mut());
        self.seguir(Vec::new());
    }

    /// Ejecuta las órdenes y pone al día el reloj y la ventana.
    fn seguir(self: &Rc<Self>, ordenes: Vec<Orden>) {
        for o in ordenes {
            self.ejecutar(o);
        }
        self.ajustar_reloj();
        self.pintar();
    }

    /// El temporizador solo vive durante la cuenta atrás (fase3 §1: en reposo
    /// no se despierta nadie).
    fn ajustar_reloj(self: &Rc<Self>) {
        let contando = self.gestor.borrow().contando();
        if contando == self.reloj_en_marcha.replace(contando) {
            return;
        }
        if contando {
            let debil = Rc::downgrade(self);
            self.reloj
                .start(TimerMode::Repeated, Duration::from_secs(1), move || {
                    if let Some(p) = debil.upgrade() {
                        let orden = p.gestor.borrow_mut().segundo();
                        p.seguir(orden.into_iter().collect());
                    }
                });
        } else {
            self.reloj.stop();
        }
    }

    fn ejecutar(self: &Rc<Self>, orden: Orden) {
        let e = Arc::clone(&self.escritorio);
        match orden {
            Orden::Notificar(n) => e.notificar(&n),
            Orden::Expulsar { ruta, nombre } => self.lanzar(
                move || e.expulsar(&ruta),
                move |g, r| Some(g.expulsado(&nombre, r)),
            ),
            Orden::Equipo(accion) => self.lanzar(
                move || match accion {
                    AccionEquipo::Suspender => e.suspender(),
                    AccionEquipo::Apagar => e.apagar(),
                    AccionEquipo::Nada => Ok(()),
                },
                move |g, r| r.err().map(|e| g.equipo_rechazado(accion, &e)),
            ),
        }
    }

    /// Hace `trabajo` fuera del hilo de la interfaz y le cuenta el resultado al
    /// gestor en él.
    fn lanzar(
        self: &Rc<Self>,
        trabajo: impl FnOnce() -> Result<(), ErrorEscritorio> + Send + 'static,
        al_acabar: impl FnOnce(&mut Gestor, Result<(), ErrorEscritorio>) -> Option<Orden>
        + Send
        + 'static,
    ) {
        if self.modo == Modo::EnElActo {
            self.resultado(al_acabar, trabajo());
            return;
        }
        let ui = self.ui.clone();
        let hilo = std::thread::Builder::new()
            .name("copyza-al-terminar".to_owned())
            .spawn(move || {
                let r = trabajo();
                // Si el bucle ya terminó (al cerrar), no hay a quién contarlo.
                let _ = ui.upgrade_in_event_loop(move |_| {
                    if let Some(p) = panel() {
                        p.resultado(al_acabar, r);
                        p.ajustar_reloj();
                        p.pintar();
                    }
                });
            });
        if let Err(e) = hilo {
            // El trabajo se perdió con el hilo; solo pasa sin memoria.
            eprintln!("copyza-app: no se pudo hacer la acción al terminar: {e}");
            self.gestor.borrow_mut().cancelar_cuenta();
        }
    }

    fn resultado(
        self: &Rc<Self>,
        al_acabar: impl FnOnce(&mut Gestor, Result<(), ErrorEscritorio>) -> Option<Orden>,
        r: Result<(), ErrorEscritorio>,
    ) {
        let orden = al_acabar(&mut self.gestor.borrow_mut(), r);
        if let Some(Orden::Notificar(n)) = orden {
            self.escritorio.notificar(&n);
        }
    }

    fn pintar(&self) {
        let vista = self.gestor.borrow().vista();
        if *self.pintada.borrow() == vista {
            return;
        }
        let Some(ui) = self.ui.upgrade() else { return };
        let filas: Vec<FilaAlTerminarUi> = vista
            .filas
            .iter()
            .map(|f| FilaAlTerminarUi {
                id: id_texto(f.id),
                nombre: f.nombre.as_str().into(),
                opcion: match f.accion {
                    AlTerminar::Nada => 0,
                    AlTerminar::Notificar => 1,
                    AlTerminar::Expulsar => 2,
                },
                expulsable: f.expulsable,
            })
            .collect();
        if self.pintada.borrow().filas != vista.filas {
            ui.set_al_terminar_filas(ModelRc::new(VecModel::from(filas)));
        }
        ui.set_al_terminar_equipo(match vista.equipo {
            AccionEquipo::Nada => 0,
            AccionEquipo::Suspender => 1,
            AccionEquipo::Apagar => 2,
        });
        ui.set_al_terminar_cuenta(
            vista
                .cuenta
                .map_or(-1, |s| i32::try_from(s).unwrap_or(i32::MAX)),
        );
        ui.set_al_terminar_aviso(vista.aviso.as_str().into());
        *self.pintada.borrow_mut() = vista;
    }
}

// ---- El de verdad ----

/// Añade a un escritorio las acciones peligrosas de verdad: expulsar, suspender
/// y apagar (`copyza_io::escritorio`). Todo lo demás lo hace `base` (el del
/// paquete G). Solo se puede construir con el [`Permiso`] del binario.
pub struct ConAccionesReales {
    base: Arc<dyn Escritorio>,
}

impl ConAccionesReales {
    /// Envuelve `base`.
    pub fn nuevo(base: Arc<dyn Escritorio>, _permiso: &Permiso) -> Self {
        Self { base }
    }
}

fn traducir(e: ErrorAccion) -> ErrorEscritorio {
    match e {
        ErrorAccion::NoDisponible(m) => ErrorEscritorio::NoDisponible(m),
        otro => ErrorEscritorio::Rechazado(otro.to_string()),
    }
}

impl Escritorio for ConAccionesReales {
    fn notificar(&self, notificacion: &Notificacion) {
        self.base.notificar(notificacion);
    }

    fn impedir_suspension(&self, motivo: &str) -> Result<(), ErrorEscritorio> {
        self.base.impedir_suspension(motivo)
    }

    fn permitir_suspension(&self) {
        self.base.permitir_suspension();
    }

    fn expulsar(&self, ruta: &Path) -> Result<(), ErrorEscritorio> {
        sistema::expulsar(ruta).map_err(traducir)
    }

    fn suspender(&self) -> Result<(), ErrorEscritorio> {
        sistema::suspender().map_err(traducir)
    }

    fn apagar(&self) -> Result<(), ErrorEscritorio> {
        sistema::apagar().map_err(traducir)
    }

    fn bandeja(&self, estado: &EstadoBandeja) {
        self.base.bandeja(estado);
    }

    fn hay_bandeja(&self) -> bool {
        self.base.hay_bandeja()
    }

    fn elegir(&self, dialogo: Dialogo, respuesta: RespuestaDialogo) {
        self.base.elegir(dialogo, respuesta);
    }
}
