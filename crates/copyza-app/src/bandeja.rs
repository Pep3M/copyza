// SPDX-License-Identifier: GPL-3.0-or-later

//! Bandeja del sistema y lo que cuelga de ella (fase3 §2.5 y §7.G).
//!
//! - [`estado`]: de la instantánea al icono y su descripción; pura.
//! - [`Observador`]: mira cada instantánea y llama al [`Escritorio`] solo
//!   cuando algo cambia (bandeja, vigilia y notificaciones). Los tests lo usan
//!   con el escritorio falso.
//! - [`conectar`], [`aplicar`] y [`desconectar`]: el observador de la ventana,
//!   en el hilo de la interfaz.
//! - [`EscritorioReal`]: el escritorio de verdad. Solo lo construye el binario
//!   (pide un [`Permiso`]). Lo que expulsa, suspende o apaga no está aquí: lo
//!   pone por encima el paquete H.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use copyza_core::{EstadoTarea, IdTarea, Resultado};
use copyza_vista::ajustes::AlTerminar;
use copyza_vista::estado::InstantaneaTarea;
use copyza_vista::{Idioma, Instantanea, decisiones, formato};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

use crate::app::App;
use crate::escritorio::{
    Dialogo, ErrorEscritorio, Escritorio, EstadoBandeja, IconoBandeja, Notificacion, Permiso,
    RespuestaDialogo,
};
use crate::notificar;
use crate::vigilia::{self, HiloPropio, Vigilia};
use crate::{Bandeja, VentanaPrincipal};

/// Lo que se espera al salir a que el sistema enseñe las últimas
/// notificaciones y suelte la vigilia.
const PLAZO_CIERRE: Duration = Duration::from_secs(2);

// ---------------------------------------------------------------------------
// Estado de la bandeja
// ---------------------------------------------------------------------------

/// Icono y descripción para una instantánea.
pub fn estado(inst: &Instantanea, idioma: Idioma) -> EstadoBandeja {
    EstadoBandeja {
        descripcion: descripcion(inst, idioma),
        icono: icono(inst),
    }
}

/// Manda lo que pide algo del usuario: decidir, un error y, si no, copiar.
fn icono(inst: &Instantanea) -> IconoBandeja {
    let hay = |f: fn(&InstantaneaTarea) -> bool| inst.tareas.iter().any(f);
    if decisiones::esperan_decisiones(inst) > 0 {
        IconoBandeja::EsperandoDecisiones
    } else if hay(con_error) {
        IconoBandeja::Error
    } else if hay(|t| !t.terminada()) {
        IconoBandeja::Copiando
    } else {
        IconoBandeja::Reposo
    }
}

fn con_error(t: &InstantaneaTarea) -> bool {
    match t.informe.as_deref() {
        None => t.estado == EstadoTarea::SinEspacio,
        Some(i) => match i.resultado {
            Resultado::Fallida => true,
            // Solo con saltados por conflicto no hay nada que haya ido mal.
            Resultado::CompletadaConErrores => t.errores_total > 0 || !i.errores.is_empty(),
            _ => false,
        },
    }
}

