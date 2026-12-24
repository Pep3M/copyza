// SPDX-License-Identifier: GPL-3.0-or-later

//! Pestaña Registro (fase3-rediseno §1, paquete R5; antes, el historial de
//! fase3 §3.4 y §7.I): conecta el global `HistorialUi` de
//! `ui/historial.slint` con el historial del motor.
//!
//! - Cargar, leer el registro de una copia, exportar y borrar tocan el disco:
//!   van a otro hilo ([`Trabajos::Hilos`]) y el resultado vuelve al de la
//!   interfaz con `upgrade_in_event_loop`. El hilo de la interfaz nunca abre
//!   la base.
//! - La lista se formatea una sola vez al cargar (en ese otro hilo); buscar y
//!   filtrar son en memoria ([`VistaHistorial`]) y solo eligen filas ya
//!   hechas, así que van a cada tecla aunque haya 5 000 copias. La lista es
//!   un `ListView`: solo se crean las filas a la vista.
//! - El registro completo de una copia (gráfica, decisiones, eventos) no
//!   viene con la lista ([`Historial::cargar`] lo deja fuera): se lee al
//!   elegir la copia ([`Historial::registro`]).
//! - Exportar pide la carpeta con un [`ElegirCarpeta`] (el diálogo asíncrono de
//!   `rfd`, [`con_rfd`], o el [`Escritorio`], [`con_escritorio`]) y escribe
//!   el JSON, el texto en el idioma de la interfaz y, si lo hay, el manifiesto.
//! - Repetir, Reintentar y Seguir donde se quedó lanzan tareas con las
//!   [`Acciones`] de la aplicación (`App::iniciar` y `App::reanudar`).
//!
//! El panel funciona en cualquier ventana que lo contenga: [`conectar`] es
//! genérica sobre el componente.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard};

use copyza_core::{Historial, Peticion, RegistroCopia, Resultado};
use copyza_vista::Idioma;
use copyza_vista::fecha::Zona;
use copyza_vista::historial::{
    DetalleRegistro, FiltroResultado, VistaHistorial, detalle_registro, dia, diario_de, exportar,
    fila, porcentaje_reparto, reintentos, repetir,
};
use copyza_vista::textos;
use slint::{ComponentHandle, Global, Model, ModelRc, SharedString, VecModel, Weak};

use crate::escritorio::{Dialogo, Escritorio, RespuestaDialogo};
use crate::{
    CifraRegistroUi, DecisionRegistroUi, EjeUi, ErrorRegistroUi, EventoRegistroUi, FilaHistorialUi,
    GraficaRegistroUi, HistorialUi, MarcaUi, RepartoUi, TramoUi,
};

/// Dónde corren los trabajos que tocan el disco.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trabajos {
    /// En un hilo aparte; el resultado vuelve al bucle de la interfaz. Es el
    /// de la aplicación.
    Hilos,
    /// En el hilo que llama, al momento. Solo para los tests sin bucle de
    /// eventos (`i-slint-backend-testing`).
    EnLinea,
}

/// Lo que puede lanzar el registro: tareas nuevas (Repetir, Reintentar) y
/// reanudaciones (Seguir donde se quedó). Se llaman en el hilo de la
/// interfaz.
#[derive(Clone)]
pub struct Acciones {
    /// Lanza una tarea (`App::iniciar`).
    pub iniciar: Rc<dyn Fn(Peticion)>,
    /// Reanuda la tarea de un diario (`App::reanudar`).
    pub reanudar: Rc<dyn Fn(PathBuf)>,
    /// Carpeta de los diarios de la aplicación: la llevan las peticiones (no
    /// se guarda en el historial) y en ella se buscan los diarios de las
    /// copias canceladas.
    pub carpeta_diarios: Option<PathBuf>,
}

impl Acciones {
    /// Sin nada que lanzar (los botones no hacen nada).
    pub fn ninguna() -> Self {
        Self {
            iniciar: Rc::new(|_| {}),
            reanudar: Rc::new(|_| {}),
            carpeta_diarios: None,
        }
    }
}

