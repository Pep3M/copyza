// SPDX-License-Identifier: GPL-3.0-or-later

//! Hilo del diario (§4.2): único escritor de los ficheros en redb. Agrupa lo
//! que llega en 50 ms o hasta 256 mensajes y, por cada grupo:
//!
//! 1. `fsync` de las carpetas de destino afectadas (una vez por carpeta), para
//!    que los renombrados sean duraderos **antes** de anotarlos;
//! 2. una transacción con durabilidad inmediata;
//! 3. solo entonces cuenta los ficheros como hechos y, al mover, borra los
//!    orígenes ya confirmados; el siguiente grupo anota `origen_borrado`.
//!
//! Así, todo lo anotado como hecho está entero en el disco, y un origen nunca
//! se borra sin que su destino esté confirmado.
//!
//! Con sincronización agrupada (`docs/diseno/fase2.md` §3.1) el paso 1 cambia:
//! en vez de `fsync` de cada carpeta, cada confirmación recibe una marca del
//! reloj de [`crate::sincronizador::EstadoSincronizacion`] y espera a que una
//! sincronización completa de su volumen **empezada después** termine (la
//! del grupo siguiente del sincronizador, casi siempre). Se confirman en orden
//! las que ya están cubiertas; si la más antigua lleva esperando
//! [`ESPERA_COBERTURA`], si su volumen no tiene sincronización completa o si
//! ya no llega nada más, el hilo sincroniza él mismo (`syncfs`, o `fsync` de
//! las carpetas donde no la hay) y confirma todo lo pendiente.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use copyza_io::{ClaseError, IdVolumen, SincronizacionVolumen};
use crossbeam_channel::{Receiver, RecvTimeoutError};

use crate::contexto::{BorrarOrigen, Confirmacion, Contexto, punto_de_fallo};
use crate::seguridad::madre;
use crate::sincronizador::volumen_de;
use crate::{ClaveRuta, Diario, ErrorCopia, ErrorMotor, Etapa, Registro, TipoError};

const VENTANA: Duration = Duration::from_millis(50);
const MAX_GRUPO: usize = 256;
/// Con sincronización agrupada: mensajes por vuelta como máximo.
const MAX_GRUPO_AGRUPADA: usize = 4096;
/// Con sincronización agrupada: cuánto espera la confirmación más antigua a
/// que la cubra el sincronizador antes de que el diario sincronice él mismo.
const ESPERA_COBERTURA: Duration = Duration::from_millis(500);
/// Con sincronización agrupada: confirmaciones pendientes de cobertura que
/// hacen que el diario sincronice él mismo.
const MAX_PENDIENTES: usize = 32_768;

pub(crate) fn hilo_diario(ctx: &Contexto, diario: &Diario, rx: Receiver<Box<Confirmacion>>) {
    if ctx.sinc.agrupada() {
        hilo_diario_agrupado(ctx, diario, &rx);
        return;
    }
    let mut posteriores: Vec<Registro> = Vec::new();
    let mut abierto = true;
    while abierto || !posteriores.is_empty() {
        let mut grupo = Vec::new();
        if abierto {
            let primero = if posteriores.is_empty() {
                rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
            } else {
                rx.recv_timeout(VENTANA)
            };
            match primero {
                Ok(c) => grupo.push(*c),
                Err(RecvTimeoutError::Disconnected) => abierto = false,
                Err(RecvTimeoutError::Timeout) => {}
            }
            if !grupo.is_empty() {
                let limite = Instant::now() + VENTANA;
                while grupo.len() < MAX_GRUPO {
                    match rx.recv_deadline(limite) {
                        Ok(c) => grupo.push(*c),
                        Err(RecvTimeoutError::Timeout) => break,
                        Err(RecvTimeoutError::Disconnected) => {
                            abierto = false;
                            break;
                        }
                    }
                }
            }
        }
        ctx.c
            .cola_diario
            .fetch_sub(grupo.len() as i64, Ordering::Relaxed);
        if grupo.is_empty() && posteriores.is_empty() {
            continue;
        }
        if !confirmar_grupo(ctx, diario, grupo, &mut posteriores, true) {
            // Error de la tarea: se siguen recibiendo mensajes para que nadie
            // se quede bloqueado, pero ya no se anota ni se borra nada.
            for _ in rx.iter() {}
            return;
        }
    }
}

