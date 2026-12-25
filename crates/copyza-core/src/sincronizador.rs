// SPDX-License-Identifier: GPL-3.0-or-later

//! Sincronizador (sincronización agrupada, `docs/diseno/fase2.md` §3.1).
//!
//! ```text
//! Ejecutores ──▶ Sincronizador ──▶ Verificadores ──▶ Diario
//!  (sin fsync)    grupos de ≤ 4 096 ficheros,          (renombran)   syncfs en lugar de
//!                 ≤ 256 MiB o ≤ 250 ms; syncfs                        fsync por carpeta
//! ```
//!
//! Con [`crate::Sincronizacion::Agrupada`], los ejecutores no sincronizan los
//! temporales (salvo los de ≥ 64 MiB, que lo hacen ellos: su coste se reparte
//! entre muchos bytes) y se los pasan a este hilo, que los junta en grupos y
//! los hace duraderos de una vez con
//! [`copyza_io::SistemaFicheros::sincronizar_volumen`]. Solo entonces pasan a
//! los verificadores, que releen sin caché lo que ya está en el disco y
//! renombran.
//!
//! **Las invariantes de §3.1 de fase1 no cambian**: el nombre final solo
//! aparece por el renombrado de un temporal completo, *sincronizado* y
//! verificado; el diario solo anota `hecho` cuando el renombrado es duradero
//! (lo hace duradero una sincronización de volumen que **empezó después** de
//! que el diario recibiera la confirmación, ver [`EstadoSincronizacion`]).
//!
//! Por plataforma ([`SincronizacionVolumen`]):
//! - `Completa` (Linux, `syncfs`): una llamada por volumen y grupo.
//! - `CacheDelDisco` (macOS): `fsync` normal de cada fichero, en paralelo, y
//!   un `F_FULLFSYNC` por volumen y grupo.
//! - `FicheroEnSerie` (Windows sin ser administrador): fichero a fichero,
//!   de uno en uno (los `FlushFileBuffers` simultáneos se estorban).
//! - `No` (FUSE y red): fichero a fichero, en paralelo. Si el destino entero
//!   es así, no hay sincronizador y todo va como en la Fase 1.
//!
//! En Windows con administrador, `Completa` (`FlushFileBuffers` del
//! volumen), y los temporales que cubre se renombran sin esperar al disco
//! (sin `MOVEFILE_WRITE_THROUGH`): los hace duraderos la sincronización
//! siguiente, que el diario espera.
//!
//! Si una sincronización de volumen tarda más de 2 s (otro proceso con mucho
//! pendiente en el mismo sistema de ficheros), el grupo siguiente se
//! sincroniza fichero a fichero con un aviso `sincronizacion_lenta`. Si falla,
//! el grupo se sincroniza fichero a fichero para saber de quién es el error.
//!
//! Un corte antes de la sincronización deja temporales (se rehacen al
//! reanudar); entre el renombrado y la sincronización siguiente, nombres
//! finales sin anotar, que la reanudación compara por hash (§4.3 de fase1).
//!
//! Riesgo conocido de `syncfs`: informa de los errores de escritura diferida
//! del sistema de ficheros que nadie haya visto todavía; si otro proceso ya
//! vio uno que era nuestro, aquí no llega. La relectura sin caché de la
//! verificación (después de sincronizar) lo detecta en el flujo propio.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use copyza_io::{ClaseError, ErrorIo, IdVolumen, SincronizacionVolumen, Via};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, TrySendError, bounded};

use crate::contexto::{Contexto, Escrito, punto_de_fallo, restar, sumar};
use crate::ejecutor::{Salidas, manejar_error};
use crate::seguridad::madre;
use crate::util::bloquear;
use crate::{ErrorCopia, EstadoTarea, Etapa, TipoAviso};

