// SPDX-License-Identifier: GPL-3.0-or-later

//! Modo disco dañado (`copyza cp --rescate`, `docs/diseno/fase8.md` §4):
//! saca lo legible de un origen que da errores de lectura.
//!
//! Cada fichero se lee en bloques de 1 MiB; un bloque que da error de lectura
//! se relee en bloques de 64 KiB, el que falle en 4 KiB y el que falle en
//! 512 B. Un bloque de 512 B que falla se rellena con ceros y se apunta. Al
//! final se reintentan los rangos perdidos. Lo perdido va al informe y a un
//! mapa con la sintaxis de los bloques de ddrescue.
//!
//! Nunca sobrescribe: si el destino de un fichero ya existe, se salta.

use std::fs::File;
use std::io::{self, Seek, SeekFrom, Write};
use std::path::Path;

use serde::Serialize;

use crate::RutaEvento;

use super::{ErrorIntegridad, TipoArbol, recorrer, temporal_junto_a};

/// Bloques de lectura por defecto, de mayor a menor.
pub const BLOQUES: [usize; 4] = [1 << 20, 64 << 10, 4 << 10, 512];

/// Lo que se rescata: un fichero que se puede leer por posiciones.
pub trait FuenteRescate {
    /// Tamaño total.
    fn tamano(&self) -> u64;
    /// Lee desde `pos`. Como `read`: puede leer menos de lo pedido.
    fn leer_en(&mut self, pos: u64, buf: &mut [u8]) -> io::Result<usize>;
}

/// Fichero real.
pub struct FicheroFuente {
    fichero: File,
    tamano: u64,
}

impl FicheroFuente {
    /// Abre `ruta` para rescatarla.
    pub fn abrir(ruta: &Path) -> io::Result<Self> {
        let fichero = File::open(ruta)?;
        let tamano = fichero.metadata()?.len();
        Ok(Self { fichero, tamano })
    }
}

impl FuenteRescate for FicheroFuente {
    fn tamano(&self) -> u64 {
        self.tamano
    }

    fn leer_en(&mut self, pos: u64, buf: &mut [u8]) -> io::Result<usize> {
        #[cfg(unix)]
        {
            std::os::unix::fs::FileExt::read_at(&self.fichero, buf, pos)
        }
        #[cfg(windows)]
        {
            std::os::windows::fs::FileExt::seek_read(&self.fichero, buf, pos)
        }
        #[cfg(not(any(unix, windows)))]
        {
            use std::io::Read;
            self.fichero.seek(SeekFrom::Start(pos))?;
            self.fichero.read(buf)
        }
    }
}

/// `true` si el error es de un sector ilegible (se salta y se sigue) y no
/// de otra cosa (permisos, el fichero ya no existe), que falla el fichero.
pub fn es_ilegible(e: &io::Error) -> bool {
    let Some(codigo) = e.raw_os_error() else {
        return false;
    };
    #[cfg(unix)]
    {
        [libc::EIO, libc::ENXIO, libc::EBADMSG, libc::ENODATA].contains(&codigo)
    }
    #[cfg(windows)]
    {
        // ERROR_CRC, ERROR_SECTOR_NOT_FOUND, ERROR_READ_FAULT,
        // ERROR_GEN_FAILURE, ERROR_IO_DEVICE.
        [23, 27, 30, 31, 1117].contains(&codigo)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = codigo;
        false
    }
}

/// Opciones del rescate.
#[derive(Debug, Clone)]
pub struct OpcionesRescate {
    /// Tamaños de bloque, de mayor a menor. El último es la unidad de pérdida.
    pub bloques: Vec<usize>,
    /// Pasadas de reintento sobre lo perdido, al final.
    pub reintentos: u32,
}

impl Default for OpcionesRescate {
    fn default() -> Self {
        Self {
            bloques: BLOQUES.to_vec(),
            reintentos: 1,
        }
    }
}

