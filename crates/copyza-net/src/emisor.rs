// SPDX-License-Identifier: GPL-3.0-or-later

//! Emisor: escanea los orígenes, anuncia el manifiesto y envía lo que el
//! receptor pide (fase5 §5).
//!
//! ```text
//!  escáner ──manifiesto──▶ ┐
//!   (hash)                 │
//!                          ├─▶ escritor ──▶ transporte ──▶ receptor
//!  productor ──▶ compresores ┘   (reordena          │
//!   ▲  (paquetes y trozos)        los datos)         │
//!   │                                                │
//!   └── trabajos ◀── lector de respuestas ◀──────────┘
//!                     (hilo que llama a `enviar`)
//! ```
//!
//! Todos los canales están acotados salvo el de trabajos: el lector de
//! respuestas no puede bloquearse nunca o el receptor se bloquearía al
//! confirmar y, con él, toda la conexión.
//!
//! Con varios flujos (QUIC, fase5 §11) hay un escritor por flujo: el de
//! control (flujo 0: manifiesto, firmas, fin) y uno por cada flujo de datos.
//! Los trozos de un mismo fichero van siempre por el mismo flujo (el
//! receptor los necesita en orden) y los paquetes de pequeños se reparten.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime};

use crossbeam_channel::{Receiver, Sender, TryRecvError, bounded, unbounded};

use copyza_opt::metricas::{Buffer, Etapa};

use crate::ajuste::{self, Ajuste};
use crate::compresion::{self, Compresor};
use crate::informe::{Fallo, Informe, Progreso};
use crate::mensaje::{
    ClaseEntrada, Compresion, Confirmacion, Datos, Entrada, Firma, LONGITUD_HUELLA, Manifiesto,
    MensajeError, MotivoListo, Necesita, OpcionesEmisor, Pide, Pieza, Respuesta, Resultado,
    Resumen, TROZOS_POR_FIRMA, capacidad, tipo,
};
use crate::sesion::FlujosDatos;
use crate::trama::{EscritorTramas, LectorTramas};
use crate::transporte::Cortar;
use crate::{ErrorRed, cdc, codec, rutas};

/// Por debajo de este tamaño un fichero va entero dentro de un paquete con
/// otros; desde aquí, en trozos propios.
pub const UMBRAL_PEQUENO: u64 = 1 << 20;

/// Bytes sin comprimir de un paquete de ficheros pequeños, como mucho.
pub const PAQUETE_MAXIMO: usize = 4 << 20;

/// Tamaño de un trozo de un fichero grande.
pub const TROZO: usize = 2 << 20;

/// Piezas de un paquete, como mucho (ficheros vacíos o diminutos).
const PIEZAS_POR_PAQUETE: usize = 4096;

/// Entradas de una parte del manifiesto.
const ENTRADAS_POR_PARTE: usize = 1000;

/// Bytes de ficheros pequeños que el escáner guarda en memoria tras leerlos
/// para el hash, para no volver a leerlos al enviarlos.
const CACHE_PEQUENOS: usize = 64 << 20;

/// Veces que se envía un fichero si el receptor dice que falló algo que se
/// puede reintentar (verificación, disco pasajero).
const INTENTOS: u32 = 2;

/// Qué enviar.
#[derive(Debug, Clone)]
pub struct ConfigEmisor {
    /// Orígenes (ficheros o carpetas). Cada uno es el primer componente de
    /// sus rutas en el manifiesto.
    pub origenes: Vec<PathBuf>,
    /// Compresión y enlaces.
    pub opciones: OpcionesEmisor,
    /// Ajustar el nivel de zstd, el paquete y los flujos según lo medido
    /// (Fase 6). `false`: los valores de siempre (`--sin-optimizar`).
    pub optimizar: bool,
}

#[derive(Debug, Clone)]
struct Local {
    ruta: PathBuf,
    rel: String,
    tamano: u64,
    ya_comprimido: bool,
    intentos: u32,
}

enum Salida {
    /// Se escribe en cuanto llega.
    Directo(u8, Vec<u8>),
    /// Datos: se escriben en orden de número de secuencia. El último campo
    /// son los bytes originales que llevan (para medir lo que sale).
    Ordenado(u64, u8, Vec<u8>, u64),
}

struct Unidad {
    flujo: usize,
    seq: u64,
    piezas: Vec<Pieza>,
    datos: Vec<u8>,
    comprimir: bool,
}

/// Qué hay que enviar de una entrada.
enum Clase {
    /// Los datos desde un desplazamiento.
    Datos { desde: u64 },
    /// La firma (delta).
    Firma,
    /// Estos rangos (delta, tras `PIDE`).
    Rangos(Vec<(u64, u64)>),
}

struct Trabajo {
    id: u64,
    clase: Clase,
}

struct Comun {
    tabla: Mutex<HashMap<u64, Local>>,
    cache: Mutex<HashMap<u64, Vec<u8>>>,
    cache_bytes: AtomicUsize,
    abortar: AtomicBool,
    progreso: Arc<Progreso>,
    bytes_datos: AtomicU64,
    bytes_datos_en_red: AtomicU64,
    fallos_locales: Mutex<Vec<Fallo>>,
    carpetas: AtomicU64,
    /// El primer error de un escritor: es la causa de lo demás.
    error_escritor: Mutex<Option<ErrorRed>>,
    cortar: Option<Cortar>,
    /// Valores del optimizador (Fase 6).
    ajuste: Ajuste,
    /// Bytes originales de datos ya escritos en el transporte.
    entregados: AtomicU64,
}

impl Comun {
    fn fallo(&self, ruta: String, mensaje: String) {
        if let Ok(mut f) = self.fallos_locales.lock() {
            f.push(Fallo { ruta, mensaje });
        }
    }

    fn local(&self, id: u64) -> Option<Local> {
        self.tabla.lock().ok()?.get(&id).cloned()
    }