/// Ficheros por grupo como máximo.
pub(crate) const MAX_FICHEROS: usize = 4096;
/// Bytes escritos (sin contar clonados) por grupo como máximo.
pub(crate) const MAX_BYTES: u64 = 256 << 20;
/// Espera máxima desde el primer fichero del grupo.
pub(crate) const MAX_ESPERA: Duration = Duration::from_millis(250);
/// A partir de este tamaño, el ejecutor hace su propio `fsync`.
pub(crate) const UMBRAL_FSYNC_PROPIO: u64 = 64 << 20;
/// A partir de este tamaño, el ejecutor arranca la escritura al disco
/// (`sync_file_range`) sin esperarla.
pub(crate) const UMBRAL_ADELANTAR: u64 = 1 << 20;
/// Una sincronización de volumen más larga que esto hace que el grupo
/// siguiente vaya fichero a fichero.
const SINCRONIZACION_LENTA: Duration = Duration::from_secs(2);
/// Hilos para sincronizar fichero a fichero.
const HILOS_POR_FICHERO: usize = 8;
/// Con `--discreto`, bytes escritos y aún sin sincronizar que puede llevar
/// de adelanto la tarea. Lo que pasa de aquí es escritura diferida que el
/// núcleo vacía a toda velocidad, freno o no: cuando otro programa empieza a
/// leer, ese atraso le quita el disco durante segundos (en el portátil de
/// desarrollo, el disco seguía escribiendo a 140-160 MB/s con la copia
/// frenada a 55-90 MB/s).
pub(crate) const ATRASO_DISCRETO: u64 = 64 << 20;

/// Estado compartido de la sincronización agrupada (en el [`Contexto`]).
///
/// Cobertura de los renombrados: un reloj lógico da una marca a cada
/// confirmación que recibe el diario y otra al **inicio** de cada
/// sincronización de volumen. Un renombrado ocurre antes de que el diario
/// reciba su confirmación, así que una sincronización completa de su volumen
/// cuya marca de inicio sea mayor que la de la confirmación lo hizo duradero.
#[derive(Default)]
pub(crate) struct EstadoSincronizacion {
    agrupada: AtomicBool,
    reloj: AtomicU64,
    /// Por volumen, marca de inicio de la última sincronización completa
    /// terminada sin error.
    cubierto: Mutex<HashMap<IdVolumen, u64>>,
    /// Por volumen, qué se puede hacer (lo dice el sistema; pasa a `No` si
    /// la sincronización de volumen resulta no estar implementada).
    modos: Mutex<HashMap<IdVolumen, SincronizacionVolumen>>,
    /// Ya se avisó de una sincronización lenta: el aviso sale una sola vez
    /// por tarea (en copias grandes con otro programa escribiendo saldría
    /// en cada grupo).
    avisada_lenta: AtomicBool,
    /// Algún renombrado no esperó al disco (Windows,
    /// [`copyza_io::SistemaFicheros::renombrar_sin_esperar`]): si después
    /// el diario no puede sincronizar su volumen, sincronizar la carpeta no
    /// basta y es un error de la tarea.
    sin_esperar: AtomicBool,
    /// Bytes escritos que esperan en el sincronizador ([`atraso`]).
    atrasados: AtomicU64,
}

impl EstadoSincronizacion {
    /// Lo decide el coordinador antes de lanzar los hilos.
    pub(crate) fn activar(&self, agrupada: bool) {
        self.agrupada.store(agrupada, Ordering::SeqCst);
    }

    /// `true` si hay sincronizador (y el diario usa la cobertura).
    pub(crate) fn agrupada(&self) -> bool {
        self.agrupada.load(Ordering::SeqCst)
    }

    /// `true` la primera vez que se llama (para avisar una sola vez de la
    /// sincronización lenta).
    pub(crate) fn primera_lenta(&self) -> bool {
        !self.avisada_lenta.swap(true, Ordering::SeqCst)
    }

    /// Apunta que un renombrado no esperó al disco.
    pub(crate) fn renombrado_sin_esperar(&self) {
        self.sin_esperar.store(true, Ordering::SeqCst);
    }

    /// `true` si algún renombrado no esperó al disco.
    pub(crate) fn hubo_renombrados_sin_esperar(&self) -> bool {
        self.sin_esperar.load(Ordering::SeqCst)
    }

