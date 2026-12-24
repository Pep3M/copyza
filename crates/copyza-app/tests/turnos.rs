// SPDX-License-Identifier: GPL-3.0-or-later

//! Turnos entre copias en la ventana (fase3-rediseno §2.5, paquete R6), sin
//! pantalla: la columna se reordena arrastrando una entrada o con Alt+↑/↓
//! sobre ella, y cada cambio pasa el orden nuevo al motor (`priorizar`); la
//! copia que espera su turno dice a quién espera, o que espera por
//! prioridad, y enseña «Empezar ya».

mod comun;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use copyza_app::app::{App, Config};
use copyza_app::{VentanaPrincipal, ventana};
use copyza_core::pruebas::{BackendStd, SistemaStd};
use copyza_core::{
    CuerpoEvento, EsperaTurno, EstadoTarea, Evento, IdTarea, Motor, Operacion, RutaEvento,
    VERSION_EVENTOS,
};
use copyza_vista::{Ajustes, Apertura, EstadoTareas, Idioma, Instantanea};
use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use slint::platform::{PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, Model};

const UNA: IdTarea = IdTarea(0x00c0_ffee_0000_0001);
const OTRA: IdTarea = IdTarea(0x00c0_ffee_0000_0002);

const ALT: char = '\u{12}';
const ARRIBA: char = '\u{f700}';
const ABAJO: char = '\u{f701}';

fn r(s: &str) -> RutaEvento {
    RutaEvento(PathBuf::from(s))
}

fn id(i: IdTarea) -> String {
    format!("{:016x}", i.0)
}

/// Pliega eventos como el puente.
struct Traza {
    estado: EstadoTareas,
    seq: u64,
}

impl Traza {
    fn nueva() -> Self {
        Self {
            estado: EstadoTareas::nuevo(),
            seq: 0,
        }
    }

    fn ev(&mut self, tarea: IdTarea, cuerpo: CuerpoEvento) -> &mut Self {
        self.seq += 1;
        let e = Evento {
            v: VERSION_EVENTOS,
            seq: self.seq,
            ms: self.seq * 600,
            cuerpo,
        };
        self.estado.plegar(tarea, &e);
        self
    }

    fn inst(&self) -> Instantanea {
        self.estado.instantanea()
    }
}

fn inicio(tarea: IdTarea, destino: &str) -> CuerpoEvento {
    CuerpoEvento::Inicio {
        id_tarea: id(tarea),
        operacion: Operacion::Copiar,
        origenes: vec![r("/home/ana/fotos")],
        destino: r(destino),
        reanudada: false,
        backend: "std".to_owned(),
        hilos: 4,
        diario: None,
        discos_origenes: Vec::new(),
        discos_destino: None,
    }
}

/// «USB» copia y «NAS» espera su turno: `espera` dice por qué.
fn una_espera(espera: Option<EsperaTurno>) -> Traza {
    let mut t = Traza::nueva();
    t.ev(UNA, inicio(UNA, "/media/USB"))
        .ev(OTRA, inicio(OTRA, "/mnt/NAS"))
        .ev(
            OTRA,
            CuerpoEvento::Turno {
                espera,
                por: espera.map(|_| id(UNA)),
            },
        )
        .ev(
            OTRA,
            CuerpoEvento::Estado {
                estado: EstadoTarea::EnCola,
                disco: None,
            },
        );
    t
}

/// La ventana con la aplicación conectada; `priorizar` apunta cada orden
/// que la aplicación pasaría al motor.
fn ventana_con(inst: &Instantanea) -> (VentanaPrincipal, App, Arc<Mutex<Vec<Vec<IdTarea>>>>) {
    let t = tempfile::tempdir().expect("tmp");
    let v = comun::ventana();
    v.window().set_size(slint::LogicalSize::new(1000.0, 1600.0));
    let pedidos: Arc<Mutex<Vec<Vec<IdTarea>>>> = Arc::default();
    let mut c = Config::con_ajustes(Ajustes::default());
    c.motor = Arc::new(|| Motor::con(Arc::new(BackendStd::nuevo()), Arc::new(SistemaStd::nuevo())));
    c.carpeta_diarios = Some(t.path().join("diarios"));
    c.carpeta_eventos = Some(t.path().join("eventos"));
    c.idioma = Idioma::Es;
    let p = Arc::clone(&pedidos);
    c.priorizar = Some(Arc::new(move |orden: &[IdTarea]| {
        p.lock().expect("pedidos").push(orden.to_vec());
    }));
    comun::mostrar(&v);
    let app = App::conectar(&v, c).expect("conectar");
    ventana::aplicar(&v, inst, Idioma::Es, Apertura::Simple);
    (v, app, pedidos)
}

