// SPDX-License-Identifier: GPL-3.0-or-later

//! Tramas: el troceado del flujo de bytes en mensajes (fase5 §4.1).
//!
//! ```text
//! preámbulo (una vez, cada lado):  89 'C' 'P' 'Z' 0D 0A 1A 0A
//! trama:  u32 LE longitud (= 1 + cuerpo) │ u8 tipo │ cuerpo │ u32 LE suma
//! ```
//!
//! La suma son los 32 bits bajos de `xxh3_64_with_seed(cuerpo, tipo)`. No
//! protege de un atacante (eso es cosa del transporte: SSH o QUIC cifran y
//! autentican) sino de errores: un byte cambiado en una tubería, una
//! longitud mal leída o un fallo del propio programa se detectan en la trama
//! en lugar de acabar en un fichero. Los datos de cada fichero llevan además
//! su BLAKE3, que se comprueba en el destino.
//!
//! El preámbulo, al estilo del de PNG, detecta que lo que hay al otro lado no
//! es Copyza (texto de un `.bashrc`, «command not found») y las tuberías que
//! cambian los saltos de línea.

use std::io::{self, BufReader, BufWriter, Read, Write};

use crate::ErrorRed;

/// Preámbulo que escribe cada lado al abrir la conexión.
pub const PREAMBULO: [u8; 8] = [0x89, b'C', b'P', b'Z', 0x0d, 0x0a, 0x1a, 0x0a];

/// Longitud máxima de una trama (tipo + cuerpo). Un paquete de datos lleva
/// como mucho [`crate::emisor::PAQUETE_MAXIMO`] bytes sin comprimir; el resto
/// es margen para la cabecera y para lo que no comprime.
pub const TRAMA_MAXIMA: usize = 16 * 1024 * 1024;

/// Una trama leída.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trama {
    /// Tipo de mensaje ([`crate::mensaje::tipo`]).
    pub tipo: u8,
    /// Cuerpo sin la cabecera ni la suma.
    pub cuerpo: Vec<u8>,
}

fn suma(tipo: u8, cuerpo: &[u8]) -> u32 {
    xxhash_rust::xxh3::xxh3_64_with_seed(cuerpo, u64::from(tipo)) as u32
}

/// Lee tramas de un flujo de bytes.
pub struct LectorTramas {
    entrada: BufReader<Box<dyn Read + Send>>,
    leidos: u64,
    maximo: usize,
}

impl std::fmt::Debug for LectorTramas {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LectorTramas")
            .field("leidos", &self.leidos)
            .finish_non_exhaustive()
    }
}

impl LectorTramas {
    /// Envuelve la mitad de lectura de un transporte.
    pub fn nuevo(entrada: Box<dyn Read + Send>) -> Self {
        Self {
            entrada: BufReader::with_capacity(256 * 1024, entrada),
            leidos: 0,
            maximo: TRAMA_MAXIMA,
        }
    }

    /// Como [`Self::nuevo`], con tramas de `maximo` bytes como mucho: antes
    /// de saber con quién se habla (emparejar), nada de reservar 16 MiB por
    /// lo que diga una cabecera.
    pub fn con_maximo(entrada: Box<dyn Read + Send>, maximo: usize) -> Self {
        Self {
            entrada: BufReader::with_capacity(8 * 1024, entrada),
            leidos: 0,
            maximo: maximo.min(TRAMA_MAXIMA),
        }
    }

    /// Lee y comprueba el preámbulo del otro lado. Si no coincide, intenta
    /// leer un poco más para enseñar en el error qué llegó.
    pub fn leer_preambulo(&mut self) -> Result<(), ErrorRed> {
        let mut p = [0u8; PREAMBULO.len()];
        let mut n = 0;
        while n < p.len() {
            match self.entrada.read(&mut p[n..]) {
                Ok(0) => break,
                Ok(k) => n += k,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e.into()),
            }
        }
        self.leidos += n as u64;
        if n == p.len() && p == PREAMBULO {
            return Ok(());
        }
        if n == 0 {
            return Err(ErrorRed::Cerrada);
        }
        // Lo que llegó, para el mensaje: hasta una línea o 120 bytes.
        let mut visto = p[..n].to_vec();
        if !visto.contains(&b'\n') {
            let mut resto = [0u8; 112];
            if let Ok(k) = self.entrada.read(&mut resto) {
                visto.extend_from_slice(&resto[..k]);
            }
        }
        let texto = String::from_utf8_lossy(&visto);
        let linea = texto.lines().next().unwrap_or_default().trim();
        Err(ErrorRed::NoEsCopyza(linea.chars().take(120).collect()))
    }

    /// Lee la siguiente trama. `Cerrada` si el otro lado cerró limpiamente
    /// entre dos tramas; `TramaDanada` si la suma no cuadra o la longitud no
    /// es posible.
    pub fn leer(&mut self) -> Result<Trama, ErrorRed> {
        let mut cabecera = [0u8; 5];
        self.entrada.read_exact(&mut cabecera)?;
        let longitud = u32::from_le_bytes([cabecera[0], cabecera[1], cabecera[2], cabecera[3]]);
        let longitud = usize::try_from(longitud).unwrap_or(usize::MAX);
        if longitud == 0 || longitud > self.maximo {
            return Err(ErrorRed::TramaDanada(format!(
                "longitud de trama imposible ({longitud} bytes)"
            )));
        }
        let tipo = cabecera[4];
        let mut cuerpo = vec![0u8; longitud - 1];
        self.entrada.read_exact(&mut cuerpo)?;
        let mut cola = [0u8; 4];
        self.entrada.read_exact(&mut cola)?;
        if u32::from_le_bytes(cola) != suma(tipo, &cuerpo) {
            return Err(ErrorRed::TramaDanada(format!(
                "la suma de comprobación no cuadra (tipo {tipo:#04x}, {longitud} bytes)"
            )));
        }
        self.leidos += 9 + cuerpo.len() as u64;
        Ok(Trama { tipo, cuerpo })
    }

    /// Bytes leídos del transporte (preámbulo, cabeceras y sumas incluidos).
    pub fn leidos(&self) -> u64 {
        self.leidos
    }
}

