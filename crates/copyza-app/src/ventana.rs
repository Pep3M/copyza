// SPDX-License-Identifier: GPL-3.0-or-later

//! De la [`Instantanea`] del puente a los modelos de Slint (fase3 §2.3, punto
//! 6, y §4.2).
//!
//! [`tarjeta`] compone todos los textos de una tarea (los cuatro niveles, en
//! el idioma de la interfaz) y [`aplicar`] los lleva a la ventana tocando solo
//! las filas que cambiaron: cada fila guarda la generación de su tarea y solo
//! se reescribe (`set_row_data`) si la instantánea trae otra. Si cambian las
//! tareas (una nueva, una cerrada), se rehace la lista conservando el nivel
//! que cada tarjeta tenía abierto.
//!
//! Todo esto corre en el hilo de la interfaz y no hace E/S.

use std::rc::Rc;

use copyza_core::{
    DiscosRuta, EstadoTarea, IdTarea, MetricasMotor, Operacion, Resultado, RutaEvento,
};
use copyza_vista::estado::InstantaneaTarea;
use copyza_vista::{Idioma, Instantanea, Nivel, formato, textos};
use slint::{Model, ModelRc, SharedString, VecModel};

use crate::{DatoUi, TarjetaUi, VentanaPrincipal};

/// Tamaño de la caja en la que copyza-vista calcula el trazo del gráfico
/// (el `Path` de Slint lo escala al tamaño real).
const ANCHO_GRAFICO: f32 = 440.0;
const ALTO_GRAFICO: f32 = 96.0;

/// Identificador de una tarea tal como va en la interfaz: 16 cifras
/// hexadecimales, como en el nombre del diario.
pub fn id_texto(id: IdTarea) -> SharedString {
    format!("{:016x}", id.0).into()
}

/// El identificador de vuelta desde la interfaz.
pub fn id_de_texto(s: &str) -> Option<IdTarea> {
    u64::from_str_radix(s, 16).ok().map(IdTarea)
}

/// La generación cabe en un `int` de Slint: solo se compara por igualdad, así
/// que basta con sus 31 bits bajos.
fn generacion(g: u64) -> i32 {
    i32::try_from(g & 0x7fff_ffff).unwrap_or_default()
}

/// Fracción hecha de la barra (va aparte de la fila: ver [`aplicar`]).
pub fn fraccion(t: &InstantaneaTarea) -> f32 {
    if t.informe.as_ref().map(|i| i.resultado) == Some(Resultado::Completada) {
        1.0
    } else {
        t.barra.permil as f32 / 1000.0
    }
}