/// Lo que guarda el panel entre llamadas.
#[derive(Default)]
struct Datos {
    vista: Option<VistaHistorial>,
    /// Una fila ya hecha por entrada, en el orden de `vista.todas()`.
    filas: Vec<FilaHistorialUi>,
    /// El registro leído de la última copia elegida (clave, registro).
    registro: Option<(String, Option<RegistroCopia>)>,
    /// El diario con el que seguir la elegida, si se canceló y sigue.
    diario: Option<PathBuf>,
}

type Estado = Arc<Mutex<Datos>>;

/// Pide al usuario una carpeta sin bloquear y llama a la respuesta al
/// cerrarse el diálogo (en este hilo o en otro).
pub type ElegirCarpeta = Arc<dyn Fn(RespuestaDialogo) + Send + Sync>;

/// Elegir la carpeta con el diálogo de [`Escritorio::elegir`].
pub fn con_escritorio(escritorio: Arc<dyn Escritorio>) -> ElegirCarpeta {
    Arc::new(move |respuesta| escritorio.elegir(Dialogo::Destino, respuesta))
}

/// Elegir la carpeta con el diálogo asíncrono de `rfd` (portal de XDG en
/// Linux), corriendo en el bucle de eventos de Slint: hay que llamarlo desde
/// el hilo de la interfaz. Si no se puede abrir, responde «cancelado».
pub fn con_rfd() -> ElegirCarpeta {
    Arc::new(|respuesta: RespuestaDialogo| {
        let respuesta = std::rc::Rc::new(std::cell::Cell::new(Some(respuesta)));
        let r = respuesta.clone();
        let lanzado = slint::spawn_local(async move {
            let carpeta = rfd::AsyncFileDialog::new()
                .set_title("Copyza")
                .pick_folder()
                .await
                .map(|h| vec![h.path().to_path_buf()]);
            if let Some(f) = r.take() {
                f(carpeta);
            }
        });
        if lanzado.is_err()
            && let Some(f) = respuesta.take()
        {
            f(None);
        }
    })
}

fn tomar(e: &Estado) -> MutexGuard<'_, Datos> {
    e.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn t(idioma: Idioma, es: &'static str, en: &'static str) -> &'static str {
    match idioma {
        Idioma::Es => es,
        Idioma::En => en,
    }
}

fn ahora_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// Lanza `trabajo` según `modo` y aplica su resultado en el hilo de la
/// interfaz.
fn en_segundo_plano<C, T>(
    ui: Weak<C>,
    modo: Trabajos,
    trabajo: impl FnOnce() -> T + Send + 'static,
    aplicar: impl FnOnce(&C, T) + Send + 'static,
) where
    C: ComponentHandle + 'static,
    T: Send + 'static,
{
    match modo {
        Trabajos::EnLinea => {
            let r = trabajo();
            if let Some(c) = ui.upgrade() {
                aplicar(&c, r);
            }
        }
        Trabajos::Hilos => {
            let lanzado = std::thread::Builder::new()
                .name("historial".into())
                .spawn(move || {
                    let r = trabajo();
                    let _ = ui.upgrade_in_event_loop(move |c| aplicar(&c, r));
                });
            if let Err(e) = lanzado {
                eprintln!("copyza-app: no se pudo crear el hilo del historial: {e}");
            }
        }
    }
}

/// Las filas de todas las entradas, ya con sus textos (en el hilo que carga).
fn hacer_filas(vista: &VistaHistorial, idioma: Idioma, zona: Zona) -> Vec<FilaHistorialUi> {
    let ahora = ahora_ms();
    vista
        .todas()
        .iter()
        .map(|e| {
            let f = fila(e, idioma, zona);
            FilaHistorialUi {
                clave: f.clave.into(),
                titulo: f.titulo.into(),
                resumen: f.resumen.into(),
                fecha: f.hora.into(),
                resultado: textos::resultado_registro(f.codigo, e.errores_total, idioma).into(),
                estado: estado_de(f.codigo),
                accesible: f.accesible.into(),
                ruta: f.ruta.into(),
                dia: dia(f.inicio_ms, ahora, idioma, zona).into(),
                cabecera: false,
            }
        })
        .collect()
}

