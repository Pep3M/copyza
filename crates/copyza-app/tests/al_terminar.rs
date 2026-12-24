// SPDX-License-Identifier: GPL-3.0-or-later

//! «Al terminar» (fase3 §7.H) con el escritorio falso: nada de aquí expulsa,
//! suspende ni apaga de verdad. Primero, el [`Gestor`] solo (cuándo se hace
//! cada cosa); después, el panel sin pantalla y con el tiempo simulado.

mod comun;

use std::path::PathBuf;
use std::sync::Arc;

use copyza_app::VentanaPrincipal;
use copyza_app::al_terminar::{self, AccionEquipo, Gestor, Modo, Orden, SEGUNDOS_CUENTA};
use copyza_app::escritorio::{ErrorEscritorio, EscritorioFalso, Llamada};
use copyza_core::{
    ClaseDisco, CuerpoEvento, DiscoFisico, DiscosRuta, ErrorCopia, EstadoTarea, Etapa, Evento,
    IdTarea, Informe, Operacion, Resultado, ResumenAcciones, ResumenVistaPrevia, RutaEvento,
    VERSION_EVENTOS,
};
use copyza_vista::{AlTerminar, EstadoTareas, Idioma};
use i_slint_backend_testing::AccessibleRole;
use slint::ComponentHandle;

const A: IdTarea = IdTarea(1);
const B: IdTarea = IdTarea(2);
const C: IdTarea = IdTarea(3);

fn disco(id: &str, extraible: bool) -> DiscosRuta {
    let clase = if extraible {
        ClaseDisco::Usb
    } else {
        ClaseDisco::Nvme
    };
    let mut d = DiscoFisico::nuevo(id, clase);
    d.extraible = extraible;
    d.modelo = Some(format!("Disco {id}"));
    DiscosRuta {
        sistema_ficheros: None,
        discos: vec![d],
    }
}

/// Tareas simuladas: pliega eventos como hace el puente.
struct Copias {
    estado: EstadoTareas,
    seq: u64,
}

impl Copias {
    fn nuevas() -> Self {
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
            ms: self.seq * 100,
            cuerpo,
        };
        self.estado.plegar(id, &e);
        self
    }

    fn empieza(&mut self, id: IdTarea, origen: DiscosRuta, destino: DiscosRuta) -> &mut Self {
        self.ev(
            id,
            CuerpoEvento::Inicio {
                id_tarea: format!("{:016x}", id.0),
                operacion: Operacion::Copiar,
                origenes: vec![RutaEvento(PathBuf::from("/home/ana/fotos"))],
                destino: RutaEvento(ruta(id)),
                reanudada: false,
                backend: "std".to_owned(),
                hilos: 1,
                diario: None,
                discos_origenes: vec![origen],
                discos_destino: Some(destino),
            },
        )
    }

    /// Una copia del disco interno al USB «usb».
    fn al_usb(&mut self, id: IdTarea) -> &mut Self {
        self.empieza(id, disco("interno", false), disco("usb", true))
    }

    /// Una copia dentro del disco interno.
    fn interna(&mut self, id: IdTarea) -> &mut Self {
        self.empieza(id, disco("interno", false), disco("interno", false))
    }

    fn estado(&mut self, id: IdTarea, estado: EstadoTarea) -> &mut Self {
        self.ev(
            id,
            CuerpoEvento::Estado {
                estado,
                disco: None,
            },
        )
    }

    fn acaba(&mut self, id: IdTarea, resultado: Resultado, errores: Vec<ErrorCopia>) -> &mut Self {
        self.ev(
            id,
            CuerpoEvento::Fin(Informe {
                id_tarea: format!("{:016x}", id.0),
                resultado,
                estado: EstadoTarea::Terminada,
                inicio_ms: 0,
                duracion_ms: 1,
                ficheros: 1,
                bytes: 1,
                bytes_verificados: 0,
                velocidad_media: 1,
                acciones: ResumenAcciones::default(),
                avisos: 0,
                errores,
            }),
        )
    }

    fn bien(&mut self, id: IdTarea) -> &mut Self {
        self.acaba(id, Resultado::Completada, Vec::new())
    }

    fn mal(&mut self, id: IdTarea) -> &mut Self {
        self.acaba(id, Resultado::CompletadaConErrores, vec![un_error()])
    }

    fn mirar(&self, g: &mut Gestor) -> Vec<Orden> {
        g.observar(&self.estado.instantanea())
    }
}

