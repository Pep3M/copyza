// SPDX-License-Identifier: GPL-3.0-or-later

//! Registros de recuperación estilo PAR2 (`docs/diseno/fase8.md` §3).
//!
//! Los ficheros de un manifiesto, en su orden, forman un flujo lógico sin
//! relleno que se parte en bloques de `B` bytes (el último, con ceros al
//! final). Los bloques se agrupan en grupos contiguos de `K` y cada grupo
//! tiene `R = ⌈K · porcentaje / 100⌉` bloques de paridad Reed-Solomon
//! (`reed-solomon-simd`). Cada bloque lleva su huella (BLAKE3 recortado a
//! 16 bytes), que dice cuáles están dañados: Reed-Solomon corrige borrados,
//! así que hay que saber dónde están.
//!
//! Formato del fichero (enteros en little endian):
//!
//! ```text
//! cabecera:
//!   magia "CPZREC\0\x01"       8 bytes
//!   versión                     u32 (1)
//!   tamaño de bloque B          u32
//!   bloques por grupo K         u32
//!   porcentaje                  u32 (1..=100)
//!   longitud del flujo          u64
//!   número de ficheros          u32
//!   por fichero: longitud de la ruta u32, ruta (bytes, «/»), tamaño u64,
//!                BLAKE3 del fichero entero (32 bytes)
//!   huellas de los bloques de datos     N × 16 bytes
//!   huellas de los bloques de paridad   P × 16 bytes
//!   BLAKE3 de todo lo anterior          32 bytes
//! paridad: P × B bytes, grupo tras grupo
//! copia de la cabecera
//! pie: longitud de la cabecera u64, "CPZRECFN"
//! ```
//!
//! La cabecera va dos veces porque, si se daña, el resto no sirve: se lee la
//! primera y, si su huella no cuadra, la del final.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use copyza_hash::Algoritmo;

use super::{ErrorIntegridad, ruta_segura, sin_enlaces_intermedios, temporal_junto_a};

/// Extensión del registro: `fotos.blake3` → `fotos.blake3.copyza-rec`.
pub const EXTENSION: &str = "copyza-rec";

const MAGIA: &[u8; 8] = b"CPZREC\x00\x01";
const MAGIA_PIE: &[u8; 8] = b"CPZRECFN";
const VERSION: u32 = 1;
const LONGITUD_PIE: u64 = 16;
/// Datos de un grupo en memoria, como mucho.
const MEMORIA_GRUPO: u64 = 16 << 20;
/// Bloques que se buscan en el flujo (el tamaño de bloque sale de aquí).
const BLOQUES_OBJETIVO: u64 = 8192;
const BLOQUE_MIN: u64 = 4096;
const BLOQUE_MAX: u64 = 1 << 20;

/// Ruta del registro de un manifiesto.
pub fn ruta_registro(manifiesto: &Path) -> PathBuf {
    let mut s = manifiesto.as_os_str().to_os_string();
    s.push(".");
    s.push(EXTENSION);
    PathBuf::from(s)
}

/// Tamaño de bloque y bloques por grupo de un flujo de `total` bytes.
fn parametros(total: u64) -> (u64, u64) {
    let b = total
        .div_ceil(BLOQUES_OBJETIVO)
        .next_power_of_two()
        .clamp(BLOQUE_MIN, BLOQUE_MAX);
    (b, (MEMORIA_GRUPO / b).max(1))
}

fn paridad_de(k: u64, porcentaje: u32) -> u64 {
    (k * u64::from(porcentaje)).div_ceil(100).max(1)
}

/// Un fichero de la tabla.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FicheroTabla {
    ruta: Vec<u8>,
    tamano: u64,
    huella: [u8; 32],
    /// Posición en el flujo (calculada, no se guarda).
    inicio: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Cabecera {
    bloque: u64,
    por_grupo: u64,
    porcentaje: u32,
    total: u64,
    ficheros: Vec<FicheroTabla>,
    huellas_datos: Vec<[u8; 16]>,
    huellas_paridad: Vec<[u8; 16]>,
}

impl Cabecera {
    fn nueva(tabla: Vec<(Vec<u8>, u64)>, porcentaje: u32) -> Self {
        let mut inicio = 0;
        let ficheros: Vec<FicheroTabla> = tabla
            .into_iter()
            .map(|(ruta, tamano)| {
                let f = FicheroTabla {
                    ruta,
                    tamano,
                    huella: [0; 32],
                    inicio,
                };
                inicio += tamano;
                f
            })
            .collect();
        let (bloque, por_grupo) = parametros(inicio);
        let mut c = Self {
            bloque,
            por_grupo,
            porcentaje,
            total: inicio,
            ficheros,
            huellas_datos: Vec::new(),
            huellas_paridad: Vec::new(),
        };
        let n = c.bloques();
        let p: u64 = c.grupos().map(|(_, k)| paridad_de(k, porcentaje)).sum();
        c.huellas_datos = vec![[0; 16]; usize::try_from(n).unwrap_or(0)];
        c.huellas_paridad = vec![[0; 16]; usize::try_from(p).unwrap_or(0)];
        c
    }