    fn quitar_cache(&self, id: u64) -> Option<Vec<u8>> {
        let v = self.cache.lock().ok()?.remove(&id)?;
        self.cache_bytes.fetch_sub(v.len(), Ordering::Relaxed);
        Some(v)
    }

    fn abortando(&self) -> bool {
        self.abortar.load(Ordering::Relaxed)
    }
}

/// Envía los orígenes por una conexión ya saludada (ver [`crate::sesion`]).
/// Vuelve cuando el receptor manda su resumen o cuando falla la conexión.
pub fn enviar(
    lector: LectorTramas,
    escritor: EscritorTramas,
    capacidades: u64,
    config: ConfigEmisor,
    progreso: Arc<Progreso>,
) -> Result<Informe, ErrorRed> {
    enviar_con_flujos(
        lector,
        escritor,
        capacidades,
        config,
        progreso,
        FlujosDatos::default(),
    )
}

/// Como [`enviar`], con flujos de datos extra (QUIC).
pub fn enviar_con_flujos(
    lector: LectorTramas,
    escritor: EscritorTramas,
    capacidades: u64,
    config: ConfigEmisor,
    progreso: Arc<Progreso>,
    flujos: FlujosDatos,
) -> Result<Informe, ErrorRed> {
    let inicio = Instant::now();
    for o in &config.origenes {
        if std::fs::symlink_metadata(o).is_err() {
            return Err(ErrorRed::Local(format!(
                "el origen no existe: «{}»",
                o.display()
            )));
        }
    }
    let comun = Arc::new(Comun {
        tabla: Mutex::new(HashMap::new()),
        cache: Mutex::new(HashMap::new()),
        cache_bytes: AtomicUsize::new(0),
        abortar: AtomicBool::new(false),
        progreso,
        bytes_datos: AtomicU64::new(0),
        bytes_datos_en_red: AtomicU64::new(0),
        fallos_locales: Mutex::new(Vec::new()),
        carpetas: AtomicU64::new(0),
        error_escritor: Mutex::new(None),
        cortar: flujos.cortar.clone(),
        ajuste: Ajuste::nuevo(
            config
                .opciones
                .compresion
                .unwrap_or(compresion::NIVEL_POR_DEFECTO),
            PAQUETE_MAXIMO,
            flujos.flujos.len(),
        ),
        entregados: AtomicU64::new(0),
    });
    let delta = capacidades & capacidad::DELTA != 0;
    let comprimir = if capacidades & capacidad::ZSTD != 0 {
        config.opciones.compresion
    } else {
        None
    };

    let (trabajos_tx, trabajos_rx) = unbounded::<Trabajo>();

    // Un escritor por flujo: el 0 es el de control (y el de datos si no hay
    // más); los demás solo llevan datos.
    let mut escritores = vec![escritor];
    let mut lectores_extra = Vec::new();
    for (l, e) in flujos.flujos {
        lectores_extra.push(l);
        escritores.push(e);
    }
    let mut salidas: Vec<Sender<Salida>> = Vec::with_capacity(escritores.len());
    let mut h_escritores = Vec::with_capacity(escritores.len());
    for (i, escritor) in escritores.into_iter().enumerate() {
        let (tx, rx) = bounded::<Salida>(64);
        salidas.push(tx);
        let comun = Arc::clone(&comun);
        h_escritores.push(
            std::thread::Builder::new()
                .name(format!("red-escritor-{i}"))
                .spawn(move || match escribir(escritor, &rx, &comun.entregados) {
                    Ok(n) => Ok(n),
                    Err(e) => {
                        if let Ok(mut g) = comun.error_escritor.lock()
                            && g.is_none()
                        {
                            *g = Some(e);
                        }
                        comun.abortar.store(true, Ordering::Relaxed);
                        if let Some(c) = &comun.cortar {
                            c();
                        }
                        Err(())
                    }
                })
                .map_err(|e| ErrorRed::Local(format!("hilo: {e}")))?,
        );
    }
    // Los flujos de datos no traen nada del receptor: sus lecturas se
    // sueltan (no se cierra nada: el flujo sigue abierto para escribir).
    drop(lectores_extra);
    let salida_tx = salidas[0].clone();
    let h_escaner = {
        let comun = Arc::clone(&comun);
        let salida = salida_tx.clone();
        let config = config.clone();
        std::thread::Builder::new()
            .name("red-escaner".into())
            .spawn(move || escanear(&config, &comun, &salida))
            .map_err(|e| ErrorRed::Local(format!("hilo: {e}")))?
    };

    // Productor y compresores.
    let hilos_compresion = if comprimir.is_some() {
        std::thread::available_parallelism()
            .map_or(2, |n| n.get() / 2)
            .clamp(1, 4)
    } else {
        0
    };
    let (unidades_tx, unidades_rx) = bounded::<Unidad>(2 * hilos_compresion.max(1));
    // El optimizador mira las colas: la de los compresores y las de los
    // escritores.
    let sonda_unidades = (hilos_compresion > 0).then(|| unidades_tx.clone());
    let sonda_salidas = salidas.clone();
    let terminar_ajuste = Arc::new(AtomicBool::new(false));
    // Al salir por donde sea (también por error), el optimizador termina y
    // suelta sus copias de los canales.
    let _parar_ajuste = AlSalir(Arc::clone(&terminar_ajuste));
    let h_ajuste = {
        let comun = Arc::clone(&comun);
        let terminar = Arc::clone(&terminar_ajuste);
        let nivel = comprimir;
        let flujos_datos = salidas.len().saturating_sub(1).max(1);
        let optimizar = config.optimizar;
        std::thread::Builder::new()
            .name("red-ajuste".into())
            .spawn(move || {
                let medir = || {
                    let mut buffers = Vec::with_capacity(2);
                    if let Some(u) = &sonda_unidades {
                        buffers.push(Buffer {
                            etapa: Etapa::Compresion,
                            en_cola: u.len() as u64,
                            capacidad: u.capacity().unwrap_or(1) as u64,
                        });
                    }
                    buffers.push(Buffer {
                        etapa: Etapa::Envio,
                        en_cola: sonda_salidas.iter().map(|s| s.len() as u64).sum(),
                        capacidad: sonda_salidas
                            .iter()
                            .map(|s| s.capacity().unwrap_or(1) as u64)
                            .sum(),
                    });
                    (comun.entregados.load(Ordering::Relaxed), buffers)
                };
                let energia = || copyza_opt::energia::del_sistema().estado();
                ajuste::bucle(
                    &comun.ajuste,
                    &ajuste::Entrada {
                        nivel,
                        flujos_datos,
                        optimizar,
                        terminar: &terminar,
                        medir: &medir,
                        energia: &energia,
                    },
                )
            })
            .map_err(|e| ErrorRed::Local(format!("hilo: {e}")))?
    };
    let mut compresores = Vec::new();
    for i in 0..hilos_compresion {
        let comun = Arc::clone(&comun);
        let rx = unidades_rx.clone();
        let salida = salidas.clone();
        let nivel = comprimir.unwrap_or(compresion::NIVEL_POR_DEFECTO);
        compresores.push(
            std::thread::Builder::new()
                .name(format!("red-zstd-{i}"))
                .spawn(move || comprimir_unidades(nivel, &rx, &salida, &comun))
                .map_err(|e| ErrorRed::Local(format!("hilo: {e}")))?,
        );
    }
    drop(unidades_rx);
    let h_productor = {
        let comun = Arc::clone(&comun);
        // Sin productor no hay nada que ajustar, y el optimizador tiene
        // copias de los canales de los compresores y los escritores: tiene
        // que soltarlas para que se cierren los flujos de datos.
        let fin_ajuste = AlSalir(Arc::clone(&terminar_ajuste));
        let salida = std::mem::take(&mut salidas);
        let paso = if hilos_compresion > 0 {
            Paso::Compresores(unidades_tx)
        } else {
            drop(unidades_tx);
            Paso::Directo
        };
        std::thread::Builder::new()
            .name("red-productor".into())
            .spawn(move || {
                let _fin = fin_ajuste;
                producir(&trabajos_rx, paso, salida, comprimir.is_some(), &comun);
            })
            .map_err(|e| ErrorRed::Local(format!("hilo: {e}")))?
    };

    let mut informe = Informe::default();
    let mut lector = Some(lector);
    let r = match lector.as_mut() {
        Some(l) => leer_respuestas(
            l,
            &salida_tx,
            Some(trabajos_tx),
            delta,
            &comun,
            &mut informe,
        ),
        None => Err(ErrorRed::Cerrada),
    };
    let resumen = match r {
        Ok(v) => v,
        Err(e) => {
            comun.abortar.store(true, Ordering::Relaxed);
            // Soltar la lectura cierra la conexión (si el transporte es
            // nuestro: el stdin del agente no se cierra hasta que sale).
            drop(lector.take());
            drop(salida_tx);
            // El resto de hilos se dejan terminar solos: un escritor puede
            // seguir bloqueado en un transporte que el otro lado ya no lee, y
            // esperarlo colgaría.
            //
            // ¿Falló antes un escritor? Entonces su error es la causa y lo
            // que llegó después (el otro lado que cierra o avisa) es
            // consecuencia.
            drop(h_escritores);
            let causa = comun.error_escritor.lock().ok().and_then(|mut g| g.take());
            return Err(causa.unwrap_or(e));
        }
    };
    drop(salida_tx);
    let r_escaner = h_escaner.join();
    terminar_ajuste.store(true, Ordering::Relaxed);
    if let Ok(r) = h_ajuste.join() {
        informe.ajustes = r;
    }
    let r_productor = h_productor.join();
    for c in compresores {
        let _ = c.join();
    }
    let mut escritos = 0u64;
    let mut error = None;
    for h in h_escritores {
        match h.join() {
            Ok(Ok(n)) => escritos += n,
            Ok(Err(())) => {
                let e = comun.error_escritor.lock().ok().and_then(|mut g| g.take());
                error.get_or_insert(e.unwrap_or(ErrorRed::Cerrada));
            }
            Err(_) => {
                error.get_or_insert(ErrorRed::Local("el hilo escritor falló".into()));
            }
        }
    }
    drop(lector);

    {
        {
            if let Some(e) = error {
                return Err(e);
            }
            if r_escaner.is_err() || r_productor.is_err() {
                return Err(ErrorRed::Local("un hilo del emisor falló".into()));
            }
            informe.bytes_red = escritos;
            informe.bytes_datos = comun.bytes_datos.load(Ordering::Relaxed);
            informe.bytes_datos_en_red = comun.bytes_datos_en_red.load(Ordering::Relaxed);
            informe.carpetas = comun.carpetas.load(Ordering::Relaxed);
            informe.ficheros = Progreso::leer(&comun.progreso.ficheros_total);
            informe.bytes = Progreso::leer(&comun.progreso.bytes_total);
            if let Ok(mut f) = comun.fallos_locales.lock() {
                informe.fallidos.append(&mut f);
            }
            let _ = resumen;
            informe.duracion = inicio.elapsed();
            Ok(informe)
        }
    }
}

