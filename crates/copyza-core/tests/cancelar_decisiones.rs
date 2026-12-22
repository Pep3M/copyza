// SPDX-License-Identifier: GPL-3.0-or-later

//! Cancelar una copia que espera decisiones de conflictos (nivel
//! «preguntar», `docs/diseno/fase3.md` §7.E) la termina de verdad: llega a
//! `cancelada` en poco tiempo, el informe dice `Cancelada`, no quedan
//! temporales y los destinos en conflicto siguen como estaban.

mod comun;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use comun::*;
use copyza_core::{
    CuerpoEvento, Decision, EstadoTarea, Evento, IdConflicto, Resolucion, Resultado, Tarea,
};

/// Conflictos que se siembran: varios, para que queden pendientes a la vez.
const CONFLICTOS: usize = 6;

/// Siembra `CONFLICTOS` ficheros cuyo destino existe y difiere, y unos
/// cuantos sin conflicto.
fn sembrar(o: &Path, d: &Path) {
    for i in 0..CONFLICTOS {
        escribir(&o.join(format!("c{i}")), b"origen");
        escribir(&d.join(format!("o/c{i}")), b"destino distinto");
    }
    for i in 0..4 {
        escribir(&o.join(format!("libre{i}")), &datos(64 * 1024, i));
    }
}

fn iniciar(t: &Path) -> Tarea {
    let (o, d, j) = (t.join("o"), t.join("d"), t.join("j"));
    sembrar(&o, &d);
    let (motor, _) = motor_std();
    let mut op = opciones(&j);
    op.conflictos.si_difieren = Resolucion::Preguntar;
    motor.iniciar(peticion(&o, &d, op)).expect("inicia")
}

/// Espera eventos hasta que `f` se cumpla en uno. El plazo de 30 s no marca
/// ningún ritmo: solo evita colgar la batería si el motor nunca lo emite.
fn esperar_evento(eventos: &mut Vec<Evento>, tarea: &Tarea, f: impl Fn(&CuerpoEvento) -> bool) {
    let limite = Instant::now() + Duration::from_secs(30);
    while Instant::now() < limite {
        if let Ok(ev) = tarea.eventos().recv_timeout(Duration::from_millis(50)) {
            let si = f(&ev.cuerpo);
            eventos.push(ev);
            if si {
                return;
            }
        }
    }
    panic!("no llegó el evento esperado: {:?}", tipos(eventos));
}

fn es_estado(c: &CuerpoEvento, estado: EstadoTarea) -> bool {
    matches!(c, CuerpoEvento::Estado { estado: e, .. } if *e == estado)
}

fn ids(eventos: &[Evento]) -> Vec<IdConflicto> {
    eventos
        .iter()
        .filter_map(|e| match &e.cuerpo {
            CuerpoEvento::ConflictoPendiente { id, .. } => Some(*id),
            _ => None,
        })
        .collect()
}

/// Cancela y comprueba que la tarea termina como cancelada: hasta el estado
/// `cancelada` se mide con un plazo corto (es lo que tarda el motor en
/// atender la cancelación); hasta el informe, con uno amplio, porque cerrar
/// el diario y el historial (bases redb) cuesta segundos en un runner de
/// Windows cargado (ver `tests/cola_discos.rs`).
fn cancelar_y_comprobar(t: &Path, tarea: Tarea, mut eventos: Vec<Evento>) {
    let mando = tarea.mando();
    let cancelada = Instant::now();
    mando.cancelar().expect("cancelar");
    esperar_evento(&mut eventos, &tarea, |c| {
        es_estado(c, EstadoTarea::Cancelada)
    });
    assert!(
        cancelada.elapsed() < Duration::from_secs(5),
        "la cancelación tardó {:?}",
        cancelada.elapsed()
    );
    let (resto, inf) = ejecutar(tarea);
    eventos.extend(resto);
    assert!(
        cancelada.elapsed() < Duration::from_secs(60),
        "el fin tardó {:?}",
        cancelada.elapsed()
    );
    let inf = inf.expect("informe");
    assert_eq!(inf.resultado, Resultado::Cancelada, "{:?}", tipos(&eventos));
    sobre_correcto(&eventos);
    let d = t.join("d");
    assert!(temporales(&d).is_empty(), "{:?}", temporales(&d));
    // Ningún conflicto sin decidir tocó su destino.
    for i in 0..CONFLICTOS {
        let p = d.join(format!("o/c{i}"));
        let c = fs::read(&p).expect("leer");
        assert!(
            c == b"destino distinto" || c == b"origen",
            "{}: {:?}",
            p.display(),
            String::from_utf8_lossy(&c)
        );
    }
    assert!(mando.pausar().is_err(), "tras el fin el mando ya no vale");
}

#[test]
fn cancelar_con_conflictos_pendientes_sin_decidir() {
    let t = tempfile::tempdir().expect("tmp");
    let tarea = iniciar(t.path());
    let mut eventos = Vec::new();
    esperar_evento(&mut eventos, &tarea, |c| {
        es_estado(c, EstadoTarea::EsperandoDecisiones)
    });
    assert_eq!(ids(&eventos).len(), CONFLICTOS);
    cancelar_y_comprobar(t.path(), tarea, eventos);
    for i in 0..CONFLICTOS {
        assert_eq!(
            fs::read(t.path().join(format!("d/o/c{i}"))).expect("leer"),
            b"destino distinto"
        );
    }
}

#[test]
fn cancelar_con_una_decision_a_medias() {
    let t = tempfile::tempdir().expect("tmp");
    let tarea = iniciar(t.path());
    let mut eventos = Vec::new();
    esperar_evento(&mut eventos, &tarea, |c| {
        es_estado(c, EstadoTarea::EsperandoDecisiones)
    });
    let ids = ids(&eventos);
    assert_eq!(ids.len(), CONFLICTOS);
    // Una decidida y aplicada, otra enviada justo antes de cancelar (puede
    // aplicarse o no) y el resto sin decidir.
    let mando = tarea.mando();
    mando
        .decidir(ids[0], Decision::Reemplazar, false)
        .expect("decidir");
    esperar_evento(
        &mut eventos,
        &tarea,
        |c| matches!(c, CuerpoEvento::ConflictoDecidido { id, .. } if *id == ids[0]),
    );
    mando
        .decidir(ids[1], Decision::ConservarAmbos, false)
        .expect("decidir");
    cancelar_y_comprobar(t.path(), tarea, eventos);
}

#[test]
fn cancelar_antes_de_esperar_decisiones() {
    // Cancelar con conflictos ya pendientes pero aún copiando el resto.
    let t = tempfile::tempdir().expect("tmp");
    let tarea = iniciar(t.path());
    let mut eventos = Vec::new();
    esperar_evento(&mut eventos, &tarea, |c| {
        matches!(c, CuerpoEvento::ConflictoPendiente { .. })
    });
    cancelar_y_comprobar(t.path(), tarea, eventos);
}

#[test]
fn cancelar_tras_decidir_para_todos_a_medias() {
    // «Para todos» enviado y cancelación inmediata, sin esperar a que se
    // aplique.
    let t = tempfile::tempdir().expect("tmp");
    let tarea = iniciar(t.path());
    let mut eventos = Vec::new();
    esperar_evento(&mut eventos, &tarea, |c| {
        es_estado(c, EstadoTarea::EsperandoDecisiones)
    });
    let ids = ids(&eventos);
    tarea
        .mando()
        .decidir(ids[2], Decision::Reemplazar, true)
        .expect("decidir");
    cancelar_y_comprobar(t.path(), tarea, eventos);
}