/// Fila de la tarjeta de una tarea con el nivel `nivel` abierto.
pub fn tarjeta(t: &InstantaneaTarea, nivel: Nivel, idioma: Idioma) -> TarjetaUi {
    let es = idioma == Idioma::Es;
    let terminada = t.terminada();
    let resultado = t.informe.as_ref().map(|i| i.resultado);
    let con_error = matches!(
        resultado,
        Some(Resultado::Fallida | Resultado::CompletadaConErrores)
    ) || t.estado == EstadoTarea::SinEspacio;
    let en_cola = t.estado == EstadoTarea::EnCola;
    let pausada = matches!(t.estado, EstadoTarea::Pausada | EstadoTarea::SinEspacio);

    let permil = if resultado == Some(Resultado::Completada) {
        1000
    } else {
        t.barra.permil
    };
    let porcentaje = (permil / 10).to_string();
    let valor_barra = match idioma {
        Idioma::Es => format!("{porcentaje} %"),
        Idioma::En => format!("{porcentaje}%"),
    };

    let titulo = titulo(t, idioma);
    let estado = estado(t, idioma);
    // El tiempo solo cuenta mientras la copia avanza (§3.1: en pausa, en cola
    // o esperando no hay cuenta atrás; lo dice el estado).
    let cuenta = t.estado == EstadoTarea::EnCurso && !terminada;
    let restante = if cuenta {
        t.cifras.restante.texto(idioma)
    } else {
        String::new()
    };
    let frase_restante = if cuenta {
        t.cifras.restante.frase(idioma)
    } else {
        estado.clone()
    };
    let nombre_accesible = format!("{titulo}, {valor_barra}, {frase_restante}");

    let velocidad = if cuenta && t.cifras.velocidad > 0 {
        formato::velocidad(t.cifras.velocidad, idioma)
    } else {
        "—".to_owned()
    };
    let ficheros = if t.cifras.ficheros_total == 0 && !t.escaneo.terminado {
        if es { "contando…" } else { "counting…" }.to_owned()
    } else {
        textos::ficheros(
            t.cifras.ficheros_hechos,
            t.cifras.ficheros_total,
            t.barra.total_definitivo,
            idioma,
        )
    };
    let fichero_actual = if cuenta {
        t.cifras
            .fichero_actual
            .as_ref()
            .map(|r| formato::recortar_inicio(&r.to_string(), 120))
            .unwrap_or_default()
    } else {
        String::new()
    };
    let verificacion = if t.cifras.bytes_verificados > 0 {
        textos::verificacion(t.cifras.bytes_verificados, t.cifras.bytes_hechos, idioma)
    } else {
        String::new()
    };
    let aviso = t
        .avisos
        .last()
        .map(|a| textos::aviso(a, idioma))
        .unwrap_or_default();

    let (linea, area, escala, descripcion) = grafico(t, idioma);

    TarjetaUi {
        id: id_texto(t.id),
        generacion: generacion(t.generacion),
        nivel: i32::from(nivel.numero()),
        titulo: titulo.into(),
        nombre_accesible: nombre_accesible.into(),
        estado: estado.into(),
        porcentaje: porcentaje.into(),
        valor_barra: valor_barra.into(),
        restante: restante.into(),
        pausada,
        en_cola,
        terminada,
        con_error,
        pausable: !terminada
            && matches!(
                t.estado,
                EstadoTarea::EnCurso | EstadoTarea::Pausada | EstadoTarea::SinEspacio
            ),
        cancelable: !terminada && t.estado != EstadoTarea::Cancelando,
        velocidad: velocidad.into(),
        ficheros: ficheros.into(),
        fichero_actual: fichero_actual.into(),
        verificacion: verificacion.into(),
        aviso: aviso.into(),
        problemas: problemas(t, idioma).into(),
        errores: i32::try_from(t.errores_total).unwrap_or(i32::MAX),
        conflictos: i32::try_from(t.conflictos_pendientes).unwrap_or(i32::MAX),
        limita: limita(t, idioma).into(),
        estrategia: estrategia(t, idioma).into(),
        disco_origen: t
            .discos_origenes
            .first()
            .map_or_else(|| "—".to_owned(), |d| discos(d, idioma))
            .into(),
        disco_destino: t
            .discos_destino
            .as_deref()
            .map_or_else(|| "—".to_owned(), |d| discos(d, idioma))
            .into(),
        cola: if en_cola {
            textos::en_cola(t.disco_en_cola.as_ref(), idioma).into()
        } else {
            SharedString::new()
        },
        grafico_linea: linea.into(),
        grafico_area: area.into(),
        grafico_escala: escala.into(),
        grafico_descripcion: descripcion.into(),
        motor: ModelRc::new(VecModel::from(motor(t, idioma))),
        exportado: SharedString::new(),
        // --- F: Supr con confirmación ---
        mover: t.operacion == Some(Operacion::Mover),
    }
}

/// «Copia a «USB»», «Movimiento a «fotos»».
fn titulo(t: &InstantaneaTarea, idioma: Idioma) -> String {
    let Some(destino) = &t.destino else {
        return match idioma {
            Idioma::Es => "Preparando la copia".to_owned(),
            Idioma::En => "Preparing the copy".to_owned(),
        };
    };
    let nombre = nombre_corto(destino);
    match (t.operacion, idioma) {
        (Some(Operacion::Mover), Idioma::Es) => format!("Movimiento a «{nombre}»"),
        (Some(Operacion::Mover), Idioma::En) => format!("Move to “{nombre}”"),
        (Some(Operacion::Verificar), Idioma::Es) => format!("Verificación de «{nombre}»"),
        (Some(Operacion::Verificar), Idioma::En) => format!("Verification of “{nombre}”"),
        (_, Idioma::Es) => format!("Copia a «{nombre}»"),
        (_, Idioma::En) => format!("Copy to “{nombre}”"),
    }
}