/// Rangos perdidos de un fichero: (posición, longitud), ordenados y sin
/// solapes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct MapaFichero {
    /// Tamaño del fichero.
    pub tamano: u64,
    /// Rangos que no se pudieron leer (en el destino, con ceros).
    pub perdidos: Vec<(u64, u64)>,
}

impl MapaFichero {
    /// Bytes perdidos.
    pub fn bytes_perdidos(&self) -> u64 {
        self.perdidos.iter().map(|(_, l)| l).sum()
    }

    fn anotar(&mut self, pos: u64, largo: u64) {
        if let Some((p, l)) = self.perdidos.last_mut()
            && *p + *l == pos
        {
            *l += largo;
            return;
        }
        self.perdidos.push((pos, largo));
    }

    /// Líneas del mapa al estilo de ddrescue: `0x<pos>  0x<tamaño>  +|-`.
    pub fn lineas(&self) -> Vec<String> {
        let mut v = Vec::new();
        let mut pos = 0;
        let mut linea = |p: u64, l: u64, e: char| {
            if l > 0 {
                v.push(format!("0x{p:08X}  0x{l:08X}  {e}"));
            }
        };
        for &(p, l) in &self.perdidos {
            linea(pos, p - pos, '+');
            linea(p, l, '-');
            pos = p + l;
        }
        linea(pos, self.tamano - pos, '+');
        v
    }
}

/// Lee `fuente` entera y la escribe en `destino` (desde su posición 0):
/// bloques decrecientes ante errores de lectura, ceros en lo ilegible y
/// reintentos al final. Un error que no es de lectura (o de escritura en el
/// destino) corta y se devuelve.
pub fn rescatar_flujo<D: Write + Seek>(
    fuente: &mut dyn FuenteRescate,
    destino: &mut D,
    opciones: &OpcionesRescate,
) -> io::Result<MapaFichero> {
    let mut bloques = opciones.bloques.clone();
    bloques.retain(|&b| b > 0);
    bloques.sort_unstable_by(|a, b| b.cmp(a));
    bloques.dedup();
    let Some(&primero) = bloques.first() else {
        return Err(io::Error::other("sin tamaños de bloque"));
    };
    let tamano = fuente.tamano();
    let mut mapa = MapaFichero {
        tamano,
        perdidos: Vec::new(),
    };
    let mut buf = vec![0u8; primero];
    destino.seek(SeekFrom::Start(0))?;
    let mut pos = 0u64;
    while pos < tamano {
        let largo = (tamano - pos).min(primero as u64);
        leer_tramo(fuente, destino, &bloques, pos, largo, &mut buf, &mut mapa)?;
        pos += largo;
    }

    // Reintentos con el bloque más pequeño.
    let menor = *bloques.last().unwrap_or(&512) as u64;
    for _ in 0..opciones.reintentos {
        if mapa.perdidos.is_empty() {
            break;
        }
        let antes = std::mem::take(&mut mapa.perdidos);
        for (p, l) in antes {
            let mut q = p;
            while q < p + l {
                let n = (p + l - q).min(menor);
                let trozo = &mut buf[..usize::try_from(n).unwrap_or(0)];
                match leer_completo(fuente, q, trozo) {
                    Ok(()) => {
                        destino.seek(SeekFrom::Start(q))?;
                        destino.write_all(trozo)?;
                    }
                    Err(e) if es_ilegible(&e) => mapa.anotar(q, n),
                    Err(e) => return Err(e),
                }
                q += n;
            }
        }
    }
    destino.seek(SeekFrom::Start(tamano))?;
    Ok(mapa)
}