/// «Copyza · 42 %, quedan unos 3 min».
fn descripcion(inst: &Instantanea, idioma: Idioma) -> String {
    let es = idioma == Idioma::Es;
    let activas: Vec<&InstantaneaTarea> = inst.tareas.iter().filter(|t| !t.terminada()).collect();
    if activas.is_empty() {
        return "Copyza".to_owned();
    }
    let hechos: u64 = activas.iter().map(|t| t.barra.bytes_hechos).sum();
    let total: u64 = activas.iter().map(|t| t.barra.bytes_total).sum();
    let porcentaje = match activas.as_slice() {
        // La barra de una sola tarea también cuenta los ficheros vacíos.
        [t] => formato::porcentaje(u64::from(t.barra.permil), 1000, idioma),
        _ => formato::porcentaje(hechos, total, idioma),
    };
    let en = |e: EstadoTarea| activas.iter().filter(move |t| t.estado == e);
    let hay = |e: EstadoTarea| en(e).next().is_some();
    let conflictos = decisiones::esperan_decisiones(inst);
    let detalle = if conflictos > 0 {
        let n = formato::entero(conflictos, idioma);
        match (es, conflictos) {
            (true, 1) => "1 conflicto por decidir".to_owned(),
            (true, _) => format!("{n} conflictos por decidir"),
            (false, 1) => "1 conflict to decide".to_owned(),
            (false, _) => format!("{n} conflicts to decide"),
        }
    } else if hay(EstadoTarea::SinEspacio) {
        if es {
            "el destino está lleno"
        } else {
            "the destination is full"
        }
        .to_owned()
    } else if hay(EstadoTarea::EnCurso) {
        restante(en(EstadoTarea::EnCurso).copied(), idioma)
    } else if hay(EstadoTarea::Pausada) {
        if es { "en pausa" } else { "paused" }.to_owned()
    } else if hay(EstadoTarea::EnCola) {
        if es { "en cola" } else { "queued" }.to_owned()
    } else {
        String::new()
    };
    if detalle.is_empty() {
        format!("Copyza · {porcentaje}")
    } else {
        format!("Copyza · {porcentaje}, {detalle}")
    }
}

/// Lo que le queda a la que más le queda; nada si alguna aún no lo sabe.
fn restante<'a>(
    tareas: impl Iterator<Item = &'a InstantaneaTarea> + Clone,
    idioma: Idioma,
) -> String {
    if tareas.clone().any(|t| t.cifras.restante_s.is_none()) {
        return String::new();
    }
    let frase = tareas
        .max_by_key(|t| t.cifras.restante_s)
        .map(|t| t.cifras.restante.frase(idioma))
        .unwrap_or_default();
    let mut letras = frase.chars();
    match letras.next() {
        Some(p) => p.to_lowercase().chain(letras).collect(),
        None => String::new(),
    }
}

// ---------------------------------------------------------------------------
// Observador
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Avisada {
    esperando: bool,
    fin: bool,
}

/// Lleva cada instantánea al escritorio. No bloquea ni hace E/S: el escritorio
/// de verdad pasa lo lento a sus hilos.
pub struct Observador {
    escritorio: Arc<dyn Escritorio>,
    idioma: Idioma,
    notificar_fin: bool,
    ultimo: Option<EstadoBandeja>,
    vigilando: bool,
    avisadas: HashMap<IdTarea, Avisada>,
    en_marcha: usize,
    oculta_avisada: bool,
}

impl std::fmt::Debug for Observador {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Observador").finish_non_exhaustive()
    }
}

impl Observador {
    /// `al_terminar` es el ajuste: con [`AlTerminar::Nada`] no se notifica el
    /// fin (que una tarea espera decisiones se dice siempre).
    pub fn nuevo(escritorio: Arc<dyn Escritorio>, idioma: Idioma, al_terminar: AlTerminar) -> Self {
        Self {
            escritorio,
            idioma,
            notificar_fin: al_terminar != AlTerminar::Nada,
            ultimo: None,
            vigilando: false,
            avisadas: HashMap::new(),
            en_marcha: 0,
            oculta_avisada: false,
        }
    }

