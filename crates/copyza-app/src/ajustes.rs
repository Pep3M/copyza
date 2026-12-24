// SPDX-License-Identifier: GPL-3.0-or-later

//! Ajustes, perfiles de copia y destinos favoritos (fase3 §7.J).
//!
//! - **Panel de ajustes** (`ui/ajustes.slint`, Ctrl+, o «Ajustes»): tema y
//!   «reducir movimiento» se aplican en el acto; la política de conflictos va
//!   a [`Recordadas`] (la siguiente copia ya la usa); el nivel y «al
//!   terminar» por defecto valen desde el próximo arranque. Todo se guarda en
//!   `ajustes.json` en el hilo de servicios.
//! - **Perfiles** (`ui/perfiles.slint`): se eligen en la nueva copia (de
//!   entrada, el perfil por defecto) y se editan en el panel. Una copia con
//!   perfil lleva las `Opciones` de [`Perfil::opciones`] y, si el perfil lo
//!   dice, su «al terminar» (se le pasa al panel del paquete H en cuanto la
//!   tarea sale en una instantánea). Las copias que llegan por argumentos o
//!   de otra instancia usan el perfil por defecto.
//! - **Favoritos y recientes** (`ui/destinos.slint`): en la zona vacía y en
//!   la nueva copia. Si un favorito se puede usar se mira en el hilo de
//!   servicios con un [`Sondeo`] (existe la carpeta, está su disco): al
//!   abrir la nueva copia, al cambiar la lista y cada 5 s mientras se ven.
//!   Los recientes salen del historial al arrancar y al abrir la nueva copia.
//!
//! Lo que toca Slint corre en el hilo de la interfaz y no hace E/S.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

use copyza_core::{
    DiscoFisico, Historial, IdTarea, Opciones, Peticion, Resolucion, RutaEvento, Verificacion,
};
use copyza_io::SistemaFicheros;
use copyza_vista::destinos::{self, Disponibilidad, Favorito, MAX_RECIENTES, Sondeo};
use copyza_vista::estado::Instantanea;
use copyza_vista::perfiles::{self, Perfil, nombre_corto};
use copyza_vista::{Ajustes, AlTerminar, Apertura, Idioma};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::app::App;
use crate::entrada::ElegirRutas;
use crate::escritorio::Dialogo;
use crate::historial::Trabajos;
use crate::{AjustesUi, DestinoUi, DestinosUi, NuevaUi, PerfilUi, PerfilesUi, VentanaPrincipal};

/// Cada cuánto se mira si los favoritos a la vista se pueden usar.
const CADA_SONDEO: Duration = Duration::from_secs(5);

/// Cuánto espera la primera carga (recientes y discos) tras conectar: el
/// arranque no hace E/S antes del primer fotograma (fase3 §2.5).
const PRIMERA_CARGA: Duration = Duration::from_millis(500);

/// Un [`Sondeo`] que se puede pasar al hilo de servicios.
pub type SondeoCompartido = Arc<dyn Sondeo + Send + Sync>;

/// El sondeo de verdad: el sistema de ficheros y los discos de copyza-io.
pub struct SondeoReal {
    sistema: Arc<dyn SistemaFicheros>,
}

impl SondeoReal {
    /// El del sistema de ficheros nativo.
    pub fn nuevo() -> Self {
        Self {
            sistema: copyza_io::sistema_por_defecto(),
        }
    }
}

impl Default for SondeoReal {
    fn default() -> Self {
        Self::nuevo()
    }
}

impl Sondeo for SondeoReal {
    fn existe(&self, ruta: &Path) -> bool {
        std::fs::metadata(ruta).is_ok()
    }

    fn discos(&self, ruta: &Path) -> Vec<DiscoFisico> {
        self.sistema.discos(ruta).unwrap_or_default()
    }
}

/// Qué perfil usa una copia.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cual {
    /// El elegido en la nueva copia.
    Elegido,
    /// El perfil por defecto (copias por argumentos, de otra instancia…).
    PorDefecto,
}

