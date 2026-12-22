// SPDX-License-Identifier: GPL-3.0-or-later

//! Panel de conflictos y errores (fase3 §4.3, paquete E): conecta
//! `ui/conflictos.slint` con las decisiones de copyza-vista
//! ([`copyza_vista::decisiones`]).
//!
//! - **Sin ventanas modales**: el panel es parte de la ventana principal; se
//!   abre desde la tarjeta («Decidir conflictos» o «Ver errores»), no se abre
//!   solo y nunca bloquea las demás tarjetas ni la copia, que sigue con todo
//!   lo que no choca. Este módulo no crea ventanas ni diálogos.
//! - **Decisiones**: cada botón manda al [`Decisor`] de la tarea (su `Mando`)
//!   la decisión y el alcance que dice; la fila se quita en el acto, sin
//!   esperar al motor. «Recordar siempre» además cambia la política de las
//!   copias siguientes (en memoria y en `ajustes.json`, por [`Enlaces`]).
//! - **Lista virtual**: los modelos de Slint se tocan fila a fila con los
//!   cambios que da [`ListaConflictos`], y la lista es un `ListView`, que
//!   solo instancia las filas visibles: con 1 000 conflictos, cada tic cuesta
//!   lo que cambió.
//! - **Reintentar los fallidos**: lanza una tarea nueva por carpeta de
//!   destino con los ficheros que fallaron ([`copyza_vista::decisiones::reintentos`]).
//!
//! [`conectar`] guarda el estado del panel en los callbacks de la ventana y
//! deja en el hilo una referencia débil para [`aplicar`], que la aplicación
//! llama con cada instantánea del puente. Todo corre en el hilo de la
//! interfaz y nada hace E/S (guardar los ajustes lo hace quien recibe
//! [`Enlaces::recordar`], en el hilo de servicios).

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::{Rc, Weak};

use copyza_core::{ErrorCopia, IdConflicto, IdTarea, Resolucion};
use copyza_vista::decisiones::{self, CambioLista, Decisor, ListaConflictos, Reintento};
use copyza_vista::estado::{ConflictoVista, InstantaneaTarea};
use copyza_vista::fecha::Zona;
use copyza_vista::{Idioma, Instantanea};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::{ConflictoUi, ErrorUi, PanelConflictosUi, VentanaPrincipal, ventana};

/// Da el decisor (el `Mando`) de una tarea, si sigue viva.
pub type FabricaDecisor = Rc<dyn Fn(IdTarea) -> Option<Box<dyn Decisor>>>;

/// Lo que el panel necesita de fuera.
#[derive(Clone)]
pub struct Enlaces {
    /// El decisor de cada tarea.
    pub decisor: FabricaDecisor,
    /// «Recordar siempre»: la nueva política por defecto.
    pub recordar: Rc<dyn Fn(Resolucion)>,
    /// Lanza una tarea nueva con ficheros que fallaron.
    pub reintentar: Rc<dyn Fn(Reintento)>,
    /// Idioma de los textos.
    pub idioma: Idioma,
    /// Zona horaria de las fechas de cada lado.
    pub zona: Zona,
}

impl std::fmt::Debug for Enlaces {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Enlaces")
            .field("idioma", &self.idioma)
            .field("zona", &self.zona)
            .finish_non_exhaustive()
    }
}

/// Estado del panel (en el hilo de la interfaz).
struct Panel {
    enlaces: Enlaces,
    ui: slint::Weak<VentanaPrincipal>,
    conflictos: Rc<VecModel<ConflictoUi>>,
    errores: Rc<VecModel<ErrorUi>>,
    estado: RefCell<Estado>,
}

#[derive(Default)]
struct Estado {
    /// Última instantánea (para abrir el panel de una tarea sin esperar).
    ultima: Option<Instantanea>,
    /// Tarea con el panel abierto.
    abierta: Option<IdTarea>,
    lista: ListaConflictos,
    /// Errores que enseña el modelo y la lista de la que salen.
    errores_vistos: Option<std::sync::Arc<Vec<ErrorCopia>>>,
    /// Tareas cuyos fallidos ya se reintentaron (no se ofrece dos veces).
    reintentadas: HashSet<IdTarea>,
    /// Aviso propio del panel (un reintento lanzado, una decisión que no
    /// llegó); manda sobre el de `esperando_decisiones`.
    aviso: Option<String>,
}