/// Último componente de una ruta (o la ruta entera si no tiene).
pub fn nombre_corto(r: &RutaEvento) -> String {
    r.ruta()
        .file_name()
        .map_or_else(|| r.to_string(), |n| n.to_string_lossy().into_owned())
}

/// Línea de estado del nivel 0: el estado y, al terminar, el resultado.
fn estado(t: &InstantaneaTarea, idioma: Idioma) -> String {
    if let Some(i) = &t.informe {
        let r = textos::resultado(i.resultado, idioma);
        let d = formato::duracion_ms(i.duracion_ms, idioma);
        return match idioma {
            Idioma::Es => format!("{r} en {d}"),
            Idioma::En => format!("{r} in {d}"),
        };
    }
    match t.estado {
        EstadoTarea::EnCola => {
            let motivo = textos::en_cola(t.disco_en_cola.as_ref(), idioma);
            let cola = textos::estado(EstadoTarea::EnCola, t.operacion, idioma);
            format!("{cola}: {}", primera_minuscula(&motivo))
        }
        EstadoTarea::EnCurso if !t.escaneo.terminado && t.cifras.ficheros_total == 0 => {
            match idioma {
                Idioma::Es => "Listando los ficheros…".to_owned(),
                Idioma::En => "Listing the files…".to_owned(),
            }
        }
        EstadoTarea::EnCurso => {
            let base = textos::estado(t.estado, t.operacion, idioma);
            if t.fase == copyza_core::Fase::Verificando && t.operacion != Some(Operacion::Verificar)
            {
                textos::fase(t.fase, idioma).to_owned()
            } else {
                base.to_owned()
            }
        }
        e => textos::estado(e, t.operacion, idioma).to_owned(),
    }
}

fn primera_minuscula(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(p) => p.to_lowercase().chain(c).collect(),
        None => String::new(),
    }
}

/// «2 errores · 3 conflictos sin decidir»; vacío si no hay ninguno.
fn problemas(t: &InstantaneaTarea, idioma: Idioma) -> String {
    let mut partes = Vec::new();
    let n = |x: u64| formato::entero(x, idioma);
    match (t.errores_total, idioma) {
        (0, _) => {}
        (1, Idioma::Es) => partes.push("1 error".to_owned()),
        (1, Idioma::En) => partes.push("1 error".to_owned()),
        (e, Idioma::Es) => partes.push(format!("{} errores", n(e))),
        (e, Idioma::En) => partes.push(format!("{} errors", n(e))),
    }
    match (t.conflictos_pendientes, idioma) {
        (0, _) => {}
        (1, Idioma::Es) => partes.push("1 conflicto sin decidir".to_owned()),
        (1, Idioma::En) => partes.push("1 undecided conflict".to_owned()),
        (c, Idioma::Es) => partes.push(format!("{} conflictos sin decidir", n(c))),
        (c, Idioma::En) => partes.push(format!("{} undecided conflicts", n(c))),
    }
    if let Some(e) = &t.espacio {
        partes.push(match idioma {
            Idioma::Es => format!(
                "El destino está lleno: faltan {} y quedan {} libres",
                formato::bytes(e.necesario, idioma),
                formato::bytes(e.libre, idioma)
            ),
            Idioma::En => format!(
                "The destination is full: {} needed, {} free",
                formato::bytes(e.necesario, idioma),
                formato::bytes(e.libre, idioma)
            ),
        });
    }
    partes.join(" · ")
}

/// Qué limita la copia (nivel 2). Sin dato del motor, se dice.
fn limita(t: &InstantaneaTarea, idioma: Idioma) -> String {
    if t.estado == EstadoTarea::EnCola {
        return textos::limitante(
            copyza_core::Limitante::EnCola,
            t.clase_origen(),
            t.clase_destino(),
            idioma,
        );
    }
    match t.cifras.limita {
        Some(l) => textos::limitante(l, t.clase_origen(), t.clase_destino(), idioma),
        None => match idioma {
            Idioma::Es => "Aún no se sabe".to_owned(),
            Idioma::En => "Not known yet".to_owned(),
        },
    }
}