struct Estado {
    ui: slint::Weak<VentanaPrincipal>,
    app: App,
    idioma: Idioma,
    /// `ajustes.json`; `None`, no se guarda.
    ruta: Option<PathBuf>,
    sondeo: SondeoCompartido,
    modo: Trabajos,
    elegir: ElegirRutas,
    /// Los ajustes tal como están ahora (los de arranque más lo cambiado).
    ajustes: RefCell<Ajustes>,
    /// Perfil elegido en la nueva copia.
    elegido: Cell<Option<usize>>,
    /// Lo último que se supo de cada favorito.
    disponibilidad: RefCell<HashMap<PathBuf, Disponibilidad>>,
    recientes: RefCell<Vec<PathBuf>>,
    favoritos: Rc<VecModel<DestinoUi>>,
    /// Tareas lanzadas con un perfil que dice qué hacer al terminar, hasta
    /// que el panel del paquete H las vea.
    al_terminar: RefCell<Vec<(IdTarea, AlTerminar)>>,
    /// Un sondeo en marcha (no se encarga otro hasta que vuelva).
    sondeando: Cell<bool>,
    reloj: slint::Timer,
}

thread_local! {
    static ESTADO: RefCell<Weak<Estado>> = const { RefCell::new(Weak::new()) };
}

fn actual() -> Option<Rc<Estado>> {
    ESTADO.with(|e| e.borrow().upgrade())
}

/// Conecta el panel de ajustes, los perfiles y los favoritos. Llamar una vez
/// por ventana, desde el hilo de la interfaz (lo hace [`App::conectar`]).
pub fn conectar(ui: &VentanaPrincipal, app: App) {
    let config = app.config();
    let estado = Rc::new(Estado {
        ui: ui.as_weak(),
        idioma: config.idioma,
        ruta: config.recordadas.ruta().map(Path::to_path_buf),
        sondeo: config
            .sondeo
            .clone()
            .unwrap_or_else(|| Arc::new(SondeoReal::nuevo())),
        modo: config.trabajos_ajustes,
        elegir: config
            .elegir
            .clone()
            .unwrap_or_else(crate::entrada::con_rfd),
        ajustes: RefCell::new(config.ajustes.clone()),
        elegido: Cell::new(None),
        disponibilidad: RefCell::default(),
        recientes: RefCell::default(),
        favoritos: Rc::new(VecModel::default()),
        al_terminar: RefCell::default(),
        sondeando: Cell::new(false),
        reloj: slint::Timer::default(),
        app,
    });
    ESTADO.with(|e| *e.borrow_mut() = Rc::downgrade(&estado));
    ui.global::<DestinosUi<'_>>()
        .set_favoritos(ModelRc::from(estado.favoritos.clone()));
    estado.pintar_favoritos();
    estado.pintar_perfiles();
    // --- R3: «Cada copia nueva se abre» lo lee la ventana desde el primer
    // momento (AjustesUi.apertura), no solo con el panel abierto ---
    estado.pintar_generales();
    estado.elegido.set(estado.indice_por_defecto());
    estado.pintar_elegido();

    conectar_ajustes(ui, &estado);
    conectar_perfiles(ui, &estado);
    conectar_destinos(ui, &estado);

    // Primera carga tras el primer fotograma, y luego los discos cada poco
    // mientras se ven los favoritos (se enchufan y se quitan).
    let debil = Rc::downgrade(&estado);
    slint::Timer::single_shot(PRIMERA_CARGA, move || {
        if let Some(e) = debil.upgrade() {
            e.refrescar(true);
        }
    });
    let debil = Rc::downgrade(&estado);
    estado
        .reloj
        .start(slint::TimerMode::Repeated, CADA_SONDEO, move || {
            if let Some(e) = debil.upgrade()
                && e.a_la_vista()
            {
                e.refrescar(false);
            }
        });
}

fn conectar_ajustes(ui: &VentanaPrincipal, estado: &Rc<Estado>) {
    let e = Rc::clone(estado);
    ui.on_abrir_ajustes(move || e.abrir_ajustes());
    let e = Rc::clone(estado);
    ui.global::<AjustesUi<'_>>()
        .on_cambiado(move || e.generales_cambiados());
}

