// SPDX-License-Identifier: GPL-3.0-or-later

//! De la [`Instantanea`] del puente a los modelos de Slint (fase3 §2.3, punto
//! 6, y fase3-rediseno §1, paquete R3).
//!
//! - [`tarjeta`] compone todos los textos de una copia (la entrada de la
//!   columna y su detalle, en el idioma de la interfaz). [`aplicar`] los lleva
//!   a la ventana tocando solo las filas que cambiaron: cada fila guarda la
//!   generación de su tarea y solo se reescribe (`set_row_data`) si la
//!   instantánea trae otra y enseña algo distinto. Si cambian las tareas (una
//!   nueva, una cerrada), se rehace la lista conservando lo que cada copia
//!   tenía desplegado.
//! - Lo que se mueve a cada tic va aparte: la fracción de cada barra total
//!   (`fracciones`), las barras finas de la copia elegida (`vivo`) y su
//!   gráfica (`grafica`, `grafica-eje`, `grafica-tramos`). La gráfica solo se
//!   recalcula si se ve (ventana visible y sin minimizar, pestaña Copias y
//!   gráfica desplegada) y si su historia cambió.
//! - [`elegir`] y [`desplegar`] responden en el acto, sin esperar al tic, con
//!   la última instantánea.
//!
//! Todo esto corre en el hilo de la interfaz y no hace E/S.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use copyza_core::{
    DiscosRuta, EstadoTarea, IdTarea, MetricasMotor, Operacion, Resultado, RutaEvento,
};
use copyza_vista::estado::InstantaneaTarea;
use copyza_vista::grafico::HistoriaVelocidad;
use copyza_vista::{Apertura, Idioma, Instantanea, formato, textos};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::{DatoUi, Desplegable, EjeUi, GraficaUi, TarjetaUi, TramoUi, VentanaPrincipal, VivoUi};

/// Tamaño de la caja en la que copyza-vista calcula el dibujo de la gráfica
/// (el `Path` de Slint lo escala al tamaño real).
const ANCHO_GRAFICO: f32 = 600.0;
const ALTO_GRAFICO: f32 = 160.0;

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

/// Lo que una copia tiene desplegado en el detalle. Lo cambia la interfaz y
/// se conserva entre tics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Abiertos {
    /// La gráfica de 60 s.
    pub grafica: bool,
    /// La cola (R4).
    pub cola: bool,
    /// «Detalles técnicos».
    pub tecnicos: bool,
}

impl Abiertos {
    /// Cómo se abre una copia nueva según los ajustes.
    pub fn de_apertura(a: Apertura) -> Self {
        Self {
            grafica: a.con_grafica(),
            cola: a.con_cola(),
            tecnicos: false,
        }
    }

    fn de_fila(f: &TarjetaUi) -> Self {
        Self {
            grafica: f.grafica_abierta,
            cola: f.cola_abierta,
            tecnicos: f.tecnicos_abierto,
        }
    }
}

/// Último componente de una ruta como texto.
fn nombre_de(r: &RutaEvento) -> String {
    nombre_corto(r)
}

/// Fila de una copia con lo desplegado en `abiertos`.
pub fn tarjeta(t: &InstantaneaTarea, abiertos: Abiertos, idioma: Idioma) -> TarjetaUi {
    tarjeta_entre(t, &[], abiertos, idioma)
}

