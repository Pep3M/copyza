// SPDX-License-Identifier: GPL-3.0-or-later

//! Historial en la ventana (fase3 §3.4 y §7.I): conecta el global
//! `HistorialUi` de `ui/historial.slint` con el historial del motor.
//!
//! - Cargar, exportar y borrar tocan el disco: van a otro hilo
//!   ([`Trabajos::Hilos`]) y el resultado vuelve al de la interfaz con
//!   `upgrade_in_event_loop`. El hilo de la interfaz nunca abre la base.
//! - Buscar es en memoria ([`VistaHistorial`]): menos de un milisegundo con
//!   5 000 entradas, así que se hace a cada tecla en el hilo de la interfaz.
//! - Exportar pide la carpeta con un [`ElegirCarpeta`] (el diálogo asíncrono de
//!   `rfd`, [`con_rfd`], o el [`Escritorio`], [`con_escritorio`]) y escribe
//!   el JSON, el texto en el idioma de la interfaz y, si lo hay, el manifiesto.
//!
//! El panel funciona en cualquier ventana que lo contenga: [`conectar`] es
//! genérica sobre el componente.

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use copyza_core::{Historial, Resultado};
use copyza_vista::Idioma;
use copyza_vista::fecha::Zona;
use copyza_vista::formato;
use copyza_vista::historial::{FilaHistorial, VistaHistorial, detalle, exportar};
use slint::{ComponentHandle, Global, Model, ModelRc, SharedString, VecModel, Weak};

use crate::escritorio::{Dialogo, Escritorio, RespuestaDialogo};
use crate::{DatoHistorialUi, FilaHistorialUi, HistorialUi};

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

type Estado = Arc<Mutex<Option<VistaHistorial>>>;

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

fn tomar(e: &Estado) -> MutexGuard<'_, Option<VistaHistorial>> {
    e.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn t(idioma: Idioma, es: &'static str, en: &'static str) -> &'static str {
    match idioma {
        Idioma::Es => es,
        Idioma::En => en,
    }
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

fn fila_ui(f: FilaHistorial) -> FilaHistorialUi {
    FilaHistorialUi {
        clave: f.clave.into(),
        titulo: f.titulo.into(),
        resumen: f.resumen.into(),
        fecha: f.fecha.into(),
        resultado: f.resultado.into(),
        estado: match f.codigo {
            Resultado::Completada => 0,
            Resultado::CompletadaConErrores => 1,
            Resultado::Cancelada => 2,
            Resultado::Fallida => 3,
        },
        accesible: f.accesible.into(),
    }
}

