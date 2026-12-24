// SPDX-License-Identifier: GPL-3.0-or-later

//! Panel de conflictos y errores sin pantalla (fase3 §7.E), con instantáneas
//! fijas y un mando falso:
//!
//! - cada botón manda al mando lo que dice (decisión y alcance), y
//!   «Recordar siempre» pide guardar la política;
//! - con 1 000 conflictos, la lista solo instancia las filas visibles;
//! - «Reintentar los fallidos» se ofrece al terminar y lanza tareas nuevas;
//! - en ningún momento se crea otra ventana (la plataforma de pruebas cuenta
//!   las que se piden) ni hay un `PopupWindow` o un `Dialog`.

mod comun;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use comun::{existe, todos, uno};
use copyza_app::conflictos::{self, Enlaces};
use copyza_app::{VentanaPrincipal, ventana};
use copyza_core::{
    CuerpoEvento, DatosLado, Decision, Destino, ErrorCopia, ErrorMotor, EstadoTarea, Etapa, Evento,
    IdConflicto, IdTarea, Informe, Operacion, Resolucion, Resultado, ResumenAcciones, RutaEvento,
    TipoError, VERSION_EVENTOS,
};
use copyza_vista::decisiones::{Decisor, Reintento};
use copyza_vista::fecha::Zona;
use copyza_vista::{Apertura, EstadoTareas, Idioma, Instantanea};
use i_slint_backend_testing::{
    AccessibleRole, ElementHandle, ElementQuery, TestingBackend, TestingBackendOptions,
};
use slint::platform::{Key, Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, Model, PlatformError};
use std::path::PathBuf;

// ---------------------------------------------------------------------------
// Plataforma que cuenta ventanas
// ---------------------------------------------------------------------------

thread_local! {
    static VENTANAS: Cell<usize> = const { Cell::new(0) };
    static INICIADO: Cell<bool> = const { Cell::new(false) };
}

/// El backend de pruebas de Slint, contando cada ventana que se le pide.
struct Contadora(TestingBackend);

impl Platform for Contadora {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        VENTANAS.with(|v| v.set(v.get() + 1));
        self.0.create_window_adapter()
    }

    fn duration_since_start(&self) -> core::time::Duration {
        self.0.duration_since_start()
    }
}

fn ventanas() -> usize {
    VENTANAS.with(Cell::get)
}

fn nueva_ventana() -> VentanaPrincipal {
    INICIADO.with(|i| {
        if !i.replace(true) {
            // `renderer_name` solo existe con algunas características de
            // Slint: el `..Default::default()` hace falta según cuáles.
            #[allow(clippy::needless_update)]
            let plataforma = Contadora(TestingBackend::new(TestingBackendOptions {
                mock_time: true,
                threading: false,
                ..Default::default()
            }));
            if let Err(e) = slint::platform::set_platform(Box::new(plataforma)) {
                panic!("no se pudo poner la plataforma de pruebas: {e}");
            }
        }
    });
    let ui = match VentanaPrincipal::new() {
        Ok(v) => v,
        Err(e) => panic!("no se pudo crear la ventana: {e}"),
    };
    ui.window().set_size(slint::LogicalSize::new(640.0, 1000.0));
    if let Err(e) = ui.show() {
        panic!("no se pudo mostrar la ventana: {e}");
    }
    ui
}

// ---------------------------------------------------------------------------
// Mando falso y enlaces
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Apuntes {
    decisiones: RefCell<Vec<(IdTarea, IdConflicto, Decision, bool)>>,
    recordadas: RefCell<Vec<Resolucion>>,
    reintentos: RefCell<Vec<Reintento>>,
}

struct DecisorFalso {
    tarea: IdTarea,
    apuntes: Rc<Apuntes>,
}

impl Decisor for DecisorFalso {
    fn decidir(
        &self,
        id: IdConflicto,
        decision: Decision,
        para_todos: bool,
    ) -> Result<(), ErrorMotor> {
        self.apuntes
            .decisiones
            .borrow_mut()
            .push((self.tarea, id, decision, para_todos));
        Ok(())
    }
}

