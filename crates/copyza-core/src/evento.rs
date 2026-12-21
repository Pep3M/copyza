// SPDX-License-Identifier: GPL-3.0-or-later

//! Catálogo de eventos. Es la única salida del motor: la CLI (humana o
//! `--json`) y la GUI consumen exactamente esto.
//!
//! Serialización JSON estable, una línea por evento:
//!
//! ```json
//! {"v":1,"seq":42,"ms":1234,"tipo":"progreso","fase":"copiando",...}
//! ```
//!
//! Reglas de compatibilidad (ver `docs/diseno/fase1.md`, §7):
//! - `v` es [`VERSION_EVENTOS`]. Añadir campos o tipos nuevos **no** cambia la
//!   versión: los consumidores ignoran lo que no conocen. Quitar o renombrar un
//!   campo, cambiar su tipo o su significado sí la cambia.
//! - Nombres en `snake_case`, en español y sin tildes (`tamano`).
//! - Bytes como enteros, tiempos en milisegundos, velocidades en bytes/s.

use std::path::Path;

use serde::{Deserialize, Serialize};

use copyza_hash::Huella;
use copyza_io::{ClaseDisco, DiscoFisico, SistemaFicheros, TipoSistemaFicheros};

use crate::{
    Accion, Decision, ErrorCopia, IdConflicto, Informe, MotivoEstrategia, Operacion, Resolucion,
    RutaEvento,
};

/// Versión del formato de eventos.
pub const VERSION_EVENTOS: u32 = 1;

/// Un evento con su sobre: versión, número de secuencia y tiempo.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Evento {
    /// Siempre [`VERSION_EVENTOS`].
    pub v: u32,
    /// Secuencia desde 0, sin huecos salvo en `progreso` (que se puede
    /// descartar si el consumidor va lento).
    pub seq: u64,
    /// Milisegundos desde el inicio de la tarea.
    pub ms: u64,
    /// Contenido.
    #[serde(flatten)]
    pub cuerpo: CuerpoEvento,
}

impl Evento {
    /// Una línea de JSON, sin salto de línea final.
    pub fn a_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }
}

/// Estado de una tarea.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EstadoTarea {
    /// Trabajando.
    EnCurso,
    /// Pausada por el usuario.
    Pausada,
    /// Pausada sola porque el destino se llenó.
    SinEspacio,
    /// Todo lo demás está hecho; faltan respuestas a conflictos pendientes.
    EsperandoDecisiones,
    /// Cancelando: abandonando lo que está en curso y borrando temporales.
    Cancelando,
    /// Cancelada (reanudable).
    Cancelada,
    /// Terminada (con o sin errores).
    Terminada,
    /// Fallida por un error de la tarea entera.
    Fallida,
    /// Esperando a que otra tarea suelte un disco HDD o USB que las dos usan
    /// (Fase 2, §3.5). Solo antes de empezar a copiar; nunca se anota en el
    /// diario.
    EnCola,
}

/// Fase de la copia, para la barra de nivel 0-1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fase {
    /// Preparando: comprobaciones previas, diario, carpetas raíz.
    Preparando,
    /// Copiando (el escaneo puede seguir en paralelo: ver `total_definitivo`).
    Copiando,
    /// Solo quedan verificaciones.
    Verificando,
    /// Metadatos de carpetas, borrado de orígenes y cierre del diario.
    Terminando,
}

/// Métricas internas (nivel 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MetricasMotor {
    /// Entradas esperando entre escáner y planificador.
    pub cola_escaneo: u32,
    /// Lotes esperando a un ejecutor.
    pub cola_ejecucion: u32,
    /// Ficheros escritos esperando verificación.
    pub cola_verificacion: u32,
    /// Registros esperando a confirmarse en el diario.
    pub cola_diario: u32,
    /// Ejecutores ocupados / totales.
    pub ejecutores_activos: u32,
    /// Ejecutores totales.
    pub ejecutores: u32,
    /// Verificadores ocupados.
    pub verificadores_activos: u32,
    /// Verificadores totales.
    pub verificadores: u32,
    /// Ficheros escritos esperando a que su grupo se sincronice (solo con
    /// sincronización agrupada).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cola_sincronizacion: Option<u32>,
}

