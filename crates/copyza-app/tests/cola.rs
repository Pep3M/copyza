// SPDX-License-Identifier: GPL-3.0-or-later

//! La cola de la copia en la ventana (fase3-rediseno §3, paquete R4), sin
//! pantalla y con instantáneas fijas: lo que enseña el panel, que cada
//! botón, casilla y arrastre llega al mando con su orden (y se ve en el
//! acto), «Deshacer», la accesibilidad del panel y que con 500 filas e
//! instantáneas seguidas la lista se actualiza por diferencias y solo crea
//! las filas a la vista.

mod comun;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

use copyza_app::{ColaUi, VentanaPrincipal, cola, ventana};
use copyza_core::{
    CuerpoEvento, ErrorMotor, EstadoCola, Evento, FicheroActivo, FicheroCola, IdFichero, IdTarea,
    Operacion, RutaEvento, VERSION_EVENTOS,
};
use copyza_vista::cola::MandoCola;
use copyza_vista::{Apertura, EstadoTareas, Idioma, Instantanea};
use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use slint::{ComponentHandle, Global, Model};

const ID: IdTarea = IdTarea(0x00c0_ffee_0000_0004);

fn r(s: &str) -> RutaEvento {
    RutaEvento(PathBuf::from(s))
}

fn fc(id: u64, tamano: u64) -> FicheroCola {
    FicheroCola {
        id: IdFichero(id),
        ruta: r(&format!("/o/f{id}.bin")),
        tamano,
    }
}

/// `n` grandes (ids 1..=n, del mayor al menor) y tres pequeños (1001..1003).
fn estado_cola(n: u64) -> EstadoCola {
    let grandes: Vec<_> = (1..=n).map(|i| fc(i, (n + 1 - i) * 10_000_000)).collect();
    let pequenos: Vec<_> = (1001..=1003).map(|i| fc(i, (2000 - i) * 100)).collect();
    EstadoCola {
        grandes_total: n,
        grandes_bytes: grandes.iter().map(|f| f.tamano).sum(),
        grandes,
        pequenos_total: 3,
        pequenos_bytes: pequenos.iter().map(|f| f.tamano).sum(),
        pequenos,
        activos: vec![FicheroActivo {
            id: IdFichero(0),
            ruta: r("/o/enorme.iso"),
            tamano: 4_000_000_000,
            hechos: 1_000_000_000,
            en_grupo: false,
        }],
        umbral_pequeno: 1_000_000,
        pequenos_hechos: 7,
        ..EstadoCola::default()
    }
}

struct Traza {
    estado: EstadoTareas,
    seq: u64,
}

impl Traza {
    fn nueva() -> Self {
        let mut t = Self {
            estado: EstadoTareas::nuevo(),
            seq: 0,
        };
        t.ev(CuerpoEvento::Inicio {
            id_tarea: format!("{:016x}", ID.0),
            operacion: Operacion::Copiar,
            origenes: vec![r("/o")],
            destino: r("/d"),
            reanudada: false,
            backend: "std".to_owned(),
            hilos: 4,
            diario: None,
            discos_origenes: Vec::new(),
            discos_destino: None,
        });
        t.estado.mostrar_cola(ID, true);
        t
    }

    fn ev(&mut self, cuerpo: CuerpoEvento) -> &mut Self {
        self.seq += 1;
        let e = Evento {
            v: VERSION_EVENTOS,
            seq: self.seq,
            ms: self.seq * 250,
            cuerpo,
        };
        self.estado.plegar(ID, &e);
        self
    }

    fn cola(&mut self, c: EstadoCola) -> Instantanea {
        self.ev(CuerpoEvento::Cola(c));
        self.estado.instantanea()
    }
}

/// Apunta las órdenes que le llegan.
#[derive(Clone, Default)]
struct Apuntes(Rc<RefCell<Vec<String>>>);

struct MandoFalso(Apuntes);

impl MandoFalso {
    fn apuntar(&self, s: String) -> Result<(), ErrorMotor> {
        self.0.0.borrow_mut().push(s);
        Ok(())
    }
}

