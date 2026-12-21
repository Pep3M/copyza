// SPDX-License-Identifier: GPL-3.0-or-later

//! El hilo del puente con canales como los del motor (acotados, `send`
//! bloqueante): vacía siempre los canales aunque la interfaz no recoja o
//! tarde 1 s en recoger, la memoria no crece y en reposo no entrega nada.
//!
//! Los plazos de estos tests no marcan ningún ritmo: solo evitan colgar la
//! batería si algo se rompe. El ritmo exacto se prueba con el tiempo
//! simulado en `ritmo.rs`.

mod comun;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use comun::*;
use copyza_core::{Evento, IdTarea};
use copyza_vista::estado::{MAX_ERRORES_GUARDADOS, MAX_EVENTOS_GUARDADOS};
use copyza_vista::{Puente, RelojReal, RelojSimulado};
use crossbeam_channel::{Sender, bounded};

/// Capacidad del canal de eventos del motor (`coordinador.rs`).
const CAPACIDAD_MOTOR: usize = 1024;

/// Espera hasta que `f` se cumpla, con un plazo generoso.
fn hasta(plazo: Duration, mut f: impl FnMut() -> bool) -> bool {
    let limite = Instant::now() + plazo;
    while Instant::now() < limite {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    f()
}

/// Un «motor» que manda `n` eventos lo más rápido que puede (la mitad,
/// errores) con `send` bloqueante, como el motor con los eventos discretos.
/// Devuelve cuánto tardó, o el evento en el que se quedó esperando más de
/// `plazo`.
fn motor_falso(tx: Sender<Evento>, n: u64, plazo: Duration) -> Result<Duration, u64> {
    let inicio = Instant::now();
    for i in 0..n {
        let cuerpo = if i % 2 == 0 {
            progreso(i, 2 * n, 1000)
        } else {
            error(i)
        };
        tx.send_timeout(ev(i, i, cuerpo), plazo).map_err(|_| i)?;
    }
    Ok(inicio.elapsed())
}

#[test]
fn vacia_los_canales_aunque_la_interfaz_no_recoja_nunca() {
    let puente = Puente::iniciar(|| {}, RelojReal::nuevo()).expect("puente");
    let buzon = puente.buzon();
    let (tx, rx) = bounded(CAPACIDAD_MOTOR);
    let id = IdTarea(1);
    puente.anadir(id, rx);
    const N: u64 = 60_000;
    let t = motor_falso(tx.clone(), N, Duration::from_secs(20));
    assert!(t.is_ok(), "el motor se quedó esperando en el evento {t:?}");
    assert!(hasta(Duration::from_secs(20), || tx.is_empty()));
    // Nadie recoge: solo hubo un aviso y sigue en vuelo.
    assert_eq!(buzon.avisos(), 1);
    assert!(buzon.en_vuelo());
    // La memoria no crece: lo guardado está acotado y la instantánea del
    // buzón (la última) trae los totales.
    let exportados = puente
        .exportar_eventos(id)
        .recv_timeout(Duration::from_secs(20))
        .expect("respuesta")
        .expect("tarea");
    assert_eq!(exportados.len(), MAX_EVENTOS_GUARDADOS);
    assert_eq!(exportados.last().map(|e| e.seq), Some(N - 1));
    // `exportar_eventos` ya respondió, así que todo lo recibido está
    // plegado; tras el siguiente tic, la instantánea del buzón está al día.
    std::thread::sleep(Duration::from_millis(300));
    let inst = buzon.tomar().expect("instantánea");
    let t = inst.tarea(id).expect("tarea");
    assert_eq!(t.eventos_total, N);
    assert_eq!(t.errores_total, N / 2);
    assert_eq!(t.errores.len(), MAX_ERRORES_GUARDADOS);
    drop(puente);
}

#[test]
fn una_interfaz_que_tarda_un_segundo_no_frena_al_motor() {
    // La «interfaz» recoge en su propio hilo y tarda 1 s en aplicar cada
    // instantánea.
    let (aviso_tx, aviso_rx) = crossbeam_channel::unbounded::<()>();
    let puente = Puente::iniciar(
        move || {
            let _ = aviso_tx.send(());
        },
        RelojReal::nuevo(),
    )
    .expect("puente");
    let buzon = puente.buzon();
    let aplicadas = Arc::new(AtomicU64::new(0));
    let ui = {
        let buzon = Arc::clone(&buzon);
        let aplicadas = Arc::clone(&aplicadas);
        std::thread::spawn(move || {
            while aviso_rx.recv().is_ok() {
                std::thread::sleep(Duration::from_secs(1));
                if buzon.tomar().is_some() {
                    aplicadas.fetch_add(1, Ordering::AcqRel);
                }
            }
        })
    };
    let mut motores = Vec::new();
    for k in 0..4 {
        let (tx, rx) = bounded(CAPACIDAD_MOTOR);
        puente.anadir(IdTarea(k), rx);
        motores.push(std::thread::spawn(move || {
            motor_falso(tx, 20_000, Duration::from_secs(20))
        }));
    }
    let mut mas_lento = Duration::ZERO;
    for m in motores {
        let r = m.join().expect("hilo del motor");
        // Mandar 20 000 eventos no puede esperar a una interfaz que tarda
        // 1 s por instantánea (con una entrega por evento serían horas).
        match r {
            Ok(t) => mas_lento = mas_lento.max(t),
            Err(i) => panic!("el motor se quedó esperando en el evento {i}"),
        }
    }
    // Una instantánea en vuelo como mucho: un aviso por cada segundo que
    // tarda la interfaz, no uno por tic ni por evento.
    let avisos = buzon.avisos();
    assert!(
        avisos <= mas_lento.as_secs() + 2,
        "{avisos} avisos en {mas_lento:?} con una interfaz de 1 s"
    );
    drop(puente);
    ui.join().expect("hilo de la interfaz");
}

#[test]
fn en_reposo_no_entrega_nada() {
    let avisos = Arc::new(AtomicU64::new(0));
    let a = Arc::clone(&avisos);
    let puente = Puente::iniciar(
        move || {
            a.fetch_add(1, Ordering::AcqRel);
        },
        RelojReal::nuevo(),
    )
    .expect("puente");
    let buzon = puente.buzon();
    // Sin tareas: ninguna entrega.
    std::thread::sleep(Duration::from_millis(250));
    assert_eq!(avisos.load(Ordering::Acquire), 0);
    // Una tarea que manda tres eventos y calla.
    let (tx, rx) = bounded(CAPACIDAD_MOTOR);
    puente.anadir(IdTarea(5), rx);
    for i in 0..3 {
        tx.send(ev(i, i * 100, progreso(i, 10, 1))).expect("enviar");
    }
    // Cuando `exportar_eventos` responde, lo recibido está plegado.
    let exportados = puente
        .exportar_eventos(IdTarea(5))
        .recv_timeout(Duration::from_secs(10))
        .ok()
        .flatten();
    assert_eq!(exportados.map(|e| e.len()), Some(3));
    std::thread::sleep(Duration::from_millis(300));
    buzon.tomar();
    let antes = avisos.load(Ordering::Acquire);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(avisos.load(Ordering::Acquire), antes, "entregó en reposo");
    // El canal se cierra (fin de la tarea): tampoco despierta en bucle.
    drop(tx);
    std::thread::sleep(Duration::from_millis(300));
    buzon.tomar();
    let antes = avisos.load(Ordering::Acquire);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(avisos.load(Ordering::Acquire), antes, "entregó en reposo");
}

#[test]
fn con_el_reloj_parado_solo_salen_los_urgentes() {
    let reloj = RelojSimulado::nuevo();
    let puente = Puente::iniciar(|| {}, reloj.clone()).expect("puente");
    let buzon = puente.buzon();
    let (tx, rx) = bounded(CAPACIDAD_MOTOR);
    let id = IdTarea(2);
    puente.anadir(id, rx);
    // Añadir es urgente: sale en t = 0.
    assert!(hasta(Duration::from_secs(10), || buzon.avisos() == 1));
    assert!(buzon.tomar().is_some());
    // Un progreso con el reloj parado no sale: el tic no ha llegado.
    tx.send(ev(0, 0, progreso(1, 10, 1))).expect("enviar");
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(buzon.avisos(), 1);
    // Pasan 100 ms simulados: sale.
    reloj.avanzar(Duration::from_millis(100));
    puente.despertar();
    assert!(hasta(Duration::from_secs(10), || buzon.avisos() == 2));
    assert!(buzon.tomar().is_some());
    // Un conflicto 16 ms (simulados) después de la última entrega sale sin
    // esperar al tic.
    reloj.avanzar(Duration::from_millis(16));
    tx.send(ev(1, 116, conflicto(1))).expect("enviar");
    assert!(hasta(Duration::from_secs(10), || buzon.avisos() == 3));
    let inst = buzon.tomar().expect("instantánea");
    assert_eq!(inst.tarea(id).map(|t| t.conflictos_pendientes), Some(1));
}