fn un_error() -> ErrorCopia {
    let e = copyza_io::ErrorIo::sistema(
        copyza_io::Operacion::Leer,
        "/home/ana/fotos/a.jpg",
        std::io::Error::other("prueba"),
    );
    ErrorCopia::desde_io(Etapa::Copia, "/home/ana/fotos/a.jpg".into(), None, &e, 1)
}

fn ruta(id: IdTarea) -> PathBuf {
    PathBuf::from(format!("/media/destino{}", id.0))
}

fn gestor(por_defecto: AlTerminar) -> Gestor {
    Gestor::nuevo(por_defecto, Idioma::Es)
}

/// Lo que se le pide al sistema, sin las notificaciones.
fn acciones(ordenes: Vec<Orden>) -> Vec<Orden> {
    ordenes
        .into_iter()
        .filter(|o| !matches!(o, Orden::Notificar(_)))
        .collect()
}

fn expulsar(id: IdTarea) -> Orden {
    Orden::Expulsar {
        ruta: ruta(id),
        nombre: "Disco usb".into(),
    }
}

/// Deja pasar `n` segundos y devuelve lo que se ordenó.
fn segundos(g: &mut Gestor, n: u32) -> Vec<Orden> {
    (0..n).filter_map(|_| g.segundo()).collect()
}

// ---- Expulsar ----

#[test]
fn expulsa_tras_el_fin_y_una_sola_vez() {
    let mut g = gestor(AlTerminar::Expulsar);
    let mut c = Copias::nuevas();
    assert_eq!(c.al_usb(A).mirar(&mut g), []);
    assert_eq!(c.bien(A).mirar(&mut g), [expulsar(A)]);
    assert_eq!(c.mirar(&mut g), []);
}

#[test]
fn expulsar_espera_a_todas_las_copias_que_usan_el_disco() {
    let mut g = gestor(AlTerminar::Expulsar);
    let mut c = Copias::nuevas();
    // B escribe en el USB y C lee de él.
    c.al_usb(A)
        .al_usb(B)
        .empieza(C, disco("usb", true), disco("interno", false));
    c.mirar(&mut g);
    assert_eq!(c.bien(A).mirar(&mut g), []);
    // Cerrar la tarjeta de A no olvida lo que pidió.
    c.estado.quitar(A);
    assert_eq!(c.bien(B).mirar(&mut g), []);
    assert_eq!(c.bien(C).mirar(&mut g), [expulsar(A)]);
}

#[test]
fn una_copia_en_otro_disco_no_retrasa_la_expulsion() {
    let mut g = gestor(AlTerminar::Expulsar);
    let mut c = Copias::nuevas();
    c.al_usb(A).interna(B).mirar(&mut g);
    assert_eq!(c.bien(A).mirar(&mut g), [expulsar(A)]);
}

#[test]
fn una_copia_de_discos_desconocidos_hace_esperar() {
    let mut g = gestor(AlTerminar::Expulsar);
    let mut c = Copias::nuevas();
    c.al_usb(A).estado(B, EstadoTarea::EnCurso).mirar(&mut g);
    assert_eq!(c.bien(A).mirar(&mut g), []);
    assert_eq!(c.interna(B).mirar(&mut g), [expulsar(A)]);
}

#[test]
fn solo_se_ofrece_y_se_hace_con_un_disco_extraible() {
    let mut g = gestor(AlTerminar::Expulsar);
    let mut c = Copias::nuevas();
    let mut dos = disco("usb", true);
    dos.discos.extend(disco("otro", true).discos);
    c.interna(A)
        .empieza(B, disco("interno", false), dos)
        .al_usb(C)
        .mirar(&mut g);
    let ofrece: Vec<_> = g.vista().filas.iter().map(|f| f.expulsable).collect();
    assert_eq!(ofrece, [false, false, true]);
    assert_eq!(g.vista().filas[0].accion, AlTerminar::Notificar);
    assert_eq!(c.bien(A).bien(B).mirar(&mut g), []);
}

