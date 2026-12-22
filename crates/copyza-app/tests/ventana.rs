// SPDX-License-Identifier: GPL-3.0-or-later

//! La ventana de copia sin pantalla, con instantáneas fijas (fase3 §7.D): lo
//! que enseña cada nivel y su nombre accesible, las órdenes de las tarjetas,
//! la cola por disco y el final. Las instantáneas salen de plegar eventos en
//! `EstadoTareas`, como hace el puente.

mod comun;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use copyza_app::{Tema, ventana};
use copyza_core::{
    Accion, ClaseDisco, CuerpoEvento, DiscoFisico, DiscosRuta, EstadoTarea, Evento, Fase, IdTarea,
    Informe, Limitante, MetricasMotor, MotivoEstrategia, Operacion, Progreso, Resultado,
    ResumenAcciones, RutaEvento, VERSION_EVENTOS,
};
use copyza_vista::{EstadoTareas, Idioma, Instantanea, Nivel};
use i_slint_backend_testing::AccessibleRole;
use slint::{ComponentHandle, Model};

const ID: IdTarea = IdTarea(0x00c0_ffee_0000_0001);
const OTRA: IdTarea = IdTarea(0x00c0_ffee_0000_0002);

fn r(s: &str) -> RutaEvento {
    RutaEvento(PathBuf::from(s))
}

fn disco(clase: ClaseDisco, modelo: &str) -> DiscoFisico {
    let mut d = DiscoFisico::nuevo(format!("prueba:{modelo}"), clase);
    d.modelo = Some(modelo.to_owned());
    d
}

/// Pliega `cuerpos` como eventos de la tarea `id`, uno cada 100 ms.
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

    fn ev(&mut self, id: IdTarea, cuerpo: CuerpoEvento) -> &mut Self {
        self.seq += 1;
        let e = Evento {
            v: VERSION_EVENTOS,
            seq: self.seq,
            ms: self.seq * 600,
            cuerpo,
        };
        self.estado.plegar(id, &e);
        self
    }

    fn grafico(&mut self, id: IdTarea) -> &mut Self {
        self.estado.mostrar_grafico(id, true);
        self
    }

    fn inst(&self) -> Instantanea {
        self.estado.instantanea()
    }
}

fn inicio() -> CuerpoEvento {
    CuerpoEvento::Inicio {
        id_tarea: format!("{:016x}", ID.0),
        operacion: Operacion::Copiar,
        origenes: vec![r("/home/ana/fotos")],
        destino: r("/media/USB"),
        reanudada: false,
        backend: "io_uring".to_owned(),
        hilos: 4,
        diario: None,
        discos_origenes: vec![DiscosRuta {
            sistema_ficheros: Some("ext4".to_owned()),
            discos: vec![disco(ClaseDisco::Nvme, "Samsung 980")],
        }],
        discos_destino: Some(DiscosRuta {
            sistema_ficheros: Some("exFAT".to_owned()),
            discos: vec![disco(ClaseDisco::Usb, "Kingston DataTraveler")],
        }),
    }
}

fn progreso(hechos: u64, total: u64) -> CuerpoEvento {
    CuerpoEvento::Progreso(Progreso {
        fase: Fase::Copiando,
        bytes_hechos: hechos,
        bytes_total: total,
        ficheros_hechos: 120,
        ficheros_total: 300,
        total_definitivo: true,
        bytes_verificados: 0,
        velocidad: 85_300_000,
        restante_s: Some(720),
        restante_minimo_s: None,
        limita: Some(Limitante::DiscoDestino),
        fichero_actual: Some(r("/home/ana/fotos/2024/IMG_0042.jpg")),
        errores: 0,
        conflictos_pendientes: 0,
        motor: MetricasMotor {
            cola_escaneo: 10,
            cola_ejecucion: 5,
            cola_verificacion: 2,
            cola_diario: 1,
            ejecutores_activos: 3,
            ejecutores: 4,
            verificadores_activos: 1,
            verificadores: 2,
            cola_sincronizacion: Some(7),
            ..MetricasMotor::default()
        },
    })
}

fn estrategia() -> CuerpoEvento {
    CuerpoEvento::Estrategia {
        accion: Accion::Flujo,
        motivo: MotivoEstrategia::VolumenesDistintos,
        texto: String::new(),
        clase_origen: Some(ClaseDisco::Nvme),
        clase_destino: Some(ClaseDisco::Usb),
    }
}

