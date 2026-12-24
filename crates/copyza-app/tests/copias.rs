// SPDX-License-Identifier: GPL-3.0-or-later

//! La ventana nueva sin pantalla (fase3-rediseno, paquete R3): las pestañas
//! y sus atajos, la columna de copias (solo con dos o más) y cómo se elige
//! una, los ejes y la franja de la gráfica, las casillas del cuello de
//! botella, que la gráfica no se calcula si no se ve, y el contraste de los
//! colores nuevos del tema.

mod comun;

use std::path::PathBuf;

use copyza_app::{AjustesUi, Esquema, Tema, VentanaPrincipal, ventana};
use copyza_core::{
    CuerpoEvento, EstadoTarea, Evento, Fase, IdTarea, Limitante, MetricasMotor, Operacion,
    Progreso, RutaEvento, VERSION_EVENTOS,
};
use copyza_vista::{Apertura, EstadoTareas, Idioma, Instantanea};
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::platform::WindowEvent;
use slint::{Color, ComponentHandle, Global, Model};

const UNA: IdTarea = IdTarea(0x00c0_ffee_0000_0001);
const OTRA: IdTarea = IdTarea(0x00c0_ffee_0000_0002);

const CONTROL: char = '\u{11}';
const ESCAPE: char = '\u{1b}';
const ARRIBA: char = '\u{f700}';
const ABAJO: char = '\u{f701}';
const REPAG: char = '\u{f72c}';
const AVPAG: char = '\u{f72d}';

fn r(s: &str) -> RutaEvento {
    RutaEvento(PathBuf::from(s))
}

/// Pliega eventos como el puente, uno cada 600 ms.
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

    fn inst(&self) -> Instantanea {
        self.estado.instantanea()
    }
}