#[test]
fn con_errores_o_cancelada_no_se_expulsa() {
    let mut g = gestor(AlTerminar::Expulsar);
    let mut c = Copias::nuevas();
    c.al_usb(A).al_usb(B).mirar(&mut g);
    let ordenes = c.mal(A).mirar(&mut g);
    assert!(matches!(ordenes.as_slice(), [Orden::Notificar(n)]
        if n.cuerpo.contains("terminó con errores")));
    c.acaba(B, Resultado::Cancelada, Vec::new());
    assert_eq!(c.mirar(&mut g), []);
}

#[test]
fn la_eleccion_es_por_copia() {
    let mut g = gestor(AlTerminar::Notificar);
    let mut c = Copias::nuevas();
    c.al_usb(A)
        .empieza(B, disco("interno", false), disco("otro", true))
        .mirar(&mut g);
    g.elegir_tarea(A, AlTerminar::Expulsar);
    assert_eq!(g.accion(A), AlTerminar::Expulsar);
    assert_eq!(g.accion(B), AlTerminar::Notificar);
    assert_eq!(c.bien(A).bien(B).mirar(&mut g), [expulsar(A)]);
}

#[test]
fn si_el_sistema_se_niega_se_dice_el_motivo_y_no_se_reintenta() {
    let mut g = gestor(AlTerminar::Expulsar);
    let mut c = Copias::nuevas();
    c.al_usb(A).bien(A).mirar(&mut g);
    let o = g.expulsado(
        "Disco usb",
        Err(ErrorEscritorio::Rechazado("lo usa Fotos".into())),
    );
    assert!(matches!(o, Orden::Notificar(n)
        if n.cuerpo == "No se pudo expulsar «Disco usb»: lo usa Fotos"));
    assert_eq!(c.mirar(&mut g), []);
    assert_eq!(segundos(&mut g, 200), []);
}

// ---- Suspender y apagar ----

#[test]
fn apaga_tras_la_cuenta_atras_y_solo_una_vez() {
    let mut g = gestor(AlTerminar::Notificar);
    let mut c = Copias::nuevas();
    c.interna(A).mirar(&mut g);
    g.elegir_equipo(AccionEquipo::Apagar);
    let ordenes = c.bien(A).mirar(&mut g);
    assert!(matches!(ordenes.as_slice(), [Orden::Notificar(n)]
        if n.cuerpo.contains("se apagará en 60 s")));
    assert_eq!(g.vista().cuenta, Some(SEGUNDOS_CUENTA));
    assert_eq!(segundos(&mut g, SEGUNDOS_CUENTA - 1), []);
    assert_eq!(g.vista().cuenta, Some(1));
    assert_eq!(g.segundo(), Some(Orden::Equipo(AccionEquipo::Apagar)));
    // La siguiente copia no apaga nada.
    c.interna(B).mirar(&mut g);
    assert_eq!(c.bien(B).mirar(&mut g), []);
    assert_eq!(segundos(&mut g, 200), []);
}

#[test]
fn cancelar_la_cuenta_atras() {
    let mut g = gestor(AlTerminar::Notificar);
    let mut c = Copias::nuevas();
    c.interna(A).mirar(&mut g);
    g.elegir_equipo(AccionEquipo::Suspender);
    c.bien(A).mirar(&mut g);
    segundos(&mut g, 59);
    g.cancelar_cuenta();
    assert_eq!(segundos(&mut g, 200), []);
    assert_eq!(c.mirar(&mut g), []);
    assert_eq!(g.vista().equipo, AccionEquipo::Nada);
}