    /// Mira una instantánea nueva.
    pub fn observar(&mut self, inst: &Instantanea) {
        self.en_marcha = inst.tareas.iter().filter(|t| !t.terminada()).count();

        let nuevo = estado(inst, self.idioma);
        if self.ultimo.as_ref() != Some(&nuevo) {
            self.escritorio.bandeja(&nuevo);
            self.ultimo = Some(nuevo);
        }

        let hace_falta = vigilia::hace_falta(inst);
        if hace_falta != self.vigilando {
            self.vigilando = hace_falta;
            if hace_falta {
                let motivo = match self.idioma {
                    Idioma::Es => "Copiando ficheros",
                    Idioma::En => "Copying files",
                };
                if let Err(e) = self.escritorio.impedir_suspension(motivo) {
                    eprintln!("copyza-app: no se pudo impedir la suspensión: {e}");
                }
            } else {
                self.escritorio.permitir_suspension();
            }
        }

        self.avisadas.retain(|id, _| inst.tarea(*id).is_some());
        for t in &inst.tareas {
            let antes = self.avisadas.get(&t.id).copied().unwrap_or_default();
            let ahora = Avisada {
                esperando: !t.terminada() && t.estado == EstadoTarea::EsperandoDecisiones,
                fin: t.terminada(),
            };
            if ahora.esperando && !antes.esperando {
                self.escritorio
                    .notificar(&notificar::esperando(t, self.idioma));
            }
            if ahora.fin
                && !antes.fin
                // --- H: lo elegido en «Al terminar» para esta copia ---
                && crate::al_terminar::accion(t.id)
                    .map_or(self.notificar_fin, |a| a != AlTerminar::Nada)
                && let Some(n) = notificar::fin(t, self.idioma)
            {
                self.escritorio.notificar(&n);
            }
            self.avisadas.insert(t.id, ahora);
        }
    }

    /// Qué hacer cuando el usuario cierra la ventana.
    pub fn al_cerrar(&mut self) -> AlCerrar {
        if self.en_marcha == 0 {
            AlCerrar::Salir
        } else if self.escritorio.hay_bandeja() {
            if !self.oculta_avisada {
                self.oculta_avisada = true;
                self.escritorio.notificar(&notificar::oculta(self.idioma));
            }
            AlCerrar::Ocultar
        } else {
            AlCerrar::Minimizar
        }
    }

    /// Tareas sin terminar en la última instantánea.
    pub fn en_marcha(&self) -> usize {
        self.en_marcha
    }
}

/// Qué hace el botón de cerrar la ventana (§2.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlCerrar {
    /// Sin copias en marcha: terminar el proceso.
    Salir,
    /// Ocultarla; se vuelve a enseñar desde la bandeja.
    Ocultar,
    /// Sin bandeja no habría cómo volver: minimizarla.
    Minimizar,
}

// ---------------------------------------------------------------------------
// Conexión con la ventana (hilo de la interfaz)
// ---------------------------------------------------------------------------

struct Conexion {
    observador: Observador,
    app: App,
}

thread_local! {
    static CONEXION: RefCell<Option<Conexion>> = const { RefCell::new(None) };
    /// El icono de verdad: solo lo crea [`EscritorioReal::crear_bandeja`].
    static ICONO: RefCell<Option<Bandeja>> = const { RefCell::new(None) };
}

/// Conecta el observador de la ventana. Lo llama `App::conectar_escritorio`.
pub(crate) fn conectar(observador: Observador, app: App) {
    CONEXION.with_borrow_mut(|c| *c = Some(Conexion { observador, app }));
}

/// Suelta la aplicación y quita el icono (al salir del bucle de eventos).
pub fn desconectar() {
    let icono = ICONO.with_borrow_mut(Option::take);
    drop(icono);
    let conexion = CONEXION.with_borrow_mut(Option::take);
    drop(conexion);
}

/// Una instantánea nueva, ya aplicada a la ventana.
pub(crate) fn aplicar(ui: &VentanaPrincipal, inst: &Instantanea) {
    con_observador(|o| o.observar(inst));
    ICONO.with_borrow(|i| {
        if let Some(i) = i {
            menu(i, ui);
        }
    });
}

pub(crate) fn con_observador<R>(f: impl FnOnce(&mut Observador) -> R) -> Option<R> {
    CONEXION.with_borrow_mut(|c| c.as_mut().map(|c| f(&mut c.observador)))
}

