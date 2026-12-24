// SPDX-License-Identifier: GPL-3.0-or-later

//! Bandeja, vigilia y notificaciones con el escritorio falso (fase3 §7.G):
//! secuencias de estados como las que pliega el puente, sin pantalla ni D-Bus.

use std::path::PathBuf;
use std::sync::Arc;

use copyza_app::bandeja::{AlCerrar, Observador};
use copyza_app::escritorio::{EscritorioFalso, IconoBandeja, Llamada};
use copyza_core::{
    CuerpoEvento, ErrorCopia, EstadoTarea, Evento, Fase, IdTarea, Informe, MetricasMotor,
    Operacion, Progreso, Resultado, ResumenAcciones, RutaEvento, VERSION_EVENTOS,
};
use copyza_vista::ajustes::AlTerminar;
use copyza_vista::{EstadoTareas, Idioma};

const A: IdTarea = IdTarea(1);
const B: IdTarea = IdTarea(2);

struct Banco {
    escritorio: Arc<EscritorioFalso>,
    observador: Observador,
    estado: EstadoTareas,
    seq: u64,
    vistas: usize,
}

impl Banco {
    fn con(escritorio: EscritorioFalso, al_terminar: AlTerminar) -> Self {
        let escritorio = Arc::new(escritorio);
        Self {
            observador: Observador::nuevo(escritorio.clone(), Idioma::Es, al_terminar),
            escritorio,
            estado: EstadoTareas::nuevo(),
            seq: 0,
            vistas: 0,
        }
    }

    fn nuevo() -> Self {
        Self::con(EscritorioFalso::nuevo(), AlTerminar::Notificar)
    }

    /// Pliega un evento, lo observa y devuelve las llamadas nuevas.
    fn ev(&mut self, id: IdTarea, cuerpo: CuerpoEvento) -> Vec<Llamada> {
        self.seq += 1;
        self.estado.plegar(
            id,
            &Evento {
                v: VERSION_EVENTOS,
                seq: self.seq,
                ms: self.seq * 600,
                cuerpo,
            },
        );
        self.mirar()
    }

    fn mirar(&mut self) -> Vec<Llamada> {
        self.observador.observar(&self.estado.instantanea());
        self.nuevas()
    }

    fn nuevas(&mut self) -> Vec<Llamada> {
        let todas = self.escritorio.llamadas();
        let nuevas = todas.iter().skip(self.vistas).cloned().collect();
        self.vistas = todas.len();
        nuevas
    }
}

fn inicio(destino: &str) -> CuerpoEvento {
    CuerpoEvento::Inicio {
        id_tarea: String::new(),
        operacion: Operacion::Copiar,
        origenes: vec![RutaEvento(PathBuf::from("/home/ana/fotos"))],
        destino: RutaEvento(PathBuf::from(destino)),
        reanudada: false,
        backend: "std".to_owned(),
        hilos: 1,
        diario: None,
        discos_origenes: Vec::new(),
        discos_destino: None,
    }
}

fn progreso(hechos: u64, restante_s: Option<u64>, conflictos: u64) -> CuerpoEvento {
    CuerpoEvento::Progreso(Progreso {
        capacidad_lectura: None,
        capacidad_escritura: None,
        coste_por_fichero: None,
        reparto: Vec::new(),
        fase: Fase::Copiando,
        bytes_hechos: hechos,
        bytes_total: 1000,
        ficheros_hechos: 1,
        ficheros_total: 3,
        total_definitivo: true,
        bytes_verificados: 0,
        velocidad: 10,
        restante_s,
        restante_minimo_s: None,
        limita: None,
        fichero_actual: None,
        errores: 0,
        conflictos_pendientes: conflictos,
        motor: MetricasMotor::default(),
    })
}

fn estado(estado: EstadoTarea) -> CuerpoEvento {
    CuerpoEvento::Estado {
        estado,
        disco: None,
    }
}

fn fin(resultado: Resultado, errores: Vec<ErrorCopia>) -> CuerpoEvento {
    CuerpoEvento::Fin(Informe {
        id_tarea: String::new(),
        resultado,
        estado: EstadoTarea::Terminada,
        inicio_ms: 0,
        duracion_ms: 5_000,
        ficheros: 1_234,
        bytes: 12_400_000_000,
        bytes_verificados: 0,
        velocidad_media: 1,
        acciones: ResumenAcciones::default(),
        avisos: 0,
        errores,
    })
}