/// Una copia al 42 % con todo lo que enseñan los niveles.
fn copia_al_42() -> Instantanea {
    let mut t = Traza::nueva();
    t.ev(ID, inicio())
        .ev(ID, estrategia())
        .grafico(ID)
        .ev(ID, progreso(100, 1000))
        .ev(ID, progreso(420, 1000));
    t.inst()
}

/// Ventana alta, para que la tarjeta con el nivel 3 quepa entera sin
/// desplazar (la búsqueda por nombre solo ve lo que está a la vista).
fn ventana_con(inst: &Instantanea, nivel: Nivel) -> copyza_app::VentanaPrincipal {
    let v = comun::ventana();
    v.window().set_size(slint::LogicalSize::new(560.0, 1400.0));
    ventana::aplicar(&v, inst, Idioma::Es, nivel);
    comun::mostrar(&v);
    v
}

fn hay(v: &copyza_app::VentanaPrincipal, nombre: &str) -> bool {
    comun::existe(v, nombre)
}

#[test]
fn sin_copias_enseña_la_zona_para_soltar() {
    let v = ventana_con(&Instantanea::default(), Nivel::Normal);
    assert!(hay(&v, "Suelta aquí ficheros o carpetas para copiarlos"));
    assert!(!hay(&v, "Progreso de la copia"));
    assert_eq!(v.get_tarjetas().row_count(), 0);
}

#[test]
fn nivel_0_barra_restante_pausa_y_cancelar() {
    let v = ventana_con(&copia_al_42(), Nivel::Minimo);
    let barra = comun::uno(
        &v,
        "Progreso de la copia",
        AccessibleRole::ProgressIndicator,
    );
    assert_eq!(barra.accessible_value().as_deref(), Some("42 %"));
    assert!(hay(&v, "Tiempo restante: 12\u{a0}min"));
    assert!(hay(&v, "Estado: Copiando"));
    comun::uno(&v, "Pausar", AccessibleRole::Button);
    comun::uno(&v, "Cancelar", AccessibleRole::Button);
    // La tarjeta entera se lee en una frase.
    assert!(hay(&v, "Copia a «USB», 42 %, Quedan unos 12\u{a0}min"));
    // Nada del nivel 1 ni de los siguientes.
    assert!(!hay(&v, "Velocidad: 85,3\u{a0}MB/s"));
    assert!(!hay(&v, "Gráfico de velocidad"));
    let nivel = comun::uno(&v, "Nivel mínimo", AccessibleRole::Button);
    assert_eq!(nivel.accessible_checked(), Some(true));
    assert_eq!(v.get_titulo_progreso(), "42\u{a0}%");
}

#[test]
fn nivel_1_velocidad_ficheros_y_fichero_actual() {
    let v = ventana_con(&copia_al_42(), Nivel::Normal);
    assert!(hay(&v, "Velocidad: 85,3\u{a0}MB/s"));
    assert!(hay(&v, "Ficheros: 120 de 300 ficheros"));
    assert!(hay(&v, "Fichero actual: /home/ana/fotos/2024/IMG_0042.jpg"));
    assert!(!hay(&v, "Gráfico de velocidad"));
    assert!(!hay(&v, "Qué limita: El disco de destino (USB)"));
}

#[test]
fn nivel_2_grafico_que_limita_estrategia_y_discos() {
    let v = ventana_con(&copia_al_42(), Nivel::Detallado);
    let g = comun::uno(&v, "Gráfico de velocidad", AccessibleRole::Image);
    assert!(
        g.accessible_description()
            .is_some_and(|d| d.starts_with("Velocidad: 85,3\u{a0}MB/s")),
        "{:?}",
        g.accessible_description()
    );
    assert!(hay(&v, "Qué limita: El disco de destino (USB)"));
    assert!(hay(
        &v,
        "Estrategia: Volúmenes distintos: se copian los datos. NVMe → USB, 4 hilos."
    ));
    assert!(hay(&v, "Origen: NVMe (Samsung 980) · ext4"));
    assert!(hay(&v, "Destino: USB (Kingston DataTraveler) · exFAT"));
    // El nivel 1 sigue.
    assert!(hay(&v, "Velocidad: 85,3\u{a0}MB/s"));
    assert!(!hay(&v, "Exportar eventos (JSON)"));
}