    /// Marca nueva del reloj lógico.
    pub(crate) fn marca(&self) -> u64 {
        self.reloj.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Apunta una sincronización completa de `volumen` que empezó en `inicio`.
    pub(crate) fn cubrir(&self, volumen: IdVolumen, inicio: u64) {
        let mut c = bloquear(&self.cubierto);
        let v = c.entry(volumen).or_insert(0);
        *v = (*v).max(inicio);
    }

    /// `true` si una sincronización completa de `volumen` empezó después de
    /// `marca`.
    pub(crate) fn cubierta(&self, volumen: IdVolumen, marca: u64) -> bool {
        bloquear(&self.cubierto)
            .get(&volumen)
            .is_some_and(|&i| i > marca)
    }

    /// Modo de `volumen`; la primera vez se pregunta al sistema por `ruta`.
    pub(crate) fn modo(
        &self,
        ctx: &Contexto,
        volumen: IdVolumen,
        ruta: &Path,
    ) -> SincronizacionVolumen {
        *bloquear(&self.modos)
            .entry(volumen)
            .or_insert_with(|| ctx.sistema.sincronizacion_volumen(ruta))
    }

    /// Un escrito entra en el sincronizador.
    pub(crate) fn entra(&self, e: &Escrito) {
        self.atrasados.fetch_add(atraso(e), Ordering::Relaxed);
    }

    /// Un escrito sale del sincronizador (sincronizado, fallido o
    /// descartado).
    pub(crate) fn sale(&self, e: &Escrito) {
        let n = atraso(e);
        if n > 0 {
            restar(&self.atrasados, n);
        }
    }

    /// Bytes escritos y aún sin sincronizar.
    pub(crate) fn atrasados(&self) -> u64 {
        self.atrasados.load(Ordering::Relaxed)
    }

    fn degradar(&self, volumen: IdVolumen) {
        bloquear(&self.modos).insert(volumen, SincronizacionVolumen::No);
    }
}

/// Volumen de una carpeta, con caché (las carpetas de un grupo son pocas).
pub(crate) fn volumen_de(
    ctx: &Contexto,
    cache: &mut HashMap<PathBuf, Option<IdVolumen>>,
    carpeta: &Path,
) -> Option<IdVolumen> {
    if cache.len() > 65_536 {
        cache.clear();
    }
    *cache
        .entry(carpeta.to_path_buf())
        .or_insert_with(|| ctx.sistema.estado(carpeta).ok().map(|e| e.volumen))
}

/// Hilo del sincronizador: recibe de los ejecutores, forma grupos y se los
/// pasa a un segundo hilo que los sincroniza y los entrega a los
/// verificadores. Así, mientras un grupo se sincroniza, el siguiente se va
/// llenando.
pub(crate) fn sincronizador(
    ctx: &Contexto,
    rx: Receiver<Box<Escrito>>,
    tx_ver: Sender<Box<Escrito>>,
    s: Salidas,
) {
    let (tx_g, rx_g) = bounded::<Vec<Escrito>>(1);
    std::thread::scope(|ambito| {
        let tv = tx_ver.clone();
        let lanzado = std::thread::Builder::new()
            .name("copyza-sincronizador-volumen".to_owned())
            .spawn_scoped(ambito, move || {
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    sincronizar_grupos(ctx, &rx_g, &tv, &s);
                }));
                if r.is_err() {
                    // Corte simulado o fallo: antes de soltar el canal, para
                    // que el otro hilo no limpie nada.
                    ctx.abortar();
                }
                drop(rx_g);
            });
        if let Err(e) = lanzado {
            ctx.error_fatal(crate::ErrorMotor::Interno(format!(
                "no se pudo lanzar el hilo de sincronización: {e}"
            )));
        }
        recibir(ctx, &rx, &tx_g, &tx_ver);
        drop(tx_g);
    });
}

/// Con `--discreto`, el ejecutor espera aquí antes de seguir escribiendo
/// mientras la tarea lleve más de [`ATRASO_DISCRETO`] sin sincronizar (sale
/// antes si se cancela). El sincronizador cierra un grupo como mucho cada
/// [`MAX_ESPERA`], así que la espera siempre termina.
pub(crate) fn esperar_atraso(ctx: &Contexto) {
    while ctx.sinc.atrasados() > ATRASO_DISCRETO && !ctx.cancelado() {
        ctx.mando.dormir(Duration::from_millis(10));
    }
}