/// La estrategia en una frase (la última que eligió el motor; si eligió
/// varias, cuántas más hay).
fn estrategia(t: &InstantaneaTarea, idioma: Idioma) -> String {
    let Some(e) = t.estrategias.last() else {
        return "—".to_owned();
    };
    let mut s = textos::estrategia(e, t.hilos, idioma);
    let otras = t.estrategias.len() - 1;
    if otras > 0 {
        s.push_str(&match idioma {
            Idioma::Es => format!(" (y {otras} más)"),
            Idioma::En => format!(" (and {otras} more)"),
        });
    }
    s
}

/// «USB · exFAT · Kingston DataTraveler».
fn discos(d: &DiscosRuta, idioma: Idioma) -> String {
    let mut partes: Vec<String> = Vec::new();
    for disco in &d.discos {
        let mut s = textos::clase_disco(disco.clase, idioma).to_owned();
        if let Some(m) = disco
            .modelo
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
        {
            s.push_str(&format!(" ({m})"));
        }
        partes.push(s);
    }
    if let Some(fs) = &d.sistema_ficheros {
        partes.push(fs.clone());
    }
    if partes.is_empty() {
        "—".to_owned()
    } else {
        partes.join(" · ")
    }
}

/// Trazo del gráfico, su escala y la descripción para el lector de pantalla.
/// Vacíos si el puente no manda la historia (nivel 2 cerrado).
fn grafico(t: &InstantaneaTarea, idioma: Idioma) -> (String, String, String, String) {
    let Some(h) = &t.historia else {
        return Default::default();
    };
    let trazo = h.trazo(ANCHO_GRAFICO, ALTO_GRAFICO);
    if trazo.linea.is_empty() {
        return Default::default();
    }
    let escala = formato::velocidad(trazo.escala, idioma);
    let actual = formato::velocidad(t.cifras.velocidad, idioma);
    let maxima = formato::velocidad(h.maxima(), idioma);
    let descripcion = match idioma {
        Idioma::Es => format!("Velocidad: {actual}, máxima en el último minuto {maxima}"),
        Idioma::En => format!("Speed: {actual}, maximum in the last minute {maxima}"),
    };
    let escala = match idioma {
        Idioma::Es => format!("Escala: {escala}"),
        Idioma::En => format!("Scale: {escala}"),
    };
    (trazo.linea, trazo.area, escala, descripcion)
}

/// Datos del nivel 3.
fn motor(t: &InstantaneaTarea, idioma: Idioma) -> Vec<DatoUi> {
    let es = idioma == Idioma::Es;
    let n = |x: u32| formato::entero(u64::from(x), idioma);
    let de = |a: u32, b: u32| {
        if es {
            format!("{} de {}", n(a), n(b))
        } else {
            format!("{} of {}", n(a), n(b))
        }
    };
    let m: &MetricasMotor = &t.metricas;
    let mut v = vec![
        (
            if es { "Backend de E/S" } else { "I/O backend" },
            if t.backend.is_empty() {
                "—".to_owned()
            } else {
                t.backend.clone()
            },
        ),
        (
            if es {
                "Ejecutores ocupados"
            } else {
                "Busy workers"
            },
            de(m.ejecutores_activos, m.ejecutores),
        ),
        (
            if es {
                "Verificadores ocupados"
            } else {
                "Busy verifiers"
            },
            de(m.verificadores_activos, m.verificadores),
        ),
        (
            if es { "Cola del escaneo" } else { "Scan queue" },
            n(m.cola_escaneo),
        ),
        (
            if es {
                "Cola de ejecución"
            } else {
                "Execution queue"
            },
            n(m.cola_ejecucion),
        ),
        (
            if es {
                "Cola de verificación"
            } else {
                "Verification queue"
            },
            n(m.cola_verificacion),
        ),
        (
            if es {
                "Cola del diario"
            } else {
                "Journal queue"
            },
            n(m.cola_diario),
        ),
    ];
    if let Some(s) = m.cola_sincronizacion {
        v.push((
            if es {
                "Sincronización pendiente"
            } else {
                "Pending sync"
            },
            if es {
                format!("{} ficheros", n(s))
            } else {
                format!("{} files", n(s))
            },
        ));
    }
    v.push((
        if es { "Reintentos" } else { "Retries" },
        formato::entero(t.reintentos, idioma),
    ));
    v.push((
        if es {
            "Eventos recibidos"
        } else {
            "Events received"
        },
        formato::entero(t.eventos_total, idioma),
    ));
    v.into_iter()
        .map(|(etiqueta, valor)| DatoUi {
            etiqueta: etiqueta.into(),
            valor: valor.into(),
        })
        .collect()
}