    fn bloques(&self) -> u64 {
        self.total.div_ceil(self.bloque)
    }

    /// Grupos: (primer bloque, número de bloques).
    fn grupos(&self) -> impl Iterator<Item = (u64, u64)> + '_ {
        let n = self.bloques();
        (0..n.div_ceil(self.por_grupo)).map(move |g| {
            let inicio = g * self.por_grupo;
            (inicio, self.por_grupo.min(n - inicio))
        })
    }

    fn a_bytes(&self) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(MAGIA);
        v.extend_from_slice(&VERSION.to_le_bytes());
        v.extend_from_slice(&u32::try_from(self.bloque).unwrap_or(0).to_le_bytes());
        v.extend_from_slice(&u32::try_from(self.por_grupo).unwrap_or(0).to_le_bytes());
        v.extend_from_slice(&self.porcentaje.to_le_bytes());
        v.extend_from_slice(&self.total.to_le_bytes());
        v.extend_from_slice(
            &u32::try_from(self.ficheros.len())
                .unwrap_or(u32::MAX)
                .to_le_bytes(),
        );
        for f in &self.ficheros {
            v.extend_from_slice(&u32::try_from(f.ruta.len()).unwrap_or(0).to_le_bytes());
            v.extend_from_slice(&f.ruta);
            v.extend_from_slice(&f.tamano.to_le_bytes());
            v.extend_from_slice(&f.huella);
        }
        for h in self.huellas_datos.iter().chain(&self.huellas_paridad) {
            v.extend_from_slice(h);
        }
        let huella = blake3(&v);
        v.extend_from_slice(&huella);
        v
    }

    /// Lee una cabecera del principio de `datos`. Devuelve la cabecera y su
    /// longitud, o el motivo si está dañada o no es una cabecera.
    fn desde_bytes(datos: &[u8]) -> Result<(Self, usize), String> {
        let mut l = Lector { datos, pos: 0 };
        if l.tomar(8)? != MAGIA {
            return Err("no es un registro de recuperación de Copyza".to_owned());
        }
        let version = l.u32()?;
        if version != VERSION {
            return Err(format!(
                "es de la versión {version} y este Copyza solo entiende la {VERSION}"
            ));
        }
        let bloque = u64::from(l.u32()?);
        let por_grupo = u64::from(l.u32()?);
        let porcentaje = l.u32()?;
        let total = l.u64()?;
        if bloque == 0 || bloque % 2 != 0 || bloque > BLOQUE_MAX || por_grupo == 0 {
            return Err("parámetros imposibles".to_owned());
        }
        if !(1..=100).contains(&porcentaje) {
            return Err("porcentaje imposible".to_owned());
        }
        let n_ficheros = l.u32()?;
        let mut ficheros = Vec::new();
        let mut inicio = 0u64;
        for _ in 0..n_ficheros {
            let largo = l.u32()? as usize;
            let ruta = l.tomar(largo)?.to_vec();
            let tamano = l.u64()?;
            let mut huella = [0; 32];
            huella.copy_from_slice(l.tomar(32)?);
            ficheros.push(FicheroTabla {
                ruta,
                tamano,
                huella,
                inicio,
            });
            inicio = inicio
                .checked_add(tamano)
                .ok_or_else(|| "tamaños imposibles".to_owned())?;
        }
        if inicio != total {
            return Err("la tabla no cuadra con la longitud".to_owned());
        }
        let mut c = Self {
            bloque,
            por_grupo,
            porcentaje,
            total,
            ficheros,
            huellas_datos: Vec::new(),
            huellas_paridad: Vec::new(),
        };
        let n = c.bloques();
        let p: u64 = c.grupos().map(|(_, k)| paridad_de(k, porcentaje)).sum();
        for _ in 0..n {
            let mut h = [0; 16];
            h.copy_from_slice(l.tomar(16)?);
            c.huellas_datos.push(h);
        }
        for _ in 0..p {
            let mut h = [0; 16];
            h.copy_from_slice(l.tomar(16)?);
            c.huellas_paridad.push(h);
        }
        let fin = l.pos;
        let guardada = l.tomar(32)?;
        if blake3(&datos[..fin]) != guardada {
            return Err("la huella de la cabecera no coincide".to_owned());
        }
        Ok((c, l.pos))
    }
}

struct Lector<'a> {
    datos: &'a [u8],
    pos: usize,
}

