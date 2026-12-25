// SPDX-License-Identifier: GPL-3.0-or-later

use std::path::PathBuf;

use copyza_hash::Algoritmo;
use copyza_io::OpcionesMetadatos;
use serde::{Deserialize, Serialize};

use crate::PoliticaConflictos;

/// Copiar o mover.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Operacion {
    /// Copiar.
    #[default]
    Copiar,
    /// Mover: renombrar en el mismo volumen; copiar, verificar y borrar el
    /// origen entre volúmenes.
    Mover,
    /// Solo verificar (`Motor::verificar`). Sale en el evento `inicio`; no es
    /// válido en una [`Peticion`].
    Verificar,
}

/// Dónde acaba lo copiado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Destino {
    /// Cada origen se copia **dentro** de esta carpeta con su nombre
    /// (`cp -t carpeta a b c`). Se crea si no existe.
    Carpeta(PathBuf),
    /// Un único origen se copia **como** esta ruta (`cp a b`). Con más de un
    /// origen es `PeticionInvalida`.
    Ruta(PathBuf),
}

/// Qué comprobar del destino.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verificacion {
    /// No releer nada. Permite la copia en el núcleo.
    Ninguna,
    /// Por defecto. Flujo propio: hash del origen al leer y relectura sin
    /// caché del destino. Clonados y renombrados: solo tamaño (el sistema de
    /// ficheros garantiza el contenido).
    #[default]
    Normal,
    /// Como `Normal`, pero también relee clonados (origen y destino).
    Completa,
}

/// Cuándo hacer `fsync`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sincronizacion {
    /// La de la Fase 1: `fsync` de cada fichero antes de verificarlo y
    /// renombrarlo, y de cada carpeta antes de anotar en el diario.
    PorFichero,
    /// Por defecto desde la Fase 2: los temporales se sincronizan por grupos
    /// (`syncfs` en Linux; `fsync` + un `F_FULLFSYNC` en macOS) antes de
    /// verificarlos y renombrarlos, y los renombrados con la sincronización
    /// siguiente. Mismas garantías que `PorFichero`. Donde no se puede
    /// (Windows, FUSE, red) funciona como `PorFichero`.
    #[default]
    Agrupada,
}

/// Cómo copiar los datos de cada fichero (`--estrategia`). Es una opción
/// avanzada, sobre todo para medir: con [`Self::Auto`] el planificador elige
/// según §2.4 de `docs/diseno/fase1.md`.
///
/// Una estrategia forzada se respeta para todo fichero que se copia, salvo al
/// mover dentro del mismo volumen, que siempre es un renombrado. Si la forzada
/// no es posible para una pareja de volúmenes (clonar entre volúmenes
/// distintos o en un sistema de ficheros sin clonado; copia en el núcleo no
/// disponible), esos ficheros se copian con flujo propio y el evento
/// `estrategia` lo dice con el motivo `forzada_no_posible`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum EstrategiaPedida {
    /// Por defecto: clonar si se puede; si no, copia en el núcleo sin
    /// verificación o flujo propio.
    #[default]
    Auto,
    /// Siempre clonar (CoW).
    Clonar,
    /// Siempre copia en el núcleo (`copy_file_range`, `fcopyfile`,
    /// `CopyFile2`). Ojo: en el mismo Btrfs o XFS el núcleo puede convertirla
    /// en un clonado.
    EnNucleo,
    /// Siempre flujo propio (lectura única con hash): nunca clona ni usa la
    /// copia en el núcleo.
    Flujo,
}

/// Leer el origen en el orden físico de sus datos en el disco (Fase 2, §3.7
/// de `docs/diseno/fase2.md`): el planificador retiene una ventana de
/// ficheros y la suelta ordenada por la posición de sus datos.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum OrdenFisico {
    /// Por defecto: solo si el origen es un disco giratorio (HDD).
    #[default]
    Auto,
    /// Siempre.
    Si,
    /// Nunca.
    No,
}

// --- R1: cola viva (rediseño §2.1) ---