thread_local! {
    /// El panel de la ventana de este hilo, para [`aplicar`]. Es débil: el
    /// panel vive en los callbacks de la ventana y muere con ella (nada de
    /// Slint se destruye al salir el hilo).
    static PANEL: RefCell<Weak<Panel>> = const { RefCell::new(Weak::new()) };
}

/// Conecta el panel a la ventana. Llamar desde el hilo de la interfaz, una
/// vez por ventana.
pub fn conectar(ui: &VentanaPrincipal, enlaces: Enlaces) {
    let panel = Rc::new(Panel {
        enlaces,
        ui: ui.as_weak(),
        conflictos: Rc::new(VecModel::default()),
        errores: Rc::new(VecModel::default()),
        estado: RefCell::default(),
    });
    ui.set_conflictos(ModelRc::from(panel.conflictos.clone()));
    ui.set_errores_panel(ModelRc::from(panel.errores.clone()));
    PANEL.with(|p| *p.borrow_mut() = Rc::downgrade(&panel));

    let p = panel.clone();
    ui.on_abrir_conflictos(move |id| {
        if let Some(id) = ventana::id_de_texto(&id) {
            p.abrir(id);
        }
    });
    let p = panel.clone();
    ui.on_cerrar_conflictos(move || p.cerrar());
    let p = panel.clone();
    ui.on_decidir(move |id, decision, alcance| p.decidir(&id, decision, alcance));
    let p = panel;
    ui.on_reintentar_fallidos(move || p.reintentar());
}

/// Lleva una instantánea del puente al panel (si está abierto). La llama la
/// aplicación con cada entrega, después de las tarjetas.
pub fn aplicar(inst: &Instantanea) {
    let Some(panel) = PANEL.with(|p| p.borrow().upgrade()) else {
        return;
    };
    panel.estado.borrow_mut().ultima = Some(inst.clone());
    panel.refrescar();
}

/// Abre el panel de la tarea `id` en la ventana de este hilo (como el botón
/// de la tarjeta).
pub fn abrir(id: IdTarea) {
    if let Some(panel) = PANEL.with(|p| p.borrow().upgrade()) {
        panel.abrir(id);
    }
}

fn conflicto_ui(c: &ConflictoVista, idioma: Idioma, zona: Zona) -> ConflictoUi {
    ConflictoUi {
        id: c.id.0.to_string().into(),
        nombre: decisiones::nombre(c.destino.ruta()).into(),
        ruta: c.destino.ruta().display().to_string().into(),
        origen: decisiones::lado(&c.origen, idioma, zona).into(),
        existente: decisiones::lado(&c.existente, idioma, zona).into(),
        comparacion: decisiones::comparacion(&c.origen, &c.existente, idioma).into(),
    }
}

fn error_ui(e: &ErrorCopia, idioma: Idioma) -> ErrorUi {
    let (nombre, causa, sugerencia) = decisiones::fila_error(e, idioma);
    ErrorUi {
        nombre: nombre.into(),
        ruta: e.ruta.ruta().display().to_string().into(),
        causa: causa.into(),
        sugerencia: sugerencia.into(),
    }
}

/// Título de la tarea: «Copia a «Fotos»».
fn titulo(t: &InstantaneaTarea, idioma: Idioma) -> String {
    let destino = t
        .destino
        .as_ref()
        .map(|d| decisiones::nombre(d.ruta()))
        .unwrap_or_default();
    match (t.operacion, idioma) {
        (Some(copyza_core::Operacion::Mover), Idioma::Es) => format!("Movimiento a «{destino}»"),
        (Some(copyza_core::Operacion::Mover), Idioma::En) => format!("Move to “{destino}”"),
        (_, Idioma::Es) => format!("Copia a «{destino}»"),
        (_, Idioma::En) => format!("Copy to “{destino}”"),
    }
}