fn estado_de(r: Resultado) -> i32 {
    match r {
        Resultado::Completada => 0,
        Resultado::CompletadaConErrores => 1,
        Resultado::Cancelada => 2,
        Resultado::Fallida => 3,
    }
}

fn modelo<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(v))
}

/// Pasa la lista (las filas que pasan los filtros, con la cabecera de cada
/// día) y la cuenta al global.
fn refrescar<C>(c: &C, datos: &Datos, idioma: Idioma)
where
    C: ComponentHandle,
    for<'a> HistorialUi<'a>: Global<'a, C>,
{
    let g = c.global::<HistorialUi<'_>>();
    let Some(vista) = datos.vista.as_ref() else {
        return;
    };
    let mut filas: Vec<FilaHistorialUi> = Vec::with_capacity(vista.indices().len());
    for i in vista.indices() {
        let Some(f) = datos.filas.get(*i) else {
            continue;
        };
        let mut f = f.clone();
        f.cabecera = filas.last().is_none_or(|u| u.dia != f.dia);
        filas.push(f);
    }
    let actual = g.get_filas();
    match actual.as_any().downcast_ref::<VecModel<FilaHistorialUi>>() {
        Some(m) => m.set_vec(filas),
        None => g.set_filas(modelo(filas)),
    }
    g.set_cuenta(vista.cuenta(idioma).into());
    g.set_total(i32::try_from(vista.total()).unwrap_or(i32::MAX));
}

fn avisar<C>(c: &C, texto: String, error: bool)
where
    C: ComponentHandle,
    for<'a> HistorialUi<'a>: Global<'a, C>,
{
    let g = c.global::<HistorialUi<'_>>();
    g.set_aviso(texto.into());
    g.set_aviso_error(error);
}

fn ejes(v: &[(String, f32)]) -> ModelRc<EjeUi> {
    modelo(
        v.iter()
            .map(|(texto, fraccion)| EjeUi {
                texto: texto.into(),
                fraccion: *fraccion,
            })
            .collect(),
    )
}