impl<'a> Lector<'a> {
    fn tomar(&mut self, n: usize) -> Result<&'a [u8], String> {
        let fin = self
            .pos
            .checked_add(n)
            .filter(|&f| f <= self.datos.len())
            .ok_or_else(|| "cabecera cortada".to_owned())?;
        let s = &self.datos[self.pos..fin];
        self.pos = fin;
        Ok(s)
    }
    fn u32(&mut self) -> Result<u32, String> {
        let mut b = [0; 4];
        b.copy_from_slice(self.tomar(4)?);
        Ok(u32::from_le_bytes(b))
    }
    fn u64(&mut self) -> Result<u64, String> {
        let mut b = [0; 8];
        b.copy_from_slice(self.tomar(8)?);
        Ok(u64::from_le_bytes(b))
    }
}

fn blake3(datos: &[u8]) -> [u8; 32] {
    let mut h = [0; 32];
    h.copy_from_slice(copyza_hash::hash_bytes(Algoritmo::Blake3, datos).como_bytes());
    h
}

fn huella_bloque(datos: &[u8]) -> [u8; 16] {
    let mut h = [0; 16];
    h.copy_from_slice(&blake3(datos)[..16]);
    h
}

/// Resumen de un registro escrito.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResumenRegistro {
    /// Tamaño de bloque.
    pub tamano_bloque: u64,
    /// Bloques de datos.
    pub bloques_datos: u64,
    /// Bloques de paridad.
    pub bloques_paridad: u64,
    /// Tamaño del fichero del registro.
    pub bytes: u64,
}

/// Escribe un registro mientras se lee el flujo una sola vez (lo usa
/// [`super::manifiesto::generar`]). Se escribe en un temporal y
/// [`Codificador::terminar`] lo renombra.
pub(crate) struct Codificador {
    ruta: PathBuf,
    temporal: PathBuf,
    fichero: File,
    cab: Cabecera,
    largo_cabecera: u64,
    bloque: Vec<u8>,
    grupo: Vec<Vec<u8>>,
    /// Siguiente bloque de datos.
    n_bloque: usize,
    /// Siguiente bloque de paridad.
    n_paridad: usize,
}

impl Codificador {
    /// `tabla`: ruta (bytes con `/`) y tamaño de cada fichero, en el orden en
    /// que se van a alimentar.
    pub(crate) fn nuevo(
        ruta: &Path,
        tabla: Vec<(Vec<u8>, u64)>,
        porcentaje: u32,
    ) -> Result<Self, ErrorIntegridad> {
        if !(1..=100).contains(&porcentaje) {
            return Err(ErrorIntegridad::Peticion(
                "el porcentaje de recuperación va de 1 a 100".to_owned(),
            ));
        }
        let cab = Cabecera::nueva(tabla, porcentaje);
        let largo_cabecera = cab.a_bytes().len() as u64;
        let temporal = temporal_junto_a(ruta, "rec");
        let mut fichero = File::create(&temporal).map_err(|e| ErrorIntegridad::io(&temporal, e))?;
        // Sitio para la cabecera, que se escribe al final con las huellas.
        fichero
            .seek(SeekFrom::Start(largo_cabecera))
            .map_err(|e| ErrorIntegridad::io(&temporal, e))?;
        let bloque = Vec::with_capacity(usize::try_from(cab.bloque).unwrap_or(4096));
        Ok(Self {
            ruta: ruta.to_path_buf(),
            temporal,
            fichero,
            cab,
            largo_cabecera,
            bloque,
            grupo: Vec::new(),
            n_bloque: 0,
            n_paridad: 0,
        })
    }

    /// Siguiente trozo del flujo.
    pub(crate) fn alimentar(&mut self, mut datos: &[u8]) -> Result<(), ErrorIntegridad> {
        let b = usize::try_from(self.cab.bloque).unwrap_or(4096);
        while !datos.is_empty() {
            let cabe = (b - self.bloque.len()).min(datos.len());
            self.bloque.extend_from_slice(&datos[..cabe]);
            datos = &datos[cabe..];
            if self.bloque.len() == b {
                self.cerrar_bloque()?;
            }
        }
        Ok(())
    }

    /// Huella BLAKE3 del fichero `indice` de la tabla, ya leído entero.
    pub(crate) fn huella_fichero(&mut self, indice: usize, huella: [u8; 32]) {
        if let Some(f) = self.cab.ficheros.get_mut(indice) {
            f.huella = huella;
        }
    }

