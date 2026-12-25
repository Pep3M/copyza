// SPDX-License-Identifier: GPL-3.0-or-later

//! Nueva copia (fase3 §7.F): orígenes soltados, pegados o elegidos con el
//! diálogo del sistema, destino, vista previa y atajos.
//!
//! - **Rutas**: [`rutas_de_texto`] convierte lo que llega del portapapeles
//!   (rutas sueltas, entre comillas o `text/uri-list` con `file://` y `%20`)
//!   en rutas, sin perder los bytes de un nombre que no es UTF-8; y
//!   [`peticion`] arma la [`Peticion`] con lo elegido. Ni una ni otra tocan
//!   el disco: si una ruta no existe, lo dice el motor al empezar.
//! - **Soltar ficheros**: el backend winit de Slint 1.19.1 no entrega a
//!   `DropArea` lo que se suelta desde el explorador (fase3 §6.3), así que
//!   [`receptor_soltar`] se engancha a los eventos de winit. En Wayland winit
//!   0.30 no lo implementa ([`soltar_admitido`]) y la zona para soltar lo dice
//!   y ofrece «Abrir…» y pegar.
//! - **Vista previa**: una tarea del motor con `simular` en un hilo propio
//!   (`copyza-vista-previa`), que vacía su canal y pliega los eventos en
//!   [`Recogida`]: el resumen `vista_previa` del motor y, como mucho,
//!   [`MAX_FILAS`] ficheros de cada lista. Nada se recalcula aquí: las cifras
//!   son las del motor. Al pulsar «Copiar» se lanza una tarea nueva desde
//!   cero, porque el disco puede haber cambiado entre medias (§3.3).
//! - **Diálogos**: [`ElegirRutas`], con el diálogo asíncrono de `rfd`
//!   ([`con_rfd`]) o con el [`Escritorio`] ([`con_escritorio`], el falso en
//!   los tests). Ninguno bloquea el hilo de la interfaz.
//!
//! Todo lo que toca Slint corre en el hilo de la interfaz y no hace E/S.

use std::cell::RefCell;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use copyza_core::{
    Accion, CuerpoEvento, Destino, ErrorCopia, Evento, Mando, Opciones, Operacion, Peticion,
    Resolucion, ResumenVistaPrevia,
};
use copyza_vista::{Idioma, formato, textos};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::app::{App, FabricaMotor};
use crate::escritorio::{Dialogo, Escritorio, RespuestaDialogo};
use crate::{FilaPreviaUi, NuevaUi, OrigenUi, VentanaPrincipal};

/// Filas que se guardan de cada lista de la vista previa (§3.3); los totales
/// salen del resumen del motor.
pub const MAX_FILAS: usize = 200;

/// Cada cuánto, como mucho, se dice en la interfaz cuántos ficheros lleva
/// revisados la vista previa.
const RITMO_PROGRESO: Duration = Duration::from_millis(200);

// ---------------------------------------------------------------------------
// Rutas
// ---------------------------------------------------------------------------

/// Valor de una cifra hexadecimal.
fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Deshace el `%XX` de una URI. Un `%` sin dos cifras detrás se deja tal
/// cual (hay gestores de ficheros que no escapan el `%`).
fn decodificar_por_ciento(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut v = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let (Some(a), Some(c)) = (
                b.get(i + 1).copied().and_then(hex),
                b.get(i + 2).copied().and_then(hex),
            )
        {
            v.push(a << 4 | c);
            i += 3;
        } else {
            v.push(b[i]);
            i += 1;
        }
    }
    v
}

/// Ruta nativa a partir de los bytes de una URI `file://`. En Unix los bytes
/// son el nombre tal cual (aunque no sea UTF-8); en Windows la URI va en
/// UTF-8 y una secuencia no válida descarta la línea.
#[cfg(unix)]
fn ruta_de_bytes(b: Vec<u8>) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    Some(PathBuf::from(OsString::from_vec(b)))
}

#[cfg(not(unix))]
fn ruta_de_bytes(b: Vec<u8>) -> Option<PathBuf> {
    String::from_utf8(b).ok().map(PathBuf::from)
}

/// El resto de una URI `file://` (el esquema, sin distinguir mayúsculas).
fn sin_esquema(linea: &str) -> Option<&str> {
    let esquema = linea.get(..7)?;
    if esquema.eq_ignore_ascii_case("file://") {
        linea.get(7..)
    } else {
        None
    }
}

/// Lo que va tras `file://` como ruta. `None` si no es de un fichero local
/// (o de un recurso compartido, en Windows).
fn ruta_de_uri(resto: &str) -> Option<PathBuf> {
    // `file:///ruta`, `file://localhost/ruta` o `file://servidor/recurso`.
    let i = resto.find('/')?;
    let (anfitrion, camino) = (&resto[..i], &resto[i..]);
    // Sin consulta ni fragmento (no tienen sentido en un fichero).
    let camino = camino.split(['?', '#']).next().unwrap_or(camino);
    let local = anfitrion.is_empty() || anfitrion.eq_ignore_ascii_case("localhost");
    if cfg!(windows) {
        let texto = String::from_utf8(decodificar_por_ciento(camino)).ok()?;
        if local {
            // `/C:/Users/ana` → `C:\Users\ana`.
            let sin_barra = texto.strip_prefix('/').unwrap_or(&texto);
            let b = sin_barra.as_bytes();
            if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
                return Some(PathBuf::from(sin_barra.replace('/', "\\")));
            }
            None
        } else {
            // Recurso compartido: `\\servidor\recurso\…`.
            Some(PathBuf::from(format!(
                "\\\\{anfitrion}{}",
                texto.replace('/', "\\")
            )))
        }
    } else if local {
        ruta_de_bytes(decodificar_por_ciento(camino))
    } else {
        None
    }
}

/// Quita un par de comillas que envuelvan la línea («Copiar como ruta» de
/// Windows pone dobles; algunos terminales, simples).
fn sin_comillas(s: &str) -> &str {
    for c in ['"', '\''] {
        if let Some(x) = s.strip_prefix(c).and_then(|x| x.strip_suffix(c)) {
            return x;
        }
    }
    s
}