/// Pone la marca a `true` al soltarse.
struct AlSalir(Arc<AtomicBool>);

impl Drop for AlSalir {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Lee lo que manda el receptor hasta su resumen.
fn leer_respuestas(
    lector: &mut LectorTramas,
    salida: &Sender<Salida>,
    mut trabajos: Option<Sender<Trabajo>>,
    delta: bool,
    comun: &Comun,
    informe: &mut Informe,
) -> Result<Resumen, ErrorRed> {
    let mut pendientes: HashSet<u64> = HashSet::new();
    // Entradas a las que se mandó (o se está mandando) la firma.
    let mut en_delta: HashSet<u64> = HashSet::new();
    let mut duplicados: HashSet<u64> = HashSet::new();
    let mut manifiesto_completo = false;
    let mut fin_enviado = false;
    let progreso = &comun.progreso;
    let terminar = |id: u64, bytes: u64| {
        Progreso::sumar(&progreso.ficheros_hechos, 1);
        Progreso::sumar(&progreso.bytes_hechos, bytes);
        if let Ok(mut t) = comun.tabla.lock() {
            t.remove(&id);
        }
    };
    loop {
        let t = lector.leer()?;
        match t.tipo {
            tipo::RESPUESTA => {
                for (id, necesita) in Respuesta::decodificar(&t.cuerpo)?.items {
                    let local = comun.local(id);
                    let tamano = local.as_ref().map_or(0, |l| l.tamano);
                    match necesita {
                        Necesita::Datos { desde } => {
                            if local.is_none() || desde > tamano {
                                return Err(ErrorRed::Protocolo(format!(
                                    "el receptor pide datos imposibles de la entrada {id}"
                                )));
                            }
                            informe.bytes_reanudados += desde;
                            Progreso::sumar(&progreso.bytes_hechos, desde);
                            pendientes.insert(id);
                            if let Some(tx) = &trabajos {
                                let _ = tx.send(Trabajo {
                                    id,
                                    clase: Clase::Datos { desde },
                                });
                            }
                        }
                        Necesita::Delta => {
                            if !delta || local.is_none() || tamano == 0 {
                                return Err(ErrorRed::Protocolo(format!(
                                    "el receptor pide un delta imposible de la entrada {id}"
                                )));
                            }
                            comun.quitar_cache(id);
                            pendientes.insert(id);
                            en_delta.insert(id);
                            if let Some(tx) = &trabajos {
                                let _ = tx.send(Trabajo {
                                    id,
                                    clase: Clase::Firma,
                                });
                            }
                        }
                        Necesita::Nada(motivo) => {
                            comun.quitar_cache(id);
                            match motivo {
                                MotivoListo::YaEsta => {
                                    informe.ya_estaban += 1;
                                    informe.bytes_ya_estaban += tamano;
                                    terminar(id, tamano);
                                }
                                MotivoListo::Saltada => {
                                    informe.saltados += 1;
                                    terminar(id, tamano);
                                }
                                MotivoListo::CopiadaEnDestino => {
                                    informe.copiados_en_destino += 1;
                                    informe.bytes_copiados_en_destino += tamano;
                                    terminar(id, tamano);
                                }
                                MotivoListo::Creada => {
                                    if let Ok(mut t) = comun.tabla.lock() {
                                        t.remove(&id);
                                    }
                                }
                            }
                        }
                        Necesita::Duplicado { .. } => {
                            comun.quitar_cache(id);
                            pendientes.insert(id);
                            duplicados.insert(id);
                        }
                        Necesita::Fallida { mensaje } => {
                            comun.quitar_cache(id);
                            let rel = local.map_or_else(|| format!("#{id}"), |l| l.rel);
                            informe.fallidos.push(Fallo { ruta: rel, mensaje });
                            terminar(id, tamano);
                        }
                    }
                }
            }
            tipo::FIN_MANIFIESTO => manifiesto_completo = true,
            tipo::PIDE => {
                let pide = Pide::decodificar(&t.cuerpo)?;
                let id = pide.id;
                if !en_delta.remove(&id) || !pendientes.contains(&id) {
                    return Err(ErrorRed::Protocolo(format!(
                        "el receptor pide partes de la entrada {id}, que no está en delta"
                    )));
                }
                let tamano = comun.local(id).map_or(0, |l| l.tamano);
                let clase = if pide.todo {
                    Clase::Datos { desde: 0 }
                } else {
                    // En orden, sin solaparse y dentro del fichero.
                    let mut fin = 0u64;
                    let mut suma = 0u64;
                    for (d, n) in &pide.rangos {
                        if *n == 0 || *d < fin || d.checked_add(*n).is_none_or(|f| f > tamano) {
                            return Err(ErrorRed::Protocolo(format!(
                                "rangos imposibles para la entrada {id}"
                            )));
                        }
                        fin = d + n;
                        suma += n;
                    }
                    informe.bytes_delta += tamano - suma;
                    Clase::Rangos(pide.rangos)
                };
                let vacio = matches!(&clase, Clase::Rangos(r) if r.is_empty());
                if !vacio && let Some(tx) = &trabajos {
                    let _ = tx.send(Trabajo { id, clase });
                }
            }
            tipo::CONFIRMACION => {
                for (id, r) in Confirmacion::decodificar(&t.cuerpo)?.items {
                    if !pendientes.remove(&id) {
                        return Err(ErrorRed::Protocolo(format!(
                            "confirmación de la entrada {id}, que no estaba pendiente"
                        )));
                    }
                    let local = comun.local(id);
                    let tamano = local.as_ref().map_or(0, |l| l.tamano);
                    match r {
                        Resultado::Hecho => {
                            if duplicados.remove(&id) {
                                informe.copiados_en_destino += 1;
                                informe.bytes_copiados_en_destino += tamano;
                            } else {
                                informe.escritos += 1;
                            }
                            terminar(id, tamano);
                        }
                        Resultado::Fallido {
                            reintentable,
                            mensaje,
                        } => {
                            duplicados.remove(&id);
                            let intentos = local.as_ref().map_or(INTENTOS, |l| l.intentos);
                            match (&trabajos, reintentable && intentos < INTENTOS) {
                                (Some(tx), true) => {
                                    if let Ok(mut t) = comun.tabla.lock()
                                        && let Some(l) = t.get_mut(&id)
                                    {
                                        l.intentos += 1;
                                    }
                                    pendientes.insert(id);
                                    en_delta.remove(&id);
                                    let _ = tx.send(Trabajo {
                                        id,
                                        clase: Clase::Datos { desde: 0 },
                                    });
                                }
                                _ => {
                                    let rel = local.map_or_else(|| format!("#{id}"), |l| l.rel);
                                    informe.fallidos.push(Fallo { ruta: rel, mensaje });
                                    terminar(id, tamano);
                                }
                            }
                        }
                    }
                }
            }
            tipo::RESUMEN => {
                if !fin_enviado {
                    return Err(ErrorRed::Protocolo(
                        "resumen del receptor antes de terminar".into(),
                    ));
                }
                return Resumen::decodificar(&t.cuerpo);
            }
            tipo::ERROR => {
                return Err(MensajeError::decodificar(&t.cuerpo)?.a_error());
            }
            otro if otro >= tipo::PRIMERO_OPCIONAL => {}
            otro => {
                return Err(ErrorRed::Protocolo(format!(
                    "mensaje inesperado {otro:#04x} en el emisor"
                )));
            }
        }
        if manifiesto_completo && pendientes.is_empty() && !fin_enviado {
            // Todo lo pedido está confirmado: no habrá más datos.
            trabajos = None;
            salida
                .send(Salida::Directo(tipo::FIN_DATOS, Vec::new()))
                .map_err(|_| ErrorRed::Cerrada)?;
            fin_enviado = true;
        }
    }
}

fn escribir(
    mut escritor: EscritorTramas,
    rx: &Receiver<Salida>,
    entregados: &AtomicU64,
) -> Result<u64, ErrorRed> {
    let mut siguiente: u64 = 0;
    let mut espera: BTreeMap<u64, (u8, Vec<u8>, u64)> = BTreeMap::new();
    while let Ok(s) = rx.recv() {
        match s {
            Salida::Directo(t, c) => escritor.escribir(t, &c)?,
            Salida::Ordenado(seq, t, c, n) => {
                espera.insert(seq, (t, c, n));
                while let Some((t, c, n)) = espera.remove(&siguiente) {
                    escritor.escribir(t, &c)?;
                    entregados.fetch_add(n, Ordering::Relaxed);
                    siguiente += 1;
                }
            }
        }
        if rx.is_empty() {
            escritor.vaciar()?;
        }
    }
    escritor.vaciar()?;
    Ok(escritor.escritos())
}

// --- Escáner ---

fn mtime(m: &std::fs::Metadata) -> (i64, u32) {
    match m.modified() {
        Ok(t) => match t.duration_since(SystemTime::UNIX_EPOCH) {
            Ok(d) => (d.as_secs() as i64, d.subsec_nanos()),
            Err(e) => {
                let d = e.duration();
                let (s, ns) = (d.as_secs() as i64, d.subsec_nanos());
                if ns == 0 {
                    (-s, 0)
                } else {
                    (-s - 1, 1_000_000_000 - ns)
                }
            }
        },
        Err(_) => (0, 0),
    }
}

#[cfg(unix)]
fn modo(m: &std::fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    m.permissions().mode() & 0o7777
}

#[cfg(not(unix))]
fn modo(_: &std::fs::Metadata) -> u32 {
    0
}

struct Escaner<'a> {
    comun: &'a Comun,
    salida: &'a Sender<Salida>,
    seguir_enlaces: bool,
    parte: Vec<Entrada>,
    siguiente_id: u64,
    visitadas: HashSet<PathBuf>,
}