    fn cerrar_bloque(&mut self) -> Result<(), ErrorIntegridad> {
        let b = usize::try_from(self.cab.bloque).unwrap_or(4096);
        self.bloque.resize(b, 0);
        let datos = std::mem::replace(&mut self.bloque, Vec::with_capacity(b));
        let Some(h) = self.cab.huellas_datos.get_mut(self.n_bloque) else {
            return Err(self.error("hay más datos de los esperados"));
        };
        *h = huella_bloque(&datos);
        self.n_bloque += 1;
        self.grupo.push(datos);
        let k = self.cab.por_grupo;
        let completo = self.grupo.len() as u64 == k || self.n_bloque as u64 == self.cab.bloques();
        if completo {
            self.codificar_grupo()?;
        }
        Ok(())
    }

    fn codificar_grupo(&mut self) -> Result<(), ErrorIntegridad> {
        let k = self.grupo.len();
        let r = usize::try_from(paridad_de(k as u64, self.cab.porcentaje)).unwrap_or(1);
        let paridad = reed_solomon_simd::encode(k, r, &self.grupo)
            .map_err(|e| self.error(&format!("Reed-Solomon: {e}")))?;
        for p in paridad {
            let Some(h) = self.cab.huellas_paridad.get_mut(self.n_paridad) else {
                return Err(self.error("más paridad de la esperada"));
            };
            *h = huella_bloque(&p);
            self.n_paridad += 1;
            self.fichero
                .write_all(&p)
                .map_err(|e| ErrorIntegridad::io(&self.temporal, e))?;
        }
        self.grupo.clear();
        Ok(())
    }

    fn error(&self, motivo: &str) -> ErrorIntegridad {
        ErrorIntegridad::Registro {
            ruta: self.ruta.clone(),
            motivo: motivo.to_owned(),
        }
    }

    /// Cierra el último bloque, escribe las dos cabeceras y el pie,
    /// sincroniza y renombra el temporal sobre la ruta final.
    pub(crate) fn terminar(mut self) -> Result<ResumenRegistro, ErrorIntegridad> {
        if !self.bloque.is_empty() {
            self.cerrar_bloque()?;
        }
        if self.n_bloque as u64 != self.cab.bloques()
            || self.n_paridad != self.cab.huellas_paridad.len()
        {
            let _ = std::fs::remove_file(&self.temporal);
            return Err(self.error("el flujo no tiene la longitud esperada"));
        }
        let cab = self.cab.a_bytes();
        let t = &self.temporal;
        let escribir = |f: &mut File| -> io::Result<u64> {
            f.write_all(&cab)?;
            f.write_all(&(cab.len() as u64).to_le_bytes())?;
            f.write_all(MAGIA_PIE)?;
            f.seek(SeekFrom::Start(0))?;
            f.write_all(&cab)?;
            f.sync_all()?;
            Ok(f.metadata()?.len())
        };
        let bytes = match escribir(&mut self.fichero) {
            Ok(b) => b,
            Err(e) => {
                let _ = std::fs::remove_file(t);
                return Err(ErrorIntegridad::io(t, e));
            }
        };
        debug_assert_eq!(cab.len() as u64, self.largo_cabecera);
        drop(self.fichero);
        if let Err(e) = std::fs::rename(t, &self.ruta) {
            let _ = std::fs::remove_file(t);
            return Err(ErrorIntegridad::io(&self.ruta, e));
        }
        super::sincronizar_carpeta_de(&self.ruta);
        Ok(ResumenRegistro {
            tamano_bloque: self.cab.bloque,
            bloques_datos: self.cab.bloques(),
            bloques_paridad: self.cab.huellas_paridad.len() as u64,
            bytes,
        })
    }

    /// Descarta el temporal (si la generación falla a mitad).
    pub(crate) fn descartar(self) {
        drop(self.fichero);
        let _ = std::fs::remove_file(&self.temporal);
    }
}

/// Lee la cabecera de un registro: la del principio o, si está dañada, la
/// copia del final.
fn leer_cabecera(ruta: &Path, f: &mut File) -> Result<(Cabecera, u64), ErrorIntegridad> {
    let error = |motivo: String| ErrorIntegridad::Registro {
        ruta: ruta.to_path_buf(),
        motivo,
    };
    let largo = f
        .metadata()
        .map_err(|e| ErrorIntegridad::io(ruta, e))?
        .len();
    let leer_en = |f: &mut File, pos: u64, n: u64| -> io::Result<Vec<u8>> {
        let mut v = vec![0; usize::try_from(n).unwrap_or(0)];
        f.seek(SeekFrom::Start(pos))?;
        f.read_exact(&mut v)?;
        Ok(v)
    };
    // Primera: la tabla puede ser grande; se lee hasta lo que diga el pie o,
    // sin pie, el fichero entero hasta 256 MiB.
    let pie = if largo >= LONGITUD_PIE {
        leer_en(f, largo - LONGITUD_PIE, LONGITUD_PIE)
            .ok()
            .filter(|p| &p[8..] == MAGIA_PIE)
            .map(|p| {
                let mut b = [0; 8];
                b.copy_from_slice(&p[..8]);
                u64::from_le_bytes(b)
            })
            .filter(|&l| l.saturating_mul(2) + LONGITUD_PIE <= largo)
    } else {
        None
    };
    let primero = leer_en(f, 0, pie.unwrap_or(largo.min(256 << 20)))
        .map_err(|e| ErrorIntegridad::io(ruta, e))?;
    let motivo = match Cabecera::desde_bytes(&primero) {
        Ok((c, l)) => return Ok((c, l as u64)),
        Err(m) => m,
    };
    let Some(l) = pie else {
        return Err(error(motivo));
    };
    let copia =
        leer_en(f, largo - LONGITUD_PIE - l, l).map_err(|e| ErrorIntegridad::io(ruta, e))?;
    match Cabecera::desde_bytes(&copia) {
        Ok((c, _)) => Ok((c, l)),
        Err(m) => Err(error(format!(
            "las dos cabeceras están dañadas ({motivo}; {m})"
        ))),
    }
}