fn conectar(ui: &VentanaPrincipal) -> Rc<Apuntes> {
    let apuntes = Rc::new(Apuntes::default());
    let a = apuntes.clone();
    let b = apuntes.clone();
    let c = apuntes.clone();
    conflictos::conectar(
        ui,
        Enlaces {
            decisor: Rc::new(move |tarea| {
                Some(Box::new(DecisorFalso {
                    tarea,
                    apuntes: a.clone(),
                }) as Box<dyn Decisor>)
            }),
            recordar: Rc::new(move |r| b.recordadas.borrow_mut().push(r)),
            reintentar: Rc::new(move |r| c.reintentos.borrow_mut().push(r)),
            idioma: Idioma::Es,
            zona: Zona::Reglas(|_| 3600),
        },
    );
    apuntes
}

// ---------------------------------------------------------------------------
// Instantáneas fijas
// ---------------------------------------------------------------------------

const TAREA: IdTarea = IdTarea(0xabc);

fn ev(seq: u64, cuerpo: CuerpoEvento) -> Evento {
    Evento {
        v: VERSION_EVENTOS,
        seq,
        ms: seq,
        cuerpo,
    }
}

fn r(s: &str) -> RutaEvento {
    RutaEvento(PathBuf::from(s))
}

fn error(n: u64) -> ErrorCopia {
    ErrorCopia::nuevo(
        Etapa::Copia,
        TipoError::SinPermiso,
        PathBuf::from(format!("/o/fotos/e{n}.jpg")),
        Some(PathBuf::from(format!("/d/fotos/e{n}.jpg"))),
        "permiso denegado",
        1,
    )
}

/// Una copia con `conflictos` conflictos pendientes y 2 errores, esperando
/// decisiones.
fn estado_con(conflictos: u64) -> (EstadoTareas, u64) {
    let mut e = EstadoTareas::nuevo();
    let mut seq = 0;
    let mut plegar = |e: &mut EstadoTareas, c: CuerpoEvento| {
        e.plegar(TAREA, &ev(seq, c));
        seq += 1;
    };
    plegar(
        &mut e,
        CuerpoEvento::Inicio {
            id_tarea: format!("{:016x}", TAREA.0),
            operacion: Operacion::Copiar,
            origenes: vec![r("/o/fotos")],
            destino: r("/d"),
            reanudada: false,
            backend: "std".to_owned(),
            hilos: 4,
            diario: None,
            discos_origenes: Vec::new(),
            discos_destino: None,
        },
    );
    for i in 0..conflictos {
        plegar(
            &mut e,
            CuerpoEvento::ConflictoPendiente {
                id: IdConflicto(i),
                ruta: r(&format!("/o/fotos/c{i}.jpg")),
                destino: r(&format!("/d/fotos/c{i}.jpg")),
                origen: DatosLado {
                    tamano: 2_000_000,
                    modificado_ms: Some(1_797_861_780_000),
                },
                existente: DatosLado {
                    tamano: 1_000_000,
                    modificado_ms: Some(1_797_000_000_000),
                },
            },
        );
    }
    for n in 0..2 {
        plegar(&mut e, CuerpoEvento::Error { error: error(n) });
    }
    plegar(
        &mut e,
        CuerpoEvento::Estado {
            estado: EstadoTarea::EsperandoDecisiones,
            disco: None,
        },
    );
    (e, seq)
}

fn fin(e: &mut EstadoTareas, seq: u64) {
    e.plegar(
        TAREA,
        &ev(
            seq,
            CuerpoEvento::Fin(Informe {
                id_tarea: format!("{:016x}", TAREA.0),
                resultado: Resultado::CompletadaConErrores,
                estado: EstadoTarea::Terminada,
                inicio_ms: 0,
                duracion_ms: 1000,
                ficheros: 1,
                bytes: 100,
                bytes_verificados: 100,
                velocidad_media: 100,
                acciones: ResumenAcciones::default(),
                avisos: 0,
                errores: vec![error(0), error(1)],
            }),
        ),
    );
}

/// Lo que hace la aplicación con cada entrega del puente.
fn entregar(ui: &VentanaPrincipal, inst: &Instantanea) {
    ventana::aplicar(ui, inst, Idioma::Es, Apertura::Simple);
    conflictos::aplicar(inst);
}

// ---------------------------------------------------------------------------
// Ayudas de búsqueda
// ---------------------------------------------------------------------------

fn boton(ui: &VentanaPrincipal, nombre: &str) -> ElementHandle {
    uno(ui, nombre, AccessibleRole::Button)
}