impl Escaner<'_> {
    fn emitir(&mut self, entrada: Entrada) -> Result<(), ErrorRed> {
        self.parte.push(entrada);
        if self.parte.len() >= ENTRADAS_POR_PARTE {
            self.enviar_parte()?;
        }
        Ok(())
    }

    fn enviar_parte(&mut self) -> Result<(), ErrorRed> {
        if self.parte.is_empty() {
            return Ok(());
        }
        let m = Manifiesto {
            entradas: std::mem::take(&mut self.parte),
        };
        self.salida
            .send(Salida::Directo(tipo::MANIFIESTO, m.codificar()))
            .map_err(|_| ErrorRed::Cerrada)
    }

    fn visitar(&mut self, ruta: &Path, rel: &Path, profundidad: u32) -> Result<(), ErrorRed> {
        if self.comun.abortando() {
            return Err(ErrorRed::Cerrada);
        }
        let rel_texto = rel.display().to_string();
        let meta = if self.seguir_enlaces {
            std::fs::metadata(ruta)
        } else {
            std::fs::symlink_metadata(ruta)
        };
        let meta = match meta {
            Ok(m) => m,
            Err(e) => {
                self.comun
                    .fallo(rel_texto, format!("no se puede leer: {e}"));
                return Ok(());
            }
        };
        let Some(ruta_protocolo) = rutas::a_protocolo(rel) else {
            self.comun
                .fallo(rel_texto, "nombre que no es Unicode válido".into());
            return Ok(());
        };
        let (mtime_s, mtime_ns) = mtime(&meta);
        let id = self.siguiente_id;
        let tipo_f = meta.file_type();
        if tipo_f.is_dir() {
            if self.seguir_enlaces {
                // Bucles de enlaces: no entrar dos veces en la misma carpeta.
                let real = std::fs::canonicalize(ruta).unwrap_or_else(|_| ruta.to_path_buf());
                if !self.visitadas.insert(real) || profundidad > 256 {
                    self.comun
                        .fallo(rel_texto, "bucle de enlaces simbólicos: se salta".into());
                    return Ok(());
                }
            }
            self.siguiente_id += 1;
            self.comun.carpetas.fetch_add(1, Ordering::Relaxed);
            self.emitir(Entrada {
                id,
                ruta: ruta_protocolo,
                tamano: 0,
                mtime_s,
                mtime_ns,
                modo: modo(&meta),
                clase: ClaseEntrada::Carpeta,
            })?;
            let mut hijos: Vec<_> = match std::fs::read_dir(ruta) {
                Ok(it) => it.filter_map(Result::ok).map(|e| e.file_name()).collect(),
                Err(e) => {
                    self.comun
                        .fallo(rel_texto, format!("no se puede listar: {e}"));
                    return Ok(());
                }
            };
            hijos.sort();
            for h in hijos {
                self.visitar(&ruta.join(&h), &rel.join(&h), profundidad + 1)?;
            }
            return Ok(());
        }
        if tipo_f.is_symlink() {
            let objetivo = match std::fs::read_link(ruta) {
                Ok(o) => o,
                Err(e) => {
                    self.comun.fallo(rel_texto, format!("enlace ilegible: {e}"));
                    return Ok(());
                }
            };
            let Some(objetivo) = rutas::bytes_de(objetivo.as_os_str()) else {
                self.comun
                    .fallo(rel_texto, "enlace a un nombre no Unicode".into());
                return Ok(());
            };
            self.siguiente_id += 1;
            return self.emitir(Entrada {
                id,
                ruta: ruta_protocolo,
                tamano: 0,
                mtime_s,
                mtime_ns,
                modo: 0,
                clase: ClaseEntrada::Enlace { objetivo },
            });
        }
        if !tipo_f.is_file() {
            self.comun.fallo(
                rel_texto,
                "entrada especial (tubería, socket o dispositivo): se salta".into(),
            );
            return Ok(());
        }
        // Fichero: hash antes de anunciarlo (deduplicación en el destino).
        let mut tamano = meta.len();
        let huella = if tamano < UMBRAL_PEQUENO {
            match std::fs::read(ruta) {
                Ok(datos) => {
                    tamano = datos.len() as u64;
                    let h = copyza_hash::hash_bytes(copyza_hash::Algoritmo::Blake3, &datos);
                    let n = datos.len();
                    if self.comun.cache_bytes.load(Ordering::Relaxed) + n <= CACHE_PEQUENOS
                        && let Ok(mut c) = self.comun.cache.lock()
                    {
                        self.comun.cache_bytes.fetch_add(n, Ordering::Relaxed);
                        c.insert(id, datos);
                    }
                    h
                }
                Err(e) => {
                    self.comun
                        .fallo(rel_texto, format!("no se puede leer: {e}"));
                    return Ok(());
                }
            }
        } else {
            match copyza_hash::hash_fichero(copyza_hash::Algoritmo::Blake3, ruta) {
                Ok((h, n)) => {
                    tamano = n;
                    h
                }
                Err(e) => {
                    self.comun
                        .fallo(rel_texto, format!("no se puede leer: {e}"));
                    return Ok(());
                }
            }
        };
        let mut h = [0u8; LONGITUD_HUELLA];
        if huella.como_bytes().len() == LONGITUD_HUELLA {
            h.copy_from_slice(huella.como_bytes());
        }
        if let Ok(mut t) = self.comun.tabla.lock() {
            t.insert(
                id,
                Local {
                    ruta: ruta.to_path_buf(),
                    rel: rel_texto,
                    tamano,
                    ya_comprimido: compresion::extension_comprimida(ruta),
                    intentos: 1,
                },
            );
        }
        Progreso::sumar(&self.comun.progreso.ficheros_total, 1);
        Progreso::sumar(&self.comun.progreso.bytes_total, tamano);
        self.siguiente_id += 1;
        self.emitir(Entrada {
            id,
            ruta: ruta_protocolo,
            tamano,
            mtime_s,
            mtime_ns,
            modo: modo(&meta),
            clase: ClaseEntrada::Fichero { huella: h },
        })
    }
}

