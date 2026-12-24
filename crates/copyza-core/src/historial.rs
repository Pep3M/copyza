// SPDX-License-Identifier: GPL-3.0-or-later

//! Historial de copias terminadas (§3.4 de `docs/diseno/fase3.md`).
//!
//! Un redb aparte, `historial.redb`, en la subcarpeta `historial/` de la
//! carpeta de los diarios (así cada `--diarios` tiene el suyo y los tests no
//! se pisan). Una entrada por tarea terminada, la anota el coordinador al
//! final de cada copia o movimiento (no al simular ni al verificar), sea cual
//! sea el resultado, y sale igual en la CLI (`copyza historial`) que en la
//! GUI, porque las dos abren el mismo fichero.
//!
//! | Tabla       | Clave                       | Valor                                    |
//! |-------------|-----------------------------|------------------------------------------|
//! | `meta`      | `&str`                      | `version`, `retencion`, `retencion_dias` (LE) |
//! | `entradas`  | [`EntradaHistorial::clave`] | JSON de [`EntradaHistorial`] sin el registro |
//! | `registros` | [`EntradaHistorial::clave`] | JSON de su [`RegistroCopia`]             |
//!
//! **Registro completo** (§2.6 de `fase3-rediseno.md`). Cada entrada desde la
//! versión [`VERSION_ENTRADA`] 2 lleva el [`RegistroCopia`] que recogió el
//! motor: decisiones de conflictos, línea de tiempo, velocidad, tramos del
//! limitante y pico. Va en su propia tabla para que cargar la lista
//! ([`Historial::cargar`], [`Historial::buscar`]) siga siendo ligero: esas
//! entradas vienen con `registro: None`, y el registro se pide aparte
//! ([`Historial::registro`]) o viene con [`Historial::entrada`]. Las entradas
//! de la versión 1 no tienen: se leen con `version_entrada: 1` y sin
//! registro. La tabla nueva no cambia el formato de la base
//! ([`VERSION_HISTORIAL`] sigue en 1): un Copyza anterior la ignora.
//!
//! La clave es `<inicio en ms, 13 cifras>-<tarea>`: ordenar por clave es
//! ordenar por inicio, y anotar dos veces la misma entrada no la duplica (una
//! tarea reanudada tiene otro inicio, así que es otra entrada).
//!
//! **Varios procesos.** redb toma un cerrojo exclusivo mientras la base está
//! abierta, así que nadie la deja abierta: se abre, se lee o se escribe y se
//! cierra. Si otro proceso la tiene más de [`ESPERA_OCUPADA`], la entrada se
//! deja en `historial-pendiente-<clave>.json` (escrito con temporal y
//! renombrado) y la funde el siguiente que abra el historial.
//!
//! **Retención.** Dos límites a la vez, guardados en la propia base (valen
//! para todos los procesos): por número, las [`RETENCION_POR_DEFECTO`]
//! entradas más recientes ([`Historial::fijar_retencion`], `copyza historial
//! --retener N`), y por antigüedad, las que terminaron hace como mucho
//! [`RETENCION_DIAS_POR_DEFECTO`] días ([`Historial::fijar_retencion_dias`],
//! `--retener-dias`; los Ajustes ofrecen [`RETENCIONES_DIAS`]). Al anotar se
//! borran las que sobren.
//!
//! **Manifiesto.** Si la tarea pidió eventos por fichero (perfil «generar
//! manifiesto»), se guarda junto a la entrada un manifiesto `.blake3` o
//! `.sha256` con las huellas que quedaron en el diario, en
//! `historial/manifiestos/<clave>.<ext>`, que el informe exportado copia.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use redb::{ReadableDatabase, ReadableTable, ReadableTableMetadata, TableDefinition};
use serde::{Deserialize, Serialize};

use copyza_hash::manifiesto::EntradaManifiesto;

use crate::registro::RegistroCopia;
use crate::util::ahora_ms;
use crate::{
    Algoritmo, Destino, Diario, DiscosRuta, EstadoFichero, Informe, Opciones, Operacion, Peticion,
    Resultado, RutaEvento,
};

/// Versión del esquema del historial. Un Copyza que encuentre una mayor no
/// lo toca ([`ErrorHistorial::Incompatible`]).
pub const VERSION_HISTORIAL: u32 = 1;

/// Versión del formato del informe exportado ([`InformeExportado`]). La 2
/// añade el registro completo.
pub const VERSION_INFORME: u32 = 2;

/// Versión de las entradas que anota este Copyza
/// ([`EntradaHistorial::version_entrada`]). La 2 añade el registro completo;
/// las de la 1 se leen sin él.
pub const VERSION_ENTRADA: u32 = 2;

/// Días que se guardan si nadie dice otra cosa (`None` sería «siempre»).
pub const RETENCION_DIAS_POR_DEFECTO: Option<u32> = Some(90);

/// Las retenciones por días que ofrecen los Ajustes: 30, 90 y 365 días, y
/// siempre (`None`).
pub const RETENCIONES_DIAS: [Option<u32>; 4] = [Some(30), Some(90), Some(365), None];

const MS_DIA: i64 = 86_400_000;

/// Entradas que se guardan si nadie dice otra cosa.
pub const RETENCION_POR_DEFECTO: usize = 5_000;

/// Errores que se guardan de cada tarea (el total va en
/// [`EntradaHistorial::errores_total`]).
pub const MAX_ERRORES: usize = 1_000;

/// Cuánto se espera a que otro proceso suelte la base antes de dejar la
/// entrada pendiente.
pub const ESPERA_OCUPADA: Duration = Duration::from_secs(2);

const NOMBRE_BASE: &str = "historial.redb";
const PREFIJO_PENDIENTE: &str = "historial-pendiente-";
const CARPETA_MANIFIESTOS: &str = "manifiestos";
const REINTENTO: Duration = Duration::from_millis(20);

mod tablas {
    use super::TableDefinition;

    /// `version` (u32 LE), `retencion` (u64 LE) y `retencion_dias` (u64 LE,
    /// 0 = siempre).
    pub const META: TableDefinition<'_, &str, &[u8]> = TableDefinition::new("meta");
    pub const ENTRADAS: TableDefinition<'_, &str, &[u8]> = TableDefinition::new("entradas");
    /// El registro completo de cada entrada (desde la versión 2).
    pub const REGISTROS: TableDefinition<'_, &str, &[u8]> = TableDefinition::new("registros");
}

