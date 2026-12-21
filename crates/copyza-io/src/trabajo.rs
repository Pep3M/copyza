// SPDX-License-Identifier: GPL-3.0-or-later

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::{ErrorIo, InformeMetadatos, OpcionesMetadatos};

/// Identificador de un trabajo dentro de un lote. Lo asigna el motor; el
/// backend solo lo devuelve en las llamadas al observador.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct IdTrabajo(pub u64);

/// Cómo mover los datos de un fichero. La elige el planificador de copyza-core.
///
/// `Clonar` y `EnNucleo` **degradan solos** a `Flujo` si el sistema responde
/// que no los admite (EOPNOTSUPP, EXDEV, EINVAL…): el resultado dice qué vía se
/// usó de verdad ([`Hecho::via`]). Renombrar no está aquí: es una sola llamada
/// de [`crate::SistemaFicheros::renombrar`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Estrategia {
    /// CoW: FICLONE, clonefile, FSCTL_DUPLICATE_EXTENTS_TO_FILE.
    Clonar,
    /// Copia en el núcleo: copy_file_range, fcopyfile, CopyFile2.
    EnNucleo,
    /// Lectura y escritura propias, con los trozos entregados al observador.
    /// `directo` pide E/S sin caché en la escritura (no recomendado en Btrfs).
    Flujo {
        /// Escritura con O_DIRECT / NO_BUFFERING.
        directo: bool,
    },
}

/// Un fichero que copiar a un temporal.
#[derive(Debug, Clone)]
pub struct Trabajo {
    /// Identificador para el observador.
    pub id: IdTrabajo,
    /// Fichero de origen.
    pub origen: PathBuf,
    /// Ruta del **temporal** de destino, en la misma carpeta que el destino
    /// final. Es propiedad de la tarea: si existe (resto de un corte), el
    /// backend lo sustituye.
    pub destino: PathBuf,
    /// Tamaño según el escaneo. Si al abrir o al terminar no coincide, el
    /// resultado es [`ErrorIo::OrigenCambiado`].
    pub tamano: u64,
    /// Estrategia pedida.
    pub estrategia: Estrategia,
    /// Si `true`, el backend entrega los datos al observador ([`Observador::trozo`]
    /// y [`Observador::hueco`]) también cuando degrada de `Clonar`/`EnNucleo` a
    /// `Flujo`. En `Flujo` se entregan siempre.
    pub entregar_datos: bool,
    /// `fsync` (o `F_FULLFSYNC`, `FlushFileBuffers`) del temporal antes de
    /// llamar a [`Observador::terminado`].
    pub sincronizar: bool,
    /// Conservar los huecos de un fichero disperso (SEEK_DATA/SEEK_HOLE,
    /// FSCTL_QUERY_ALLOCATED_RANGES).
    pub conservar_huecos: bool,
    /// Modo discreto: en el flujo, no dejar más de unos MiB del temporal
    /// pendientes de llegar al disco (en Linux, `sync_file_range` cada
    /// pocos MiB, esperando al tramo anterior). Así la escritura sale
    /// repartida al ritmo de la copia, y no en una ráfaga al sincronizar un
    /// fichero grande que quita el disco a otros programas. No sustituye a
    /// [`Trabajo::sincronizar`] ni a la sincronización de volumen: solo
    /// reparte la escritura (no hace duraderos los metadatos). En otros
    /// sistemas no hace nada.
    pub escritura_suave: bool,
    /// Metadatos que el backend **puede** aplicar al temporal sobre los
    /// descriptores ya abiertos (`fchmod`, `futimens`, `fsetxattr`…), sin
    /// volver a buscar las rutas (Fase 2, §3.3). Si los aplica, lo dice con
    /// [`Observador::metadatos`] antes de `terminado`; si no (otro sistema,
    /// o un modo que impediría releer el temporal para verificarlo), quien
    /// llama los aplica por ruta como en la Fase 1. `None`: no aplicar nada.
    pub metadatos: Option<OpcionesMetadatos>,
}

/// Un fichero que solo leer: verificación del destino o comparación de
/// conflictos. Los datos van al observador igual que en una copia.
#[derive(Debug, Clone)]
pub struct Lectura {
    /// Identificador para el observador.
    pub id: IdTrabajo,
    /// Fichero que leer.
    pub ruta: PathBuf,
    /// Tamaño esperado. Si el fichero es distinto, error `OrigenCambiado`.
    pub tamano: u64,
    /// Leer sin pasar por la caché del sistema (O_DIRECT, F_NOCACHE,
    /// FILE_FLAG_NO_BUFFERING). Si el sistema de ficheros no lo admite, el
    /// backend lee con caché tras intentar expulsarla y lo dice en [`Hecho::via`].
    pub sin_cache: bool,
}