/// Pasa la vista (filas y cuenta) al global.
fn refrescar<C>(c: &C, vista: &VistaHistorial, idioma: Idioma, zona: Zona)
where
    C: ComponentHandle,
    for<'a> HistorialUi<'a>: Global<'a, C>,
{
    let g = c.global::<HistorialUi<'_>>();
    let filas: Vec<FilaHistorialUi> = vista.filas(idioma, zona).into_iter().map(fila_ui).collect();
    let modelo = g.get_filas();
    match modelo.as_any().downcast_ref::<VecModel<FilaHistorialUi>>() {
        Some(m) => m.set_vec(filas),
        None => g.set_filas(ModelRc::new(VecModel::from(filas))),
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

fn mostrar_detalle<C>(c: &C, estado: &Estado, clave: &str, idioma: Idioma, zona: Zona)
where
    C: ComponentHandle,
    for<'a> HistorialUi<'a>: Global<'a, C>,
{
    let g = c.global::<HistorialUi<'_>>();
    let guardia = tomar(estado);
    let Some(e) = guardia.as_ref().and_then(|v| v.entrada(clave)) else {
        return;
    };
    let d = detalle(e, idioma, zona);
    let datos: Vec<DatoHistorialUi> = d
        .datos
        .into_iter()
        .map(|(etiqueta, valor)| DatoHistorialUi {
            etiqueta: etiqueta.into(),
            valor: valor.into(),
        })
        .collect();
    let errores: Vec<SharedString> = d.errores.into_iter().map(Into::into).collect();
    let n = formato::entero(d.errores_total, idioma);
    let resumen = match (idioma, d.errores_total, errores.len() as u64) {
        (_, 0, _) => String::new(),
        (Idioma::Es, 1, _) => "1 error".to_owned(),
        (Idioma::En, 1, _) => "1 error".to_owned(),
        (Idioma::Es, total, guardados) if guardados < total => format!(
            "{n} errores (se guardan los {} primeros)",
            formato::entero(guardados, idioma)
        ),
        (Idioma::En, total, guardados) if guardados < total => format!(
            "{n} errors (the first {} are kept)",
            formato::entero(guardados, idioma)
        ),
        (Idioma::Es, _, _) => format!("{n} errores"),
        (Idioma::En, _, _) => format!("{n} errors"),
    };
    g.set_detalle_titulo(d.titulo.into());
    g.set_detalle_datos(ModelRc::new(VecModel::from(datos)));
    g.set_detalle_errores(ModelRc::new(VecModel::from(errores)));
    g.set_detalle_errores_resumen(resumen.into());
    g.set_detalle_manifiesto(d.con_manifiesto);
    g.set_elegida(clave.into());
}

/// Conecta el panel del historial de `ui` con `historial`. No carga nada:
/// eso lo hace [`abrir`] al enseñar el panel (nunca antes del primer
/// fotograma, §2.5).
pub fn conectar<C>(
    ui: &C,
    historial: Historial,
    elegir_carpeta: ElegirCarpeta,
    idioma: Idioma,
    zona: Zona,
    trabajos: Trabajos,
) where
    C: ComponentHandle + 'static,
    for<'a> HistorialUi<'a>: Global<'a, C>,
{
    let estado: Estado = Arc::default();
    let g = ui.global::<HistorialUi<'_>>();
    g.set_filas(ModelRc::new(VecModel::<FilaHistorialUi>::default()));

    {
        let (ui, estado, h) = (ui.as_weak(), estado.clone(), historial.clone());
        g.on_cargar(move || {
            let Some(c) = ui.upgrade() else { return };
            let g = c.global::<HistorialUi<'_>>();
            g.set_cargando(true);
            g.set_aviso(SharedString::new());
            let busqueda = g.get_busqueda().to_string();
            let (h, estado) = (h.clone(), estado.clone());
            en_segundo_plano(
                ui.clone(),
                trabajos,
                move || VistaHistorial::cargar(&h),
                move |c: &C, r| {
                    c.global::<HistorialUi<'_>>().set_cargando(false);
                    match r {
                        Ok(mut vista) => {
                            vista.buscar(&busqueda);
                            refrescar(c, &vista, idioma, zona);
                            *tomar(&estado) = Some(vista);
                        }
                        Err(e) => avisar(
                            c,
                            format!(
                                "{}: {e}",
                                t(
                                    idioma,
                                    "No se pudo cargar el historial",
                                    "Could not load the history"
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
        let (ui, estado) = (ui.as_weak(), estado.clone());
        g.on_buscar(move |texto| {
            let Some(c) = ui.upgrade() else { return };
            let mut guardia = tomar(&estado);
            if let Some(v) = guardia.as_mut() {
                v.buscar(&texto);
                refrescar(&c, v, idioma, zona);
            }
        });
    }
    {
        let (ui, estado) = (ui.as_weak(), estado.clone());
        g.on_elegir(move |clave| {
            if let Some(c) = ui.upgrade() {
                mostrar_detalle(&c, &estado, &clave, idioma, zona);
            }
        });
    }
    {
        let ui = ui.as_weak();
        g.on_volver(move || {
            if let Some(c) = ui.upgrade() {
                c.global::<HistorialUi<'_>>()
                    .set_elegida(SharedString::new());
            }
        });
    }
    {
        let (ui, estado, h) = (ui.as_weak(), estado.clone(), historial.clone());
        g.on_borrar(move |clave| {
            let clave = clave.to_string();
            let (h, estado) = (h.clone(), estado.clone());
            let borrar = clave.clone();
            en_segundo_plano(
                ui.clone(),
                trabajos,
                move || h.borrar(&borrar),
                move |c: &C, r| match r {
                    Ok(_) => {
                        let mut guardia = tomar(&estado);
                        if let Some(v) = guardia.as_mut() {
                            v.quitar(&clave);
                            refrescar(c, v, idioma, zona);
                        }
                        drop(guardia);
                        c.global::<HistorialUi<'_>>()
                            .set_elegida(SharedString::new());
                        avisar(
                            c,
                            t(
                                idioma,
                                "Copia borrada del historial.",
                                "Copy removed from the history.",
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
        let (ui, h) = (ui.as_weak(), historial);
        g.on_exportar(move |clave| {
            let entrada = tomar(&estado)
                .as_ref()
                .and_then(|v| v.entrada(&clave))
                .cloned();
            let Some(entrada) = entrada else { return };
            let (ui, h) = (ui.clone(), h.clone());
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

/// Carga (o vuelve a cargar) el historial: lo llama la ventana al abrir el
/// panel (Ctrl+H).
pub fn abrir<C>(ui: &C)
where
    C: ComponentHandle,
    for<'a> HistorialUi<'a>: Global<'a, C>,
{
    ui.global::<HistorialUi<'_>>().invoke_cargar();
}

/// Conecta el panel del historial de la ventana principal (botón
/// «Historial» y, cuando lo ponga el paquete F, Ctrl+H) con `historial`.
pub fn conectar_ventana(
    ui: &crate::VentanaPrincipal,
    historial: Historial,
    elegir_carpeta: ElegirCarpeta,
    idioma: Idioma,
    zona: Zona,
    trabajos: Trabajos,
) {
    conectar(ui, historial, elegir_carpeta, idioma, zona, trabajos);
    let debil = ui.as_weak();
    ui.on_abrir_historial(move || {
        if let Some(v) = debil.upgrade() {
            abrir(&v);
        }
    });
}

/// Lo que llama `App::conectar`: el historial de la carpeta de diarios de la
/// aplicación, con el diálogo de `rfd` y los trabajos en otro hilo.
pub fn conectar_app(ui: &crate::VentanaPrincipal, carpeta_diarios: Option<&Path>, idioma: Idioma) {
    match Historial::para_diarios(carpeta_diarios) {
        Ok(h) => conectar_ventana(ui, h, con_rfd(), idioma, Zona::Sistema, Trabajos::Hilos),
        Err(e) => avisar(ui, e.to_string(), true),
    }
}