fn nombre_de_origen(origen: &Path) -> PathBuf {
    match origen.file_name() {
        Some(n) => PathBuf::from(n),
        None => std::fs::canonicalize(origen)
            .ok()
            .and_then(|c| c.file_name().map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("raiz")),
    }
}

fn escanear(config: &ConfigEmisor, comun: &Comun, salida: &Sender<Salida>) -> Result<(), ErrorRed> {
    let mut e = Escaner {
        comun,
        salida,
        seguir_enlaces: config.opciones.seguir_enlaces,
        parte: Vec::new(),
        siguiente_id: 0,
        visitadas: HashSet::new(),
    };
    for origen in &config.origenes {
        let rel = nombre_de_origen(origen);
        e.visitar(origen, &rel, 0)?;
    }
    e.enviar_parte()?;
    comun.progreso.total_definitivo.store(1, Ordering::Relaxed);
    salida
        .send(Salida::Directo(tipo::FIN_MANIFIESTO, Vec::new()))
        .map_err(|_| ErrorRed::Cerrada)
}

// --- Productor ---

enum Paso {
    Compresores(Sender<Unidad>),
    Directo,
}

struct Paquete {
    piezas: Vec<Pieza>,
    datos: Vec<u8>,
    comprimir: bool,
}

impl Paquete {
    fn nuevo(comprimir: bool) -> Self {
        Self {
            piezas: Vec::new(),
            datos: Vec::new(),
            comprimir,
        }
    }
}