impl Panel {
    fn idioma(&self) -> Idioma {
        self.enlaces.idioma
    }

    fn abrir(&self, id: IdTarea) {
        {
            let mut e = self.estado.borrow_mut();
            if e.abierta != Some(id) {
                e.abierta = Some(id);
                e.lista = ListaConflictos::nueva();
                e.errores_vistos = None;
                e.aviso = None;
                self.conflictos.set_vec(Vec::new());
                self.errores.set_vec(Vec::new());
            }
        }
        if let Some(ui) = self.ui.upgrade() {
            // Con conflictos, se abre en ellos; si solo hay errores, en los
            // errores.
            let ver_errores = self
                .estado
                .borrow()
                .ultima
                .as_ref()
                .and_then(|i| i.tarea(id))
                .is_some_and(|t| t.conflictos_pendientes == 0 && t.errores_total > 0);
            ui.set_panel_ver_errores(ver_errores);
        }
        self.refrescar();
    }

    fn cerrar(&self) {
        {
            let mut e = self.estado.borrow_mut();
            e.abierta = None;
            e.lista = ListaConflictos::nueva();
            e.errores_vistos = None;
            e.aviso = None;
        }
        self.conflictos.set_vec(Vec::new());
        self.errores.set_vec(Vec::new());
        if let Some(ui) = self.ui.upgrade() {
            ui.set_panel_conflictos(PanelConflictosUi::default());
        }
    }

    /// Lleva la tarea abierta de la última instantánea a los modelos.
    fn refrescar(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let idioma = self.idioma();
        let mut e = self.estado.borrow_mut();
        let Some(id) = e.abierta else { return };
        let Some(t) = e.ultima.as_ref().and_then(|i| i.tarea(id)).cloned() else {
            // La tarea ya no está (se cerró su tarjeta): se cierra el panel.
            drop(e);
            self.cerrar();
            return;
        };

        // Conflictos: solo lo que cambió.
        for c in e.lista.actualizar(&t.conflictos) {
            match c {
                CambioLista::Quitar(i) => {
                    if i < self.conflictos.row_count() {
                        self.conflictos.remove(i);
                    }
                }
                CambioLista::Anadir(v) => {
                    for c in &v {
                        self.conflictos
                            .push(conflicto_ui(c, idioma, self.enlaces.zona));
                    }
                }
                CambioLista::Vaciar => self.conflictos.set_vec(Vec::new()),
            }
        }

        // Errores: solo crecen (hasta el tope de los guardados); al terminar,
        // el informe los trae todos, pero el panel se queda con los mismos
        // primeros que ya enseña.
        let errores = std::sync::Arc::clone(&t.errores);
        let mismos = e
            .errores_vistos
            .as_ref()
            .is_some_and(|v| std::sync::Arc::ptr_eq(v, &errores));
        if !mismos {
            let ya = self.errores.row_count();
            if ya > errores.len() {
                self.errores.set_vec(Vec::new());
            }
            for err in errores.iter().skip(self.errores.row_count()) {
                self.errores.push(error_ui(err, idioma));
            }
            e.errores_vistos = Some(errores);
        }

        let pendientes = e.lista.pendientes(t.conflictos_pendientes);
        let esperando = t.estado == copyza_core::EstadoTarea::EsperandoDecisiones && pendientes > 0;
        let puede = decisiones::se_puede_reintentar(&t) && !e.reintentadas.contains(&id);
        let nota = if puede {
            String::new()
        } else if e.reintentadas.contains(&id) {
            match idioma {
                Idioma::Es => "Ya se reintentaron en una copia nueva.".to_owned(),
                Idioma::En => "Already retried in a new copy.".to_owned(),
            }
        } else if t.errores_total == 0 {
            String::new()
        } else if !t.terminada() {
            match idioma {
                Idioma::Es => "Se podrán reintentar cuando termine la copia.".to_owned(),
                Idioma::En => "They can be retried when the copy finishes.".to_owned(),
            }
        } else {
            String::new()
        };
        let aviso = e.aviso.clone().unwrap_or_else(|| {
            if esperando {
                decisiones::aviso_esperando(pendientes, idioma)
            } else {
                String::new()
            }
        });
        let en_lista = e.lista.filas() as u64;
        let errores_total = t
            .errores_total
            .max(t.informe.as_ref().map_or(0, |i| i.errores.len() as u64));
        let panel = PanelConflictosUi {
            tarea: ventana::id_texto(id),
            titulo: titulo(&t, idioma).into(),
            resumen: decisiones::resumen(pendientes, errores_total, idioma).into(),
            conflictos: i32::try_from(pendientes).unwrap_or(i32::MAX),
            errores: i32::try_from(errores_total).unwrap_or(i32::MAX),
            mas_conflictos: decisiones::mas(pendientes, en_lista, idioma).into(),
            mas_errores: decisiones::mas_errores(
                errores_total,
                self.errores.row_count() as u64,
                idioma,
            )
            .into(),
            esperando,
            aviso: aviso.into(),
            puede_reintentar: puede,
            nota_reintentar: nota.into(),
        };
        drop(e);
        ui.set_panel_conflictos(panel);
    }