fn bandejas(l: &[Llamada]) -> Vec<(String, IconoBandeja)> {
    l.iter()
        .filter_map(|l| match l {
            Llamada::Bandeja(e) => Some((e.descripcion.replace('\u{a0}', " "), e.icono)),
            _ => None,
        })
        .collect()
}

fn avisos(l: &[Llamada]) -> Vec<(String, String)> {
    l.iter()
        .filter_map(|l| match l {
            Llamada::Notificar(n) => Some((n.titulo.clone(), n.cuerpo.replace('\u{a0}', " "))),
            _ => None,
        })
        .collect()
}

/// `Some(true)` si la vigilia se tomó, `Some(false)` si se soltó.
fn vigilia(l: &[Llamada]) -> Option<bool> {
    let v: Vec<bool> = l
        .iter()
        .filter_map(|l| match l {
            Llamada::ImpedirSuspension(_) => Some(true),
            Llamada::PermitirSuspension => Some(false),
            _ => None,
        })
        .collect();
    assert!(v.len() <= 1, "más de un cambio en una instantánea: {v:?}");
    v.first().copied()
}

fn una(descripcion: &str, icono: IconoBandeja) -> Vec<(String, IconoBandeja)> {
    vec![(descripcion.to_owned(), icono)]
}

#[test]
fn la_bandeja_recibe_el_porcentaje_y_el_estado() {
    let mut b = Banco::nuevo();
    let l = b.mirar();
    assert_eq!(bandejas(&l), una("Copyza", IconoBandeja::Reposo));

    b.ev(A, inicio("/media/USB"));
    let l = b.ev(A, progreso(420, Some(180), 0));
    assert_eq!(
        bandejas(&l),
        una("Copyza · 42 %, quedan unos 3 min", IconoBandeja::Copiando)
    );
    // Lo mismo otra vez no molesta al sistema.
    assert_eq!(b.mirar(), Vec::new());

    let l = b.ev(A, estado(EstadoTarea::Pausada));
    assert_eq!(
        bandejas(&l),
        una("Copyza · 42 %, en pausa", IconoBandeja::Copiando)
    );
    let l = b.ev(A, estado(EstadoTarea::SinEspacio));
    assert_eq!(
        bandejas(&l),
        una("Copyza · 42 %, el destino está lleno", IconoBandeja::Error)
    );
    let l = b.ev(A, estado(EstadoTarea::EsperandoDecisiones));
    assert_eq!(
        bandejas(&l),
        una(
            "Copyza · 42 %, 1 conflicto por decidir",
            IconoBandeja::EsperandoDecisiones
        )
    );
    let l = b.ev(A, fin(Resultado::Completada, Vec::new()));
    assert_eq!(bandejas(&l), una("Copyza", IconoBandeja::Reposo));
}

#[test]
fn con_dos_copias_suma_y_da_el_tiempo_de_la_mas_larga() {
    let mut b = Banco::nuevo();
    b.ev(A, inicio("/media/USB"));
    b.ev(A, progreso(200, Some(60), 0));
    b.ev(B, inicio("/media/OTRO"));
    let l = b.ev(B, progreso(400, Some(600), 0));
    assert_eq!(
        bandejas(&l),
        una("Copyza · 30 %, quedan unos 10 min", IconoBandeja::Copiando)
    );
    // Una fallida se ve aunque la otra siga; al cerrar su tarjeta, no.
    let l = b.ev(A, fin(Resultado::Fallida, Vec::new()));
    assert_eq!(
        bandejas(&l),
        una("Copyza · 40 %, quedan unos 10 min", IconoBandeja::Error)
    );
    b.estado.quitar(A);
    let l = b.mirar();
    assert_eq!(
        bandejas(&l).first().map(|b| b.1),
        Some(IconoBandeja::Copiando)
    );
}

