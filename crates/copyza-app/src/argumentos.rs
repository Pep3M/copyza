// SPDX-License-Identifier: GPL-3.0-or-later

//! Argumentos de `copyza-app`. Sin clap: son cuatro y así el arranque no paga
//! nada por ellos.

use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;

/// Texto de `--ayuda`.
pub const AYUDA: &str = "\
Uso: copyza-app [OPCIONES] [ORIGEN... DESTINO]

Abre la ventana de Copyza. Con ORIGEN... DESTINO empieza a copiar los orígenes
dentro de la carpeta DESTINO.

Opciones:
  --salir-tras-primer-fotograma  Pinta la ventana, imprime PRIMER_FOTOGRAMA
                                 <ns desde 1970> y sale (para medir el arranque)
  -V, --version                  Imprime la versión y sale
  -h, --ayuda                    Imprime esta ayuda y sale

Variables de entorno:
  COPYZA_RENDERIZADOR=femtovg    Usa OpenGL (FemtoVG) en lugar del renderizador
                                 por software; sin OpenGL, vuelve al de software
  SLINT_BACKEND=...              Backend y renderizador de Slint (manda sobre
                                 la anterior)
  COPYZA_LIMITE=BYTES/S          Límite de velocidad de las copias (para medir
                                 la interfaz con una copia larga)
  COPYZA_MEDIR=1                 Escribe marcas de tiempo y la fluidez para
                                 crates/copyza-app/medir/medir.py";

/// Qué hacer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Orden {
    /// Abrir la ventana.
    Ventana,
    /// `--version`.
    Version,
    /// `--ayuda`.
    Ayuda,
}

/// Argumentos ya leídos.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Argumentos {
    /// Qué hacer.
    pub orden: Orden,
    /// `--salir-tras-primer-fotograma`.
    pub salir_tras_primer_fotograma: bool,
    /// Orígenes y, la última, el destino.
    pub rutas: Vec<PathBuf>,
}

/// Argumento que no se entiende.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorArgumentos(String);

impl fmt::Display for ErrorArgumentos {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ErrorArgumentos {}

/// Lee los argumentos (sin el nombre del programa).
pub fn leer(args: impl IntoIterator<Item = OsString>) -> Result<Argumentos, ErrorArgumentos> {
    let mut a = Argumentos {
        orden: Orden::Ventana,
        salir_tras_primer_fotograma: false,
        rutas: Vec::new(),
    };
    let mut solo_rutas = false;
    for arg in args {
        if solo_rutas {
            a.rutas.push(arg.into());
            continue;
        }
        match arg.to_str() {
            Some("--") => solo_rutas = true,
            Some("-V" | "--version") => a.orden = Orden::Version,
            Some("-h" | "--ayuda" | "--help") => a.orden = Orden::Ayuda,
            Some("--salir-tras-primer-fotograma") => a.salir_tras_primer_fotograma = true,
            Some(s) if s.starts_with('-') && s.len() > 1 => {
                return Err(ErrorArgumentos(format!("opción desconocida: {s}")));
            }
            _ => a.rutas.push(arg.into()),
        }
    }
    if a.orden == Orden::Ventana && a.rutas.len() == 1 {
        return Err(ErrorArgumentos(
            "falta el destino: copyza-app ORIGEN... DESTINO".into(),
        ));
    }
    Ok(a)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leer_str(args: &[&str]) -> Result<Argumentos, ErrorArgumentos> {
        leer(args.iter().map(OsString::from))
    }

    #[test]
    fn sin_argumentos_abre_la_ventana() {
        let a = leer_str(&[]).expect("sin argumentos es válido");
        assert_eq!(a.orden, Orden::Ventana);
        assert!(!a.salir_tras_primer_fotograma);
        assert!(a.rutas.is_empty());
    }

    #[test]
    fn version_ayuda_y_rutas() {
        assert_eq!(leer_str(&["-V"]).map(|a| a.orden), Ok(Orden::Version));
        assert_eq!(leer_str(&["--ayuda"]).map(|a| a.orden), Ok(Orden::Ayuda));
        let a = leer_str(&["--salir-tras-primer-fotograma", "a", "b", "--", "-c"])
            .expect("rutas válidas");
        assert!(a.salir_tras_primer_fotograma);
        assert_eq!(
            a.rutas,
            vec![PathBuf::from("a"), PathBuf::from("b"), PathBuf::from("-c")]
        );
    }

    #[test]
    fn errores() {
        assert!(leer_str(&["--rara"]).is_err());
        assert!(leer_str(&["solo-origen"]).is_err());
    }
}