fn conectar_perfiles(ui: &VentanaPrincipal, estado: &Rc<Estado>) {
    let g = ui.global::<PerfilesUi<'_>>();
    let e = Rc::clone(estado);
    g.on_elegir(move |i| e.elegir(usize::try_from(i).ok(), true));
    let e = Rc::clone(estado);
    g.on_editar(move |i| e.editar(usize::try_from(i).ok()));
    let e = Rc::clone(estado);
    g.on_guardar(move || e.guardar_perfil());
    let e = Rc::clone(estado);
    g.on_cancelar(move || {
        e.con_ui(|ui| {
            let g = ui.global::<PerfilesUi<'_>>();
            g.set_editando(-2);
            g.set_aviso(SharedString::new());
        });
    });
    let e = Rc::clone(estado);
    g.on_borrar(move |i| {
        if let Ok(i) = usize::try_from(i) {
            e.borrar_perfil(i);
        }
    });
    let e = Rc::clone(estado);
    g.on_elegir_destino(move || e.elegir_destino_perfil());
}

fn conectar_destinos(ui: &VentanaPrincipal, estado: &Rc<Estado>) {
    let g = ui.global::<DestinosUi<'_>>();
    let e = Rc::clone(estado);
    g.on_usar(move |ruta| e.usar_destino(&ruta));
    let e = Rc::clone(estado);
    g.on_guardar_favorito(move || e.guardar_favorito());
    let e = Rc::clone(estado);
    g.on_quitar_favorito(move |i| {
        if let Ok(i) = usize::try_from(i) {
            e.quitar_favorito(i);
        }
    });
    let e = Rc::clone(estado);
    g.on_renombrar_favorito(move |i, nombre| {
        if let Ok(i) = usize::try_from(i) {
            e.renombrar_favorito(i, &nombre);
        }
    });
    let e = Rc::downgrade(estado);
    g.on_es_favorito(move |ruta, _version| {
        e.upgrade().is_some_and(|e| {
            e.ajustes
                .borrow()
                .favoritos
                .iter()
                .any(|f| f.ruta.to_string() == ruta.as_str())
        })
    });
}

// ---------------------------------------------------------------------------
// Lo que usan los demás módulos
// ---------------------------------------------------------------------------

/// Las opciones de una copia nueva: `base` con el perfil que toque encima.
pub fn opciones(base: Opciones, cual: Cual) -> Opciones {
    match actual().and_then(|e| e.perfil(cual)) {
        Some(p) => p.opciones(&base),
        None => base,
    }
}

/// Lanza la tarea y, si su perfil dice qué hacer al terminar, se lo pasa al
/// panel «Al terminar» en cuanto la tarea exista.
pub(crate) fn iniciar(app: &App, peticion: Peticion, cual: Cual) {
    let accion = actual()
        .and_then(|e| e.perfil(cual))
        .and_then(|p| p.al_terminar);
    let Some(accion) = accion else {
        app.iniciar(peticion);
        return;
    };
    let ui = app.ventana().map(|v| v.as_weak());
    app.iniciar_y(peticion, move |id| {
        if let Some(ui) = ui {
            let _ = ui.upgrade_in_event_loop(move |ui| anotar_al_terminar(&ui, id, accion));
        }
    });
}

/// Anota qué hacer al terminar la tarea `id` (y se lo dice ya al panel, por
/// si ya la conoce).
pub fn anotar_al_terminar(ui: &VentanaPrincipal, id: IdTarea, accion: AlTerminar) {
    if let Some(e) = actual() {
        e.al_terminar.borrow_mut().push((id, accion));
    }
    ui.invoke_al_terminar_tarea(crate::ventana::id_texto(id), codigo_al_terminar(accion));
}

/// Mira cada instantánea que se aplica a la ventana (la llama `src/app.rs`
/// después del panel del paquete H): las tareas con un «al terminar» de su
/// perfil que ya salen se lo pasan al panel.
pub fn observar(ui: &VentanaPrincipal, inst: &Instantanea) {
    let Some(e) = actual() else { return };
    let listas: Vec<(IdTarea, AlTerminar)> = {
        let mut pendientes = e.al_terminar.borrow_mut();
        if pendientes.is_empty() {
            return;
        }
        let (listas, resto) = pendientes
            .drain(..)
            .partition(|(id, _)| inst.tarea(*id).is_some());
        *pendientes = resto;
        listas
    };
    for (id, a) in listas {
        ui.invoke_al_terminar_tarea(crate::ventana::id_texto(id), codigo_al_terminar(a));
    }
}

/// Al abrir la nueva copia: el perfil por defecto (con su destino, si lo
/// tiene) y los favoritos y recientes al día.
pub fn al_abrir_nueva() {
    if let Some(e) = actual() {
        e.elegir(e.indice_por_defecto(), false);
        e.refrescar(true);
    }
}