/// Rutas de un texto pegado: una por línea, como ruta absoluta o como URI
/// `file://` (`text/uri-list`, con sus comentarios `#` y la línea `copy` o
/// `cut` de los gestores de GNOME). Las líneas que no son una ruta absoluta
/// se ignoran; las repetidas salen una vez. No mira el disco.
pub fn rutas_de_texto(texto: &str) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = Vec::new();
    for linea in texto.lines() {
        let l = sin_comillas(linea.trim());
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        let ruta = match sin_esquema(l) {
            Some(resto) => ruta_de_uri(resto),
            None => Some(PathBuf::from(l)),
        };
        if let Some(r) = ruta.filter(|r| r.is_absolute())
            && !v.contains(&r)
        {
            v.push(r);
        }
    }
    v
}

/// Lo que falta para poder empezar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Falta {
    /// No hay ningún origen.
    Origenes,
    /// No hay destino.
    Destino,
    /// El destino no es una ruta absoluta (escrito a mano).
    DestinoRelativo,
}

impl Falta {
    /// Texto para el aviso en línea.
    pub fn texto(self, idioma: Idioma) -> &'static str {
        match (self, idioma) {
            (Self::Origenes, Idioma::Es) => "Añade al menos un fichero o una carpeta.",
            (Self::Origenes, Idioma::En) => "Add at least one file or folder.",
            (Self::Destino, Idioma::Es) => "Elige la carpeta de destino.",
            (Self::Destino, Idioma::En) => "Choose the destination folder.",
            (Self::DestinoRelativo, Idioma::Es) => {
                "El destino tiene que ser una ruta completa (por ejemplo, /media/USB)."
            }
            (Self::DestinoRelativo, Idioma::En) => {
                "The destination must be a full path (for example, /media/USB)."
            }
        }
    }
}

/// La petición de copiar (o mover) `origenes` dentro de la carpeta
/// `destino` con `opciones`. Solo comprueba lo que se ve sin tocar el disco;
/// el resto (que existan, que el destino no esté dentro de un origen…) lo
/// comprueba el motor al empezar.
pub fn peticion(
    operacion: Operacion,
    origenes: &[PathBuf],
    destino: Option<&Path>,
    opciones: Opciones,
) -> Result<Peticion, Falta> {
    if origenes.is_empty() {
        return Err(Falta::Origenes);
    }
    let destino = destino
        .filter(|d| !d.as_os_str().is_empty())
        .ok_or(Falta::Destino)?;
    if !destino.is_absolute() {
        return Err(Falta::DestinoRelativo);
    }
    let mut sin_repetir: Vec<PathBuf> = Vec::with_capacity(origenes.len());
    for o in origenes {
        if !sin_repetir.contains(o) {
            sin_repetir.push(o.clone());
        }
    }
    Ok(Peticion {
        operacion,
        origenes: sin_repetir,
        destino: Destino::Carpeta(destino.to_path_buf()),
        opciones,
    })
}

/// `true` si se pueden soltar ficheros sobre la ventana: winit 0.30 no lo
/// implementa en Wayland, y en Linux y BSD usa Wayland si hay
/// `WAYLAND_DISPLAY` (o `WAYLAND_SOCKET`) salvo que `WINIT_UNIX_BACKEND`
/// pida X11. `var` lee una variable de entorno (inyectable en los tests).
pub fn soltar_admitido(var: &dyn Fn(&str) -> Option<OsString>) -> bool {
    if cfg!(any(windows, target_os = "macos")) {
        return true;
    }
    match var("WINIT_UNIX_BACKEND") {
        Some(b) if b == "x11" => return true,
        Some(b) if b == "wayland" => return false,
        _ => {}
    }
    var("WAYLAND_DISPLAY").is_none() && var("WAYLAND_SOCKET").is_none()
}

// ---------------------------------------------------------------------------
// Vista previa: lo que se recoge de los eventos
// ---------------------------------------------------------------------------

/// Un fichero de una lista de la vista previa.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilaPrevia {
    /// Nombre del fichero.
    pub nombre: String,
    /// Tamaño y carpeta, o el motivo.
    pub detalle: String,
    /// Ruta entera (para el lector de pantalla).
    pub ruta: String,
}

/// Lo que se recoge de los eventos de una vista previa.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Recogida {
    /// Ficheros que se copiarían (los primeros [`MAX_FILAS`]).
    pub copia: Vec<FilaPrevia>,
    /// Ficheros que se saltarían.
    pub salta: Vec<FilaPrevia>,
    /// Ficheros que fallarían.
    pub falla: Vec<FilaPrevia>,
    /// Ficheros revisados (eventos `plan` de ficheros y errores).
    pub revisados: u64,
    /// El resumen del motor (llega justo antes de `fin`).
    pub resumen: Option<ResumenVistaPrevia>,
    /// La tarea terminó (evento `fin`).
    pub terminada: bool,
}