/// Bytes de un escrito que esperan a la sincronización del grupo: los que
/// se escribieron (no los clonados) y que el ejecutor no sincronizó.
fn atraso(e: &Escrito) -> u64 {
    if e.sincronizado {
        0
    } else {
        bytes_pendientes(e)
    }
}

/// Pasa un fichero a los verificadores.
fn pasar(ctx: &Contexto, e: Escrito, tx_ver: &Sender<Box<Escrito>>) {
    sumar(&ctx.c.bytes_sincronizados, atraso(&e));
    ctx.sinc.sale(&e);
    ctx.c.cola_sincronizacion.fetch_sub(1, Ordering::Relaxed);
    ctx.c.cola_verificacion.fetch_add(1, Ordering::Relaxed);
    if let Err(e) = tx_ver.send(Box::new(e)) {
        ctx.c.cola_verificacion.fetch_sub(1, Ordering::Relaxed);
        descartar(ctx, *e.0, false);
    }
}

/// Fichero que ya no seguirá: se borra su temporal (salvo en un corte
/// simulado, que no limpia nada) y deja de estar en vuelo.
fn descartar(ctx: &Contexto, e: Escrito, en_cola: bool) {
    if en_cola {
        ctx.sinc.sale(&e);
        ctx.c.cola_sincronizacion.fetch_sub(1, Ordering::Relaxed);
    }
    if !ctx.abortado() {
        let _ = ctx.sistema.borrar_fichero(&e.pieza.temporal);
    }
    ctx.c.en_vuelo.fetch_sub(1, Ordering::SeqCst);
}

fn bytes_pendientes(e: &Escrito) -> u64 {
    if e.via == Via::Clonado {
        0
    } else {
        e.pieza.entrada.estado.tamano
    }
}

/// Junta los ficheros en grupos. Un grupo se cierra al llegar a
/// [`MAX_FICHEROS`] o [`MAX_BYTES`] (se espera a que el hilo de sincronizar
/// esté libre), o al pasar [`MAX_ESPERA`], al cancelar, al quedarse sin
/// espacio o al cerrarse la entrada (si el hilo de sincronizar está ocupado,
/// el grupo sigue creciendo: sincronizaciones lentas, grupos más grandes).
fn recibir(
    ctx: &Contexto,
    rx: &Receiver<Box<Escrito>>,
    tx_g: &Sender<Vec<Escrito>>,
    tx_ver: &Sender<Box<Escrito>>,
) {
    let mut grupo: Vec<Escrito> = Vec::new();
    let mut bytes = 0u64;
    let mut desde: Option<Instant> = None;
    let entregar = |grupo: Vec<Escrito>| {
        if let Err(e) = tx_g.send(grupo) {
            for x in e.0 {
                descartar(ctx, x, true);
            }
        }
    };
    loop {
        let r = match desde {
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some(t) => {
                let queda = (t + MAX_ESPERA).saturating_duration_since(Instant::now());
                rx.recv_timeout(queda.clamp(Duration::from_millis(1), Duration::from_millis(20)))
            }
        };
        match r.map(|e| *e) {
            Ok(e) => {
                if e.sincronizado || ctx.cancelado() {
                    // Ya sincronizado por el ejecutor (≥ 64 MiB), o cancelando
                    // (el verificador lo descarta sin renombrar).
                    pasar(ctx, e, tx_ver);
                    continue;
                }
                bytes += bytes_pendientes(&e);
                desde.get_or_insert_with(Instant::now);
                grupo.push(e);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                if !grupo.is_empty() {
                    entregar(grupo);
                }
                return;
            }
        }
        if grupo.is_empty() {
            continue;
        }
        let lleno = grupo.len() >= MAX_FICHEROS || bytes >= MAX_BYTES;
        let vencido = desde.is_some_and(|t| t.elapsed() >= MAX_ESPERA)
            || ctx.cancelado()
            || ctx.mando.estado() == EstadoTarea::SinEspacio;
        if lleno {
            entregar(std::mem::take(&mut grupo));
        } else if vencido {
            match tx_g.try_send(std::mem::take(&mut grupo)) {
                Ok(()) => {}
                Err(TrySendError::Full(g)) => {
                    grupo = g;
                    continue;
                }
                Err(TrySendError::Disconnected(g)) => {
                    for x in g {
                        descartar(ctx, x, true);
                    }
                }
            }
        } else {
            continue;
        }
        bytes = 0;
        desde = None;
    }
}

