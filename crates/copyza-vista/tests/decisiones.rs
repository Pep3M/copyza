// SPDX-License-Identifier: GPL-3.0-or-later

//! Decisiones de conflictos y errores (fase3 §7.E) sin Slint: qué manda cada
//! botón, la lista virtual del panel, la política recordada, «Reintentar los
//! fallidos» y una tarea de verdad con 1 000 conflictos que no espera a nadie.

mod comun;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use comun::*;
use copyza_core::{
    CuerpoEvento, Decision, Destino, ErrorCopia, ErrorMotor, EstadoTarea, Etapa, IdConflicto,
    IdTarea, Operacion, PoliticaConflictos, Resolucion, Resultado, TipoError,
};
use copyza_vista::decisiones::{
    self, Alcance, CambioLista, Decisor, ListaConflictos, Recordadas, Reintento,
};
use copyza_vista::estado::ConflictoVista;
use copyza_vista::fecha::Zona;
use copyza_vista::{EstadoTareas, Idioma};

/// Mando falso: apunta lo que recibe.
#[derive(Default)]
struct DecisorFalso {
    recibido: RefCell<Vec<(IdConflicto, Decision, bool)>>,
}

impl Decisor for DecisorFalso {
    fn decidir(
        &self,
        id: IdConflicto,
        decision: Decision,
        para_todos: bool,
    ) -> Result<(), ErrorMotor> {
        self.recibido.borrow_mut().push((id, decision, para_todos));
        Ok(())
    }
}

#[test]
fn cada_boton_manda_su_decision_y_su_alcance() {
    let falso = DecisorFalso::default();
    let mut esperado = Vec::new();
    for (i, d) in decisiones::DECISIONES.iter().enumerate() {
        for (a, para_todos, recordar) in [
            (Alcance::Este, false, None),
            (Alcance::TodosDeEstaCopia, true, None),
            (Alcance::Siempre, true, Some(decisiones::resolucion(*d))),
        ] {
            let id = IdConflicto(i as u64 * 10 + para_todos as u64);
            let o = decisiones::orden(id, *d, a);
            assert_eq!(o.para_todos, para_todos);
            assert_eq!(o.recordar, recordar);
            decisiones::enviar(&falso, &o).expect("enviar");
            esperado.push((id, *d, para_todos));
        }
    }
    assert_eq!(*falso.recibido.borrow(), esperado);
    // «Reemplazar si es más nuevo» es la decisión del motor de la Fase 3.
    assert_eq!(
        decisiones::resolucion(Decision::ReemplazarSiMasNuevo),
        Resolucion::ReemplazarSiMasNuevo
    );
}

fn conflicto_vista(id: u64) -> ConflictoVista {
    let CuerpoEvento::ConflictoPendiente {
        id,
        ruta,
        destino,
        origen,
        existente,
    } = conflicto(id)
    else {
        unreachable!("conflicto() da un ConflictoPendiente")
    };
    ConflictoVista {
        id,
        ruta,
        destino,
        origen,
        existente,
    }
}

fn lista(ids: impl IntoIterator<Item = u64>) -> Arc<Vec<ConflictoVista>> {
    Arc::new(ids.into_iter().map(conflicto_vista).collect())
}

/// Lo que haría el modelo de Slint con los cambios: así se comprueba que,
/// aplicados en orden, dejan la misma lista que la instantánea.
fn aplicar(modelo: &mut Vec<u64>, cambios: &[CambioLista]) -> usize {
    let mut filas_tocadas = 0;
    for c in cambios {
        match c {
            CambioLista::Quitar(i) => {
                modelo.remove(*i);
                filas_tocadas += 1;
            }
            CambioLista::Anadir(v) => {
                modelo.extend(v.iter().map(|c| c.id.0));
                filas_tocadas += v.len();
            }
            CambioLista::Vaciar => {
                modelo.clear();
                filas_tocadas += 1;
            }
        }
    }
    filas_tocadas
}