/// Como [`tarjeta`], con las demás copias (`todas`): si espera su turno a
/// otra, el texto dice a cuál.
pub fn tarjeta_entre(
    t: &InstantaneaTarea,
    todas: &[InstantaneaTarea],
    abiertos: Abiertos,
    idioma: Idioma,
) -> TarjetaUi {
    let es = idioma == Idioma::Es;
    let terminada = t.terminada();
    let resultado = t.informe.as_ref().map(|i| i.resultado);
    let con_error = matches!(
        resultado,
        Some(Resultado::Fallida | Resultado::CompletadaConErrores)
    ) || t.estado == EstadoTarea::SinEspacio;
    let en_cola = t.estado == EstadoTarea::EnCola && !terminada;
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
    // --- R6: espera su turno a otra copia de la aplicación ---
    let turno = t.turno.filter(|_| en_cola);
    let por = turno
        .and_then(|x| x.por)
        .and_then(|id| todas.iter().find(|o| o.id == id))
        .map(|o| self::titulo(o, idioma));
    let estado = match turno {
        Some(x) => textos::espera_turno(x.espera, por.as_deref(), idioma),
        None => estado(t, idioma),
    };
    // --- fin R6 ---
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
        String::new()
    };
    let nombre_accesible = format!(
        "{titulo}, {valor_barra}, {}",
        if cuenta { &frase_restante } else { &estado }
    );

    let velocidad = if cuenta && t.cifras.velocidad > 0 {
        formato::velocidad(t.cifras.velocidad, idioma)
    } else {
        "—".to_owned()
    };
    let sub = if cuenta {
        format!(
            "{valor_barra} · {velocidad} · {}",
            primera_minuscula(&frase_restante)
        )
    } else {
        estado.clone()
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
    let total_texto = if t.cifras.bytes_total > 0 {
        format!(
            "{} · {ficheros}",
            textos::bytes_de(t.cifras.bytes_hechos, t.cifras.bytes_total, idioma)
        )
    } else {
        ficheros.clone()
    };
    // El fichero grande en curso: con la cola del motor, con lo que lleva;
    // sin ella, el nombre del fichero actual y la barra vacía.
    let (grande_nombre, grande_texto, grande_conocido) = match &t.carriles.grande {
        Some(g) => (
            nombre_de(&g.ruta),
            textos::bytes_fichero(g.hechos, g.tamano, idioma),
            true,
        ),
        None => (
            t.cifras
                .fichero_actual
                .as_ref()
                .filter(|_| cuenta)
                .map_or_else(|| "—".to_owned(), nombre_de),
            "—".to_owned(),
            false,
        ),
    };
    let (grupo_texto, grupo_conocido) = match t.carriles.grupo {
        Some((h, total)) => (textos::grupo(h, total, idioma), true),
        None => ("—".to_owned(), false),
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
    let limitante = if en_cola { None } else { t.cifras.limita };
    let cap = |v: Option<u64>| v.map_or_else(|| "—".to_owned(), |v| formato::velocidad(v, idioma));

    TarjetaUi {
        id: id_texto(t.id),
        generacion: generacion(t.generacion),
        titulo: titulo.into(),
        ruta: ruta(t, idioma).into(),
        nombre_accesible: nombre_accesible.into(),
        estado: estado.into(),
        sub: sub.into(),
        porcentaje: porcentaje.into(),
        valor_barra: valor_barra.into(),
        restante: restante.into(),
        frase_restante: frase_restante.into(),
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
        total_texto: total_texto.into(),
        velocidad: velocidad.into(),
        ficheros: ficheros.into(),
        grande_nombre: grande_nombre.into(),
        grande_texto: grande_texto.into(),
        grande_conocido,
        grupo_texto: grupo_texto.into(),
        grupo_conocido,
        verificacion: verificacion.into(),
        aviso: aviso.into(),
        problemas: problemas(t, idioma).into(),
        errores: i32::try_from(t.errores_total).unwrap_or(i32::MAX),
        conflictos: i32::try_from(t.conflictos_pendientes).unwrap_or(i32::MAX),
        en_espera: if let Some(x) = turno {
            // --- R6 ---
            textos::espera_turno_detalle(x.espera, por.as_deref(), idioma).into()
        } else if en_cola {
            textos::en_espera(&textos::en_cola(t.disco_en_cola.as_ref(), idioma), idioma).into()
        } else {
            SharedString::new()
        },
        cuello: textos::casilla_cuello(limitante),
        cuello_frase: textos::cuello(
            limitante,
            t.cifras.capacidad_lectura,
            t.cifras.capacidad_escritura,
            t.cifras.coste_por_fichero_us,
            (t.clase_origen(), t.clase_destino()),
            idioma,
        )
        .into(),
        cap_origen: cap(t.cifras.capacidad_lectura).into(),
        coste_fichero: t
            .cifras
            .coste_por_fichero_us
            .map_or_else(
                || "—".to_owned(),
                |us| textos::coste_por_fichero(us, idioma),
            )
            .into(),
        cap_destino: cap(t.cifras.capacidad_escritura).into(),
        grafica_abierta: abiertos.grafica,
        cola_abierta: abiertos.cola,
        tecnicos_abierto: abiertos.tecnicos,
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
        // Las colas internas cambian a cada tic: solo con los detalles a la
        // vista, para no reescribir la fila sin necesidad.
        motor: if abiertos.tecnicos {
            ModelRc::new(VecModel::from(motor(t, idioma)))
        } else {
            ModelRc::default()
        },
        exportado: SharedString::new(),
        // --- F: Supr con confirmación ---
        mover: t.operacion == Some(Operacion::Mover),
        // --- R6 ---
        empezar_ya: turno.is_some(),
    }
}

/// «~/Fotos → /media/USB»: de dónde a dónde.
fn ruta(t: &InstantaneaTarea, idioma: Idioma) -> String {
    let Some(destino) = &t.destino else {
        return String::new();
    };
    let origenes: Vec<String> = t.origenes.iter().map(ToString::to_string).collect();
    textos::ruta_copia(&origenes, &destino.to_string(), idioma)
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

/// Línea de estado: el estado y, al terminar, el resultado.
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

/// Qué limita la copia (detalles técnicos). Sin dato del motor, se dice.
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

/// El dibujo de la gráfica de una copia, listo para la ventana.
fn grafica(
    t: &InstantaneaTarea,
    h: &HistoriaVelocidad,
    frase: &str,
    idioma: Idioma,
) -> (GraficaUi, Vec<EjeUi>, Vec<TramoUi>) {
    let d = h.dibujo(ANCHO_GRAFICO, ALTO_GRAFICO);
    let (unidad, valores) = textos::eje_velocidad(&d.escala, idioma);
    let n = valores.len().saturating_sub(1).max(1) as f32;
    let eje = valores
        .into_iter()
        .enumerate()
        .map(|(i, texto)| EjeUi {
            texto: texto.into(),
            fraccion: i as f32 / n,
        })
        .collect();
    let tramos = h
        .tramos()
        .into_iter()
        .map(|tr| TramoUi {
            desde: tr.desde,
            hasta: tr.hasta,
            nombre: textos::tramo(tr.limita, idioma).into(),
            tipo: match tr.limita {
                copyza_core::Limitante::DiscoOrigen => 1,
                copyza_core::Limitante::DiscoDestino => 2,
                copyza_core::Limitante::PorFichero => 3,
                _ => 0,
            },
        })
        .collect();
    let ahora = h.muestras().last().map_or(0, |m| m.velocidad);
    let (px, py) = d.punto.unwrap_or((1.0, 1.0));
    let g = GraficaUi {
        linea: d.linea.into(),
        area: d.area.into(),
        origen: d.origen.into(),
        destino: d.destino.into(),
        unidad: unidad.into(),
        hay_punto: d.punto.is_some(),
        punto_x: px,
        punto_y: py,
        valor_punto: formato::velocidad(ahora, idioma).into(),
        descripcion: textos::descripcion_grafica(t.cifras.velocidad, h.maxima(), frase, idioma)
            .into(),
    };
    (g, eje, tramos)
}

/// Datos de «Detalles técnicos» (lo que era el nivel 3).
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

/// Lo último que se aplicó, para responder a «elegir» y «desplegar» sin
/// esperar al tic. Uno por hilo: la interfaz vive en uno solo.
struct Ultima {
    inst: Instantanea,
    idioma: Idioma,
    /// La historia que se dibujó la última vez (para no rehacer el dibujo
    /// si no cambió) y de qué copia.
    dibujada: Option<(IdTarea, Arc<HistoriaVelocidad>)>,
}

thread_local! {
    static ULTIMA: RefCell<Option<Ultima>> = const { RefCell::new(None) };
}

/// Lleva una instantánea a la ventana. `apertura` dice cómo se abre una
/// copia nueva (ajustes, «Cada copia nueva se abre»).
pub fn aplicar(ui: &VentanaPrincipal, inst: &Instantanea, idioma: Idioma, apertura: Apertura) {
    // --- R6: en el orden de la columna (la prioridad entre copias) ---
    let ordenada = en_orden(inst);
    let inst = ordenada.as_ref().unwrap_or(inst);
    // --- fin R6 ---
    let nuevas = con_fracciones(ui, |fracciones| {
        con_modelo(ui, |modelo| {
            aplicar_filas(modelo, fracciones, inst, idioma, apertura)
        })
    });
    resumen(ui, inst, idioma);
    ULTIMA.with(|u| {
        let mut u = u.borrow_mut();
        let dibujada = u.take().and_then(|v| v.dibujada);
        *u = Some(Ultima {
            inst: inst.clone(),
            idioma,
            dibujada,
        });
    });
    ajustar_elegida(ui, inst, &nuevas);
    pintar_elegida(ui, false);
}

/// La copia elegida: la que estaba, salvo que llegue una nueva (se elige la
/// nueva, que es la que el usuario acaba de lanzar) o que ya no esté (la
/// primera). Sin ninguna elegida antes, la primera.
fn ajustar_elegida(ui: &VentanaPrincipal, inst: &Instantanea, nuevas: &[IdTarea]) {
    let actual = ui.get_elegida();
    let posicion = |id: IdTarea| inst.tareas.iter().position(|t| t.id == id);
    let estaba = inst.tareas.iter().position(|t| id_texto(t.id) == actual);
    let nueva = if actual.is_empty() {
        None
    } else {
        nuevas.last().and_then(|id| posicion(*id))
    };
    let elegir = nueva.or(estaba).or(if inst.tareas.is_empty() {
        None
    } else {
        Some(0)
    });
    let (id, indice) = match elegir {
        Some(i) => (id_texto(inst.tareas[i].id), i32::try_from(i).unwrap_or(0)),
        None => (SharedString::new(), 0),
    };
    if ui.get_elegida() != id {
        ui.set_elegida(id);
    }
    if ui.get_elegida_indice() != indice {
        ui.set_elegida_indice(indice);
    }
}

/// Las barras finas y la gráfica de la copia elegida. Con `forzar`, la
/// gráfica se redibuja aunque su historia no haya cambiado (al elegir otra
/// copia o desplegar la gráfica).
fn pintar_elegida(ui: &VentanaPrincipal, forzar: bool) {
    ULTIMA.with(|u| {
        let mut u = u.borrow_mut();
        let Some(ultima) = u.as_mut() else { return };
        let elegida = ui.get_elegida();
        let Some(t) = ultima
            .inst
            .tareas
            .iter()
            .find(|t| id_texto(t.id) == elegida)
        else {
            return;
        };
        let vivo = VivoUi {
            grande: t
                .carriles
                .grande
                .as_ref()
                .map_or(0.0, |g| formato::permil(g.hechos, g.tamano) as f32 / 1000.0),
            grupo: t
                .carriles
                .grupo
                .map_or(0.0, |(h, total)| formato::permil(h, total) as f32 / 1000.0),
        };
        if ui.get_vivo() != vivo {
            ui.set_vivo(vivo);
        }
        // La gráfica, solo si se ve: nada con la ventana oculta o
        // minimizada, en otra pestaña o con la gráfica plegada.
        let fila = fila_de(ui, &elegida);
        let se_ve = ui.window().is_visible()
            && !ui.window().is_minimized()
            && ui.get_pestana() == 0
            && fila
                .as_ref()
                .is_some_and(|f| f.grafica_abierta && !f.en_cola && !f.terminada);
        if !se_ve {
            return;
        }
        let Some(h) = &t.historia else { return };
        let igual = ultima
            .dibujada
            .as_ref()
            .is_some_and(|(id, vieja)| *id == t.id && (Arc::ptr_eq(vieja, h) || **vieja == **h));
        // Sin trazo pintado (otra ventana, o aún sin muestras) se rehace.
        if igual && !forzar && !ui.get_grafica().linea.is_empty() {
            return;
        }
        let frase = fila.map(|f| f.cuello_frase.to_string()).unwrap_or_default();
        let (g, eje, tramos) = grafica(t, h, &frase, ultima.idioma);
        ultima.dibujada = Some((t.id, Arc::clone(h)));
        if ui.get_grafica() != g {
            ui.set_grafica(g);
        }
        let eje_viejo: Vec<EjeUi> = ui.get_grafica_eje().iter().collect();
        if eje_viejo != eje {
            ui.set_grafica_eje(ModelRc::new(VecModel::from(eje)));
        }
        let tramos_viejos: Vec<TramoUi> = ui.get_grafica_tramos().iter().collect();
        if tramos_viejos != tramos {
            ui.set_grafica_tramos(ModelRc::new(VecModel::from(tramos)));
        }
    });
}

fn fila_de(ui: &VentanaPrincipal, id: &str) -> Option<TarjetaUi> {
    con_modelo(ui, |modelo| modelo.iter().find(|f| f.id == id))
}

/// Las filas: devuelve las tareas que no estaban.
fn aplicar_filas(
    modelo: &VecModel<TarjetaUi>,
    fracciones: &VecModel<f32>,
    inst: &Instantanea,
    idioma: Idioma,
    apertura: Apertura,
) -> Vec<IdTarea> {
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
            let mut nueva = tarjeta_entre(t, &inst.tareas, Abiertos::de_fila(&vieja), idioma);
            nueva.exportado = vieja.exportado.clone();
            // Con la barra aparte, la mayoría de los tics no cambian nada
            // más que la barra: la fila se deja como está y no se repinta.
            if !igual_salvo_generacion(&vieja, &nueva) {
                modelo.set_row_data(i, nueva);
            }
        }
        Vec::new()
    } else if mismas_en_otro_orden(modelo, inst) {
        // --- R6: la columna cambió de orden ---
        reordenar_filas(modelo, fracciones, inst, idioma);
        Vec::new()
    } else {
        let viejas: Vec<TarjetaUi> = modelo.iter().collect();
        let mut nuevas = Vec::new();
        let filas: Vec<TarjetaUi> = inst
            .tareas
            .iter()
            .map(|t| {
                let id = id_texto(t.id);
                match viejas.iter().find(|f| f.id == id) {
                    Some(v) => {
                        let mut f = tarjeta_entre(t, &inst.tareas, Abiertos::de_fila(v), idioma);
                        f.exportado = v.exportado.clone();
                        f
                    }
                    None => {
                        nuevas.push(t.id);
                        tarjeta_entre(t, &inst.tareas, Abiertos::de_apertura(apertura), idioma)
                    }
                }
            })
            .collect();
        fracciones.set_vec(inst.tareas.iter().map(fraccion).collect::<Vec<_>>());
        modelo.set_vec(filas);
        nuevas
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

/// Elige la copia `id` (la columna ya lo hizo en Slint): redibuja sus barras
/// finas y su gráfica en el acto. Devuelve `false` si no está.
pub fn elegir(ui: &VentanaPrincipal, id: &str) -> bool {
    let Some(i) = con_modelo(ui, |modelo| modelo.iter().position(|f| f.id == id)) else {
        return false;
    };
    if ui.get_elegida() != id {
        ui.set_elegida(id.into());
    }
    let i = i32::try_from(i).unwrap_or(0);
    if ui.get_elegida_indice() != i {
        ui.set_elegida_indice(i);
    }
    pintar_elegida(ui, true);
    true
}

/// Despliega o pliega la gráfica, la cola o los detalles técnicos de una
/// copia, en el acto. Devuelve `false` si la copia no está.
pub fn desplegar(ui: &VentanaPrincipal, id: &str, que: Desplegable, abierto: bool) -> bool {
    let hecho = con_modelo(ui, |modelo| {
        let Some(i) = modelo.iter().position(|f| f.id == id) else {
            return false;
        };
        let Some(vieja) = modelo.row_data(i) else {
            return false;
        };
        let mut abiertos = Abiertos::de_fila(&vieja);
        match que {
            Desplegable::Grafica => abiertos.grafica = abierto,
            Desplegable::Cola => abiertos.cola = abierto,
            Desplegable::Tecnicos => abiertos.tecnicos = abierto,
        }
        // Con la última instantánea, la fila entera (los detalles técnicos
        // se calculan solo abiertos); sin ella, solo lo desplegado.
        let rehecha = ULTIMA.with(|u| {
            let u = u.borrow();
            let u = u.as_ref()?;
            let t = u.inst.tareas.iter().find(|t| id_texto(t.id) == id)?;
            Some(tarjeta_entre(t, &u.inst.tareas, abiertos, u.idioma))
        });
        let mut nueva = rehecha.unwrap_or_else(|| TarjetaUi {
            grafica_abierta: abiertos.grafica,
            cola_abierta: abiertos.cola,
            tecnicos_abierto: abiertos.tecnicos,
            ..vieja.clone()
        });
        nueva.exportado = vieja.exportado.clone();
        modelo.set_row_data(i, nueva);
        true
    });
    if hecho && que == Desplegable::Grafica && abierto {
        pintar_elegida(ui, true);
    }
    hecho
}

/// La copia elegida, si tiene la gráfica desplegada: es la única de la que
/// hace falta pedir la historia al puente.
pub fn grafica_pedida(ui: &VentanaPrincipal) -> Option<IdTarea> {
    let elegida = ui.get_elegida();
    fila_de(ui, &elegida)
        .filter(|f| f.grafica_abierta)
        .and_then(|f| id_de_texto(&f.id))
}

/// La fila de una copia, si está.
pub fn fila(ui: &VentanaPrincipal, id: &str) -> Option<TarjetaUi> {
    fila_de(ui, id)
}

/// Escribe el resultado de «Exportar eventos» en su copia.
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
    // --- R3: la velocidad de todas, en la barra de pestañas ---
    let mut velocidad = 0u64;
    let mut en_curso = 0usize;
    let mut activas = 0usize;
    let mut pausadas = 0usize;
    for t in &inst.tareas {
        if t.terminada() {
            continue;
        }
        hechos += t.barra.bytes_hechos;
        total += t.barra.bytes_total;
        if t.estado == EstadoTarea::EnCurso {
            velocidad = velocidad.saturating_add(t.cifras.velocidad);
            en_curso += 1;
        }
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
    let total_txt: SharedString = if en_curso > 0 {
        textos::velocidad_total(velocidad, idioma).into()
    } else {
        SharedString::new()
    };
    if ui.get_velocidad_total() != total_txt {
        ui.set_velocidad_total(total_txt);
    }
    let todas = activas > 0 && pausadas == activas;
    if ui.get_todas_pausadas() != todas {
        ui.set_todas_pausadas(todas);
    }
    if ui.get_hay_activas() != (activas > 0) {
        ui.set_hay_activas(activas > 0);
    }
}

// --- R6: el orden de la columna (prioridad entre copias, fase3-rediseno §2.5) ---

thread_local! {
    /// El orden que el usuario dio a la columna (arrastrando o con Alt+↑/↓).
    /// Las copias que no están en él van detrás, en el orden en que
    /// llegaron: es también el orden de llegada del motor. Vacío mientras el
    /// usuario no mueva ninguna.
    static ORDEN: RefCell<Vec<IdTarea>> = const { RefCell::new(Vec::new()) };
}

/// La instantánea en el orden de la columna; `None` si ya lo está.
fn en_orden(inst: &Instantanea) -> Option<Instantanea> {
    ORDEN.with(|o| {
        let o = o.borrow();
        if o.is_empty() {
            return None;
        }
        let sitio = |id: IdTarea| o.iter().position(|x| *x == id).unwrap_or(usize::MAX);
        let mut indices: Vec<usize> = (0..inst.tareas.len()).collect();
        indices.sort_by_key(|&i| sitio(inst.tareas[i].id));
        if indices.iter().enumerate().all(|(k, &i)| k == i) {
            return None;
        }
        Some(Instantanea {
            generacion: inst.generacion,
            tareas: indices.iter().map(|&i| inst.tareas[i].clone()).collect(),
        })
    })
}

/// Mueve la copia `id` delante de `antes` (vacío: al final) en la columna y
/// la redibuja en el acto. Devuelve el orden nuevo de todas, para
/// `Motor::priorizar`, o `None` si no cambió nada (o no están).
pub fn mover_copia(ui: &VentanaPrincipal, id: &str, antes: &str) -> Option<Vec<IdTarea>> {
    let id = id_de_texto(id)?;
    let antes = if antes.is_empty() {
        None
    } else {
        Some(id_de_texto(antes)?)
    };
    if antes == Some(id) {
        return None;
    }
    let (orden, inst, idioma) = ULTIMA.with(|u| {
        let u = u.borrow();
        let u = u.as_ref()?;
        let mut orden: Vec<IdTarea> = u.inst.tareas.iter().map(|t| t.id).collect();
        let i = orden.iter().position(|x| *x == id)?;
        let viejo = orden.clone();
        orden.remove(i);
        let j = match antes {
            Some(a) => orden.iter().position(|x| *x == a)?,
            None => orden.len(),
        };
        orden.insert(j, id);
        (orden != viejo).then(|| (orden, u.inst.clone(), u.idioma))
    })?;
    ORDEN.with(|o| *o.borrow_mut() = orden.clone());
    // Ninguna es nueva: cómo se abriría una nueva no cuenta.
    aplicar(ui, &inst, idioma, Apertura::default());
    Some(orden)
}

/// `true` si el modelo tiene las mismas copias que `inst`, en otro orden.
fn mismas_en_otro_orden(modelo: &VecModel<TarjetaUi>, inst: &Instantanea) -> bool {
    modelo.row_count() == inst.tareas.len()
        && inst
            .tareas
            .iter()
            .all(|t| modelo.iter().any(|f| f.id == id_texto(t.id)))
}

/// Reescribe las filas en el orden nuevo sin rehacer la lista: las entradas
/// de la columna siguen siendo las mismas y la que tiene el foco no lo pierde
/// (lo pasa a la que se movió: `pedir-foco` y `enfocar-al-crear`).
fn reordenar_filas(
    modelo: &VecModel<TarjetaUi>,
    fracciones: &VecModel<f32>,
    inst: &Instantanea,
    idioma: Idioma,
) {
    let viejas: Vec<TarjetaUi> = modelo.iter().collect();
    for (i, t) in inst.tareas.iter().enumerate() {
        let id = id_texto(t.id);
        let Some(v) = viejas.iter().find(|f| f.id == id) else {
            continue;
        };
        let mut f = tarjeta_entre(t, &inst.tareas, Abiertos::de_fila(v), idioma);
        f.exportado = v.exportado.clone();
        if modelo.row_data(i).as_ref() != Some(&f) {
            modelo.set_row_data(i, f);
        }
        let x = fraccion(t);
        if fracciones.row_data(i) != Some(x) {
            fracciones.set_row_data(i, x);
        }
    }
}

// --- fin R6 ---
