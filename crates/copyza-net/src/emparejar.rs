// SPDX-License-Identifier: GPL-3.0-or-later

//! Emparejar dos equipos con un código que se compara a ojo (fase5 §12.3).
//!
//! Como la comparación numérica de Bluetooth: los dos equipos enseñan el
//! mismo código de 6 cifras solo si hablan entre sí sin nadie en medio; la
//! persona lo confirma en los dos y cada uno fija la huella del otro.
//!
//! ```text
//! B (el que inicia)                               A (el que espera)
//!   QUIC + TLS, ALPN copyza-emparejar/1, cualquier certificado
//!   HOLA {nombre_B, puerto_B, C = H(n_B)}  ─────▶
//!                                    ◀─────  NONCE {nombre_A, puerto_A, n_A}
//!   REVELA {n_B}                     ─────▶   (A comprueba H(n_B) = C)
//!   código = H(exportador TLS ‖ huella_A ‖ huella_B ‖ n_A ‖ n_B) mod 10⁶
//!   (cada persona compara y confirma)
//!   CONFIRMA {sí/no}                 ◀────▶   CONFIRMA {sí/no}
//!   (si los dos dicen sí, cada uno fija la huella del otro)
//! ```
//!
//! **Por qué el compromiso** (`C`): sin él, quien está en medio haciendo de
//! servidor para B podría probar claves efímeras fuera de línea hasta que el
//! código de su sesión con B coincidiera con el de su sesión con A. Con él, B
//! fija `n_B` antes de ver nada de A y A envía `n_A` antes de ver `n_B`:
//! ninguno de los dos (ni nadie en medio) puede elegir el código, y acertar
//! a ciegas es 1 entre un millón por intento. El exportador TLS ata el
//! código a esta sesión concreta y las huellas, a estas identidades.
//!
//! Antes de autenticar nada se habla con tramas de 4 KiB como mucho.

use std::net::SocketAddr;
use std::sync::Arc;

use crate::ErrorRed;
use crate::codec::{Escritor, Lector};
use crate::equipos::{Huella, Identidad};
use crate::quic::{ALPN_EMPAREJAR, ConexionQuic, Escucha, Reactor};
use crate::trama::{EscritorTramas, LectorTramas};
use crate::transporte::Flujo;

/// Tramas del emparejamiento, como mucho.
pub const MAXIMO_TRAMA: usize = 4096;

const ETIQUETA_EXPORTADOR: &[u8] = b"EXPORTER-copyza-emparejar";

mod tipo {
    pub const HOLA: u8 = 0x40;
    pub const NONCE: u8 = 0x41;
    pub const REVELA: u8 = 0x42;
    pub const CONFIRMA: u8 = 0x43;
}

/// Lo que este equipo dice de sí mismo al emparejar.
#[derive(Debug, Clone)]
pub struct Propio {
    /// Nombre para el otro equipo.
    pub nombre: String,
    /// Puerto de su agente (`copyza agent --escuchar`).
    pub puerto: u16,
}

/// El otro equipo, mientras se decide si se confirma.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Propuesta {
    /// El código que hay que comparar («123 456»).
    pub codigo: String,
    /// Nombre que dice tener el otro equipo.
    pub nombre: String,
    /// Su huella.
    pub huella: Huella,
    /// Su dirección, con el puerto de su agente.
    pub direccion: SocketAddr,
}

fn aleatorio() -> Result<[u8; 32], ErrorRed> {
    let mut v = [0u8; 32];
    crate::quic::proveedor()
        .secure_random
        .fill(&mut v)
        .map_err(|_| ErrorRed::Local("no hay números aleatorios del sistema".into()))?;
    Ok(v)
}

fn hash(partes: &[&[u8]]) -> [u8; 32] {
    let mut d = Vec::new();
    for p in partes {
        d.extend_from_slice(&(p.len() as u64).to_le_bytes());
        d.extend_from_slice(p);
    }
    let h = copyza_hash::hash_bytes(copyza_hash::Algoritmo::Blake3, &d);
    let mut v = [0u8; 32];
    let b = h.como_bytes();
    v[..b.len().min(32)].copy_from_slice(&b[..b.len().min(32)]);
    v
}

fn compromiso(n: &[u8; 32]) -> [u8; 32] {
    hash(&[b"copyza compromiso v1", n])
}