fn inicio(id: IdTarea, destino: &str) -> CuerpoEvento {
    CuerpoEvento::Inicio {
        id_tarea: format!("{:016x}", id.0),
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

fn progreso(hechos: u64, velocidad: u64, limita: Option<Limitante>) -> CuerpoEvento {
    CuerpoEvento::Progreso(Progreso {
        fase: Fase::Copiando,
        bytes_hechos: hechos,
        bytes_total: 1_000_000_000,
        ficheros_hechos: 10,
        ficheros_total: 100,
        total_definitivo: true,
        bytes_verificados: 0,
        velocidad,
        restante_s: Some(60),
        restante_minimo_s: None,
        limita,
        fichero_actual: Some(r("/home/ana/fotos/video.mkv")),
        errores: 0,
        conflictos_pendientes: 0,
        motor: MetricasMotor::default(),
        capacidad_lectura: None,
        capacidad_escritura: None,
        coste_por_fichero: None,
        reparto: Vec::new(),
    })
}

/// Dos copias en marcha: a «USB» (frena el destino) y a «NAS».
fn dos_copias() -> Traza {
    let mut t = Traza::nueva();
    t.ev(UNA, inicio(UNA, "/media/USB"))
        .ev(OTRA, inicio(OTRA, "/mnt/NAS"));
    t.estado.mostrar_grafico(UNA, true);
    t.estado.mostrar_grafico(OTRA, true);
    t.ev(
        UNA,
        progreso(100_000_000, 85_300_000, Some(Limitante::DiscoDestino)),
    )
    .ev(
        OTRA,
        progreso(50_000_000, 40_000_000, Some(Limitante::DiscoOrigen)),
    );
    t
}

fn conectar(v: &VentanaPrincipal) {
    let debil = v.as_weak();
    v.on_elegir(move |id| {
        if let Some(v) = debil.upgrade() {
            ventana::elegir(&v, &id);
        }
    });
    let debil = v.as_weak();
    v.on_desplegar(move |id, que, abierto| {
        if let Some(v) = debil.upgrade() {
            ventana::desplegar(&v, &id, que, abierto);
        }
    });
    let debil = v.as_weak();
    v.on_abrir_ajustes(move || {
        if let Some(v) = debil.upgrade() {
            AjustesUi::get(&v).set_abierto(true);
        }
    });
}

fn ventana_con(inst: &Instantanea, apertura: Apertura) -> VentanaPrincipal {
    let v = comun::ventana();
    v.window().set_size(slint::LogicalSize::new(1000.0, 1600.0));
    conectar(&v);
    comun::mostrar(&v);
    ventana::aplicar(&v, inst, Idioma::Es, apertura);
    v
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

fn pestana(v: &VentanaPrincipal, nombre: &str) -> ElementHandle {
    comun::uno(v, nombre, AccessibleRole::Tab)
}

fn id(i: IdTarea) -> String {
    format!("{:016x}", i.0)
}

fn titulo_del_detalle(v: &VentanaPrincipal) -> String {
    let i = usize::try_from(v.get_elegida_indice()).unwrap_or_default();
    v.get_tarjetas()
        .row_data(i)
        .map(|f| f.titulo.to_string())
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Pestañas
// ---------------------------------------------------------------------------

#[test]
fn tres_pestanas_con_la_de_copias_elegida() {
    let v = ventana_con(&Instantanea::default(), Apertura::ConGrafica);
    comun::uno(&v, "Secciones", AccessibleRole::TabList);
    let copias = pestana(&v, "Copias");
    assert_eq!(copias.accessible_item_selected(), Some(true));
    assert_eq!(
        pestana(&v, "Registro").accessible_item_selected(),
        Some(false)
    );
    assert_eq!(
        pestana(&v, "Ajustes").accessible_item_selected(),
        Some(false)
    );
    comun::uno(&v, "Copias", AccessibleRole::TabPanel);
    comun::uno(&v, "Nueva copia", AccessibleRole::Button);

    pestana(&v, "Registro").invoke_accessible_default_action();
    assert_eq!(v.get_pestana(), 1);
    assert!(v.get_historial_abierto());
    assert_eq!(
        pestana(&v, "Registro").accessible_item_selected(),
        Some(true)
    );
    comun::uno(&v, "Registro", AccessibleRole::TabPanel);
    assert!(!comun::existe(
        &v,
        "Suelta aquí ficheros o carpetas para copiarlos"
    ));

    pestana(&v, "Ajustes").invoke_accessible_default_action();
    assert_eq!(v.get_pestana(), 2);
    assert!(!v.get_historial_abierto());
    comun::uno(&v, "Ajustes", AccessibleRole::Groupbox);

    pestana(&v, "Copias").invoke_accessible_default_action();
    assert_eq!(v.get_pestana(), 0);
    assert!(!AjustesUi::get(&v).get_abierto());
    assert!(comun::existe(
        &v,
        "Suelta aquí ficheros o carpetas para copiarlos"
    ));
}

#[test]
fn los_atajos_cambian_de_pestana() {
    let v = ventana_con(&Instantanea::default(), Apertura::ConGrafica);
    combo(&v, &[CONTROL, '2']);
    assert_eq!(v.get_pestana(), 1);
    combo(&v, &[CONTROL, '3']);
    assert_eq!(v.get_pestana(), 2);
    combo(&v, &[CONTROL, '1']);
    assert_eq!(v.get_pestana(), 0);
    // Ctrl+RePág y Ctrl+AvPág, dando la vuelta.
    combo(&v, &[CONTROL, REPAG]);
    assert_eq!(v.get_pestana(), 2);
    combo(&v, &[CONTROL, AVPAG]);
    assert_eq!(v.get_pestana(), 0);
    combo(&v, &[CONTROL, AVPAG]);
    assert_eq!(v.get_pestana(), 1);
    // Los de antes siguen: Ctrl+, abre los ajustes y Ctrl+H el registro.
    combo(&v, &[CONTROL, ',']);
    assert_eq!(v.get_pestana(), 2);
    combo(&v, &[CONTROL, 'h']);
    assert_eq!(v.get_pestana(), 1);
    // Esc vuelve a Copias.
    comun::avanzar(16);
    combo(&v, &[ESCAPE]);
    assert_eq!(v.get_pestana(), 0);
}

#[test]
fn la_cuenta_de_copias_va_en_la_pestana() {
    let v = ventana_con(&dos_copias().inst(), Apertura::ConGrafica);
    let copias = pestana(&v, "Copias");
    assert_eq!(
        copias.accessible_description().as_deref(),
        Some("Copias en la lista: 2")
    );
    // Y la velocidad de todas juntas, arriba.
    assert!(
        v.get_velocidad_total().ends_with("en total"),
        "{}",
        v.get_velocidad_total()
    );
}

// ---------------------------------------------------------------------------
// Columna de copias
// ---------------------------------------------------------------------------

#[test]
fn con_una_copia_no_hay_columna() {
    let mut t = Traza::nueva();
    t.ev(UNA, inicio(UNA, "/media/USB"))
        .ev(UNA, progreso(100_000_000, 85_300_000, None));
    let v = ventana_con(&t.inst(), Apertura::Simple);
    assert!(
        ElementHandle::find_by_accessible_label(&v, "Copias")
            .all(|e| e.accessible_role() != Some(AccessibleRole::List))
    );
    comun::uno(
        &v,
        "Progreso de la copia",
        AccessibleRole::ProgressIndicator,
    );
}

#[test]
fn con_dos_copias_la_columna_elige_cual_se_ve() {
    let t = dos_copias();
    let v = ventana_con(&t.inst(), Apertura::Simple);
    comun::uno(&v, "Copias", AccessibleRole::List);
    let entradas: Vec<ElementHandle> = i_slint_backend_testing::ElementQuery::from_root(&v)
        .match_descendants()
        .match_accessible_role(AccessibleRole::ListItem)
        .find_all();
    let entradas: Vec<ElementHandle> = entradas
        .into_iter()
        .filter(|e| {
            e.accessible_label()
                .is_some_and(|l| l.starts_with("Copia a «"))
        })
        .collect();
    assert!(entradas.len() >= 2, "{}", entradas.len());
    // La primera, elegida; su detalle a la derecha.
    assert_eq!(v.get_elegida(), id(UNA));
    assert_eq!(titulo_del_detalle(&v), "Copia a «USB»");
    // La × de cada entrada lleva el título.
    comun::uno(&v, "Cancelar: Copia a «NAS»", AccessibleRole::Button);
    // Se elige la otra con la acción del lector de pantalla.
    let nas = entradas
        .iter()
        .find(|e| {
            e.accessible_label()
                .is_some_and(|l| l.starts_with("Copia a «NAS»"))
        })
        .expect("la entrada de NAS");
    nas.invoke_accessible_default_action();
    assert_eq!(v.get_elegida(), id(OTRA));
    assert_eq!(titulo_del_detalle(&v), "Copia a «NAS»");
    // Ctrl+↑ y Ctrl+↓ cambian de copia desde cualquier sitio.
    combo(&v, &[CONTROL, ARRIBA]);
    assert_eq!(v.get_elegida(), id(UNA));
    combo(&v, &[CONTROL, ABAJO]);
    assert_eq!(v.get_elegida(), id(OTRA));
    combo(&v, &[CONTROL, ABAJO]);
    assert_eq!(v.get_elegida(), id(OTRA), "no pasa de la última");
    // La elegida se conserva entre tics.
    ventana::aplicar(&v, &t.inst(), Idioma::Es, Apertura::Simple);
    assert_eq!(v.get_elegida(), id(OTRA));
    // Pausar todas y Cancelar todas, al pie de la columna.
    comun::uno(&v, "Pausar todas", AccessibleRole::Button);
    comun::uno(&v, "Cancelar todas", AccessibleRole::Button);
}

#[test]
fn si_la_elegida_se_va_se_elige_otra() {
    let mut t = dos_copias();
    let v = ventana_con(&t.inst(), Apertura::Simple);
    ventana::elegir(&v, &id(OTRA));
    assert_eq!(v.get_elegida(), id(OTRA));
    t.estado.quitar(OTRA);
    ventana::aplicar(&v, &t.inst(), Idioma::Es, Apertura::Simple);
    assert_eq!(v.get_elegida(), id(UNA));
    assert_eq!(v.get_elegida_indice(), 0);
}

// ---------------------------------------------------------------------------
// Gráfica: ejes, franja y cuello de botella
// ---------------------------------------------------------------------------

#[test]
fn la_grafica_tiene_ejes_con_valores_redondos() {
    let v = ventana_con(&dos_copias().inst(), Apertura::ConGrafica);
    let g = v.get_grafica();
    assert_eq!(g.unidad, "MB/s");
    assert!(!g.linea.is_empty());
    assert!(g.hay_punto);
    assert_eq!(g.valor_punto, "85,3\u{a0}MB/s");
    let eje: Vec<(String, f32)> = v
        .get_grafica_eje()
        .iter()
        .map(|e| (e.texto.to_string(), e.fraccion))
        .collect();
    let textos: Vec<&str> = eje.iter().map(|(t, _)| t.as_str()).collect();
    assert_eq!(textos, ["100", "80", "60", "40", "20", "0"]);
    assert_eq!(eje.first().map(|e| e.1), Some(0.0));
    assert_eq!(eje.last().map(|e| e.1), Some(1.0));
    // Con la otra copia, su escala.
    ventana::elegir(&v, &id(OTRA));
    let textos: Vec<String> = v
        .get_grafica_eje()
        .iter()
        .map(|e| e.texto.to_string())
        .collect();
    assert_eq!(textos, ["40", "30", "20", "10", "0"]);
    comun::uno(&v, "Gráfico de velocidad", AccessibleRole::Image);
}

#[test]
fn la_franja_dice_que_frenaba_en_cada_tramo() {
    let mut t = Traza::nueva();
    t.ev(UNA, inicio(UNA, "/media/USB"));
    t.estado.mostrar_grafico(UNA, true);
    for i in 0..4 {
        t.ev(
            UNA,
            progreso(i * 1000, 50_000_000, Some(Limitante::DiscoOrigen)),
        );
    }
    for i in 4..8 {
        t.ev(
            UNA,
            progreso(i * 1000, 30_000_000, Some(Limitante::DiscoDestino)),
        );
    }
    for i in 8..10 {
        t.ev(
            UNA,
            progreso(i * 1000, 5_000_000, Some(Limitante::PorFichero)),
        );
    }
    let v = ventana_con(&t.inst(), Apertura::ConGrafica);
    let tramos: Vec<(String, i32, f32, f32)> = v
        .get_grafica_tramos()
        .iter()
        .map(|t| (t.nombre.to_string(), t.tipo, t.desde, t.hasta))
        .collect();
    let nombres: Vec<(&str, i32)> = tramos.iter().map(|t| (t.0.as_str(), t.1)).collect();
    assert_eq!(
        nombres,
        [("Origen", 1), ("Destino", 2), ("Muchos pequeños", 3)],
        "{tramos:?}"
    );
    for par in tramos.windows(2) {
        assert!(par[0].3 <= par[1].2, "tramos solapados: {tramos:?}");
    }
    assert!(tramos.iter().all(|t| t.2 >= 0.0 && t.3 <= 1.0 && t.2 < t.3));
    // Ahora frena «por fichero»: es la casilla resaltada.
    assert!(comun::existe(&v, "Por fichero: —, es lo que frena"));
    assert!(comun::existe(&v, "Origen lee: —"));
    assert!(comun::existe(&v, "Destino escribe: —"));
}

#[test]
fn la_casilla_resaltada_sigue_al_cuello_de_botella() {
    let v = ventana_con(&dos_copias().inst(), Apertura::ConGrafica);
    assert!(comun::existe(&v, "Destino escribe: —, es lo que frena"));
    assert!(comun::existe(&v, "Origen lee: —"));
    ventana::elegir(&v, &id(OTRA));
    assert!(comun::existe(&v, "Origen lee: —, es lo que frena"));
    assert!(comun::existe(&v, "Destino escribe: —"));
}

#[test]
fn la_grafica_no_se_calcula_si_no_se_ve() {
    let t = dos_copias();
    // Sin mostrar la ventana: nada.
    let v = comun::ventana();
    conectar(&v);
    ventana::aplicar(&v, &t.inst(), Idioma::Es, Apertura::ConGrafica);
    assert!(v.get_grafica().linea.is_empty());
    assert_eq!(v.get_grafica_eje().row_count(), 0);
    // Con la ventana a la vista, sí.
    comun::mostrar(&v);
    ventana::aplicar(&v, &t.inst(), Idioma::Es, Apertura::ConGrafica);
    assert!(!v.get_grafica().linea.is_empty());
    // Plegada no se pide al puente.
    assert!(ventana::grafica_pedida(&v).is_some());
    let i = id(UNA);
    ventana::desplegar(&v, &i, copyza_app::Desplegable::Grafica, false);
    assert_eq!(ventana::grafica_pedida(&v), None);
    // Abierta como «Simple», tampoco.
    let w = ventana_con(&t.inst(), Apertura::Simple);
    assert_eq!(ventana::grafica_pedida(&w), None);
    assert!(w.get_grafica().linea.is_empty());
}

#[test]
fn una_copia_nueva_se_abre_como_dicen_los_ajustes() {
    let mut t = Traza::nueva();
    t.ev(UNA, inicio(UNA, "/media/USB"));
    let v = ventana_con(&t.inst(), Apertura::ConGraficaYCola);
    let f = v.get_tarjetas().row_data(0).expect("fila");
    assert!(f.grafica_abierta && f.cola_abierta && !f.tecnicos_abierto);
    t.ev(OTRA, inicio(OTRA, "/mnt/NAS"));
    ventana::aplicar(&v, &t.inst(), Idioma::Es, Apertura::Simple);
    let filas: Vec<_> = v.get_tarjetas().iter().collect();
    assert!(filas[0].grafica_abierta, "la de antes no cambia");
    assert!(!filas[1].grafica_abierta && !filas[1].cola_abierta);
    // La copia nueva pasa a ser la elegida.
    assert_eq!(v.get_elegida(), id(OTRA));
}

#[test]
fn en_cola_el_detalle_dice_por_que_espera() {
    let mut t = Traza::nueva();
    t.ev(UNA, inicio(UNA, "/media/USB")).ev(
        UNA,
        CuerpoEvento::Estado {
            estado: EstadoTarea::EnCola,
            disco: None,
        },
    );
    let v = ventana_con(&t.inst(), Apertura::ConGrafica);
    let f = v.get_tarjetas().row_data(0).expect("fila");
    assert!(f.en_cola);
    assert!(
        f.en_espera.contains("Hacerlas a la vez sería más lento"),
        "{}",
        f.en_espera
    );
    assert!(comun::existe(&v, &f.en_espera));
    // En cola no hay gráfica que dibujar.
    assert!(!comun::existe(&v, "Gráfico de velocidad"));
}

// ---------------------------------------------------------------------------
// Accesibilidad
// ---------------------------------------------------------------------------

#[test]
fn todo_lo_interactivo_tiene_nombre_en_la_ventana_nueva() {
    let v = ventana_con(&dos_copias().inst(), Apertura::ConGraficaYCola);
    for (pantalla, tecla) in ['1', '2', '3'].into_iter().enumerate() {
        combo(&v, &[CONTROL, tecla]);
        comun::avanzar(16);
        for e in comun::interactivos(&v) {
            let nombre = e.accessible_label().unwrap_or_default();
            assert!(
                !nombre.trim().is_empty(),
                "pestaña {pantalla}: {:?} con rol {:?} sin nombre",
                e.id(),
                e.accessible_role()
            );
        }
    }
    combo(&v, &[CONTROL, '1']);
    // Los interruptores dicen si están abiertos.
    let g = comun::uno(&v, "Gráfica de velocidad", AccessibleRole::Button);
    assert_eq!(g.accessible_expanded(), Some(true));
    let d = comun::uno(&v, "Detalles técnicos", AccessibleRole::Button);
    assert_eq!(d.accessible_expanded(), Some(false));
}

fn lineal(c: u8) -> f64 {
    let c = f64::from(c) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn contraste(a: Color, b: Color) -> f64 {
    let l = |c: Color| {
        0.2126 * lineal(c.red()) + 0.7152 * lineal(c.green()) + 0.0722 * lineal(c.blue())
    };
    let (la, lb) = (l(a), l(b));
    let (claro, oscuro) = if la > lb { (la, lb) } else { (lb, la) };
    (claro + 0.05) / (oscuro + 0.05)
}

#[test]
fn los_colores_nuevos_tienen_contraste_en_claro_y_en_oscuro() {
    for esquema in [Esquema::Claro, Esquema::Oscuro] {
        let v = comun::ventana();
        let t = v.global::<Tema<'_>>();
        t.set_esquema(esquema);
        // La barra de los pequeños frente a su pista y al fondo.
        for (n, f) in [("pista", t.get_pista()), ("superficie", t.get_superficie())] {
            let r = contraste(t.get_pequenos(), f);
            assert!(r >= 3.0, "{esquema:?}: pequeños sobre {n} {r:.2}:1");
        }
        // El texto de la franja sobre cada color de tramo.
        for (n, c) in [
            ("acento", t.get_acento()),
            ("aviso", t.get_aviso()),
            ("pequenos", t.get_pequenos()),
            ("texto-secundario", t.get_texto_secundario()),
        ] {
            let r = contraste(t.get_sobre_tramo(), c);
            assert!(
                r >= 4.5,
                "{esquema:?}: texto de la franja sobre {n} {r:.2}:1"
            );
        }
        // El texto sobre la barra de pestañas y la columna.
        for (n, f) in [
            ("barra-superior", t.get_barra_superior()),
            ("columna", t.get_columna()),
        ] {
            for (nt, c) in [
                ("texto", t.get_texto()),
                ("texto-secundario", t.get_texto_secundario()),
                ("acento", t.get_acento()),
            ] {
                let r = contraste(c, f);
                assert!(r >= 4.5, "{esquema:?}: {nt} sobre {n} {r:.2}:1");
            }
        }
    }
}