fn orden(v: &VentanaPrincipal) -> Vec<String> {
    v.get_tarjetas().iter().map(|f| f.id.to_string()).collect()
}

fn entrada(v: &VentanaPrincipal, titulo: &str) -> ElementHandle {
    let todas: Vec<ElementHandle> = ElementQuery::from_root(v)
        .match_descendants()
        .match_accessible_role(AccessibleRole::ListItem)
        .find_all();
    match todas.into_iter().find(|e| {
        e.accessible_label()
            .is_some_and(|l| l.starts_with(&format!("{titulo}, ")))
    }) {
        Some(e) => e,
        None => panic!("no está la entrada «{titulo}»"),
    }
}

fn centro(e: &ElementHandle) -> LogicalPosition {
    let (p, t) = (e.absolute_position(), e.size());
    LogicalPosition::new(p.x + t.width / 2.0, p.y + t.height / 2.0)
}

fn pulsar_en(v: &VentanaPrincipal, p: LogicalPosition) {
    v.window().dispatch_event(WindowEvent::PointerPressed {
        position: p,
        button: PointerEventButton::Left,
    });
}

fn soltar_en(v: &VentanaPrincipal, p: LogicalPosition) {
    v.window().dispatch_event(WindowEvent::PointerReleased {
        position: p,
        button: PointerEventButton::Left,
    });
}

fn combo(v: &VentanaPrincipal, teclas: &[char]) {
    for &t in teclas {
        v.window()
            .dispatch_event(WindowEvent::KeyPressed { text: t.into() });
    }
    for &t in teclas.iter().rev() {
        v.window()
            .dispatch_event(WindowEvent::KeyReleased { text: t.into() });
    }
}

/// Lo que haría el siguiente fotograma: la columna rehecha crea sus
/// entradas (y la elegida toma el foco). Sin bucle de eventos, Slint las
/// crea al buscarlas.
fn fotograma(v: &VentanaPrincipal) {
    let _ = entrada(v, "Copia a «NAS»");
    comun::avanzar(16);
}

fn pedidos(p: &Arc<Mutex<Vec<Vec<IdTarea>>>>) -> Vec<Vec<IdTarea>> {
    p.lock().expect("pedidos").clone()
}

#[test]
fn la_que_espera_dice_a_quien_y_ofrece_empezar_ya() {
    let (v, app, _) = ventana_con(&una_espera(Some(EsperaTurno::DiscoOcupado)).inst());
    let nas = v
        .get_tarjetas()
        .iter()
        .find(|f| f.id == id(OTRA))
        .expect("fila de NAS");
    assert!(nas.en_cola && nas.empezar_ya);
    assert_eq!(nas.sub, "En espera: disco ocupado por «Copia a «USB»»");
    assert!(
        nas.en_espera
            .contains("usa el mismo disco que «Copia a «USB»»")
    );
    // La entrada dice cómo moverla con el teclado.
    assert_eq!(
        entrada(&v, "Copia a «NAS»")
            .accessible_description()
            .as_deref(),
        Some("Alt+↑ y Alt+↓ cambian su prioridad")
    );
    // El botón sale en el detalle de la que espera, no en el de la otra.
    assert!(!comun::existe(&v, "Empezar ya"));
    entrada(&v, "Copia a «NAS»").invoke_accessible_default_action();
    comun::uno(&v, "Empezar ya", AccessibleRole::Button);
    assert!(comun::existe(&v, &nas.en_espera));
    app.cerrar();
}

