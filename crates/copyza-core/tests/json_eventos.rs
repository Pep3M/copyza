// SPDX-License-Identifier: GPL-3.0-or-later

//! JSON de referencia: uno por tipo de evento (`docs/diseno/fase1.md`, §7).
//! Cambiar una de estas cadenas obliga a pensar si sube `VERSION_EVENTOS`.

use std::path::PathBuf;

use copyza_core::{
    Accion, CuerpoEvento, DatosLado, Decision, ErrorCopia, EstadoTarea, Etapa, Evento, Fase,
    IdConflicto, Informe, MetricasMotor, MotivoEstrategia, Operacion, Progreso, Resolucion,
    Resultado, ResumenAcciones, RutaEvento, TipoAviso, TipoError, VERSION_EVENTOS,
};

fn linea(cuerpo: CuerpoEvento) -> String {
    Evento {
        v: VERSION_EVENTOS,
        seq: 1,
        ms: 2,
        cuerpo,
    }
    .a_json()
    .expect("serializa")
}

fn r(s: &str) -> RutaEvento {
    RutaEvento(PathBuf::from(s))
}

fn error() -> ErrorCopia {
    ErrorCopia::nuevo(
        Etapa::Copia,
        TipoError::EnUso,
        PathBuf::from("/o/a"),
        Some(PathBuf::from("/d/a")),
        "ocupado",
        1,
    )
}

/// BLAKE3 de la cadena vacía (vector oficial).
const H: &str = "blake3:af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262";

#[test]
fn inicio() {
    assert_eq!(
        linea(CuerpoEvento::Inicio {
            id_tarea: "00000000000000ff".to_owned(),
            operacion: Operacion::Copiar,
            origenes: vec![r("/o")],
            destino: r("/d"),
            reanudada: false,
            backend: "bloqueante".to_owned(),
            hilos: 8,
            diario: Some(r("/j/00000000000000ff.redb")),
            discos_origenes: Vec::new(),
            discos_destino: None,
        }),
        r#"{"v":1,"seq":1,"ms":2,"tipo":"inicio","id_tarea":"00000000000000ff","operacion":"copiar","origenes":["/o"],"destino":"/d","reanudada":false,"backend":"bloqueante","hilos":8,"diario":"/j/00000000000000ff.redb"}"#
    );
}

#[test]
fn escaneo() {
    assert_eq!(
        linea(CuerpoEvento::Escaneo {
            ficheros: 3,
            carpetas: 1,
            bytes: 10,
            terminado: true
        }),
        r#"{"v":1,"seq":1,"ms":2,"tipo":"escaneo","ficheros":3,"carpetas":1,"bytes":10,"terminado":true}"#
    );
}

#[test]
fn estrategia() {
    assert_eq!(
        linea(CuerpoEvento::Estrategia {
            accion: Accion::Flujo,
            motivo: MotivoEstrategia::VolumenesDistintos,
            texto: MotivoEstrategia::VolumenesDistintos.texto().to_owned(),
            clase_origen: None,
            clase_destino: None,
        }),
        r#"{"v":1,"seq":1,"ms":2,"tipo":"estrategia","accion":"flujo","motivo":"volumenes_distintos","texto":"Volúmenes distintos: se copian los datos."}"#
    );
}

#[test]
fn plan() {
    assert_eq!(
        linea(CuerpoEvento::Plan {
            ruta: r("/o/a"),
            destino: r("/d/a"),
            accion: Accion::Comparar,
            tamano: 5
        }),
        r#"{"v":1,"seq":1,"ms":2,"tipo":"plan","ruta":"/o/a","destino":"/d/a","accion":"comparar","tamano":5}"#
    );
}