/// Error del historial. Nunca hace fallar una copia: el coordinador deja la
/// entrada pendiente o la pierde, pero la tarea termina igual.
#[derive(Debug, thiserror::Error)]
pub enum ErrorHistorial {
    /// Error de redb.
    #[error("historial: {0}")]
    Base(#[from] redb::Error),
    /// Otro proceso tiene la base abierta desde hace demasiado.
    #[error("el historial está ocupado por otro proceso desde hace más de {} ms", .0.as_millis())]
    Ocupado(Duration),
    /// Historial de una versión más nueva.
    #[error(
        "el historial es de la versión {encontrada} y este Copyza solo entiende hasta la {soportada}"
    )]
    Incompatible {
        /// Versión del fichero.
        encontrada: u32,
        /// Versión máxima soportada.
        soportada: u32,
    },
    /// JSON mal formado.
    #[error("JSON del historial: {0}")]
    Json(#[from] serde_json::Error),
    /// Error de E/S con los ficheros del historial.
    #[error("historial, «{}»: {fuente}", ruta.display())]
    Io {
        /// Fichero o carpeta.
        ruta: PathBuf,
        /// Causa.
        fuente: io::Error,
    },
    /// No hay carpeta de diarios por defecto (falta `HOME`).
    #[error("no se sabe dónde está el historial (falta HOME)")]
    SinCarpeta,
    /// La entrada no existe.
    #[error("no hay ninguna entrada «{0}» en el historial")]
    NoExiste(String),
}

fn bd<E: Into<redb::Error>>(e: E) -> ErrorHistorial {
    ErrorHistorial::Base(e.into())
}

fn io_en(ruta: &Path) -> impl FnOnce(io::Error) -> ErrorHistorial + '_ {
    move |fuente| ErrorHistorial::Io {
        ruta: ruta.to_path_buf(),
        fuente,
    }
}

/// La petición de la tarea, como la guarda el historial.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeticionHistorial {
    /// Copiar o mover.
    pub operacion: Operacion,
    /// Orígenes.
    pub origenes: Vec<RutaEvento>,
    /// Destino.
    pub destino: RutaEvento,
    /// `true` si cada origen se copió dentro de `destino`
    /// ([`Destino::Carpeta`]); `false` si el único origen se copió como
    /// `destino` ([`Destino::Ruta`]).
    pub dentro_de_destino: bool,
    /// Opciones.
    pub opciones: Opciones,
}

impl From<&Peticion> for PeticionHistorial {
    fn from(p: &Peticion) -> Self {
        let (destino, dentro_de_destino) = match &p.destino {
            Destino::Carpeta(d) => (d.clone(), true),
            Destino::Ruta(d) => (d.clone(), false),
        };
        Self {
            operacion: p.operacion,
            origenes: p.origenes.iter().cloned().map(RutaEvento).collect(),
            destino: RutaEvento(destino),
            dentro_de_destino,
            opciones: p.opciones.clone(),
        }
    }
}

/// Dónde se hizo la copia: versión, sistema y discos.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Entorno {
    /// Sistema operativo (`linux`, `macos`, `windows`…).
    pub sistema: String,
    /// Arquitectura (`x86_64`, `aarch64`…).
    pub arquitectura: String,
    /// Discos y sistema de ficheros de cada origen.
    pub origenes: Vec<DiscosRuta>,
    /// Discos y sistema de ficheros del destino.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destino: Option<DiscosRuta>,
}

impl Entorno {
    /// El de esta máquina para `peticion`, con los discos que se ven ahora.
    pub fn actual(peticion: &Peticion) -> Self {
        let sistema = copyza_io::sistema_por_defecto();
        let destino = match &peticion.destino {
            Destino::Carpeta(d) | Destino::Ruta(d) => d,
        };
        Self {
            sistema: std::env::consts::OS.to_owned(),
            arquitectura: std::env::consts::ARCH.to_owned(),
            origenes: peticion
                .origenes
                .iter()
                .map(|o| DiscosRuta::de(&*sistema, o))
                .collect(),
            destino: Some(DiscosRuta::de(&*sistema, destino)),
        }
    }
}

/// Una tarea terminada.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EntradaHistorial {
    /// Clave única: `<inicio en ms, 13 cifras>-<tarea>`.
    pub clave: String,
    /// Versión de Copyza que hizo la copia.
    pub version_copyza: String,
    /// Fin, en milisegundos desde 1970 (UTC).
    pub fin_ms: i64,
    /// Qué se pidió.
    pub peticion: PeticionHistorial,
    /// Informe final, con como mucho [`MAX_ERRORES`] errores.
    pub informe: Informe,
    /// Errores que hubo de verdad (puede ser más que `informe.errores`).
    pub errores_total: u64,
    /// Dónde se hizo.
    #[serde(default)]
    pub entorno: Entorno,
    /// Manifiesto guardado con la entrada (nombre del fichero dentro de
    /// `historial/manifiestos/`), si la tarea tenía huellas.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifiesto: Option<String>,
    /// Versión de la entrada: 1 en las de antes del registro completo,
    /// [`VERSION_ENTRADA`] en las nuevas.
    #[serde(default = "version_uno")]
    pub version_entrada: u32,
    /// Registro completo de la copia (desde la versión 2). `None` en las
    /// entradas antiguas y en las que vienen de [`Historial::cargar`] o
    /// [`Historial::buscar`], que no lo cargan: pedirlo con
    /// [`Historial::registro`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registro: Option<RegistroCopia>,
}

fn version_uno() -> u32 {
    1
}

/// Clave de una entrada: ordena por inicio y no se repite.
pub fn clave_de(informe: &Informe) -> String {
    format!("{:013}-{}", informe.inicio_ms.max(0), informe.id_tarea)
}

impl EntradaHistorial {
    /// Entrada de la tarea de `peticion` que terminó con `informe`. Recorta
    /// los errores a [`MAX_ERRORES`].
    pub fn nueva(peticion: &Peticion, informe: &Informe, entorno: Entorno) -> Self {
        let mut informe = informe.clone();
        let errores_total = informe.errores.len() as u64;
        informe.errores.truncate(MAX_ERRORES);
        Self {
            clave: clave_de(&informe),
            version_copyza: env!("CARGO_PKG_VERSION").to_owned(),
            fin_ms: ahora_ms(),
            peticion: PeticionHistorial::from(peticion),
            informe,
            errores_total,
            entorno,
            manifiesto: None,
            version_entrada: VERSION_ENTRADA,
            registro: None,
        }
    }

