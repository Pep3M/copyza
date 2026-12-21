// SPDX-License-Identifier: GPL-3.0-or-later

//! Ritmo de las entregas del puente con el tiempo simulado
//! ([`NucleoPuente`], §2.3 del diseño de la Fase 3): como mucho un tic cada
//! 100 ms (1 s con la ventana oculta), los urgentes en ≤ 20 ms y ninguna
//! entrega en reposo. Todo es determinista: el tiempo es un argumento.

mod comun;

use std::time::Duration;

use comun::*;
use copyza_core::{EstadoTarea, Evento, IdTarea};
use copyza_vista::NucleoPuente;
use copyza_vista::puente::SEPARACION_URGENTE;

const MS: Duration = Duration::from_millis(1);

/// Reproduce `eventos` (ordenados por tiempo) y entrega cuando toca, como el
/// hilo del puente, hasta `hasta`. Devuelve los instantes de cada entrega.
fn simular(
    nucleo: &mut NucleoPuente,
    eventos: &[(Duration, IdTarea, Evento)],
    hasta: Duration,
) -> Vec<Duration> {
    let mut ahora = Duration::ZERO;
    let mut entregas = Vec::new();
    let mut i = 0;
    loop {
        if nucleo.tic(ahora).is_some() {
            entregas.push(ahora);
        }
        let proximo_evento = eventos.get(i).map(|(t, _, _)| *t);
        let proximo_tic = nucleo.espera(ahora).map(|d| ahora + d);
        let siguiente = match (proximo_evento, proximo_tic) {
            (Some(e), Some(t)) => e.min(t),
            (Some(e), None) => e,
            (None, Some(t)) => t,
            (None, None) => break,
        };
        if siguiente > hasta {
            break;
        }
        ahora = siguiente;
        while let Some((t, id, e)) = eventos.get(i) {
            if *t > ahora {
                break;
            }
            nucleo.plegar(*id, e);
            i += 1;
        }
    }
    entregas
}

/// Progreso de `n` tareas cada 100 ms durante `segundos`, desfasadas.
fn diez_tareas(n: u64, segundos: u64) -> Vec<(Duration, IdTarea, Evento)> {
    let mut v = Vec::new();
    for k in 0..n {
        for paso in 0..segundos * 10 {
            let t = Duration::from_millis(paso * 100 + k * 7);
            v.push((
                t,
                IdTarea(k),
                ev(paso, paso * 100, progreso(paso * 1000, 1_000_000, 10_000)),
            ));
        }
    }
    v.sort_by_key(|(t, _, _)| *t);
    v
}

#[test]
fn diez_tareas_a_100_ms_como_mucho_diez_entregas_por_segundo() {
    let mut nucleo = NucleoPuente::nuevo();
    for k in 0..10 {
        nucleo.anadir(IdTarea(k));
    }
    let entregas = simular(&mut nucleo, &diez_tareas(10, 10), Duration::from_secs(20));
    // Ninguna ventana de 1 s tiene más de 10 entregas.
    for (i, t) in entregas.iter().enumerate() {
        let en_un_segundo = entregas[i..]
            .iter()
            .take_while(|u| **u < *t + Duration::from_secs(1))
            .count();
        assert!(en_un_segundo <= 10, "{en_un_segundo} entregas desde {t:?}");
    }
    // Y no se queda corto: la barra se mueve a 10 Hz.
    assert!(entregas.len() >= 95, "{} entregas", entregas.len());
    assert_eq!(nucleo.entregas(), entregas.len() as u64);
}

#[test]
fn con_la_ventana_oculta_una_por_segundo() {
    let mut nucleo = NucleoPuente::nuevo();
    nucleo.visible(false);
    for k in 0..10 {
        nucleo.anadir(IdTarea(k));
    }
    let entregas = simular(&mut nucleo, &diez_tareas(10, 10), Duration::from_secs(20));
    assert!(
        entregas.len() <= 11 && entregas.len() >= 9,
        "{entregas:?}"
    );
}

#[test]
fn en_reposo_ninguna_entrega() {
    let mut nucleo = NucleoPuente::nuevo();
    let id = IdTarea(1);
    // Sin tareas: nada que entregar, nunca.
    assert_eq!(nucleo.espera(Duration::ZERO), None);
    assert!(nucleo.tic(Duration::from_secs(3600)).is_none());
    // Con una tarea que ya no emite: tras la última entrega, nada.
    let eventos = vec![
        (Duration::ZERO, id, ev(0, 0, progreso(0, 100, 10))),
        (100 * MS, id, ev(1, 100, progreso(50, 100, 10))),
    ];
    let entregas = simular(&mut nucleo, &eventos, Duration::from_secs(3600));
    assert_eq!(entregas.len(), 2, "{entregas:?}");
    assert_eq!(nucleo.espera(Duration::from_secs(3600)), None);
    for s in 0..100 {
        assert!(nucleo.tic(Duration::from_secs(s * 60)).is_none());
    }
    // Un evento que no cambia nada (un `plan`) tampoco despierta a nadie.
    nucleo.plegar(
        id,
        &ev(
            2,
            200,
            copyza_core::CuerpoEvento::Plan {
                ruta: r("/o/a"),
                destino: r("/d/a"),
                accion: copyza_core::Accion::Flujo,
                tamano: 1,
            },
        ),
    );
    assert_eq!(nucleo.espera(Duration::from_secs(4000)), None);
}

#[test]
fn urgentes_en_20_ms_con_cualquier_desfase() {
    let urgentes = [
        conflicto(1),
        error(1),
        estado(EstadoTarea::Pausada),
        fin(),
    ];
    for visible in [true, false] {
        for (u, cuerpo) in urgentes.iter().enumerate() {
            for desfase_ms in 0..120u64 {
                let mut nucleo = NucleoPuente::nuevo();
                nucleo.visible(visible);
                let id = IdTarea(9);
                // Una entrega normal en t = 1 s y el urgente después.
                let t0 = Duration::from_secs(1);
                nucleo.plegar(id, &ev(0, 0, progreso(0, 100, 10)));
                assert!(nucleo.tic(t0).is_some());
                nucleo.plegar(id, &ev(1, 10, progreso(10, 100, 10)));
                let t = t0 + desfase_ms * MS;
                nucleo.plegar(id, &ev(2, 20, cuerpo.clone()));
                let espera = nucleo.espera(t).expect("hay algo que entregar");
                assert!(
                    espera <= SEPARACION_URGENTE && SEPARACION_URGENTE <= 20 * MS,
                    "urgente {u} con desfase {desfase_ms} ms (visible {visible}): {espera:?}"
                );
                assert!(nucleo.tic(t + espera).is_some());
            }
        }
    }
}

#[test]
fn una_rafaga_de_errores_no_es_una_entrega_por_error() {
    let mut nucleo = NucleoPuente::nuevo();
    let id = IdTarea(3);
    let eventos: Vec<_> = (0..1000u64)
        .map(|i| (Duration::from_micros(i * 100), id, ev(i, i / 10, error(i))))
        .collect();
    // 1 000 errores en 100 ms: como mucho una entrega cada 16 ms.
    let entregas = simular(&mut nucleo, &eventos, Duration::from_secs(1));
    assert!(entregas.len() <= 8, "{} entregas", entregas.len());
    let t = nucleo.estado().tarea(id).expect("tarea");
    assert_eq!(t.errores_total, 1000);
}