/// La aplicación conectada, si la hay (fuera del préstamo: puede volver a
/// entrar aquí).
fn app() -> Option<App> {
    CONEXION.with_borrow(|c| c.as_ref().map(|c| c.app.clone()))
}

fn menu(icono: &Bandeja, ui: &VentanaPrincipal) {
    // Slint no avisa si el valor es el mismo: el menú no se rehace en cada tic.
    icono.set_hay_activas(ui.get_hay_activas());
    icono.set_todas_pausadas(ui.get_todas_pausadas());
}

/// Lo que manda otra instancia (desde su hilo): enseña la ventana y, si trae
/// orígenes y destino, copia. `false` si la aplicación se está cerrando.
pub fn recibir(pedido: crate::argumentos::Pedido) -> bool {
    slint::invoke_from_event_loop(move || {
        if let Some(a) = app() {
            a.atender(pedido);
        }
    })
    .is_ok()
}

// ---------------------------------------------------------------------------
// Escritorio real
// ---------------------------------------------------------------------------

/// El escritorio de verdad: notificaciones, vigilia y bandeja.
pub struct EscritorioReal {
    notificaciones: HiloPropio<()>,
    vigilia: Vigilia,
    /// Lo último que se pidió enseñar, para cuando se cree el icono.
    estado: Mutex<Option<EstadoBandeja>>,
    disponible: AtomicBool,
}

impl std::fmt::Debug for EscritorioReal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EscritorioReal").finish_non_exhaustive()
    }
}

impl EscritorioReal {
    /// No toca el sistema hasta que se use.
    pub fn nuevo(_permiso: &Permiso) -> Arc<Self> {
        Arc::new(Self {
            notificaciones: HiloPropio::nuevo("copyza-avisos"),
            vigilia: Vigilia::nueva(),
            estado: Mutex::default(),
            disponible: AtomicBool::new(false),
        })
    }

    /// Mira en otro hilo si el sistema tiene bandeja y, si la tiene, crea el
    /// icono en el de la interfaz. Hasta entonces, [`Escritorio::hay_bandeja`]
    /// dice que no.
    pub fn crear_bandeja(self: &Arc<Self>) {
        let este = Arc::clone(self);
        let hilo = std::thread::Builder::new()
            .name("copyza-bandeja".to_owned())
            .spawn(move || {
                if hay_bandeja_en_el_sistema() {
                    // Falla si el bucle ya terminó: no hay nada que enseñar.
                    let _ = slint::invoke_from_event_loop(move || este.poner_icono());
                }
            });
        if let Err(e) = hilo {
            eprintln!("copyza-app: sin bandeja: {e}");
        }
    }

    fn poner_icono(&self) {
        // Sin conexión, la ventana ya se cerró.
        let Some(app) = app() else { return };
        let b = match Bandeja::new() {
            Ok(b) => b,
            Err(e) => {
                eprintln!("copyza-app: sin bandeja: {e}");
                return;
            }
        };
        if !cfg!(target_os = "macos") {
            b.set_nombre("Copyza".into());
        }
        b.on_mostrar(|| {
            if let Some(a) = self::app() {
                a.mostrar();
            }
        });
        b.on_pausar_todas(|| {
            if let Some(ui) = self::app().and_then(|a| a.ventana()) {
                ui.invoke_pausar_todas();
            }
        });
        b.on_salir(|| {
            if let Some(a) = self::app() {
                a.salir();
            }
        });
        if let Some(ui) = app.ventana() {
            menu(&b, &ui);
        }
        let estado = self
            .estado
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        pintar(
            &b,
            &estado.unwrap_or(EstadoBandeja {
                descripcion: "Copyza".to_owned(),
                icono: IconoBandeja::Reposo,
            }),
        );
        ICONO.with_borrow_mut(|i| *i = Some(b));
        self.disponible.store(true, Ordering::SeqCst);
    }