fn ids(v: &[IdFichero]) -> Vec<u64> {
    v.iter().map(|i| i.0).collect()
}

impl MandoCola for MandoFalso {
    fn mover(&self, v: &[IdFichero], antes_de: Option<IdFichero>) -> Result<(), ErrorMotor> {
        self.apuntar(format!("mover {:?} {:?}", ids(v), antes_de.map(|a| a.0)))
    }
    fn al_grupo(&self, v: &[IdFichero]) -> Result<(), ErrorMotor> {
        self.apuntar(format!("al_grupo {:?}", ids(v)))
    }
    fn fuera_del_grupo(&self, v: &[IdFichero]) -> Result<(), ErrorMotor> {
        self.apuntar(format!("fuera_del_grupo {:?}", ids(v)))
    }
    fn quitar(&self, v: &[IdFichero]) -> Result<(), ErrorMotor> {
        self.apuntar(format!("quitar {:?}", ids(v)))
    }
    fn devolver(&self, v: &[IdFichero]) -> Result<(), ErrorMotor> {
        self.apuntar(format!("devolver {:?}", ids(v)))
    }
    fn orden_automatico(&self) -> Result<(), ErrorMotor> {
        self.apuntar("orden_automatico".to_owned())
    }
}

impl Apuntes {
    fn tomar(&self) -> Vec<String> {
        std::mem::take(&mut *self.0.borrow_mut())
    }
}

/// La ventana con la copia abierta «con gráfica y cola» y el panel
/// conectado a un mando falso.
fn ventana_con(inst: &Instantanea, alto: f32) -> (VentanaPrincipal, Apuntes) {
    let v = comun::ventana();
    v.window().set_size(slint::LogicalSize::new(900.0, alto));
    comun::mostrar(&v);
    let apuntes = Apuntes::default();
    let a = apuntes.clone();
    cola::conectar(
        &v,
        Rc::new(move |id| {
            assert_eq!(id, ID);
            Some(Box::new(MandoFalso(a.clone())) as Box<dyn MandoCola>)
        }),
        Idioma::Es,
    );
    ventana::aplicar(&v, inst, Idioma::Es, Apertura::ConGraficaYCola);
    cola::aplicar(&v, inst);
    (v, apuntes)
}

fn filas(v: &VentanaPrincipal) -> Vec<copyza_app::FilaColaUi> {
    ColaUi::get(v).get_filas().iter().collect()
}

/// Los nombres de los grandes en el orden en que se ven.
fn grandes(v: &VentanaPrincipal) -> Vec<String> {
    filas(v)
        .into_iter()
        .filter(|f| f.tipo == 0)
        .map(|f| f.nombre.to_string())
        .collect()
}

fn indice(v: &VentanaPrincipal, nombre: &str) -> i32 {
    let i = filas(v)
        .iter()
        .position(|f| f.nombre == nombre)
        .unwrap_or_else(|| panic!("no está la fila «{nombre}»"));
    i32::try_from(i).unwrap_or(0)
}

fn boton(v: &VentanaPrincipal, nombre: &str) -> ElementHandle {
    comun::uno(v, nombre, AccessibleRole::Button)
}

fn pulsar(v: &VentanaPrincipal, nombre: &str) {
    boton(v, nombre).invoke_accessible_default_action();
}

fn elementos(v: &VentanaPrincipal, rol: AccessibleRole) -> Vec<ElementHandle> {
    ElementQuery::from_root(v)
        .match_descendants()
        .match_accessible_role(rol)
        .find_all()
}