/// Opciones de [`reparar`].
#[derive(Debug, Clone, Copy, Default)]
pub struct OpcionesReparar {
    /// Solo comprobar: no escribe nada.
    pub solo_comprobar: bool,
}

/// Qué le pasa a un fichero de la tabla.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct FicheroDanado {
    /// Ruta relativa con `/`.
    pub ruta: String,
    /// Bloques del flujo dañados que lo tocan.
    pub bloques_danados: u64,
    /// Falta o tiene otro tamaño.
    pub falta_o_tamano: bool,
    /// Se puede reparar con la paridad que queda.
    pub reparable: bool,
    /// Se reparó (y su huella entera coincide).
    pub reparado: bool,
    /// Por qué no se reparó, si no se reparó.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub motivo: Option<String>,
}

/// Informe de [`reparar`].
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct InformeReparacion {
    /// Ficheros en la tabla.
    pub ficheros: u64,
    /// Ficheros sanos.
    pub sanos: u64,
    /// Ficheros con algún problema.
    pub danados: Vec<FicheroDanado>,
    /// Bloques de datos dañados.
    pub bloques_danados: u64,
    /// Bloques de paridad dañados (de los grupos que hacían falta).
    pub paridad_danada: u64,
    /// Solo se comprobó: no se escribió nada.
    pub solo_comprobado: bool,
}

impl InformeReparacion {
    /// Ficheros que siguen dañados (no reparados).
    pub fn pendientes(&self) -> usize {
        self.danados.iter().filter(|d| !d.reparado).count()
    }
}

/// Estado de un fichero en el disco frente a la tabla.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EstadoFichero {
    Bien,
    /// No existe, tiene otro tamaño o no se puede abrir.
    Mal,
    /// En su sitio hay una carpeta u otra cosa que no se sustituye.
    Ocupado,
}

/// Lee el flujo lógico de los ficheros de la tabla dentro de `raiz`. Donde
/// no se puede leer (falta, es más corto, error de lectura) da ceros: el
/// bloque no cuadrará con su huella y saldrá como dañado.
struct LectorFlujo<'a> {
    raiz: &'a Path,
    rutas: &'a [PathBuf],
    cab: &'a Cabecera,
    abierto: Option<(usize, File)>,
}

impl LectorFlujo<'_> {
    fn leer(&mut self, pos: u64, buf: &mut [u8]) {
        buf.fill(0);
        let fin = pos + buf.len() as u64;
        // Primer fichero que acaba después de `pos`.
        let mut i = self
            .cab
            .ficheros
            .partition_point(|f| f.inicio + f.tamano <= pos);
        while let Some(f) = self.cab.ficheros.get(i) {
            if f.inicio >= fin {
                break;
            }
            if f.tamano > 0 {
                let desde = pos.max(f.inicio);
                let hasta = fin.min(f.inicio + f.tamano);
                let trozo = &mut buf[usize::try_from(desde - pos).unwrap_or(0)
                    ..usize::try_from(hasta - pos).unwrap_or(0)];
                self.leer_fichero(i, desde - f.inicio, trozo);
            }
            i += 1;
        }
    }

    fn leer_fichero(&mut self, i: usize, pos: u64, buf: &mut [u8]) {
        if self.abierto.as_ref().is_none_or(|(j, _)| *j != i) {
            self.abierto = File::open(self.raiz.join(&self.rutas[i]))
                .ok()
                .map(|f| (i, f));
        }
        let Some((_, f)) = &mut self.abierto else {
            return;
        };
        if f.seek(SeekFrom::Start(pos)).is_err() {
            return;
        }
        let mut hecho = 0;
        while hecho < buf.len() {
            match f.read(&mut buf[hecho..]) {
                Ok(0) => break,
                Ok(n) => hecho += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => {
                    // Lo leído de este trozo no vale: ceros, y el bloque saldrá
                    // como dañado.
                    buf.fill(0);
                    break;
                }
            }
        }
    }
}