/// El código de 6 cifras de una sesión.
pub fn codigo(
    exportado: &[u8; 32],
    huella_servidor: &Huella,
    huella_cliente: &Huella,
    n_servidor: &[u8; 32],
    n_cliente: &[u8; 32],
) -> String {
    let h = hash(&[
        b"copyza emparejar v1",
        exportado,
        huella_servidor,
        huella_cliente,
        n_servidor,
        n_cliente,
    ]);
    let mut ocho = [0u8; 8];
    ocho.copy_from_slice(&h[..8]);
    let n = u64::from_le_bytes(ocho) % 1_000_000;
    format!("{:03} {:03}", n / 1000, n % 1000)
}

struct Canal {
    lector: LectorTramas,
    escritor: EscritorTramas,
}

impl Canal {
    fn abrir(f: Flujo) -> Result<Self, ErrorRed> {
        let mut escritor = EscritorTramas::nuevo(f.escritura);
        let mut lector = LectorTramas::con_maximo(f.lectura, MAXIMO_TRAMA);
        escritor.escribir_preambulo()?;
        escritor.vaciar()?;
        lector.leer_preambulo()?;
        Ok(Self { lector, escritor })
    }

    fn enviar(&mut self, t: u8, cuerpo: &[u8]) -> Result<(), ErrorRed> {
        self.escritor.escribir(t, cuerpo)?;
        self.escritor.vaciar()
    }

    fn recibir(&mut self, esperado: u8) -> Result<Vec<u8>, ErrorRed> {
        let t = self.lector.leer()?;
        if t.tipo != esperado {
            return Err(ErrorRed::Protocolo(format!(
                "emparejar: se esperaba {esperado:#04x} y llegó {:#04x}",
                t.tipo
            )));
        }
        Ok(t.cuerpo)
    }
}

fn huella_32(l: &mut Lector<'_>) -> Result<[u8; 32], ErrorRed> {
    let mut v = [0u8; 32];
    v.copy_from_slice(l.crudo(32)?);
    Ok(v)
}

fn nombre_y_puerto(l: &mut Lector<'_>) -> Result<(String, u16), ErrorRed> {
    let nombre = crate::equipos::limpiar_nombre(l.texto()?);
    let puerto = l.var_hasta(u16::MAX.into())? as u16;
    Ok((nombre, puerto))
}

fn con_puerto(mut d: SocketAddr, puerto: u16) -> SocketAddr {
    d.set_port(puerto);
    d
}

/// Confirmaciones de los dos lados: sí solo si las dos personas dijeron sí.
/// Por turnos (primero B, luego A) para que el último mensaje lo envíe A y
/// B, que lo lee, sea quien cierra: así nada queda sin entregar.
fn confirmar_ambos(c: &mut Canal, si: bool, primero: bool) -> Result<(), ErrorRed> {
    let otro = if primero {
        c.enviar(tipo::CONFIRMA, &[u8::from(si)])?;
        c.recibir(tipo::CONFIRMA)?
    } else {
        let otro = c.recibir(tipo::CONFIRMA)?;
        c.enviar(tipo::CONFIRMA, &[u8::from(si)])?;
        otro
    };
    match (si, otro.first() == Some(&1)) {
        (true, true) => Ok(()),
        (false, _) => Err(ErrorRed::Seguridad(
            "emparejamiento cancelado: el código no se confirmó aquí".into(),
        )),
        (true, false) => Err(ErrorRed::Seguridad(
            "emparejamiento cancelado: el código no se confirmó en el otro equipo".into(),
        )),
    }
}