/// Una confirmación esperando a que sus carpetas sean duraderas.
struct Pendiente {
    marca: u64,
    llegada: Instant,
    conf: Confirmacion,
}

fn carpetas_de(c: &Confirmacion) -> impl Iterator<Item = &PathBuf> {
    c.sincronizar.iter().filter(|p| !p.as_os_str().is_empty())
}

fn hilo_diario_agrupado(ctx: &Contexto, diario: &Diario, rx: &Receiver<Box<Confirmacion>>) {
    let mut pendientes: VecDeque<Pendiente> = VecDeque::new();
    let mut posteriores: Vec<Registro> = Vec::new();
    let mut volumenes: HashMap<PathBuf, Option<IdVolumen>> = HashMap::new();
    let mut abierto = true;
    while abierto || !pendientes.is_empty() || !posteriores.is_empty() {
        if abierto {
            let primero = if pendientes.is_empty() && posteriores.is_empty() {
                rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
            } else {
                rx.recv_timeout(VENTANA)
            };
            let antes = pendientes.len();
            let anotar = |pendientes: &mut VecDeque<Pendiente>, conf: Confirmacion| {
                pendientes.push_back(Pendiente {
                    marca: ctx.sinc.marca(),
                    llegada: Instant::now(),
                    conf,
                });
            };
            match primero {
                Ok(c) => {
                    anotar(&mut pendientes, *c);
                    let limite = Instant::now() + VENTANA;
                    loop {
                        match rx.recv_deadline(limite) {
                            Ok(c) => anotar(&mut pendientes, *c),
                            Err(RecvTimeoutError::Timeout) => break,
                            Err(RecvTimeoutError::Disconnected) => {
                                abierto = false;
                                break;
                            }
                        }
                        if pendientes.len() - antes >= MAX_GRUPO_AGRUPADA {
                            break;
                        }
                    }
                }
                Err(RecvTimeoutError::Disconnected) => abierto = false,
                Err(RecvTimeoutError::Timeout) => {}
            }
            ctx.c
                .cola_diario
                .fetch_sub((pendientes.len() - antes) as i64, Ordering::Relaxed);
        }
        // Prefijo ya cubierto (en orden: nada se anota antes que lo que
        // llegó antes).
        let mut listos = 0;
        let mut forzar = !abierto || pendientes.len() >= MAX_PENDIENTES;
        for p in &pendientes {
            match cobertura(ctx, &mut volumenes, p) {
                Cobertura::Cubierta => listos += 1,
                Cobertura::Esperar => {
                    forzar |= p.llegada.elapsed() >= ESPERA_COBERTURA;
                    break;
                }
                Cobertura::Nunca => {
                    forzar = true;
                    break;
                }
            }
        }
        if forzar && listos < pendientes.len() {
            if !sincronizar_propio(ctx, &mut volumenes, pendientes.iter().skip(listos)) {
                for _ in rx.iter() {}
                return;
            }
            listos = pendientes.len();
        }
        if listos == 0 && posteriores.is_empty() {
            continue;
        }
        let grupo: Vec<Confirmacion> = pendientes.drain(..listos).map(|p| p.conf).collect();
        if !confirmar_grupo(ctx, diario, grupo, &mut posteriores, false) {
            for _ in rx.iter() {}
            return;
        }
    }
}