/// Pasa el detalle al global. `seguir`: `None` mientras no se sabe si hay
/// diario; `Some(hay)` cuando ya se buscó.
fn pintar_detalle<C>(
    c: &C,
    clave: &str,
    d: DetalleRegistro,
    cargando: bool,
    seguir: Option<bool>,
    idioma: Idioma,
) where
    C: ComponentHandle,
    for<'a> HistorialUi<'a>: Global<'a, C>,
{
    let g = c.global::<HistorialUi<'_>>();
    g.set_detalle_titulo(d.titulo.into());
    g.set_detalle_ruta(d.ruta.into());
    g.set_detalle_cuando(d.cuando.into());
    g.set_detalle_resultado(d.resultado.into());
    g.set_detalle_estado(estado_de(d.codigo));
    g.set_detalle_cargando(cargando);
    g.set_con_registro(d.con_registro);
    g.set_cifras(modelo(
        d.cifras
            .into_iter()
            .map(|x| CifraRegistroUi {
                nombre: x.nombre.into(),
                valor: x.valor.into(),
                sub: x.sub.into(),
            })
            .collect(),
    ));
    match d.grafica {
        Some(gr) => {
            g.set_grafica(GraficaRegistroUi {
                linea: gr.linea.into(),
                area: gr.area.into(),
                media: gr.media.into(),
                media_fraccion: gr.media_fraccion,
                media_texto: gr.media_texto.into(),
                unidad: gr.unidad.into(),
                descripcion: gr.descripcion.into(),
            });
            g.set_eje(ejes(&gr.eje));
            g.set_tiempo(ejes(&gr.tiempo));
            g.set_tramos(modelo(
                gr.tramos
                    .into_iter()
                    .map(|x| TramoUi {
                        desde: x.desde,
                        hasta: x.hasta,
                        nombre: x.nombre.into(),
                        tipo: x.tipo,
                    })
                    .collect(),
            ));
            g.set_marcas(modelo(
                gr.marcas
                    .into_iter()
                    .map(|m| MarcaUi {
                        fraccion: m.fraccion,
                        texto: m.texto.into(),
                    })
                    .collect(),
            ));
            g.set_hay_grafica(true);
        }
        None => g.set_hay_grafica(false),
    }
    g.set_reparto(modelo(
        d.reparto
            .iter()
            .map(|x| RepartoUi {
                nombre: x.nombre.clone().into(),
                porcentaje: porcentaje_reparto(x, idioma).into(),
                tipo: x.tipo,
            })
            .collect(),
    ));
    g.set_puede_repetir(d.puede_repetir);
    g.set_reintentar_texto(d.reintentar.into());
    let (seguir, motivo) = match (d.cancelada, seguir) {
        (false, _) | (true, None) => (0, String::new()),
        (true, Some(true)) => (1, String::new()),
        (true, Some(false)) => (2, textos::seguir_sin_diario(idioma).to_owned()),
    };
    g.set_seguir(seguir);
    g.set_seguir_motivo(motivo.into());
    g.set_detalle_manifiesto(d.con_manifiesto);
    g.set_errores(modelo(
        d.errores
            .into_iter()
            .map(|x| ErrorRegistroUi {
                fichero: x.fichero.into(),
                carpeta: x.carpeta.into(),
                ruta: x.ruta.into(),
                motivo: x.motivo.into(),
                reintentable: x.reintentable,
            })
            .collect(),
    ));
    g.set_errores_total(i32::try_from(d.errores_total).unwrap_or(i32::MAX));
    g.set_errores_nota(d.errores_nota.into());
    g.set_decisiones(modelo(
        d.decisiones
            .into_iter()
            .map(|x| DecisionRegistroUi {
                que: x.que.into(),
                decision: x.decision.into(),
                quien: x.quien.into(),
            })
            .collect(),
    ));
    g.set_eventos(modelo(
        d.eventos
            .into_iter()
            .map(|x| EventoRegistroUi {
                hora: x.hora.into(),
                texto: x.texto.into(),
                tipo: x.tipo,
            })
            .collect(),
    ));
    g.set_eventos_nota(d.eventos_nota.into());
    g.set_elegida(clave.into());
}

/// Lo que hace falta para conectar el panel.
#[derive(Clone)]
struct Contexto {
    historial: Historial,
    estado: Estado,
    idioma: Idioma,
    zona: Zona,
    trabajos: Trabajos,
    carpeta_diarios: Option<PathBuf>,
}

