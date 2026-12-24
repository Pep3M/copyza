// SPDX-License-Identifier: GPL-3.0-or-later

//! Plegado de eventos en `EstadoTareas`: topes de memoria, conflictos,
//! ritmo de las cifras y generaciones.

mod comun;

use comun::*;
use copyza_core::{CuerpoEvento, Decision, EstadoTarea, IdConflicto, IdTarea};
use copyza_vista::EstadoTareas;
use copyza_vista::estado::{
    Cambio, INTERVALO_CIFRAS_MS, MAX_CONFLICTOS_GUARDADOS, MAX_ERRORES_GUARDADOS,
    MAX_EVENTOS_GUARDADOS,
};
use copyza_vista::restante::{Redondeo, Restante};

#[test]
fn errores_y_conflictos_se_cuentan_todos_y_se_guardan_mil() {
    let mut e = EstadoTareas::nuevo();
    let id = IdTarea(1);
    let mut seq = 0;
    for i in 0..5000 {
        assert_eq!(e.plegar(id, &ev(seq, i, error(i))), Cambio::Urgente);
        seq += 1;
        e.plegar(id, &ev(seq, i, conflicto(i)));
        seq += 1;
    }
    let t = e.tarea(id).expect("tarea");
    assert_eq!(t.errores_total, 5000);
    assert_eq!(t.errores.len(), MAX_ERRORES_GUARDADOS);
    assert_eq!(t.conflictos_pendientes, 5000);
    assert_eq!(t.conflictos.len(), MAX_CONFLICTOS_GUARDADOS);
    assert_eq!(t.eventos_total, 10_000);
    assert_eq!(e.eventos(id).map(|i| i.len()), Some(MAX_EVENTOS_GUARDADOS));
    // Los guardados son los primeros.
    assert_eq!(
        t.errores.last().map(|x| x.ruta.to_string()),
        Some("/o/e999".to_owned())
    );
}

#[test]
fn decidir_un_conflicto_o_todos() {
    let mut e = EstadoTareas::nuevo();
    let id = IdTarea(1);
    for i in 0..3 {
        e.plegar(id, &ev(i, i, conflicto(i)));
    }
    e.plegar(
        id,
        &ev(
            3,
            3,
            CuerpoEvento::ConflictoDecidido {
                id: IdConflicto(1),
                decision: Decision::Saltar,
                para_todos: false,
            },
        ),
    );
    let t = e.tarea(id).expect("tarea");
    assert_eq!(t.conflictos_pendientes, 2);
    let ids: Vec<u64> = t.conflictos.iter().map(|c| c.id.0).collect();
    assert_eq!(ids, [0, 2]);
    e.plegar(
        id,
        &ev(
            4,
            4,
            CuerpoEvento::ConflictoDecidido {
                id: IdConflicto(0),
                decision: Decision::Reemplazar,
                para_todos: true,
            },
        ),
    );
    let t = e.tarea(id).expect("tarea");
    assert_eq!(t.conflictos_pendientes, 0);
    assert!(t.conflictos.is_empty());
    assert_eq!(t.decision_para_todos, Some(Decision::Reemplazar));
}

#[test]
fn las_cifras_cambian_como_mucho_dos_veces_por_segundo() {
    let mut e = EstadoTareas::nuevo();
    let id = IdTarea(1);
    let mut cambios_cifras = 0;
    let mut cambios_barra = 0;
    let mut anterior = None;
    let mut barra = None;
    // 10 s de progreso cada 100 ms.
    for i in 0..100u64 {
        e.plegar(id, &ev(i, i * 100, progreso(i * 10, 10_000, 100 + i)));
        let t = e.tarea(id).expect("tarea");
        if anterior.as_ref() != Some(&t.cifras) {
            cambios_cifras += 1;
            anterior = Some(t.cifras.clone());
        }
        if barra != Some(t.barra) {
            cambios_barra += 1;
            barra = Some(t.barra);
        }
    }
    assert_eq!(cambios_barra, 100);
    assert_eq!(cambios_cifras, 100 * 100 / INTERVALO_CIFRAS_MS);
    // Un cambio de estado refresca las cifras fuera de su ritmo.
    e.plegar(id, &ev(100, 9_950, progreso(5000, 10_000, 1)));
    let antes = e.tarea(id).map(|t| t.cifras.clone());
    assert_eq!(
        e.plegar(id, &ev(101, 9_960, estado(EstadoTarea::Pausada))),
        Cambio::Urgente
    );
    let t = e.tarea(id).expect("tarea");
    assert_ne!(Some(&t.cifras), antes.as_ref());
    assert_eq!(t.cifras.velocidad, 1);
    assert_eq!(
        t.cifras.restante,
        Restante::Estimado(Redondeo::HorasMinutos(1, 23))
    );
    assert_eq!(t.estado, EstadoTarea::Pausada);
    // El mismo estado otra vez no es un cambio.
    assert_eq!(
        e.plegar(id, &ev(102, 9_970, estado(EstadoTarea::Pausada))),
        Cambio::Ninguno
    );
}