fn nombre_de(p: &Path) -> String {
    p.file_name().map_or_else(
        || p.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

fn carpeta_de(p: &Path) -> String {
    p.parent()
        .map(|c| c.display().to_string())
        .unwrap_or_default()
}

fn anotar(lista: &mut Vec<FilaPrevia>, f: FilaPrevia) {
    if lista.len() < MAX_FILAS {
        lista.push(f);
    }
}

impl Recogida {
    /// Pliega un evento de la tarea de vista previa.
    pub fn plegar(&mut self, evento: &Evento, idioma: Idioma) {
        match &evento.cuerpo {
            CuerpoEvento::Plan {
                ruta,
                destino,
                accion,
                tamano,
            } => {
                let detalle_motivo =
                    |motivo: &str| format!("{motivo} · {}", carpeta_de(destino.ruta()));
                let (lista, detalle) = match accion {
                    Accion::Clonar
                    | Accion::EnNucleo
                    | Accion::Flujo
                    | Accion::Renombrar
                    | Accion::CrearEnlace => (
                        &mut self.copia,
                        format!(
                            "{} · {}",
                            formato::bytes(*tamano, idioma),
                            carpeta_de(destino.ruta())
                        ),
                    ),
                    Accion::SaltarIdentico => (
                        &mut self.salta,
                        detalle_motivo(match idioma {
                            Idioma::Es => "Idéntico en el destino",
                            Idioma::En => "Identical on the destination",
                        }),
                    ),
                    Accion::SaltarExistente => (
                        &mut self.salta,
                        detalle_motivo(match idioma {
                            Idioma::Es => "Ya existe y es distinto",
                            Idioma::En => "Already exists and differs",
                        }),
                    ),
                    Accion::SaltarEspecial => (
                        &mut self.salta,
                        detalle_motivo(match idioma {
                            Idioma::Es => "No es un fichero normal",
                            Idioma::En => "Not a regular file",
                        }),
                    ),
                    // Carpetas y comparaciones no son ficheros de la lista.
                    _ => return,
                };
                self.revisados += 1;
                anotar(
                    lista,
                    FilaPrevia {
                        nombre: nombre_de(ruta.ruta()),
                        detalle,
                        ruta: ruta.ruta().display().to_string(),
                    },
                );
            }
            CuerpoEvento::Error { error } => {
                self.revisados += 1;
                anotar(&mut self.falla, fila_error(error, idioma));
            }
            CuerpoEvento::VistaPrevia(r) => self.resumen = Some(*r),
            CuerpoEvento::Fin(_) => self.terminada = true,
            _ => {}
        }
    }
}

fn fila_error(e: &ErrorCopia, idioma: Idioma) -> FilaPrevia {
    FilaPrevia {
        nombre: nombre_de(e.ruta.ruta()),
        detalle: format!(
            "{} · {}",
            textos::tipo_error(e.tipo, idioma),
            textos::sugerencia(e.sugerencia.codigo, idioma)
        ),
        ruta: e.ruta.ruta().display().to_string(),
    }
}

/// Cuántos ficheros hay en cada lista según el resumen del motor: se
/// copian, se saltan y fallan.
pub fn totales(r: &ResumenVistaPrevia) -> (u64, u64, u64) {
    let copia = r.copiar.total().ficheros + r.copiar.enlaces;
    let c = &r.conflictos;
    let salta = r.identicos.ficheros + c.saltar.ficheros + c.preguntar.ficheros + r.especiales;
    (copia, salta, r.problemas.total)
}

/// El resumen en frases (las de copyza-vista) y, si hay conflictos que se
/// preguntarían, qué pasará con ellos.
pub fn frases(r: &ResumenVistaPrevia, idioma: Idioma) -> Vec<String> {
    let mut v = textos::vista_previa(r, idioma);
    let c = &r.conflictos;
    let extra = match (c.politica, idioma) {
        _ if c.total().ficheros == 0 => None,
        (Resolucion::Preguntar, Idioma::Es) => {
            Some("Se te preguntará qué hacer con ellos; lo demás se copia sin esperar.")
        }
        (Resolucion::Preguntar, Idioma::En) => {
            Some("You will be asked what to do with them; the rest is copied without waiting.")
        }
        (Resolucion::Saltar, Idioma::Es) => Some("Se dejan como están."),
        (Resolucion::Saltar, Idioma::En) => Some("They are left as they are."),
        (Resolucion::Reemplazar, Idioma::Es) => Some("Se reemplazan."),
        (Resolucion::Reemplazar, Idioma::En) => Some("They are replaced."),
        (Resolucion::ConservarAmbos, Idioma::Es) => Some("Se copian con otro nombre."),
        (Resolucion::ConservarAmbos, Idioma::En) => Some("They are copied under another name."),
        (Resolucion::ReemplazarSiMasNuevo, Idioma::Es) => {
            Some("Se reemplazan los que sean más antiguos que el origen.")
        }
        (Resolucion::ReemplazarSiMasNuevo, Idioma::En) => {
            Some("Those older than the source are replaced.")
        }
    };
    if let Some(e) = extra {
        // Justo detrás de «N ficheros ya existen y son distintos».
        let i = v
            .iter()
            .position(|l| l.contains("distint") || l.contains("different"))
            .map_or(v.len(), |i| i + 1);
        v.insert(i, e.to_owned());
    }
    if r.identicos.ficheros > 0 && !r.identicos.confirmados {
        v.push(
            match idioma {
                Idioma::Es => {
                    "Para asegurarte de que son idénticos, marca «Comparar el contenido»."
                }
                Idioma::En => "To make sure they are identical, tick “Compare the contents”.",
            }
            .to_owned(),
        );
    }
    v
}

// ---------------------------------------------------------------------------
// Diálogos
// ---------------------------------------------------------------------------

/// Pide rutas al usuario sin bloquear y llama a la respuesta al cerrarse el
/// diálogo (en este hilo o en otro).
pub type ElegirRutas = Arc<dyn Fn(Dialogo, RespuestaDialogo) + Send + Sync>;

/// Elegir con [`Escritorio::elegir`] (el falso, en los tests).
pub fn con_escritorio(escritorio: Arc<dyn Escritorio>) -> ElegirRutas {
    Arc::new(move |d, r| escritorio.elegir(d, r))
}

/// Elegir con el diálogo asíncrono de `rfd` (portal de XDG en Linux), en el
/// bucle de eventos de Slint: hay que llamarlo desde el hilo de la interfaz.
/// Si no se puede abrir, responde «cancelado».
pub fn con_rfd() -> ElegirRutas {
    Arc::new(|dialogo: Dialogo, respuesta: RespuestaDialogo| {
        let respuesta = Rc::new(std::cell::Cell::new(Some(respuesta)));
        let r = respuesta.clone();
        let lanzado = slint::spawn_local(async move {
            let base = rfd::AsyncFileDialog::new().set_title("Copyza");
            let rutas = match dialogo {
                Dialogo::Ficheros => base
                    .pick_files()
                    .await
                    .map(|v| v.iter().map(|h| h.path().to_path_buf()).collect()),
                Dialogo::Carpetas => base
                    .pick_folders()
                    .await
                    .map(|v| v.iter().map(|h| h.path().to_path_buf()).collect()),
                Dialogo::Destino => base
                    .pick_folder()
                    .await
                    .map(|h| vec![h.path().to_path_buf()]),
            };
            if let Some(f) = r.take() {
                f(rutas);
            }
        });
        if lanzado.is_err()
            && let Some(f) = respuesta.take()
        {
            f(None);
        }
    })
}

/// Ejecuta `f` con la ventana en el hilo de la interfaz: ya, si se está en
/// él; si no, en la siguiente vuelta del bucle.
fn en_la_interfaz(
    ui: &slint::Weak<VentanaPrincipal>,
    f: impl FnOnce(VentanaPrincipal) + Send + 'static,
) {
    match ui.upgrade() {
        Some(v) => f(v),
        None => {
            // Desde otro hilo (o con la ventana ya cerrada, y entonces no
            // hay nada que hacer).
            let _ = ui.upgrade_in_event_loop(f);
        }
    }
}

// ---------------------------------------------------------------------------
// Estado de la nueva copia y conexión con la ventana
// ---------------------------------------------------------------------------

/// Cómo se para una vista previa desde fuera de su hilo.
#[derive(Default)]
struct Control {
    /// Pedida la cancelación (antes o después de tener mando).
    cancelada: AtomicBool,
    /// El mando de la tarea, en cuanto `Motor::iniciar` vuelve.
    mando: Mutex<Option<Mando>>,
}

impl Control {
    fn cancelar(&self) {
        self.cancelada.store(true, Ordering::SeqCst);
        if let Some(m) = self
            .mando
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            // Falla si ya terminó: no hay nada que cancelar.
            let _ = m.cancelar();
        }
    }
}

/// La vista previa en marcha.
struct EnMarcha {
    generacion: u64,
    control: Arc<Control>,
    hilo: Option<JoinHandle<()>>,
}

impl EnMarcha {
    /// Cancela la tarea. Con `esperar`, espera además a su hilo: solo al
    /// cerrar la aplicación, porque `Motor::iniciar` puede tardar (un disco de
    /// red) y el hilo de la interfaz no espera a nadie. Sin esperar, el hilo
    /// termina solo y lo que mande se descarta por su generación.
    fn parar(mut self, esperar: bool) {
        self.control.cancelar();
        if let Some(h) = self.hilo.take()
            && esperar
        {
            let _ = h.join();
        }
    }
}

/// Lo que se va eligiendo (en el hilo de la interfaz).
struct Nueva {
    ui: slint::Weak<VentanaPrincipal>,
    app: App,
    elegir: ElegirRutas,
    idioma: Idioma,
    origenes: RefCell<Vec<PathBuf>>,
    destino: RefCell<Option<PathBuf>>,
    previa: RefCell<Option<EnMarcha>>,
    generacion: std::cell::Cell<u64>,
    /// Último resumen recibido (para los tests y el informe).
    resumen: RefCell<Option<ResumenVistaPrevia>>,
}

thread_local! {
    static NUEVA: RefCell<std::rc::Weak<Nueva>> = const { RefCell::new(std::rc::Weak::new()) };
}

fn actual() -> Option<Rc<Nueva>> {
    NUEVA.with(|n| n.borrow().upgrade())
}

/// Conecta el panel «Nueva copia» de la ventana. Llamar una vez, desde el
/// hilo de la interfaz.
pub fn conectar(ui: &VentanaPrincipal, app: App, elegir: ElegirRutas) {
    let idioma = app.idioma();
    let nueva = Rc::new(Nueva {
        ui: ui.as_weak(),
        app,
        elegir,
        idioma,
        origenes: RefCell::default(),
        destino: RefCell::default(),
        previa: RefCell::default(),
        generacion: std::cell::Cell::new(0),
        resumen: RefCell::default(),
    });
    NUEVA.with(|n| *n.borrow_mut() = Rc::downgrade(&nueva));
    let g = ui.global::<NuevaUi<'_>>();
    g.set_soltar_disponible(soltar_admitido(&|k| std::env::var_os(k)));
    g.set_origenes(ModelRc::new(VecModel::<OrigenUi>::default()));

    let n = nueva.clone();
    g.on_abrir(move |mover, dialogo| {
        n.abrir(mover);
        if let Some(d) = dialogo_de(dialogo) {
            n.elegir_origenes(d);
        }
    });
    let n = nueva.clone();
    g.on_cerrar(move || n.cerrar());
    let n = nueva.clone();
    g.on_anadir(move |dialogo| {
        if let Some(d) = dialogo_de(dialogo) {
            n.elegir_origenes(d);
        }
    });
    let n = nueva.clone();
    g.on_elegir_destino(move || n.elegir_destino());
    let n = nueva.clone();
    g.on_quitar(move |i| n.quitar(i));
    let n = nueva.clone();
    g.on_pegar(move |texto| n.pegar(&texto));
    let n = nueva.clone();
    g.on_destino_editado(move |texto| {
        let t = texto.trim();
        *n.destino.borrow_mut() = (!t.is_empty()).then(|| PathBuf::from(t));
        n.avisar("");
    });
    let n = nueva.clone();
    g.on_vista_previa(move || n.vista_previa());
    let n = nueva.clone();
    g.on_cancelar_previa(move || n.parar_previa(true, false));
    let n = nueva.clone();
    g.on_volver(move || n.parar_previa(true, false));
    let n = nueva;
    g.on_copiar(move || n.copiar());
}

/// 0 ficheros, 1 carpetas; cualquier otro valor, ningún diálogo.
fn dialogo_de(codigo: i32) -> Option<Dialogo> {
    match codigo {
        0 => Some(Dialogo::Ficheros),
        1 => Some(Dialogo::Carpetas),
        _ => None,
    }
}

/// Rutas soltadas sobre la ventana (o recibidas de otra forma): se añaden a
/// los orígenes de la nueva copia y se abre el panel.
pub fn soltar(rutas: Vec<PathBuf>) {
    if let Some(n) = actual() {
        n.abrir_si_cerrado();
        n.anadir(rutas);
    }
}

// --- Fase 4: menús de los exploradores (fase4 §6) ---
/// «Copiar con Copyza…» y «Mover con Copyza…»: abre «Nueva copia» en el modo
/// pedido y añade los orígenes. Varios procesos lanzados a la vez por el
/// Explorador (uno por fichero) se van sumando a la misma.
pub fn nueva_con(rutas: Vec<PathBuf>, mover: bool) {
    if let Some(n) = actual() {
        n.abrir(mover);
        n.anadir(rutas);
    }
}

/// «Copiar aquí con Copyza…» (o «Pegar» sin ficheros en el portapapeles):
/// abre «Nueva copia» con el destino puesto; faltan los orígenes.
pub fn nueva_hacia(destino: Option<PathBuf>, mover: bool) {
    let Some(n) = actual() else { return };
    n.abrir(mover);
    if let Some(d) = destino {
        n.con_global(|g| g.set_destino(d.display().to_string().into()));
        *n.destino.borrow_mut() = Some(d);
        n.parar_previa(true, false);
    }
}
// --- fin Fase 4 ---

/// Último resumen de vista previa que llegó a la ventana de este hilo.
pub fn ultimo_resumen() -> Option<ResumenVistaPrevia> {
    actual().and_then(|n| *n.resumen.borrow())
}

/// Para la vista previa en marcha y espera a su hilo (al cerrar la
/// aplicación).
pub fn cerrar() {
    if let Some(n) = actual() {
        n.parar_previa(false, true);
    }
}

/// Filtro de eventos de winit para soltar ficheros: lo instala
/// [`crate::ejecutar`] en la ventana real. Junta los `DroppedFile` de un
/// mismo gesto (llegan uno por fichero) y los entrega en la siguiente vuelta
/// del bucle.
pub fn receptor_soltar(
    ui: &VentanaPrincipal,
) -> impl FnMut(&slint::winit_030::winit::event::WindowEvent) + 'static {
    use slint::winit_030::winit::event::WindowEvent;
    let debil = ui.as_weak();
    let lote: Rc<RefCell<Vec<PathBuf>>> = Rc::default();
    move |evento| match evento {
        WindowEvent::HoveredFile(_) => {
            if let Some(ui) = debil.upgrade() {
                ui.global::<NuevaUi<'_>>().set_arrastrando(true);
            }
        }
        WindowEvent::HoveredFileCancelled => {
            if let Some(ui) = debil.upgrade() {
                ui.global::<NuevaUi<'_>>().set_arrastrando(false);
            }
        }
        WindowEvent::DroppedFile(ruta) => {
            let primero = lote.borrow().is_empty();
            lote.borrow_mut().push(ruta.clone());
            if primero {
                let lote = lote.clone();
                let debil = debil.clone();
                slint::Timer::single_shot(Duration::ZERO, move || {
                    if let Some(ui) = debil.upgrade() {
                        ui.global::<NuevaUi<'_>>().set_arrastrando(false);
                    }
                    soltar(std::mem::take(&mut *lote.borrow_mut()));
                });
            }
        }
        _ => {}
    }
}