/// Escribe tramas en un flujo de bytes.
pub struct EscritorTramas {
    salida: BufWriter<Box<dyn Write + Send>>,
    escritos: u64,
}

impl std::fmt::Debug for EscritorTramas {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EscritorTramas")
            .field("escritos", &self.escritos)
            .finish_non_exhaustive()
    }
}

impl EscritorTramas {
    /// Envuelve la mitad de escritura de un transporte.
    pub fn nuevo(salida: Box<dyn Write + Send>) -> Self {
        Self {
            salida: BufWriter::with_capacity(256 * 1024, salida),
            escritos: 0,
        }
    }

    /// Escribe el preámbulo (y lo envía).
    pub fn escribir_preambulo(&mut self) -> Result<(), ErrorRed> {
        self.salida.write_all(&PREAMBULO)?;
        self.salida.flush()?;
        self.escritos += PREAMBULO.len() as u64;
        Ok(())
    }

    /// Escribe una trama. No la envía hasta [`EscritorTramas::vaciar`] o
    /// hasta que se llene el buffer.
    pub fn escribir(&mut self, tipo: u8, cuerpo: &[u8]) -> Result<(), ErrorRed> {
        let longitud = cuerpo.len() + 1;
        if longitud > TRAMA_MAXIMA {
            return Err(ErrorRed::Protocolo(format!(
                "mensaje demasiado grande ({longitud} bytes)"
            )));
        }
        let mut cabecera = [0u8; 5];
        cabecera[..4].copy_from_slice(&(longitud as u32).to_le_bytes());
        cabecera[4] = tipo;
        self.salida.write_all(&cabecera)?;
        self.salida.write_all(cuerpo)?;
        self.salida.write_all(&suma(tipo, cuerpo).to_le_bytes())?;
        self.escritos += 9 + cuerpo.len() as u64;
        Ok(())
    }

    /// Envía lo que haya en el buffer.
    pub fn vaciar(&mut self) -> Result<(), ErrorRed> {
        self.salida.flush()?;
        Ok(())
    }

    /// Bytes escritos en el transporte (preámbulo, cabeceras y sumas incluidos).
    pub fn escritos(&self) -> u64 {
        self.escritos
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tubo(datos: Vec<u8>) -> LectorTramas {
        LectorTramas::nuevo(Box::new(io::Cursor::new(datos)))
    }

    /// Escritor que deja los bytes en un `Vec` compartido.
    #[derive(Clone, Default)]
    struct Compartido(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
    impl Write for Compartido {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            if let Ok(mut v) = self.0.lock() {
                v.extend_from_slice(b);
            }
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn escribir(tramas: &[(u8, &[u8])]) -> Vec<u8> {
        let destino = Compartido::default();
        let mut e = EscritorTramas::nuevo(Box::new(destino.clone()));
        assert!(e.escribir_preambulo().is_ok());
        for (t, c) in tramas {
            assert!(e.escribir(*t, c).is_ok());
        }
        assert!(e.vaciar().is_ok());
        drop(e);
        destino.0.lock().map(|v| v.clone()).unwrap_or_default()
    }

    #[test]
    fn ida_y_vuelta() {
        let bytes = escribir(&[(1, b"hola"), (0x20, &[]), (7, &[0u8; 70_000])]);
        let mut l = tubo(bytes);
        assert!(l.leer_preambulo().is_ok());
        assert_eq!(
            l.leer().ok(),
            Some(Trama {
                tipo: 1,
                cuerpo: b"hola".to_vec()
            })
        );
        assert_eq!(l.leer().ok().map(|t| t.tipo), Some(0x20));
        assert_eq!(l.leer().ok().map(|t| t.cuerpo.len()), Some(70_000));
        assert!(matches!(l.leer(), Err(ErrorRed::Cerrada)));
    }

    #[test]
    fn cualquier_byte_cambiado_se_detecta() {
        let bytes = escribir(&[(3, b"un mensaje cualquiera de prueba")]);
        for i in PREAMBULO.len()..bytes.len() {
            let mut malo = bytes.clone();
            malo[i] ^= 0x01;
            let mut l = tubo(malo);
            assert!(l.leer_preambulo().is_ok());
            let r = l.leer();
            assert!(
                matches!(r, Err(ErrorRed::TramaDanada(_) | ErrorRed::Cerrada)),
                "byte {i}: {r:?}"
            );
        }
    }

    #[test]
    fn texto_en_lugar_del_preambulo() {
        let mut l = tubo(b"bash: copyza: command not found\n".to_vec());
        match l.leer_preambulo() {
            Err(ErrorRed::NoEsCopyza(t)) => assert!(t.contains("command not found"), "{t}"),
            otro => panic!("{otro:?}"),
        }
    }

    #[test]
    fn longitud_imposible() {
        let mut bytes = PREAMBULO.to_vec();
        bytes.extend_from_slice(&u32::MAX.to_le_bytes());
        bytes.push(1);
        let mut l = tubo(bytes);
        assert!(l.leer_preambulo().is_ok());
        assert!(matches!(l.leer(), Err(ErrorRed::TramaDanada(_))));
    }
}