/// La lista virtual: aplicar una instantánea cuesta lo que cambió, no lo que
/// hay. Con 1 000 filas, un conflicto nuevo es una fila añadida y uno
/// decidido, una quitada.
#[test]
fn la_lista_solo_toca_lo_que_cambia() {
    let mut l = ListaConflictos::nueva();
    let mut modelo = Vec::new();

    let mil = lista(0..1000);
    let n = aplicar(&mut modelo, &l.actualizar(&mil));
    assert_eq!(n, 1000);
    assert_eq!(modelo, (0..1000).collect::<Vec<_>>());

    // La misma instantánea (el mismo `Arc`): nada.
    assert!(l.actualizar(&mil).is_empty());

    // Para 10 y para 1 000 filas, un conflicto nuevo toca una fila.
    for base in [10u64, 1000] {
        let mut l = ListaConflictos::nueva();
        let mut m = Vec::new();
        aplicar(&mut m, &l.actualizar(&lista(0..base)));
        let cambios = l.actualizar(&lista(0..=base));
        assert_eq!(aplicar(&mut m, &cambios), 1, "con {base} filas");
        assert_eq!(m.len() as u64, base + 1);
    }

    // El motor confirma una decisión tomada desde fuera (otro botón, la CLI):
    // se quita esa fila y nada más.
    let sin_500: Vec<u64> = (0..1000).filter(|i| *i != 500).collect();
    let cambios = l.actualizar(&lista(sin_500.clone()));
    assert_eq!(cambios, vec![CambioLista::Quitar(500)]);
    aplicar(&mut modelo, &cambios);
    assert_eq!(modelo, sin_500);

    // Decidido aquí: la fila se va en el acto y, aunque la instantánea
    // siguiente aún lo traiga (el motor no lo ha confirmado), no vuelve.
    assert_eq!(l.decidido(IdConflicto(7)), Some(7));
    modelo.remove(7);
    assert_eq!(l.pendientes(999), 998);
    let cambios = l.actualizar(&lista(sin_500.iter().copied().chain([1000])));
    assert_eq!(aplicar(&mut modelo, &cambios), 1);
    assert!(!modelo.contains(&7));
    assert_eq!(*modelo.last().expect("fila"), 1000);
    // Cuando el motor lo confirma, se olvida.
    let confirmado: Vec<u64> = sin_500
        .iter()
        .copied()
        .chain([1000])
        .filter(|i| *i != 7)
        .collect();
    assert!(l.actualizar(&lista(confirmado.clone())).is_empty());
    assert_eq!(l.sin_confirmar(), 0);
    assert_eq!(modelo, confirmado);

    // «Para todos»: se vacía y no vuelve nada aunque lleguen más.
    assert_eq!(l.decididos_todos(), Some(CambioLista::Vaciar));
    modelo.clear();
    assert!(
        l.actualizar(&lista(confirmado.iter().copied().chain([2000])))
            .is_empty()
    );
    assert_eq!(l.filas(), 0);
    assert_eq!(l.pendientes(1000), 0);
}

/// Una lista nueva que no es subsecuencia de la vieja (no debería pasar)
/// también acaba igual que la instantánea.
#[test]
fn la_lista_se_recupera_de_un_orden_raro() {
    let mut l = ListaConflictos::nueva();
    let mut modelo = Vec::new();
    aplicar(&mut modelo, &l.actualizar(&lista([1, 2, 3])));
    aplicar(&mut modelo, &l.actualizar(&lista([3, 1, 4])));
    assert_eq!(modelo, vec![3, 1, 4]);
    assert_eq!(l.filas(), 3);
}