#[test]
fn no_mientras_quede_una_sin_terminar() {
    for estado in [
        EstadoTarea::EsperandoDecisiones,
        EstadoTarea::Pausada,
        EstadoTarea::EnCola,
        EstadoTarea::SinEspacio,
        EstadoTarea::EnCurso,
    ] {
        let mut g = gestor(AlTerminar::Notificar);
        let mut c = Copias::nuevas();
        c.interna(A).interna(B).estado(B, estado).mirar(&mut g);
        g.elegir_equipo(AccionEquipo::Apagar);
        assert_eq!(c.bien(A).mirar(&mut g), [], "{estado:?}");
        assert_eq!(segundos(&mut g, 200), [], "{estado:?}");
        // Cuando por fin termina, empieza la cuenta.
        c.bien(B).mirar(&mut g);
        assert!(g.contando(), "{estado:?}");
    }
}

#[test]
fn no_si_alguna_termino_con_errores() {
    let mut g = gestor(AlTerminar::Notificar);
    let mut c = Copias::nuevas();
    c.interna(A).interna(B).mirar(&mut g);
    g.elegir_equipo(AccionEquipo::Suspender);
    c.mal(A).mirar(&mut g);
    let ordenes = c.bien(B).mirar(&mut g);
    assert!(matches!(ordenes.as_slice(), [Orden::Notificar(n)]
        if n.cuerpo.contains("no se suspende")));
    assert_eq!(segundos(&mut g, 200), []);
    assert_eq!(g.vista().equipo, AccionEquipo::Nada);
}

#[test]
fn los_ficheros_saltados_no_son_errores() {
    let mut g = gestor(AlTerminar::Notificar);
    let mut c = Copias::nuevas();
    c.interna(A).mirar(&mut g);
    g.elegir_equipo(AccionEquipo::Suspender);
    // El motor da «con errores» si se saltó algún fichero que ya existía.
    c.acaba(A, Resultado::CompletadaConErrores, Vec::new());
    c.mirar(&mut g);
    assert!(g.contando());
}

#[test]
fn canceladas() {
    // Una cancelada no impide apagar si otra terminó bien…
    let mut g = gestor(AlTerminar::Notificar);
    let mut c = Copias::nuevas();
    c.interna(A).interna(B).mirar(&mut g);
    g.elegir_equipo(AccionEquipo::Apagar);
    c.acaba(A, Resultado::Cancelada, Vec::new());
    c.bien(B).mirar(&mut g);
    assert!(g.contando());
    // … pero si se cancelan todas, no se apaga.
    let mut g = gestor(AlTerminar::Notificar);
    let mut c = Copias::nuevas();
    c.interna(A).mirar(&mut g);
    g.elegir_equipo(AccionEquipo::Apagar);
    c.acaba(A, Resultado::Cancelada, Vec::new());
    c.mirar(&mut g);
    assert!(!g.contando());
}

#[test]
fn una_vista_previa_no_cuenta_como_copia() {
    let mut g = gestor(AlTerminar::Expulsar);
    let mut c = Copias::nuevas();
    c.al_usb(A).mirar(&mut g);
    g.elegir_equipo(AccionEquipo::Apagar);
    c.ev(A, CuerpoEvento::VistaPrevia(ResumenVistaPrevia::default()))
        .bien(A);
    assert_eq!(c.mirar(&mut g), []);
    assert!(!g.contando());
}

#[test]
fn una_copia_nueva_detiene_la_cuenta_y_luego_vuelve_a_empezar() {
    let mut g = gestor(AlTerminar::Notificar);
    let mut c = Copias::nuevas();
    c.interna(A).mirar(&mut g);
    g.elegir_equipo(AccionEquipo::Apagar);
    c.bien(A).mirar(&mut g);
    segundos(&mut g, 50);
    c.interna(B).mirar(&mut g);
    assert!(!g.contando());
    assert_eq!(segundos(&mut g, 200), []);
    c.bien(B).mirar(&mut g);
    assert_eq!(g.vista().cuenta, Some(SEGUNDOS_CUENTA));
}