/// Progreso agregado. Se emite cada `intervalo_progreso_ms`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Progreso {
    /// Fase.
    pub fase: Fase,
    /// Bytes ya escritos (o clonados, o renombrados) en el destino.
    pub bytes_hechos: u64,
    /// Bytes totales conocidos hasta ahora.
    pub bytes_total: u64,
    /// Ficheros terminados (copiados, saltados o fallidos).
    pub ficheros_hechos: u64,
    /// Ficheros totales conocidos hasta ahora.
    pub ficheros_total: u64,
    /// `false` mientras el escáner no ha terminado: los totales pueden crecer.
    pub total_definitivo: bool,
    /// Bytes ya verificados sin caché.
    pub bytes_verificados: u64,
    /// Velocidad suavizada (media móvil exponencial de ~5 s), bytes/s.
    pub velocidad: u64,
    /// Segundos restantes estimados; ausente si no hay estimación honesta
    /// («calculando…»).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restante_s: Option<u64>,
    /// Fichero que se está copiando (uno cualquiera de los activos).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fichero_actual: Option<RutaEvento>,
    /// Errores hasta ahora.
    pub errores: u64,
    /// Conflictos esperando decisión.
    pub conflictos_pendientes: u64,
    /// Nivel 3.
    pub motor: MetricasMotor,
}

/// Datos de un lado de un conflicto.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatosLado {
    /// Tamaño.
    pub tamano: u64,
    /// Modificación en milisegundos desde 1970 (UTC), si se conoce.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modificado_ms: Option<i64>,
}

/// Tipo de aviso (no es un error: el fichero se copió).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum TipoAviso {
    /// No se pudieron copiar algunos metadatos.
    MetadatosParciales,
    /// La verificación tuvo que leer con caché (tmpfs, FUSE, macOS…).
    VerificacionConCache,
    /// Lo que hay que copiar supera el espacio libre del destino.
    EspacioJusto,
    /// Entrada especial (FIFO, socket, dispositivo) saltada.
    EntradaEspecialSaltada,
    /// Al reanudar se encontró un destino sin confirmar y se comparó.
    ReanudacionComparada,
    /// Al reanudar, un fichero anotado como hecho falta en el destino o tiene
    /// otro tamaño (alguien lo tocó): se vuelve a copiar.
    DestinoModificado,
    /// Sincronizar el volumen de destino tardó más de 2 s (otro programa
    /// escribe mucho en el mismo sistema de ficheros): el grupo siguiente se
    /// sincroniza fichero a fichero.
    SincronizacionLenta,
    /// La escritura en el destino cayó por debajo de la mitad de lo que iba
    /// durante 5 s o más, tras al menos 1 GiB (caché SLC agotada de un SSD
    /// QLC/TLC o de una memoria USB). El texto lleva la velocidad antes y
    /// después. Sale una vez por tarea. Nivel 2 de la interfaz.
    CaidaVelocidad,
}