#[test]
fn en_espera_por_prioridad_y_sin_turno_si_es_otro_proceso() {
    let (v, app, _) = ventana_con(&una_espera(Some(EsperaTurno::Prioridad)).inst());
    let nas = v.get_tarjetas().row_data(1).expect("fila");
    assert_eq!(nas.sub, "En espera por prioridad");
    assert!(
        nas.en_espera.contains("Sigue sola, sin perder nada"),
        "{}",
        nas.en_espera
    );
    app.cerrar();
    // Si el disco lo tiene otro proceso, no hay turno ni «Empezar ya».
    let (v, app, _) = ventana_con(&una_espera(None).inst());
    let nas = v.get_tarjetas().row_data(1).expect("fila");
    assert!(nas.en_cola && !nas.empezar_ya);
    entrada(&v, "Copia a «NAS»").invoke_accessible_default_action();
    assert!(!comun::existe(&v, "Empezar ya"));
    app.cerrar();
}

#[test]
fn alt_flechas_cambian_el_orden_y_piden_prioridad() {
    let (v, app, p) = ventana_con(&una_espera(Some(EsperaTurno::DiscoOcupado)).inst());
    assert_eq!(orden(&v), [id(UNA), id(OTRA)]);
    // Con el foco en «NAS» (se elige con el ratón), Alt+↑ la sube.
    let nas = entrada(&v, "Copia a «NAS»");
    let c = centro(&nas);
    pulsar_en(&v, c);
    soltar_en(&v, c);
    assert_eq!(v.get_elegida(), id(OTRA));
    combo(&v, &[ALT, ARRIBA]);
    assert_eq!(pedidos(&p), [vec![OTRA, UNA]]);
    assert_eq!(orden(&v), [id(OTRA), id(UNA)]);
    // Sigue elegida y el orden se conserva en el tic siguiente.
    assert_eq!(v.get_elegida(), id(OTRA));
    ventana::aplicar(
        &v,
        &una_espera(Some(EsperaTurno::DiscoOcupado)).inst(),
        Idioma::Es,
        Apertura::Simple,
    );
    assert_eq!(orden(&v), [id(OTRA), id(UNA)]);
    // Ya es la primera: Alt+↑ no hace nada más. Alt+↓ la baja de nuevo.
    fotograma(&v);
    combo(&v, &[ALT, ARRIBA]);
    assert_eq!(pedidos(&p).len(), 1);
    combo(&v, &[ALT, ABAJO]);
    assert_eq!(pedidos(&p), [vec![OTRA, UNA], vec![UNA, OTRA]]);
    assert_eq!(orden(&v), [id(UNA), id(OTRA)]);
    // ↑ y ↓ sin Alt siguen eligiendo la de al lado, sin mover nada.
    fotograma(&v);
    combo(&v, &[ARRIBA]);
    assert_eq!(v.get_elegida(), id(UNA));
    assert_eq!(pedidos(&p).len(), 2);
    app.cerrar();
}

#[test]
fn arrastrar_una_entrada_cambia_el_orden_y_pide_prioridad() {
    let (v, app, p) = ventana_con(&una_espera(Some(EsperaTurno::DiscoOcupado)).inst());
    let usb = entrada(&v, "Copia a «USB»");
    let alto = usb.size().height;
    let inicio = centro(&usb);
    pulsar_en(&v, inicio);
    // Un clic no arrastra: se mueve poco a poco hasta pasar a la otra.
    for paso in 1..=10 {
        let y = inicio.y + (alto + 8.0) * paso as f32 / 10.0;
        v.window().dispatch_event(WindowEvent::PointerMoved {
            position: LogicalPosition::new(inicio.x, y),
        });
    }
    let fin = LogicalPosition::new(inicio.x, inicio.y + alto + 8.0);
    soltar_en(&v, fin);
    assert_eq!(pedidos(&p), [vec![OTRA, UNA]]);
    assert_eq!(orden(&v), [id(OTRA), id(UNA)]);
    // Soltar donde estaba no pide nada.
    let usb = entrada(&v, "Copia a «USB»");
    let c = centro(&usb);
    pulsar_en(&v, c);
    v.window().dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(c.x, c.y + 10.0),
    });
    soltar_en(&v, LogicalPosition::new(c.x, c.y + 10.0));
    assert_eq!(pedidos(&p).len(), 1);
    app.cerrar();
}