#[test]
fn la_cuenta_espera_a_que_se_expulse_el_disco() {
    let mut g = gestor(AlTerminar::Expulsar);
    let mut c = Copias::nuevas();
    c.al_usb(A).mirar(&mut g);
    g.elegir_equipo(AccionEquipo::Apagar);
    assert_eq!(acciones(c.bien(A).mirar(&mut g)), [expulsar(A)]);
    assert_eq!(segundos(&mut g, 100), []);
    g.expulsado("Disco usb", Ok(()));
    assert_eq!(g.segundo(), Some(Orden::Equipo(AccionEquipo::Apagar)));
}

#[test]
fn sin_copias_en_marcha_no_se_puede_elegir() {
    let mut g = gestor(AlTerminar::Notificar);
    let mut c = Copias::nuevas();
    c.interna(A).bien(A).mirar(&mut g);
    g.elegir_equipo(AccionEquipo::Apagar);
    assert_eq!(g.vista().equipo, AccionEquipo::Nada);
}

// ---- La ventana ----

fn ventana(falso: &Arc<EscritorioFalso>, por_defecto: AlTerminar) -> VentanaPrincipal {
    let v = comun::ventana();
    v.window().set_size(slint::LogicalSize::new(560.0, 900.0));
    al_terminar::conectar(&v, falso.clone(), por_defecto, Idioma::Es, Modo::EnElActo);
    comun::mostrar(&v);
    v
}

fn pulsar(v: &VentanaPrincipal, nombre: &str) {
    comun::uno(v, nombre, AccessibleRole::Button).invoke_accessible_default_action();
}

/// Las llamadas al sistema, sin las notificaciones.
fn llamadas(falso: &EscritorioFalso) -> Vec<Llamada> {
    falso
        .llamadas()
        .into_iter()
        .filter(|l| !matches!(l, Llamada::Notificar(_)))
        .collect()
}

#[test]
fn en_la_ventana_fin_cuenta_atras_y_accion() {
    let falso = Arc::new(EscritorioFalso::nuevo());
    let v = ventana(&falso, AlTerminar::Notificar);
    assert!(!comun::existe(&v, "Al terminar…"));
    let mut c = Copias::nuevas();
    al_terminar::observar(&v, &c.al_usb(A).estado.instantanea());
    pulsar(&v, "Al terminar…");
    pulsar(&v, "Al terminar destino1: expulsar el disco");
    pulsar(&v, "Cuando terminen todas: apagar el equipo");
    assert!(comun::existe(&v, "Al terminar: apagar"));
    assert_eq!(al_terminar::accion(A), Some(AlTerminar::Expulsar));
    for e in comun::interactivos(&v) {
        assert!(e.accessible_label().is_some_and(|l| !l.is_empty()));
    }
    assert_eq!(falso.llamadas(), []);

    al_terminar::observar(&v, &c.bien(A).estado.instantanea());
    assert_eq!(llamadas(&falso), [Llamada::Expulsar(ruta(A))]);
    assert!(comun::existe(&v, "Ya puedes desconectar «Disco usb»."));
    assert!(comun::existe(&v, "El equipo se apagará en 60 s"));
    for _ in 0..59 {
        comun::avanzar(1000);
    }
    assert!(comun::existe(&v, "El equipo se apagará en 1 s"));
    assert_eq!(llamadas(&falso).len(), 1);
    comun::avanzar(1000);
    assert_eq!(
        llamadas(&falso),
        [Llamada::Expulsar(ruta(A)), Llamada::Apagar]
    );
    // El reloj se ha parado: no se repite.
    for _ in 0..120 {
        comun::avanzar(1000);
    }
    assert_eq!(llamadas(&falso).len(), 2);
}

#[test]
fn en_la_ventana_se_cancela() {
    let falso = Arc::new(EscritorioFalso::nuevo());
    let v = ventana(&falso, AlTerminar::Notificar);
    let mut c = Copias::nuevas();
    al_terminar::observar(&v, &c.interna(A).estado.instantanea());
    pulsar(&v, "Al terminar…");
    assert!(!comun::existe(
        &v,
        "Al terminar destino1: expulsar el disco"
    ));
    pulsar(&v, "Cuando terminen todas: suspender el equipo");
    al_terminar::observar(&v, &c.bien(A).estado.instantanea());
    comun::avanzar(1000);
    pulsar(&v, "Cancelar la suspensión");
    assert!(!comun::existe(&v, "Cancelar la suspensión"));
    for _ in 0..120 {
        comun::avanzar(1000);
    }
    assert_eq!(llamadas(&falso), []);
}

