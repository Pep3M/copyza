// SPDX-License-Identifier: GPL-3.0-or-later

//! `copyza verify`: compara un objetivo con otra carpeta (hash de los dos
//! lados) o con un manifiesto, leyendo sin caché. No escribe nada ni crea
//! diario. Usa los mismos eventos que una copia; cada fichero distinto o
//! ausente es un error `verificacion_fallida` o `no_existe`.

use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use copyza_hash::{Algoritmo, Huella};
use copyza_io::{ClaseError, PoolDeBuffers, TipoEntrada};
use crossbeam_channel::{Receiver, Sender, bounded};

use crate::contexto::{Contexto, Emisor, lanzar as lanzar_hilo, sumar};
use crate::coordinador::{Muestreo, Piezas, absoluta, informe, io_motor, nuevo_contexto};
use crate::lectura::huella_de;
use crate::util::{ahora_ms, bloquear, huella_desde_hex};
use crate::{
    CuerpoEvento, Destino, ErrorCopia, ErrorMotor, EstadoTarea, Etapa, Fase, IdTarea, Informe,
    Mando, Opciones, Operacion, Peticion, PeticionVerificacion, Referencia, Resultado, RutaEvento,
    Tarea, TipoError,
};

enum Item {
    /// Comparar con el fichero de la referencia.
    Par {
        referencia: PathBuf,
        objetivo: PathBuf,
    },
    /// Comparar con la huella de un manifiesto.
    Huella { objetivo: PathBuf, esperada: Huella },
}

#[cfg(unix)]
fn ruta_de_bytes(b: Vec<u8>) -> PathBuf {
    use std::os::unix::ffi::OsStringExt;
    PathBuf::from(std::ffi::OsString::from_vec(b))
}

#[cfg(not(unix))]
fn ruta_de_bytes(b: Vec<u8>) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(&b).into_owned())
}

/// Lee un manifiesto con copyza-hash.
///
/// PENDIENTE (integración con el paquete A): mientras
/// `copyza_hash::manifiesto::leer` devuelva `NoImplementado`, se usa un lector
/// mínimo del formato de `b3sum`/`sha256sum` (con el escape de `\` y `\n`).
/// Se puede borrar en cuanto A lo tenga.
fn leer_manifiesto(ruta: &Path, alg: Algoritmo) -> Result<Vec<(Vec<u8>, Huella)>, ErrorMotor> {
    let abrir = || {
        std::fs::File::open(ruta)
            .map(std::io::BufReader::new)
            .map_err(|e| {
                ErrorMotor::Io(copyza_io::ErrorIo::sistema(
                    copyza_io::Operacion::Abrir,
                    ruta,
                    e,
                ))
            })
    };
    match copyza_hash::manifiesto::leer(&mut abrir()?, alg) {
        Ok(v) => Ok(v.into_iter().map(|e| (e.ruta, e.huella)).collect()),
        Err(copyza_hash::ErrorHash::NoImplementado(_)) => leer_manifiesto_basico(abrir()?, alg),
        Err(e) => Err(ErrorMotor::PeticionInvalida(e.to_string())),
    }
}

fn leer_manifiesto_basico(
    lector: impl BufRead,
    alg: Algoritmo,
) -> Result<Vec<(Vec<u8>, Huella)>, ErrorMotor> {
    let mut v = Vec::new();
    for (i, linea) in lector.split(b'\n').enumerate() {
        let mal =
            || ErrorMotor::PeticionInvalida(format!("manifiesto, línea {}: mal formada", i + 1));
        let linea = linea.map_err(|e| ErrorMotor::PeticionInvalida(e.to_string()))?;
        let mut linea = linea.as_slice();
        if let Some(sin_cr) = linea.strip_suffix(b"\r") {
            linea = sin_cr;
        }
        if linea.is_empty() {
            continue;
        }
        let escapada = linea.first() == Some(&b'\\');
        if escapada {
            linea = &linea[1..];
        }
        let espacio = linea.iter().position(|&b| b == b' ').ok_or_else(mal)?;
        let hex = std::str::from_utf8(&linea[..espacio]).map_err(|_| mal())?;
        let resto = &linea[espacio + 1..];
        let resto = match resto.first() {
            Some(b' ' | b'*') => &resto[1..],
            _ => return Err(mal()),
        };
        let mut ruta = Vec::with_capacity(resto.len());
        let mut it = resto.iter();
        while let Some(&b) = it.next() {
            if escapada && b == b'\\' {
                match it.next() {
                    Some(b'n') => ruta.push(b'\n'),
                    Some(b'\\') => ruta.push(b'\\'),
                    _ => return Err(mal()),
                }
            } else {
                ruta.push(b);
            }
        }
        v.push((ruta, huella_desde_hex(alg, hex).ok_or_else(mal)?));
    }
    Ok(v)
}

