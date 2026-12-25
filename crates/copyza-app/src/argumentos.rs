// SPDX-License-Identifier: GPL-3.0-or-later

//! Argumentos de `copyza-app`. Sin clap: son pocos y así el arranque no paga
//! nada por ellos.

use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;

/// Texto de `--ayuda`.
pub const AYUDA: &str = "\
Uso: copyza-app [OPCIONES] [ORIGEN... DESTINO]
     copyza-app --nueva [--mover] [--] [ORIGEN...]
     copyza-app --pegar-en CARPETA [--mover]

Abre la ventana de Copyza. Con ORIGEN... DESTINO empieza a copiar los orígenes
dentro de la carpeta DESTINO. Con un solo ORIGEN (soltar algo sobre el icono),
lo mismo que con --nueva.

Opciones:
  --nueva                        Abre «Nueva copia» con los ORIGEN... y pide el
                                 destino (menús de los exploradores y soltar
                                 sobre el icono)
  --mover                        Mover en vez de copiar
  --pegar-en CARPETA             Pega en CARPETA los ficheros copiados (o
                                 cortados, y entonces los mueve) en el
                                 Explorador de Windows; sin ficheros en el
                                 portapapeles, o en Linux y macOS, abre «Nueva
                                 copia» hacia CARPETA
  --pegado-explorador            (Windows) Proceso que hace que Ctrl+V en el
                                 Explorador pegue con Copyza; lo arranca
                                 «copyza integrar instalar --sustituir-pegado»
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
    /// `--pegado-explorador` (fase4 §3.3).
    PegadoExplorador,
}

/// Qué se pide hacer con las rutas (fase4 §6). Viaja a la primera instancia.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encargo {
    /// Sin rutas, enseñar la ventana; con orígenes y destino, empezar ya.
    Directo,
    /// Abrir «Nueva copia» con las rutas como orígenes y pedir el destino.
    Nueva,
    /// Abrir «Nueva copia» hacia la carpeta (la única ruta) y pedir qué
    /// copiar.
    Hacia,
}

impl Encargo {
    /// Nombre en el protocolo de la instancia única.
    pub fn nombre(self) -> &'static str {
        match self {
            Encargo::Directo => "directo",
            Encargo::Nueva => "nueva",
            Encargo::Hacia => "hacia",
        }
    }

    /// Al revés que [`Encargo::nombre`].
    pub fn de_nombre(s: &str) -> Option<Self> {
        match s {
            "directo" => Some(Encargo::Directo),
            "nueva" => Some(Encargo::Nueva),
            "hacia" => Some(Encargo::Hacia),
            _ => None,
        }
    }
}

/// Lo que se pide a la ventana: qué hacer y con qué rutas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pedido {
    /// Qué hacer.
    pub encargo: Encargo,
    /// Mover en vez de copiar.
    pub mover: bool,
    /// Rutas: orígenes y, en [`Encargo::Directo`], el destino al final; en
    /// [`Encargo::Hacia`], la carpeta.
    pub rutas: Vec<PathBuf>,
}

impl Pedido {
    /// Copiar (o solo enseñar la ventana, sin rutas).
    pub fn directo(rutas: Vec<PathBuf>) -> Self {
        Self {
            encargo: Encargo::Directo,
            mover: false,
            rutas,
        }
    }
}

/// Argumentos ya leídos.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Argumentos {
    /// Qué hacer.
    pub orden: Orden,
    /// `--salir-tras-primer-fotograma`.
    pub salir_tras_primer_fotograma: bool,
    /// Lo que se pide con las rutas.
    pub pedido: Pedido,
    /// `--pegar-en`: se resuelve al arrancar (leyendo el portapapeles en
    /// Windows) y se convierte en un [`Pedido`].
    pub pegar_en: Option<PathBuf>,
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

/// El Explorador pasa `"%V"` de la raíz de una unidad como `"C:\"`, y la
/// comilla final escapada llega pegada a la ruta (`C:"`): se arregla.
fn sin_comilla_final(ruta: OsString) -> PathBuf {
    if cfg!(windows)
        && let Some(s) = ruta.to_str()
        && let Some(sin) = s.strip_suffix('"')
    {
        return PathBuf::from(format!("{sin}\\"));
    }
    ruta.into()
}