/// Hilo que sincroniza cada grupo y lo entrega a los verificadores.
fn sincronizar_grupos(
    ctx: &Contexto,
    rx_g: &Receiver<Vec<Escrito>>,
    tx_ver: &Sender<Box<Escrito>>,
    s: &Salidas,
) {
    let mut lento = false;
    for grupo in rx_g.iter() {
        if ctx.cancelado() {
            for e in grupo {
                pasar(ctx, e, tx_ver);
            }
            continue;
        }
        punto_de_fallo!(ctx, AntesDeSincronizarGrupo);
        let (bien, mal) = sincronizar(ctx, grupo, &mut lento);
        punto_de_fallo!(ctx, TrasSincronizarGrupo);
        for e in bien {
            pasar(ctx, e, tx_ver);
        }
        for (e, io) in mal {
            ctx.sinc.sale(&e);
            ctx.c.cola_sincronizacion.fetch_sub(1, Ordering::Relaxed);
            let _ = ctx.sistema.borrar_fichero(&e.pieza.temporal);
            restar(&ctx.c.bytes_hechos, e.pieza.entrada.estado.tamano);
            if e.via != Via::Clonado {
                restar(&ctx.c.bytes_copiados, e.pieza.entrada.estado.tamano);
            }
            let p = e.pieza;
            let err = ErrorCopia::desde_io(
                Etapa::Copia,
                p.entrada.origen.clone(),
                Some(p.destino.clone()),
                &io,
                p.intentos + 1,
            );
            manejar_error(ctx, p, err, false, s);
        }
    }
}

type Resultado = (Vec<Escrito>, Vec<(Escrito, ErrorIo)>);

/// Hace duradero un grupo. Devuelve los ficheros sincronizados y los que
/// fallaron con su error.
fn sincronizar(ctx: &Contexto, grupo: Vec<Escrito>, lento: &mut bool) -> Resultado {
    // Por volumen de la carpeta del temporal (casi siempre uno solo; puede
    // haber otro montado dentro del destino).
    let mut cache = HashMap::new();
    let mut por_volumen: Vec<(Option<IdVolumen>, PathBuf, Vec<Escrito>)> = Vec::new();
    for e in grupo {
        let carpeta = madre(&e.pieza.temporal);
        let v = volumen_de(ctx, &mut cache, &carpeta);
        match por_volumen.iter_mut().find(|(x, _, _)| *x == v) {
            Some((_, _, l)) => l.push(e),
            None => por_volumen.push((v, carpeta, vec![e])),
        }
    }
    let por_fichero_ahora = std::mem::take(lento);
    let mut bien = Vec::new();
    let mut mal = Vec::new();
    for (v, carpeta, mut lista) in por_volumen {
        let modo = v.map_or(SincronizacionVolumen::No, |v| {
            ctx.sinc.modo(ctx, v, &carpeta)
        });
        let (b, m) = match (modo, v) {
            (SincronizacionVolumen::Completa, Some(v)) if !por_fichero_ahora => {
                let inicio = ctx.sinc.marca();
                let t = Instant::now();
                let r = ctx.sistema.sincronizar_volumen(&carpeta);
                let duracion = t.elapsed();
                match r {
                    Ok(()) => {
                        ctx.sinc.cubrir(v, inicio);
                        for e in &mut lista {
                            e.por_volumen = true;
                        }
                        if duracion > SINCRONIZACION_LENTA {
                            *lento = true;
                        }
                        if duracion > SINCRONIZACION_LENTA && ctx.sinc.primera_lenta() {
                            ctx.aviso_con_datos(
                                TipoAviso::SincronizacionLenta,
                                Some(carpeta.clone()),
                                format!(
                                    "Sincronizar el disco de destino tardó {:.1} s (otro programa \
                                     escribe mucho en él): el grupo siguiente se sincroniza \
                                     fichero a fichero.",
                                    duracion.as_secs_f64()
                                ),
                                Some(crate::DatosAviso {
                                    duracion_ms: Some(
                                        u64::try_from(duracion.as_millis()).unwrap_or(u64::MAX),
                                    ),
                                    ..crate::DatosAviso::default()
                                }),
                            );
                        }
                        (lista, Vec::new())
                    }
                    Err(e) => {
                        if e.clase() == ClaseError::NoImplementado {
                            ctx.sinc.degradar(v);
                        }
                        // Fichero a fichero, para saber de quién es el error.
                        por_fichero(ctx, lista, HILOS_POR_FICHERO)
                    }
                }
            }
            (SincronizacionVolumen::CacheDelDisco, Some(v)) => {
                let (b, mut m) = por_fichero(ctx, lista, HILOS_POR_FICHERO);
                if b.is_empty() {
                    (b, m)
                } else {
                    match ctx.sistema.sincronizar_volumen(&carpeta) {
                        Ok(()) => (b, m),
                        Err(e)
                            if matches!(
                                e.clase(),
                                ClaseError::NoImplementado | ClaseError::NoSoportado
                            ) =>
                        {
                            // El disco no admite vaciar su caché: lo que hay
                            // es lo mejor que se puede hacer.
                            ctx.sinc.degradar(v);
                            (b, m)
                        }
                        Err(e) => {
                            m.extend(b.into_iter().map(|x| (x, copiar_error(&e))));
                            (Vec::new(), m)
                        }
                    }
                }
            }
            // Windows sin ser administrador: de uno en uno (los
            // `FlushFileBuffers` simultáneos se estorban).
            (SincronizacionVolumen::FicheroEnSerie, _) => por_fichero(ctx, lista, 1),
            _ => por_fichero(ctx, lista, HILOS_POR_FICHERO),
        };
        bien.extend(b);
        mal.extend(m);
    }
    (bien, mal)
}