    /// Inicio, ms desde 1970.
    pub fn inicio_ms(&self) -> i64 {
        self.informe.inicio_ms
    }

    /// Resultado.
    pub fn resultado(&self) -> Resultado {
        self.informe.resultado
    }

    /// Texto en el que busca [`Filtro::texto`]: orígenes y destino, en
    /// minúsculas, uno por línea.
    pub fn texto_busqueda(&self) -> String {
        let mut t = String::new();
        for r in self
            .peticion
            .origenes
            .iter()
            .chain(std::iter::once(&self.peticion.destino))
        {
            t.push_str(&r.0.to_string_lossy().to_lowercase());
            t.push('\n');
        }
        t
    }
}

/// Qué entradas buscar. Todo lo que esté vacío o en `None` no filtra.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filtro {
    /// Palabras que tienen que salir todas en alguna ruta (orígenes o
    /// destino), sin distinguir mayúsculas.
    pub texto: String,
    /// Inicio en o después de este instante (ms desde 1970).
    pub desde_ms: Option<i64>,
    /// Inicio antes de este instante (ms desde 1970, excluido).
    pub hasta_ms: Option<i64>,
    /// Resultados admitidos; vacío = todos.
    pub resultados: Vec<Resultado>,
    /// Como mucho tantas (las más recientes).
    pub limite: Option<usize>,
}

impl Filtro {
    /// Filtro por texto.
    pub fn texto(texto: impl Into<String>) -> Self {
        Self {
            texto: texto.into(),
            ..Self::default()
        }
    }

    fn palabras(&self) -> Vec<String> {
        self.texto
            .split_whitespace()
            .map(str::to_lowercase)
            .collect()
    }

    fn admite(&self, e: &EntradaHistorial, texto: &str, palabras: &[String]) -> bool {
        let inicio = e.inicio_ms();
        self.desde_ms.is_none_or(|d| inicio >= d)
            && self.hasta_ms.is_none_or(|h| inicio < h)
            && (self.resultados.is_empty() || self.resultados.contains(&e.resultado()))
            && palabras.iter().all(|p| texto.contains(p.as_str()))
    }
}

/// El historial entero en memoria, de la entrada más reciente a la más
/// antigua, con el texto de búsqueda ya en minúsculas. Es lo que carga la GUI
/// al abrir la vista (5 000 entradas son unos pocos MB) para buscar sin
/// tocar el disco.
#[derive(Debug, Clone, Default)]
pub struct EnMemoria {
    entradas: Vec<EntradaHistorial>,
    textos: Vec<String>,
}

impl EnMemoria {
    /// Desde una lista de entradas en cualquier orden.
    pub fn nueva(mut entradas: Vec<EntradaHistorial>) -> Self {
        entradas.sort_by(|a, b| b.clave.cmp(&a.clave));
        let textos = entradas
            .iter()
            .map(EntradaHistorial::texto_busqueda)
            .collect();
        Self { entradas, textos }
    }

    /// Todas, de la más reciente a la más antigua.
    pub fn entradas(&self) -> &[EntradaHistorial] {
        &self.entradas
    }

    /// Cuántas hay.
    pub fn len(&self) -> usize {
        self.entradas.len()
    }

    /// `true` si no hay ninguna.
    pub fn is_empty(&self) -> bool {
        self.entradas.is_empty()
    }

    /// Índices (en [`Self::entradas`]) de las que pasan el filtro, de la más
    /// reciente a la más antigua.
    pub fn buscar(&self, filtro: &Filtro) -> Vec<usize> {
        let palabras = filtro.palabras();
        let limite = filtro.limite.unwrap_or(usize::MAX);
        self.entradas
            .iter()
            .zip(&self.textos)
            .enumerate()
            .filter(|(_, (e, t))| filtro.admite(e, t, &palabras))
            .map(|(i, _)| i)
            .take(limite)
            .collect()
    }

    /// La entrada con esa clave.
    pub fn entrada(&self, clave: &str) -> Option<&EntradaHistorial> {
        self.entradas.iter().find(|e| e.clave == clave)
    }

    /// Quita la entrada con esa clave (tras borrarla de la base).
    pub fn quitar(&mut self, clave: &str) -> bool {
        match self.entradas.iter().position(|e| e.clave == clave) {
            Some(i) => {
                self.entradas.remove(i);
                self.textos.remove(i);
                true
            }
            None => false,
        }
    }
}

/// Dónde acabó una entrada anotada.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Anotada {
    /// En la base.
    Guardada,
    /// La base estaba ocupada: en este fichero pendiente, que fundirá el
    /// siguiente que abra el historial.
    Pendiente(PathBuf),
}

/// Ficheros escritos al exportar un informe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exportado {
    /// El JSON ([`InformeExportado`]).
    pub json: PathBuf,
    /// El manifiesto, si la entrada tenía.
    pub manifiesto: Option<PathBuf>,
}

/// Informe exportable en JSON: informe, petición y entorno (§3.4). Se vuelve
/// a leer con `serde` y da el mismo [`Informe`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InformeExportado {
    /// Siempre `copyza-informe`.
    pub formato: String,
    /// [`VERSION_INFORME`].
    pub version: u32,
    /// Clave en el historial.
    pub clave: String,
    /// Versión de Copyza que hizo la copia.
    pub version_copyza: String,
    /// Fin, ms desde 1970.
    pub fin_ms: i64,
    /// Qué se pidió.
    pub peticion: PeticionHistorial,
    /// Dónde se hizo.
    pub entorno: Entorno,
    /// Errores que hubo de verdad (el informe trae como mucho
    /// [`MAX_ERRORES`]).
    pub errores_total: u64,
    /// El informe.
    pub informe: Informe,
    /// Registro completo (desde la versión 2 del informe, si la entrada lo
    /// tiene).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registro: Option<RegistroCopia>,
}

impl From<&EntradaHistorial> for InformeExportado {
    fn from(e: &EntradaHistorial) -> Self {
        Self {
            formato: "copyza-informe".to_owned(),
            version: VERSION_INFORME,
            clave: e.clave.clone(),
            version_copyza: e.version_copyza.clone(),
            fin_ms: e.fin_ms,
            peticion: e.peticion.clone(),
            entorno: e.entorno.clone(),
            errores_total: e.errores_total,
            informe: e.informe.clone(),
            registro: e.registro.clone(),
        }
    }
}