/// Lee `largo` bytes desde `pos` y los deja en el destino en `pos`, bajando
/// de bloque ante errores de lectura.
fn leer_tramo<D: Write + Seek>(
    fuente: &mut dyn FuenteRescate,
    destino: &mut D,
    bloques: &[usize],
    pos: u64,
    largo: u64,
    buf: &mut [u8],
    mapa: &mut MapaFichero,
) -> io::Result<()> {
    let trozo = &mut buf[..usize::try_from(largo).unwrap_or(0)];
    match leer_completo(fuente, pos, trozo) {
        Ok(()) => {
            destino.seek(SeekFrom::Start(pos))?;
            destino.write_all(trozo)
        }
        Err(e) if es_ilegible(&e) => {
            let Some((_, menores)) = bloques.split_first().filter(|(_, m)| !m.is_empty()) else {
                // Bloque mínimo ilegible: ceros y al mapa.
                trozo.fill(0);
                destino.seek(SeekFrom::Start(pos))?;
                destino.write_all(trozo)?;
                mapa.anotar(pos, largo);
                return Ok(());
            };
            let paso = menores[0] as u64;
            let mut q = pos;
            while q < pos + largo {
                let n = (pos + largo - q).min(paso);
                leer_tramo(fuente, destino, menores, q, n, buf, mapa)?;
                q += n;
            }
            Ok(())
        }
        Err(e) => Err(e),
    }
}

/// Lee `buf` entero desde `pos`. Un fin de fichero antes de tiempo (el origen
/// encogió) cuenta como ilegible.
fn leer_completo(fuente: &mut dyn FuenteRescate, pos: u64, buf: &mut [u8]) -> io::Result<()> {
    let mut hecho = 0;
    while hecho < buf.len() {
        match fuente.leer_en(pos + hecho as u64, &mut buf[hecho..]) {
            Ok(0) => {
                #[cfg(unix)]
                let e = io::Error::from_raw_os_error(libc::EIO);
                #[cfg(windows)]
                let e = io::Error::from_raw_os_error(30);
                #[cfg(not(any(unix, windows)))]
                let e = io::Error::from(io::ErrorKind::UnexpectedEof);
                return Err(e);
            }
            Ok(n) => hecho += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Qué pasó con un fichero del rescate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "resultado")]
pub enum ResultadoFichero {
    /// Leído entero.
    Completo,
    /// Escrito, con rangos perdidos rellenos de ceros.
    ConPerdidas {
        /// Rangos perdidos.
        mapa: MapaFichero,
    },
    /// El destino ya existía: no se tocó.
    YaExiste,
    /// No se pudo rescatar (no se abre, error al escribir…).
    Fallido {
        /// Causa.
        causa: String,
    },
}

/// Un fichero (o enlace) del rescate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FicheroRescatado {
    /// Origen.
    pub origen: RutaEvento,
    /// Destino.
    pub destino: RutaEvento,
    /// Tamaño del origen.
    pub tamano: u64,
    /// Resultado.
    #[serde(flatten)]
    pub resultado: ResultadoFichero,
}

/// Informe del rescate.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct InformeRescate {
    /// Cada fichero, en orden.
    pub ficheros: Vec<FicheroRescatado>,
    /// Carpetas que no se pudieron listar.
    pub carpetas_ilegibles: Vec<(RutaEvento, String)>,
    /// Enlaces y especiales que no se rescatan (fuera de Unix, los enlaces).
    pub omitidos: Vec<RutaEvento>,
    /// Mapa escrito.
    pub mapa: Option<RutaEvento>,
}

impl InformeRescate {
    /// Bytes perdidos en total.
    pub fn bytes_perdidos(&self) -> u64 {
        self.ficheros
            .iter()
            .map(|f| match &f.resultado {
                ResultadoFichero::ConPerdidas { mapa } => mapa.bytes_perdidos(),
                _ => 0,
            })
            .sum()
    }

    /// Ficheros con pérdidas.
    pub fn con_perdidas(&self) -> usize {
        self.ficheros
            .iter()
            .filter(|f| matches!(f.resultado, ResultadoFichero::ConPerdidas { .. }))
            .count()
    }

    /// Ficheros fallidos o saltados por existir.
    pub fn no_rescatados(&self) -> usize {
        self.ficheros
            .iter()
            .filter(|f| {
                matches!(
                    f.resultado,
                    ResultadoFichero::Fallido { .. } | ResultadoFichero::YaExiste
                )
            })
            .count()
    }

