// SPDX-License-Identifier: GPL-3.0-or-later

//! Flujo de datos propio: leer cada trozo, entregarlo al observador (hash,
//! progreso, pausa) y escribirlo; y la lectura de un fichero entero para
//! verificar o comparar. `backend.rs` abre los ficheros y decide la vía; aquí
//! solo se mueven bytes (Fase 2, paquete G).

use std::fs::File;
use std::io;
use std::path::Path;

use crate::plataforma;
use crate::{
    BufferAlineado, Control, ErrorIo, IdTrabajo, Lectura, Observador, Operacion, PoolDeBuffers,
    TAMANO_BUFFER, Trabajo,
};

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
    let mut buffer = buffers.tomar();
    if buffer.is_empty() {
        buffer = BufferAlineado::nuevo(TAMANO_BUFFER, buffers.alineacion());
    }
    let r = copiar_regiones(origen, destino, t, &regiones, &mut buffer, obs);
    buffers.devolver(buffer);
    r
}

fn copiar_regiones(
    origen: &File,
    destino: &File,
    t: &Trabajo,
    regiones: &[(u64, u64)],
    buffer: &mut BufferAlineado,
    obs: &mut dyn Observador,
) -> Result<(), ErrorIo> {
    let buffer = buffer.como_slice_mut();
    let mut pos = 0u64;
    for &(inicio, longitud) in regiones {
        if inicio > pos {
            avisar_hueco(obs, t.id, pos, inicio - pos)?;
        }
        let fin = inicio + longitud;
        let mut desplazamiento = inicio;
        while desplazamiento < fin {
            let pedir =
                usize::try_from(fin - desplazamiento).map_or(buffer.len(), |r| r.min(buffer.len()));
            let n = plataforma::leer_en(origen, &mut buffer[..pedir], desplazamiento)
                .map_err(|e| ErrorIo::sistema(Operacion::Leer, &t.origen, e))?;
            if n == 0 {
                // El origen encogió.
                return Err(origen_cambiado(&t.origen));
            }
            let datos = &buffer[..n];
            if obs.trozo(t.id, desplazamiento, datos) == Control::Cancelar {
                return Err(ErrorIo::Cancelado);
            }
            plataforma::escribir_en(destino, datos, desplazamiento)
                .map_err(|e| ErrorIo::sistema(Operacion::Escribir, &t.destino, e))?;
            desplazamiento += n as u64;
        }
        pos = fin;
    }
    if pos < t.tamano {
        avisar_hueco(obs, t.id, pos, t.tamano - pos)?;
    }
    Ok(())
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

/// Un buffer del pool si cumple la alineación; si no, uno propio.
pub(crate) fn buffer_para(buffers: &mut PoolDeBuffers, alineacion: usize) -> BufferAlineado {
    let alineacion = alineacion.max(1);
    let valido = buffers.alineacion() >= alineacion
        && buffers.alineacion().is_multiple_of(alineacion)
        && buffers.tamano() >= alineacion
        && buffers.tamano().is_multiple_of(alineacion);
    if valido {
        buffers.tomar()
    } else {
        BufferAlineado::nuevo(TAMANO_BUFFER.next_multiple_of(alineacion), alineacion)
    }
}

/// Lee `l` entero desde `lectura` y entrega los trozos al observador. Sin
/// caché, con buffers, desplazamientos y longitudes alineados; el último
/// trozo se pide alineado y el sistema devuelve menos (el final del fichero).
pub(crate) fn leer_trozos(
    l: &Lectura,
    lectura: &mut plataforma::LecturaAbierta,
    buffer: &mut BufferAlineado,
    obs: &mut dyn Observador,
    abrir: &dyn Fn(bool) -> Result<plataforma::LecturaAbierta, ErrorIo>,
) -> Result<(), ErrorIo> {
    let buffer = buffer.como_slice_mut();
    let mut desplazamiento = 0u64;
    while desplazamiento < l.tamano {
        let resto = l.tamano - desplazamiento;
        let alineacion = lectura.alineacion.max(1) as u64;
        let pedir = usize::try_from(resto.next_multiple_of(alineacion))
            .map_or(buffer.len(), |p| p.min(buffer.len()));
        let n = match plataforma::leer_en(&lectura.fichero, &mut buffer[..pedir], desplazamiento) {
            Ok(n) => n,
            // Algunos FUSE aceptan O_DIRECT al abrir y lo rechazan al leer:
            // se vuelve a abrir con caché (tras intentar expulsarla).
            Err(e)
                if lectura.sin_cache
                    && desplazamiento == 0
                    && plataforma::es_rechazo_sin_cache(&e) =>
            {
                *lectura = abrir(false)?;
                plataforma::expulsar_cache(&lectura.fichero);
                continue;
            }
            Err(e) => return Err(ErrorIo::sistema(Operacion::Leer, &l.ruta, e)),
        };
        if n == 0 || n as u64 > resto {
            // Encogió o creció mientras se leía.
            return Err(origen_cambiado(&l.ruta));
        }
        if obs.trozo(l.id, desplazamiento, &buffer[..n]) == Control::Cancelar {
            return Err(ErrorIo::Cancelado);
        }
        desplazamiento += n as u64;
    }
    Ok(())
}
