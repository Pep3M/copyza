// SPDX-License-Identifier: GPL-3.0-or-later

//! Todo cabe en la ventana más pequeña (ventana-windows): en cada pantalla,
//! lo mínimo que pide el contenido no pasa del mínimo de la ventana
//! (400×300 lógicos, 800×600 a 150 % con margen). Lo que no cabe tiene que
//! ir en un `ScrollView` o cortarse con «…»; si algo pide más, en una
//! pantalla pequeña o con la escala de Windows a 125-150 % quedaría cortado
//! por abajo sin manera de verlo, como en la 0.9.0-beta.1.
//!
//! La escala no cambia nada aquí: todo se mide en píxeles lógicos. Las
//! capturas de cada pantalla a cada escala están en docs/diseno/fase7.md
//! («La ventana en Windows»).

mod comun;

use std::path::PathBuf;

use copyza_app::{
    AjustesUi, NuevaUi, OrigenUi, PanelConflictosUi, PendienteUi, VentanaPrincipal, ventana,
};
use copyza_core::{
    CuerpoEvento, Evento, Fase, IdTarea, MetricasMotor, Operacion, Progreso, RutaEvento,
    VERSION_EVENTOS,
};
use copyza_vista::{Apertura, EstadoTareas, Idioma};
use slint::{ComponentHandle, Global, ModelRc, SharedString, VecModel};

const ANCHO: f32 = 400.0;
const ALTO: f32 = 300.0;

fn largo() -> String {
    "/media/usuario/Disco externo de copias/".repeat(8)
}

fn modelo<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(v))
}

/// Comprueba la pantalla que deja `preparar` y apunta lo que no cabe.
fn mirar(nombre: &str, preparar: impl FnOnce(&VentanaPrincipal), fallos: &mut Vec<String>) {
    let v = comun::ventana();
    v.window().set_size(slint::LogicalSize::new(ANCHO, ALTO));
    comun::mostrar(&v);
    preparar(&v);
    comun::asentar();
    let (ancho, alto) = (v.get_contenido_min_ancho(), v.get_contenido_min_alto());
    if ancho > ANCHO || alto > ALTO {
        fallos.push(format!(
            "{nombre}: pide {ancho}×{alto}, la ventana mínima es {ANCHO}×{ALTO}"
        ));
    }
    let _ = v.hide();
}

fn ev(estado: &mut EstadoTareas, id: IdTarea, seq: u64, cuerpo: CuerpoEvento) {
    estado.plegar(
        id,
        &Evento {
            v: VERSION_EVENTOS,
            seq,
            ms: seq * 600,
            cuerpo,
        },
    );
}

/// Copias en marcha con una ruta larga, como las de tests/ventana.rs.
fn copias(n: u64, apertura: Apertura) -> impl FnOnce(&VentanaPrincipal) {
    move |v| {
        let mut e = EstadoTareas::nuevo();
        for i in 0..n {
            let id = IdTarea(0x00c0_ffee_0000_0001 + i);
            ev(
                &mut e,
                id,
                1,
                CuerpoEvento::Inicio {
                    id_tarea: format!("{:016x}", id.0),
                    operacion: Operacion::Copiar,
                    origenes: vec![RutaEvento(PathBuf::from(largo()))],
                    destino: RutaEvento(PathBuf::from(largo())),
                    reanudada: false,
                    backend: "io_uring".to_owned(),
                    hilos: 4,
                    diario: None,
                    discos_origenes: Vec::new(),
                    discos_destino: None,
                },
            );
            e.mostrar_grafico(id, true);
            for (seq, hechos) in [(2, 100), (3, 420)] {
                ev(
                    &mut e,
                    id,
                    seq,
                    CuerpoEvento::Progreso(Progreso {
                        capacidad_lectura: None,
                        capacidad_escritura: None,
                        coste_por_fichero: None,
                        reparto: Vec::new(),
                        fase: Fase::Copiando,
                        bytes_hechos: hechos,
                        bytes_total: 1000,
                        ficheros_hechos: 120,
                        ficheros_total: 300,
                        total_definitivo: true,
                        bytes_verificados: 0,
                        velocidad: 85_300_000,
                        restante_s: Some(720),
                        restante_minimo_s: None,
                        limita: None,
                        fichero_actual: Some(RutaEvento(PathBuf::from(largo()))),
                        errores: 0,
                        conflictos_pendientes: 0,
                        motor: MetricasMotor::default(),
                    }),
                );
            }
        }
        ventana::aplicar(v, &e.instantanea(), Idioma::Es, apertura);
    }
}

fn nueva(v: &VentanaPrincipal) {
    let n = NuevaUi::get(v);
    n.set_origenes(modelo(
        (0..6)
            .map(|i| OrigenUi {
                nombre: format!("fichero {i}.bin").into(),
                ruta: largo().into(),
            })
            .collect(),
    ));
    n.set_destino(largo().into());
    n.set_aviso(format!("Un aviso largo: {}", largo()).into());
    n.set_abierta(true);
}

#[test]
fn cada_pantalla_cabe_en_la_ventana_minima() {
    let mut fallos = Vec::new();
    mirar("Copias sin copias", |_| {}, &mut fallos);
    mirar(
        "Copias sin copias, con pendientes",
        |v| {
            v.set_pendientes(modelo(
                (0..8)
                    .map(|_| PendienteUi {
                        ruta: largo().into(),
                        titulo: largo().into(),
                        detalle: largo().into(),
                    })
                    .collect(),
            ));
        },
        &mut fallos,
    );
    mirar("Nueva copia", nueva, &mut fallos);
    mirar(
        "Nuevo movimiento",
        |v| {
            nueva(v);
            NuevaUi::get(v).set_mover(true);
        },
        &mut fallos,
    );
    for estado in 1..=3 {
        mirar(
            &format!("Vista previa (estado {estado})"),
            |v| {
                nueva(v);
                let n = NuevaUi::get(v);
                n.set_resumen_previa(modelo(vec![SharedString::from(largo())]));
                n.set_progreso_previa(largo().into());
                n.set_no_cabe(true);
                n.set_estado_previa(estado);
            },
            &mut fallos,
        );
    }
    mirar("Registro", |v| v.set_historial_abierto(true), &mut fallos);
    for seccion in 0..=8 {
        mirar(
            &format!("Ajustes, sección {seccion}"),
            |v| {
                let a = AjustesUi::get(v);
                a.set_abierto(true);
                a.set_seccion(seccion);
            },
            &mut fallos,
        );
    }
    for apertura in [
        Apertura::Simple,
        Apertura::ConGrafica,
        Apertura::ConGraficaYCola,
    ] {
        mirar(
            &format!("Una copia ({apertura:?})"),
            copias(1, apertura),
            &mut fallos,
        );
        mirar(
            &format!("Tres copias ({apertura:?})"),
            copias(3, apertura),
            &mut fallos,
        );
    }
    mirar(
        "Conflictos",
        |v| {
            copias(1, Apertura::Simple)(v);
            v.set_panel_conflictos(PanelConflictosUi {
                tarea: "00c0ffee00000001".into(),
                titulo: largo().into(),
                resumen: largo().into(),
                conflictos: 3,
                errores: 2,
                ..Default::default()
            });
        },
        &mut fallos,
    );
    mirar(
        "Aviso de la ventana",
        |v| v.set_aviso(largo().into()),
        &mut fallos,
    );
    assert!(fallos.is_empty(), "no caben:\n{}", fallos.join("\n"));
}