    /// Al salir: suelta la vigilia y espera un momento a que salgan las
    /// últimas notificaciones.
    pub fn terminar(&self) {
        self.vigilia.terminar(PLAZO_CIERRE);
        self.notificaciones.terminar(PLAZO_CIERRE);
    }
}

fn pintar(b: &Bandeja, e: &EstadoBandeja) {
    b.set_descripcion(e.descripcion.as_str().into());
    // Cada imagen nueva es un cambio para Slint: solo si toca otra.
    thread_local!(static PUESTO: RefCell<Option<IconoBandeja>> = const { RefCell::new(None) });
    if PUESTO.replace(Some(e.icono)) != Some(e.icono) || b.get_icono().size().width == 0 {
        b.set_icono(dibujar(e.icono));
    }
}

/// En Windows y macOS siempre la hay. En Linux hace falta quien vigile los
/// iconos (`org.kde.StatusNotifierWatcher`) y quien los pinte: GNOME, sin una
/// extensión, no tiene ninguno de los dos.
#[cfg(not(target_os = "linux"))]
fn hay_bandeja_en_el_sistema() -> bool {
    true
}

#[cfg(target_os = "linux")]
fn hay_bandeja_en_el_sistema() -> bool {
    let hay = || -> zbus::Result<bool> {
        zbus::blocking::Proxy::new(
            &zbus::blocking::Connection::session()?,
            "org.kde.StatusNotifierWatcher",
            "/StatusNotifierWatcher",
            "org.kde.StatusNotifierWatcher",
        )?
        .get_property("IsStatusNotifierHostRegistered")
    };
    hay().unwrap_or(false)
}

impl Escritorio for EscritorioReal {
    fn notificar(&self, notificacion: &Notificacion) {
        let n = notificacion.clone();
        let r = self.notificaciones.encargar(move |()| {
            if let Err(e) = notificar::enviar(&n) {
                eprintln!("copyza-app: no se pudo notificar: {e}");
            }
        });
        if let Err(e) = r {
            eprintln!("copyza-app: no se pudo notificar: {e}");
        }
    }

    fn impedir_suspension(&self, motivo: &str) -> Result<(), ErrorEscritorio> {
        self.vigilia
            .tomar(motivo)
            .map_err(|e| ErrorEscritorio::NoDisponible(e.to_string()))
    }

    fn permitir_suspension(&self) {
        self.vigilia.soltar();
    }

    fn bandeja(&self, estado: &EstadoBandeja) {
        *self.estado.lock().unwrap_or_else(PoisonError::into_inner) = Some(estado.clone());
        if self.hay_bandeja() {
            let e = estado.clone();
            let _ = slint::invoke_from_event_loop(move || {
                ICONO.with_borrow(|i| {
                    if let Some(i) = i {
                        pintar(i, &e);
                    }
                });
            });
        }
    }

    fn hay_bandeja(&self) -> bool {
        self.disponible.load(Ordering::SeqCst)
    }

    // Las pone el paquete H, que envuelve este escritorio.
    fn expulsar(&self, _ruta: &Path) -> Result<(), ErrorEscritorio> {
        Err(no_disponible("expulsar"))
    }

    fn suspender(&self) -> Result<(), ErrorEscritorio> {
        Err(no_disponible("suspender"))
    }

    fn apagar(&self) -> Result<(), ErrorEscritorio> {
        Err(no_disponible("apagar"))
    }

    // --- F: diálogos (rfd) ---
    fn elegir(&self, _dialogo: Dialogo, respuesta: RespuestaDialogo) {
        respuesta(None);
    }
}

fn no_disponible(que: &str) -> ErrorEscritorio {
    ErrorEscritorio::NoDisponible(que.to_owned())
}

// ---------------------------------------------------------------------------
// Iconos
// ---------------------------------------------------------------------------

/// Lado del icono, en píxeles (el sistema lo reduce al suyo).
const LADO: u32 = 48;

