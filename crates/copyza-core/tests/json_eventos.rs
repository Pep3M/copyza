// SPDX-License-Identifier: GPL-3.0-or-later

//! JSON de referencia: uno por tipo de evento (`docs/diseno/fase1.md`, §7).
//! Cambiar una de estas cadenas obliga a pensar si sube `VERSION_EVENTOS`.

use std::path::PathBuf;

use copyza_core::{
    Accion, ClaseDisco, CuerpoEvento, DatosAviso, DatosLado, Decision, DiscoFisico, ErrorCopia,
    EspacioPrevisto, EstadoTarea, Etapa, Evento, Fase, IdConflicto, Informe, Limitante,
    MetricasMotor, MotivoEstrategia, Operacion, Progreso, Resolucion, Resultado, ResumenAcciones,
    ResumenVistaPrevia, RutaEvento, TipoAviso, TipoError, VERSION_EVENTOS,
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
            capacidad_lectura: None,
            capacidad_escritura: None,
            coste_por_fichero: None,
            reparto: Vec::new(),
            fase: Fase::Copiando,
            bytes_hechos: 1,
            bytes_total: 2,
            ficheros_hechos: 3,
            ficheros_total: 4,
            total_definitivo: true,
            bytes_verificados: 5,
            velocidad: 6,
            restante_s: Some(7),
            restante_minimo_s: None,
            limita: None,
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
            texto: "justo".to_owned(),
            datos: None,
        }),
        r#"{"v":1,"seq":1,"ms":2,"tipo":"aviso","aviso":"espacio_justo","texto":"justo"}"#
    );
}