/// Qué hizo el backend de verdad.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Via {
    /// Clonado CoW: no se leyó ni escribió nada.
    Clonado,
    /// Copia en el núcleo.
    EnNucleo,
    /// Flujo propio con caché.
    Flujo,
    /// Flujo propio con escritura directa.
    FlujoDirecto,
    /// Lectura sin caché garantizada.
    LecturaSinCache,
    /// Lectura con caché: se pidió sin caché y no se pudo (tmpfs, FUSE…) o no
    /// se pidió. Tras `fadvise(DONTNEED)` si se pidió.
    LecturaConCache,
}

/// Resultado correcto de un trabajo o una lectura.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hecho {
    /// Bytes copiados o leídos (el tamaño lógico, huecos incluidos).
    pub bytes: u64,
    /// Vía usada.
    pub via: Via,
    /// `true` si el observador recibió todos los datos (trozos y huecos) en
    /// orden, así que su hash vale.
    pub datos_entregados: bool,
    /// `true` si el destino quedó sincronizado con el disco.
    pub sincronizado: bool,
    /// Tamaño del destino escrito, si el backend lo sabe sin preguntar otra
    /// vez al sistema de ficheros: medido sobre el descriptor (copia en el
    /// núcleo), por ruta justo después de escribirlo (clonado y núcleo en
    /// macOS y Windows) o, en el clonado de Linux, el del origen (ver
    /// `copiar_uno`). `None` en las lecturas, en el flujo y si no se sabe: el
    /// motor lo mira con `estado` antes de renombrar.
    pub tamano_destino: Option<u64>,
}

/// Respuesta del observador tras cada trozo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    /// Seguir.
    Seguir,
    /// Abandonar este fichero: el backend borra el temporal y llama a
    /// `terminado` con [`ErrorIo::Cancelado`]. Sigue con el resto del lote
    /// (cada uno recibirá también `Cancelar` si el motor está cancelando).
    Cancelar,
}

/// Lo que pasa con cada trozo leído: hash, progreso y pausa, en orden.
///
/// Reglas que el backend tiene que cumplir:
/// - `trozo` y `hueco` de un mismo trabajo llegan **en orden de
///   desplazamiento** y sin solaparse; juntos cubren `[0, tamaño)` si el
///   resultado tiene `datos_entregados = true`.
/// - `trozo` se llama **antes** de reutilizar el buffer.
/// - Cada trabajo del lote termina con exactamente una llamada a `terminado`.
/// - Todo ocurre en el hilo que llamó a `copiar_lote`/`leer_lote`.
///
/// La pausa se implementa en el observador: bloquea dentro de `trozo` hasta
/// que se reanuda. Por eso el backend no debe tener cerrojos tomados al llamar.
pub trait Observador {
    /// Datos leídos en `[desplazamiento, desplazamiento + datos.len())`.
    fn trozo(&mut self, id: IdTrabajo, desplazamiento: u64, datos: &[u8]) -> Control;

    /// Hueco de `longitud` bytes a cero en un fichero disperso.
    fn hueco(&mut self, id: IdTrabajo, desplazamiento: u64, longitud: u64) -> Control;

    /// Fin del trabajo, bien o mal.
    fn terminado(&mut self, id: IdTrabajo, resultado: Result<Hecho, ErrorIo>);

    /// El backend aplicó al temporal los metadatos pedidos en
    /// [`Trabajo::metadatos`] (con lo que no se pudo en `informe`). Llega
    /// antes de `terminado` y solo si el resultado es correcto. Por defecto
    /// se ignora: quien no lo recoja los vuelve a aplicar por ruta, que da el
    /// mismo resultado.
    fn metadatos(&mut self, id: IdTrabajo, informe: InformeMetadatos) {
        let _ = (id, informe);
    }

    /// El flujo propio tardó `duracion` en escribir en el destino el último
    /// trozo entregado. Llega después de su `trozo`. Sirve para repartir el
    /// tiempo entre leer y escribir («qué limita la copia», Fase 3); por
    /// defecto se ignora. Los backends que no lo midan no lo llaman.
    fn escrito(&mut self, id: IdTrabajo, duracion: std::time::Duration) {
        let _ = (id, duracion);
    }
}