pub(crate) fn lanzar(piezas: Piezas, p: PeticionVerificacion) -> Result<Tarea, ErrorMotor> {
    let objetivo = absoluta(&p.objetivo)?;
    if let Err(e) = piezas.sistema.estado(&objetivo) {
        return Err(if e.clase() == ClaseError::NoExiste {
            ErrorMotor::OrigenNoExiste(objetivo)
        } else {
            io_motor(e)
        });
    }
    let referencia = match &p.referencia {
        Referencia::Ruta(r) => {
            let r = absoluta(r)?;
            if let Err(e) = piezas.sistema.estado(&r) {
                return Err(if e.clase() == ClaseError::NoExiste {
                    ErrorMotor::OrigenNoExiste(r)
                } else {
                    io_motor(e)
                });
            }
            Referencia::Ruta(r)
        }
        Referencia::Manifiesto(m) => Referencia::Manifiesto(absoluta(m)?),
    };
    // Con manifiesto se lee antes de empezar: si está mal, la tarea no empieza.
    let manifiesto = match &referencia {
        Referencia::Manifiesto(m) => Some(leer_manifiesto(m, p.algoritmo)?),
        Referencia::Ruta(_) => None,
    };
    let hilos = if p.hilos == 0 { 4 } else { p.hilos };
    let opciones = Opciones {
        algoritmo: p.algoritmo,
        hilos,
        ..Opciones::default()
    };
    let origen = match &referencia {
        Referencia::Ruta(r) | Referencia::Manifiesto(r) => r.clone(),
    };
    let peticion = Peticion {
        operacion: Operacion::Verificar,
        origenes: vec![origen],
        destino: Destino::Ruta(objetivo.clone()),
        opciones,
    };
    let id = IdTarea::nuevo();
    let (tx, rx) = bounded(1024);
    let emisor = Arc::new(Emisor::nuevo(tx));
    let mando = Mando::nuevo();
    let ctx = Arc::new(nuevo_contexto(
        piezas,
        id,
        peticion,
        Arc::clone(&emisor),
        &mando,
        None,
        false,
        objetivo.clone(),
    ));
    let hilo = std::thread::Builder::new()
        .name("copyza-verificar".to_owned())
        .spawn(move || {
            coordinar(
                ctx,
                emisor,
                referencia,
                objetivo,
                manifiesto,
                hilos as usize,
            )
        })
        .map_err(|e| ErrorMotor::Interno(format!("no se pudo lanzar la verificación: {e}")))?;
    Ok(Tarea {
        id,
        eventos: rx,
        mando,
        hilo,
    })
}

fn listar(ctx: &Contexto, referencia: &Path, objetivo: &Path, tx: &Sender<Item>) {
    let mut pila = vec![(referencia.to_path_buf(), objetivo.to_path_buf())];
    let (mut ficheros, mut carpetas, mut bytes) = (0u64, 0u64, 0u64);
    while let Some((r, o)) = pila.pop() {
        if ctx.cancelado() {
            return;
        }
        let estado = match ctx.sistema.estado(&r) {
            Ok(e) => e,
            Err(e) => {
                ctx.fallo(
                    ErrorCopia::desde_io(Etapa::Escaneo, r, Some(o), &e, 1),
                    None,
                );
                continue;
            }
        };
        match estado.tipo {
            TipoEntrada::Fichero => {
                ficheros += 1;
                bytes += estado.tamano;
                sumar(&ctx.c.ficheros_total, 1);
                sumar(&ctx.c.bytes_total, estado.tamano);
                if !ctx.mando.esperar_si_pausa()
                    || tx
                        .send(Item::Par {
                            referencia: r,
                            objetivo: o,
                        })
                        .is_err()
                {
                    return;
                }
            }
            TipoEntrada::Carpeta => {
                carpetas += 1;
                match ctx.sistema.listar(&r) {
                    Ok(hijos) => {
                        for h in hijos.into_iter().rev() {
                            pila.push((r.join(&h.nombre), o.join(&h.nombre)));
                        }
                    }
                    Err(e) => {
                        ctx.fallo(
                            ErrorCopia::desde_io(Etapa::Escaneo, r, Some(o), &e, 1),
                            None,
                        );
                    }
                }
            }
            // Enlaces y especiales no tienen contenido que verificar.
            _ => {}
        }
    }
    ctx.c.escaneo_terminado.store(true, Ordering::SeqCst);
    ctx.emitir(CuerpoEvento::Escaneo {
        ficheros,
        carpetas,
        bytes,
        terminado: true,
    });
}