/// Vuelve a mirar los favoritos y los recientes (para los tests: con
/// `Trabajos::EnLinea` termina antes de volver).
pub fn refrescar() {
    if let Some(e) = actual() {
        e.refrescar(true);
    }
}

/// Los ajustes tal como están ahora (para los tests).
pub fn ajustes_actuales() -> Option<Ajustes> {
    actual().map(|e| e.ajustes.borrow().clone())
}

/// Nombre del perfil elegido en la nueva copia (para los tests).
pub fn perfil_elegido() -> Option<String> {
    actual().and_then(|e| e.perfil(Cual::Elegido).map(|p| p.nombre))
}

fn codigo_al_terminar(a: AlTerminar) -> i32 {
    match a {
        AlTerminar::Nada => 0,
        AlTerminar::Notificar => 1,
        AlTerminar::Expulsar => 2,
    }
}

fn al_terminar_de(codigo: i32) -> Option<AlTerminar> {
    match codigo {
        0 => Some(AlTerminar::Nada),
        1 => Some(AlTerminar::Notificar),
        2 => Some(AlTerminar::Expulsar),
        _ => None,
    }
}

const RESOLUCIONES: [Resolucion; 5] = [
    Resolucion::Preguntar,
    Resolucion::Saltar,
    Resolucion::Reemplazar,
    Resolucion::ReemplazarSiMasNuevo,
    Resolucion::ConservarAmbos,
];

fn codigo_resolucion(r: Resolucion) -> i32 {
    RESOLUCIONES
        .iter()
        .position(|x| *x == r)
        .and_then(|i| i32::try_from(i).ok())
        .unwrap_or(0)
}

fn resolucion_de(codigo: i32) -> Option<Resolucion> {
    usize::try_from(codigo)
        .ok()
        .and_then(|i| RESOLUCIONES.get(i).copied())
}

fn codigo_verificacion(v: Verificacion) -> i32 {
    match v {
        Verificacion::Ninguna => 0,
        Verificacion::Normal => 1,
        Verificacion::Completa => 2,
    }
}

fn verificacion_de(codigo: i32) -> Verificacion {
    match codigo {
        0 => Verificacion::Ninguna,
        2 => Verificacion::Completa,
        _ => Verificacion::Normal,
    }
}

impl Estado {
    fn con_ui(&self, f: impl FnOnce(&VentanaPrincipal)) {
        if let Some(ui) = self.ui.upgrade() {
            f(&ui);
        }
    }

    // --- Trabajos lentos ---