/// Nombre de fichero (sin extensión) para exportar una entrada:
/// `copyza-informe-<clave>`.
pub fn nombre_exportado(e: &EntradaHistorial) -> String {
    format!("copyza-informe-{}", e.clave)
}

/// Historial de una carpeta. Barato de crear: no abre nada hasta que se usa.
#[derive(Debug, Clone)]
pub struct Historial {
    carpeta: PathBuf,
    espera: Duration,
}

impl Historial {
    /// Historial en `carpeta` (la que contiene `historial.redb`).
    pub fn en(carpeta: impl Into<PathBuf>) -> Self {
        Self {
            carpeta: carpeta.into(),
            espera: ESPERA_OCUPADA,
        }
    }

    /// El de la carpeta de diarios `carpeta_diarios` (o la de por defecto):
    /// `<diarios>/historial`.
    pub fn para_diarios(carpeta_diarios: Option<&Path>) -> Result<Self, ErrorHistorial> {
        let diarios = match carpeta_diarios {
            Some(c) => c.to_path_buf(),
            None => crate::carpeta_diarios_por_defecto().ok_or(ErrorHistorial::SinCarpeta)?,
        };
        Ok(Self::en(diarios.join("historial")))
    }

    /// Cambia cuánto se espera a que otro proceso suelte la base.
    pub fn con_espera(mut self, espera: Duration) -> Self {
        self.espera = espera;
        self
    }

    /// Carpeta del historial.
    pub fn carpeta(&self) -> &Path {
        &self.carpeta
    }

    /// Fichero de la base.
    pub fn ruta_base(&self) -> PathBuf {
        self.carpeta.join(NOMBRE_BASE)
    }

    fn carpeta_manifiestos(&self) -> PathBuf {
        self.carpeta.join(CARPETA_MANIFIESTOS)
    }

    /// Abre (o crea) la base, esperando si otro proceso la tiene, y funde
    /// las entradas pendientes.
    fn abrir(&self) -> Result<redb::Database, ErrorHistorial> {
        let base = self.abrir_base()?;
        self.fundir_en(&base)?;
        Ok(base)
    }

    /// Abre (o crea) la base, esperando si otro proceso la tiene.
    fn abrir_base(&self) -> Result<redb::Database, ErrorHistorial> {
        fs::create_dir_all(&self.carpeta).map_err(io_en(&self.carpeta))?;
        let ruta = self.ruta_base();
        let inicio = Instant::now();
        let base = loop {
            match redb::Database::create(&ruta) {
                Ok(b) => break b,
                Err(redb::DatabaseError::DatabaseAlreadyOpen) => {
                    if inicio.elapsed() >= self.espera {
                        return Err(ErrorHistorial::Ocupado(self.espera));
                    }
                    std::thread::sleep(REINTENTO);
                }
                Err(e) => return Err(bd(e)),
            }
        };
        let tx = base.begin_write().map_err(bd)?;
        {
            let mut meta = tx.open_table(tablas::META).map_err(bd)?;
            let version = meta
                .get("version")
                .map_err(bd)?
                .and_then(|v| <[u8; 4]>::try_from(v.value()).ok())
                .map(u32::from_le_bytes);
            match version {
                Some(v) if v > VERSION_HISTORIAL => {
                    return Err(ErrorHistorial::Incompatible {
                        encontrada: v,
                        soportada: VERSION_HISTORIAL,
                    });
                }
                Some(_) => {}
                None => {
                    meta.insert("version", VERSION_HISTORIAL.to_le_bytes().as_slice())
                        .map_err(bd)?;
                }
            }
            tx.open_table(tablas::ENTRADAS).map_err(bd)?;
            tx.open_table(tablas::REGISTROS).map_err(bd)?;
        }
        tx.commit().map_err(bd)?;
        Ok(base)
    }

    /// Anota una entrada. Si la base está ocupada más de lo que se espera,
    /// la deja pendiente en un fichero aparte.
    pub fn anotar(&self, entrada: &EntradaHistorial) -> Result<Anotada, ErrorHistorial> {
        match self.abrir() {
            Ok(base) => {
                let tx = base.begin_write().map_err(bd)?;
                insertar(&tx, entrada)?;
                let podadas = podar(&tx)?;
                tx.commit().map_err(bd)?;
                self.borrar_manifiestos(&podadas);
                Ok(Anotada::Guardada)
            }
            Err(ErrorHistorial::Ocupado(_)) => {
                self.dejar_pendiente(entrada).map(Anotada::Pendiente)
            }
            Err(e) => Err(e),
        }
    }

    /// Anota varias entradas en una sola transacción (importar, pruebas de
    /// rendimiento). No deja nada pendiente: si la base está ocupada, falla.
    pub fn anotar_varias(&self, entradas: &[EntradaHistorial]) -> Result<(), ErrorHistorial> {
        let base = self.abrir()?;
        let tx = base.begin_write().map_err(bd)?;
        for e in entradas {
            insertar(&tx, e)?;
        }
        let podadas = podar(&tx)?;
        tx.commit().map_err(bd)?;
        self.borrar_manifiestos(&podadas);
        Ok(())
    }

    fn dejar_pendiente(&self, entrada: &EntradaHistorial) -> Result<PathBuf, ErrorHistorial> {
        let ruta = self
            .carpeta
            .join(format!("{PREFIJO_PENDIENTE}{}.json", entrada.clave));
        let json = serde_json::to_vec(entrada)?;
        escribir_atomico(&ruta, &json)?;
        Ok(ruta)
    }