/// Dibuja el icono: un disco de color con un signo blanco. Cambian los dos,
/// para que no dependa solo del color: flecha (en reposo o copiando),
/// exclamación (decidir) y aspa (error).
fn dibujar(icono: IconoBandeja) -> Image {
    Image::from_rgba8(pixeles(icono))
}

fn pixeles(icono: IconoBandeja) -> SharedPixelBuffer<Rgba8Pixel> {
    // Segmentos del signo, con el centro en (0, 0) y el radio del disco 1.
    let (color, trazos): ([u8; 3], &[[f32; 4]]) = match icono {
        IconoBandeja::Reposo => ([0x6b, 0x72, 0x80], &FLECHA),
        IconoBandeja::Copiando => ([0x1d, 0x4e, 0xd8], &FLECHA),
        IconoBandeja::EsperandoDecisiones => (
            [0xb4, 0x53, 0x09],
            &[[0.0, -0.55, 0.0, 0.12], [0.0, 0.5, 0.0, 0.5]],
        ),
        IconoBandeja::Error => (
            [0xb9, 0x1c, 0x1c],
            &[[-0.38, -0.38, 0.38, 0.38], [-0.38, 0.38, 0.38, -0.38]],
        ),
    };
    let mut b = SharedPixelBuffer::<Rgba8Pixel>::new(LADO, LADO);
    let radio = LADO as f32 / 2.0;
    // De distancia al borde (en píxeles) a cobertura: suaviza un píxel.
    let cobertura = |d: f32| (0.5 - d * radio).clamp(0.0, 1.0);
    for (i, p) in b.make_mut_slice().iter_mut().enumerate() {
        let i = i as u32;
        let x = ((i % LADO) as f32 + 0.5) / radio - 1.0;
        let y = ((i / LADO) as f32 + 0.5) / radio - 1.0;
        let disco = cobertura(x.hypot(y) - 1.0);
        let signo = trazos
            .iter()
            .map(|t| cobertura(distancia(x, y, *t) - 0.12))
            .fold(0.0, f32::max);
        let mezcla = |c: u8| (f32::from(c) + (255.0 - f32::from(c)) * signo) as u8;
        *p = Rgba8Pixel::new(
            mezcla(color[0]),
            mezcla(color[1]),
            mezcla(color[2]),
            (disco * 255.0) as u8,
        );
    }
    b
}

const FLECHA: [[f32; 4]; 3] = [
    [0.0, -0.52, 0.0, 0.5],
    [-0.4, 0.1, 0.0, 0.5],
    [0.4, 0.1, 0.0, 0.5],
];

/// Distancia de un punto a un segmento.
fn distancia(x: f32, y: f32, [x0, y0, x1, y1]: [f32; 4]) -> f32 {
    let (dx, dy) = (x1 - x0, y1 - y0);
    let largo = dx * dx + dy * dy;
    let t = if largo == 0.0 {
        0.0
    } else {
        (((x - x0) * dx + (y - y0) * dy) / largo).clamp(0.0, 1.0)
    };
    (x - x0 - t * dx).hypot(y - y0 - t * dy)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cada_icono_es_distinto_y_tiene_las_esquinas_transparentes() {
        let todos = [
            IconoBandeja::Reposo,
            IconoBandeja::Copiando,
            IconoBandeja::EsperandoDecisiones,
            IconoBandeja::Error,
        ]
        .map(pixeles);
        for (i, a) in todos.iter().enumerate() {
            let p = a.as_slice();
            assert_eq!(p.first().map(|p| p.a), Some(0));
            let centro = p.get((LADO * LADO / 2 + LADO / 2) as usize);
            assert_eq!(centro.map(|p| p.a), Some(255));
            for b in &todos[i + 1..] {
                assert_ne!(a.as_bytes(), b.as_bytes());
            }
        }
    }
}