/// Comprueba `carpeta` contra el registro y repara lo dañado (o solo lo
/// comprueba). Un fichero se repara en un temporal junto a él y solo se
/// renombra sobre el dañado si la huella del fichero entero coincide con la
/// de la tabla: reparar nunca empeora un fichero.
pub fn reparar(
    carpeta: &Path,
    registro: &Path,
    opciones: OpcionesReparar,
) -> Result<InformeReparacion, ErrorIntegridad> {
    let mut rec = File::open(registro).map_err(|e| ErrorIntegridad::io(registro, e))?;
    let (cab, largo_cabecera) = leer_cabecera(registro, &mut rec)?;
    let rutas: Vec<PathBuf> = cab
        .ficheros
        .iter()
        .map(|f| ruta_segura(&f.ruta, registro))
        .collect::<Result<_, _>>()?;
    let b = usize::try_from(cab.bloque).unwrap_or(4096);

    // Estado de cada fichero en el disco.
    let estados: Vec<EstadoFichero> = cab
        .ficheros
        .iter()
        .zip(&rutas)
        .map(
            |(f, rel)| match std::fs::symlink_metadata(carpeta.join(rel)) {
                Ok(m) if m.is_file() && m.len() == f.tamano => EstadoFichero::Bien,
                Ok(m) if m.is_file() || m.file_type().is_symlink() => EstadoFichero::Mal,
                Ok(_) => EstadoFichero::Ocupado,
                Err(_) => EstadoFichero::Mal,
            },
        )
        .collect();

    // Fase 1: bloques dañados por grupo y paridad disponible.
    let mut lector = LectorFlujo {
        raiz: carpeta,
        rutas: &rutas,
        cab: &cab,
        abierto: None,
    };
    let mut buf = vec![0u8; b];
    // grupo → (bloques dañados, bloques de paridad sanos)
    let mut danados_por_grupo: BTreeMap<u64, (Vec<u64>, Vec<u64>)> = BTreeMap::new();
    let mut paridad_antes = 0u64;
    let mut paridad_danada = 0u64;
    for (g, (inicio, k)) in cab.grupos().enumerate() {
        let r = paridad_de(k, cab.porcentaje);
        let mut danados = Vec::new();
        for i in inicio..inicio + k {
            lector.leer(i * cab.bloque, &mut buf);
            if huella_bloque(&buf) != cab.huellas_datos[usize::try_from(i).unwrap_or(0)] {
                danados.push(i);
            }
        }
        if !danados.is_empty() {
            let mut sanos = Vec::new();
            for j in 0..r {
                let n = paridad_antes + j;
                if leer_paridad(&mut rec, largo_cabecera, cab.bloque, n, &mut buf).is_ok()
                    && huella_bloque(&buf) == cab.huellas_paridad[usize::try_from(n).unwrap_or(0)]
                {
                    sanos.push(j);
                } else {
                    paridad_danada += 1;
                }
            }
            danados_por_grupo.insert(g as u64, (danados, sanos));
        }
        paridad_antes += r;
    }
    lector.abierto = None;

    // Ficheros afectados.
    let tabla_f = &cab.ficheros;
    let tamano_bloque = cab.bloque;
    let ficheros_de = move |bloque: u64| {
        let desde = bloque * tamano_bloque;
        let hasta = desde + tamano_bloque;
        let i = tabla_f.partition_point(|f| f.inicio + f.tamano <= desde);
        (i..tabla_f.len())
            .take_while(move |&j| tabla_f[j].inicio < hasta)
            .filter(move |&j| tabla_f[j].tamano > 0)
    };
    let mut afectados: BTreeMap<usize, FicheroDanado> = BTreeMap::new();
    let nombre = |i: usize| String::from_utf8_lossy(&cab.ficheros[i].ruta).into_owned();
    for (i, e) in estados.iter().enumerate() {
        if *e != EstadoFichero::Bien {
            afectados.insert(
                i,
                FicheroDanado {
                    ruta: nombre(i),
                    bloques_danados: 0,
                    falta_o_tamano: true,
                    reparable: *e == EstadoFichero::Mal,
                    reparado: false,
                    motivo: (*e == EstadoFichero::Ocupado)
                        .then(|| "en su sitio hay una carpeta u otra cosa".to_owned()),
                },
            );
        }
    }
    let mut bloques_danados = 0u64;
    for (danados, sanos) in danados_por_grupo.values() {
        let reparable = danados.len() <= sanos.len();
        for &bloque in danados {
            bloques_danados += 1;
            for j in ficheros_de(bloque) {
                let d = afectados.entry(j).or_insert_with(|| FicheroDanado {
                    ruta: nombre(j),
                    bloques_danados: 0,
                    falta_o_tamano: false,
                    reparable: true,
                    reparado: false,
                    motivo: None,
                });
                d.bloques_danados += 1;
                if !reparable {
                    d.reparable = false;
                    d.motivo.get_or_insert_with(|| {
                        format!(
                            "hay más bloques dañados ({}) que paridad sana ({}) en su grupo",
                            danados.len(),
                            sanos.len()
                        )
                    });
                }
            }
        }
    }

    let mut informe = InformeReparacion {
        ficheros: cab.ficheros.len() as u64,
        sanos: (cab.ficheros.len() - afectados.len()) as u64,
        danados: Vec::new(),
        bloques_danados,
        paridad_danada,
        solo_comprobado: opciones.solo_comprobar,
    };
    if opciones.solo_comprobar || afectados.is_empty() {
        informe.danados = afectados.into_values().collect();
        return Ok(informe);
    }

    // Fase 2: temporales con lo que se pueda leer de cada fichero reparable.
    let mut temporales: BTreeMap<usize, (PathBuf, File)> = BTreeMap::new();
    for (&i, d) in &mut afectados {
        if !d.reparable {
            continue;
        }
        match preparar_temporal(carpeta, &rutas[i], cab.ficheros[i].tamano) {
            Ok(t) => {
                temporales.insert(i, t);
            }
            Err(e) => {
                d.reparable = false;
                d.motivo = Some(e.to_string());
            }
        }
    }

    // Reconstruir los bloques dañados de cada grupo reparable.
    let mut lector = LectorFlujo {
        raiz: carpeta,
        rutas: &rutas,
        cab: &cab,
        abierto: None,
    };
    let mut paridad_antes = 0u64;
    for (g, (inicio, k)) in cab.grupos().enumerate() {
        let r = paridad_de(k, cab.porcentaje);
        let base_paridad = paridad_antes;
        paridad_antes += r;
        let Some((danados, sanos)) = danados_por_grupo.get(&(g as u64)) else {
            continue;
        };
        if danados.len() > sanos.len() {
            continue;
        }
        let danados_set: BTreeSet<u64> = danados.iter().copied().collect();
        let mut originales = Vec::new();
        for i in inicio..inicio + k {
            if danados_set.contains(&i) {
                continue;
            }
            let mut v = vec![0u8; b];
            lector.leer(i * cab.bloque, &mut v);
            // Si ahora no cuadra (error intermitente), no se usa: puede que ya
            // no alcance, y entonces el grupo no se repara.
            if huella_bloque(&v) == cab.huellas_datos[usize::try_from(i).unwrap_or(0)] {
                originales.push(((i - inicio) as usize, v));
            }
        }
        let falta = (k as usize).saturating_sub(originales.len());
        let mut recuperacion = Vec::new();
        for &j in sanos.iter().take(falta) {
            let mut v = vec![0u8; b];
            if leer_paridad(
                &mut rec,
                largo_cabecera,
                cab.bloque,
                base_paridad + j,
                &mut v,
            )
            .is_ok()
            {
                recuperacion.push((j as usize, v));
            }
        }
        let restaurados = match reed_solomon_simd::decode(
            k as usize,
            r as usize,
            originales.iter().map(|(i, v)| (*i, v.as_slice())),
            recuperacion.iter().map(|(i, v)| (*i, v.as_slice())),
        ) {
            Ok(m) => m,
            Err(_) => continue,
        };
        for (rel_i, datos) in restaurados {
            let i = inicio + rel_i as u64;
            if huella_bloque(&datos) != cab.huellas_datos[usize::try_from(i).unwrap_or(0)] {
                continue;
            }
            let desde = i * cab.bloque;
            for j in ficheros_de(i) {
                let Some((_, t)) = temporales.get_mut(&j) else {
                    continue;
                };
                let f = &cab.ficheros[j];
                let a = desde.max(f.inicio);
                let z = (desde + cab.bloque).min(f.inicio + f.tamano);
                let trozo = &datos[usize::try_from(a - desde).unwrap_or(0)
                    ..usize::try_from(z - desde).unwrap_or(0)];
                let _ = t
                    .seek(SeekFrom::Start(a - f.inicio))
                    .and_then(|_| t.write_all(trozo));
            }
        }
    }
    drop(lector);

    // Comprobar cada temporal entero y, solo si cuadra, renombrarlo.
    for (i, (temporal, f)) in temporales {
        let d = afectados.get_mut(&i);
        let resultado = f
            .sync_all()
            .and_then(|()| {
                drop(f);
                copyza_hash::hash_fichero(Algoritmo::Blake3, &temporal)
                    .map(|(h, _)| h)
                    .map_err(|e| io::Error::other(e.to_string()))
            })
            .map(|h| h.como_bytes() == cab.ficheros[i].huella);
        let destino = carpeta.join(&rutas[i]);
        let bien = match resultado {
            Ok(true) => std::fs::rename(&temporal, &destino).is_ok(),
            _ => false,
        };
        if bien {
            super::sincronizar_carpeta_de(&destino);
        } else {
            let _ = std::fs::remove_file(&temporal);
        }
        if let Some(d) = d {
            d.reparado = bien;
            if !bien {
                d.motivo.get_or_insert_with(|| {
                    "tras reparar, la huella del fichero no coincide (más daño del que cubre la paridad)".to_owned()
                });
            }
        }
    }
    informe.danados = afectados.into_values().collect();
    Ok(informe)
}

