// SPDX-License-Identifier: GPL-3.0-or-later

//! Una tarea de verdad (con los dobles de `copyza_core::pruebas`) a través
//! del puente, y la misma tarea reproducida desde su traza JSON (como la que
//! graba `copyza cp --json`): dan las mismas instantáneas.

mod comun;

use std::time::Duration;

use comun::*;
use copyza_core::{
    CuerpoEvento, Decision, EstadoTarea, Evento, PoliticaConflictos, Resolucion, Resultado,
};
use copyza_vista::{EstadoTareas, Instantanea, Puente, RelojReal};

/// Las generaciones dependen del orden en que el puente atiende órdenes y
/// eventos (p. ej. pedir el gráfico): se comparan sin ellas.
fn sin_generaciones(mut i: Instantanea) -> Instantanea {
    i.generacion = 0;
    for t in &mut i.tareas {
        t.generacion = 0;
    }
    i
}

/// Copia un árbol con un conflicto (política `preguntar`, que se responde
/// por el mando al verlo pasar) y devuelve los eventos tal como salieron y
/// la última instantánea que entregó el puente.
fn copiar_por_el_puente() -> (Vec<Evento>, Instantanea) {
    let t = tempfile::tempdir().expect("tmp");
    let origen = t.path().join("origen");
    let destino = t.path().join("destino");
    sembrar(&origen, 120, 3000);
    // Un fichero que ya existe y difiere: conflicto pendiente.
    std::fs::create_dir_all(destino.join("origen")).expect("carpeta");
    std::fs::write(destino.join("origen").join("f0.bin"), b"distinto").expect("escribir");
    let mut pet = peticion(&origen, &destino, &t.path().join("diarios"));
    pet.opciones.conflictos = PoliticaConflictos {
        saltar_identicos: true,
        si_difieren: Resolucion::Preguntar,
    };
    let tarea = motor().iniciar(pet).expect("iniciar");
    let id = tarea.id();
    let mando = tarea.mando();

    let puente = Puente::iniciar(|| {}, RelojReal::nuevo()).expect("puente");
    let buzon = puente.buzon();
    // Entre el motor y el puente, un hilo que apunta cada evento (la «traza
    // grabada») y responde al conflicto, como haría el usuario.
    let (tx, rx) = crossbeam_channel::bounded(1024);
    puente.anadir(id, rx);
    puente.mostrar_grafico(id, true);
    let eventos = tarea.eventos().clone();
    let grabador = std::thread::spawn(move || {
        let mut grabados = Vec::new();
        for ev in eventos.iter() {
            if let CuerpoEvento::ConflictoPendiente { id, .. } = &ev.cuerpo {
                mando
                    .decidir(*id, Decision::Saltar, false)
                    .expect("decidir");
            }
            grabados.push(ev.clone());
            if tx.send(ev).is_err() {
                break;
            }
        }
        grabados
    });
    let grabados = grabador.join().expect("grabador");
    let informe = tarea.esperar().expect("informe");
    assert_eq!(
        informe.resultado,
        Resultado::CompletadaConErrores,
        "{informe:?}"
    );
    // Cuando `exportar_eventos` responde, el puente ya plegó todo lo que
    // recibió; tras el siguiente tic, el buzón tiene la última instantánea.
    let exportados = puente
        .exportar_eventos(id)
        .recv_timeout(Duration::from_secs(30))
        .expect("respuesta")
        .expect("tarea");
    assert_eq!(exportados, grabados);
    std::thread::sleep(Duration::from_millis(300));
    let ultima = buzon.tomar().expect("instantánea");
    (grabados, ultima)
}

#[test]
fn la_traza_grabada_da_las_mismas_instantaneas_que_el_motor_en_vivo() {
    let (grabados, en_vivo) = copiar_por_el_puente();
    let id = en_vivo.tareas[0].id;
    let t = &en_vivo.tareas[0];
    assert!(t.terminada());
    assert_eq!(t.estado, EstadoTarea::Terminada);
    assert_eq!(t.cifras.ficheros_hechos, t.cifras.ficheros_total);
    assert!(t.historia.as_ref().is_some_and(|h| !h.is_empty()));
    assert!(
        grabados
            .iter()
            .any(|e| matches!(e.cuerpo, CuerpoEvento::ConflictoPendiente { .. }))
    );
    assert!(
        grabados
            .iter()
            .any(|e| matches!(e.cuerpo, CuerpoEvento::ConflictoDecidido { .. }))
    );

    // La traza, como la escribe `copyza cp --json`: una línea por evento.
    let traza: Vec<String> = grabados.iter().map(|e| e.a_json().expect("json")).collect();

    // Plegado de los eventos en vivo y de la traza leída, evento a evento.
    let mut vivo = EstadoTareas::nuevo();
    let mut leido = EstadoTareas::nuevo();
    for e in [&mut vivo, &mut leido] {
        e.anadir(id);
        e.mostrar_grafico(id, true);
    }
    for (ev, linea) in grabados.iter().zip(&traza) {
        let reproducido = Evento::de_json(linea).expect("línea de la traza");
        assert_eq!(&reproducido, ev);
        assert_eq!(vivo.plegar(id, ev), leido.plegar(id, &reproducido));
        assert_eq!(vivo.instantanea(), leido.instantanea());
    }
    // Y la última instantánea que entregó el puente es la misma.
    assert_eq!(
        sin_generaciones(leido.instantanea()),
        sin_generaciones(en_vivo)
    );
}

/// Traza de verdad grabada con `copyza cp --json` (40 ficheros a tmpfs; las
/// rutas, cambiadas a `/tmp/traza`): se lee entera y da una tarjeta
/// terminada que cuadra con el informe.
#[test]
fn traza_grabada_con_la_cli() {
    let texto = include_str!("trazas/pequena.jsonl");
    let eventos: Vec<Evento> = texto
        .lines()
        .map(|l| Evento::de_json(l).expect("línea de la traza"))
        .collect();
    let id = copyza_core::IdTarea(0x2bef_f00a_7201_c835);
    let mut e = EstadoTareas::nuevo();
    let mut otra = EstadoTareas::nuevo();
    for ev in &eventos {
        e.plegar(id, ev);
        otra.plegar(id, ev);
        assert_eq!(e.instantanea(), otra.instantanea());
    }
    let t = e.tarea(id).expect("tarea");
    let informe = t.informe.as_ref().expect("informe");
    assert_eq!(informe.resultado, Resultado::Completada);
    assert_eq!(t.cifras.ficheros_hechos, informe.ficheros);
    assert_eq!(t.barra.permil, 1000);
    assert_eq!(t.escaneo.ficheros, 40);
    assert_eq!(t.avisos_total, 1);
    assert_eq!(t.estrategias.len(), 1);
    assert_eq!(t.clase_destino(), Some(copyza_core::ClaseDisco::Memoria));
}