enum Cobertura {
    /// Ya es duradera.
    Cubierta,
    /// La cubrirá la siguiente sincronización completa de su volumen.
    Esperar,
    /// Ninguna sincronización del sincronizador la cubrirá (volumen sin
    /// sincronización completa, o carpeta que no se puede mirar).
    Nunca,
}

fn cobertura(
    ctx: &Contexto,
    volumenes: &mut HashMap<PathBuf, Option<IdVolumen>>,
    p: &Pendiente,
) -> Cobertura {
    let mut r = Cobertura::Cubierta;
    for c in carpetas_de(&p.conf) {
        let Some(v) = volumen_de(ctx, volumenes, c) else {
            return Cobertura::Nunca;
        };
        if ctx.sinc.modo(ctx, v, c) != SincronizacionVolumen::Completa {
            return Cobertura::Nunca;
        }
        if !ctx.sinc.cubierta(v, p.marca) {
            r = Cobertura::Esperar;
        }
    }
    r
}

/// El propio hilo del diario hace duraderas las carpetas de `pendientes`:
/// una sincronización de volumen donde la hay completa; si no (o si falla),
/// `fsync` de cada carpeta y, en macOS, un `F_FULLFSYNC` por volumen.
/// `false` si no se pudo (error de la tarea).
fn sincronizar_propio<'a>(
    ctx: &Contexto,
    volumenes: &mut HashMap<PathBuf, Option<IdVolumen>>,
    pendientes: impl Iterator<Item = &'a Pendiente>,
) -> bool {
    let carpetas: BTreeSet<PathBuf> = pendientes
        .flat_map(|p| carpetas_de(&p.conf).cloned())
        .collect();
    let mut por_volumen: Vec<(Option<IdVolumen>, Vec<PathBuf>)> = Vec::new();
    for c in carpetas {
        let v = volumen_de(ctx, volumenes, &c);
        match por_volumen.iter_mut().find(|(x, _)| *x == v) {
            Some((_, l)) => l.push(c),
            None => por_volumen.push((v, vec![c])),
        }
    }
    for (v, lista) in por_volumen {
        let Some(primera) = lista.first() else {
            continue;
        };
        let modo = v.map_or(SincronizacionVolumen::No, |v| {
            ctx.sinc.modo(ctx, v, primera)
        });
        if let (SincronizacionVolumen::Completa, Some(v)) = (modo, v) {
            let inicio = ctx.sinc.marca();
            match ctx.sistema.sincronizar_volumen(primera) {
                Ok(()) => {
                    ctx.sinc.cubrir(v, inicio);
                    continue;
                }
                // Hubo renombrados que no esperaron al disco (Windows): solo
                // los hace duraderos el volumen entero.
                Err(e) if ctx.sinc.hubo_renombrados_sin_esperar() => {
                    ctx.error_fatal(ErrorMotor::Io(e));
                    return false;
                }
                // Si falla, carpeta a carpeta (y su error, si lo hay, es de
                // la tarea, como en la Fase 1).
                Err(_) => {}
            }
        }
        for c in &lista {
            if let Err(e) = ctx.sistema.sincronizar_carpeta(c) {
                ctx.error_fatal(ErrorMotor::Io(e));
                return false;
            }
        }
        if modo == SincronizacionVolumen::CacheDelDisco
            && let Err(e) = ctx.sistema.sincronizar_volumen(primera)
            && !matches!(
                e.clase(),
                ClaseError::NoImplementado | ClaseError::NoSoportado
            )
        {
            ctx.error_fatal(ErrorMotor::Io(e));
            return false;
        }
    }
    true
}