#[test]
fn recordar_siempre_cambia_la_politica_siguiente_y_se_guarda() {
    let t = tempfile::tempdir().expect("tmp");
    let ruta = t.path().join("config").join("ajustes.json");
    // Unos ajustes con otras cosas que no se deben perder.
    let previos = copyza_vista::Ajustes {
        reducir_movimiento: true,
        ..Default::default()
    };
    copyza_vista::ajustes::guardar(&ruta, &previos).expect("guardar");

    let r = Recordadas::nueva(Some(ruta.clone()));
    assert_eq!(r.politica(Resolucion::Preguntar), Resolucion::Preguntar);
    let otra = r.clone();
    r.recordar(Resolucion::ReemplazarSiMasNuevo);
    // Los clones comparten lo recordado: la siguiente copia ya lo ve.
    assert_eq!(
        otra.politica(Resolucion::Preguntar),
        Resolucion::ReemplazarSiMasNuevo
    );
    otra.guardar().expect("guardar");
    let leidos = copyza_vista::ajustes::cargar(&ruta);
    assert!(leidos.problema.is_none());
    assert_eq!(leidos.ajustes.conflictos, Resolucion::ReemplazarSiMasNuevo);
    assert!(leidos.ajustes.reducir_movimiento);

    // Sin ruta no se escribe nada, pero se recuerda igual.
    let sin = Recordadas::nueva(None);
    sin.recordar(Resolucion::Saltar);
    sin.guardar().expect("sin ruta");
    assert_eq!(sin.politica(Resolucion::Preguntar), Resolucion::Saltar);
}

fn error_en(origen: &str, destino: Option<&str>) -> ErrorCopia {
    ErrorCopia::nuevo(
        Etapa::Copia,
        TipoError::SinPermiso,
        PathBuf::from(origen),
        destino.map(PathBuf::from),
        "permiso denegado",
        1,
    )
}

#[test]
fn reintentar_agrupa_por_carpeta_de_destino() {
    let mut e = EstadoTareas::nuevo();
    let id = IdTarea(1);
    e.plegar(
        id,
        &ev(
            0,
            0,
            CuerpoEvento::Inicio {
                id_tarea: "0000000000000001".to_owned(),
                operacion: Operacion::Mover,
                origenes: vec![r("/o/fotos")],
                destino: r("/d"),
                reanudada: false,
                backend: "std".to_owned(),
                hilos: 4,
                diario: None,
                discos_origenes: Vec::new(),
                discos_destino: None,
            },
        ),
    );
    let errores = [
        error_en("/o/fotos/a.jpg", Some("/d/fotos/a.jpg")),
        error_en("/o/fotos/b.jpg", Some("/d/fotos/b.jpg")),
        // Repetido (reintentos del motor): una vez.
        error_en("/o/fotos/b.jpg", Some("/d/fotos/b.jpg")),
        // Sin destino: se calcula con el origen y el destino de la tarea.
        error_en("/o/fotos/viaje/c.jpg", None),
        // Con otro nombre en el destino: tarea propia.
        error_en("/o/fotos/d.jpg", Some("/d/fotos/d (1).jpg")),
        // No cuelga de ningún origen ni trae destino: no se puede ubicar.
        error_en("/otro/e.jpg", None),
    ];
    for (i, err) in errores.iter().enumerate() {
        e.plegar(
            id,
            &ev(1 + i as u64, 10, CuerpoEvento::Error { error: err.clone() }),
        );
    }
    let t = e.tarea(id).expect("tarea").clone();
    // Sin terminar, no se ofrece.
    assert!(!decisiones::se_puede_reintentar(&t));
    let mut informe = match fin() {
        CuerpoEvento::Fin(i) => i,
        _ => unreachable!("fin() da un Fin"),
    };
    informe.resultado = Resultado::CompletadaConErrores;
    informe.errores = errores.to_vec();
    e.plegar(id, &ev(20, 100, CuerpoEvento::Fin(informe)));
    let t = e.tarea(id).expect("tarea").clone();
    assert!(decisiones::se_puede_reintentar(&t));

    let r = decisiones::reintentos(&t);
    assert_eq!(
        r,
        vec![
            Reintento {
                operacion: Operacion::Mover,
                origenes: vec![
                    PathBuf::from("/o/fotos/a.jpg"),
                    PathBuf::from("/o/fotos/b.jpg")
                ],
                destino: Destino::Carpeta(PathBuf::from("/d/fotos")),
            },
            Reintento {
                operacion: Operacion::Mover,
                origenes: vec![PathBuf::from("/o/fotos/viaje/c.jpg")],
                destino: Destino::Carpeta(PathBuf::from("/d/fotos/viaje")),
            },
            Reintento {
                operacion: Operacion::Mover,
                origenes: vec![PathBuf::from("/o/fotos/d.jpg")],
                destino: Destino::Ruta(PathBuf::from("/d/fotos/d (1).jpg")),
            },
        ]
    );
    assert_eq!(decisiones::ficheros_de(&r), 4);
}