/// Lado A: espera a que otro equipo inicie el emparejamiento por `escucha`
/// (abierta con [`crate::quic::Admision::Emparejar`] y [`ALPN_EMPAREJAR`]).
/// `confirmar` enseña el código y devuelve si la persona lo confirma.
pub fn esperar(
    escucha: &Escucha,
    identidad: &Identidad,
    propio: &Propio,
    confirmar: &mut dyn FnMut(&Propuesta) -> bool,
) -> Result<Propuesta, ErrorRed> {
    let conexion = match escucha.aceptar() {
        Some(r) => r?,
        None => return Err(ErrorRed::Cerrada),
    };
    let otro = conexion
        .huella_del_otro()
        .ok_or_else(|| ErrorRed::Seguridad("el otro equipo no presentó su identidad".into()))?;
    let mut c = Canal::abrir(conexion.aceptar()?)?;
    let hola = c.recibir(tipo::HOLA)?;
    let mut l = Lector::nuevo(&hola);
    let (nombre, puerto) = nombre_y_puerto(&mut l)?;
    let comp = huella_32(&mut l)?;
    let n_a = aleatorio()?;
    let mut e = Escritor::nuevo();
    e.texto(&propio.nombre)
        .var(propio.puerto.into())
        .crudo(&n_a);
    c.enviar(tipo::NONCE, &e.terminar())?;
    let revela = c.recibir(tipo::REVELA)?;
    let n_b = huella_32(&mut Lector::nuevo(&revela))?;
    if compromiso(&n_b) != comp {
        return Err(ErrorRed::Seguridad(
            "emparejar: el otro equipo no cumplió su compromiso (¿alguien en medio?)".into(),
        ));
    }
    let exportado = conexion.exportar(ETIQUETA_EXPORTADOR)?;
    let propuesta = Propuesta {
        codigo: codigo(&exportado, &identidad.huella(), &otro, &n_a, &n_b),
        nombre,
        huella: otro,
        direccion: con_puerto(conexion.direccion_del_otro(), puerto),
    };
    let si = confirmar(&propuesta);
    let r = confirmar_ambos(&mut c, si, false);
    drop(c);
    // A envió lo último: espera a que B, que lo lee, cierre.
    let mut conexion = conexion;
    crate::transporte::Transporte::despedirse(&mut conexion, true);
    r.map(|()| propuesta)
}

/// Lado B: inicia el emparejamiento con el equipo que espera en
/// `direccion`.
pub fn iniciar(
    reactor: &Arc<Reactor>,
    direccion: SocketAddr,
    identidad: &Identidad,
    propio: &Propio,
    confirmar: &mut dyn FnMut(&Propuesta) -> bool,
) -> Result<Propuesta, ErrorRed> {
    let mut conexion = ConexionQuic::conectar(
        reactor,
        direccion,
        identidad,
        None,
        ALPN_EMPAREJAR,
        format!("el equipo de {direccion}"),
    )?;
    let otro = conexion
        .huella_del_otro()
        .ok_or_else(|| ErrorRed::Seguridad("el otro equipo no presentó su identidad".into()))?;
    let mut c = Canal::abrir(conexion.abrir()?)?;
    let n_b = aleatorio()?;
    let mut e = Escritor::nuevo();
    e.texto(&propio.nombre)
        .var(propio.puerto.into())
        .crudo(&compromiso(&n_b));
    c.enviar(tipo::HOLA, &e.terminar())?;
    let nonce = c.recibir(tipo::NONCE)?;
    let mut l = Lector::nuevo(&nonce);
    let (nombre, puerto) = nombre_y_puerto(&mut l)?;
    let n_a = huella_32(&mut l)?;
    c.enviar(tipo::REVELA, &n_b)?;
    let exportado = conexion.exportar(ETIQUETA_EXPORTADOR)?;
    let propuesta = Propuesta {
        codigo: codigo(&exportado, &otro, &identidad.huella(), &n_a, &n_b),
        nombre,
        huella: otro,
        direccion: con_puerto(direccion, puerto),
    };
    let si = confirmar(&propuesta);
    let r = confirmar_ambos(&mut c, si, true);
    drop(c);
    crate::transporte::Transporte::despedirse(&mut conexion, false);
    r.map(|()| propuesta)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn el_codigo_depende_de_todo() {
        let base = codigo(&[1; 32], &[2; 32], &[3; 32], &[4; 32], &[5; 32]);
        assert_eq!(base.len(), 7);
        assert_eq!(&base[3..4], " ");
        let otros = [
            codigo(&[9; 32], &[2; 32], &[3; 32], &[4; 32], &[5; 32]),
            codigo(&[1; 32], &[9; 32], &[3; 32], &[4; 32], &[5; 32]),
            codigo(&[1; 32], &[2; 32], &[9; 32], &[4; 32], &[5; 32]),
            codigo(&[1; 32], &[2; 32], &[3; 32], &[9; 32], &[5; 32]),
            codigo(&[1; 32], &[2; 32], &[3; 32], &[4; 32], &[9; 32]),
        ];
        for o in otros {
            assert_ne!(o, base);
        }
    }
}
