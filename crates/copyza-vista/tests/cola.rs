// SPDX-License-Identifier: GPL-3.0-or-later

//! La instantánea de la cola en el estado de las tareas (rediseño R4): solo
//! va en la vista con la cola pedida, sin pedirla no provoca entregas, y no
//! se guarda entre los eventos para exportar.

use std::path::PathBuf;

use copyza_core::{
    CuerpoEvento, EstadoCola, Evento, FicheroCola, IdFichero, IdTarea, RutaEvento, VERSION_EVENTOS,
};
use copyza_vista::{Cambio, EstadoTareas};

const ID: IdTarea = IdTarea(7);

fn cola(n: u64) -> EstadoCola {
    EstadoCola {
        grandes: (1..=n)
            .map(|i| FicheroCola {
                id: IdFichero(i),
                ruta: RutaEvento(PathBuf::from(format!("/o/f{i}"))),
                tamano: 1_000_000 * i,
            })
            .collect(),
        grandes_total: n,
        ..EstadoCola::default()
    }
}

fn evento(seq: u64, cuerpo: CuerpoEvento) -> Evento {
    Evento {
        v: VERSION_EVENTOS,
        seq,
        ms: seq * 250,
        cuerpo,
    }
}

#[test]
fn la_cola_solo_va_en_la_vista_si_se_pide() {
    let mut e = EstadoTareas::nuevo();
    e.anadir(ID);
    // Sin pedirla: no cambia nada a la vista (los carriles siguen igual).
    assert_eq!(
        e.plegar(ID, &evento(1, CuerpoEvento::Cola(cola(3)))),
        Cambio::Ninguno
    );
    assert!(e.tarea(ID).and_then(|t| t.cola.clone()).is_none());
    // Al pedirla sale la última que llegó.
    assert_eq!(e.mostrar_cola(ID, true), Cambio::Normal);
    assert_eq!(
        e.tarea(ID)
            .and_then(|t| t.cola.as_ref().map(|c| c.grandes_total)),
        Some(3)
    );
    // Y cada nueva es un cambio.
    let g = e.instantanea().generacion;
    assert_eq!(
        e.plegar(ID, &evento(2, CuerpoEvento::Cola(cola(2)))),
        Cambio::Normal
    );
    assert!(e.instantanea().generacion > g);
    assert_eq!(
        e.tarea(ID)
            .and_then(|t| t.cola.as_ref().map(|c| c.grandes_total)),
        Some(2)
    );
    assert_eq!(e.mostrar_cola(ID, true), Cambio::Ninguno);
    assert_eq!(e.mostrar_cola(ID, false), Cambio::Normal);
    assert!(e.tarea(ID).and_then(|t| t.cola.clone()).is_none());
}

#[test]
fn las_instantaneas_de_la_cola_no_se_guardan_para_exportar() {
    let mut e = EstadoTareas::nuevo();
    for seq in 1..=100 {
        e.plegar(ID, &evento(seq, CuerpoEvento::Cola(cola(500))));
    }
    assert_eq!(e.eventos(ID).map(|v| v.len()), Some(0));
    assert_eq!(e.tarea(ID).map(|t| t.eventos_total), Some(100));
}
