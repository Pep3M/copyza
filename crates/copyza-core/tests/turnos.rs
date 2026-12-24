// SPDX-License-Identifier: GPL-3.0-or-later

//! Turnos entre copias del mismo proceso (`docs/diseno/fase3-rediseno.md`
//! §2.5, paquete R6), con dos o tres tareas sobre el mismo HDD simulado:
//!
//! - al priorizar la que espera, la que copiaba se pausa al terminar su
//!   fichero (evento `turno` con `prioridad`), la otra avanza, y al terminar
//!   esta la primera sigue sola y sale completa y verificada;
//! - «Empezar ya» deja copiar a las dos a la vez;
//! - una tarea en espera por prioridad se cancela limpia;
//! - `priorizar` ordena también a las que aún no han empezado.
//!
//! Sin plazos que marquen el ritmo: cada tarea se retiene a mitad de copia
//! con una [`Compuerta`] (sus lotes esperan dentro del backend, con el turno
//! tomado) hasta que el test ha visto lo que quería.

mod comun;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use comun::*;
use copyza_core::pruebas::{BackendConLatencia, BackendStd, Compuerta, SistemaStd, disco_simulado};
use copyza_core::{
    ClaseDisco, CuerpoEvento, EsperaTurno, EstadoTarea, Evento, IdTarea, Motor, Resultado,
    VERSION_EVENTOS,
};

/// `n` ficheros de 1 MiB (cada uno va en su propio lote).
fn sembrar(dir: &Path, n: usize, semilla: u64) {
    for i in 0..n {
        escribir(
            &dir.join(format!("f{i}.bin")),
            &datos(1 << 20, semilla + i as u64),
        );
    }
}

/// Una tarea que copia `n` ficheros de 1 MiB del HDD simulado `disco` a otra
/// carpeta del mismo disco. Con `compuerta`, sus lotes esperan en ella.
fn tarea_en_disco(
    t: &Path,
    nombre: &str,
    disco: &str,
    n: usize,
    compuerta: Option<Arc<Compuerta>>,
) -> (copyza_core::Tarea, Motor, PathBuf, PathBuf) {
    let origen = t.join(nombre);
    sembrar(&origen, n, 7);
    let destino = t.join(format!("{nombre}-destino"));
    let sistema = SistemaStd::nuevo().con_discos(t, vec![disco_simulado(disco, ClaseDisco::Hdd)]);
    let mut backend = BackendConLatencia::nuevo(Arc::new(BackendStd::nuevo()), Duration::ZERO);
    if let Some(c) = compuerta {
        backend = backend.con_compuerta(c);
    }
    let motor = Motor::con(Arc::new(backend), Arc::new(sistema));
    let tarea = motor
        .iniciar(peticion(&origen, &destino, opciones(&t.join("diarios"))))
        .expect("iniciar");
    (tarea, motor, origen, destino)
}