    /// Hace `trabajo` fuera del hilo de la interfaz (o en línea en los
    /// tests) y aplica su resultado en él.
    fn encargar<T: Send + 'static>(
        &self,
        trabajo: impl FnOnce() -> T + Send + 'static,
        aplicar: impl FnOnce(&Rc<Estado>, T) + Send + 'static,
    ) {
        match self.modo {
            Trabajos::EnLinea => {
                let r = trabajo();
                if let Some(e) = actual() {
                    aplicar(&e, r);
                }
            }
            Trabajos::Hilos => {
                let ui = self.ui.clone();
                self.app.encargar(move || {
                    let r = trabajo();
                    let _ = ui.upgrade_in_event_loop(move |_| {
                        if let Some(e) = actual() {
                            aplicar(&e, r);
                        }
                    });
                });
            }
        }
    }

    /// Guarda en `ajustes.json` lo que es de este panel, sin pisar lo demás
    /// (relee el fichero: otro proceso o el paquete E pueden haberlo
    /// cambiado).
    fn guardar(&self) {
        let Some(ruta) = self.ruta.clone() else {
            return;
        };
        let a = self.ajustes.borrow().clone();
        let conflictos = self.app.config().recordadas.politica(a.conflictos);
        let idioma = self.idioma;
        self.encargar(
            move || {
                let mut f = copyza_vista::ajustes::cargar(&ruta).ajustes;
                f.tema = a.tema;
                f.reducir_movimiento = a.reducir_movimiento;
                // --- R3 ---
                f.apertura = a.apertura;
                f.al_terminar = a.al_terminar;
                f.conflictos = conflictos;
                f.perfiles = a.perfiles;
                f.perfil_por_defecto = a.perfil_por_defecto;
                f.favoritos = a.favoritos;
                // --- K: idioma ---
                f.idioma = a.idioma;
                copyza_vista::ajustes::guardar(&ruta, &f).map_err(|e| e.to_string())
            },
            move |e, r| {
                let aviso = match (r, idioma) {
                    (Ok(()), _) => SharedString::new(),
                    (Err(m), Idioma::Es) => {
                        format!("No se pudieron guardar los ajustes: {m}").into()
                    }
                    (Err(m), Idioma::En) => format!("The settings could not be saved: {m}").into(),
                };
                e.con_ui(|ui| ui.global::<AjustesUi<'_>>().set_aviso(aviso));
            },
        );
    }

    /// Mira los favoritos (y, con `recientes`, el historial) fuera del hilo
    /// de la interfaz.
    fn refrescar(&self, recientes: bool) {
        let favoritos = self.ajustes.borrow().favoritos.clone();
        if (favoritos.is_empty() && !recientes) || self.sondeando.replace(true) {
            return;
        }
        let sondeo = Arc::clone(&self.sondeo);
        let diarios = self.app.config().carpeta_diarios.clone();
        self.encargar(
            move || {
                let disponibilidad: Vec<(PathBuf, Disponibilidad)> = favoritos
                    .iter()
                    .map(|f| (f.ruta.0.clone(), destinos::disponibilidad(f, &*sondeo)))
                    .collect();
                let rutas: Vec<PathBuf> = favoritos.iter().map(|f| f.ruta.0.clone()).collect();
                let recientes = recientes.then(|| leer_recientes(diarios.as_deref(), &rutas));
                (disponibilidad, recientes)
            },
            |e, (disponibilidad, recientes)| {
                e.sondeando.set(false);
                *e.disponibilidad.borrow_mut() = disponibilidad.into_iter().collect();
                if let Some(Some(r)) = recientes {
                    *e.recientes.borrow_mut() = r;
                }
                e.pintar_favoritos();
            },
        );
    }

    /// Hay que mirar los discos: la ventana se ve y enseña favoritos (zona
    /// vacía, nueva copia o ajustes).
    fn a_la_vista(&self) -> bool {
        let Some(ui) = self.ui.upgrade() else {
            return false;
        };
        !self.ajustes.borrow().favoritos.is_empty()
            && ui.window().is_visible()
            && (ui.get_tarjetas().row_count() == 0
                || ui.global::<NuevaUi<'_>>().get_abierta()
                || ui.global::<AjustesUi<'_>>().get_abierto())
    }

    // --- Pintar ---

    fn pintar_favoritos(&self) {
        let a = self.ajustes.borrow();
        let disp = self.disponibilidad.borrow();
        let filas: Vec<DestinoUi> = a
            .favoritos
            .iter()
            .map(|f| {
                let d = disp.get(&f.ruta.0);
                DestinoUi {
                    nombre: f.nombre.clone().into(),
                    ruta: f.ruta.to_string().into(),
                    disponible: d.is_none_or(Disponibilidad::usable),
                    explicacion: d
                        .map(|d| d.explicacion(self.idioma))
                        .unwrap_or_default()
                        .into(),
                }
            })
            .collect();
        self.favoritos.set_vec(filas);
        let rutas: Vec<&Path> = a.favoritos.iter().map(|f| f.ruta.ruta()).collect();
        let recientes: Vec<DestinoUi> = self
            .recientes
            .borrow()
            .iter()
            .filter(|r| !rutas.contains(&r.as_path()))
            .map(|r| DestinoUi {
                nombre: nombre_corto(r).into(),
                ruta: r.display().to_string().into(),
                disponible: true,
                explicacion: SharedString::new(),
            })
            .collect();
        self.con_ui(|ui| {
            let g = ui.global::<DestinosUi<'_>>();
            g.set_recientes(ModelRc::new(VecModel::from(recientes)));
            g.set_version(g.get_version().wrapping_add(1));
        });
    }

    fn pintar_perfiles(&self) {
        let a = self.ajustes.borrow();
        let filas: Vec<PerfilUi> = a
            .perfiles
            .iter()
            .map(|p| PerfilUi {
                nombre: p.nombre.clone().into(),
                resumen: p.resumen(self.idioma).into(),
                por_defecto: a.perfil_por_defecto.as_deref() == Some(p.nombre.as_str()),
            })
            .collect();
        self.con_ui(|ui| {
            ui.global::<PerfilesUi<'_>>()
                .set_perfiles(ModelRc::new(VecModel::from(filas)));
        });
    }

    fn pintar_elegido(&self) {
        let i = self
            .elegido
            .get()
            .and_then(|i| i32::try_from(i).ok())
            .unwrap_or(-1);
        self.con_ui(|ui| ui.global::<PerfilesUi<'_>>().set_elegido(i));
    }

    fn pintar_generales(&self) {
        let a = self.ajustes.borrow();
        let conflictos = self.app.config().recordadas.politica(a.conflictos);
        self.con_ui(|ui| {
            let g = ui.global::<AjustesUi<'_>>();
            g.set_tema(match a.tema {
                copyza_vista::Tema::Sistema => 0,
                copyza_vista::Tema::Claro => 1,
                copyza_vista::Tema::Oscuro => 2,
            });
            g.set_reducir_movimiento(a.reducir_movimiento);
            // --- R3 ---
            g.set_apertura(a.apertura.codigo());
            g.set_conflictos(codigo_resolucion(conflictos));
            g.set_al_terminar(codigo_al_terminar(a.al_terminar));
            // --- K: idioma ---
            g.set_idioma(match a.idioma {
                None => 0,
                Some(Idioma::Es) => 1,
                Some(Idioma::En) => 2,
            });
        });
    }

    // --- Panel de ajustes ---

    fn abrir_ajustes(&self) {
        self.pintar_generales();
        self.con_ui(|ui| {
            let g = ui.global::<AjustesUi<'_>>();
            g.set_aviso(SharedString::new());
            g.set_abierto(true);
            ui.global::<PerfilesUi<'_>>().set_editando(-2);
        });
        self.refrescar(false);
    }

    fn generales_cambiados(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let g = ui.global::<AjustesUi<'_>>();
        let conflictos = resolucion_de(g.get_conflictos());
        {
            let mut a = self.ajustes.borrow_mut();
            a.tema = match g.get_tema() {
                1 => copyza_vista::Tema::Claro,
                2 => copyza_vista::Tema::Oscuro,
                _ => copyza_vista::Tema::Sistema,
            };
            a.reducir_movimiento = g.get_reducir_movimiento();
            // --- R3: vale para la siguiente copia que se abra ---
            a.apertura = Apertura::de_codigo(g.get_apertura());
            a.al_terminar = al_terminar_de(g.get_al_terminar()).unwrap_or_default();
            if let Some(r) = conflictos {
                a.conflictos = r;
            }
            // --- K: idioma, desde el próximo arranque (los textos de Rust se
            // eligen al conectar la ventana: cambiarlo en marcha mezclaría
            // los dos idiomas) ---
            a.idioma = match g.get_idioma() {
                1 => Some(Idioma::Es),
                2 => Some(Idioma::En),
                _ => None,
            };
            crate::aplicar_ajustes(&ui, &a);
        }
        if let Some(r) = conflictos {
            // La siguiente copia ya la usa (como «recordar siempre»).
            self.app.config().recordadas.recordar(r);
        }
        self.guardar();
    }

    // --- Perfiles ---

    fn indice_por_defecto(&self) -> Option<usize> {
        let a = self.ajustes.borrow();
        let n = a.perfil_por_defecto.as_deref()?;
        perfiles::buscar(&a.perfiles, n)
    }

    fn perfil(&self, cual: Cual) -> Option<Perfil> {
        let i = match cual {
            Cual::Elegido => self.elegido.get(),
            Cual::PorDefecto => self.indice_por_defecto(),
        }?;
        self.ajustes.borrow().perfiles.get(i).cloned()
    }

    /// Elige el perfil `i` (o ninguno) para la nueva copia. Si tiene
    /// destino, lo pone; al abrir la nueva copia (`siempre` = `false`), solo
    /// si aún no hay destino.
    fn elegir(&self, i: Option<usize>, siempre: bool) {
        let i = i.filter(|&i| i < self.ajustes.borrow().perfiles.len());
        self.elegido.set(i);
        self.pintar_elegido();
        let destino = i.and_then(|i| {
            self.ajustes
                .borrow()
                .perfiles
                .get(i)
                .and_then(|p| p.destino.clone())
        });
        if let Some(d) = destino {
            let vacio = self
                .ui
                .upgrade()
                .is_some_and(|u| u.global::<NuevaUi<'_>>().get_destino().trim().is_empty());
            if siempre || vacio {
                self.usar_destino(&d.to_string());
            }
        }
    }

    /// Abre el formulario con el perfil `i` (o uno nuevo).
    fn editar(&self, i: Option<usize>) {
        let a = self.ajustes.borrow();
        let p = i
            .and_then(|i| a.perfiles.get(i).cloned())
            .unwrap_or_default();
        let por_defecto = i.is_some() && a.perfil_por_defecto.as_deref() == Some(p.nombre.as_str());
        let editando = i
            .filter(|&i| i < a.perfiles.len())
            .and_then(|i| i32::try_from(i).ok())
            .unwrap_or(-1);
        let idioma = self.idioma;
        self.con_ui(|ui| {
            let g = ui.global::<PerfilesUi<'_>>();
            g.set_nombre(p.nombre.clone().into());
            g.set_destino(
                p.destino
                    .as_ref()
                    .map(ToString::to_string)
                    .unwrap_or_default()
                    .into(),
            );
            g.set_verificacion(codigo_verificacion(p.verificacion));
            g.set_saltar_identicos(p.saltar_identicos);
            g.set_si_difieren(p.si_difieren.map_or(-1, codigo_resolucion));
            g.set_discreto(p.discreto);
            g.set_limite(perfiles::limite_mb_s(p.limite_bytes_s, idioma).into());
            g.set_manifiesto(p.manifiesto);
            g.set_al_terminar(p.al_terminar.map_or(-1, codigo_al_terminar));
            g.set_es_por_defecto(por_defecto);
            g.set_aviso(SharedString::new());
            g.set_editando(editando);
        });
    }

    /// El perfil del formulario, o por qué no vale.
    fn perfil_del_formulario(
        &self,
        ui: &VentanaPrincipal,
    ) -> Result<Perfil, perfiles::FalloPerfil> {
        let g = ui.global::<PerfilesUi<'_>>();
        let destino = g.get_destino().trim().to_owned();
        Ok(Perfil {
            nombre: g.get_nombre().trim().to_owned(),
            destino: (!destino.is_empty()).then(|| RutaEvento(PathBuf::from(destino))),
            verificacion: verificacion_de(g.get_verificacion()),
            saltar_identicos: g.get_saltar_identicos(),
            si_difieren: resolucion_de(g.get_si_difieren()),
            discreto: g.get_discreto(),
            limite_bytes_s: perfiles::leer_limite_mb_s(&g.get_limite())?,
            manifiesto: g.get_manifiesto(),
            al_terminar: al_terminar_de(g.get_al_terminar()),
        })
    }

    fn guardar_perfil(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let g = ui.global::<PerfilesUi<'_>>();
        let indice = usize::try_from(g.get_editando()).ok();
        let perfil = self.perfil_del_formulario(&ui).and_then(|p| {
            perfiles::validar(&p, &self.ajustes.borrow().perfiles, indice).map(|()| p)
        });
        let perfil = match perfil {
            Ok(p) => p,
            Err(f) => {
                g.set_aviso(f.texto(self.idioma).into());
                return;
            }
        };
        let por_defecto = g.get_es_por_defecto();
        {
            let mut a = self.ajustes.borrow_mut();
            let anterior = indice
                .and_then(|i| a.perfiles.get(i))
                .map(|p| p.nombre.clone());
            let nombre = perfil.nombre.clone();
            match indice.filter(|&i| i < a.perfiles.len()) {
                Some(i) => a.perfiles[i] = perfil,
                None => a.perfiles.push(perfil),
            }
            let era_por_defecto = anterior.is_some() && a.perfil_por_defecto == anterior;
            if por_defecto {
                a.perfil_por_defecto = Some(nombre);
            } else if era_por_defecto {
                a.perfil_por_defecto = None;
            }
        }
        g.set_editando(-2);
        g.set_aviso(SharedString::new());
        self.pintar_perfiles();
        self.pintar_elegido();
        self.guardar();
    }

    fn borrar_perfil(&self, i: usize) {
        {
            let mut a = self.ajustes.borrow_mut();
            if i >= a.perfiles.len() {
                return;
            }
            let p = a.perfiles.remove(i);
            if a.perfil_por_defecto.as_deref() == Some(p.nombre.as_str()) {
                a.perfil_por_defecto = None;
            }
        }
        // El elegido en la nueva copia sigue siendo el mismo perfil.
        self.elegido.set(match self.elegido.get() {
            Some(e) if e == i => None,
            Some(e) if e > i => Some(e - 1),
            e => e,
        });
        self.con_ui(|ui| {
            let g = ui.global::<PerfilesUi<'_>>();
            let editando = g.get_editando();
            if usize::try_from(editando).ok() == Some(i) {
                g.set_editando(-2);
            } else if usize::try_from(editando).is_ok_and(|e| e > i) {
                g.set_editando(editando - 1);
            }
        });
        self.pintar_perfiles();
        self.pintar_elegido();
        self.guardar();
    }

    fn elegir_destino_perfil(&self) {
        let ui = self.ui.clone();
        (self.elegir)(
            Dialogo::Destino,
            Box::new(move |rutas| {
                let Some(d) = rutas.and_then(|r| r.into_iter().next()) else {
                    return;
                };
                let texto = SharedString::from(d.display().to_string());
                let poner = move |ui: VentanaPrincipal| {
                    ui.global::<PerfilesUi<'_>>().set_destino(texto);
                };
                match ui.upgrade() {
                    Some(v) => poner(v),
                    None => {
                        let _ = ui.upgrade_in_event_loop(poner);
                    }
                }
            }),
        );
    }

    // --- Destinos ---

    /// Pone `ruta` como destino de la nueva copia.
    fn usar_destino(&self, ruta: &str) {
        self.con_ui(|ui| {
            let g = ui.global::<NuevaUi<'_>>();
            let ruta = SharedString::from(ruta);
            g.set_destino(ruta.clone());
            // Lo mismo que escribirla a mano: la nueva copia (paquete F) la
            // toma y olvida la vista previa que hubiera.
            g.invoke_destino_editado(ruta);
        });
    }

    fn guardar_favorito(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let texto = ui.global::<NuevaUi<'_>>().get_destino().trim().to_owned();
        if texto.is_empty() {
            return;
        }
        let ruta = PathBuf::from(texto);
        if self
            .ajustes
            .borrow()
            .favoritos
            .iter()
            .any(|f| f.ruta.0 == ruta)
        {
            return;
        }
        let sondeo = Arc::clone(&self.sondeo);
        self.encargar(
            move || {
                let f = Favorito::nuevo(ruta, &*sondeo);
                let d = destinos::disponibilidad(&f, &*sondeo);
                (f, d)
            },
            |e, (f, d)| {
                {
                    let mut a = e.ajustes.borrow_mut();
                    if a.favoritos.iter().any(|x| x.ruta == f.ruta) {
                        return;
                    }
                    e.disponibilidad.borrow_mut().insert(f.ruta.0.clone(), d);
                    a.favoritos.push(f);
                }
                e.pintar_favoritos();
                e.guardar();
            },
        );
    }

    fn quitar_favorito(&self, i: usize) {
        {
            let mut a = self.ajustes.borrow_mut();
            if i >= a.favoritos.len() {
                return;
            }
            a.favoritos.remove(i);
        }
        self.pintar_favoritos();
        self.guardar();
    }

    /// Cambia el nombre sin rehacer la lista (el campo que se está
    /// escribiendo no pierde el foco).
    fn renombrar_favorito(&self, i: usize, nombre: &str) {
        let nombre = nombre.trim();
        if nombre.is_empty() {
            return;
        }
        {
            let mut a = self.ajustes.borrow_mut();
            let Some(f) = a.favoritos.get_mut(i) else {
                return;
            };
            if f.nombre == nombre {
                return;
            }
            f.nombre = nombre.to_owned();
        }
        if let Some(mut fila) = self.favoritos.row_data(i) {
            fila.nombre = nombre.into();
            self.favoritos.set_row_data(i, fila);
        }
        self.guardar();
    }
}

/// Los últimos destinos del historial (en el hilo de servicios). Si no se
/// puede leer, `None`: se quedan los que había.
fn leer_recientes(diarios: Option<&Path>, favoritos: &[PathBuf]) -> Option<Vec<PathBuf>> {
    let h = Historial::para_diarios(diarios).ok()?;
    match h.cargar() {
        Ok(todo) => Some(destinos::recientes(
            todo.entradas(),
            favoritos,
            MAX_RECIENTES,
        )),
        Err(e) => {
            eprintln!("copyza-app: no se pudieron leer los destinos recientes: {e}");
            None
        }
    }
}