#[test]
fn en_la_ventana_un_disco_ocupado() {
    let falso = Arc::new(
        EscritorioFalso::nuevo()
            .con_error_al_expulsar(ErrorEscritorio::Rechazado("lo usa Fotos".into())),
    );
    let v = ventana(&falso, AlTerminar::Expulsar);
    let mut c = Copias::nuevas();
    al_terminar::observar(&v, &c.al_usb(A).bien(A).estado.instantanea());
    al_terminar::observar(&v, &c.estado.instantanea());
    assert_eq!(llamadas(&falso), [Llamada::Expulsar(ruta(A))]);
    let motivo = "No se pudo expulsar «Disco usb»: lo usa Fotos";
    assert!(comun::existe(&v, motivo));
    assert!(
        falso
            .llamadas()
            .iter()
            .any(|l| matches!(l, Llamada::Notificar(n) if n.cuerpo == motivo))
    );
}

#[test]
fn con_nada_la_bandeja_no_notifica_el_fin_de_esa_copia() {
    let falso = Arc::new(EscritorioFalso::nuevo());
    let v = ventana(&falso, AlTerminar::Notificar);
    let mut c = Copias::nuevas();
    al_terminar::observar(&v, &c.interna(A).interna(B).estado.instantanea());
    pulsar(&v, "Al terminar…");
    pulsar(&v, "Al terminar destino1: nada");
    let mut bandeja =
        copyza_app::bandeja::Observador::nuevo(falso.clone(), Idioma::Es, AlTerminar::Notificar);
    let fin = c.bien(A).bien(B).estado.instantanea();
    bandeja.observar(&fin);
    al_terminar::observar(&v, &fin);
    let notificadas: Vec<String> = falso
        .llamadas()
        .into_iter()
        .filter_map(|l| match l {
            Llamada::Notificar(n) => Some(n.cuerpo),
            _ => None,
        })
        .collect();
    assert_eq!(notificadas.len(), 1, "{notificadas:?}");
    assert!(notificadas[0].contains("destino2"), "{notificadas:?}");
}

// --- R7: «cuando terminen todas» de los Ajustes ---
#[test]
fn lo_de_los_ajustes_vale_en_cada_tanda_nueva_y_se_puede_cancelar() {
    let mut g = gestor(AlTerminar::Notificar);
    let mut c = Copias::nuevas();
    // Con una copia en marcha, el cambio no toca la tanda que va.
    c.interna(A).mirar(&mut g);
    g.fijar_por_defecto(AlTerminar::Nada, AccionEquipo::Apagar);
    assert_eq!(g.vista().equipo, AccionEquipo::Nada);
    assert_eq!(g.accion(A), AlTerminar::Notificar);
    c.bien(A).mirar(&mut g);
    assert!(!g.contando());
    // La tanda siguiente empieza con «apagar» y su cuenta atrás.
    c.interna(B).mirar(&mut g);
    assert_eq!(g.vista().equipo, AccionEquipo::Apagar);
    assert_eq!(g.accion(B), AlTerminar::Nada);
    let ordenes = c.bien(B).mirar(&mut g);
    assert!(matches!(ordenes.as_slice(), [Orden::Notificar(n)]
        if n.cuerpo.contains("se apagará en 60 s")));
    g.cancelar_cuenta();
    assert_eq!(segundos(&mut g, 200), []);
    // Cancelada, la siguiente tanda vuelve a empezar con lo de los Ajustes,
    // y elegir «Nada» en el panel la deja sin apagar.
    c.interna(C).mirar(&mut g);
    assert_eq!(g.vista().equipo, AccionEquipo::Apagar);
    g.elegir_equipo(AccionEquipo::Nada);
    c.bien(C).mirar(&mut g);
    assert_eq!(segundos(&mut g, 200), []);
}
// --- fin R7 ---