struct Productor<'a> {
    paso: Paso,
    /// Un canal por flujo: el 0 es el de control.
    salidas: Vec<Sender<Salida>>,
    comun: &'a Comun,
    /// Siguiente número de secuencia de cada flujo.
    seqs: Vec<u64>,
    /// Siguiente flujo para un paquete de pequeños.
    turno: usize,
    comprimir: bool,
    /// Paquete de lo que se intenta comprimir y paquete de lo que no.
    paquetes: [Paquete; 2],
}

impl Productor<'_> {
    /// Flujo de los datos de un fichero grande (y de su abandono): siempre
    /// el mismo, porque el receptor los necesita en orden.
    fn flujo_de(&self, id: u64) -> usize {
        let datos = self.salidas.len() - 1;
        if datos == 0 {
            0
        } else {
            1 + (id % datos as u64) as usize
        }
    }

    /// Flujo del siguiente paquete de pequeños: por turno entre los
    /// activos (el optimizador puede dejar menos que los abiertos).
    fn siguiente_flujo(&mut self) -> usize {
        let datos = (self.salidas.len() - 1)
            .min(self.comun.ajuste.flujos.load(Ordering::Relaxed))
            .max(usize::from(self.salidas.len() > 1));
        if datos == 0 {
            return 0;
        }
        self.turno = (self.turno + 1) % datos;
        1 + self.turno
    }

    fn siguiente_seq(&mut self, flujo: usize) -> u64 {
        let s = self.seqs[flujo];
        self.seqs[flujo] += 1;
        s
    }

    fn enviar_unidad(
        &mut self,
        flujo: usize,
        piezas: Vec<Pieza>,
        datos: Vec<u8>,
        comprimir: bool,
    ) -> bool {
        let seq = self.siguiente_seq(flujo);
        match &self.paso {
            Paso::Compresores(tx) => tx
                .send(Unidad {
                    flujo,
                    seq,
                    piezas,
                    datos,
                    comprimir,
                })
                .is_ok(),
            Paso::Directo => {
                let n = datos.len() as u64;
                let d = codificar_datos(piezas, datos, None, self.comun);
                self.salidas[flujo]
                    .send(Salida::Ordenado(seq, tipo::DATOS, d, n))
                    .is_ok()
            }
        }
    }

    fn abandonar(&mut self, id: u64, mensaje: &str) -> bool {
        let flujo = self.flujo_de(id);
        let seq = self.siguiente_seq(flujo);
        let mut e = codec::Escritor::nuevo();
        e.var(id).texto(mensaje);
        self.salidas[flujo]
            .send(Salida::Ordenado(seq, tipo::ABANDONO, e.terminar(), 0))
            .is_ok()
    }

    fn vaciar_paquetes(&mut self) -> bool {
        for i in 0..2 {
            if !self.paquetes[i].piezas.is_empty() {
                let p = std::mem::replace(&mut self.paquetes[i], Paquete::nuevo(i == 0));
                let flujo = self.siguiente_flujo();
                if !self.enviar_unidad(flujo, p.piezas, p.datos, p.comprimir) {
                    return false;
                }
            }
        }
        true
    }

    /// Firma del fichero (delta): sus trozos, en partes, por el flujo de
    /// control.
    fn firma(&mut self, id: u64, local: &Local) -> bool {
        let trozos = match cdc::trocear_fichero(&local.ruta) {
            Ok(t) => t,
            Err(e) => return self.abandonar(id, &format!("no se puede leer el origen: {e}")),
        };
        let total: u64 = trozos.iter().map(|t| u64::from(t.longitud)).sum();
        if total != local.tamano {
            return self.abandonar(id, "el origen cambió de tamaño durante la copia");
        }
        let mut partes = trozos.chunks(TROZOS_POR_FIRMA).peekable();
        if partes.peek().is_none() {
            return self.abandonar(id, "el origen cambió de tamaño durante la copia");
        }
        while let Some(parte) = partes.next() {
            let f = Firma {
                id,
                trozos: parte.iter().map(|t| (t.longitud, t.huella)).collect(),
                ultima: partes.peek().is_none(),
            };
            if self.salidas[0]
                .send(Salida::Directo(tipo::FIRMA, f.codificar()))
                .is_err()
            {
                return false;
            }
        }
        true
    }

    /// Los rangos que pidió el receptor (delta), en unidades de hasta
    /// [`TROZO`] bytes con varias piezas del mismo fichero.
    fn rangos(&mut self, id: u64, local: &Local, rangos: &[(u64, u64)]) -> bool {
        let mut f = match File::open(&local.ruta) {
            Ok(f) => f,
            Err(e) => return self.abandonar(id, &format!("no se puede leer el origen: {e}")),
        };
        if f.metadata().map(|m| m.len()).ok() != Some(local.tamano) {
            return self.abandonar(id, "el origen cambió de tamaño durante la copia");
        }
        let flujo = self.flujo_de(id);
        let mut piezas = Vec::new();
        let mut datos: Vec<u8> = Vec::with_capacity(TROZO);
        let mut comprimir = None;
        for &(desde, longitud) in rangos {
            if self.comun.abortando() {
                return false;
            }
            let mut pos = desde;
            let fin = desde + longitud;
            if let Err(e) = f.seek(SeekFrom::Start(desde)) {
                return self.abandonar(id, &format!("no se puede leer el origen: {e}"));
            }
            while pos < fin {
                let n = (fin - pos).min((TROZO - datos.len()) as u64) as usize;
                let inicio = datos.len();
                datos.resize(inicio + n, 0);
                if let Err(e) = f.read_exact(&mut datos[inicio..]) {
                    let m = if e.kind() == std::io::ErrorKind::UnexpectedEof {
                        "el origen cambió de tamaño durante la copia".to_owned()
                    } else {
                        format!("error al leer el origen: {e}")
                    };
                    return self.abandonar(id, &m);
                }
                piezas.push(Pieza {
                    id,
                    desplazamiento: pos,
                    longitud: n as u64,
                });
                pos += n as u64;
                if datos.len() >= TROZO {
                    let c = *comprimir.get_or_insert_with(|| {
                        self.comprimir
                            && !local.ya_comprimido
                            && compresion::merece_comprimir(&datos)
                    });
                    let d = std::mem::replace(&mut datos, Vec::with_capacity(TROZO));
                    if !self.enviar_unidad(flujo, std::mem::take(&mut piezas), d, c) {
                        return false;
                    }
                }
            }
        }
        if !piezas.is_empty() {
            let c = *comprimir.get_or_insert_with(|| {
                self.comprimir && !local.ya_comprimido && compresion::merece_comprimir(&datos)
            });
            return self.enviar_unidad(flujo, piezas, datos, c);
        }
        true
    }

    fn pequeno(&mut self, id: u64, local: &Local) -> bool {
        let datos = match self.comun.quitar_cache(id) {
            Some(d) => d,
            None => match std::fs::read(&local.ruta) {
                Ok(d) => d,
                Err(e) => return self.abandonar(id, &format!("no se puede leer el origen: {e}")),
            },
        };
        if datos.len() as u64 != local.tamano {
            return self.abandonar(id, "el origen cambió de tamaño durante la copia");
        }
        let i = usize::from(!self.comprimir || local.ya_comprimido);
        let p = &mut self.paquetes[i];
        p.piezas.push(Pieza {
            id,
            desplazamiento: 0,
            longitud: datos.len() as u64,
        });
        p.datos.extend_from_slice(&datos);
        let maximo = self
            .comun
            .ajuste
            .paquete
            .load(Ordering::Relaxed)
            .clamp(1, PAQUETE_MAXIMO);
        if p.datos.len() >= maximo || p.piezas.len() >= PIEZAS_POR_PAQUETE {
            let p = std::mem::replace(&mut self.paquetes[i], Paquete::nuevo(i == 0));
            let flujo = self.siguiente_flujo();
            return self.enviar_unidad(flujo, p.piezas, p.datos, p.comprimir);
        }
        true
    }

    fn grande(&mut self, id: u64, local: &Local, desde: u64) -> bool {
        let mut f = match File::open(&local.ruta) {
            Ok(f) => f,
            Err(e) => return self.abandonar(id, &format!("no se puede leer el origen: {e}")),
        };
        if desde > 0
            && let Err(e) = f.seek(SeekFrom::Start(desde))
        {
            return self.abandonar(id, &format!("no se puede leer el origen: {e}"));
        }
        let mut pos = desde;
        let mut comprimir = self.comprimir && !local.ya_comprimido;
        let mut trozos: u64 = 0;
        let flujo = self.flujo_de(id);
        loop {
            if self.comun.abortando() {
                return false;
            }
            let n = (local.tamano - pos).min(TROZO as u64) as usize;
            let mut buf = vec![0u8; n];
            if let Err(e) = f.read_exact(&mut buf) {
                let m = if e.kind() == std::io::ErrorKind::UnexpectedEof {
                    "el origen cambió de tamaño durante la copia".to_owned()
                } else {
                    format!("error al leer el origen: {e}")
                };
                return self.abandonar(id, &m);
            }
            // Muestra al principio y cada `REMUESTREO` trozos.
            if self.comprimir
                && !local.ya_comprimido
                && trozos.is_multiple_of(compresion::REMUESTREO)
            {
                comprimir = compresion::merece_comprimir(&buf);
            }
            trozos += 1;
            let pieza = Pieza {
                id,
                desplazamiento: pos,
                longitud: n as u64,
            };
            if !self.enviar_unidad(flujo, vec![pieza], buf, comprimir) {
                return false;
            }
            pos += n as u64;
            if pos >= local.tamano {
                return true;
            }
        }
    }
}