    fn decidir(&self, id_conflicto: &SharedString, decision: i32, alcance: i32) {
        let (Some(decision), Some(alcance)) = (
            decisiones::decision_de_codigo(decision),
            decisiones::alcance_de_codigo(alcance),
        ) else {
            return;
        };
        // «Para todos» no busca el conflicto por su id (el motor solo lo
        // usa en el evento): vale aunque la lista esté vacía porque los
        // pendientes pasan del tope de los guardados.
        let Some(n) = id_conflicto
            .parse::<u64>()
            .ok()
            .or((alcance != decisiones::Alcance::Este).then_some(0))
        else {
            return;
        };
        let Some(tarea) = self.estado.borrow().abierta else {
            return;
        };
        let orden = decisiones::orden(IdConflicto(n), decision, alcance);
        let enviado = match (self.enlaces.decisor)(tarea) {
            Some(d) => decisiones::enviar(d.as_ref(), &orden).map_err(|e| e.to_string()),
            None => Err(match self.idioma() {
                Idioma::Es => "la copia ya terminó".to_owned(),
                Idioma::En => "the copy has already finished".to_owned(),
            }),
        };
        match enviado {
            Ok(()) => {
                {
                    let mut e = self.estado.borrow_mut();
                    if orden.para_todos {
                        if e.lista.decididos_todos().is_some() {
                            self.conflictos.set_vec(Vec::new());
                        }
                    } else if let Some(i) = e.lista.decidido(orden.id)
                        && i < self.conflictos.row_count()
                    {
                        self.conflictos.remove(i);
                    }
                    e.aviso = None;
                }
                if let Some(r) = orden.recordar {
                    (self.enlaces.recordar)(r);
                }
            }
            Err(motivo) => {
                self.estado.borrow_mut().aviso = Some(match self.idioma() {
                    Idioma::Es => format!("No se pudo decidir: {motivo}"),
                    Idioma::En => format!("The decision could not be sent: {motivo}"),
                });
            }
        }
        self.refrescar();
    }

    fn reintentar(&self) {
        let idioma = self.idioma();
        let reintentos = {
            let e = self.estado.borrow();
            let Some(id) = e.abierta else { return };
            if e.reintentadas.contains(&id) {
                return;
            }
            let Some(t) = e.ultima.as_ref().and_then(|i| i.tarea(id)) else {
                return;
            };
            if !decisiones::se_puede_reintentar(t) {
                return;
            }
            (id, decisiones::reintentos(t))
        };
        let (id, reintentos) = reintentos;
        let ficheros = decisiones::ficheros_de(&reintentos);
        let tareas = reintentos.len();
        for r in reintentos {
            (self.enlaces.reintentar)(r);
        }
        {
            let mut e = self.estado.borrow_mut();
            e.reintentadas.insert(id);
            e.aviso = Some(decisiones::aviso_reintento(ficheros, tareas, idioma));
        }
        self.refrescar();
    }
}
