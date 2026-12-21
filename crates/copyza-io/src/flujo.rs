// SPDX-License-Identifier: GPL-3.0-or-later

//! Flujo de datos propio: leer cada trozo, entregarlo al observador (hash,
//! progreso, pausa) y escribirlo; y la lectura de un fichero entero para
//! verificar o comparar. `backend.rs` abre los ficheros y decide la vía; aquí
//! solo se mueven bytes (Fase 2, paquete G).
//!
//! **Doble buffer** (§3.6 de `docs/diseno/fase2.md`): desde
//! [`UMBRAL_DOBLE_BUFFER`], un hilo lector auxiliar lee el trozo i+1 mientras
//! el hilo del backend entrega el i al observador y lo escribe. El observador
//! se sigue llamando solo desde el hilo que llamó al backend, en orden de
//! desplazamiento, y antes de que el buffer vuelva a usarse. La pausa
//! (el observador bloquea en `trozo`) para también al lector en cuanto se le
//! acaban los buffers libres; al cancelar o fallar, el lector se para al
//! terminar la lectura en curso.

use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};

use crate::plataforma;
use crate::{
    BufferAlineado, Control, ErrorIo, IdTrabajo, Lectura, Observador, Operacion, PoolDeBuffers,
    Trabajo,
};

/// Desde este tamaño (8 MiB) se lee con un hilo auxiliar por delante del que
/// hashea y escribe. Por debajo, crear el hilo cuesta más de lo que se gana.
pub const UMBRAL_DOBLE_BUFFER: u64 = 8 << 20;

/// Bloque de la lectura sin caché de ficheros desde [`UMBRAL_DOBLE_BUFFER`]:
/// sin caché no hay lectura anticipada del núcleo, y cada petición espera
/// al disco. En el NVMe de desarrollo, `dd iflag=direct` lee 0,3-0,6 GB/s con
/// 1 MiB, 1 GB/s con 4 MiB y 1,7 GB/s con 8 MiB.
pub const BLOQUE_SIN_CACHE: usize = 8 << 20;

/// Buffers en circulación con el doble buffer: uno que se lee mientras el
/// otro se entrega y se escribe.
const BUFFERS_DOBLE: usize = 2;

/// Lectores adelantados a la vez en todo el proceso. Cuando ya hay varios
/// ficheros grandes en vuelo, el paralelismo entre ficheros ya solapa la
/// lectura con el hash y la escritura, y otro hilo por fichero solo añade
/// CPU y saltos de caché entre núcleos: en `video` hacia tmpfs (8 ficheros a
/// la vez) el doble buffer en todos era un 10 % más lento que sin él.
const MAX_LECTORES: usize = 4;

static LECTORES: AtomicUsize = AtomicUsize::new(0);

/// Plaza de lector adelantado; se suelta al soltar el valor.
struct PlazaLector;

impl PlazaLector {
    fn pedir() -> Option<Self> {
        let previo = LECTORES.fetch_add(1, Ordering::AcqRel);
        if previo < MAX_LECTORES {
            Some(Self)
        } else {
            LECTORES.fetch_sub(1, Ordering::AcqRel);
            None
        }
    }
}

