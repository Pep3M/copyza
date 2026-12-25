// SPDX-License-Identifier: GPL-3.0-or-later

//! Escáner en flujo: recorre los orígenes en profundidad (un `lstat` por
//! entrada) y manda cada entrada al planificador en cuanto la ve, en
//! preorden (una carpeta siempre antes que su contenido).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use copyza_io::{ErrorIo, EstadoEntrada, IdVolumen, TipoEntrada};
use crossbeam_channel::Sender;

use crate::contexto::{Confirmacion, Contexto, Entrada, sumar};
use crate::{CuerpoEvento, Enlaces, ErrorCopia, Etapa, Registro, TipoError};

const INTERVALO_ESCANEO: Duration = Duration::from_millis(250);
const MAX_SALTOS_ENLACE: usize = 40;

struct Pendiente {
    indice: u16,
    relativa: PathBuf,
    origen: PathBuf,
    estado: EstadoEntrada,
    profundidad: usize,
    /// Carpetas antepasadas `(volumen, id)`, para detectar bucles al seguir
    /// enlaces.
    antepasados: Arc<Vec<(IdVolumen, u128)>>,
}

struct Estadisticas {
    ficheros: u64,
    carpetas: u64,
    bytes: u64,
    ultimo: Instant,
}

/// Sigue un enlace hasta lo que apunta. Un enlace roto se queda como enlace
/// (se copia tal cual).
fn resolver(ctx: &Contexto, ruta: &Path, estado: EstadoEntrada) -> Result<EstadoEntrada, ErrorIo> {
    let mut actual = ruta.to_path_buf();
    let mut e = estado.clone();
    for _ in 0..MAX_SALTOS_ENLACE {
        if e.tipo != TipoEntrada::Enlace {
            return Ok(e);
        }
        let objetivo = ctx.sistema.leer_enlace(&actual)?;
        actual = if objetivo.is_absolute() {
            objetivo
        } else {
            actual
                .parent()
                .map_or_else(PathBuf::new, Path::to_path_buf)
                .join(objetivo)
        };
        e = match ctx.sistema.estado(&actual) {
            Ok(x) => x,
            Err(_) => return Ok(estado),
        };
    }
    Err(ErrorIo::sistema(
        copyza_io::Operacion::Enlace,
        ruta,
        std::io::Error::other("demasiados niveles de enlaces simbólicos"),
    ))
}

