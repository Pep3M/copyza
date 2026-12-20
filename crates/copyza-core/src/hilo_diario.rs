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

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use copyza_io::ClaseError;
use crossbeam_channel::{Receiver, RecvTimeoutError};

use crate::contexto::{Confirmacion, Contexto, punto_de_fallo};
use crate::{Diario, ErrorCopia, ErrorMotor, Etapa, Registro};

const VENTANA: Duration = Duration::from_millis(50);
const MAX_GRUPO: usize = 256;

pub(crate) fn hilo_diario(ctx: &Contexto, diario: &Diario, rx: Receiver<Confirmacion>) {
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
                Ok(c) => grupo.push(c),
                Err(RecvTimeoutError::Disconnected) => abierto = false,
                Err(RecvTimeoutError::Timeout) => {}
            }
            if !grupo.is_empty() {
                let limite = Instant::now() + VENTANA;
                while grupo.len() < MAX_GRUPO {
                    match rx.recv_deadline(limite) {
                        Ok(c) => grupo.push(c),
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
        if !confirmar_grupo(ctx, diario, grupo, &mut posteriores) {
            // Error de la tarea: se siguen recibiendo mensajes para que nadie
            // se quede bloqueado, pero ya no se anota ni se borra nada.
            for _ in rx.iter() {}
            return;
        }
    }
}

fn confirmar_grupo(
    ctx: &Contexto,
    diario: &Diario,
    mut grupo: Vec<Confirmacion>,
    posteriores: &mut Vec<Registro>,
) -> bool {
    let carpetas: BTreeSet<PathBuf> = grupo
        .iter()
        .flat_map(|c| c.sincronizar.iter().cloned())
        .filter(|p| !p.as_os_str().is_empty())
        .collect();
    for c in &carpetas {
        if let Err(e) = ctx.sistema.sincronizar_carpeta(c) {
            // Sin `fsync` de la carpeta no se puede garantizar la
            // reanudación: error de la tarea.
            ctx.error_fatal(ErrorMotor::Io(e));
            return false;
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
        let Some((clave, origen, estado)) = c.borrar_origen else {
            continue;
        };
        // INVARIANTE: el destino de este origen ya está confirmado en el
        // diario (la transacción de arriba). Solo ahora se borra el origen.
        punto_de_fallo!(ctx, AntesDeBorrarOrigen);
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