#[test]
fn nivel_3_colas_ejecutores_y_exportar() {
    let v = ventana_con(&copia_al_42(), Nivel::Motor);
    assert!(hay(&v, "Ejecutores ocupados: 3 de 4"));
    assert!(hay(&v, "Verificadores ocupados: 1 de 2"));
    assert!(hay(&v, "Cola de ejecución: 5"));
    assert!(hay(&v, "Sincronización pendiente: 7 ficheros"));
    assert!(hay(&v, "Backend de E/S: io_uring"));
    comun::uno(&v, "Exportar eventos (JSON)", AccessibleRole::Button);
    assert!(hay(&v, "Qué limita: El disco de destino (USB)"));
}

#[test]
fn el_selector_cambia_el_nivel_y_se_conserva_entre_tics() {
    let mut t = Traza::nueva();
    t.ev(ID, inicio())
        .ev(ID, estrategia())
        .ev(ID, progreso(420, 1000));
    let v = ventana_con(&t.inst(), Nivel::Normal);
    let pedidos = Rc::new(RefCell::new(Vec::new()));
    {
        let pedidos = pedidos.clone();
        let debil = v.as_weak();
        v.on_nivel(move |id, n| {
            pedidos.borrow_mut().push((id.to_string(), n));
            if let Some(v) = debil.upgrade() {
                ventana::cambiar_nivel(&v, &id, Nivel::de_numero(n as u8));
            }
        });
    }
    comun::uno(&v, "Nivel detallado", AccessibleRole::Button).invoke_accessible_default_action();
    assert_eq!(
        *pedidos.borrow(),
        vec![(format!("{:016x}", ID.0), 2)],
        "el callback recibe la tarjeta y el nivel"
    );
    assert!(hay(&v, "Qué limita: El disco de destino (USB)"));
    // Un tic nuevo de la misma tarea no cierra el nivel.
    t.ev(ID, progreso(500, 1000));
    ventana::aplicar(&v, &t.inst(), Idioma::Es, Nivel::Normal);
    assert!(hay(&v, "Qué limita: El disco de destino (USB)"));
    assert_eq!(
        comun::uno(
            &v,
            "Progreso de la copia",
            AccessibleRole::ProgressIndicator
        )
        .accessible_value()
        .as_deref(),
        Some("50 %")
    );
}

#[test]
fn solo_se_reescriben_las_filas_que_cambian() {
    let mut t = Traza::nueva();
    t.ev(ID, inicio()).ev(OTRA, inicio());
    let v = comun::ventana();
    ventana::aplicar(&v, &t.inst(), Idioma::Es, Nivel::Normal);
    let antes = v.get_tarjetas().row_data(1).map(|f| f.generacion);
    t.ev(ID, progreso(10, 1000));
    ventana::aplicar(&v, &t.inst(), Idioma::Es, Nivel::Normal);
    let modelo = v.get_tarjetas();
    assert_eq!(modelo.row_count(), 2);
    assert_eq!(modelo.row_data(1).map(|f| f.generacion), antes);
    assert_eq!(
        modelo.row_data(0).map(|f| f.porcentaje.to_string()),
        Some("1".to_owned())
    );
}

#[test]
fn los_botones_mandan_el_id_de_su_tarjeta() {
    let mut t = Traza::nueva();
    t.ev(ID, inicio()).ev(ID, progreso(420, 1000));
    let v = ventana_con(&t.inst(), Nivel::Minimo);
    let pausas = Rc::new(RefCell::new(Vec::new()));
    let cancelaciones = Rc::new(RefCell::new(Vec::new()));
    {
        let pausas = pausas.clone();
        v.on_pausar(move |id| pausas.borrow_mut().push(id.to_string()));
        let cancelaciones = cancelaciones.clone();
        v.on_cancelar(move |id| cancelaciones.borrow_mut().push(id.to_string()));
    }
    comun::uno(&v, "Pausar", AccessibleRole::Button).invoke_accessible_default_action();
    comun::uno(&v, "Cancelar", AccessibleRole::Button).invoke_accessible_default_action();
    let id = format!("{:016x}", ID.0);
    assert_eq!(*pausas.borrow(), vec![id.clone()]);
    assert_eq!(*cancelaciones.borrow(), vec![id]);

    // En pausa, el mismo botón pasa a llamarse «Reanudar» y no hay cuenta
    // atrás.
    t.ev(
        ID,
        CuerpoEvento::Estado {
            estado: EstadoTarea::Pausada,
            disco: None,
        },
    );
    ventana::aplicar(&v, &t.inst(), Idioma::Es, Nivel::Minimo);
    assert!(!hay(&v, "Pausar"));
    comun::uno(&v, "Reanudar", AccessibleRole::Button);
    assert!(hay(&v, "Estado: En pausa"));
    assert!(!hay(&v, "Tiempo restante: 12\u{a0}min"));
}