/// Llama a `f` con el modelo de las tarjetas: el `VecModel` que ya tiene la
/// ventana o, la primera vez, uno nuevo.
fn con_modelo<R>(ui: &VentanaPrincipal, f: impl FnOnce(&VecModel<TarjetaUi>) -> R) -> R {
    let actual = ui.get_tarjetas();
    if let Some(m) = actual.as_any().downcast_ref::<VecModel<TarjetaUi>>() {
        return f(m);
    }
    let m = Rc::new(VecModel::<TarjetaUi>::default());
    ui.set_tarjetas(ModelRc::from(m.clone()));
    f(&m)
}

/// Llama a `f` con el modelo de las fracciones de las barras, como
/// [`con_modelo`].
fn con_fracciones<R>(ui: &VentanaPrincipal, f: impl FnOnce(&VecModel<f32>) -> R) -> R {
    let actual = ui.get_fracciones();
    if let Some(m) = actual.as_any().downcast_ref::<VecModel<f32>>() {
        return f(m);
    }
    let m = Rc::new(VecModel::<f32>::default());
    ui.set_fracciones(ModelRc::from(m.clone()));
    f(&m)
}

/// Lleva una instantánea a la ventana. `nivel` es el nivel con el que se abre
/// una tarjeta nueva.
pub fn aplicar(ui: &VentanaPrincipal, inst: &Instantanea, idioma: Idioma, nivel: Nivel) {
    con_fracciones(ui, |fracciones| {
        con_modelo(ui, |modelo| {
            aplicar_filas(modelo, fracciones, inst, idioma, nivel)
        });
    });
    resumen(ui, inst, idioma);
}

fn aplicar_filas(
    modelo: &VecModel<TarjetaUi>,
    fracciones: &VecModel<f32>,
    inst: &Instantanea,
    idioma: Idioma,
    nivel: Nivel,
) {
    let mismas = modelo.row_count() == inst.tareas.len()
        && modelo
            .iter()
            .zip(&inst.tareas)
            .all(|(f, t)| f.id == id_texto(t.id));
    if mismas {
        for (i, t) in inst.tareas.iter().enumerate() {
            let f = fraccion(t);
            if fracciones.row_data(i) != Some(f) {
                fracciones.set_row_data(i, f);
            }
            let Some(vieja) = modelo.row_data(i) else {
                continue;
            };
            if vieja.generacion == generacion(t.generacion) {
                continue;
            }
            let mut nueva = tarjeta(t, Nivel::de_numero(nivel_de(&vieja)), idioma);
            nueva.exportado = vieja.exportado.clone();
            // Con la barra aparte, la mayoría de los tics no cambian nada
            // más que la barra: la fila se deja como está y no se repinta.
            if !igual_salvo_generacion(&vieja, &nueva) {
                modelo.set_row_data(i, nueva);
            }
        }
    } else {
        let viejas: Vec<TarjetaUi> = modelo.iter().collect();
        let filas: Vec<TarjetaUi> = inst
            .tareas
            .iter()
            .map(|t| {
                let id = id_texto(t.id);
                match viejas.iter().find(|f| f.id == id) {
                    Some(v) => {
                        let mut f = tarjeta(t, Nivel::de_numero(nivel_de(v)), idioma);
                        f.exportado = v.exportado.clone();
                        f
                    }
                    None => tarjeta(t, nivel, idioma),
                }
            })
            .collect();
        fracciones.set_vec(inst.tareas.iter().map(fraccion).collect::<Vec<_>>());
        modelo.set_vec(filas);
    }
}