#[test]
fn el_panel_enseña_la_cola_del_motor() {
    let mut t = Traza::nueva();
    let inst = t.cola(estado_cola(5));
    let (v, _) = ventana_con(&inst, 1800.0);
    let g = ColaUi::get(&v);
    assert!(g.get_disponible());
    assert!(g.get_hay_datos());
    assert_eq!(g.get_tarea(), ventana::id_texto(ID));
    assert_eq!(
        grandes(&v),
        ["f1.bin", "f2.bin", "f3.bin", "f4.bin", "f5.bin"]
    );
    // El interruptor de la cola y el panel, cada uno con su nombre.
    assert!(comun::existe(&v, "Cola de la copia"));
    assert!(comun::existe(&v, "Cola"));
    // El fichero en curso, con su avance.
    assert!(comun::existe(
        &v,
        "Copiando ahora: enorme.iso, 1,0\u{a0}GB / 4,0\u{a0}GB"
    ));
    // El grupo y sus hijos (desplegado de serie).
    assert!(g.get_grupo_sub().starts_with("3 ficheros de menos de 1,0"));
    assert!(comun::existe(&v, "f1001.bin, 99,9\u{a0}kB, En el grupo"));
    // Cada grande, con su peso y su sitio.
    assert!(comun::existe(&v, "f1.bin, 50,0\u{a0}MB, Siguiente"));
    assert!(comun::existe(&v, "f3.bin, 30,0\u{a0}MB, En cola · 3.º"));
    assert!(comun::existe(&v, "Marcar toda la cola"));
    assert!(
        comun::existe(&v, "Desplegar el grupo de pequeños")
            || comun::existe(&v, "Plegar el grupo de pequeños")
    );
}

#[test]
fn los_botones_llegan_al_mando_y_se_ven_en_el_acto() {
    let mut t = Traza::nueva();
    let inst = t.cola(estado_cola(5));
    let (v, apuntes) = ventana_con(&inst, 1800.0);
    let g = ColaUi::get(&v);

    // Marcar con la acción del lector de pantalla sobre la fila.
    comun::uno(
        &v,
        "f4.bin, 20,0\u{a0}MB, En cola · 4.º",
        AccessibleRole::ListItem,
    )
    .invoke_accessible_default_action();
    assert_eq!(g.get_marcados(), 1);
    assert!(comun::existe(&v, "1 marcado"));
    pulsar(&v, "Al principio");
    assert_eq!(apuntes.tomar(), ["mover [4] Some(1)"]);
    assert_eq!(
        grandes(&v)[0],
        "f4.bin",
        "el cambio se ve sin esperar al motor"
    );
    assert_eq!(g.get_marcados(), 0);
    assert!(comun::existe(&v, "Volver al orden automático"));

    g.invoke_marcar(indice(&v, "f4.bin"), true);
    pulsar(&v, "Al final");
    assert_eq!(apuntes.tomar(), ["mover [4] None"]);

    g.invoke_marcar(indice(&v, "f2.bin"), true);
    pulsar(&v, "Meter en pequeños");
    assert_eq!(apuntes.tomar(), ["al_grupo [2]"]);

    g.invoke_marcar(indice(&v, "f2.bin"), true);
    g.invoke_marcar(indice(&v, "f1002.bin"), true);
    assert!(comun::existe(&v, "Sacar de pequeños"));
    pulsar(&v, "Sacar de pequeños");
    assert_eq!(apuntes.tomar(), ["fuera_del_grupo [2, 1002]"]);

    pulsar(&v, "Volver al orden automático");
    assert_eq!(apuntes.tomar(), ["orden_automatico"]);
    assert_eq!(
        grandes(&v),
        ["f1.bin", "f2.bin", "f3.bin", "f4.bin", "f5.bin"]
    );

    // Quitar no pregunta: queda «Deshacer».
    g.invoke_marcar(indice(&v, "f3.bin"), true);
    g.invoke_marcar(indice(&v, "f5.bin"), true);
    pulsar(&v, "Quitar de la copia");
    assert_eq!(apuntes.tomar(), ["quitar [3, 5]"]);
    assert!(comun::existe(&v, "2 quitados de la copia"));
    assert_eq!(grandes(&v), ["f1.bin", "f2.bin", "f4.bin"]);
    pulsar(&v, "Deshacer: devolverlos a la copia");
    assert_eq!(apuntes.tomar(), ["devolver [3, 5]"]);
    assert_eq!(grandes(&v).len(), 5);

    // Los quitados se ven y se devuelven.
    g.invoke_quitar_fila(indice(&v, "f2.bin"));
    assert_eq!(apuntes.tomar(), ["quitar [2]"]);
    let cab = filas(&v)
        .iter()
        .position(|f| f.tipo == 3)
        .expect("cabecera de los quitados");
    g.invoke_plegar_apartados(true);
    assert_eq!(filas(&v).get(cab + 1).map(|f| f.tipo), Some(4));
    g.invoke_devolver(i32::try_from(cab + 1).unwrap_or(0));
    assert_eq!(apuntes.tomar(), ["devolver [2]"]);

    // Desmarcar no manda nada.
    g.invoke_marcar(indice(&v, "f1.bin"), true);
    pulsar(&v, "Desmarcar");
    assert_eq!(g.get_marcados(), 0);
    assert!(apuntes.tomar().is_empty());
}