fn pulsar(ui: &VentanaPrincipal, nombre: &str) {
    boton(ui, nombre).invoke_accessible_default_action();
}

/// Filas de conflicto instanciadas (la lista virtual solo crea las
/// visibles).
fn filas_instanciadas(ui: &VentanaPrincipal) -> usize {
    ElementQuery::from_root(ui)
        .match_descendants()
        .match_accessible_role(AccessibleRole::ListItem)
        .find_all()
        .into_iter()
        .filter_map(|e| {
            e.accessible_label()
                .filter(|l| l.starts_with("Conflicto: "))
                .map(|l| l.to_string())
        })
        .collect::<std::collections::HashSet<_>>()
        .len()
}

/// Ni `PopupWindow` ni `Dialog` en el árbol de la ventana.
fn sin_modales(ui: &VentanaPrincipal) {
    for tipo in ["PopupWindow", "Dialog"] {
        let n = ElementQuery::from_root(ui)
            .match_descendants()
            .match_inherits(tipo)
            .find_all()
            .len();
        assert_eq!(n, 0, "hay un {tipo} en la ventana");
    }
}

fn abrir_panel(ui: &VentanaPrincipal) {
    pulsar(ui, "Decidir conflictos: Copia a «d»");
    assert_eq!(ui.get_panel_conflictos().tarea, ventana::id_texto(TAREA));
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

/// Cada botón de una fila decide solo para ella y manda lo que dice; la
/// barra de arriba decide para todos y, con «Recordar siempre», pide guardar
/// la política. Todo sin abrir otra ventana.
#[test]
fn cada_boton_manda_lo_que_dice() {
    let ui = nueva_ventana();
    let ventanas_al_principio = ventanas();
    let apuntes = conectar(&ui);
    let (estado, _) = estado_con(10);
    entregar(&ui, &estado.instantanea());

    // Cerrado hasta que se pide: no sale nada solo.
    assert_eq!(ui.get_panel_conflictos().tarea, "");
    abrir_panel(&ui);
    let p = ui.get_panel_conflictos();
    assert_eq!(p.resumen, "10 conflictos, 2 errores");
    assert!(p.esperando);
    assert!(p.aviso.contains("10 conflictos"), "{}", p.aviso);
    assert_eq!(ui.get_conflictos().row_count(), 10);
    sin_modales(&ui);

    let esperado = [
        ("Saltar «c0.jpg»", 0, Decision::Saltar),
        ("Reemplazar «c1.jpg»", 1, Decision::Reemplazar),
        (
            "Reemplazar «c2.jpg» si es más nuevo",
            2,
            Decision::ReemplazarSiMasNuevo,
        ),
        ("Conservar ambos: «c3.jpg»", 3, Decision::ConservarAmbos),
    ];
    for (nombre, id, decision) in esperado {
        pulsar(&ui, nombre);
        let ultima = apuntes.decisiones.borrow().last().copied();
        assert_eq!(
            ultima,
            Some((TAREA, IdConflicto(id), decision, false)),
            "{nombre}"
        );
        // La fila se va en el acto, sin esperar al motor.
        assert!(!existe(&ui, nombre), "«{nombre}» sigue en la lista");
    }
    assert_eq!(ui.get_conflictos().row_count(), 6);
    assert_eq!(ui.get_panel_conflictos().conflictos, 6);
    // La instantánea siguiente aún los trae (el motor no los ha confirmado):
    // no vuelven.
    entregar(&ui, &estado.instantanea());
    assert_eq!(ui.get_conflictos().row_count(), 6);
    assert!(apuntes.recordadas.borrow().is_empty());

    // Para todos, recordando siempre.
    let casilla = uno(
        &ui,
        "Recordar siempre (también en las próximas copias)",
        AccessibleRole::Checkbox,
    );
    assert_eq!(casilla.accessible_checked(), Some(false));
    casilla.invoke_accessible_default_action();
    assert_eq!(casilla.accessible_checked(), Some(true));
    pulsar(&ui, "Reemplazar todos si son más nuevos");
    assert_eq!(
        apuntes.decisiones.borrow().last().copied(),
        Some((TAREA, IdConflicto(4), Decision::ReemplazarSiMasNuevo, true))
    );
    assert_eq!(
        *apuntes.recordadas.borrow(),
        vec![Resolucion::ReemplazarSiMasNuevo]
    );
    assert_eq!(ui.get_conflictos().row_count(), 0);
    assert_eq!(ui.get_panel_conflictos().conflictos, 0);
    entregar(&ui, &estado.instantanea());
    assert_eq!(ui.get_conflictos().row_count(), 0);

    pulsar(&ui, "Cerrar el panel de conflictos");
    assert_eq!(ui.get_panel_conflictos().tarea, "");
    sin_modales(&ui);
    assert_eq!(ventanas(), ventanas_al_principio, "se abrió otra ventana");
}

/// «Para todos» sin recordar no toca la política de las copias siguientes.
#[test]
fn para_todos_sin_recordar() {
    let ui = nueva_ventana();
    let apuntes = conectar(&ui);
    let (estado, _) = estado_con(3);
    entregar(&ui, &estado.instantanea());
    abrir_panel(&ui);
    for (nombre, decision) in [
        ("Saltar todos", Decision::Saltar),
        ("Reemplazar todos", Decision::Reemplazar),
        ("Conservar ambos en todos", Decision::ConservarAmbos),
    ] {
        // Cada vez sobre una copia nueva del panel.
        pulsar(&ui, "Cerrar el panel de conflictos");
        let (estado, _) = estado_con(3);
        let mut inst = estado.instantanea();
        // Otra tarea con el mismo contenido para que el panel empiece de cero.
        let id = IdTarea(apuntes.decisiones.borrow().len() as u64 + 100);
        for t in &mut inst.tareas {
            t.id = id;
        }
        entregar(&ui, &inst);
        conflictos::abrir(id);
        pulsar(&ui, nombre);
        assert_eq!(
            apuntes.decisiones.borrow().last().copied(),
            Some((id, IdConflicto(0), decision, true)),
            "{nombre}"
        );
    }
    assert!(apuntes.recordadas.borrow().is_empty());
}

/// Con 1 000 conflictos, la lista virtual solo crea las filas que caben, y
/// un conflicto nuevo añade una fila sin rehacer las demás.
#[test]
fn mil_conflictos_en_una_lista_virtual() {
    let ui = nueva_ventana();
    let _apuntes = conectar(&ui);
    let (estado, _) = estado_con(1000);
    entregar(&ui, &estado.instantanea());
    abrir_panel(&ui);
    assert_eq!(ui.get_conflictos().row_count(), 1000);
    assert_eq!(
        ui.get_panel_conflictos().resumen,
        "1\u{a0}000 conflictos, 2 errores"
    );
    let visibles = filas_instanciadas(&ui);
    assert!(
        (1..=30).contains(&visibles),
        "la lista instancia {visibles} filas de 1 000"
    );

    // Lo mismo con 20: las filas creadas no dependen de las que hay.
    let ui2 = nueva_ventana();
    let _apuntes2 = conectar(&ui2);
    let (estado20, _) = estado_con(20);
    entregar(&ui2, &estado20.instantanea());
    abrir_panel(&ui2);
    let visibles20 = filas_instanciadas(&ui2);
    assert_eq!(visibles, visibles20);
    // Más de los que se guardan (1 000): el panel dice cuántos faltan y
    // «para todos» los alcanza igual.
    let ui3 = nueva_ventana();
    let apuntes3 = conectar(&ui3);
    let (estado1001, _) = estado_con(1001);
    entregar(&ui3, &estado1001.instantanea());
    abrir_panel(&ui3);
    assert_eq!(ui3.get_conflictos().row_count(), 1000);
    assert!(
        ui3.get_panel_conflictos()
            .mas_conflictos
            .starts_with("Y 1 más"),
        "{}",
        ui3.get_panel_conflictos().mas_conflictos
    );
    pulsar(&ui3, "Saltar todos");
    assert_eq!(
        apuntes3.decisiones.borrow().last().map(|d| (d.2, d.3)),
        Some((Decision::Saltar, true))
    );
    assert_eq!(ui3.get_panel_conflictos().conflictos, 0);
}

/// Los errores salen con su causa y su sugerencia; «Reintentar los
/// fallidos» solo cuando la copia termina, y una sola vez.
#[test]
fn reintentar_los_fallidos() {
    let ui = nueva_ventana();
    let ventanas_al_principio = ventanas();
    let apuntes = conectar(&ui);
    let (mut estado, seq) = estado_con(0);
    estado.plegar(
        TAREA,
        &ev(
            seq,
            CuerpoEvento::Estado {
                estado: EstadoTarea::EnCurso,
                disco: None,
            },
        ),
    );
    entregar(&ui, &estado.instantanea());
    // Sin conflictos, el botón de la tarjeta dice «Ver errores» y el panel
    // se abre en los errores.
    pulsar(&ui, "Ver errores: Copia a «d»");
    assert!(ui.get_panel_ver_errores());
    assert_eq!(ui.get_errores_panel().row_count(), 2);
    let e0 = ui.get_errores_panel().row_data(0).expect("fila");
    assert_eq!(e0.nombre, "e0.jpg");
    assert_eq!(e0.causa, "Sin permiso al copiar: permiso denegado");
    assert!(!e0.sugerencia.is_empty());
    assert!(existe(&ui, "Error: e0.jpg"));

    let reintentar = boton(&ui, "Reintentar los fallidos");
    assert_eq!(reintentar.accessible_enabled(), Some(false));
    assert!(
        ui.get_panel_conflictos()
            .nota_reintentar
            .contains("cuando termine")
    );
    reintentar.invoke_accessible_default_action();
    assert!(apuntes.reintentos.borrow().is_empty());

    fin(&mut estado, seq + 1);
    entregar(&ui, &estado.instantanea());
    let reintentar = boton(&ui, "Reintentar los fallidos");
    assert_eq!(reintentar.accessible_enabled(), Some(true));
    reintentar.invoke_accessible_default_action();
    assert_eq!(
        *apuntes.reintentos.borrow(),
        vec![Reintento {
            operacion: Operacion::Copiar,
            origenes: vec![
                PathBuf::from("/o/fotos/e0.jpg"),
                PathBuf::from("/o/fotos/e1.jpg")
            ],
            destino: Destino::Carpeta(PathBuf::from("/d/fotos")),
        }]
    );
    let p = ui.get_panel_conflictos();
    assert!(!p.puede_reintentar);
    assert!(p.aviso.contains("Reintentando 2 ficheros"), "{}", p.aviso);
    // Una sola vez.
    boton(&ui, "Reintentar los fallidos").invoke_accessible_default_action();
    assert_eq!(apuntes.reintentos.borrow().len(), 1);
    sin_modales(&ui);
    assert_eq!(ventanas(), ventanas_al_principio, "se abrió otra ventana");
}

/// Todo lo interactivo del panel tiene nombre.
#[test]
fn el_panel_tiene_nombres_accesibles() {
    let ui = nueva_ventana();
    let _apuntes = conectar(&ui);
    let (estado, _) = estado_con(3);
    entregar(&ui, &estado.instantanea());
    abrir_panel(&ui);
    for e in comun::interactivos(&ui) {
        let nombre = e.accessible_label().unwrap_or_default();
        assert!(
            !nombre.trim().is_empty(),
            "un elemento {:?} sin nombre",
            e.accessible_role()
        );
    }
    assert!(!todos(&ui, "Conflictos (3)").is_empty());
}

/// El panel no usa ventanas ni diálogos: ni `PopupWindow`/`Dialog` en su
/// `.slint` ni diálogos del sistema en su código.
#[test]
fn el_codigo_no_abre_ventanas() {
    let raiz = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let slint = std::fs::read_to_string(raiz.join("ui/conflictos.slint")).expect("leer");
    for prohibido in ["PopupWindow", "Dialog", "inherits Window"] {
        assert!(
            !slint.contains(prohibido),
            "ui/conflictos.slint usa {prohibido}"
        );
    }
    let rust = std::fs::read_to_string(raiz.join("src/conflictos.rs")).expect("leer");
    for prohibido in ["rfd::", "VentanaPrincipal::new", "notify_rust"] {
        assert!(
            !rust.contains(prohibido),
            "src/conflictos.rs usa {prohibido}"
        );
    }
}

/// Una copia abierta en simple, un destino de nombre larguísimo y la
/// ventana de `ancho` puntos.
fn minima(conflictos: u64, destino: &str, ancho: f32) -> (VentanaPrincipal, Rc<Apuntes>) {
    let ui = nueva_ventana();
    let apuntes = conectar(&ui);
    ui.window().set_size(slint::LogicalSize::new(ancho, 1000.0));
    let (estado, _) = estado_con(conflictos);
    let mut inst = estado.instantanea();
    for t in &mut inst.tareas {
        t.destino = Some(r(destino));
        // Con la copia en marcha el pie lleva todos sus botones.
        t.estado = EstadoTarea::EnCurso;
    }
    ventana::aplicar(&ui, &inst, Idioma::Es, Apertura::Simple);
    conflictos::aplicar(&inst);
    (ui, apuntes)
}

fn panel_abierto(ui: &VentanaPrincipal) -> bool {
    ui.get_panel_conflictos().tarea == ventana::id_texto(TAREA)
}

/// El detalle de la copia dice que hay conflictos o errores y abre el
/// panel, con la acción del lector de pantalla y con el ratón.
#[test]
fn el_detalle_avisa_y_abre_el_panel() {
    let (ui, _a) = minima(3, "/d", 640.0);
    let texto = "2 errores · 3 conflictos sin decidir";
    uno(&ui, texto, AccessibleRole::Text);
    // La copia no avanza: no hay velocidad.
    assert!(
        ElementHandle::find_by_accessible_label(&ui, "Velocidad: ")
            .next()
            .is_none()
    );
    abrir_panel(&ui);
    pulsar(&ui, "Cerrar el panel de conflictos");
    assert!(!panel_abierto(&ui));

    let b = boton(&ui, "Decidir conflictos: Copia a «d»");
    let (p, t) = (b.absolute_position(), b.size());
    let position = slint::LogicalPosition::new(p.x + t.width / 2.0, p.y + t.height / 2.0);
    let button = PointerEventButton::Left;
    for evento in [
        WindowEvent::PointerMoved { position },
        WindowEvent::PointerPressed { position, button },
        WindowEvent::PointerReleased { position, button },
    ] {
        ui.window().dispatch_event(evento);
    }
    assert!(panel_abierto(&ui), "el ratón no abre el panel");

    // Solo errores: el botón cambia de nombre.
    let (ui, _a) = minima(0, "/d", 640.0);
    uno(&ui, "2 errores", AccessibleRole::Text);
    pulsar(&ui, "Ver errores: Copia a «d»");
    assert!(panel_abierto(&ui));
}

/// Se llega al botón con el tabulador y se abre con Intro o con Espacio.
#[test]
fn el_detalle_abre_el_panel_con_el_teclado() {
    for tecla in ["\n", " "] {
        let abre = (1..=12).any(|tabuladores| {
            let (ui, _a) = minima(3, "/d", 640.0);
            let pulsar_tecla = |text: slint::SharedString| {
                ui.window()
                    .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
                ui.window()
                    .dispatch_event(WindowEvent::KeyReleased { text });
            };
            ui.window()
                .dispatch_event(WindowEvent::WindowActiveChanged(true));
            for _ in 0..tabuladores {
                pulsar_tecla(Key::Tab.into());
            }
            pulsar_tecla(tecla.into());
            panel_abierto(&ui)
        });
        assert!(abre, "no se llega al botón con el teclado ({tecla:?})");
    }
}

/// Con textos largos y la ventana en su ancho mínimo, el aviso se corta y
/// los botones del detalle siguen dentro.
#[test]
fn el_aviso_del_detalle_no_empuja_los_botones() {
    let largo = format!("/media/{}", "carpeta-larguisima-sin-espacios-".repeat(8));
    let titulo = format!("Copia a «{}»", largo.trim_start_matches("/media/"));
    for ancho in [360.0, 560.0] {
        let (ui, _a) = minima(1001, &largo, ancho);
        for nombre in [
            &*format!("Decidir conflictos: {titulo}"),
            "Gráfica de velocidad",
            "Detalles técnicos",
            "Pausar",
            "Cancelar",
        ] {
            let b = boton(&ui, nombre);
            let (x, w) = (b.absolute_position().x, b.size().width);
            assert!(
                x >= 0.0 && w > 0.0 && x + w <= ancho,
                "«{nombre}» se sale con {ancho}: {x} + {w}"
            );
        }
        uno(
            &ui,
            "2 errores · 1\u{a0}001 conflictos sin decidir",
            AccessibleRole::Text,
        );
    }
}