/// En qué orden salen los ficheros grandes de la cola (`--orden`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum OrdenCola {
    /// Por defecto: de mayor a menor tamaño. Cada ejecutor toma el mayor de
    /// lo que haya en la cola en ese momento (no espera al fin del escaneo).
    #[default]
    Peso,
    /// En el orden en que los ve el escáner (el de antes del rediseño; en un
    /// HDD, el orden físico).
    Origen,
}

/// Tamaño por defecto desde el que un fichero va a la cola de grandes.
pub const UMBRAL_PEQUENO: u64 = 1 << 20;

// --- fin R1 ---

/// Qué hacer con los enlaces simbólicos del origen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Enlaces {
    /// Por defecto: copiarlos como enlaces, con el mismo objetivo.
    #[default]
    Copiar,
    /// Seguirlos y copiar a lo que apuntan (con detección de bucles).
    Seguir,
}

/// Reintentos de errores reintentables.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PoliticaReintentos {
    /// Intentos totales, contando el primero.
    pub intentos: u32,
    /// Espera antes del segundo intento; se multiplica por 4 en cada uno
    /// (500 ms, 2 s, 8 s).
    pub espera_inicial_ms: u64,
}

impl Default for PoliticaReintentos {
    fn default() -> Self {
        Self {
            intentos: 3,
            espera_inicial_ms: 500,
        }
    }
}

/// Opciones de una copia. Se guardan en el diario (JSON) para reanudar con
/// las mismas.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Opciones {
    /// Qué verificar.
    pub verificacion: Verificacion,
    /// Algoritmo de hash de la verificación.
    pub algoritmo: Algoritmo,
    /// Qué hacer si el destino ya existe.
    pub conflictos: PoliticaConflictos,
    /// Qué metadatos copiar.
    pub metadatos: OpcionesMetadatos,
    /// Enlaces simbólicos.
    pub enlaces: Enlaces,
    /// Hilos ejecutores; 0 = automático (8 en la Fase 1).
    pub hilos: u32,
    /// Hilos verificadores; 0 = automático (la mitad de los ejecutores, al
    /// menos 1).
    pub hilos_verificacion: u32,
    /// Cuándo hacer `fsync`.
    pub sincronizacion: Sincronizacion,
    /// Cómo copiar los datos: automático o una estrategia forzada.
    pub estrategia: EstrategiaPedida,
    /// Orden físico de lectura (Fase 2; aún sin efecto).
    pub orden_fisico: OrdenFisico,
    /// Modo discreto: prioridad baja de E/S y de CPU en todos los hilos del
    /// motor y, si el planificador de E/S del disco la ignora, freno cuando
    /// otro programa lee del mismo disco (§3.8 de `docs/diseno/fase2.md`).
    pub discreto: bool,
    /// Límite de velocidad de copia en bytes por segundo; `None` = sin
    /// límite. Se aplica siempre; con `discreto`, es también la velocidad a
    /// la que se baja cuando hay competencia (sin él, el 30 % de lo medido
    /// sin competencia).
    pub limite_bytes_s: Option<u64>,
    /// Reintentos.
    pub reintentos: PoliticaReintentos,
    /// Emitir `plan` y `fichero_terminado` por cada fichero (para
    /// `--json --detalle`, manifiestos e interfaces de nivel 3). Por defecto
    /// solo hay progreso agregado.
    pub eventos_por_fichero: bool,
    /// Calcular la huella de todo fichero que acaba en el destino aunque la
    /// verificación no la necesite: clonados sin `Verificacion::Completa`,
    /// copias en el núcleo y renombrados (mover en el mismo volumen). Se lee
    /// el destino ya escrito (con caché: no es una verificación) y la huella
    /// sale en `fichero_terminado` y en el diario. Es para manifiestos; sin
    /// ella esas huellas faltan y el consumidor tiene que leer el destino.
    /// Los renombrados se hashean en el planificador, así que con muchos
    /// ficheros grandes en el mismo volumen el movimiento deja de ser
    /// instantáneo.
    pub calcular_huellas: bool,
    /// Cada cuánto se emite `progreso`, en milisegundos.
    pub intervalo_progreso_ms: u64,
    /// Solo escanear y planificar (vista previa): no escribe nada en el
    /// destino ni crea diario.
    pub simular: bool,
    /// En la vista previa (`simular`), confirmar los idénticos comparando
    /// el contenido de los dos lados (lee todo lo que tiene el mismo tamaño:
    /// caro). Sin ella, un fichero con el mismo tamaño y la misma fecha de
    /// modificación cuenta como idéntico probable sin leer nada. Fase 3.
    pub comparar_en_vista_previa: bool,
    /// Carpeta de los diarios; `None` = [`crate::carpeta_diarios_por_defecto`].
    /// No se guarda en el diario.
    #[serde(skip)]
    pub carpeta_diarios: Option<PathBuf>,
    // --- R1: cola viva (rediseño §2.1-§2.4) ---
    /// Orden de la cola de grandes.
    pub orden_cola: OrdenCola,
    /// Los ficheros de menos de este tamaño forman el grupo de pequeños, que
    /// se copia por lotes en paralelo con los grandes (por defecto 1 MiB).
    /// Con 0, todos van a la cola de grandes.
    pub umbral_pequeno: u64,
    /// Emitir el evento `cola` (instantánea de la cola, cuando cambia y como
    /// mucho cada 250 ms). La GUI lo pide siempre; la CLI, con `--cola`.
    pub eventos_cola: bool,
    // --- fin R1 ---
    // --- Fase 6: optimizador adaptativo ---
    /// El bucle de control ajusta hilos y tamaño de bloque midiendo (por
    /// defecto, sí). Sin él, la copia usa el perfil del hardware entero; el
    /// reparto de hilos entre copias y el ajuste por batería siguen.
    pub optimizar: bool,
    // --- fin Fase 6 ---
}