#[test]
fn arrastrar_y_soltar_llega_al_mando() {
    let mut t = Traza::nueva();
    let inst = t.cola(estado_cola(5));
    let (v, apuntes) = ventana_con(&inst, 1800.0);
    let g = ColaUi::get(&v);
    // El 5 delante del 2.
    g.invoke_soltar(indice(&v, "f5.bin"), 0, indice(&v, "f2.bin"));
    assert_eq!(apuntes.tomar(), ["mover [5] Some(2)"]);
    assert_eq!(grandes(&v)[1], "f5.bin");
    // Con marcadas, van todas.
    g.invoke_marcar(indice(&v, "f1.bin"), true);
    g.invoke_marcar(indice(&v, "f2.bin"), true);
    g.invoke_soltar(indice(&v, "f2.bin"), 2, 0);
    assert_eq!(apuntes.tomar(), ["mover [1, 2] None"]);
    assert_eq!(
        grandes(&v),
        ["f5.bin", "f3.bin", "f4.bin", "f1.bin", "f2.bin"]
    );
    // Al grupo, y un hijo del grupo a la cola normal.
    g.invoke_soltar(indice(&v, "f1.bin"), 1, 0);
    assert_eq!(apuntes.tomar(), ["al_grupo [1]"]);
    g.invoke_soltar(indice(&v, "f1003.bin"), 0, indice(&v, "f5.bin"));
    assert_eq!(apuntes.tomar(), ["mover [1003] Some(5)"]);
    // Soltar donde ya estaba no manda nada.
    g.invoke_soltar(indice(&v, "f2.bin"), 0, indice(&v, "f2.bin"));
    assert!(apuntes.tomar().is_empty());
}

#[test]
fn la_seleccion_sobrevive_a_las_instantaneas() {
    let mut t = Traza::nueva();
    let inst = t.cola(estado_cola(5));
    let (v, _) = ventana_con(&inst, 1800.0);
    let g = ColaUi::get(&v);
    g.invoke_marcar(indice(&v, "f3.bin"), true);
    // El motor manda otra instantánea, con el 1 ya empezado.
    let mut c = estado_cola(5);
    c.grandes.remove(0);
    c.grandes_total = 4;
    let inst = t.cola(c);
    ventana::aplicar(&v, &inst, Idioma::Es, Apertura::ConGraficaYCola);
    cola::aplicar(&v, &inst);
    assert_eq!(grandes(&v)[0], "f2.bin");
    let f = &filas(&v)[usize::try_from(indice(&v, "f3.bin")).unwrap_or(0)];
    assert!(f.marcada, "la marca va por id");
    assert_eq!(g.get_marcados(), 1);
}