    /// Texto del mapa: una sección por fichero con sus bloques.
    pub fn mapa_texto(&self) -> String {
        let mut s = String::from(
            "# Mapa de rescate de Copyza. Bloques con la sintaxis de ddrescue:\n\
             # «+» leído, «-» ilegible (en el destino, con ceros).\n",
        );
        for f in &self.ficheros {
            let mapa = match &f.resultado {
                ResultadoFichero::ConPerdidas { mapa } => mapa.clone(),
                ResultadoFichero::Completo => MapaFichero {
                    tamano: f.tamano,
                    perdidos: Vec::new(),
                },
                _ => continue,
            };
            s.push_str(&format!(
                "# fichero: {}\n#      pos        size  status\n",
                f.destino
            ));
            for l in mapa.lineas() {
                s.push_str(&l);
                s.push('\n');
            }
        }
        s
    }
}

/// Abre la fuente de un fichero de origen (en las pruebas, una falsa).
pub type AbrirFuente<'a> = &'a dyn Fn(&Path) -> io::Result<Box<dyn FuenteRescate>>;

/// Abre ficheros reales.
pub fn abrir_fichero(ruta: &Path) -> io::Result<Box<dyn FuenteRescate>> {
    Ok(Box::new(FicheroFuente::abrir(ruta)?))
}

/// Rescata `origen` (fichero o carpeta) como `destino`. Las carpetas se
/// recorren sin seguir enlaces; los enlaces se recrean (en Unix). Si `mapa`
/// es `Some`, el mapa se escribe ahí al terminar.
pub fn rescatar(
    origen: &Path,
    destino: &Path,
    mapa: Option<&Path>,
    opciones: &OpcionesRescate,
    abrir: AbrirFuente<'_>,
) -> Result<InformeRescate, ErrorIntegridad> {
    let meta = std::fs::metadata(origen).map_err(|e| ErrorIntegridad::io(origen, e))?;
    if let (Ok(o), Ok(d)) = (super::canonica(origen), super::canonica(destino))
        && d.starts_with(&o)
    {
        return Err(ErrorIntegridad::Peticion(format!(
            "el destino «{}» está dentro del origen",
            destino.display()
        )));
    }
    let mut informe = InformeRescate::default();
    if meta.is_dir() {
        crear_carpeta(destino)?;
        let arbol = recorrer(origen, &|_| false);
        informe.carpetas_ilegibles = arbol
            .errores
            .into_iter()
            .map(|(r, e)| (RutaEvento(r), e.to_string()))
            .collect();
        for e in arbol.entradas {
            let (o, d) = (origen.join(&e.rel), destino.join(&e.rel));
            match e.tipo {
                TipoArbol::Carpeta => {
                    if let Err(err) = crear_carpeta(&d) {
                        informe
                            .carpetas_ilegibles
                            .push((RutaEvento(o), err.to_string()));
                    }
                }
                TipoArbol::Fichero => informe
                    .ficheros
                    .push(rescatar_fichero(&o, &d, e.tamano, opciones, abrir)),
                TipoArbol::Enlace => {
                    if !recrear_enlace(&o, &d) {
                        informe.omitidos.push(RutaEvento(o));
                    }
                }
                TipoArbol::Especial => informe.omitidos.push(RutaEvento(o)),
            }
        }
    } else if meta.is_file() {
        informe.ficheros.push(rescatar_fichero(
            origen,
            destino,
            meta.len(),
            opciones,
            abrir,
        ));
    } else {
        return Err(ErrorIntegridad::Peticion(format!(
            "«{}» no es un fichero ni una carpeta",
            origen.display()
        )));
    }
    if let Some(m) = mapa {
        let texto = informe.mapa_texto();
        let temporal = temporal_junto_a(m, "mapa");
        std::fs::write(&temporal, texto)
            .and_then(|()| std::fs::rename(&temporal, m))
            .map_err(|e| {
                let _ = std::fs::remove_file(&temporal);
                ErrorIntegridad::io(m, e)
            })?;
        informe.mapa = Some(RutaEvento(m.to_path_buf()));
    }
    Ok(informe)
}