    /// Ficheros pendientes de fundir (de anotaciones con la base ocupada).
    pub fn pendientes(&self) -> Vec<PathBuf> {
        let Ok(lector) = fs::read_dir(&self.carpeta) else {
            return Vec::new();
        };
        let mut v: Vec<PathBuf> = lector
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with(PREFIJO_PENDIENTE) && n.ends_with(".json"))
            })
            .collect();
        v.sort();
        v
    }

    /// Funde las entradas pendientes en la base. Devuelve cuántas fundió.
    /// También lo hace cualquier otra operación al abrir.
    pub fn fundir_pendientes(&self) -> Result<usize, ErrorHistorial> {
        let base = self.abrir_base()?;
        self.fundir_en(&base)
    }

    fn fundir_en(&self, base: &redb::Database) -> Result<usize, ErrorHistorial> {
        let pendientes = self.pendientes();
        if pendientes.is_empty() {
            return Ok(0);
        }
        let mut leidas = Vec::new();
        for ruta in pendientes {
            match fs::read(&ruta) {
                Ok(b) => match serde_json::from_slice::<EntradaHistorial>(&b) {
                    Ok(e) => leidas.push((ruta, e)),
                    // Uno ilegible no bloquea a los demás: se aparta con
                    // otro nombre para no volver a intentarlo.
                    Err(_) => {
                        let _ = fs::rename(&ruta, ruta.with_extension("json.ilegible"));
                    }
                },
                Err(e) if e.kind() == io::ErrorKind::NotFound => {} // otro lo fundió
                Err(e) => return Err(io_en(&ruta)(e)),
            }
        }
        let tx = base.begin_write().map_err(bd)?;
        for (_, e) in &leidas {
            insertar(&tx, e)?;
        }
        let podadas = podar(&tx)?;
        tx.commit().map_err(bd)?;
        self.borrar_manifiestos(&podadas);
        // Se borran después de confirmar: si el proceso muere entre medias,
        // el siguiente las vuelve a insertar con la misma clave (no duplica).
        for (ruta, _) in &leidas {
            let _ = fs::remove_file(ruta);
        }
        Ok(leidas.len())
    }

    /// Todas las entradas en memoria, de la más reciente a la más antigua.
    pub fn cargar(&self) -> Result<EnMemoria, ErrorHistorial> {
        let base = self.abrir()?;
        let tx = base.begin_read().map_err(bd)?;
        let t = tx.open_table(tablas::ENTRADAS).map_err(bd)?;
        let mut v = Vec::with_capacity(usize::try_from(t.len().map_err(bd)?).unwrap_or(0));
        for fila in t.iter().map_err(bd)?.rev() {
            let (_, valor) = fila.map_err(bd)?;
            // Una entrada ilegible (de una versión futura de la misma
            // versión de esquema, o dañada) no impide ver las demás.
            if let Ok(e) = serde_json::from_slice::<EntradaHistorial>(valor.value()) {
                v.push(e);
            }
        }
        Ok(EnMemoria {
            textos: v.iter().map(EntradaHistorial::texto_busqueda).collect(),
            entradas: v,
        })
    }

    /// Las entradas que pasan el filtro, de la más reciente a la más antigua.
    pub fn buscar(&self, filtro: &Filtro) -> Result<Vec<EntradaHistorial>, ErrorHistorial> {
        let todo = self.cargar()?;
        let indices = todo.buscar(filtro);
        let mut entradas = todo.entradas;
        let mut elegidas = Vec::with_capacity(indices.len());
        for i in indices.into_iter().rev() {
            elegidas.push(entradas.swap_remove(i));
        }
        elegidas.reverse();
        Ok(elegidas)
    }

    /// Una entrada por su clave, o por el identificador de su tarea (o el
    /// principio de él): la más reciente que encaje. Viene con su registro
    /// completo, si lo tiene.
    pub fn entrada(&self, clave: &str) -> Result<Option<EntradaHistorial>, ErrorHistorial> {
        let base = self.abrir()?;
        let tx = base.begin_read().map_err(bd)?;
        let t = tx.open_table(tablas::ENTRADAS).map_err(bd)?;
        let mut encontrada: Option<EntradaHistorial> = None;
        if let Some(v) = t.get(clave).map_err(bd)? {
            encontrada = Some(serde_json::from_slice(v.value())?);
        } else if !clave.is_empty() {
            for fila in t.iter().map_err(bd)?.rev() {
                let (k, v) = fila.map_err(bd)?;
                let tarea = k.value().split_once('-').map_or("", |(_, t)| t);
                if tarea.starts_with(clave) {
                    encontrada = Some(serde_json::from_slice(v.value())?);
                    break;
                }
            }
        }
        let Some(mut e) = encontrada else {
            return Ok(None);
        };
        if e.registro.is_none() {
            e.registro = registro_en(&tx, &e.clave)?;
        }
        Ok(Some(e))
    }

    /// El registro completo de la entrada `clave`, si lo tiene (las de la
    /// versión 1 no).
    pub fn registro(&self, clave: &str) -> Result<Option<RegistroCopia>, ErrorHistorial> {
        let base = self.abrir()?;
        let tx = base.begin_read().map_err(bd)?;
        registro_en(&tx, clave)
    }

    /// Borra una entrada (y su manifiesto). `false` si no existía.
    pub fn borrar(&self, clave: &str) -> Result<bool, ErrorHistorial> {
        let base = self.abrir()?;
        let tx = base.begin_write().map_err(bd)?;
        let habia = {
            let mut t = tx.open_table(tablas::ENTRADAS).map_err(bd)?;
            t.remove(clave).map_err(bd)?.is_some()
        };
        tx.open_table(tablas::REGISTROS)
            .map_err(bd)?
            .remove(clave)
            .map_err(bd)?;
        tx.commit().map_err(bd)?;
        if habia {
            self.borrar_manifiestos(&[clave.to_owned()]);
        }
        Ok(habia)
    }

    /// Cuántas entradas se guardan como mucho.
    pub fn retencion(&self) -> Result<usize, ErrorHistorial> {
        let base = self.abrir()?;
        let tx = base.begin_write().map_err(bd)?;
        let r = retencion_en(&tx)?;
        tx.abort().map_err(bd)?;
        Ok(r)
    }

    /// Cambia la retención (mínimo 1) y borra las entradas más antiguas que
    /// sobren. Devuelve cuántas borró.
    pub fn fijar_retencion(&self, n: usize) -> Result<usize, ErrorHistorial> {
        let n = n.max(1);
        let base = self.abrir()?;
        let tx = base.begin_write().map_err(bd)?;
        {
            let mut meta = tx.open_table(tablas::META).map_err(bd)?;
            meta.insert("retencion", (n as u64).to_le_bytes().as_slice())
                .map_err(bd)?;
        }
        let podadas = podar(&tx)?;
        tx.commit().map_err(bd)?;
        self.borrar_manifiestos(&podadas);
        Ok(podadas.len())
    }

    /// Cuántos días se guardan las entradas (`None` = siempre). Por
    /// defecto, [`RETENCION_DIAS_POR_DEFECTO`].
    pub fn retencion_dias(&self) -> Result<Option<u32>, ErrorHistorial> {
        let base = self.abrir()?;
        let tx = base.begin_write().map_err(bd)?;
        let r = retencion_dias_en(&tx)?;
        tx.abort().map_err(bd)?;
        Ok(r)
    }

    /// Cambia la retención por días (`None` = siempre; `Some(0)` vale como
    /// un día) y borra las entradas que terminaron antes. Devuelve cuántas
    /// borró. Es lo que fijan los Ajustes con [`RETENCIONES_DIAS`].
    pub fn fijar_retencion_dias(&self, dias: Option<u32>) -> Result<usize, ErrorHistorial> {
        let valor = dias.map_or(0, |d| u64::from(d.max(1)));
        let base = self.abrir()?;
        let tx = base.begin_write().map_err(bd)?;
        {
            let mut meta = tx.open_table(tablas::META).map_err(bd)?;
            meta.insert("retencion_dias", valor.to_le_bytes().as_slice())
                .map_err(bd)?;
        }
        let podadas = podar(&tx)?;
        tx.commit().map_err(bd)?;
        self.borrar_manifiestos(&podadas);
        Ok(podadas.len())
    }

    /// Manifiesto guardado con la entrada, si lo hay y sigue en su sitio.
    pub fn ruta_manifiesto(&self, e: &EntradaHistorial) -> Option<PathBuf> {
        let nombre = e.manifiesto.as_ref()?;
        let ruta = self.carpeta_manifiestos().join(nombre);
        ruta.is_file().then_some(ruta)
    }

    /// Escribe el informe JSON de `e` en `carpeta` (y una copia del
    /// manifiesto, si lo tiene), como `copyza-informe-<clave>.json` y
    /// `.blake3`/`.sha256`.
    pub fn exportar(
        &self,
        e: &EntradaHistorial,
        carpeta: &Path,
    ) -> Result<Exportado, ErrorHistorial> {
        fs::create_dir_all(carpeta).map_err(io_en(carpeta))?;
        let base = carpeta.join(nombre_exportado(e));
        let json = base.with_extension("json");
        let mut informe = InformeExportado::from(e);
        // Las entradas de la lista (`cargar`, `buscar`) vienen sin registro.
        if informe.registro.is_none() && e.version_entrada >= 2 {
            informe.registro = self.registro(&e.clave)?;
        }
        let datos = serde_json::to_vec_pretty(&informe)?;
        escribir_atomico(&json, &datos)?;
        let manifiesto = match self.ruta_manifiesto(e) {
            Some(origen) => {
                let ext = origen.extension().map(|x| x.to_owned()).unwrap_or_default();
                let destino = base.with_extension(ext);
                fs::copy(&origen, &destino).map_err(io_en(&destino))?;
                Some(destino)
            }
            None => None,
        };
        Ok(Exportado { json, manifiesto })
    }

    /// Guarda el manifiesto de una entrada (antes de anotarla). Devuelve el
    /// nombre que va en [`EntradaHistorial::manifiesto`].
    pub fn guardar_manifiesto(
        &self,
        clave: &str,
        entradas: &[EntradaManifiesto],
    ) -> Result<Option<String>, ErrorHistorial> {
        let Some(primera) = entradas.first() else {
            return Ok(None);
        };
        let ext = match primera.huella.algoritmo() {
            Algoritmo::Blake3 => "blake3",
            Algoritmo::Sha256 => "sha256",
            _ => return Ok(None),
        };
        let carpeta = self.carpeta_manifiestos();
        fs::create_dir_all(&carpeta).map_err(io_en(&carpeta))?;
        let nombre = format!("{clave}.{ext}");
        let mut texto = Vec::new();
        if copyza_hash::manifiesto::escribir(&mut texto, entradas).is_err() {
            return Ok(None);
        }
        escribir_atomico(&carpeta.join(&nombre), &texto)?;
        Ok(Some(nombre))
    }

    fn borrar_manifiestos(&self, claves: &[String]) {
        if claves.is_empty() {
            return;
        }
        let carpeta = self.carpeta_manifiestos();
        for c in claves {
            for ext in ["blake3", "sha256"] {
                let _ = fs::remove_file(carpeta.join(format!("{c}.{ext}")));
            }
        }
    }

    /// Deja la base abierta (y por tanto ocupada para los demás) mientras
    /// viva el valor devuelto. Solo para los tests de varios procesos.
    #[cfg(feature = "pruebas")]
    pub fn ocupar(&self) -> Result<Ocupacion, ErrorHistorial> {
        Ok(Ocupacion(self.abrir()?))
    }
}