#[test]
fn en_cola_dice_que_disco_espera() {
    let mut t = Traza::nueva();
    t.ev(ID, inicio()).ev(
        ID,
        CuerpoEvento::Estado {
            estado: EstadoTarea::EnCola,
            disco: Some(disco(ClaseDisco::Hdd, "WD Blue")),
        },
    );
    let v = ventana_con(&t.inst(), Nivel::Detallado);
    assert!(hay(&v, "Estado: En cola: esperando al disco HDD (WD Blue)"));
    assert!(hay(&v, "Cola por disco: Esperando al disco HDD (WD Blue)"));
    assert!(hay(&v, "Qué limita: Otra copia usa el mismo disco"));
    // En cola no se pausa, pero se puede cancelar.
    assert!(!hay(&v, "Pausar"));
    comun::uno(&v, "Cancelar", AccessibleRole::Button);
}

#[test]
fn varias_copias_tienen_cabecera_con_ordenes_para_todas() {
    let mut t = Traza::nueva();
    t.ev(ID, inicio())
        .ev(ID, progreso(500, 1000))
        .ev(OTRA, inicio())
        .ev(OTRA, progreso(0, 1000));
    let v = ventana_con(&t.inst(), Nivel::Minimo);
    assert!(hay(&v, "2 copias · 500\u{a0}B de 2,0\u{a0}kB"));
    comun::uno(&v, "Pausar todas", AccessibleRole::Button);
    comun::uno(&v, "Cancelar todas", AccessibleRole::Button);
    assert_eq!(v.get_titulo_progreso(), "25\u{a0}%");
    let llamadas = Rc::new(RefCell::new(0));
    {
        let l = llamadas.clone();
        v.on_pausar_todas(move || *l.borrow_mut() += 1);
    }
    comun::uno(&v, "Pausar todas", AccessibleRole::Button).invoke_accessible_default_action();
    assert_eq!(*llamadas.borrow(), 1);
}

#[test]
fn al_terminar_dice_el_resultado_y_se_puede_cerrar() {
    let mut t = Traza::nueva();
    t.ev(ID, inicio()).ev(ID, progreso(1000, 1000)).ev(
        ID,
        CuerpoEvento::Fin(Informe {
            id_tarea: format!("{:016x}", ID.0),
            resultado: Resultado::Completada,
            estado: EstadoTarea::Terminada,
            inicio_ms: 0,
            duracion_ms: 3200,
            ficheros: 300,
            bytes: 1000,
            bytes_verificados: 1000,
            velocidad_media: 300,
            acciones: ResumenAcciones::default(),
            avisos: 0,
            errores: Vec::new(),
        }),
    );
    let v = ventana_con(&t.inst(), Nivel::Normal);
    assert!(hay(&v, "Estado: Completada en 3,2\u{a0}s"));
    assert!(!hay(&v, "Pausar"));
    assert!(!hay(&v, "Cancelar"));
    let cerradas = Rc::new(RefCell::new(Vec::new()));
    {
        let c = cerradas.clone();
        v.on_cerrar(move |id| c.borrow_mut().push(id.to_string()));
    }
    comun::uno(&v, "Cerrar la tarjeta", AccessibleRole::Button).invoke_accessible_default_action();
    assert_eq!(*cerradas.borrow(), vec![format!("{:016x}", ID.0)]);
    assert_eq!(v.get_titulo_progreso(), "terminada");

    // Al quitarla del estado, la ventana vuelve a la zona para soltar.
    ventana::aplicar(&v, &Instantanea::default(), Idioma::Es, Nivel::Normal);
    assert!(hay(&v, "Suelta aquí ficheros o carpetas para copiarlos"));
}