#[test]
fn la_vigilia_solo_mientras_alguna_copia_avanza() {
    let mut b = Banco::nuevo();
    assert_eq!(vigilia(&b.mirar()), None);
    let l = b.ev(A, inicio("/media/USB"));
    assert_eq!(vigilia(&l), Some(true));
    assert_eq!(vigilia(&b.ev(A, progreso(1, None, 0))), None);
    for quieta in [
        EstadoTarea::Pausada,
        EstadoTarea::SinEspacio,
        EstadoTarea::EnCola,
        EstadoTarea::EsperandoDecisiones,
    ] {
        assert_eq!(vigilia(&b.ev(A, estado(quieta))), Some(false), "{quieta:?}");
        assert_eq!(
            vigilia(&b.ev(A, estado(EstadoTarea::EnCurso))),
            Some(true),
            "tras {quieta:?}"
        );
    }
    // Con dos, se suelta cuando ninguna avanza.
    assert_eq!(vigilia(&b.ev(B, inicio("/media/OTRO"))), None);
    let l = b.ev(A, fin(Resultado::Completada, Vec::new()));
    assert_eq!(vigilia(&l), None);
    let l = b.ev(B, fin(Resultado::Cancelada, Vec::new()));
    assert_eq!(vigilia(&l), Some(false));
}

#[test]
fn se_avisa_una_vez_al_terminar_y_al_esperar_decisiones() {
    let mut b = Banco::nuevo();
    b.ev(A, inicio("/media/USB"));
    let l = b.ev(A, estado(EstadoTarea::EsperandoDecisiones));
    assert_eq!(
        avisos(&l),
        vec![(
            "La copia te espera".to_owned(),
            "USB: Lo demás está hecho: falta decidir 1 conflicto".to_owned()
        )]
    );
    assert_eq!(avisos(&b.ev(A, progreso(500, None, 1))), Vec::new());
    b.ev(A, estado(EstadoTarea::EnCurso));
    let l = b.ev(A, fin(Resultado::Completada, Vec::new()));
    let a = avisos(&l);
    assert_eq!(a.len(), 1, "{a:?}");
    let (titulo, cuerpo) = &a[0];
    assert_eq!(titulo, "Copia terminada");
    assert!(
        cuerpo.starts_with("USB: ") && cuerpo.contains("234 ficheros, 12,4 GB en "),
        "{cuerpo}"
    );
    assert_eq!(b.mirar(), Vec::new());
}

#[test]
fn cada_resultado_dice_lo_suyo() {
    let titulo = |r: Resultado| {
        let mut b = Banco::nuevo();
        b.ev(A, inicio("/media/USB"));
        avisos(&b.ev(A, fin(r, Vec::new())))
            .into_iter()
            .map(|a| a.0)
            .collect::<Vec<_>>()
    };
    assert_eq!(titulo(Resultado::Fallida), ["La copia ha fallado"]);
    assert_eq!(
        titulo(Resultado::CompletadaConErrores),
        ["Copia terminada con ficheros saltados"]
    );
    // La canceló el usuario: ya lo sabe.
    assert!(titulo(Resultado::Cancelada).is_empty());
}

#[test]
fn con_al_terminar_nada_no_se_avisa_del_fin() {
    let mut b = Banco::con(EscritorioFalso::nuevo(), AlTerminar::Nada);
    b.ev(A, inicio("/media/USB"));
    let l = b.ev(A, estado(EstadoTarea::EsperandoDecisiones));
    assert_eq!(avisos(&l).len(), 1);
    let l = b.ev(A, fin(Resultado::Completada, Vec::new()));
    assert_eq!(avisos(&l), Vec::new());
}

#[test]
fn cerrar_la_ventana_segun_haya_copias_y_bandeja() {
    let mut b = Banco::nuevo();
    b.mirar();
    assert_eq!(b.observador.al_cerrar(), AlCerrar::Salir);
    b.ev(A, inicio("/media/USB"));
    // Con la copia en pausa también: cerrar no la pierde.
    b.ev(A, estado(EstadoTarea::Pausada));
    assert_eq!(b.observador.al_cerrar(), AlCerrar::Ocultar);
    assert_eq!(avisos(&b.nuevas()).len(), 1, "lo dice la primera vez");
    assert_eq!(b.observador.al_cerrar(), AlCerrar::Ocultar);
    assert_eq!(b.nuevas(), Vec::new(), "y solo la primera");
    b.ev(A, fin(Resultado::Completada, Vec::new()));
    assert_eq!(b.observador.al_cerrar(), AlCerrar::Salir);

    let mut b = Banco::con(EscritorioFalso::sin_bandeja(), AlTerminar::Notificar);
    b.ev(A, inicio("/media/USB"));
    b.nuevas();
    assert_eq!(b.observador.al_cerrar(), AlCerrar::Minimizar);
    assert_eq!(b.nuevas(), Vec::new());
}