impl Drop for PlazaLector {
    fn drop(&mut self) {
        LECTORES.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Lee en el buffer a partir de un desplazamiento, sin pasar de `resto`
/// bytes; devuelve cuántos leyó (nunca 0: eso es un error).
type Leer<'a> = dyn Fn(&mut [u8], u64, u64) -> Result<usize, ErrorIo> + Sync + 'a;

/// Entrega un trozo leído (observador y, al copiar, escritura).
type Entregar<'a> = dyn FnMut(u64, &[u8]) -> Result<(), ErrorIo> + 'a;

fn origen_cambiado(ruta: &Path) -> ErrorIo {
    ErrorIo::OrigenCambiado {
        ruta: ruta.to_path_buf(),
    }
}

/// Flujo propio: lee cada trozo, se lo da al observador y lo escribe en
/// `destino` (el temporal ya creado). Con huecos, solo lee y escribe las
/// regiones con datos y avisa de los huecos.
pub(crate) fn copiar_en_flujo(
    origen: &File,
    destino: &File,
    t: &Trabajo,
    buffers: &mut PoolDeBuffers,
    obs: &mut dyn Observador,
) -> Result<(), ErrorIo> {
    plataforma::preparar_origen(origen);
    let regiones = if t.conservar_huecos {
        plataforma::regiones_datos(origen, t.tamano)
            .map_err(|e| ErrorIo::sistema(Operacion::Leer, &t.origen, e))?
    } else {
        None
    };
    let reservar =
        |r: io::Result<()>| r.map_err(|e| ErrorIo::sistema(Operacion::Reservar, &t.destino, e));
    match &regiones {
        Some(_) => {
            // Si no se puede marcar como disperso, los huecos quedan como
            // ceros reservados: el contenido es el mismo.
            let _ = plataforma::marcar_disperso(destino);
            reservar(destino.set_len(t.tamano))?;
        }
        None => reservar(plataforma::reservar(destino, t.tamano))?,
    }
    let regiones = regiones.unwrap_or_else(|| vec![(0, t.tamano)]);
    let tramos: Vec<(u64, u64)> = regiones.iter().map(|&(i, l)| (i, i + l)).collect();
    let datos: u64 = regiones.iter().map(|&(_, l)| l).sum();

    // Lee como mucho lo que queda del tramo; 0 bytes = el origen encogió.
    let leer = |buffer: &mut [u8], desplazamiento: u64, resto: u64| -> Result<usize, ErrorIo> {
        let pedir = usize::try_from(resto).map_or(buffer.len(), |r| r.min(buffer.len()));
        let n = plataforma::leer_en(origen, &mut buffer[..pedir], desplazamiento)
            .map_err(|e| ErrorIo::sistema(Operacion::Leer, &t.origen, e))?;
        if n == 0 {
            return Err(origen_cambiado(&t.origen));
        }
        Ok(n)
    };
    // Entrega en orden: el hueco que haya antes, el trozo y la escritura.
    let mut pos = 0u64;
    let mut suave = EscrituraSuave::default();
    let mut entregar = |desplazamiento: u64, datos: &[u8]| -> Result<(), ErrorIo> {
        if desplazamiento > pos {
            avisar_hueco(obs, t.id, pos, desplazamiento - pos)?;
        }
        if obs.trozo(t.id, desplazamiento, datos) == Control::Cancelar {
            return Err(ErrorIo::Cancelado);
        }
        let antes = std::time::Instant::now();
        plataforma::escribir_en(destino, datos, desplazamiento)
            .map_err(|e| ErrorIo::sistema(Operacion::Escribir, &t.destino, e))?;
        obs.escrito(t.id, antes.elapsed());
        pos = desplazamiento + datos.len() as u64;
        if t.escritura_suave {
            suave.tras_escribir(destino, pos);
        }
        Ok(())
    };
    let plaza = (datos >= UMBRAL_DOBLE_BUFFER)
        .then(PlazaLector::pedir)
        .flatten();
    if plaza.is_some() {
        recorrer_adelantado(buffers, &tramos, &leer, &mut entregar)?;
    } else {
        let mut buffer = buffers.tomar();
        let r = recorrer_en_serie(&mut buffer, &tramos, &leer, &mut entregar);
        buffers.devolver(buffer);
        r?;
    }
    if pos < t.tamano {
        avisar_hueco(obs, t.id, pos, t.tamano - pos)?;
    }
    Ok(())
}

/// Tramo de la escritura suave ([`Trabajo::escritura_suave`]).
const TRAMO_SUAVE: u64 = 8 << 20;

/// Escritura suave: cada [`TRAMO_SUAVE`] escritos, arranca la escritura al
/// disco del tramo nuevo y espera a la del anterior. Como mucho quedan dos
/// tramos pendientes, y el ejecutor no escribe más deprisa que el disco.
/// Es solo un reparto de la escritura: un fallo se ignora (lo verá la
/// sincronización de siempre).
#[derive(Default)]
struct EscrituraSuave {
    /// Hasta dónde se arrancó la escritura.
    arrancado: u64,
    /// Tramo arrancado y aún sin esperar.
    pendiente: Option<(u64, u64)>,
}

impl EscrituraSuave {
    fn tras_escribir(&mut self, destino: &File, pos: u64) {
        if pos < self.arrancado + TRAMO_SUAVE {
            return;
        }
        let nuevo = (self.arrancado, pos - self.arrancado);
        let _ = plataforma::vaciar_rango(destino, nuevo.0, nuevo.1, false);
        if let Some((desde, longitud)) = self.pendiente.replace(nuevo) {
            let _ = plataforma::vaciar_rango(destino, desde, longitud, true);
        }
        self.arrancado = pos;
    }
}

fn avisar_hueco(
    obs: &mut dyn Observador,
    id: IdTrabajo,
    desplazamiento: u64,
    longitud: u64,
) -> Result<(), ErrorIo> {
    match obs.hueco(id, desplazamiento, longitud) {
        Control::Seguir => Ok(()),
        Control::Cancelar => Err(ErrorIo::Cancelado),
    }
}

/// Lee los tramos `[inicio, fin)` trozo a trozo con un solo buffer y entrega
/// cada uno antes de leer el siguiente.
fn recorrer_en_serie(
    buffer: &mut BufferAlineado,
    tramos: &[(u64, u64)],
    leer: &Leer<'_>,
    entregar: &mut Entregar<'_>,
) -> Result<(), ErrorIo> {
    let buffer = buffer.como_slice_mut();
    for &(inicio, fin) in tramos {
        let mut desplazamiento = inicio;
        while desplazamiento < fin {
            let n = leer(buffer, desplazamiento, fin - desplazamiento)?;
            entregar(desplazamiento, &buffer[..n])?;
            desplazamiento += n as u64;
        }
    }
    Ok(())
}

/// Lo que el lector auxiliar manda al hilo que entrega.
enum Leido {
    Trozo {
        desplazamiento: u64,
        buffer: BufferAlineado,
        n: usize,
    },
    Error(ErrorIo),
    Fin,
}

/// Como [`recorrer_en_serie`], pero con un hilo lector que va por delante
/// con [`BUFFERS_DOBLE`] buffers. `entregar` se llama en este hilo y en
/// orden; los buffers vuelven al pool al terminar.
fn recorrer_adelantado(
    buffers: &mut PoolDeBuffers,
    tramos: &[(u64, u64)],
    leer: &Leer<'_>,
    entregar: &mut Entregar<'_>,
) -> Result<(), ErrorIo> {
    // Capacidad de sobra para que nadie se bloquee al enviar: hay
    // BUFFERS_DOBLE buffers y un mensaje final.
    let (tx_llenos, rx_llenos) = sync_channel::<Leido>(BUFFERS_DOBLE + 1);
    let (tx_libres, rx_libres) = sync_channel::<BufferAlineado>(BUFFERS_DOBLE);
    for _ in 0..BUFFERS_DOBLE {
        let _ = tx_libres.send(buffers.tomar());
    }
    let parar = AtomicBool::new(false);
    // Modo discreto: el lector auxiliar lleva la prioridad de su ejecutor.
    let prioridad_baja = crate::prioridad::prioridad_bajada();
    std::thread::scope(|s| {
        let lector = std::thread::Builder::new()
            .name("copyza-lector".into())
            .spawn_scoped(s, || {
                if prioridad_baja {
                    let _ = crate::prioridad::bajar_prioridad_hilo();
                }
                leer_por_delante(tramos, leer, &rx_libres, &tx_llenos, &parar);
                drop(tx_llenos);
                rx_libres
            });
        let lector = match lector {
            Ok(h) => h,
            Err(_) => {
                // Sin hilo (límite de hilos): en serie. Los buffers que
                // tenía el lector se pierden; el pool crea otros.
                let mut buffer = buffers.tomar();
                let r = recorrer_en_serie(&mut buffer, tramos, leer, entregar);
                buffers.devolver(buffer);
                return r;
            }
        };
        let r = entregar_en_orden(&rx_llenos, &tx_libres, entregar);
        // Fallo o cancelación: el lector para tras la lectura en curso.
        parar.store(true, Ordering::Relaxed);
        drop(tx_libres);
        let rx_libres = match lector.join() {
            Ok(rx) => rx,
            Err(panico) => std::panic::resume_unwind(panico),
        };
        for b in rx_libres.try_iter() {
            buffers.devolver(b);
        }
        for m in rx_llenos.try_iter() {
            if let Leido::Trozo { buffer, .. } = m {
                buffers.devolver(buffer);
            }
        }
        r
    })
}

/// Hilo lector: toma un buffer libre, lee el trozo siguiente y lo manda.
fn leer_por_delante(
    tramos: &[(u64, u64)],
    leer: &Leer<'_>,
    libres: &Receiver<BufferAlineado>,
    llenos: &SyncSender<Leido>,
    parar: &AtomicBool,
) {
    for &(inicio, fin) in tramos {
        let mut desplazamiento = inicio;
        while desplazamiento < fin {
            let Ok(mut buffer) = libres.recv() else {
                return;
            };
            if parar.load(Ordering::Relaxed) {
                let _ = llenos.send(Leido::Trozo {
                    desplazamiento,
                    buffer,
                    n: 0,
                });
                return;
            }
            match leer(
                buffer.como_slice_mut(),
                desplazamiento,
                fin - desplazamiento,
            ) {
                Ok(n) => {
                    let _ = llenos.send(Leido::Trozo {
                        desplazamiento,
                        buffer,
                        n,
                    });
                    desplazamiento += n as u64;
                }
                Err(e) => {
                    let _ = llenos.send(Leido::Trozo {
                        desplazamiento,
                        buffer,
                        n: 0,
                    });
                    let _ = llenos.send(Leido::Error(e));
                    return;
                }
            }
        }
    }
    let _ = llenos.send(Leido::Fin);
}

/// Hilo del backend: entrega cada trozo en orden y devuelve su buffer al
/// lector.
fn entregar_en_orden(
    llenos: &Receiver<Leido>,
    libres: &SyncSender<BufferAlineado>,
    entregar: &mut Entregar<'_>,
) -> Result<(), ErrorIo> {
    loop {
        match llenos.recv() {
            Ok(Leido::Trozo {
                desplazamiento,
                buffer,
                n,
            }) => {
                let r = if n == 0 {
                    Ok(())
                } else {
                    entregar(desplazamiento, &buffer.como_slice()[..n])
                };
                // Si el lector ya terminó, el buffer se queda en el canal y
                // vuelve al pool al final.
                let _ = libres.send(buffer);
                r?;
            }
            Ok(Leido::Error(e)) => return Err(e),
            Ok(Leido::Fin) => return Ok(()),
            // El lector terminó sin `Fin`: solo pasa si se le mandó parar.
            Err(_) => return Err(ErrorIo::Cancelado),
        }
    }
}

/// `true` si los buffers del pool cumplen la alineación `alineacion`.
fn pool_sirve(buffers: &PoolDeBuffers, alineacion: usize) -> bool {
    buffers.alineacion() >= alineacion
        && buffers.alineacion().is_multiple_of(alineacion)
        && buffers.tamano() >= alineacion
        && buffers.tamano().is_multiple_of(alineacion)
}

/// Lee `l` entero desde `lectura` y entrega los trozos al observador. Sin
/// caché, con buffers, desplazamientos y longitudes alineados; el último
/// trozo se pide alineado y el sistema devuelve menos (el final del fichero).
///
/// El primer trozo se lee en este hilo (si el sistema rechaza la lectura sin
/// caché, se vuelve a abrir con caché); desde [`UMBRAL_DOBLE_BUFFER`], el
/// resto con el lector adelantado.
pub(crate) fn leer_trozos(
    l: &Lectura,
    lectura: &mut plataforma::LecturaAbierta,
    buffers: &mut PoolDeBuffers,
    obs: &mut dyn Observador,
    abrir: &dyn Fn(bool) -> Result<plataforma::LecturaAbierta, ErrorIo>,
) -> Result<(), ErrorIo> {
    if l.tamano == 0 {
        return Ok(());
    }
    // Sin caché y desde el umbral, bloques mayores; y siempre con la
    // alineación que pide la lectura.
    let alineacion = lectura.alineacion.max(1);
    let tamano = if lectura.sin_cache && l.tamano >= UMBRAL_DOBLE_BUFFER {
        BLOQUE_SIN_CACHE.max(buffers.tamano())
    } else {
        buffers.tamano()
    };
    let pool = if tamano == buffers.tamano() && pool_sirve(buffers, alineacion) {
        buffers
    } else {
        let alineacion = alineacion.max(buffers.alineacion());
        buffers.de_tamano(tamano.next_multiple_of(alineacion), alineacion)
    };
    let mut buffer = pool.tomar();
    let primero = leer_primero(l, lectura, &mut buffer, obs, abrir);
    pool.devolver(buffer);
    let desde = primero?;
    let alineacion = lectura.alineacion.max(1);
    let fichero = &lectura.fichero;
    let leer = |buffer: &mut [u8], desplazamiento: u64, resto: u64| -> Result<usize, ErrorIo> {
        let pedir = usize::try_from(resto.next_multiple_of(alineacion as u64))
            .map_or(buffer.len(), |p| p.min(buffer.len()));
        let n = plataforma::leer_en(fichero, &mut buffer[..pedir], desplazamiento)
            .map_err(|e| ErrorIo::sistema(Operacion::Leer, &l.ruta, e))?;
        if n == 0 || n as u64 > resto {
            // Encogió o creció mientras se leía.
            return Err(origen_cambiado(&l.ruta));
        }
        Ok(n)
    };
    let mut entregar = |desplazamiento: u64, datos: &[u8]| -> Result<(), ErrorIo> {
        match obs.trozo(l.id, desplazamiento, datos) {
            Control::Seguir => Ok(()),
            Control::Cancelar => Err(ErrorIo::Cancelado),
        }
    };
    let tramos = [(desde, l.tamano)];
    if desde >= l.tamano {
        Ok(())
    } else if let Some(_plaza) = (l.tamano >= UMBRAL_DOBLE_BUFFER)
        .then(PlazaLector::pedir)
        .flatten()
    {
        recorrer_adelantado(pool, &tramos, &leer, &mut entregar)
    } else {
        let mut buffer = pool.tomar();
        let r = recorrer_en_serie(&mut buffer, &tramos, &leer, &mut entregar);
        pool.devolver(buffer);
        r
    }
}

/// Primer trozo de una lectura, en este hilo. Devuelve hasta dónde llegó.
fn leer_primero(
    l: &Lectura,
    lectura: &mut plataforma::LecturaAbierta,
    buffer: &mut BufferAlineado,
    obs: &mut dyn Observador,
    abrir: &dyn Fn(bool) -> Result<plataforma::LecturaAbierta, ErrorIo>,
) -> Result<u64, ErrorIo> {
    let buffer = buffer.como_slice_mut();
    loop {
        let alineacion = lectura.alineacion.max(1) as u64;
        let pedir = usize::try_from(l.tamano.next_multiple_of(alineacion))
            .map_or(buffer.len(), |p| p.min(buffer.len()));
        let n = match plataforma::leer_en(&lectura.fichero, &mut buffer[..pedir], 0) {
            Ok(n) => n,
            // Algunos FUSE aceptan O_DIRECT al abrir y lo rechazan al leer:
            // se vuelve a abrir con caché (tras intentar expulsarla).
            Err(e) if lectura.sin_cache && plataforma::es_rechazo_sin_cache(&e) => {
                *lectura = abrir(false)?;
                plataforma::expulsar_cache(&lectura.fichero);
                continue;
            }
            Err(e) => return Err(ErrorIo::sistema(Operacion::Leer, &l.ruta, e)),
        };
        if n == 0 || n as u64 > l.tamano {
            // Encogió o creció mientras se leía.
            return Err(origen_cambiado(&l.ruta));
        }
        if obs.trozo(l.id, 0, &buffer[..n]) == Control::Cancelar {
            return Err(ErrorIo::Cancelado);
        }
        return Ok(n as u64);
    }
}