fn confirmar_grupo(
    ctx: &Contexto,
    diario: &Diario,
    mut grupo: Vec<Confirmacion>,
    posteriores: &mut Vec<Registro>,
    sincronizar_carpetas: bool,
) -> bool {
    if sincronizar_carpetas {
        let carpetas: BTreeSet<PathBuf> =
            grupo.iter().flat_map(|c| carpetas_de(c).cloned()).collect();
        for c in &carpetas {
            if let Err(e) = ctx.sistema.sincronizar_carpeta(c) {
                // Sin `fsync` de la carpeta no se puede garantizar la
                // reanudación: error de la tarea.
                ctx.error_fatal(ErrorMotor::Io(e));
                return false;
            }
        }
    }
    punto_de_fallo!(ctx, AntesDeConfirmarDiario);
    let mut registros = std::mem::take(posteriores);
    for c in &mut grupo {
        registros.append(&mut c.registros);
    }
    if let Err(e) = diario.registrar(&registros) {
        ctx.error_fatal(e);
        return false;
    }
    // Confirmado: ya cuenta como hecho.
    for c in grupo {
        ctx.aplicar_cuenta(c.cuenta);
        let Some(BorrarOrigen {
            clave,
            origen,
            destino,
            estado,
        }) = c.borrar_origen
        else {
            continue;
        };
        // INVARIANTE: el destino de este origen ya está confirmado en el
        // diario (la transacción de arriba). Solo ahora se borra el origen,
        // y solo si el destino es de verdad otro fichero.
        punto_de_fallo!(ctx, AntesDeBorrarOrigen);
        if let Err(causa) = se_puede_borrar(ctx, &clave, &origen, &destino) {
            let conf = ctx.fallo(
                ErrorCopia::nuevo(
                    Etapa::BorradoOrigen,
                    TipoError::Otro,
                    origen,
                    Some(destino),
                    format!("no se borra el origen: {causa}"),
                    1,
                ),
                None,
            );
            posteriores.extend(conf.registros);
            continue;
        }
        match ctx.sistema.borrar_fichero(&origen) {
            Ok(()) => {}
            Err(e) if e.clase() == ClaseError::NoExiste => {}
            Err(e) => {
                // El destino está bien; solo queda el origen.
                let conf = ctx.fallo(
                    ErrorCopia::desde_io(Etapa::BorradoOrigen, origen, None, &e, 1),
                    None,
                );
                posteriores.extend(conf.registros);
                continue;
            }
        }
        punto_de_fallo!(ctx, TrasBorrarOrigen);
        posteriores.push(Registro::Fichero { clave, estado });
    }
    true
}

/// Última comprobación antes de borrar un origen al mover (§6.3): el destino
/// confirmado existe, es del mismo tipo que el origen y **no es el mismo
/// fichero** (mismo volumen e identificador: un enlace duro, o el origen visto
/// a través de un enlace en el destino), y no hay enlaces en la ruta del
/// origen. Si el origen ya no existe, no hay nada que comprobar (el borrado
/// es idempotente).
fn se_puede_borrar(
    ctx: &Contexto,
    clave: &ClaveRuta,
    origen: &Path,
    destino: &Path,
) -> Result<(), String> {
    let o = match ctx.sistema.estado(origen) {
        Ok(o) => o,
        Err(e) if e.clase() == ClaseError::NoExiste => return Ok(()),
        Err(e) => return Err(e.to_string()),
    };
    if let Some(x) = ctx.origen_con_enlace(clave, origen) {
        return Err(format!(
            "en su ruta, «{}» no es una carpeta de verdad",
            x.ruta.display()
        ));
    }
    if let Some(x) = ctx.destino_con_enlace(&madre(destino)) {
        return Err(format!(
            "en la ruta del destino, «{}» no es una carpeta de verdad",
            x.ruta.display()
        ));
    }
    let d = ctx
        .sistema
        .estado(destino)
        .map_err(|e| format!("su destino no está: {e}"))?;
    if d.tipo != o.tipo {
        return Err("su destino no es del mismo tipo".to_owned());
    }
    if o.id_fichero != 0 && o.volumen == d.volumen && o.id_fichero == d.id_fichero {
        return Err("su destino es el mismo fichero que el origen".to_owned());
    }
    Ok(())
}