/// Espera eventos de `tarea` hasta que `f` se cumpla en uno. El plazo de
/// 30 s no marca ningún ritmo: solo evita colgar la batería.
fn esperar_evento(
    eventos: &mut Vec<Evento>,
    tarea: &copyza_core::Tarea,
    f: impl Fn(&CuerpoEvento) -> bool,
) {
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

fn turno(espera: EsperaTurno, por: IdTarea) -> impl Fn(&CuerpoEvento) -> bool {
    let por = por.to_string();
    move |c| matches!(c, CuerpoEvento::Turno { espera: Some(e), por: Some(p) } if *e == espera && *p == por)
}

fn estado(e: EstadoTarea) -> impl Fn(&CuerpoEvento) -> bool {
    move |c| matches!(c, CuerpoEvento::Estado { estado, .. } if *estado == e)
}

fn posicion(eventos: &[Evento], f: impl Fn(&CuerpoEvento) -> bool) -> Option<usize> {
    eventos.iter().position(|e| f(&e.cuerpo))
}

/// Copia completa y verificada de `origen` en `destino/<nombre>`.
fn completa(informe: &copyza_core::Informe, n: u64, origen: &Path, destino: &Path, nombre: &str) {
    assert_eq!(informe.resultado, Resultado::Completada, "{informe:?}");
    assert_eq!(informe.ficheros, n);
    assert_eq!(informe.bytes, n << 20);
    assert_eq!(informe.bytes_verificados, informe.bytes, "sin verificar");
    assert_eq!(mapa(origen, false), mapa(&destino.join(nombre), false));
    assert!(temporales(destino).is_empty());
}

#[test]
fn priorizar_la_que_espera_pausa_a_la_otra_entre_ficheros() {
    let t = tempfile::tempdir().expect("tmp");
    let disco = "turnos-priorizar";
    let (c1, c2) = (Compuerta::nueva(), Compuerta::nueva());
    let (t1, motor, o1, d1) = tarea_en_disco(t.path(), "uno", disco, 12, Some(c1.clone()));
    assert!(
        c1.esperar_lote(Duration::from_secs(30)),
        "la primera no copió"
    );
    // La segunda espera: el disco lo tiene la primera.
    let (t2, _, o2, d2) = tarea_en_disco(t.path(), "dos", disco, 3, Some(c2.clone()));
    let mut ev2 = Vec::new();
    esperar_evento(&mut ev2, &t2, turno(EsperaTurno::DiscoOcupado, t1.id()));
    esperar_evento(&mut ev2, &t2, estado(EstadoTarea::EnCola));

    // La interfaz la sube por encima: la primera cede…
    motor.priorizar(&[t2.id(), t1.id()]);
    let mut ev1 = Vec::new();
    esperar_evento(&mut ev1, &t1, turno(EsperaTurno::Prioridad, t2.id()));
    esperar_evento(&mut ev1, &t1, estado(EstadoTarea::EnCola));
    // … pero termina antes el fichero que tenía a medias: mientras siga
    // dentro, la segunda no empieza.
    assert!(
        !c2.esperar_lote(Duration::from_millis(300)),
        "la segunda empezó con un fichero de la primera a medias"
    );
    c1.abrir();
    // La segunda avanza…
    assert!(
        c2.esperar_lote(Duration::from_secs(30)),
        "la segunda no llegó a copiar"
    );
    // … y la primera sigue en espera: no ha vuelto a `en_curso`.
    ev1.extend(t1.eventos().try_iter());
    let i_espera = posicion(&ev1, turno(EsperaTurno::Prioridad, t2.id())).expect("turno");
    assert!(
        !ev1[i_espera..]
            .iter()
            .any(|e| estado(EstadoTarea::EnCurso)(&e.cuerpo)),
        "la primera siguió copiando: {:?}",
        tipos(&ev1)
    );
    c2.abrir();
    let (resto2, inf2) = ejecutar(t2);
    ev2.extend(resto2);
    completa(&inf2.expect("informe 2"), 3, &o2, &d2, "dos");
    sobre_correcto(&ev2);

    // Libre el disco, la primera sigue sola, sin perder nada.
    let (resto1, inf1) = ejecutar(t1);
    ev1.extend(resto1);
    completa(&inf1.expect("informe 1"), 12, &o1, &d1, "uno");
    sobre_correcto(&ev1);
    let i_vuelta = posicion(&ev1, |c| {
        matches!(
            c,
            CuerpoEvento::Turno {
                espera: None,
                por: None
            }
        )
    })
    .expect("la primera recupera el turno");
    assert!(i_espera < i_vuelta);
    assert!(
        ev1[i_vuelta..]
            .iter()
            .any(|e| estado(EstadoTarea::EnCurso)(&e.cuerpo))
    );
}

#[test]
fn empezar_ya_deja_copiar_a_las_dos_a_la_vez() {
    let t = tempfile::tempdir().expect("tmp");
    let disco = "turnos-empezar-ya";
    let c1 = Compuerta::nueva();
    let (t1, _, o1, d1) = tarea_en_disco(t.path(), "uno", disco, 6, Some(c1.clone()));
    assert!(
        c1.esperar_lote(Duration::from_secs(30)),
        "la primera no copió"
    );
    let (t2, _, o2, d2) = tarea_en_disco(t.path(), "dos", disco, 3, None);
    let mut ev2 = Vec::new();
    esperar_evento(&mut ev2, &t2, turno(EsperaTurno::DiscoOcupado, t1.id()));
    t2.mando().empezar_ya().expect("empezar ya");
    // La segunda termina entera con la primera retenida a mitad de copia:
    // han copiado a la vez.
    let (resto2, inf2) = ejecutar(t2);
    ev2.extend(resto2);
    completa(&inf2.expect("informe 2"), 3, &o2, &d2, "dos");
    sobre_correcto(&ev2);
    c1.abrir();
    let (ev1, inf1) = ejecutar(t1);
    completa(&inf1.expect("informe 1"), 6, &o1, &d1, "uno");
    // La primera no cedió nada.
    assert!(!hay(&ev1, |c| matches!(c, CuerpoEvento::Turno { .. })));
    assert!(!hay(&ev1, estado(EstadoTarea::EnCola)));
}

#[test]
fn cancelar_una_tarea_en_espera_por_prioridad() {
    let t = tempfile::tempdir().expect("tmp");
    let disco = "turnos-cancelar";
    let (c1, c2) = (Compuerta::nueva(), Compuerta::nueva());
    let (t1, motor, _, d1) = tarea_en_disco(t.path(), "uno", disco, 8, Some(c1.clone()));
    assert!(
        c1.esperar_lote(Duration::from_secs(30)),
        "la primera no copió"
    );
    let (t2, _, o2, d2) = tarea_en_disco(t.path(), "dos", disco, 2, Some(c2.clone()));
    let mut ev2 = Vec::new();
    esperar_evento(&mut ev2, &t2, turno(EsperaTurno::DiscoOcupado, t1.id()));
    motor.priorizar(&[t2.id(), t1.id()]);
    let mut ev1 = Vec::new();
    esperar_evento(&mut ev1, &t1, turno(EsperaTurno::Prioridad, t2.id()));
    c1.abrir();
    // Con la segunda copiando, la primera está en espera seguro.
    assert!(
        c2.esperar_lote(Duration::from_secs(30)),
        "la segunda no copió"
    );
    let cancelada = Instant::now();
    t1.mando().cancelar().expect("cancelar");
    esperar_evento(&mut ev1, &t1, estado(EstadoTarea::Cancelada));
    assert!(
        cancelada.elapsed() < Duration::from_secs(5),
        "{:?}",
        cancelada.elapsed()
    );
    let (resto1, inf1) = ejecutar(t1);
    ev1.extend(resto1);
    let inf1 = inf1.expect("informe 1");
    assert_eq!(inf1.resultado, Resultado::Cancelada);
    assert!(inf1.ficheros < 8, "{}", inf1.ficheros);
    assert!(temporales(&d1).is_empty());
    sobre_correcto(&ev1);
    c2.abrir();
    let (_, inf2) = ejecutar(t2);
    completa(&inf2.expect("informe 2"), 2, &o2, &d2, "dos");
}

#[test]
fn priorizar_ordena_tambien_a_las_que_esperan() {
    let t = tempfile::tempdir().expect("tmp");
    let disco = "turnos-esperan";
    let c1 = Compuerta::nueva();
    let (t1, motor, _, _) = tarea_en_disco(t.path(), "uno", disco, 4, Some(c1.clone()));
    assert!(
        c1.esperar_lote(Duration::from_secs(30)),
        "la primera no copió"
    );
    let (t2, _, o2, d2) = tarea_en_disco(t.path(), "dos", disco, 2, None);
    let mut ev2 = Vec::new();
    esperar_evento(&mut ev2, &t2, turno(EsperaTurno::DiscoOcupado, t1.id()));
    let (t3, _, o3, d3) = tarea_en_disco(t.path(), "tres", disco, 2, None);
    let mut ev3 = Vec::new();
    esperar_evento(&mut ev3, &t3, turno(EsperaTurno::DiscoOcupado, t1.id()));
    // La tercera, antes que la segunda; la primera, que copia, sigue.
    motor.priorizar(&[t3.id(), t2.id()]);
    c1.abrir();
    let (ev1, inf1) = ejecutar(t1);
    assert_eq!(inf1.expect("informe 1").resultado, Resultado::Completada);
    assert!(!hay(&ev1, |c| matches!(c, CuerpoEvento::Turno { .. })));
    // Al soltar el disco la primera, lo toma la tercera y la segunda la
    // espera a ella.
    let (resto2, inf2) = ejecutar(t2);
    ev2.extend(resto2);
    completa(&inf2.expect("informe 2"), 2, &o2, &d2, "dos");
    assert!(
        hay(&ev2, turno(EsperaTurno::DiscoOcupado, t3.id())),
        "{:?}",
        tipos(&ev2)
    );
    let (resto3, inf3) = ejecutar(t3);
    ev3.extend(resto3);
    completa(&inf3.expect("informe 3"), 2, &o3, &d3, "tres");
}

#[test]
fn json_del_turno() {
    let linea = |cuerpo| {
        Evento {
            v: VERSION_EVENTOS,
            seq: 1,
            ms: 2,
            cuerpo,
        }
        .a_json()
        .expect("json")
    };
    let prioridad = CuerpoEvento::Turno {
        espera: Some(EsperaTurno::Prioridad),
        por: Some("00000000000000ab".to_owned()),
    };
    let json = linea(prioridad.clone());
    assert_eq!(
        json,
        r#"{"v":1,"seq":1,"ms":2,"tipo":"turno","espera":"prioridad","por":"00000000000000ab"}"#
    );
    assert_eq!(Evento::de_json(&json).expect("leer").cuerpo, prioridad);
    assert_eq!(
        linea(CuerpoEvento::Turno {
            espera: None,
            por: None
        }),
        r#"{"v":1,"seq":1,"ms":2,"tipo":"turno"}"#
    );
}