/// Contenido de un evento. En JSON, el campo `tipo` dice la variante.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "tipo", rename_all = "snake_case")]
#[non_exhaustive]
pub enum CuerpoEvento {
    /// Primer evento de toda tarea.
    Inicio {
        /// Identificador de la tarea (16 dígitos hex).
        id_tarea: String,
        /// Copiar o mover.
        operacion: Operacion,
        /// Orígenes.
        origenes: Vec<RutaEvento>,
        /// Destino (carpeta o ruta).
        destino: RutaEvento,
        /// `true` si viene de un diario.
        reanudada: bool,
        /// Backend de E/S.
        backend: String,
        /// Hilos ejecutores.
        hilos: u32,
        /// Ruta del diario (ausente al simular).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        diario: Option<RutaEvento>,
        /// Discos físicos de cada origen, en el orden de `origenes`
        /// (Fase 2, §3.4). Ausente si no se detectaron (al verificar).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        discos_origenes: Vec<DiscosRuta>,
        /// Discos físicos del destino (Fase 2, §3.4).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        discos_destino: Option<DiscosRuta>,
    },
    /// Avance del escaneo (cada ~250 ms y al terminar).
    Escaneo {
        /// Ficheros vistos.
        ficheros: u64,
        /// Carpetas vistas.
        carpetas: u64,
        /// Bytes vistos.
        bytes: u64,
        /// `true` en el último.
        terminado: bool,
    },
    /// Una decisión de estrategia por pareja de volúmenes (la primera vez y
    /// cuando cambia, p. ej. si el clonado falla).
    Estrategia {
        /// Acción elegida.
        accion: Accion,
        /// Por qué.
        motivo: MotivoEstrategia,
        /// Frase para el usuario.
        texto: String,
        /// Clase del disco más lento del origen de la pareja (Fase 2,
        /// §3.4), si se sabe.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        clase_origen: Option<ClaseDisco>,
        /// Clase del disco más lento del destino de la pareja, si se sabe.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        clase_destino: Option<ClaseDisco>,
    },
    /// Plan de un fichero (solo con `eventos_por_fichero` o `simular`).
    Plan {
        /// Origen.
        ruta: RutaEvento,
        /// Destino final.
        destino: RutaEvento,
        /// Acción.
        accion: Accion,
        /// Tamaño.
        tamano: u64,
    },
    /// Progreso agregado.
    Progreso(Progreso),
    /// Un fichero terminado bien (solo con `eventos_por_fichero`).
    FicheroTerminado {
        /// Origen.
        ruta: RutaEvento,
        /// Destino final.
        destino: RutaEvento,
        /// Acción hecha de verdad (un clonado degradado sale como `flujo`).
        accion: Accion,
        /// Bytes.
        tamano: u64,
        /// Huella del contenido que quedó en el destino (la del origen al
        /// leerlo, que la verificación comprueba contra el destino), con el
        /// algoritmo de las opciones. Siempre en el flujo propio; en clonados,
        /// copias en el núcleo y renombrados solo si se calculó: con
        /// `Verificacion::Completa` (clonados) o con `Opciones::calcular_huellas`
        /// (todos, leyendo el destino). Si falta, quien la necesite (un
        /// manifiesto) tiene que leer el destino.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        huella: Option<Huella>,
        /// `true` si el destino se releyó sin caché y coincide.
        verificado: bool,
    },
    /// Conflicto resuelto por la política sin preguntar.
    ConflictoResuelto {
        /// Origen.
        ruta: RutaEvento,
        /// Destino existente.
        destino: RutaEvento,
        /// Cómo se resolvió (`saltar` también para los idénticos).
        resolucion: Resolucion,
        /// `true` si eran idénticos por hash.
        identicos: bool,
        /// Huella del fichero que quedó en el destino cuando son idénticos
        /// (se calculó al compararlos). Ausente en los demás casos y en
        /// enlaces simbólicos idénticos. Campo añadido sin cambiar
        /// [`VERSION_EVENTOS`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        huella: Option<Huella>,
        /// Con `conservar_ambos`, el nombre alternativo (`foto (1).jpg`) que
        /// ya existía idéntico al origen y se toma como hecho; `destino` sigue
        /// siendo el que causó el conflicto. Ausente en los demás casos.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        nombre_final: Option<RutaEvento>,
    },
    /// Conflicto que espera una [`Decision`] por el mando.
    ConflictoPendiente {
        /// Identificador para responder.
        id: IdConflicto,
        /// Origen.
        ruta: RutaEvento,
        /// Destino existente.
        destino: RutaEvento,
        /// Datos del origen.
        origen: DatosLado,
        /// Datos del destino.
        existente: DatosLado,
    },
    /// Respuesta aplicada a un conflicto pendiente.
    ConflictoDecidido {
        /// Conflicto.
        id: IdConflicto,
        /// Decisión.
        decision: Decision,
        /// `true` si se aplica a todos los pendientes y futuros.
        para_todos: bool,
    },
    /// Un error reintentable: se volverá a intentar tras `espera_ms`.
    Reintento {
        /// Intento que viene (2, 3…).
        intento: u32,
        /// Espera.
        espera_ms: u64,
        /// Error que lo causó.
        error: ErrorCopia,
    },
    /// Error definitivo de un fichero. La copia sigue. Va anidado porque
    /// `ErrorCopia` tiene su propio campo `tipo`, que chocaría con la etiqueta.
    Error {
        /// El error.
        error: ErrorCopia,
    },
    /// Aviso.
    Aviso {
        /// Tipo.
        aviso: TipoAviso,
        /// Fichero, si es de uno.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ruta: Option<RutaEvento>,
        /// Texto en español.
        texto: String,
    },
    /// Cambio de estado.
    Estado {
        /// Estado nuevo.
        estado: EstadoTarea,
    },
    /// El destino no tiene sitio: la tarea se pausa sola.
    EspacioInsuficiente {
        /// Volumen de destino.
        destino: RutaEvento,
        /// Bytes que faltan por escribir.
        necesario: u64,
        /// Bytes libres.
        libre: u64,
    },
    /// Último evento de toda tarea.
    Fin(Informe),
}