impl Default for Opciones {
    fn default() -> Self {
        Self {
            verificacion: Verificacion::default(),
            algoritmo: Algoritmo::default(),
            conflictos: PoliticaConflictos::default(),
            metadatos: OpcionesMetadatos::default(),
            enlaces: Enlaces::default(),
            hilos: 0,
            hilos_verificacion: 0,
            sincronizacion: Sincronizacion::default(),
            estrategia: EstrategiaPedida::default(),
            orden_fisico: OrdenFisico::default(),
            discreto: false,
            limite_bytes_s: None,
            reintentos: PoliticaReintentos::default(),
            eventos_por_fichero: false,
            calcular_huellas: false,
            intervalo_progreso_ms: 100,
            simular: false,
            comparar_en_vista_previa: false,
            carpeta_diarios: None,
            // --- R1 ---
            orden_cola: OrdenCola::default(),
            umbral_pequeno: UMBRAL_PEQUENO,
            eventos_cola: false,
            // --- fin R1 ---
            optimizar: true,
        }
    }
}

/// Una copia o un movimiento. El diario la guarda con las rutas en bytes
/// nativos (ver `docs/diseno/fase1.md`, §4), no como JSON de `PathBuf`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peticion {
    /// Copiar o mover.
    pub operacion: Operacion,
    /// Ficheros o carpetas de origen.
    pub origenes: Vec<PathBuf>,
    /// Destino.
    pub destino: Destino,
    /// Opciones.
    pub opciones: Opciones,
}

/// Contra qué se verifica en `copyza verify`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Referencia {
    /// Otra carpeta o fichero: se comparan los hashes de los dos lados.
    Ruta(PathBuf),
    /// Un manifiesto `.blake3` o `.sha256`.
    Manifiesto(PathBuf),
}

/// Verificación sin copia (`copyza verify`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeticionVerificacion {
    /// Referencia.
    pub referencia: Referencia,
    /// Qué se verifica.
    pub objetivo: PathBuf,
    /// Algoritmo (con manifiesto, el del manifiesto).
    pub algoritmo: Algoritmo,
    /// Hilos lectores; 0 = automático.
    pub hilos: u32,
}