/// Lee los argumentos (sin el nombre del programa).
pub fn leer(args: impl IntoIterator<Item = OsString>) -> Result<Argumentos, ErrorArgumentos> {
    let mut a = Argumentos {
        orden: Orden::Ventana,
        salir_tras_primer_fotograma: false,
        pedido: Pedido::directo(Vec::new()),
        pegar_en: None,
    };
    let mut nueva = false;
    let mut solo_rutas = false;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if solo_rutas {
            a.pedido.rutas.push(sin_comilla_final(arg));
            continue;
        }
        match arg.to_str() {
            Some("--") => solo_rutas = true,
            Some("-V" | "--version") => a.orden = Orden::Version,
            Some("-h" | "--ayuda" | "--help") => a.orden = Orden::Ayuda,
            Some("--salir-tras-primer-fotograma") => a.salir_tras_primer_fotograma = true,
            Some("--nueva") => nueva = true,
            Some("--mover") => a.pedido.mover = true,
            Some("--pegado-explorador") => a.orden = Orden::PegadoExplorador,
            Some("--pegar-en") => match args.next() {
                Some(c) => a.pegar_en = Some(sin_comilla_final(c)),
                None => return Err(ErrorArgumentos("falta la carpeta de --pegar-en".into())),
            },
            Some(s) if s.starts_with('-') && s.len() > 1 => {
                return Err(ErrorArgumentos(format!("opción desconocida: {s}")));
            }
            _ => a.pedido.rutas.push(sin_comilla_final(arg)),
        }
    }
    if a.pegar_en.is_some() && (nueva || !a.pedido.rutas.is_empty()) {
        return Err(ErrorArgumentos(
            "--pegar-en no lleva más rutas ni --nueva".into(),
        ));
    }
    // Una sola ruta no tiene destino: es lo que se suelta sobre el icono.
    if nueva || a.pedido.rutas.len() == 1 {
        a.pedido.encargo = Encargo::Nueva;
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
        assert!(a.pedido.rutas.is_empty());
        assert_eq!(a.pedido.encargo, Encargo::Directo);
    }

    #[test]
    fn version_ayuda_y_rutas() {
        assert_eq!(leer_str(&["-V"]).map(|a| a.orden), Ok(Orden::Version));
        assert_eq!(leer_str(&["--ayuda"]).map(|a| a.orden), Ok(Orden::Ayuda));
        let a = leer_str(&["--salir-tras-primer-fotograma", "a", "b", "--", "-c"])
            .expect("rutas válidas");
        assert!(a.salir_tras_primer_fotograma);
        assert_eq!(
            a.pedido.rutas,
            vec![PathBuf::from("a"), PathBuf::from("b"), PathBuf::from("-c")]
        );
        assert_eq!(a.pedido.encargo, Encargo::Directo);
    }

    #[test]
    fn nueva_mover_y_pegar() {
        let a = leer_str(&["--nueva", "--mover", "--", "a", "b"]).expect("válido");
        assert_eq!(a.pedido.encargo, Encargo::Nueva);
        assert!(a.pedido.mover);
        assert_eq!(a.pedido.rutas.len(), 2);
        // Un solo origen (soltado sobre el icono): «Nueva copia».
        let a = leer_str(&["solo-origen"]).expect("válido");
        assert_eq!(a.pedido.encargo, Encargo::Nueva);
        // `--nueva` sin rutas abre la ventana con el panel.
        let a = leer_str(&["--nueva", "--"]).expect("válido");
        assert_eq!(a.pedido.encargo, Encargo::Nueva);
        assert!(a.pedido.rutas.is_empty());
        let a = leer_str(&["--mover", "--pegar-en", "/x"]).expect("válido");
        assert_eq!(a.pegar_en, Some(PathBuf::from("/x")));
        assert!(a.pedido.mover);
        assert_eq!(
            leer_str(&["--pegado-explorador"]).map(|a| a.orden),
            Ok(Orden::PegadoExplorador)
        );
    }

    #[test]
    fn errores() {
        assert!(leer_str(&["--rara"]).is_err());
        assert!(leer_str(&["--pegar-en"]).is_err());
        assert!(leer_str(&["--pegar-en", "/x", "otra"]).is_err());
        assert!(leer_str(&["--nueva", "--pegar-en", "/x"]).is_err());
    }
}