// --- Discos físicos (Fase 2, §3.4) ---

/// Discos físicos debajo de una ruta, para los eventos `inicio`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiscosRuta {
    /// Sistema de ficheros («Btrfs», «ext4», «APFS», «NTFS»…), si se sabe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sistema_ficheros: Option<String>,
    /// Discos físicos (uno `desconocido` si no se pudo saber).
    pub discos: Vec<DiscoFisico>,
}

impl DiscosRuta {
    /// Detecta los discos de `ruta` (o de su carpeta existente más cercana).
    /// Nunca falla: lo que no se sabe sale como `desconocido`.
    pub fn de(sistema: &dyn SistemaFicheros, ruta: &Path) -> Self {
        // Solo `volumen` y `discos`: ni `estado` ni nada a lo que los tests
        // de integridad inyecten fallos.
        let sistema_ficheros = ruta
            .ancestors()
            .filter(|a| !a.as_os_str().is_empty())
            .find_map(|a| sistema.volumen(a).ok())
            .map(|v| nombre_sistema_ficheros(&v.tipo));
        let mut discos = sistema.discos(ruta).unwrap_or_default();
        if discos.is_empty() {
            discos.push(DiscoFisico::desconocido("volumen:?"));
        }
        Self {
            sistema_ficheros,
            discos,
        }
    }

    /// Descripción corta: «NVMe (LUKS, Btrfs)».
    pub fn describir(&self) -> String {
        copyza_io::describir(&self.discos, self.sistema_ficheros.as_deref())
    }
}

/// Nombre de un sistema de ficheros para la interfaz.
fn nombre_sistema_ficheros(t: &TipoSistemaFicheros) -> String {
    match t {
        TipoSistemaFicheros::Btrfs => "Btrfs",
        TipoSistemaFicheros::Xfs => "XFS",
        TipoSistemaFicheros::Ext4 => "ext4",
        TipoSistemaFicheros::Zfs => "ZFS",
        TipoSistemaFicheros::Bcachefs => "bcachefs",
        TipoSistemaFicheros::Tmpfs => "tmpfs",
        TipoSistemaFicheros::Apfs => "APFS",
        TipoSistemaFicheros::Hfs => "HFS+",
        TipoSistemaFicheros::Ntfs => "NTFS",
        TipoSistemaFicheros::Refs => "ReFS",
        TipoSistemaFicheros::Fat32 => "FAT32",
        TipoSistemaFicheros::Exfat => "exFAT",
        TipoSistemaFicheros::Smb => "SMB",
        TipoSistemaFicheros::Nfs => "NFS",
        TipoSistemaFicheros::Fuse => "FUSE",
        TipoSistemaFicheros::Otro(nombre) => nombre,
        _ => return format!("{t:?}").to_lowercase(),
    }
    .to_owned()
}