#[test]
fn estado() {
    assert_eq!(
        linea(CuerpoEvento::Estado {
            estado: EstadoTarea::EsperandoDecisiones,
            disco: None,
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

// ---- Fase 3: campos nuevos opcionales y lectura (`Deserialize`) ----

/// Lee la línea y la vuelve a escribir: tiene que salir igual.
fn ida_y_vuelta(json: &str) -> Evento {
    let e = Evento::de_json(json).expect("se lee");
    assert_eq!(e.a_json().expect("serializa"), json, "ida y vuelta");
    e
}

#[test]
fn progreso_con_campos_de_la_fase_3() {
    let json = linea(CuerpoEvento::Progreso(Progreso {
        capacidad_lectura: None,
        capacidad_escritura: None,
        coste_por_fichero: None,
        reparto: Vec::new(),
        fase: Fase::Copiando,
        bytes_hechos: 1,
        bytes_total: 2,
        ficheros_hechos: 3,
        ficheros_total: 4,
        total_definitivo: false,
        bytes_verificados: 0,
        velocidad: 6,
        restante_s: None,
        restante_minimo_s: Some(180),
        limita: Some(Limitante::DiscoDestino),
        fichero_actual: None,
        errores: 0,
        conflictos_pendientes: 0,
        motor: MetricasMotor::default(),
    }));
    assert!(
        json.contains(r#""restante_minimo_s":180,"limita":"disco_destino""#),
        "{json}"
    );
    ida_y_vuelta(&json);
}

#[test]
fn estado_en_cola_con_disco() {
    let mut disco = DiscoFisico::nuevo("usb:1234", ClaseDisco::Usb);
    disco.extraible = true;
    disco.modelo = Some("Kingston DataTraveler".to_owned());
    let json = linea(CuerpoEvento::Estado {
        estado: EstadoTarea::EnCola,
        disco: Some(disco),
    });
    assert_eq!(
        json,
        r#"{"v":1,"seq":1,"ms":2,"tipo":"estado","estado":"en_cola","disco":{"id":"usb:1234","clase":"usb","extraible":true,"modelo":"Kingston DataTraveler"}}"#
    );
    ida_y_vuelta(&json);
}

#[test]
fn aviso_con_datos() {
    let json = linea(CuerpoEvento::Aviso {
        aviso: TipoAviso::CaidaVelocidad,
        ruta: None,
        texto: "cayó".to_owned(),
        datos: Some(DatosAviso {
            velocidad_antes: Some(400_000_000),
            velocidad_despues: Some(60_000_000),
            un_hilo: Some(true),
            ..DatosAviso::default()
        }),
    });
    assert_eq!(
        json,
        r#"{"v":1,"seq":1,"ms":2,"tipo":"aviso","aviso":"caida_velocidad","texto":"cayó","datos":{"velocidad_antes":400000000,"velocidad_despues":60000000,"un_hilo":true}}"#
    );
    ida_y_vuelta(&json);
}

#[test]
fn conflicto_decidido_reemplazar_si_mas_nuevo() {
    let json = linea(CuerpoEvento::ConflictoDecidido {
        id: IdConflicto(3),
        decision: Decision::ReemplazarSiMasNuevo,
        para_todos: true,
    });
    assert_eq!(
        json,
        r#"{"v":1,"seq":1,"ms":2,"tipo":"conflicto_decidido","id":3,"decision":"reemplazar_si_mas_nuevo","para_todos":true}"#
    );
    ida_y_vuelta(&json);
}

#[test]
fn vista_previa() {
    let mut r = ResumenVistaPrevia::default();
    r.copiar.flujo.sumar(10);
    r.copiar.carpetas = 1;
    r.identicos.ficheros = 2;
    r.identicos.bytes = 4;
    r.conflictos.politica = Resolucion::Saltar;
    r.conflictos.saltar.sumar(5);
    r.espacio = EspacioPrevisto {
        necesario: 10,
        libre: 100,
        cabe: true,
    };
    let json = linea(CuerpoEvento::VistaPrevia(r));
    assert_eq!(
        json,
        r#"{"v":1,"seq":1,"ms":2,"tipo":"vista_previa","copiar":{"clonar":{"ficheros":0,"bytes":0},"en_nucleo":{"ficheros":0,"bytes":0},"flujo":{"ficheros":1,"bytes":10},"renombrar":{"ficheros":0,"bytes":0},"enlaces":0,"carpetas":1},"identicos":{"ficheros":2,"bytes":4,"confirmados":false},"conflictos":{"politica":"saltar","saltar":{"ficheros":1,"bytes":5},"reemplazar":{"ficheros":0,"bytes":0},"conservar_ambos":{"ficheros":0,"bytes":0},"preguntar":{"ficheros":0,"bytes":0}},"especiales":0,"espacio":{"necesario":10,"libre":100,"cabe":true},"problemas":{"total":0,"demasiado_grandes":0,"nombres_no_validos":0}}"#
    );
    ida_y_vuelta(&json);
}

/// Todas las líneas de referencia de arriba (formato de la versión 1) se
/// leen y se vuelven a escribir igual: los campos nuevos de la Fase 3 son
/// opcionales y no aparecen si faltan.
#[test]
fn las_lineas_de_referencia_se_leen() {
    let lineas = [
        r#"{"v":1,"seq":1,"ms":2,"tipo":"inicio","id_tarea":"00000000000000ff","operacion":"copiar","origenes":["/o"],"destino":"/d","reanudada":false,"backend":"bloqueante","hilos":8,"diario":"/j/00000000000000ff.redb"}"#,
        r#"{"v":1,"seq":1,"ms":2,"tipo":"escaneo","ficheros":3,"carpetas":1,"bytes":10,"terminado":true}"#,
        r#"{"v":1,"seq":1,"ms":2,"tipo":"estrategia","accion":"flujo","motivo":"volumenes_distintos","texto":"Volúmenes distintos: se copian los datos."}"#,
        r#"{"v":1,"seq":1,"ms":2,"tipo":"plan","ruta":"/o/a","destino":"/d/a","accion":"comparar","tamano":5}"#,
        r#"{"v":1,"seq":1,"ms":2,"tipo":"progreso","fase":"copiando","bytes_hechos":1,"bytes_total":2,"ficheros_hechos":3,"ficheros_total":4,"total_definitivo":true,"bytes_verificados":5,"velocidad":6,"restante_s":7,"fichero_actual":"/o/a","errores":0,"conflictos_pendientes":0,"motor":{"cola_escaneo":0,"cola_ejecucion":0,"cola_verificacion":0,"cola_diario":0,"ejecutores_activos":0,"ejecutores":8,"verificadores_activos":0,"verificadores":4}}"#,
        r#"{"v":1,"seq":1,"ms":2,"tipo":"aviso","aviso":"espacio_justo","texto":"justo"}"#,
        r#"{"v":1,"seq":1,"ms":2,"tipo":"estado","estado":"esperando_decisiones"}"#,
        r#"{"v":1,"seq":1,"ms":2,"tipo":"espacio_insuficiente","destino":"/d","necesario":10,"libre":3}"#,
        r#"{"v":1,"seq":1,"ms":2,"tipo":"fin","id_tarea":"00000000000000ff","resultado":"completada_con_errores","estado":"terminada","inicio_ms":1,"duracion_ms":2,"ficheros":3,"bytes":4,"bytes_verificados":4,"velocidad_media":2000,"acciones":{"renombrados":0,"clonados":0,"en_nucleo":0,"flujo":3,"carpetas":0,"enlaces":0,"saltados_identicos":0,"saltados_existentes":0,"saltados_especiales":0},"avisos":0,"errores":[]}"#,
    ];
    for l in lineas {
        ida_y_vuelta(l);
    }
}

/// Un consumidor de la versión 1 ignora los campos que no conoce: una línea
/// con un campo inventado se lee igual.
#[test]
fn los_campos_desconocidos_se_ignoran() {
    let e = Evento::de_json(
        r#"{"v":1,"seq":1,"ms":2,"tipo":"estado","estado":"pausada","campo_del_futuro":42}"#,
    )
    .expect("se lee");
    assert_eq!(
        e.cuerpo,
        CuerpoEvento::Estado {
            estado: EstadoTarea::Pausada,
            disco: None
        }
    );
}

/// Eventos grabados con el binario de la Fase 2 (commit 8a4336b, antes de
/// los cambios de la Fase 3): `cp --detalle` con conflictos, enlace y FIFO,
/// `cp --simular`, `cp --si-existe ambos`, `mv` y `verify` con un fichero
/// distinto. Cada línea se lee y se vuelve a escribir byte a byte igual: los
/// campos nuevos son opcionales y no aparecen.
#[test]
fn los_eventos_grabados_en_la_fase_2_se_leen_igual() {
    let texto = include_str!("datos/eventos-fase2.jsonl");
    let mut n = 0;
    for (i, l) in texto.lines().enumerate() {
        let e = Evento::de_json(l).unwrap_or_else(|err| panic!("línea {}: {err}", i + 1));
        assert_eq!(e.a_json().expect("serializa"), l, "línea {}", i + 1);
        n += 1;
    }
    assert!(n >= 50, "{n} líneas");
}