pub(crate) fn escanear(
    ctx: &Contexto,
    tx: Sender<Box<Entrada>>,
    tx_diario: Option<Sender<Box<Confirmacion>>>,
) {
    let seguir = ctx.peticion.opciones.enlaces == Enlaces::Seguir;
    let mut est = Estadisticas {
        ficheros: 0,
        carpetas: 0,
        bytes: 0,
        ultimo: Instant::now(),
    };
    // Identificador de cada entrada para las órdenes de cola (rediseño §2.3).
    let mut siguiente_id = 0u64;
    let enviar_error = |err: ErrorCopia| {
        let conf = ctx.fallo(err, None);
        if let Some(t) = &tx_diario {
            let _ = t.send(Box::new(conf));
        }
    };
    for (i, raiz) in ctx.peticion.origenes.iter().enumerate() {
        let indice = u16::try_from(i).unwrap_or(u16::MAX);
        if ctx.origenes_movidos.contains(&indice) {
            continue;
        }
        let estado = match ctx.sistema.estado(raiz) {
            Ok(e) => e,
            Err(e) => {
                enviar_error(ErrorCopia::desde_io(
                    Etapa::Escaneo,
                    raiz.clone(),
                    None,
                    &e,
                    1,
                ));
                continue;
            }
        };
        let mut pila = vec![Pendiente {
            indice,
            relativa: PathBuf::new(),
            origen: raiz.clone(),
            estado,
            profundidad: 0,
            antepasados: Arc::new(Vec::new()),
        }];
        while let Some(mut p) = pila.pop() {
            if ctx.cancelado() {
                return;
            }
            if seguir && p.estado.tipo == TipoEntrada::Enlace {
                match resolver(ctx, &p.origen, p.estado.clone()) {
                    Ok(e) => p.estado = e,
                    Err(e) => {
                        enviar_error(ErrorCopia::desde_io(
                            Etapa::Escaneo,
                            p.origen.clone(),
                            None,
                            &e,
                            1,
                        ));
                        continue;
                    }
                }
            }
            let mut hijos_antepasados = None;
            if p.estado.tipo == TipoEntrada::Carpeta {
                let id = (p.estado.volumen, p.estado.id_fichero);
                if seguir && p.antepasados.contains(&id) {
                    enviar_error(ErrorCopia::nuevo(
                        Etapa::Escaneo,
                        TipoError::Otro,
                        p.origen.clone(),
                        None,
                        "bucle de enlaces simbólicos: la carpeta ya se está copiando",
                        1,
                    ));
                    continue;
                }
                if seguir {
                    let mut v = (*p.antepasados).clone();
                    v.push(id);
                    hijos_antepasados = Some(Arc::new(v));
                }
            }
            match p.estado.tipo {
                TipoEntrada::Fichero => {
                    est.ficheros += 1;
                    est.bytes += p.estado.tamano;
                    sumar(&ctx.c.ficheros_total, 1);
                    sumar(&ctx.c.bytes_total, p.estado.tamano);
                }
                TipoEntrada::Carpeta => est.carpetas += 1,
                _ => {}
            }
            // Lo que hace falta para listar una carpeta después de enviarla; un
            // fichero (lo normal) se envía sin copiar sus rutas.
            let carpeta = (p.estado.tipo == TipoEntrada::Carpeta).then(|| {
                (
                    p.origen.clone(),
                    p.relativa.clone(),
                    Arc::clone(&p.antepasados),
                )
            });
            let entrada = Entrada {
                indice: p.indice,
                relativa: p.relativa,
                origen: p.origen,
                estado: p.estado,
                profundidad: p.profundidad,
                replanificada: 0,
                sabido_distinto: false,
                id: crate::IdFichero(siguiente_id),
            };
            siguiente_id += 1;
            // Pausa: el escáner se para antes de cada envío.
            if !ctx.mando.esperar_si_pausa() {
                return;
            }
            if tx.send(Box::new(entrada)).is_err() {
                return;
            }
            ctx.c.cola_escaneo.fetch_add(1, Ordering::Relaxed);
            if let Some((carpeta, relativa, antepasados)) = carpeta {
                match ctx.sistema.listar(&carpeta) {
                    Ok(hijos) => {
                        let antepasados = hijos_antepasados.unwrap_or(antepasados);
                        pila.reserve(hijos.len());
                        // Al revés para que salgan de la pila en el orden del
                        // sistema.
                        for h in hijos.into_iter().rev() {
                            pila.push(Pendiente {
                                indice: p.indice,
                                relativa: relativa.join(&h.nombre),
                                origen: carpeta.join(&h.nombre),
                                estado: h.estado,
                                profundidad: p.profundidad + 1,
                                antepasados: Arc::clone(&antepasados),
                            });
                        }
                    }
                    Err(e) => enviar_error(ErrorCopia::desde_io(
                        Etapa::Escaneo,
                        carpeta.clone(),
                        None,
                        &e,
                        1,
                    )),
                }
            }
            if est.ultimo.elapsed() >= INTERVALO_ESCANEO {
                est.ultimo = Instant::now();
                ctx.emitir(CuerpoEvento::Escaneo {
                    ficheros: est.ficheros,
                    carpetas: est.carpetas,
                    bytes: est.bytes,
                    terminado: false,
                });
            }
        }
    }
    ctx.c.escaneo_terminado.store(true, Ordering::SeqCst);
    ctx.emitir(CuerpoEvento::Escaneo {
        ficheros: est.ficheros,
        carpetas: est.carpetas,
        bytes: est.bytes,
        terminado: true,
    });
    if let Some(t) = &tx_diario {
        let _ = t.send(Box::new(Confirmacion {
            registros: vec![Registro::EscaneoCompleto],
            ..Confirmacion::default()
        }));
    }
}