impl Nueva {
    fn con_global(&self, f: impl FnOnce(&NuevaUi<'_>)) {
        if let Some(ui) = self.ui.upgrade() {
            f(&ui.global::<NuevaUi<'_>>());
        }
    }

    fn avisar(&self, texto: &str) {
        let texto = SharedString::from(texto);
        self.con_global(|g| g.set_aviso(texto));
    }

    fn abrir(&self, mover: bool) {
        // --- J: perfil por defecto y destinos al abrir ---
        let estaba = self
            .ui
            .upgrade()
            .is_some_and(|u| u.global::<NuevaUi<'_>>().get_abierta());
        self.con_global(|g| {
            g.set_mover(mover);
            g.set_abierta(true);
        });
        if !estaba {
            crate::ajustes::al_abrir_nueva();
            // --- Fase 5: qué equipos emparejados están en línea ---
            crate::equipos::actualizar();
        }
    }

    fn abrir_si_cerrado(&self) {
        let mut abierta = false;
        self.con_global(|g| {
            if !g.get_abierta() {
                g.set_mover(false);
                g.set_abierta(true);
                abierta = true;
            }
        });
        // --- J: perfil por defecto y destinos al abrir ---
        if abierta {
            crate::ajustes::al_abrir_nueva();
            // --- Fase 5: qué equipos emparejados están en línea ---
            crate::equipos::actualizar();
        }
    }

    /// Cierra el panel y olvida lo elegido.
    fn cerrar(&self) {
        self.parar_previa(false, false);
        self.origenes.borrow_mut().clear();
        *self.destino.borrow_mut() = None;
        self.con_global(|g| {
            g.set_abierta(false);
            g.set_estado_previa(0);
            g.set_destino(SharedString::new());
            g.set_aviso(SharedString::new());
            g.set_comparar(false);
        });
        self.refrescar_origenes();
    }

    fn refrescar_origenes(&self) {
        let filas: Vec<OrigenUi> = self
            .origenes
            .borrow()
            .iter()
            .map(|p| OrigenUi {
                nombre: nombre_de(p).into(),
                ruta: p.display().to_string().into(),
            })
            .collect();
        self.con_global(|g| g.set_origenes(ModelRc::new(VecModel::from(filas))));
    }

    fn anadir(&self, rutas: Vec<PathBuf>) {
        if rutas.is_empty() {
            return;
        }
        {
            let mut o = self.origenes.borrow_mut();
            for r in rutas {
                if !o.contains(&r) {
                    o.push(r);
                }
            }
        }
        // Lo elegido ya no es lo de la vista previa que hubiera.
        self.parar_previa(true, false);
        self.avisar("");
        self.refrescar_origenes();
    }

    fn quitar(&self, i: i32) {
        let Ok(i) = usize::try_from(i) else { return };
        {
            let mut o = self.origenes.borrow_mut();
            if i >= o.len() {
                return;
            }
            o.remove(i);
        }
        self.parar_previa(true, false);
        self.refrescar_origenes();
    }

    fn pegar(&self, texto: &str) {
        let rutas = rutas_de_texto(texto);
        self.abrir_si_cerrado();
        if rutas.is_empty() {
            self.avisar(match self.idioma {
                Idioma::Es => "Lo que hay en el portapapeles no son rutas de ficheros.",
                Idioma::En => "The clipboard does not hold file paths.",
            });
            return;
        }
        self.anadir(rutas);
    }

    fn elegir_origenes(&self, dialogo: Dialogo) {
        let ui = self.ui.clone();
        (self.elegir)(
            dialogo,
            Box::new(move |rutas| {
                let Some(rutas) = rutas else { return }; // cancelado
                en_la_interfaz(&ui, move |_| soltar(rutas));
            }),
        );
    }

    fn elegir_destino(&self) {
        let ui = self.ui.clone();
        (self.elegir)(
            Dialogo::Destino,
            Box::new(move |rutas| {
                let Some(d) = rutas.and_then(|r| r.into_iter().next()) else {
                    return;
                };
                en_la_interfaz(&ui, move |_| {
                    if let Some(n) = actual() {
                        n.con_global(|g| g.set_destino(d.display().to_string().into()));
                        *n.destino.borrow_mut() = Some(d);
                        n.parar_previa(true, false);
                        n.avisar("");
                    }
                });
            }),
        );
    }

    fn operacion(&self) -> Operacion {
        let mover = self
            .ui
            .upgrade()
            .is_some_and(|u| u.global::<NuevaUi<'_>>().get_mover());
        if mover {
            Operacion::Mover
        } else {
            Operacion::Copiar
        }
    }

    fn peticion(&self, opciones: Opciones) -> Option<Peticion> {
        match peticion(
            self.operacion(),
            &self.origenes.borrow(),
            self.destino.borrow().as_deref(),
            opciones,
        ) {
            Ok(p) => Some(p),
            Err(f) => {
                self.avisar(f.texto(self.idioma));
                None
            }
        }
    }

    /// Para la vista previa en marcha. Con `volver`, el panel vuelve a la
    /// nueva copia.
    fn parar_previa(&self, volver: bool, esperar: bool) {
        let previa = self.previa.borrow_mut().take();
        if let Some(e) = previa {
            e.parar(esperar);
        }
        *self.resumen.borrow_mut() = None;
        if volver {
            self.con_global(|g| g.set_estado_previa(0));
        }
    }

    fn copiar(&self) {
        // --- Fase 5: a un equipo emparejado, con `copyza cp` aparte ---
        let a_equipo = self
            .destino
            .borrow()
            .as_ref()
            .and_then(|d| d.to_str().map(str::to_owned))
            .filter(|d| crate::equipos::es_de_equipo(d));
        if let Some(d) = a_equipo {
            self.copiar_a_equipo(&d);
            return;
        }
        let Some(p) = self.peticion(self.app.opciones_nueva()) else {
            return;
        };
        // Desde cero: lo que dijo la vista previa puede haber cambiado
        // (§3.3), y manda lo que encuentre el motor ahora.
        // --- J: con el «al terminar» del perfil elegido ---
        crate::ajustes::iniciar(&self.app, p, crate::ajustes::Cual::Elegido);
        self.cerrar();
    }

    /// Copia a `copyza://equipo/…`: lo hace `copyza cp` en otro proceso y el
    /// resultado sale en el aviso del panel (sin tarjeta en la cola).
    fn copiar_a_equipo(&self, destino: &str) {
        let es = matches!(self.idioma, Idioma::Es);
        let mover = self
            .ui
            .upgrade()
            .is_some_and(|u| u.global::<NuevaUi<'_>>().get_mover());
        if mover {
            self.avisar(if es {
                "Mover a otro equipo aún no está disponible: cópialo y borra después."
            } else {
                "Moving to another computer is not available yet: copy it and delete afterwards."
            });
            return;
        }
        let origenes = self.origenes.borrow().clone();
        if origenes.is_empty() {
            self.avisar(if es {
                "Falta qué copiar."
            } else {
                "Nothing to copy yet."
            });
            return;
        }
        let lanzada = crate::equipos::copiar(&origenes, destino, move |r| {
            let Some(n) = actual() else { return };
            let t = match (r, es) {
                (Ok(resumen), true) => format!("Copiado: {resumen}"),
                (Ok(resumen), false) => format!("Copied: {resumen}"),
                (Err(e), true) => format!("La copia al equipo falló: {e}"),
                (Err(e), false) => format!("The copy to the computer failed: {e}"),
            };
            n.avisar(&t);
        });
        self.avisar(&match (lanzada, es) {
            (true, true) => format!("Copiando a {destino}… El resultado saldrá aquí."),
            (true, false) => format!("Copying to {destino}… The result will show here."),
            (false, true) => "Falta el programa copyza junto a la aplicación.".to_owned(),
            (false, false) => "The copyza program is missing next to the application.".to_owned(),
        });
    }

    fn vista_previa(&self) {
        let comparar = self
            .ui
            .upgrade()
            .is_some_and(|u| u.global::<NuevaUi<'_>>().get_comparar());
        let mut opciones = self.app.opciones_nueva();
        opciones.simular = true;
        opciones.comparar_en_vista_previa = comparar;
        let Some(p) = self.peticion(opciones) else {
            return;
        };
        self.parar_previa(false, false);
        let generacion = self.generacion.get() + 1;
        self.generacion.set(generacion);
        let idioma = self.idioma;
        let calculando = match idioma {
            Idioma::Es => "Revisando lo que se copiaría…",
            Idioma::En => "Checking what would be copied…",
        };
        self.con_global(|g| {
            g.set_estado_previa(1);
            g.set_progreso_previa(calculando.into());
            g.set_lista_previa(0);
        });
        let control: Arc<Control> = Arc::default();
        let hilo = lanzar_previa(
            self.app.fabrica_motor(),
            p,
            idioma,
            generacion,
            control.clone(),
            self.ui.clone(),
        );
        *self.previa.borrow_mut() = Some(EnMarcha {
            generacion,
            control,
            hilo,
        });
    }

    /// Lo que manda el hilo de la vista previa (en el hilo de la interfaz).
    fn recibir(&self, generacion: u64, mensaje: Mensaje) {
        let vigente = self
            .previa
            .borrow()
            .as_ref()
            .is_some_and(|e| e.generacion == generacion);
        if !vigente {
            return;
        }
        let idioma = self.idioma;
        match mensaje {
            Mensaje::Progreso(n) => {
                let t = match idioma {
                    Idioma::Es => format!("Revisados {} ficheros…", formato::entero(n, idioma)),
                    Idioma::En => format!("{} files checked…", formato::entero(n, idioma)),
                };
                self.con_global(|g| g.set_progreso_previa(t.into()));
            }
            Mensaje::Error(texto) => {
                let previa = self.previa.borrow_mut().take();
                if let Some(e) = previa {
                    e.parar(false);
                }
                self.con_global(|g| {
                    g.set_estado_previa(3);
                    g.set_progreso_previa(texto.into());
                });
            }
            Mensaje::Hecha(r) => {
                let previa = self.previa.borrow_mut().take();
                if let Some(e) = previa {
                    e.parar(false);
                }
                self.mostrar(&r);
            }
        }
    }

    fn mostrar(&self, r: &Recogida) {
        let idioma = self.idioma;
        let Some(resumen) = r.resumen else {
            // Sin resumen: la tarea se canceló o falló entera.
            self.con_global(|g| {
                g.set_estado_previa(3);
                g.set_progreso_previa(
                    match idioma {
                        Idioma::Es => "La vista previa no se pudo terminar.",
                        Idioma::En => "The preview could not be finished.",
                    }
                    .into(),
                );
            });
            return;
        };
        *self.resumen.borrow_mut() = Some(resumen);
        let (copia, salta, falla) = totales(&resumen);
        let filas = |v: &[FilaPrevia]| -> ModelRc<FilaPreviaUi> {
            ModelRc::new(VecModel::from(
                v.iter()
                    .map(|f| FilaPreviaUi {
                        nombre: f.nombre.clone().into(),
                        detalle: f.detalle.clone().into(),
                        ruta: f.ruta.clone().into(),
                    })
                    .collect::<Vec<_>>(),
            ))
        };
        let pestana = |es: &str, en: &str, n: u64| -> SharedString {
            let n = formato::entero(n, idioma);
            match idioma {
                Idioma::Es => format!("{es} ({n})"),
                Idioma::En => format!("{en} ({n})"),
            }
            .into()
        };
        let mas = |total: u64, en_lista: usize| -> SharedString {
            if total > en_lista as u64 {
                match idioma {
                    Idioma::Es => format!(
                        "Se muestran los {} primeros de {}.",
                        formato::entero(en_lista as u64, idioma),
                        formato::entero(total, idioma)
                    ),
                    Idioma::En => format!(
                        "Showing the first {} of {}.",
                        formato::entero(en_lista as u64, idioma),
                        formato::entero(total, idioma)
                    ),
                }
                .into()
            } else {
                SharedString::new()
            }
        };
        let resumen_ui: Vec<SharedString> = frases(&resumen, idioma)
            .into_iter()
            .map(Into::into)
            .collect();
        self.con_global(|g| {
            g.set_resumen_previa(ModelRc::new(VecModel::from(resumen_ui)));
            g.set_no_cabe(!resumen.espacio.cabe);
            g.set_filas_copia(filas(&r.copia));
            g.set_filas_salta(filas(&r.salta));
            g.set_filas_falla(filas(&r.falla));
            g.set_pestana_copia(pestana("Se copia", "Copied", copia));
            g.set_pestana_salta(pestana("Se salta", "Skipped", salta));
            g.set_pestana_falla(pestana("Falla", "Fails", falla));
            g.set_mas_copia(mas(copia, r.copia.len()));
            g.set_mas_salta(mas(salta, r.salta.len()));
            g.set_mas_falla(mas(falla, r.falla.len()));
            g.set_estado_previa(2);
        });
    }
}

/// Lo que el hilo de la vista previa manda a la interfaz.
enum Mensaje {
    Progreso(u64),
    Error(String),
    Hecha(Box<Recogida>),
}

fn enviar(ui: &slint::Weak<VentanaPrincipal>, generacion: u64, m: Mensaje) {
    let _ = ui.upgrade_in_event_loop(move |_| {
        if let Some(n) = actual() {
            n.recibir(generacion, m);
        }
    });
}

/// Lanza la tarea de vista previa en su hilo: `Motor::iniciar` valida y lee
/// el disco, así que nada de esto pasa en el hilo de la interfaz.
fn lanzar_previa(
    motor: FabricaMotor,
    p: Peticion,
    idioma: Idioma,
    generacion: u64,
    control: Arc<Control>,
    ui: slint::Weak<VentanaPrincipal>,
) -> Option<JoinHandle<()>> {
    let ui_hilo = ui.clone();
    let lanzado = std::thread::Builder::new()
        .name("copyza-vista-previa".to_owned())
        .spawn(move || {
            let ui = ui_hilo;
            let tarea = match motor().iniciar(p) {
                Ok(t) => t,
                Err(e) => {
                    let texto = match idioma {
                        Idioma::Es => format!("No se pudo hacer la vista previa: {e}"),
                        Idioma::En => format!("The preview could not be made: {e}"),
                    };
                    enviar(&ui, generacion, Mensaje::Error(texto));
                    return;
                }
            };
            *control.mando.lock().unwrap_or_else(PoisonError::into_inner) = Some(tarea.mando());
            // Cancelada mientras `iniciar` validaba: se para ya.
            if control.cancelada.load(Ordering::SeqCst) {
                let _ = tarea.mando().cancelar();
            }
            let mut r = Recogida::default();
            let mut ultimo = Instant::now();
            // Se vacía el canal entero (el motor espera si se llena).
            for ev in tarea.eventos().iter() {
                r.plegar(&ev, idioma);
                if ultimo.elapsed() >= RITMO_PROGRESO {
                    ultimo = Instant::now();
                    enviar(&ui, generacion, Mensaje::Progreso(r.revisados));
                }
            }
            if let Err(e) = tarea.esperar() {
                eprintln!("copyza-app: vista previa: {e}");
            }
            enviar(&ui, generacion, Mensaje::Hecha(Box::new(r)));
        });
    match lanzado {
        Ok(h) => Some(h),
        Err(e) => {
            let texto = format!("{e}");
            enviar(&ui, generacion, Mensaje::Error(texto));
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rutas_sueltas_comillas_y_comentarios() {
        // Rutas absolutas del sistema en el que se prueba.
        let (a, b, c) = if cfg!(windows) {
            (
                r"C:\Users\Ana\mis fotos",
                r"D:\con espacios\a b.txt",
                r"C:\x",
            )
        } else {
            ("/home/ana/mis fotos", "/tmp/con espacios/a b.txt", "/x")
        };
        let t = format!("\n  {a}  \n\"{b}\"\n'{c}'\n# comentario\nrelativa/no\n{a}\n");
        assert_eq!(
            rutas_de_texto(&t),
            vec![PathBuf::from(a), PathBuf::from(b), PathBuf::from(c)]
        );
        assert!(rutas_de_texto("hola, esto no son rutas").is_empty());
        assert!(rutas_de_texto("").is_empty());
        // Sin cortar un carácter de varios bytes al buscar el esquema.
        assert!(rutas_de_texto("ñññññ").is_empty());
        assert!(rutas_de_texto("file://").is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn uri_list_con_por_ciento_y_gnome() {
        let t = "copy\r\nfile:///home/ana/mis%20fotos\r\nfile://localhost/tmp/%C3%B1and%C3%BA\r\nfile://otro/compartido/x\r\nFile:///tmp/100%\r\nfile:///tmp/a?b#c";
        assert_eq!(
            rutas_de_texto(t),
            vec![
                PathBuf::from("/home/ana/mis fotos"),
                PathBuf::from("/tmp/ñandú"),
                PathBuf::from("/tmp/100%"),
                PathBuf::from("/tmp/a"),
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn uri_con_bytes_no_utf8() {
        use std::os::unix::ffi::OsStrExt;
        let v = rutas_de_texto("file:///tmp/caf%E9/x%FF.txt");
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].as_os_str().as_bytes(), b"/tmp/caf\xe9/x\xff.txt");
    }

    #[cfg(windows)]
    #[test]
    fn uri_de_windows() {
        let v = rutas_de_texto(
            "file:///C:/Users/Ana/Mis%20fotos\nfile://servidor/compartido/a%20b\n\"C:\\Program Files\\x\"",
        );
        assert_eq!(
            v,
            vec![
                PathBuf::from(r"C:\Users\Ana\Mis fotos"),
                PathBuf::from(r"\\servidor\compartido\a b"),
                PathBuf::from(r"C:\Program Files\x"),
            ]
        );
    }

    fn abs(s: &str) -> PathBuf {
        if cfg!(windows) {
            PathBuf::from(format!(
                "C:\\{}",
                s.trim_start_matches('/').replace('/', "\\")
            ))
        } else {
            PathBuf::from(s)
        }
    }

    #[test]
    fn peticion_con_lo_elegido() {
        let o = vec![abs("/a b/c"), abs("/d"), abs("/a b/c")];
        let d = abs("/media/USB con espacios");
        let p =
            peticion(Operacion::Mover, &o, Some(&d), Opciones::default()).expect("petición válida");
        assert_eq!(p.operacion, Operacion::Mover);
        assert_eq!(p.origenes, vec![abs("/a b/c"), abs("/d")]);
        assert_eq!(p.destino, Destino::Carpeta(d.clone()));
        assert_eq!(
            peticion(Operacion::Copiar, &[], Some(&d), Opciones::default()),
            Err(Falta::Origenes)
        );
        assert_eq!(
            peticion(Operacion::Copiar, &o, None, Opciones::default()),
            Err(Falta::Destino)
        );
        assert_eq!(
            peticion(
                Operacion::Copiar,
                &o,
                Some(Path::new("")),
                Opciones::default()
            ),
            Err(Falta::Destino)
        );
        assert_eq!(
            peticion(
                Operacion::Copiar,
                &o,
                Some(Path::new("relativa")),
                Opciones::default()
            ),
            Err(Falta::DestinoRelativo)
        );
    }

    #[cfg(unix)]
    #[test]
    fn peticion_con_rutas_no_utf8() {
        use std::os::unix::ffi::OsStrExt;
        let o = rutas_de_texto("file:///tmp/%FFraro");
        let p = peticion(
            Operacion::Copiar,
            &o,
            Some(Path::new("/d")),
            Opciones::default(),
        )
        .expect("válida");
        assert_eq!(p.origenes[0].as_os_str().as_bytes(), b"/tmp/\xffraro");
    }

    #[test]
    fn soltar_segun_el_entorno() {
        let con = |pares: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pares
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| OsString::from(v))
            }
        };
        let x11 = soltar_admitido(&con(&[("DISPLAY", ":0")]));
        let wayland = soltar_admitido(&con(&[("WAYLAND_DISPLAY", "wayland-1")]));
        let forzado = soltar_admitido(&con(&[
            ("WAYLAND_DISPLAY", "wayland-1"),
            ("WINIT_UNIX_BACKEND", "x11"),
        ]));
        assert!(x11);
        assert!(forzado);
        if cfg!(any(windows, target_os = "macos")) {
            assert!(wayland);
        } else {
            assert!(!wayland);
        }
    }

    #[test]
    fn el_resumen_dice_que_se_preguntara() {
        let mut r = ResumenVistaPrevia::default();
        r.copiar.flujo.sumar(10);
        r.conflictos.politica = Resolucion::Preguntar;
        r.conflictos.preguntar.sumar(5);
        r.conflictos.preguntar.sumar(5);
        r.espacio.cabe = true;
        let f = frases(&r, Idioma::Es);
        let i = f
            .iter()
            .position(|l| l.contains("ya existen"))
            .expect("línea de conflictos");
        assert!(f[i + 1].starts_with("Se te preguntará"), "{f:?}");
        assert_eq!(totales(&r), (1, 2, 0));
    }

    #[test]
    fn la_recogida_se_queda_con_200_por_lista() {
        use copyza_core::{RutaEvento, VERSION_EVENTOS};
        let mut r = Recogida::default();
        for i in 0..300u64 {
            let ev = Evento {
                v: VERSION_EVENTOS,
                seq: i,
                ms: i,
                cuerpo: CuerpoEvento::Plan {
                    ruta: RutaEvento(PathBuf::from(format!("/o/f{i}"))),
                    destino: RutaEvento(PathBuf::from(format!("/d/o/f{i}"))),
                    accion: if i % 3 == 0 {
                        Accion::SaltarIdentico
                    } else {
                        Accion::Flujo
                    },
                    tamano: 1000,
                },
            };
            r.plegar(&ev, Idioma::Es);
        }
        assert_eq!(r.revisados, 300);
        assert_eq!(r.copia.len(), MAX_FILAS);
        assert_eq!(r.salta.len(), 100);
        assert_eq!(r.salta[0].nombre, "f0");
        assert!(r.salta[0].detalle.starts_with("Idéntico"));
        assert!(!r.terminada);
    }
}