#[test]
fn todo_elemento_interactivo_tiene_nombre() {
    for nivel in [Nivel::Minimo, Nivel::Normal, Nivel::Detallado, Nivel::Motor] {
        let v = ventana_con(&copia_al_42(), nivel);
        let interactivos = comun::interactivos(&v);
        assert!(!interactivos.is_empty());
        for e in interactivos {
            let nombre = e.accessible_label().unwrap_or_default();
            assert!(
                !nombre.trim().is_empty(),
                "nivel {nivel:?}: elemento {:?} con rol {:?} sin nombre accesible",
                e.id(),
                e.accessible_role()
            );
        }
    }
}

#[test]
fn reducir_movimiento_anula_las_duraciones() {
    let v = comun::ventana();
    let tema = v.global::<Tema<'_>>();
    assert!(tema.get_rapido() > 0);
    tema.set_reducir_movimiento(true);
    assert_eq!(tema.get_rapido(), 0);
    assert_eq!(tema.get_medio(), 0);
    assert_eq!(tema.get_lento(), 0);
}

#[test]
fn la_barra_llega_a_su_valor() {
    let mut t = Traza::nueva();
    t.ev(ID, inicio()).ev(ID, progreso(0, 1000));
    let v = ventana_con(&t.inst(), Nivel::Minimo);
    t.ev(ID, progreso(1000, 1000));
    ventana::aplicar(&v, &t.inst(), Idioma::Es, Nivel::Minimo);
    comun::avanzar(500);
    let barra = comun::uno(
        &v,
        "Progreso de la copia",
        AccessibleRole::ProgressIndicator,
    );
    assert_eq!(barra.accessible_value().as_deref(), Some("100 %"));
}

#[test]
fn una_ruta_larga_no_ensancha_la_tarjeta() {
    // Como la de «Exportar eventos» en Windows o macOS: larga y sin espacios.
    let ruta = format!(
        "C:\\Users\\RUNNER~1\\AppData\\Local\\Temp\\.tmpRkmWSI\\eventos\\{}.jsonl",
        "tarea-8b3b7eafd581a055-1797863840339".repeat(3)
    );
    let mut t = Traza::nueva();
    t.ev(ID, inicio()).ev(ID, progreso(420, 1000));
    let v = ventana_con(&t.inst(), Nivel::Motor);
    ventana::anotar_exportado(
        &v,
        &format!("{:016x}", ID.0),
        &format!("13 eventos guardados en {ruta}"),
    );
    // Los botones siguen a la vista y el texto entero, para el lector.
    comun::uno(&v, "Exportar eventos (JSON)", AccessibleRole::Button);
    comun::uno(&v, "Cancelar", AccessibleRole::Button);
    assert!(hay(&v, &format!("13 eventos guardados en {ruta}")));
    comun::uno(&v, "Nivel normal", AccessibleRole::Button);
}

#[test]
fn un_destino_y_un_fichero_largos_no_ensanchan_la_tarjeta() {
    let largo = "carpeta-con-un-nombre-muy-largo-y-sin-espacios-".repeat(6);
    let mut t = Traza::nueva();
    let mut ini = inicio();
    if let CuerpoEvento::Inicio { destino, .. } = &mut ini {
        *destino = r(&format!("/media/{largo}"));
    }
    let mut p = progreso(420, 1000);
    if let CuerpoEvento::Progreso(p) = &mut p {
        p.fichero_actual = Some(r(&format!("/home/ana/{largo}/{largo}.jpg")));
    }
    t.ev(ID, ini).ev(ID, p);
    let v = ventana_con(&t.inst(), Nivel::Normal);
    // Más ancha que la tarjeta por sí sola: la tarjeta ocupa todo el ancho.
    v.window().set_size(slint::LogicalSize::new(900.0, 1400.0));
    comun::uno(&v, "Pausar", AccessibleRole::Button);
    comun::uno(&v, "Nivel normal", AccessibleRole::Button);
    let barra = comun::uno(
        &v,
        "Progreso de la copia",
        AccessibleRole::ProgressIndicator,
    );
    assert!(
        barra.absolute_position().x >= 0.0
            && barra.size().width <= 900.0
            && barra.size().width > 800.0,
        "la barra no ocupa el ancho de la ventana: {:?} {:?}",
        barra.absolute_position(),
        barra.size()
    );
}