/// Base del historial abierta a propósito (ver [`Historial::ocupar`]).
#[cfg(feature = "pruebas")]
#[derive(Debug)]
pub struct Ocupacion(#[allow(dead_code, reason = "se guarda para tenerla abierta")] redb::Database);

fn retencion_en(tx: &redb::WriteTransaction) -> Result<usize, ErrorHistorial> {
    let meta = tx.open_table(tablas::META).map_err(bd)?;
    let r = meta
        .get("retencion")
        .map_err(bd)?
        .and_then(|v| <[u8; 8]>::try_from(v.value()).ok())
        .map(u64::from_le_bytes)
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(RETENCION_POR_DEFECTO);
    Ok(r.max(1))
}

fn retencion_dias_en(tx: &redb::WriteTransaction) -> Result<Option<u32>, ErrorHistorial> {
    let meta = tx.open_table(tablas::META).map_err(bd)?;
    let guardada = meta
        .get("retencion_dias")
        .map_err(bd)?
        .and_then(|v| <[u8; 8]>::try_from(v.value()).ok())
        .map(u64::from_le_bytes);
    Ok(match guardada {
        None => RETENCION_DIAS_POR_DEFECTO,
        Some(0) => None,
        Some(d) => Some(u32::try_from(d).unwrap_or(u32::MAX)),
    })
}

/// Inserta una entrada: sin el registro en `entradas`, y el registro (si lo
/// tiene) en `registros`.
fn insertar(tx: &redb::WriteTransaction, e: &EntradaHistorial) -> Result<(), ErrorHistorial> {
    let mut registros = tx.open_table(tablas::REGISTROS).map_err(bd)?;
    let json = match &e.registro {
        Some(r) => {
            registros
                .insert(e.clave.as_str(), serde_json::to_vec(r)?.as_slice())
                .map_err(bd)?;
            let ligera = EntradaHistorial {
                registro: None,
                ..e.clone()
            };
            serde_json::to_vec(&ligera)?
        }
        None => serde_json::to_vec(e)?,
    };
    let mut t = tx.open_table(tablas::ENTRADAS).map_err(bd)?;
    t.insert(e.clave.as_str(), json.as_slice()).map_err(bd)?;
    Ok(())
}

fn registro_en(
    tx: &redb::ReadTransaction,
    clave: &str,
) -> Result<Option<RegistroCopia>, ErrorHistorial> {
    let t = tx.open_table(tablas::REGISTROS).map_err(bd)?;
    Ok(match t.get(clave).map_err(bd)? {
        // Uno ilegible (dañado) no impide ver la entrada.
        Some(v) => serde_json::from_slice(v.value()).ok(),
        None => None,
    })
}

/// Lo único que hace falta leer de una entrada para podarla por días.
#[derive(Deserialize)]
struct SoloFin {
    fin_ms: i64,
}

/// Borra las entradas que sobran: las que terminaron antes de la retención
/// por días y, de las que quedan, las más antiguas que pasen de la
/// retención por número. Devuelve sus claves.
fn podar(tx: &redb::WriteTransaction) -> Result<Vec<String>, ErrorHistorial> {
    let retencion = retencion_en(tx)?;
    let corte = retencion_dias_en(tx)?.map(|d| ahora_ms().saturating_sub(i64::from(d) * MS_DIA));
    let mut t = tx.open_table(tablas::ENTRADAS).map_err(bd)?;
    let mut claves = Vec::new();
    // Por días. Van en orden de inicio, que casi es el de fin: se para en la
    // primera que se queda (una copia muy larga puede retrasar la poda de
    // las siguientes hasta la próxima vez).
    if let Some(corte) = corte {
        loop {
            let vieja = match t.first().map_err(bd)? {
                Some((k, v)) => {
                    let fin = serde_json::from_slice::<SoloFin>(v.value())
                        .map(|f| f.fin_ms)
                        .unwrap_or_else(|_| inicio_de_clave(k.value()));
                    fin < corte
                }
                None => false,
            };
            if !vieja {
                break;
            }
            match t.pop_first().map_err(bd)? {
                Some((k, _)) => claves.push(k.value().to_owned()),
                None => break,
            }
        }
    }
    // Por número.
    let mut sobran = usize::try_from(t.len().map_err(bd)?)
        .unwrap_or(usize::MAX)
        .saturating_sub(retencion);
    while sobran > 0 {
        match t.pop_first().map_err(bd)? {
            Some((k, _)) => claves.push(k.value().to_owned()),
            None => break,
        }
        sobran -= 1;
    }
    drop(t);
    if !claves.is_empty() {
        let mut r = tx.open_table(tablas::REGISTROS).map_err(bd)?;
        for c in &claves {
            r.remove(c.as_str()).map_err(bd)?;
        }
    }
    Ok(claves)
}

/// Inicio (ms desde 1970) de una clave `<inicio>-<tarea>`; 0 si no se lee.
fn inicio_de_clave(clave: &str) -> i64 {
    clave
        .split_once('-')
        .and_then(|(i, _)| i.parse().ok())
        .unwrap_or(0)
}

/// Escribe con temporal, `fsync` y renombrado: quien lea el fichero lo ve
/// entero o no lo ve.
fn escribir_atomico(ruta: &Path, datos: &[u8]) -> Result<(), ErrorHistorial> {
    let nombre = ruta
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temporal = ruta.with_file_name(format!(".{nombre}.{}.tmp", std::process::id()));
    let escribir = || -> io::Result<()> {
        let mut f = fs::File::create(&temporal)?;
        f.write_all(datos)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&temporal, ruta)
    };
    escribir().map_err(|e| {
        let _ = fs::remove_file(&temporal);
        io_en(ruta)(e)
    })
}