fn leer_paridad(
    rec: &mut File,
    largo_cabecera: u64,
    bloque: u64,
    n: u64,
    buf: &mut [u8],
) -> io::Result<()> {
    rec.seek(SeekFrom::Start(largo_cabecera + n * bloque))?;
    rec.read_exact(buf)
}

/// Temporal junto a `carpeta/rel` con lo que se pueda leer del fichero
/// actual (ceros donde no) y el tamaño esperado.
fn preparar_temporal(
    carpeta: &Path,
    rel: &Path,
    tamano: u64,
) -> Result<(PathBuf, File), ErrorIntegridad> {
    sin_enlaces_intermedios(carpeta, rel)?;
    let destino = carpeta.join(rel);
    if let Some(madre) = destino.parent() {
        std::fs::create_dir_all(madre).map_err(|e| ErrorIntegridad::io(madre, e))?;
    }
    let temporal = temporal_junto_a(&destino, "reparando");
    let mut t = File::create(&temporal).map_err(|e| ErrorIntegridad::io(&temporal, e))?;
    let copiar = |t: &mut File| -> io::Result<()> {
        // Solo si es un fichero de verdad (no se sigue un enlace).
        let es_fichero = std::fs::symlink_metadata(&destino).is_ok_and(|m| m.is_file());
        if es_fichero && let Ok(mut f) = File::open(&destino) {
            let mut buf = vec![0u8; 64 << 10];
            let mut pos = 0u64;
            while pos < tamano {
                let n = usize::try_from((tamano - pos).min(buf.len() as u64)).unwrap_or(0);
                let trozo = &mut buf[..n];
                let leidos = match f.seek(SeekFrom::Start(pos)).and_then(|_| f.read(trozo)) {
                    Ok(0) => break,
                    Ok(l) => l,
                    // Ilegible: ceros (el bloque se reconstruye).
                    Err(_) => {
                        trozo.fill(0);
                        n
                    }
                };
                t.write_all(&trozo[..leidos])?;
                pos += leidos as u64;
            }
        }
        t.set_len(tamano)
    };
    if let Err(e) = copiar(&mut t) {
        drop(t);
        let _ = std::fs::remove_file(&temporal);
        return Err(ErrorIntegridad::io(&temporal, e));
    }
    Ok((temporal, t))
}