fn crear_carpeta(ruta: &Path) -> Result<(), ErrorIntegridad> {
    match std::fs::symlink_metadata(ruta) {
        Ok(m) if m.is_dir() => Ok(()),
        Ok(_) => Err(ErrorIntegridad::io(
            ruta,
            io::Error::other("existe y no es una carpeta"),
        )),
        Err(_) => std::fs::create_dir_all(ruta).map_err(|e| ErrorIntegridad::io(ruta, e)),
    }
}

#[cfg(unix)]
fn recrear_enlace(origen: &Path, destino: &Path) -> bool {
    if std::fs::symlink_metadata(destino).is_ok() {
        return true;
    }
    std::fs::read_link(origen)
        .and_then(|objetivo| std::os::unix::fs::symlink(objetivo, destino))
        .is_ok()
}

#[cfg(not(unix))]
fn recrear_enlace(_origen: &Path, _destino: &Path) -> bool {
    false
}

fn rescatar_fichero(
    origen: &Path,
    destino: &Path,
    tamano: u64,
    opciones: &OpcionesRescate,
    abrir: AbrirFuente<'_>,
) -> FicheroRescatado {
    let resultado = rescatar_fichero_en(origen, destino, opciones, abrir);
    FicheroRescatado {
        origen: RutaEvento(origen.to_path_buf()),
        destino: RutaEvento(destino.to_path_buf()),
        tamano,
        resultado,
    }
}

fn rescatar_fichero_en(
    origen: &Path,
    destino: &Path,
    opciones: &OpcionesRescate,
    abrir: AbrirFuente<'_>,
) -> ResultadoFichero {
    if std::fs::symlink_metadata(destino).is_ok() {
        return ResultadoFichero::YaExiste;
    }
    let fallo = |e: io::Error| ResultadoFichero::Fallido {
        causa: e.to_string(),
    };
    let mut fuente = match abrir(origen) {
        Ok(f) => f,
        Err(e) => return fallo(e),
    };
    let temporal = temporal_junto_a(destino, "rescate");
    let mut t = match File::create(&temporal) {
        Ok(t) => t,
        Err(e) => return fallo(e),
    };
    let r = rescatar_flujo(fuente.as_mut(), &mut t, opciones).and_then(|mapa| {
        t.set_len(fuente.tamano())?;
        if let Ok(m) = std::fs::metadata(origen)
            && let Ok(fecha) = m.modified()
        {
            let _ = t.set_modified(fecha);
        }
        t.sync_all()?;
        Ok(mapa)
    });
    drop(t);
    let mapa = match r {
        Ok(m) => m,
        Err(e) => {
            let _ = std::fs::remove_file(&temporal);
            return fallo(e);
        }
    };
    // Sin sobrescribir: si alguien creó el destino entretanto, se queda el
    // suyo.
    if std::fs::symlink_metadata(destino).is_ok() {
        let _ = std::fs::remove_file(&temporal);
        return ResultadoFichero::YaExiste;
    }
    if let Err(e) = std::fs::rename(&temporal, destino) {
        let _ = std::fs::remove_file(&temporal);
        return fallo(e);
    }
    super::sincronizar_carpeta_de(destino);
    if mapa.perdidos.is_empty() {
        ResultadoFichero::Completo
    } else {
        ResultadoFichero::ConPerdidas { mapa }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mapa_con_huecos() {
        let mut m = MapaFichero {
            tamano: 4096,
            perdidos: Vec::new(),
        };
        m.anotar(512, 512);
        m.anotar(1024, 512);
        m.anotar(3584, 512);
        assert_eq!(m.perdidos, vec![(512, 1024), (3584, 512)]);
        assert_eq!(
            m.lineas(),
            vec![
                "0x00000000  0x00000200  +",
                "0x00000200  0x00000400  -",
                "0x00000600  0x00000800  +",
                "0x00000E00  0x00000200  -",
            ]
        );
    }
}
