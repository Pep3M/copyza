// SPDX-License-Identifier: GPL-3.0-or-later

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use sha2::Digest;

use crate::{Algoritmo, ErrorHash, Huella};

/// Hash incremental: se le dan los trozos en orden y al final devuelve la
/// huella. Es lo que copyza-core usa en el observador de lectura única.
///
/// No es `Clone` a propósito: cada fichero tiene el suyo.
pub struct HashEnFlujo {
    estado: Estado,
    bytes: u64,
    /// Puede repartir los trozos grandes entre los hilos de hash del proceso
    /// (ver [`HashEnFlujo::para_fichero`]).
    repartir: bool,
}

enum Estado {
    Blake3(Box<blake3::Hasher>),
    Xxh3(Box<xxhash_rust::xxh3::Xxh3>),
    Sha256(Box<sha2::Sha256>),
}

impl HashEnFlujo {
    /// Hash vacío del algoritmo dado.
    pub fn nuevo(algoritmo: Algoritmo) -> Self {
        let estado = match algoritmo {
            Algoritmo::Blake3 => Estado::Blake3(Box::default()),
            Algoritmo::Xxh3_128 => Estado::Xxh3(Box::default()),
            Algoritmo::Sha256 => Estado::Sha256(Box::default()),
        };
        Self {
            estado,
            bytes: 0,
            repartir: false,
        }
    }

    /// Como [`HashEnFlujo::nuevo`], para un fichero de `tamano` bytes: con
    /// BLAKE3 y desde [`UMBRAL_REPARTO`](crate::UMBRAL_REPARTO), cada trozo
    /// grande se reparte entre los hilos de hash del proceso si hay plaza
    /// (como mucho 2 ficheros a la vez y 4 hilos). La huella es la misma y
    /// los trozos se siguen hasheando en orden, antes de volver.
    pub fn para_fichero(algoritmo: Algoritmo, tamano: u64) -> Self {
        let mut h = Self::nuevo(algoritmo);
        h.repartir = algoritmo == Algoritmo::Blake3 && tamano >= crate::UMBRAL_REPARTO;
        h
    }

    /// Algoritmo de este hash.
    pub fn algoritmo(&self) -> Algoritmo {
        match self.estado {
            Estado::Blake3(_) => Algoritmo::Blake3,
            Estado::Xxh3(_) => Algoritmo::Xxh3_128,
            Estado::Sha256(_) => Algoritmo::Sha256,
        }
    }

    /// Añade el siguiente trozo. Los trozos tienen que llegar en orden.
    pub fn actualizar(&mut self, datos: &[u8]) {
        match &mut self.estado {
            Estado::Blake3(h) if self.repartir => crate::reparto::actualizar(h, datos),
            Estado::Blake3(h) => {
                h.update(datos);
            }
            Estado::Xxh3(h) => h.update(datos),
            Estado::Sha256(h) => h.update(datos),
        }
        self.bytes += datos.len() as u64;
    }

    /// Añade `longitud` ceros (un hueco de un fichero disperso) sin que el
    /// llamante tenga que reservar un buffer de ceros.
    pub fn actualizar_ceros(&mut self, longitud: u64) {
        static CEROS: [u8; 64 * 1024] = [0; 64 * 1024];
        let mut quedan = longitud;
        while quedan > 0 {
            let n = quedan.min(CEROS.len() as u64) as usize;
            self.actualizar(&CEROS[..n]);
            quedan -= n as u64;
        }
    }

    /// Bytes procesados hasta ahora.
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// Termina y devuelve la huella.
    pub fn finalizar(self) -> Huella {
        let (alg, bytes): (Algoritmo, Vec<u8>) = match self.estado {
            Estado::Blake3(h) => (Algoritmo::Blake3, h.finalize().as_bytes().to_vec()),
            Estado::Xxh3(h) => (Algoritmo::Xxh3_128, h.digest128().to_be_bytes().to_vec()),
            Estado::Sha256(h) => (Algoritmo::Sha256, h.finalize().to_vec()),
        };
        // La longitud la fija cada algoritmo, así que no puede fallar.
        match Huella::nueva(alg, &bytes) {
            Ok(h) => h,
            Err(e) => unreachable!("longitud de huella fija por algoritmo: {e}"),
        }
    }
}

/// Huella de un buffer en memoria.
pub fn hash_bytes(algoritmo: Algoritmo, datos: &[u8]) -> Huella {
    let mut h = HashEnFlujo::nuevo(algoritmo);
    h.actualizar(datos);
    h.finalizar()
}

/// Huella de todo lo que dé un lector, con un buffer propio de 1 MiB.
/// Devuelve también los bytes leídos.
pub fn hash_lector(
    algoritmo: Algoritmo,
    lector: &mut dyn Read,
) -> Result<(Huella, u64), ErrorHash> {
    const TAMANO_BUFFER: usize = 1024 * 1024;
    let mut buffer = vec![0u8; TAMANO_BUFFER];
    let mut hash = HashEnFlujo::nuevo(algoritmo);
    loop {
        match lector.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => hash.actualizar(&buffer[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(fuente) => return Err(ErrorHash::Io { ruta: None, fuente }),
        }
    }
    let bytes = hash.bytes();
    Ok((hash.finalizar(), bytes))
}

/// Huella de un fichero leído **con** caché del sistema. Para herramientas y
/// tests; la verificación de copias usa la lectura sin caché de copyza-io.
pub fn hash_fichero(algoritmo: Algoritmo, ruta: &Path) -> Result<(Huella, u64), ErrorHash> {
    let con_ruta = |fuente| ErrorHash::Io {
        ruta: Some(ruta.to_path_buf()),
        fuente,
    };
    let mut fichero = File::open(ruta).map_err(con_ruta)?;
    hash_lector(algoritmo, &mut fichero).map_err(|e| match e {
        ErrorHash::Io { ruta: None, fuente } => con_ruta(fuente),
        otro => otro,
    })
}