fn producir(
    trabajos: &Receiver<Trabajo>,
    paso: Paso,
    salidas: Vec<Sender<Salida>>,
    comprimir: bool,
    comun: &Comun,
) {
    let mut p = Productor {
        paso,
        seqs: vec![0; salidas.len()],
        salidas,
        comun,
        turno: 0,
        comprimir,
        paquetes: [Paquete::nuevo(true), Paquete::nuevo(false)],
    };
    loop {
        if comun.abortando() {
            return;
        }
        let t = match trabajos.try_recv() {
            Ok(t) => t,
            Err(TryRecvError::Empty) => {
                // Nada más a la vista: lo empaquetado sale ya.
                if !p.vaciar_paquetes() {
                    return;
                }
                match trabajos.recv() {
                    Ok(t) => t,
                    Err(_) => return,
                }
            }
            Err(TryRecvError::Disconnected) => break,
        };
        let Some(local) = comun.local(t.id) else {
            continue;
        };
        let seguir = match t.clase {
            Clase::Datos { desde: 0 } if local.tamano < UMBRAL_PEQUENO => p.pequeno(t.id, &local),
            Clase::Datos { desde } => p.grande(t.id, &local, desde),
            Clase::Firma => p.firma(t.id, &local),
            Clase::Rangos(r) => p.rangos(t.id, &local, &r),
        };
        if !seguir {
            return;
        }
    }
    p.vaciar_paquetes();
}