#[test]
fn textos_del_panel() {
    assert_eq!(
        decisiones::resumen(3, 2, Idioma::Es),
        "3 conflictos, 2 errores"
    );
    assert_eq!(decisiones::resumen(1, 0, Idioma::Es), "1 conflicto");
    assert_eq!(decisiones::resumen(0, 1, Idioma::En), "1 error");
    assert_eq!(
        decisiones::resumen(1200, 0, Idioma::Es),
        "1\u{a0}200 conflictos"
    );
    assert_eq!(decisiones::mas(1000, 1000, Idioma::Es), "");
    assert!(decisiones::mas(2345, 1000, Idioma::Es).starts_with("Y 1\u{a0}345 más"));
    assert!(decisiones::aviso_esperando(3, Idioma::Es).contains("3 conflictos"));
    let viejo = copyza_core::DatosLado {
        tamano: 1_200_000,
        modificado_ms: Some(1_797_861_780_000),
    };
    let nuevo = copyza_core::DatosLado {
        tamano: 10,
        modificado_ms: Some(1_797_861_780_001),
    };
    assert_eq!(
        decisiones::lado(&viejo, Idioma::Es, Zona::Reglas(|_| 3600)),
        "1,2\u{a0}MB · 21/12/2026 15:03"
    );
    assert!(decisiones::origen_mas_nuevo(&nuevo, &viejo));
    assert_eq!(
        decisiones::comparacion(&nuevo, &viejo, Idioma::Es),
        "El que se copia es más nuevo"
    );
}

/// Corre la tarea plegando sus eventos hasta que `listo` diga que basta o
/// pase el plazo (solo para no colgar la batería si algo falla).
fn plegar_hasta(
    e: &mut EstadoTareas,
    tarea: &copyza_core::Tarea,
    mut listo: impl FnMut(&EstadoTareas) -> bool,
) -> bool {
    let plazo = Instant::now() + Duration::from_secs(60);
    while Instant::now() < plazo {
        match tarea.eventos().recv_timeout(Duration::from_millis(50)) {
            Ok(ev) => {
                e.plegar(tarea.id(), &ev);
            }
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                return listo(e);
            }
        }
        if listo(e) {
            return true;
        }
    }
    false
}

fn ficheros(dir: &Path) -> usize {
    std::fs::read_dir(dir).map(|l| l.count()).unwrap_or(0)
}

