// SPDX-License-Identifier: GPL-3.0-or-later

//! Lecturas con hash: verificación del destino, comparación de conflictos y
//! `copyza verify`. Todas pasan por `Backend::leer_lote`.

use std::path::Path;

use copyza_hash::{HashEnFlujo, Huella};
use copyza_io::{Control, ErrorIo, Hecho, IdTrabajo, Lectura, Observador, PoolDeBuffers, Via};

use crate::contexto::{Contexto, sumar};
use crate::util::nuevo_hash;

/// Observador que hashea lo que lee, cuenta los bytes verificados si se pide y
/// respeta la pausa y la cancelación en cada trozo.
struct ObsHash<'a> {
    ctx: &'a Contexto,
    hash: Option<HashEnFlujo>,
    contar_verificados: bool,
    leidos: u64,
    resultado: Option<Result<Hecho, ErrorIo>>,
}

impl ObsHash<'_> {
    fn contar(&mut self, n: u64) {
        if self.contar_verificados {
            self.leidos += n;
            sumar(&self.ctx.c.bytes_verificados, n);
        }
    }

    fn control(&self) -> Control {
        if self.ctx.mando.esperar_si_pausa_usuario() {
            Control::Seguir
        } else {
            Control::Cancelar
        }
    }
}

impl Observador for ObsHash<'_> {
    fn trozo(&mut self, _id: IdTrabajo, _desp: u64, datos: &[u8]) -> Control {
        if let Some(h) = &mut self.hash {
            h.actualizar(datos);
        }
        self.contar(datos.len() as u64);
        self.control()
    }

    fn hueco(&mut self, _id: IdTrabajo, _desp: u64, longitud: u64) -> Control {
        if let Some(h) = &mut self.hash {
            h.actualizar_ceros(longitud);
        }
        self.contar(longitud);
        self.control()
    }

    fn terminado(&mut self, _id: IdTrabajo, resultado: Result<Hecho, ErrorIo>) {
        self.resultado = Some(resultado);
    }
}

/// Lee un fichero entero y devuelve su huella y la vía usada.
pub(crate) fn huella_de(
    ctx: &Contexto,
    ruta: &Path,
    tamano: u64,
    sin_cache: bool,
    contar_verificados: bool,
    buffers: &mut PoolDeBuffers,
) -> Result<(Huella, Via), ErrorIo> {
    let lectura = Lectura {
        id: IdTrabajo(0),
        ruta: ruta.to_path_buf(),
        tamano,
        sin_cache,
    };
    let mut obs = ObsHash {
        ctx,
        hash: Some(nuevo_hash(
            ctx.peticion.opciones.algoritmo,
            tamano,
            ctx.peticion.opciones.discreto,
        )),
        contar_verificados,
        leidos: 0,
        resultado: None,
    };
    ctx.backend
        .leer_lote(std::slice::from_ref(&lectura), buffers, &mut obs);
    if contar_verificados {
        // Lectura a medias (error o cancelación): deja de estar pendiente.
        let quedan = tamano.saturating_sub(obs.leidos);
        if quedan > 0 {
            sumar(&ctx.c.verificacion_abandonada, quedan);
        }
    }
    let hecho = obs.resultado.unwrap_or(Err(ErrorIo::NoImplementado(
        "el backend no llamó a terminado",
    )))?;
    if !hecho.datos_entregados || hecho.bytes != tamano {
        return Err(ErrorIo::OrigenCambiado {
            ruta: ruta.to_path_buf(),
        });
    }
    let h = obs
        .hash
        .map(HashEnFlujo::finalizar)
        .ok_or(ErrorIo::NoImplementado("hash ausente"))?;
    Ok((h, hecho.via))
}

/// Compara dos ficheros del mismo tamaño por su huella (con caché: es una
/// comparación, no una verificación). Devuelve si son idénticos y la huella
/// del primero.
///
/// Se lee uno entero y luego el otro: `leer_lote` no permite intercalar los
/// trozos de dos ficheros, así que no se puede parar en el primer trozo
/// distinto como pide §6.1. Queda para cuando el trait lo permita.
pub(crate) fn comparar(
    ctx: &Contexto,
    a: &Path,
    b: &Path,
    tamano: u64,
    buffers: &mut PoolDeBuffers,
) -> Result<(bool, Huella), ErrorIo> {
    let (ha, _) = huella_de(ctx, a, tamano, false, false, buffers)?;
    let (hb, _) = huella_de(ctx, b, tamano, false, false, buffers)?;
    Ok((ha == hb, ha))
}