fn trabajador(ctx: &Contexto, rx: Receiver<Item>) {
    let mut buffers = PoolDeBuffers::default();
    for item in rx.iter() {
        if ctx.cancelado() {
            continue;
        }
        let (ruta_ref, objetivo) = match &item {
            Item::Par {
                referencia,
                objetivo,
            } => (referencia.clone(), objetivo.clone()),
            Item::Huella { objetivo, .. } => (objetivo.clone(), objetivo.clone()),
        };
        *bloquear(&ctx.fichero_actual) = Some(objetivo.clone());
        let r = verificar_item(ctx, &item, &mut buffers);
        sumar(&ctx.c.ficheros_hechos, 1);
        match r {
            Ok(tamano) => {
                sumar(&ctx.c.ficheros_llevados, 1);
                sumar(&ctx.c.bytes_llevados, tamano);
            }
            Err(err) if err.tipo == TipoError::Cancelado => {}
            Err(mut err) => {
                err.ruta = RutaEvento(ruta_ref);
                ctx.fallo(*err, None);
            }
        }
    }
}

fn verificar_item(
    ctx: &Contexto,
    item: &Item,
    buffers: &mut PoolDeBuffers,
) -> Result<u64, Box<ErrorCopia>> {
    let (objetivo, referencia) = match item {
        Item::Par {
            referencia,
            objetivo,
        } => (objetivo, Some(referencia)),
        Item::Huella { objetivo, .. } => (objetivo, None),
    };
    let err_io = |e: &copyza_io::ErrorIo| {
        Box::new(ErrorCopia::desde_io(
            Etapa::Verificacion,
            objetivo.clone(),
            Some(objetivo.clone()),
            e,
            1,
        ))
    };
    let distinto = |causa: String| {
        Box::new(ErrorCopia::nuevo(
            Etapa::Verificacion,
            TipoError::VerificacionFallida,
            objetivo.clone(),
            Some(objetivo.clone()),
            causa,
            1,
        ))
    };
    let est = ctx.sistema.estado(objetivo).map_err(|e| err_io(&e))?;
    if est.tipo != TipoEntrada::Fichero {
        return Err(distinto("no es un fichero".to_owned()));
    }
    let tamano = est.tamano;
    let esperada = match item {
        Item::Huella { esperada, .. } => *esperada,
        Item::Par { .. } => {
            let r = referencia.map_or(objetivo, |r| r);
            let t_ref = ctx.sistema.estado(r).map_err(|e| err_io(&e))?.tamano;
            if t_ref != tamano {
                return Err(distinto(format!(
                    "tamaños distintos: {t_ref} bytes en la referencia y {tamano} en el objetivo"
                )));
            }
            huella_de(ctx, r, t_ref, true, false, buffers)
                .map_err(|e| err_io(&e))?
                .0
        }
    };
    let (h, _) = huella_de(ctx, objetivo, tamano, true, true, buffers).map_err(|e| err_io(&e))?;
    if h != esperada {
        return Err(distinto(format!(
            "la huella ({h}) no coincide con la esperada ({esperada})"
        )));
    }
    Ok(tamano)
}

