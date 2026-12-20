// SPDX-License-Identifier: GPL-3.0-or-later

//! Hash en flujo, por lector y por fichero.

#![allow(clippy::unwrap_used)]

use std::io::{self, Read, Write};

use copyza_hash::{Algoritmo, ErrorHash, HashEnFlujo, hash_bytes, hash_fichero, hash_lector};
use proptest::prelude::*;

const TODOS: [Algoritmo; 3] = [Algoritmo::Blake3, Algoritmo::Xxh3_128, Algoritmo::Sha256];

fn algoritmo() -> impl Strategy<Value = Algoritmo> {
    prop::sample::select(TODOS.to_vec())
}

/// Contenido pseudoaleatorio reproducible.
fn contenido(longitud: usize) -> Vec<u8> {
    let mut estado: u32 = 0x9e37_79b9;
    (0..longitud)
        .map(|_| {
            estado ^= estado << 13;
            estado ^= estado >> 17;
            estado ^= estado << 5;
            estado.to_le_bytes()[0]
        })
        .collect()
}

proptest! {
    #[test]
    fn trozos_aleatorios_igual_que_todo_junto(
        alg in algoritmo(),
        datos in prop::collection::vec(any::<u8>(), 0..20_000),
        cortes in prop::collection::vec(0usize..4_096, 0..16),
    ) {
        let mut h = HashEnFlujo::nuevo(alg);
        let mut resto = datos.as_slice();
        for corte in cortes {
            let (trozo, despues) = resto.split_at(corte.min(resto.len()));
            h.actualizar(trozo);
            resto = despues;
        }
        h.actualizar(resto);
        prop_assert_eq!(h.algoritmo(), alg);
        prop_assert_eq!(h.bytes(), datos.len() as u64);
        prop_assert_eq!(h.finalizar(), hash_bytes(alg, &datos));
    }

    #[test]
    fn ceros_igual_que_buffer_de_ceros(
        alg in algoritmo(),
        prefijo in prop::collection::vec(any::<u8>(), 0..100),
        n in 0u64..300_000,
    ) {
        let mut con_ceros = HashEnFlujo::nuevo(alg);
        con_ceros.actualizar(&prefijo);
        con_ceros.actualizar_ceros(n);

        let mut con_buffer = HashEnFlujo::nuevo(alg);
        con_buffer.actualizar(&prefijo);
        con_buffer.actualizar(&vec![0; usize::try_from(n).unwrap()]);

        prop_assert_eq!(con_ceros.bytes(), con_buffer.bytes());
        prop_assert_eq!(con_ceros.finalizar(), con_buffer.finalizar());
    }
}

#[test]
fn ceros_mayores_que_el_buffer_interno() {
    // 64 KiB es el buffer estático de ceros; se cruza varias veces.
    let n = 3 * 64 * 1024 + 17;
    for alg in TODOS {
        let mut h = HashEnFlujo::nuevo(alg);
        h.actualizar_ceros(n as u64);
        assert_eq!(h.finalizar(), hash_bytes(alg, &vec![0; n]));
    }
}

#[test]
fn fichero_de_3_mib_mas_1() {
    let datos = contenido(3 * 1024 * 1024 + 1);
    let mut fichero = tempfile::NamedTempFile::new().unwrap();
    fichero.write_all(&datos).unwrap();
    fichero.flush().unwrap();

    for alg in TODOS {
        let (huella, bytes) = hash_fichero(alg, fichero.path()).unwrap();
        assert_eq!(bytes, datos.len() as u64);
        assert_eq!(huella, hash_bytes(alg, &datos));
    }
}

#[test]
fn fichero_inexistente_lleva_la_ruta() {
    let carpeta = tempfile::tempdir().unwrap();
    let ruta = carpeta.path().join("no-existe");
    let error = hash_fichero(Algoritmo::Blake3, &ruta).unwrap_err();
    match &error {
        ErrorHash::Io {
            ruta: Some(r),
            fuente,
        } => {
            assert_eq!(r, &ruta);
            assert_eq!(fuente.kind(), io::ErrorKind::NotFound);
        }
        otro => panic!("error inesperado: {otro:?}"),
    }
    assert!(error.to_string().contains("no-existe"), "{error}");
}

/// Lector que entrega trozos pequeños e intercala `Interrupted`.
struct LectorInterrumpido<'a> {
    datos: &'a [u8],
    llamadas: usize,
}

impl Read for LectorInterrumpido<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.llamadas += 1;
        if self.llamadas.is_multiple_of(3) {
            return Err(io::Error::from(io::ErrorKind::Interrupted));
        }
        let n = buf.len().min(self.datos.len()).min(1000 + self.llamadas);
        buf[..n].copy_from_slice(&self.datos[..n]);
        self.datos = &self.datos[n..];
        Ok(n)
    }
}

#[test]
fn lector_reintenta_interrupted() {
    let datos = contenido(50_000);
    let mut lector = LectorInterrumpido {
        datos: &datos,
        llamadas: 0,
    };
    let (huella, bytes) = hash_lector(Algoritmo::Blake3, &mut lector).unwrap();
    assert_eq!(bytes, datos.len() as u64);
    assert_eq!(huella, hash_bytes(Algoritmo::Blake3, &datos));
}

struct LectorRoto;

impl Read for LectorRoto {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::other("disco roto"))
    }
}

#[test]
fn lector_con_error_sin_ruta() {
    let r = hash_lector(Algoritmo::Sha256, &mut LectorRoto);
    assert!(matches!(r, Err(ErrorHash::Io { ruta: None, .. })), "{r:?}");
}

#[test]
fn lector_vacio() {
    let (huella, bytes) = hash_lector(Algoritmo::Sha256, &mut io::empty()).unwrap();
    assert_eq!(bytes, 0);
    assert_eq!(huella, hash_bytes(Algoritmo::Sha256, b""));
}
