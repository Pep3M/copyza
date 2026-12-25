// SPDX-License-Identifier: GPL-3.0-or-later

//! Codificación binaria de los cuerpos de los mensajes (fase5 §4.2).
//!
//! A mano y sin serde: enteros en LEB128 (varint) sin signo, enteros con signo
//! en zigzag, cadenas y bytes con su longitud delante. El lector **no exige
//! llegar al final**: lo que sobra son campos que añadió una versión más nueva
//! y se ignoran. Así se amplía un mensaje sin cambiar la versión del
//! protocolo, siempre añadiendo campos al final.

use crate::ErrorRed;

/// Escribe un cuerpo de mensaje.
#[derive(Debug, Default)]
pub struct Escritor {
    datos: Vec<u8>,
}

impl Escritor {
    /// Escritor vacío.
    pub fn nuevo() -> Self {
        Self::default()
    }

    /// Escritor con capacidad reservada.
    pub fn con_capacidad(n: usize) -> Self {
        Self {
            datos: Vec::with_capacity(n),
        }
    }

    /// Un byte.
    pub fn u8(&mut self, v: u8) -> &mut Self {
        self.datos.push(v);
        self
    }

    /// Entero sin signo en LEB128.
    pub fn var(&mut self, mut v: u64) -> &mut Self {
        loop {
            let byte = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                self.datos.push(byte);
                return self;
            }
            self.datos.push(byte | 0x80);
        }
    }

    /// Entero con signo en zigzag + LEB128.
    pub fn var_signo(&mut self, v: i64) -> &mut Self {
        self.var(((v << 1) ^ (v >> 63)) as u64)
    }

    /// Bytes con su longitud delante.
    pub fn bytes(&mut self, v: &[u8]) -> &mut Self {
        self.var(v.len() as u64);
        self.datos.extend_from_slice(v);
        self
    }

    /// Cadena UTF-8 con su longitud delante.
    pub fn texto(&mut self, v: &str) -> &mut Self {
        self.bytes(v.as_bytes())
    }

    /// Bytes tal cual, sin longitud (el lector ya sabe cuántos son).
    pub fn crudo(&mut self, v: &[u8]) -> &mut Self {
        self.datos.extend_from_slice(v);
        self
    }

    /// Bytes escritos hasta ahora.
    pub fn len(&self) -> usize {
        self.datos.len()
    }

    /// `true` si no hay nada escrito.
    pub fn is_empty(&self) -> bool {
        self.datos.is_empty()
    }

    /// Cuerpo terminado.
    pub fn terminar(self) -> Vec<u8> {
        self.datos
    }
}

/// Lee un cuerpo de mensaje.
#[derive(Debug)]
pub struct Lector<'a> {
    datos: &'a [u8],
    pos: usize,
}

fn corto() -> ErrorRed {
    ErrorRed::TramaDanada("mensaje más corto de lo que dice su contenido".to_owned())
}

impl<'a> Lector<'a> {
    /// Lector sobre un cuerpo.
    pub fn nuevo(datos: &'a [u8]) -> Self {
        Self { datos, pos: 0 }
    }

    /// Un byte.
    pub fn u8(&mut self) -> Result<u8, ErrorRed> {
        let b = *self.datos.get(self.pos).ok_or_else(corto)?;
        self.pos += 1;
        Ok(b)
    }

    /// Entero sin signo en LEB128 (como mucho 10 bytes).
    pub fn var(&mut self) -> Result<u64, ErrorRed> {
        let mut v: u64 = 0;
        for i in 0..10 {
            let b = self.u8()?;
            let parte = u64::from(b & 0x7f);
            if i == 9 && parte > 1 {
                break;
            }
            v |= parte << (7 * i);
            if b & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err(ErrorRed::TramaDanada("entero demasiado largo".to_owned()))
    }

    /// Entero que tiene que caber en `usize` y no pasar de `maximo`.
    pub fn var_hasta(&mut self, maximo: u64) -> Result<u64, ErrorRed> {
        let v = self.var()?;
        if v > maximo {
            return Err(ErrorRed::TramaDanada(format!(
                "valor {v} fuera de rango (máximo {maximo})"
            )));
        }
        Ok(v)
    }

    /// Entero con signo en zigzag.
    pub fn var_signo(&mut self) -> Result<i64, ErrorRed> {
        let v = self.var()?;
        Ok(((v >> 1) as i64) ^ -((v & 1) as i64))
    }

    /// Bytes con su longitud delante.
    pub fn bytes(&mut self) -> Result<&'a [u8], ErrorRed> {
        let n = self.var()?;
        self.crudo(usize::try_from(n).map_err(|_| corto())?)
    }

    /// Cadena UTF-8 con su longitud delante.
    pub fn texto(&mut self) -> Result<&'a str, ErrorRed> {
        std::str::from_utf8(self.bytes()?)
            .map_err(|_| ErrorRed::TramaDanada("texto que no es UTF-8".to_owned()))
    }

    /// `n` bytes tal cual.
    pub fn crudo(&mut self, n: usize) -> Result<&'a [u8], ErrorRed> {
        let fin = self.pos.checked_add(n).ok_or_else(corto)?;
        let v = self.datos.get(self.pos..fin).ok_or_else(corto)?;
        self.pos = fin;
        Ok(v)
    }

    /// `true` si queda algo por leer (campos de una versión más nueva o
    /// campos opcionales).
    pub fn queda(&self) -> bool {
        self.pos < self.datos.len()
    }

    /// Lo que queda sin leer.
    pub fn resto(&self) -> &'a [u8] {
        &self.datos[self.pos.min(self.datos.len())..]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enteros_de_ida_y_vuelta() {
        let valores = [0u64, 1, 127, 128, 300, u64::from(u32::MAX), u64::MAX];
        let mut e = Escritor::nuevo();
        for v in valores {
            e.var(v);
        }
        for v in [0i64, -1, 1, i64::MIN, i64::MAX, -1_700_000_000_123] {
            e.var_signo(v);
        }
        let datos = e.terminar();
        let mut l = Lector::nuevo(&datos);
        for v in valores {
            assert_eq!(l.var().ok(), Some(v));
        }
        for v in [0i64, -1, 1, i64::MIN, i64::MAX, -1_700_000_000_123] {
            assert_eq!(l.var_signo().ok(), Some(v));
        }
        assert!(!l.queda());
    }

    #[test]
    fn un_cuerpo_cortado_es_un_error_y_no_un_panico() {
        let mut e = Escritor::nuevo();
        e.texto("hola, mundo").var(u64::MAX);
        let datos = e.terminar();
        for n in 0..datos.len() {
            let mut l = Lector::nuevo(&datos[..n]);
            let r = l.texto().and_then(|_| l.var());
            assert!(r.is_err(), "con {n} bytes");
        }
    }

    #[test]
    fn un_entero_de_once_bytes_es_un_error() {
        let datos = [0xffu8; 11];
        assert!(Lector::nuevo(&datos).var().is_err());
    }
}