/// Elige la copia `clave`: la enseña al momento con lo que trae la lista y
/// lee en otro hilo su registro (y, si se canceló, si sigue su diario).
fn elegir<C>(c: &C, cx: &Contexto, clave: &str)
where
    C: ComponentHandle + 'static,
    for<'a> HistorialUi<'a>: Global<'a, C>,
{
    let (idioma, zona) = (cx.idioma, cx.zona);
    let entrada = {
        let datos = tomar(&cx.estado);
        datos.vista.as_ref().and_then(|v| v.entrada(clave)).cloned()
    };
    let Some(entrada) = entrada else {
        return;
    };
    // Se cambia de copia: el aviso de la anterior ya no vale.
    if c.global::<HistorialUi<'_>>().get_elegida() != clave {
        avisar(c, String::new(), false);
    }
    let guardado = {
        let mut datos = tomar(&cx.estado);
        datos.diario = None;
        datos
            .registro
            .as_ref()
            .filter(|(k, _)| k == clave)
            .map(|(_, r)| r.clone())
    };
    let ahora = ahora_ms();
    let d = detalle_registro(
        &entrada,
        guardado.as_ref().and_then(Option::as_ref),
        idioma,
        zona,
        ahora,
    );
    pintar_detalle(c, clave, d, guardado.is_none(), None, idioma);

    let (h, carpeta) = (cx.historial.clone(), cx.carpeta_diarios.clone());
    let leer_registro = guardado.is_none();
    let clave_hilo = clave.to_owned();
    let cancelada = entrada.informe.resultado == Resultado::Cancelada;
    if !leer_registro && !cancelada {
        // Ya está todo: no hay nada que leer del disco.
        return;
    }
    let estado = cx.estado.clone();
    en_segundo_plano(
        c.as_weak(),
        cx.trabajos,
        move || {
            let registro = if leer_registro {
                Some(h.registro(&clave_hilo))
            } else {
                None
            };
            let diario = if cancelada {
                match copyza_core::pendientes(carpeta.as_deref()) {
                    Ok(p) => diario_de(&entrada, &p).map(Path::to_path_buf),
                    Err(e) => {
                        eprintln!("copyza-app: no se pudieron leer los diarios: {e}");
                        None
                    }
                }
            } else {
                None
            };
            (clave_hilo, entrada, registro, diario)
        },
        move |c: &C, (clave, entrada, registro, diario)| {
            let mut datos = tomar(&estado);
            if let Some(r) = registro {
                let r = match r {
                    Ok(r) => r,
                    Err(e) => {
                        eprintln!("copyza-app: no se pudo leer el registro de {clave}: {e}");
                        None
                    }
                };
                datos.registro = Some((clave.clone(), r));
            }
            // Si mientras tanto se eligió otra, esta ya no se pinta.
            if c.global::<HistorialUi<'_>>().get_elegida() != clave.as_str() {
                return;
            }
            datos.diario.clone_from(&diario);
            let registro = datos
                .registro
                .as_ref()
                .filter(|(k, _)| *k == clave)
                .and_then(|(_, r)| r.clone());
            drop(datos);
            let d = detalle_registro(&entrada, registro.as_ref(), idioma, zona, ahora_ms());
            pintar_detalle(c, &clave, d, false, Some(diario.is_some()), idioma);
        },
    );
}

/// Tras cargar o borrar: sigue elegida la que lo estaba si aún está; si no,
/// la primera de la lista.
fn elegir_alguna<C>(c: &C, cx: &Contexto)
where
    C: ComponentHandle + 'static,
    for<'a> HistorialUi<'a>: Global<'a, C>,
{
    let g = c.global::<HistorialUi<'_>>();
    let actual = g.get_elegida().to_string();
    let clave = {
        let datos = tomar(&cx.estado);
        let Some(v) = datos.vista.as_ref() else {
            return;
        };
        if !actual.is_empty() && v.entrada(&actual).is_some() {
            Some(actual)
        } else {
            v.indices()
                .first()
                .and_then(|i| v.todas().get(*i))
                .map(|e| e.clave.clone())
        }
    };
    match clave {
        Some(k) => elegir(c, cx, &k),
        None => g.set_elegida(SharedString::new()),
    }
}