/// Una tarea de verdad con 1 000 conflictos y 200 ficheros nuevos, política
/// `preguntar` y nadie que responda: la copia del resto no espera a nadie
/// (los 200 llegan al destino y la tarea pasa a `esperando_decisiones` con
/// los 1 000 pendientes); luego «Reemplazar si es más nuevo» para todos por
/// el `Mando` la termina.
#[test]
fn mil_conflictos_no_frenan_la_copia() {
    let t = tempfile::tempdir().expect("tmp");
    let origen = t.path().join("origen");
    let destino = t.path().join("destino");
    let choca = origen.join("choca");
    let nuevos = origen.join("nuevos");
    std::fs::create_dir_all(&choca).expect("carpeta");
    std::fs::create_dir_all(&nuevos).expect("carpeta");
    std::fs::create_dir_all(destino.join("origen").join("choca")).expect("carpeta");
    for i in 0..1000 {
        std::fs::write(choca.join(format!("c{i}.txt")), format!("nuevo {i}")).expect("escribir");
        std::fs::write(
            destino
                .join("origen")
                .join("choca")
                .join(format!("c{i}.txt")),
            b"viejo",
        )
        .expect("escribir");
    }
    // Los del destino, más viejos que los del origen.
    let antes = std::time::SystemTime::now() - Duration::from_secs(3600);
    for i in 0..1000 {
        let f = std::fs::File::options()
            .write(true)
            .open(
                destino
                    .join("origen")
                    .join("choca")
                    .join(format!("c{i}.txt")),
            )
            .expect("abrir");
        f.set_modified(antes).expect("fecha");
    }
    for i in 0..200 {
        std::fs::write(nuevos.join(format!("n{i}.txt")), format!("n {i}")).expect("escribir");
    }
    let mut pet = peticion(&origen, &destino, &t.path().join("diarios"));
    pet.opciones.conflictos = PoliticaConflictos {
        saltar_identicos: true,
        si_difieren: Resolucion::Preguntar,
    };
    let tarea = motor().iniciar(pet).expect("iniciar");
    let id = tarea.id();
    let mut e = EstadoTareas::nuevo();

    let espera = plegar_hasta(&mut e, &tarea, |e| {
        e.tarea(id)
            .is_some_and(|t| t.estado == EstadoTarea::EsperandoDecisiones)
    });
    assert!(espera, "la tarea no llegó a esperar decisiones");
    let v = e.tarea(id).expect("tarea").clone();
    assert_eq!(v.conflictos_pendientes, 1000);
    assert_eq!(v.conflictos.len(), 1000);
    // Lo que no chocaba ya está copiado sin que nadie decidiera nada.
    assert_eq!(ficheros(&destino.join("origen").join("nuevos")), 200);
    let inst = e.instantanea();
    assert_eq!(decisiones::esperan_decisiones(&inst), 1000);

    // La lista del panel toma las 1 000 filas de una vez.
    let mut l = ListaConflictos::nueva();
    let cambios = l.actualizar(&v.conflictos);
    assert_eq!(l.filas(), 1000);
    assert_eq!(cambios.len(), 1);

    // Uno solo, «saltar»; luego el resto, «reemplazar si es más nuevo».
    let mando = tarea.mando();
    let uno = l.id(0).expect("fila");
    decisiones::enviar(
        &mando,
        &decisiones::orden(uno, Decision::Saltar, Alcance::Este),
    )
    .expect("decidir");
    let otro = l.id(1).expect("fila");
    decisiones::enviar(
        &mando,
        &decisiones::orden(
            otro,
            Decision::ReemplazarSiMasNuevo,
            Alcance::TodosDeEstaCopia,
        ),
    )
    .expect("decidir");
    let fin = plegar_hasta(&mut e, &tarea, |e| {
        e.tarea(id).is_some_and(|t| t.terminada())
    });
    assert!(fin, "la tarea no terminó");
    let v = e.tarea(id).expect("tarea");
    assert_eq!(v.conflictos_pendientes, 0);
    assert_eq!(v.decision_para_todos, Some(Decision::ReemplazarSiMasNuevo));
    let informe = tarea.esperar().expect("esperar");
    // Un fichero saltado que existía cuenta como «completada con errores»
    // (fase1 §7.1), pero sin ningún error.
    assert_eq!(informe.resultado, Resultado::CompletadaConErrores);
    assert!(informe.errores.is_empty(), "{:?}", informe.errores.first());
    assert_eq!(informe.acciones.saltados_existentes, 1);
    // El saltado sigue viejo; los demás, reemplazados (el origen era más
    // nuevo).
    let leer = |i: u64| {
        std::fs::read_to_string(
            destino
                .join("origen")
                .join("choca")
                .join(format!("c{i}.txt")),
        )
        .expect("leer")
    };
    let mut viejos = 0;
    for i in 0..1000 {
        if leer(i) == "viejo" {
            viejos += 1;
        } else {
            assert_eq!(leer(i), format!("nuevo {i}"));
        }
    }
    assert_eq!(viejos, 1, "solo el saltado sigue como estaba");
}