#[test]
fn progreso() {
    assert_eq!(
        linea(CuerpoEvento::Progreso(Progreso {
            fase: Fase::Copiando,
            bytes_hechos: 1,
            bytes_total: 2,
            ficheros_hechos: 3,
            ficheros_total: 4,
            total_definitivo: true,
            bytes_verificados: 5,
            velocidad: 6,
            restante_s: Some(7),
            fichero_actual: Some(r("/o/a")),
            errores: 0,
            conflictos_pendientes: 0,
            motor: MetricasMotor {
                ejecutores: 8,
                verificadores: 4,
                ..MetricasMotor::default()
            },
        })),
        r#"{"v":1,"seq":1,"ms":2,"tipo":"progreso","fase":"copiando","bytes_hechos":1,"bytes_total":2,"ficheros_hechos":3,"ficheros_total":4,"total_definitivo":true,"bytes_verificados":5,"velocidad":6,"restante_s":7,"fichero_actual":"/o/a","errores":0,"conflictos_pendientes":0,"motor":{"cola_escaneo":0,"cola_ejecucion":0,"cola_verificacion":0,"cola_diario":0,"ejecutores_activos":0,"ejecutores":8,"verificadores_activos":0,"verificadores":4}}"#
    );
}

#[test]
fn fichero_terminado() {
    assert_eq!(
        linea(CuerpoEvento::FicheroTerminado {
            ruta: r("/o/a"),
            destino: r("/d/a"),
            accion: Accion::Flujo,
            tamano: 0,
            huella: Some(copyza_hash::hash_bytes(copyza_core::Algoritmo::Blake3, b"")),
            verificado: true,
        }),
        format!(
            r#"{{"v":1,"seq":1,"ms":2,"tipo":"fichero_terminado","ruta":"/o/a","destino":"/d/a","accion":"flujo","tamano":0,"huella":"{H}","verificado":true}}"#
        )
    );
}

#[test]
fn conflicto_resuelto() {
    assert_eq!(
        linea(CuerpoEvento::ConflictoResuelto {
            ruta: r("/o/a"),
            destino: r("/d/a"),
            resolucion: Resolucion::ReemplazarSiMasNuevo,
            identicos: false,
            huella: None,
            nombre_final: None,
        }),
        r#"{"v":1,"seq":1,"ms":2,"tipo":"conflicto_resuelto","ruta":"/o/a","destino":"/d/a","resolucion":"reemplazar_si_mas_nuevo","identicos":false}"#
    );
}

/// Idénticos: la huella va en el evento (campo opcional, misma versión).
#[test]
fn conflicto_resuelto_identicos_con_huella() {
    assert_eq!(
        linea(CuerpoEvento::ConflictoResuelto {
            ruta: r("/o/a"),
            destino: r("/d/a"),
            resolucion: Resolucion::Saltar,
            identicos: true,
            huella: Some(copyza_hash::hash_bytes(copyza_core::Algoritmo::Blake3, b"")),
            nombre_final: None,
        }),
        format!(
            r#"{{"v":1,"seq":1,"ms":2,"tipo":"conflicto_resuelto","ruta":"/o/a","destino":"/d/a","resolucion":"saltar","identicos":true,"huella":"{H}"}}"#
        )
    );
}

/// `conservar_ambos` con un nombre alternativo que ya era idéntico al origen.
#[test]
fn conflicto_resuelto_conservar_ambos_identico() {
    assert_eq!(
        linea(CuerpoEvento::ConflictoResuelto {
            ruta: r("/o/a"),
            destino: r("/d/a"),
            resolucion: Resolucion::ConservarAmbos,
            identicos: true,
            huella: Some(copyza_hash::hash_bytes(copyza_core::Algoritmo::Blake3, b"")),
            nombre_final: Some(r("/d/a (1)")),
        }),
        format!(
            r#"{{"v":1,"seq":1,"ms":2,"tipo":"conflicto_resuelto","ruta":"/o/a","destino":"/d/a","resolucion":"conservar_ambos","identicos":true,"huella":"{H}","nombre_final":"/d/a (1)"}}"#
        )
    );
}

#[test]
fn conflicto_pendiente() {
    assert_eq!(
        linea(CuerpoEvento::ConflictoPendiente {
            id: IdConflicto(4),
            ruta: r("/o/a"),
            destino: r("/d/a"),
            origen: DatosLado {
                tamano: 1,
                modificado_ms: Some(1000)
            },
            existente: DatosLado {
                tamano: 2,
                modificado_ms: None
            },
        }),
        r#"{"v":1,"seq":1,"ms":2,"tipo":"conflicto_pendiente","id":4,"ruta":"/o/a","destino":"/d/a","origen":{"tamano":1,"modificado_ms":1000},"existente":{"tamano":2}}"#
    );
}