// ---- lo que llama el coordinador ----

/// Anota la tarea que acaba de terminar. Lo llama el coordinador justo antes
/// del evento `fin` (no al simular ni tras un corte). Nunca falla: si no se
/// puede ni anotar ni dejar pendiente, la copia termina igual.
pub(crate) fn anotar_tarea(
    prep: &crate::coordinador::Preparada,
    informe: &Informe,
    diario: Option<&Diario>,
    registro: Option<RegistroCopia>,
) {
    let Ok(historial) = Historial::para_diarios(prep.peticion.opciones.carpeta_diarios.as_deref())
    else {
        return;
    };
    let mut entrada =
        EntradaHistorial::nueva(&prep.peticion, informe, Entorno::actual(&prep.peticion));
    entrada.registro = registro;
    if prep.peticion.opciones.eventos_por_fichero
        && let Some(d) = diario
    {
        let lineas = manifiesto_del_diario(prep, d);
        entrada.manifiesto = historial
            .guardar_manifiesto(&entrada.clave, &lineas)
            .ok()
            .flatten();
    }
    let _ = historial.anotar(&entrada);
}

/// Huellas de los ficheros hechos que quedaron en el diario, con su ruta
/// relativa a la carpeta de destino, en orden.
fn manifiesto_del_diario(
    prep: &crate::coordinador::Preparada,
    d: &Diario,
) -> Vec<EntradaManifiesto> {
    let mut v = Vec::new();
    for (i, raiz) in prep.raices.iter().enumerate() {
        let Ok(indice) = u16::try_from(i) else { break };
        let Ok((ficheros, _)) = d.anotado_de_origen(indice) else {
            continue;
        };
        for (clave, estado) in ficheros {
            let EstadoFichero::Hecho {
                huella: Some(huella),
                nombre_final,
                ..
            } = estado
            else {
                continue;
            };
            let relativa = relativa_de_clave(clave.como_bytes());
            let destino = match nombre_final {
                Some(n) if n.0.is_absolute() => n.0,
                Some(n) => raiz.join(&relativa).with_file_name(n.0),
                None if relativa.as_os_str().is_empty() => raiz.clone(),
                None => raiz.join(&relativa),
            };
            let Ok(dentro) = destino.strip_prefix(&prep.base) else {
                continue;
            };
            v.push(EntradaManifiesto {
                ruta: bytes_con_barras(dentro),
                huella,
            });
        }
    }
    v.sort_by(|a, b| a.ruta.cmp(&b.ruta));
    v
}