#[test]
fn generaciones_por_tarea() {
    let mut e = EstadoTareas::nuevo();
    let (a, b) = (IdTarea(1), IdTarea(2));
    assert_eq!(e.anadir(a), Cambio::Urgente);
    assert_eq!(e.anadir(a), Cambio::Ninguno);
    e.plegar(b, &ev(0, 0, progreso(1, 10, 1)));
    let i1 = e.instantanea();
    assert_eq!(i1.tareas.len(), 2);
    e.plegar(a, &ev(0, 0, progreso(1, 10, 1)));
    let i2 = e.instantanea();
    // Solo cambió la generación de `a`.
    assert_ne!(
        i1.tarea(a).map(|t| t.generacion),
        i2.tarea(a).map(|t| t.generacion)
    );
    assert_eq!(i1.tarea(b), i2.tarea(b));
    assert!(i2.generacion > i1.generacion);
    e.quitar(a);
    assert_eq!(e.instantanea().tareas.len(), 1);
}

#[test]
fn el_grafico_solo_con_el_nivel_2() {
    let mut e = EstadoTareas::nuevo();
    let id = IdTarea(1);
    for i in 0..10u64 {
        e.plegar(id, &ev(i, i * 100, progreso(i, 100, i * 1000)));
    }
    assert!(e.tarea(id).expect("tarea").historia.is_none());
    assert_eq!(e.mostrar_grafico(id, true), Cambio::Normal);
    // Al abrirlo, sale la historia completa (se guardaba igualmente).
    let h = e
        .tarea(id)
        .and_then(|t| t.historia.clone())
        .expect("historia");
    assert_eq!(h.len(), 10);
    e.plegar(id, &ev(10, 1000, progreso(10, 100, 5)));
    let h = e
        .tarea(id)
        .and_then(|t| t.historia.clone())
        .expect("historia");
    assert_eq!(h.len(), 11);
    e.mostrar_grafico(id, false);
    assert!(e.tarea(id).expect("tarea").historia.is_none());
}

#[test]
fn el_fin_cierra_la_tarjeta() {
    let mut e = EstadoTareas::nuevo();
    let id = IdTarea(1);
    e.plegar(id, &ev(0, 0, conflicto(1)));
    assert_eq!(e.plegar(id, &ev(1, 5, fin())), Cambio::Urgente);
    let t = e.tarea(id).expect("tarea");
    assert!(t.terminada());
    assert_eq!(t.estado, EstadoTarea::Terminada);
    assert_eq!(t.conflictos_pendientes, 0);
}

// --- R1: carriles y capacidades desde el motor ---

#[test]
fn carriles_y_capacidades_llegan_del_motor() {
    use copyza_core::{EstadoCola, FicheroActivo, IdFichero};
    use copyza_vista::estado::{Carriles, EnCurso};

    let mut e = EstadoTareas::nuevo();
    let id = IdTarea(1);
    // Sin `cola`, los carriles quedan vacíos (la ventana enseña «—»).
    e.plegar(id, &ev(0, 0, progreso(10, 100, 5)));
    assert_eq!(e.tarea(id).expect("tarea").carriles, Carriles::default());
    let activo = |n: u64, tamano: u64, hechos: u64, en_grupo: bool| FicheroActivo {
        id: IdFichero(n),
        ruta: r(&format!("/o/f{n}")),
        tamano,
        hechos,
        en_grupo,
    };
    let cola = EstadoCola {
        activos: vec![
            activo(1, 5 << 20, 1 << 20, false),
            activo(2, 9 << 20, 3 << 20, false),
            activo(3, 100, 0, true),
        ],
        pequenos_total: 60,
        pequenos_hechos: 32,
        pequenos_en_curso: 8,
        ..EstadoCola::default()
    };
    assert_eq!(
        e.plegar(id, &ev(1, 1, CuerpoEvento::Cola(cola.clone()))),
        Cambio::Normal
    );
    let t = e.tarea(id).expect("tarea");
    assert_eq!(
        t.carriles,
        Carriles {
            grande: Some(EnCurso {
                ruta: r("/o/f2"),
                tamano: 9 << 20,
                hechos: 3 << 20,
            }),
            grupo: Some((32, 100)),
        }
    );
    // La misma instantánea otra vez no cambia nada.
    assert_eq!(
        e.plegar(id, &ev(2, 2, CuerpoEvento::Cola(cola))),
        Cambio::Ninguno
    );
    // Cola vacía: sin carriles.
    e.plegar(id, &ev(3, 3, CuerpoEvento::Cola(EstadoCola::default())));
    assert_eq!(e.tarea(id).expect("tarea").carriles, Carriles::default());
    // Las capacidades del `progreso` llegan a las cifras.
    let mut p = progreso(20, 100, 5);
    if let CuerpoEvento::Progreso(p) = &mut p {
        p.capacidad_lectura = Some(900);
        p.capacidad_escritura = Some(400);
        p.coste_por_fichero = Some(70);
    }
    e.plegar(id, &ev(4, 10_000, p));
    let c = &e.tarea(id).expect("tarea").cifras;
    assert_eq!(
        (
            c.capacidad_lectura,
            c.capacidad_escritura,
            c.coste_por_fichero_us
        ),
        (Some(900), Some(400), Some(70))
    );
}
// --- fin R1 ---