#[test]
fn conflicto_decidido() {
    assert_eq!(
        linea(CuerpoEvento::ConflictoDecidido {
            id: IdConflicto(4),
            decision: Decision::ConservarAmbos,
            para_todos: true
        }),
        r#"{"v":1,"seq":1,"ms":2,"tipo":"conflicto_decidido","id":4,"decision":"conservar_ambos","para_todos":true}"#
    );
}

#[test]
fn reintento() {
    assert_eq!(
        linea(CuerpoEvento::Reintento {
            intento: 2,
            espera_ms: 500,
            error: error()
        }),
        r#"{"v":1,"seq":1,"ms":2,"tipo":"reintento","intento":2,"espera_ms":500,"error":{"ruta":"/o/a","destino":"/d/a","etapa":"copia","tipo":"en_uso","causa":"ocupado","sugerencia":{"codigo":"cerrar_programa","texto":"Cierra el programa que usa el fichero y reintenta."},"reintentable":true,"intentos":1}}"#
    );
}

#[test]
fn error_de_fichero() {
    assert_eq!(
        linea(CuerpoEvento::Error { error: error() }),
        r#"{"v":1,"seq":1,"ms":2,"tipo":"error","error":{"ruta":"/o/a","destino":"/d/a","etapa":"copia","tipo":"en_uso","causa":"ocupado","sugerencia":{"codigo":"cerrar_programa","texto":"Cierra el programa que usa el fichero y reintenta."},"reintentable":true,"intentos":1}}"#
    );
}

#[test]
fn aviso() {
    assert_eq!(
        linea(CuerpoEvento::Aviso {
            aviso: TipoAviso::EspacioJusto,
            ruta: None,
            texto: "justo".to_owned()
        }),
        r#"{"v":1,"seq":1,"ms":2,"tipo":"aviso","aviso":"espacio_justo","texto":"justo"}"#
    );
}

#[test]
fn estado() {
    assert_eq!(
        linea(CuerpoEvento::Estado {
            estado: EstadoTarea::EsperandoDecisiones
        }),
        r#"{"v":1,"seq":1,"ms":2,"tipo":"estado","estado":"esperando_decisiones"}"#
    );
}

#[test]
fn espacio_insuficiente() {
    assert_eq!(
        linea(CuerpoEvento::EspacioInsuficiente {
            destino: r("/d"),
            necesario: 10,
            libre: 3
        }),
        r#"{"v":1,"seq":1,"ms":2,"tipo":"espacio_insuficiente","destino":"/d","necesario":10,"libre":3}"#
    );
}

#[test]
fn fin() {
    assert_eq!(
        linea(CuerpoEvento::Fin(Informe {
            id_tarea: "00000000000000ff".to_owned(),
            resultado: Resultado::CompletadaConErrores,
            estado: EstadoTarea::Terminada,
            inicio_ms: 1,
            duracion_ms: 2,
            ficheros: 3,
            bytes: 4,
            bytes_verificados: 4,
            velocidad_media: 2000,
            acciones: ResumenAcciones {
                flujo: 3,
                ..ResumenAcciones::default()
            },
            avisos: 0,
            errores: vec![],
        })),
        r#"{"v":1,"seq":1,"ms":2,"tipo":"fin","id_tarea":"00000000000000ff","resultado":"completada_con_errores","estado":"terminada","inicio_ms":1,"duracion_ms":2,"ficheros":3,"bytes":4,"bytes_verificados":4,"velocidad_media":2000,"acciones":{"renombrados":0,"clonados":0,"en_nucleo":0,"flujo":3,"carpetas":0,"enlaces":0,"saltados_identicos":0,"saltados_existentes":0,"saltados_especiales":0},"avisos":0,"errores":[]}"#
    );
}