#[test]
fn el_panel_es_accesible_y_sin_nombres_repetidos() {
    let mut t = Traza::nueva();
    let inst = t.cola(estado_cola(5));
    let (v, _) = ventana_con(&inst, 1800.0);
    let g = ColaUi::get(&v);
    g.invoke_marcar(indice(&v, "f1.bin"), true);
    g.invoke_marcar(indice(&v, "f1001.bin"), true);
    for e in comun::interactivos(&v) {
        let n = e.accessible_label().unwrap_or_default();
        assert!(!n.trim().is_empty(), "{:?} sin nombre", e.accessible_role());
    }
    // Sin nombres repetidos en lo del panel: las filas, las casillas y sus
    // botones (la búsqueda de Slint puede devolver el mismo elemento dos
    // veces, así que se cuenta por nombre y posición).
    let botones = [
        "Al principio",
        "Al final",
        "Meter en pequeños",
        "Sacar de pequeños",
        "Quitar de la copia",
        "Desmarcar",
        "Plegar el grupo de pequeños",
        "Desplegar el grupo de pequeños",
        "Cola de la copia",
    ];
    let mut vistos = std::collections::BTreeMap::<String, (u32, u32)>::new();
    for rol in [
        AccessibleRole::Button,
        AccessibleRole::Checkbox,
        AccessibleRole::ListItem,
    ] {
        for e in elementos(&v, rol) {
            let n = e.accessible_label().unwrap_or_default().to_string();
            if rol == AccessibleRole::Button && !botones.contains(&n.as_str()) {
                continue;
            }
            let p = e.absolute_position();
            let donde = (p.x.to_bits(), p.y.to_bits());
            if let Some(antes) = vistos.insert(n.clone(), donde) {
                assert_eq!(antes, donde, "nombre repetido: «{n}»");
            }
        }
    }
    for b in &botones[..6] {
        assert!(vistos.contains_key(*b), "falta «{b}»: {vistos:?}");
    }
    // Las filas son elementos de lista marcables.
    let f = comun::uno(
        &v,
        "f1.bin, 50,0\u{a0}MB, Siguiente",
        AccessibleRole::ListItem,
    );
    assert_eq!(f.accessible_checked(), Some(true));
}

#[test]
fn quinientas_filas_e_instantaneas_seguidas() {
    let mut t = Traza::nueva();
    let inst = t.cola(estado_cola(500));
    let (v, _) = ventana_con(&inst, 1400.0);
    assert_eq!(grandes(&v).len(), 500);
    // La lista solo crea las filas a la vista.
    let creadas = elementos(&v, AccessibleRole::ListItem)
        .iter()
        .filter_map(|e| e.accessible_label())
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    assert!(creadas < 40, "se crearon {creadas} filas");

    // 40 instantáneas (10 s de copia) en las que avanza la cola: cada una
    // cambia solo unas pocas filas.
    let inicio = Instant::now();
    for k in 1..=40u64 {
        let mut c = estado_cola(500);
        c.grandes.drain(..usize::try_from(k).unwrap_or(0));
        c.grandes_total = 500 - k;
        c.activos[0].hechos = k * 10_000_000;
        let inst = t.cola(c);
        ventana::aplicar(&v, &inst, Idioma::Es, Apertura::ConGraficaYCola);
        cola::aplicar(&v, &inst);
        comun::avanzar(250);
    }
    let tarda = inicio.elapsed();
    assert_eq!(grandes(&v).len(), 460);
    assert_eq!(grandes(&v)[0], "f41.bin");
    // En depuración, con holgura: sobra mucho para 4 por segundo.
    assert!(
        tarda.as_secs_f64() < 8.0,
        "40 instantáneas tardaron {tarda:?}"
    );
}

#[test]
fn sin_el_panel_abierto_no_se_toca_nada() {
    let mut t = Traza::nueva();
    let inst = t.cola(estado_cola(5));
    let v = comun::ventana();
    v.window().set_size(slint::LogicalSize::new(900.0, 1600.0));
    comun::mostrar(&v);
    cola::conectar(&v, Rc::new(|_| None), Idioma::Es);
    // «Con gráfica»: la cola plegada.
    ventana::aplicar(&v, &inst, Idioma::Es, Apertura::ConGrafica);
    assert_eq!(cola::pedida(&v), None);
    cola::aplicar(&v, &inst);
    assert!(!ColaUi::get(&v).get_hay_datos());
    assert_eq!(ColaUi::get(&v).get_filas().row_count(), 0);
    // Oculta, tampoco.
    ventana::aplicar(&v, &inst, Idioma::Es, Apertura::ConGraficaYCola);
    let _ = v.hide();
    assert_eq!(cola::pedida(&v), None);
}