fn coordinar(
    ctx: Arc<Contexto>,
    emisor: Arc<Emisor>,
    referencia: Referencia,
    objetivo: PathBuf,
    manifiesto: Option<Vec<(Vec<u8>, Huella)>>,
    hilos: usize,
) -> Result<Informe, ErrorMotor> {
    let inicio_ms = ahora_ms();
    let inicio = Instant::now();
    ctx.emitir(CuerpoEvento::Inicio {
        id_tarea: ctx.id.to_string(),
        operacion: Operacion::Verificar,
        origenes: ctx
            .peticion
            .origenes
            .iter()
            .cloned()
            .map(RutaEvento)
            .collect(),
        destino: RutaEvento(objetivo.clone()),
        reanudada: false,
        backend: ctx.backend.nombre().to_owned(),
        hilos: u32::try_from(hilos).unwrap_or(u32::MAX),
        diario: None,
    });
    let (tx, rx) = bounded::<Item>(4 * hilos);
    let mut hs: Vec<JoinHandle<Option<()>>> = Vec::new();
    let mut fallo_lanzar = false;
    for i in 0..hilos {
        let (c, rx) = (Arc::clone(&ctx), rx.clone());
        match lanzar_hilo(&format!("lector-{i}"), &ctx, move || trabajador(&c, rx)) {
            Ok(h) => hs.push(h),
            Err(_) => fallo_lanzar = true,
        }
    }
    drop(rx);
    {
        let c = Arc::clone(&ctx);
        let r = lanzar_hilo("lista", &ctx, move || match (referencia, manifiesto) {
            (_, Some(entradas)) => {
                let total: u64 = entradas.len() as u64;
                sumar(&c.c.ficheros_total, total);
                c.c.escaneo_terminado.store(true, Ordering::SeqCst);
                for (ruta, esperada) in entradas {
                    let objetivo = objetivo.join(ruta_de_bytes(ruta));
                    if !c.mando.esperar_si_pausa()
                        || tx.send(Item::Huella { objetivo, esperada }).is_err()
                    {
                        return;
                    }
                }
            }
            (Referencia::Ruta(r), None) => listar(&c, &r, &objetivo, &tx),
            (Referencia::Manifiesto(_), None) => {}
        });
        match r {
            Ok(h) => hs.push(h),
            Err(_) => fallo_lanzar = true,
        }
    }
    let mut muestreo = Muestreo::nuevo();
    let intervalo = Duration::from_millis(ctx.peticion.opciones.intervalo_progreso_ms.max(10));
    let mut proximo = Instant::now() + intervalo;
    let mut ultimo_estado = EstadoTarea::EnCurso;
    loop {
        let estado = ctx.mando.estado();
        if estado != ultimo_estado {
            ultimo_estado = estado;
            ctx.emitir(CuerpoEvento::Estado { estado });
        }
        if hs.iter().all(JoinHandle::is_finished) {
            break;
        }
        if Instant::now() >= proximo {
            proximo = Instant::now() + intervalo;
            emisor.emitir_progreso(CuerpoEvento::Progreso(
                muestreo.progreso(&ctx, Fase::Verificando),
            ));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    for h in hs {
        if !matches!(h.join(), Ok(Some(()))) {
            ctx.abortar();
        }
    }
    let abortado = ctx.abortado() || fallo_lanzar;
    let cancelada = ctx.cancelado() && !abortado;
    let estado = if abortado {
        EstadoTarea::Fallida
    } else if cancelada {
        EstadoTarea::Cancelada
    } else {
        EstadoTarea::Terminada
    };
    if estado != ultimo_estado {
        ctx.emitir(CuerpoEvento::Estado { estado });
    }
    let resultado = if abortado {
        Resultado::Fallida
    } else if cancelada {
        Resultado::Cancelada
    } else if ctx.c.errores.load(Ordering::Relaxed) > 0 {
        Resultado::CompletadaConErrores
    } else {
        Resultado::Completada
    };
    let inf = informe(&ctx, resultado, estado, inicio_ms, inicio.elapsed());
    ctx.mando.marcar_terminada();
    drop(ctx);
    emisor.emitir(CuerpoEvento::Fin(inf.clone()));
    if abortado {
        return Err(ErrorMotor::Interno(
            "un hilo de la verificación se detuvo de forma inesperada".to_owned(),
        ));
    }
    Ok(inf)
}