/// Conecta el panel del registro de `ui` con `historial`. No carga nada: eso
/// lo hace [`abrir`] al enseñar la pestaña (nunca antes del primer
/// fotograma, §2.5).
pub fn conectar<C>(
    ui: &C,
    historial: Historial,
    elegir_carpeta: ElegirCarpeta,
    acciones: Acciones,
    idioma: Idioma,
    zona: Zona,
    trabajos: Trabajos,
) where
    C: ComponentHandle + 'static,
    for<'a> HistorialUi<'a>: Global<'a, C>,
{
    let cx = Contexto {
        historial,
        estado: Arc::default(),
        idioma,
        zona,
        trabajos,
        carpeta_diarios: acciones.carpeta_diarios.clone(),
    };
    let g = ui.global::<HistorialUi<'_>>();
    g.set_filas(modelo(Vec::<FilaHistorialUi>::new()));

    {
        let (ui, cx) = (ui.as_weak(), cx.clone());
        g.on_cargar(move || {
            let Some(c) = ui.upgrade() else { return };
            let g = c.global::<HistorialUi<'_>>();
            g.set_cargando(true);
            g.set_aviso(SharedString::new());
            let busqueda = g.get_busqueda().to_string();
            let filtro = FiltroResultado::de_indice(g.get_filtro());
            let (h, cx2) = (cx.historial.clone(), cx.clone());
            en_segundo_plano(
                ui.clone(),
                trabajos,
                move || {
                    VistaHistorial::cargar(&h).map(|mut vista| {
                        vista.buscar(&busqueda);
                        vista.filtrar_resultado(filtro);
                        let filas = hacer_filas(&vista, idioma, zona);
                        (vista, filas)
                    })
                },
                move |c: &C, r| {
                    c.global::<HistorialUi<'_>>().set_cargando(false);
                    match r {
                        Ok((vista, filas)) => {
                            {
                                let mut datos = tomar(&cx2.estado);
                                datos.vista = Some(vista);
                                datos.filas = filas;
                                // Una copia reanudada o borrada fuera: se
                                // vuelve a mirar.
                                datos.registro = None;
                                refrescar(c, &datos, idioma);
                            }
                            elegir_alguna(c, &cx2);
                        }
                        Err(e) => avisar(
                            c,
                            format!(
                                "{}: {e}",
                                t(
                                    idioma,
                                    "No se pudo cargar el registro",
                                    "Could not load the log"
                                )
                            ),
                            true,
                        ),
                    }
                },
            );
        });
    }
    {
        let (ui, cx) = (ui.as_weak(), cx.clone());
        g.on_buscar(move |texto| {
            let Some(c) = ui.upgrade() else { return };
            let mut datos = tomar(&cx.estado);
            if let Some(v) = datos.vista.as_mut() {
                v.buscar(&texto);
                refrescar(&c, &datos, idioma);
            }
        });
    }
    {
        let (ui, cx) = (ui.as_weak(), cx.clone());
        g.on_filtrar(move |i| {
            let Some(c) = ui.upgrade() else { return };
            c.global::<HistorialUi<'_>>().set_filtro(i);
            let mut datos = tomar(&cx.estado);
            if let Some(v) = datos.vista.as_mut() {
                v.filtrar_resultado(FiltroResultado::de_indice(i));
                refrescar(&c, &datos, idioma);
            }
        });
    }
    {
        let (ui, cx) = (ui.as_weak(), cx.clone());
        g.on_elegir(move |clave| {
            if let Some(c) = ui.upgrade() {
                elegir(&c, &cx, &clave);
            }
        });
    }
    {
        let (ui, cx) = (ui.as_weak(), cx.clone());
        g.on_borrar(move |clave| {
            let clave = clave.to_string();
            let (h, cx2) = (cx.historial.clone(), cx.clone());
            let borrar = clave.clone();
            en_segundo_plano(
                ui.clone(),
                trabajos,
                move || h.borrar(&borrar),
                move |c: &C, r| match r {
                    Ok(_) => {
                        {
                            let mut datos = tomar(&cx2.estado);
                            let posicion = datos
                                .vista
                                .as_ref()
                                .and_then(|v| v.todas().iter().position(|e| e.clave == clave));
                            if let Some(i) = posicion
                                && i < datos.filas.len()
                            {
                                datos.filas.remove(i);
                            }
                            if let Some(v) = datos.vista.as_mut() {
                                v.quitar(&clave);
                            }
                            refrescar(c, &datos, idioma);
                        }
                        c.global::<HistorialUi<'_>>()
                            .set_elegida(SharedString::new());
                        elegir_alguna(c, &cx2);
                        avisar(
                            c,
                            t(
                                idioma,
                                "Copia borrada del registro.",
                                "Copy removed from the log.",
                            )
                            .to_owned(),
                            false,
                        );
                    }
                    Err(e) => avisar(c, e.to_string(), true),
                },
            );
        });
    }
    {
        let (ui, cx) = (ui.as_weak(), cx.clone());
        g.on_exportar(move |clave| {
            let entrada = tomar(&cx.estado)
                .vista
                .as_ref()
                .and_then(|v| v.entrada(&clave))
                .cloned();
            let Some(entrada) = entrada else { return };
            let (ui, h) = (ui.clone(), cx.historial.clone());
            // La respuesta del diálogo llega en otro hilo (o en este, con el
            // escritorio falso): ahí se escribe y se vuelve a la interfaz.
            elegir_carpeta(Box::new(move |rutas| {
                let Some(carpeta) = rutas.and_then(|r| r.into_iter().next()) else {
                    return; // cancelado
                };
                en_segundo_plano(
                    ui,
                    trabajos,
                    move || exportar(&h, &entrada, &carpeta, idioma, zona),
                    move |c: &C, r| match r {
                        Ok(x) => avisar(c, texto_exportado(&x.json, idioma), false),
                        Err(e) => avisar(c, e.to_string(), true),
                    },
                );
            }));
        });
    }
    // --- Repetir, Reintentar y Seguir donde se quedó ---
    let entrada_de = |cx: &Contexto, clave: &str| {
        tomar(&cx.estado)
            .vista
            .as_ref()
            .and_then(|v| v.entrada(clave))
            .cloned()
    };
    {
        let (cx, a) = (cx.clone(), acciones.clone());
        g.on_repetir(move |clave| {
            if let Some(p) =
                entrada_de(&cx, &clave).and_then(|e| repetir(&e, cx.carpeta_diarios.clone()))
            {
                (a.iniciar)(p);
            }
        });
    }
    {
        let (cx, a) = (cx.clone(), acciones.clone());
        g.on_reintentar(move |clave, ruta| {
            let Some(e) = entrada_de(&cx, &clave) else {
                return;
            };
            let solo = (!ruta.is_empty()).then(|| PathBuf::from(ruta.as_str()));
            for p in reintentos(&e, solo.as_deref(), cx.carpeta_diarios.clone()) {
                (a.iniciar)(p);
            }
        });
    }
    {
        let (ui, a) = (ui.as_weak(), acciones);
        g.on_seguir_copia(move |clave| {
            let Some(c) = ui.upgrade() else { return };
            if c.global::<HistorialUi<'_>>().get_elegida() != clave {
                return;
            }
            let diario = tomar(&cx.estado).diario.take();
            if let Some(d) = diario {
                // Una vez: el diario pasa a la tarea reanudada.
                c.global::<HistorialUi<'_>>().set_seguir(2);
                c.global::<HistorialUi<'_>>()
                    .set_seguir_motivo(textos::seguir_sin_diario(idioma).into());
                (a.reanudar)(d);
            }
        });
    }
}