/// Lee solo la tabla de un registro (para informes y pruebas): ruta y tamaño
/// de cada fichero.
pub fn tabla(registro: &Path) -> Result<Vec<(Vec<u8>, u64)>, ErrorIntegridad> {
    let mut f = File::open(registro).map_err(|e| ErrorIntegridad::io(registro, e))?;
    let (cab, _) = leer_cabecera(registro, &mut f)?;
    Ok(cab
        .ficheros
        .into_iter()
        .map(|f| (f.ruta, f.tamano))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parametros_razonables() {
        assert_eq!(parametros(0), (4096, 4096));
        assert_eq!(parametros(1 << 20), (4096, 4096));
        assert_eq!(parametros(1 << 30).0, 131_072);
        assert_eq!(parametros(100 << 30), (1 << 20, 16));
        assert_eq!(paridad_de(100, 10), 10);
        assert_eq!(paridad_de(3, 10), 1);
        assert_eq!(paridad_de(16, 100), 16);
    }

    #[test]
    fn cabecera_ida_y_vuelta() {
        let mut c = Cabecera::nueva(vec![(b"a".to_vec(), 5000), (b"b/c".to_vec(), 0)], 10);
        c.ficheros[0].huella = [7; 32];
        c.huellas_datos[1] = [3; 16];
        let bytes = c.a_bytes();
        let (leida, largo) = Cabecera::desde_bytes(&bytes).expect("leer");
        assert_eq!(leida, c);
        assert_eq!(largo, bytes.len());
        let mut mala = bytes.clone();
        mala[30] ^= 1;
        assert!(Cabecera::desde_bytes(&mala).is_err());
    }
}