fn codificar_datos(
    piezas: Vec<Pieza>,
    datos: Vec<u8>,
    compresor: Option<&mut Compresor>,
    comun: &Comun,
) -> Vec<u8> {
    let longitud_original = datos.len() as u64;
    let (compresion, cuerpo) = match compresor.and_then(|c| c.comprimir(&datos)) {
        Some(z) => (Compresion::Zstd, z),
        None => (Compresion::Ninguna, datos),
    };
    comun
        .bytes_datos
        .fetch_add(longitud_original, Ordering::Relaxed);
    comun
        .bytes_datos_en_red
        .fetch_add(cuerpo.len() as u64, Ordering::Relaxed);
    Progreso::sumar(&comun.progreso.bytes_datos, longitud_original);
    Datos {
        piezas,
        compresion,
        longitud_original,
        cuerpo,
    }
    .codificar()
}

fn comprimir_unidades(
    nivel: i32,
    rx: &Receiver<Unidad>,
    salidas: &[Sender<Salida>],
    comun: &Comun,
) {
    let mut actual = nivel;
    let mut compresor = Compresor::nuevo(nivel).ok();
    while let Ok(u) = rx.recv() {
        if comun.abortando() {
            return;
        }
        // El optimizador cambió el nivel: compresor nuevo (el contexto de
        // zstd no se puede cambiar de nivel a medias de nada, pero entre
        // unidades sí; recrearlo es lo más simple y cuesta microsegundos).
        let pedido = comun.ajuste.nivel.load(Ordering::Relaxed);
        if pedido != actual {
            actual = pedido;
            compresor = Compresor::nuevo(pedido).ok();
        }
        let c = if u.comprimir && u.datos.len() >= 64 {
            compresor.as_mut()
        } else {
            None
        };
        let n = u.datos.len() as u64;
        let d = codificar_datos(u.piezas, u.datos, c, comun);
        let Some(salida) = salidas.get(u.flujo) else {
            return;
        };
        if salida
            .send(Salida::Ordenado(u.seq, tipo::DATOS, d, n))
            .is_err()
        {
            return;
        }
    }
}