/// Copia un `ErrorIo` (no es `Clone`) para repartirlo entre varios ficheros.
fn copiar_error(e: &ErrorIo) -> ErrorIo {
    match e {
        ErrorIo::Sistema {
            operacion,
            ruta,
            fuente,
        } => ErrorIo::sistema(
            *operacion,
            ruta,
            match fuente.raw_os_error() {
                Some(c) => std::io::Error::from_raw_os_error(c),
                None => std::io::Error::new(fuente.kind(), fuente.to_string()),
            },
        ),
        otro => ErrorIo::sistema(
            copyza_io::Operacion::Sincronizar,
            Path::new(""),
            std::io::Error::other(otro.to_string()),
        ),
    }
}

/// Sincroniza cada fichero por su cuenta, con `hilos` hilos como mucho.
fn por_fichero(ctx: &Contexto, lista: Vec<Escrito>, hilos: usize) -> Resultado {
    let hilos = hilos.min(lista.len()).max(1);
    let trozo = lista.len().div_ceil(hilos);
    let resultados: Vec<Result<(), ErrorIo>> = if hilos == 1 {
        lista
            .iter()
            .map(|e| ctx.sistema.sincronizar_fichero(&e.pieza.temporal))
            .collect()
    } else {
        std::thread::scope(|ambito| {
            let tareas: Vec<_> = lista
                .chunks(trozo)
                .map(|parte| {
                    ambito.spawn(move || {
                        parte
                            .iter()
                            .map(|e| ctx.sistema.sincronizar_fichero(&e.pieza.temporal))
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            tareas
                .into_iter()
                .flat_map(|t| match t.join() {
                    Ok(v) => v,
                    Err(p) => std::panic::resume_unwind(p),
                })
                .collect()
        })
    };
    let mut bien = Vec::new();
    let mut mal = Vec::new();
    for (e, r) in lista.into_iter().zip(resultados) {
        match r {
            Ok(()) => bien.push(e),
            Err(io) => mal.push((e, io)),
        }
    }
    (bien, mal)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// El aviso de sincronización lenta se da una sola vez por tarea.
    #[test]
    fn la_sincronizacion_lenta_se_avisa_una_vez() {
        let e = EstadoSincronizacion::default();
        assert!(e.primera_lenta());
        assert!(!e.primera_lenta());
        assert!(!e.primera_lenta());
    }
}