fn texto_exportado(json: &Path, idioma: Idioma) -> String {
    let carpeta = json
        .parent()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    match idioma {
        Idioma::Es => format!("Informe guardado en «{carpeta}»."),
        Idioma::En => format!("Report saved to “{carpeta}”."),
    }
}

/// Carga (o vuelve a cargar) el registro: lo llama la ventana al abrir la
/// pestaña (Ctrl+H).
pub fn abrir<C>(ui: &C)
where
    C: ComponentHandle,
    for<'a> HistorialUi<'a>: Global<'a, C>,
{
    ui.global::<HistorialUi<'_>>().invoke_cargar();
}

/// Conecta la pestaña Registro de la ventana principal (y Ctrl+H) con
/// `historial`.
pub fn conectar_ventana(
    ui: &crate::VentanaPrincipal,
    historial: Historial,
    elegir_carpeta: ElegirCarpeta,
    acciones: Acciones,
    idioma: Idioma,
    zona: Zona,
    trabajos: Trabajos,
) {
    conectar(
        ui,
        historial,
        elegir_carpeta,
        acciones,
        idioma,
        zona,
        trabajos,
    );
    let debil = ui.as_weak();
    ui.on_abrir_historial(move || {
        if let Some(v) = debil.upgrade() {
            abrir(&v);
        }
    });
}

/// Lo que llama `App::conectar`: el historial de la carpeta de diarios de la
/// aplicación, con el diálogo de `rfd` y los trabajos en otro hilo.
pub fn conectar_app(ui: &crate::VentanaPrincipal, acciones: Acciones, idioma: Idioma) {
    match Historial::para_diarios(acciones.carpeta_diarios.as_deref()) {
        Ok(h) => conectar_ventana(
            ui,
            h,
            con_rfd(),
            acciones,
            idioma,
            Zona::Sistema,
            Trabajos::Hilos,
        ),
        Err(e) => avisar(ui, e.to_string(), true),
    }
}