/// Ruta relativa al origen desde los bytes de una `ClaveRuta` (índice de dos
/// bytes delante).
#[cfg(unix)]
fn relativa_de_clave(clave: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(std::ffi::OsStr::from_bytes(
        clave.get(2..).unwrap_or_default(),
    ))
}

/// En Windows la clave son unidades UTF-16 en big-endian y un byte `/` entre
/// componentes. Un `/` en el límite de una unidad se toma como separador (lo
/// que confunde los caracteres U+2F00–U+2FFF al principio de una unidad, que
/// no salen en nombres reales).
#[cfg(windows)]
fn relativa_de_clave(clave: &[u8]) -> PathBuf {
    use std::os::windows::ffi::OsStringExt;
    let bytes = clave.get(2..).unwrap_or_default();
    let mut ruta = PathBuf::new();
    let mut unidades: Vec<u16> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'/' {
            ruta.push(std::ffi::OsString::from_wide(&unidades));
            unidades.clear();
            i += 1;
        } else if i + 1 < bytes.len() {
            unidades.push(u16::from_be_bytes([bytes[i], bytes[i + 1]]));
            i += 2;
        } else {
            break;
        }
    }
    if !unidades.is_empty() {
        ruta.push(std::ffi::OsString::from_wide(&unidades));
    }
    ruta
}

#[cfg(not(any(unix, windows)))]
fn relativa_de_clave(clave: &[u8]) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(clave.get(2..).unwrap_or_default()).into_owned())
}

/// Ruta relativa como bytes con `/` entre componentes.
fn bytes_con_barras(relativa: &Path) -> Vec<u8> {
    let mut v = Vec::new();
    for (i, c) in relativa.components().enumerate() {
        if i > 0 {
            v.push(b'/');
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            v.extend_from_slice(c.as_os_str().as_bytes());
        }
        #[cfg(not(unix))]
        v.extend_from_slice(c.as_os_str().to_string_lossy().as_bytes());
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EstadoTarea, ResumenAcciones};

    fn informe(inicio_ms: i64, id: &str, resultado: Resultado) -> Informe {
        Informe {
            id_tarea: id.to_owned(),
            resultado,
            estado: EstadoTarea::Terminada,
            inicio_ms,
            duracion_ms: 1500,
            ficheros: 3,
            bytes: 3000,
            bytes_verificados: 3000,
            velocidad_media: 2000,
            acciones: ResumenAcciones::default(),
            avisos: 0,
            errores: Vec::new(),
        }
    }

    fn entrada(inicio_ms: i64, id: &str, origen: &str, destino: &str) -> EntradaHistorial {
        let p = Peticion {
            operacion: Operacion::Copiar,
            origenes: vec![PathBuf::from(origen)],
            destino: Destino::Carpeta(PathBuf::from(destino)),
            opciones: Opciones::default(),
        };
        EntradaHistorial::nueva(
            &p,
            &informe(inicio_ms, id, Resultado::Completada),
            Entorno::default(),
        )
    }

    #[test]
    fn la_clave_ordena_por_inicio() {
        let a = clave_de(&informe(999, "ffff", Resultado::Completada));
        let b = clave_de(&informe(1_000, "0000", Resultado::Completada));
        assert!(a < b, "{a} < {b}");
    }

    #[test]
    fn busca_por_palabras_sin_mayusculas_fechas_y_resultado() {
        let mut e3 = entrada(3_000, "c", "/datos/Música", "/media/USB");
        e3.informe.resultado = Resultado::Cancelada;
        let m = EnMemoria::nueva(vec![
            entrada(1_000, "a", "/home/ana/Fotos", "/media/usb"),
            entrada(2_000, "b", "/home/ana/Documentos", "/mnt/copia"),
            e3,
        ]);
        let claves = |f: &Filtro| -> Vec<String> {
            m.buscar(f)
                .into_iter()
                .map(|i| m.entradas()[i].informe.id_tarea.clone())
                .collect()
        };
        assert_eq!(claves(&Filtro::default()), ["c", "b", "a"]);
        assert_eq!(claves(&Filtro::texto("USB")), ["c", "a"]);
        assert_eq!(claves(&Filtro::texto("ana usb")), ["a"]);
        assert_eq!(claves(&Filtro::texto("música")), ["c"]);
        assert_eq!(claves(&Filtro::texto("MÚSICA")), ["c"]);
        let f = Filtro {
            desde_ms: Some(1_500),
            hasta_ms: Some(3_000),
            ..Filtro::default()
        };
        assert_eq!(claves(&f), ["b"]);
        let f = Filtro {
            resultados: vec![Resultado::Cancelada],
            ..Filtro::default()
        };
        assert_eq!(claves(&f), ["c"]);
        let f = Filtro {
            limite: Some(2),
            ..Filtro::default()
        };
        assert_eq!(claves(&f), ["c", "b"]);
    }

    #[test]
    fn recorta_los_errores_y_guarda_el_total() {
        let mut i = informe(1, "a", Resultado::CompletadaConErrores);
        let error = crate::ErrorCopia {
            ruta: RutaEvento(PathBuf::from("/x")),
            destino: None,
            etapa: crate::Etapa::Copia,
            tipo: crate::TipoError::Otro,
            motivo_nombre: None,
            operacion: None,
            causa: "c".to_owned(),
            codigo_so: None,
            sugerencia: crate::Sugerencia::para(crate::TipoError::Otro),
            reintentable: false,
            intentos: 1,
        };
        i.errores = vec![error; MAX_ERRORES + 5];
        let p = Peticion {
            operacion: Operacion::Copiar,
            origenes: vec![PathBuf::from("/o")],
            destino: Destino::Ruta(PathBuf::from("/d")),
            opciones: Opciones::default(),
        };
        let e = EntradaHistorial::nueva(&p, &i, Entorno::default());
        assert_eq!(e.informe.errores.len(), MAX_ERRORES);
        assert_eq!(e.errores_total, (MAX_ERRORES + 5) as u64);
        assert!(!e.peticion.dentro_de_destino);
    }

    #[cfg(unix)]
    #[test]
    fn relativa_desde_la_clave() {
        let c = crate::ClaveRuta::nueva(3, Path::new("a/b c/d.txt"));
        assert_eq!(relativa_de_clave(c.como_bytes()), Path::new("a/b c/d.txt"));
        assert_eq!(bytes_con_barras(Path::new("x/y")), b"x/y");
    }
}
