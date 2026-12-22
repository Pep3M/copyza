// SPDX-License-Identifier: GPL-3.0-or-later

//! Colas por disco físico (`docs/diseno/fase2.md` §3.5 y §5.D), con discos
//! simulados ([`SistemaStd::con_discos`]) y un backend que tarda y cuenta
//! cuántos lotes hay a la vez en cada «disco» ([`BackendConLatencia`]):
//!
//! - dos orígenes en discos distintos se copian en paralelo (≈ el máximo de
//!   los dos, no la suma) y dos en el mismo HDD en serie, con un solo lote a
//!   la vez en ese disco;
//! - `hilos` manda sobre la clase;
//! - dos tareas sobre el mismo HDD se encadenan (la segunda emite `estado
//!   en_cola`) y cancelar la que espera la termina limpia; en SSD no se
//!   encadenan. La primera tarea se retiene a mitad de copia con una
//!   [`Compuerta`] hasta que el test ha visto lo que quería: con un plazo
//!   (latencia) en su lugar, en una máquina cargada la primera podía
//!   terminar antes de que la segunda llegara a esperarla.

mod comun;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use comun::*;
use copyza_core::pruebas::{BackendConLatencia, BackendStd, Compuerta, SistemaStd, disco_simulado};
use copyza_core::{
    ClaseDisco, CuerpoEvento, Destino, EstadoTarea, Evento, Motor, Operacion, Peticion, Resultado,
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

struct Escenario {
    _t: tempfile::TempDir,
    a: PathBuf,
    b: PathBuf,
    destino: PathBuf,
    diarios: PathBuf,
}

fn escenario(n: usize) -> Escenario {
    let t = tempfile::tempdir().expect("tmp");
    let (a, b) = (t.path().join("a"), t.path().join("b"));
    sembrar(&a, n, 1);
    sembrar(&b, n, 100);
    Escenario {
        a,
        b,
        destino: t.path().join("destino"),
        diarios: t.path().join("diarios"),
        _t: t,
    }
}

/// Copia `a` y `b` a la vez con `a` en el disco `disco_a` y `b` en
/// `disco_b` (de clase `clase`) y el destino en un NVMe. Devuelve la
/// duración, el backend y los eventos.
fn copiar_dos(
    e: &Escenario,
    disco_a: &str,
    disco_b: &str,
    clase: ClaseDisco,
    hilos: u32,
) -> (Duration, Arc<BackendConLatencia>, Vec<Evento>) {
    let nvme = format!("{disco_a}-destino");
    let sistema = SistemaStd::nuevo()
        .con_discos(&e.a, vec![disco_simulado(disco_a, clase)])
        .con_discos(&e.b, vec![disco_simulado(disco_b, clase)])
        .con_discos(&e.destino, vec![disco_simulado(&nvme, ClaseDisco::Nvme)]);
    let backend = Arc::new(
        BackendConLatencia::nuevo(Arc::new(BackendStd::nuevo()), Duration::from_millis(60))
            .con_disco(&e.a, disco_a)
            .con_disco(&e.b, disco_b)
            .con_disco(&e.destino, &nvme),
    );
    let motor = Motor::con(backend.clone(), Arc::new(sistema));
    let mut op = opciones(&e.diarios);
    op.hilos = hilos;
    let peticion = Peticion {
        operacion: Operacion::Copiar,
        origenes: vec![e.a.clone(), e.b.clone()],
        destino: Destino::Carpeta(e.destino.clone()),
        opciones: op,
    };
    let inicio = Instant::now();
    let (eventos, informe) = ejecutar(motor.iniciar(peticion).expect("iniciar"));
    let duracion = inicio.elapsed();
    let informe = informe.expect("informe");
    assert_eq!(informe.resultado, Resultado::Completada, "{informe:?}");
    assert_eq!(mapa(&e.a, false), mapa(&e.destino.join("a"), false));
    assert_eq!(mapa(&e.b, false), mapa(&e.destino.join("b"), false));
    (duracion, backend, eventos)
}

#[test]
fn paralelo_entre_discos_y_en_serie_en_el_mismo_hdd() {
    const N: usize = 8;
    // Mismo HDD: un lote a la vez, así que tarda al menos N·2·60 ms.
    let e = escenario(N);
    let (serie, b, eventos) = copiar_dos(&e, "colas-mismo", "colas-mismo", ClaseDisco::Hdd, 0);
    assert_eq!(
        b.max_a_la_vez("colas-mismo"),
        1,
        "dos lotes a la vez en el HDD"
    );
    assert_eq!(b.lotes("colas-mismo"), 2 * N as u64);
    assert!(
        serie >= Duration::from_millis(2 * N as u64 * 60),
        "{serie:?}"
    );
    // El evento `estrategia` lleva las clases de los discos.
    assert!(
        hay(&eventos, |c| matches!(
            c,
            CuerpoEvento::Estrategia {
                clase_origen: Some(ClaseDisco::Hdd),
                clase_destino: Some(ClaseDisco::Nvme),
                ..
            }
        )),
        "{:?}",
        tipos(&eventos)
    );
    // Inicio: un grupo de un HDD, un ejecutor.
    assert!(hay(&eventos, |c| matches!(
        c,
        CuerpoEvento::Inicio { hilos: 1, .. }
    )));

    // Dos HDD distintos: cada uno en serie, pero los dos a la vez.
    let e = escenario(N);
    let (paralelo, b, _) = copiar_dos(&e, "colas-a", "colas-b", ClaseDisco::Hdd, 0);
    assert_eq!(b.max_a_la_vez("colas-a"), 1);
    assert_eq!(b.max_a_la_vez("colas-b"), 1);
    assert_eq!(
        b.max_a_la_vez("colas-a-destino"),
        2,
        "los dos discos no fueron a la vez"
    );
    // ≈ el máximo, no la suma: los dos discos trabajan a la vez casi todo
    // el tiempo. Se mide el solape en el backend y no la duración total,
    // que en las máquinas lentas de la CI depende sobre todo del resto de
    // la copia (verificación, sincronización).
    let solape = b.solape("colas-a", "colas-b");
    assert!(
        solape > 0.75,
        "solape {solape:.2} (en paralelo {paralelo:?}, en serie {serie:?})"
    );
}

#[test]
fn hilos_manda_sobre_la_clase() {
    let e = escenario(6);
    let (_, b, _) = copiar_dos(&e, "colas-hilos", "colas-hilos", ClaseDisco::Hdd, 3);
    assert!(
        b.max_a_la_vez("colas-hilos") > 1,
        "con --hilos 3 el HDD tuvo uno solo"
    );
    assert!(b.max_a_la_vez("colas-hilos") <= 3);
}

/// Una tarea que copia `n` ficheros de 1 MiB del disco `disco` (clase
/// `clase`) a otra carpeta del mismo disco. Con `compuerta`, sus lotes
/// esperan en ella (la tarea se queda copiando, con el disco tomado, hasta
/// que el test la abre).
fn tarea_en_disco(
    t: &Path,
    nombre: &str,
    disco: &str,
    clase: ClaseDisco,
    n: usize,
    compuerta: Option<Arc<Compuerta>>,
) -> (copyza_core::Tarea, PathBuf, PathBuf) {
    let origen = t.join(nombre);
    sembrar(&origen, n, 7);
    let destino = t.join(format!("{nombre}-destino"));
    let sistema = SistemaStd::nuevo().con_discos(t, vec![disco_simulado(disco, clase)]);
    let mut backend = BackendConLatencia::nuevo(Arc::new(BackendStd::nuevo()), Duration::ZERO);
    if let Some(c) = compuerta {
        backend = backend.con_compuerta(c);
    }
    let motor = Motor::con(Arc::new(backend), Arc::new(sistema));
    let tarea = motor
        .iniciar(peticion(&origen, &destino, opciones(&t.join("diarios"))))
        .expect("iniciar");
    (tarea, origen, destino)
}

/// Espera eventos de `tarea` hasta que `f` se cumpla en uno. El plazo de
/// 30 s no marca ningún ritmo: solo evita colgar la batería si el motor
/// nunca lo emite.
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

fn en_cola(c: &CuerpoEvento) -> bool {
    matches!(
        c,
        CuerpoEvento::Estado {
            estado: EstadoTarea::EnCola,
            ..
        }
    )
}

#[test]
fn dos_tareas_en_el_mismo_hdd_se_encadenan() {
    let t = tempfile::tempdir().expect("tmp");
    let disco = "colas-encadenar";
    // La primera tiene el disco hasta que se abra la compuerta: su primer
    // lote llega a copiarse, así que ya tomó el cerrojo del disco.
    let compuerta = Compuerta::nueva();
    let (t1, _, _) = tarea_en_disco(
        t.path(),
        "uno",
        disco,
        ClaseDisco::Hdd,
        12,
        Some(compuerta.clone()),
    );
    assert!(
        compuerta.esperar_lote(Duration::from_secs(30)),
        "la primera no llegó a copiar"
    );
    // La segunda espera en cola…
    let (t2, o2, d2) = tarea_en_disco(t.path(), "dos", disco, ClaseDisco::Hdd, 3, None);
    let mut ev2 = Vec::new();
    esperar_evento(&mut ev2, &t2, en_cola);
    // Fase 3: el estado dice qué disco espera.
    match ev2.last().map(|e| &e.cuerpo) {
        Some(CuerpoEvento::Estado { disco: Some(d), .. }) => {
            assert!(d.id.0.ends_with(disco), "{d:?}")
        }
        otro => panic!("en_cola sin disco: {otro:?}"),
    }
    // Y mientras espera, el progreso dice que limita la cola.
    esperar_evento(
        &mut ev2,
        &t2,
        |c| matches!(c, CuerpoEvento::Progreso(p) if p.limita == Some(copyza_core::Limitante::EnCola)),
    );
    // … y una tercera, cancelada mientras espera, termina limpia y sin
    // copiar nada.
    let (t3, _, d3) = tarea_en_disco(t.path(), "tres", disco, ClaseDisco::Hdd, 3, None);
    let mut ev3 = Vec::new();
    esperar_evento(&mut ev3, &t3, en_cola);
    let cancelada = Instant::now();
    t3.mando().cancelar().expect("cancelar");
    // Lo que se mide es lo que tarda la cola en atender la cancelación:
    // hasta el estado `cancelada`. Si la espera del disco no la atendiera,
    // la tercera seguiría en cola mientras la primera tenga el disco (hasta
    // que se abra la compuerta) y no llegaría nunca.
    // En la CI de Windows llega en 20-130 ms (40 vueltas medidas en la rama
    // de diagnóstico de cola-win).
    esperar_evento(&mut ev3, &t3, |c| {
        matches!(
            c,
            CuerpoEvento::Estado {
                estado: EstadoTarea::Cancelada,
                ..
            }
        )
    });
    assert!(
        cancelada.elapsed() < Duration::from_secs(5),
        "{:?}",
        cancelada.elapsed()
    );
    // Del estado al `fin` solo queda cerrar ficheros: anotar en el
    // historial (abrir, confirmar y cerrar su base) y cerrar el diario.
    // Cerrar una base redb son dos `FlushFileBuffers` más el `CloseHandle`,
    // y en la CI de Windows casi todo el tiempo se va ahí: de 60 a 650 ms en
    // un runner normal (confirmar, de 3 a 5 ms), y 7,3 s en uno cargado
    // (run 51098273074, con todo el fichero de tests cuatro veces más lento
    // de lo normal). No es tiempo de la cola, así que no lleva un plazo
    // corto; sí uno que detecte un cuelgue.
    let (resto3, inf3) = ejecutar(t3);
    ev3.extend(resto3);
    let inf3 = inf3.expect("informe 3");
    assert!(
        cancelada.elapsed() < Duration::from_secs(60),
        "{:?}",
        cancelada.elapsed()
    );
    assert_eq!(inf3.resultado, Resultado::Cancelada);
    assert_eq!(inf3.ficheros, 0);
    assert!(!d3.join("tres").exists() || mapa(&d3.join("tres"), false).is_empty());
    assert!(temporales(&d3).is_empty());
    sobre_correcto(&ev3);

    // La segunda sigue en cola mientras la primera tenga el disco: no ha
    // pasado a `en_curso`.
    let mientras: Vec<Evento> = t2.eventos().try_iter().collect();
    ev2.extend(mientras);
    assert!(
        !ev2.iter().any(|e| matches!(
            e.cuerpo,
            CuerpoEvento::Estado {
                estado: EstadoTarea::EnCurso,
                ..
            }
        )),
        "la segunda empezó con el disco tomado: {:?}",
        tipos(&ev2)
    );

    // La primera termina; entonces empieza la segunda.
    compuerta.abrir();
    let (ev1, inf1) = ejecutar(t1);
    assert_eq!(inf1.expect("informe 1").resultado, Resultado::Completada);
    assert!(!hay(&ev1, en_cola), "la primera no tenía que esperar");
    let (resto2, inf2) = ejecutar(t2);
    ev2.extend(resto2);
    assert_eq!(inf2.expect("informe 2").resultado, Resultado::Completada);
    assert_eq!(mapa(&o2, false), mapa(&d2.join("dos"), false));
    sobre_correcto(&ev2);
    // en_cola → en_curso, y solo después se copia.
    let i_cola = ev2
        .iter()
        .position(|e| en_cola(&e.cuerpo))
        .expect("en_cola");
    let i_curso = ev2
        .iter()
        .position(|e| {
            matches!(
                e.cuerpo,
                CuerpoEvento::Estado {
                    estado: EstadoTarea::EnCurso,
                    ..
                }
            )
        })
        .expect("en_curso tras la cola");
    assert!(i_cola < i_curso);
}

#[test]
fn en_ssd_no_se_encadenan() {
    let t = tempfile::tempdir().expect("tmp");
    let disco = "colas-ssd";
    // La primera se queda copiando hasta que la segunda haya terminado.
    let compuerta = Compuerta::nueva();
    let (t1, _, _) = tarea_en_disco(
        t.path(),
        "uno",
        disco,
        ClaseDisco::Ssd,
        6,
        Some(compuerta.clone()),
    );
    assert!(
        compuerta.esperar_lote(Duration::from_secs(30)),
        "la primera no llegó a copiar"
    );
    let (t2, _, _) = tarea_en_disco(t.path(), "dos", disco, ClaseDisco::Ssd, 2, None);
    let (ev2, inf2) = ejecutar(t2);
    assert_eq!(inf2.expect("informe 2").resultado, Resultado::Completada);
    assert!(!hay(&ev2, en_cola));
    compuerta.abrir();
    let (_, inf1) = ejecutar(t1);
    assert_eq!(inf1.expect("informe 1").resultado, Resultado::Completada);
}