/// `true` si dos filas enseñan lo mismo (la generación no se ve).
fn igual_salvo_generacion(a: &TarjetaUi, b: &TarjetaUi) -> bool {
    let (mut x, mut y) = (a.clone(), b.clone());
    x.generacion = 0;
    y.generacion = 0;
    let mx: Vec<DatoUi> = x.motor.iter().collect();
    let my: Vec<DatoUi> = y.motor.iter().collect();
    x.motor = ModelRc::default();
    y.motor = ModelRc::default();
    x == y && mx == my
}

fn nivel_de(f: &TarjetaUi) -> u8 {
    u8::try_from(f.nivel.clamp(0, 3)).unwrap_or(1)
}

/// Cambia el nivel de una tarjeta en el acto (sin esperar al tic). Devuelve
/// `false` si la tarjeta no está.
pub fn cambiar_nivel(ui: &VentanaPrincipal, id: &str, nivel: Nivel) -> bool {
    con_modelo(ui, |modelo| {
        let Some(i) = modelo.iter().position(|f| f.id == id) else {
            return false;
        };
        if let Some(mut f) = modelo.row_data(i) {
            f.nivel = i32::from(nivel.numero());
            modelo.set_row_data(i, f);
        }
        true
    })
}

/// La fila de una tarjeta, si está.
pub fn fila(ui: &VentanaPrincipal, id: &str) -> Option<TarjetaUi> {
    con_modelo(ui, |modelo| modelo.iter().find(|f| f.id == id))
}

/// Escribe el resultado de «Exportar eventos» en su tarjeta.
pub fn anotar_exportado(ui: &VentanaPrincipal, id: &str, texto: &str) {
    con_modelo(ui, |modelo| {
        if let Some(i) = modelo.iter().position(|f| f.id == id)
            && let Some(mut f) = modelo.row_data(i)
        {
            f.exportado = texto.into();
            modelo.set_row_data(i, f);
        }
    });
}

/// Cabecera y título: progreso total, «pausar todas»…
fn resumen(ui: &VentanaPrincipal, inst: &Instantanea, idioma: Idioma) {
    let (mut hechos, mut total) = (0u64, 0u64);
    let mut activas = 0usize;
    let mut pausadas = 0usize;
    for t in &inst.tareas {
        if t.terminada() {
            continue;
        }
        hechos += t.barra.bytes_hechos;
        total += t.barra.bytes_total;
        if matches!(
            t.estado,
            EstadoTarea::EnCurso | EstadoTarea::Pausada | EstadoTarea::SinEspacio
        ) {
            activas += 1;
            if t.estado != EstadoTarea::EnCurso {
                pausadas += 1;
            }
        } else if t.estado == EstadoTarea::EnCola {
            activas += 1;
        }
    }
    let titulo: SharedString = if activas == 0 {
        match (inst.tareas.len(), idioma) {
            (1, Idioma::Es) => "terminada".into(),
            (1, Idioma::En) => "finished".into(),
            (_, Idioma::Es) => "terminadas".into(),
            (_, Idioma::En) => "finished".into(),
        }
    } else if inst.tareas.len() == 1 {
        inst.tareas
            .first()
            .map(|t| formato::porcentaje(u64::from(t.barra.permil), 1000, idioma))
            .unwrap_or_default()
            .into()
    } else {
        formato::porcentaje(hechos, total, idioma).into()
    };
    let n = inst.tareas.len();
    let resumen: SharedString = match idioma {
        Idioma::Es => format!(
            "{n} copias · {} de {}",
            formato::bytes(hechos, idioma),
            formato::bytes(total, idioma)
        ),
        Idioma::En => format!(
            "{n} copies · {} of {}",
            formato::bytes(hechos, idioma),
            formato::bytes(total, idioma)
        ),
    }
    .into();
    if ui.get_titulo_progreso() != titulo {
        ui.set_titulo_progreso(titulo);
    }
    if ui.get_resumen() != resumen {
        ui.set_resumen(resumen);
    }
    let todas = activas > 0 && pausadas == activas;
    if ui.get_todas_pausadas() != todas {
        ui.set_todas_pausadas(todas);
    }
    if ui.get_hay_activas() != (activas > 0) {
        ui.set_hay_activas(activas > 0);
    }
}
