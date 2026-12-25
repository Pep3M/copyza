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
    Accion, Decision, ErrorCopia, IdConflicto, Informe, Limitante, MotivoEstrategia, Operacion,
    Resolucion, RutaEvento,
};

/// Versión del formato de eventos.
pub const VERSION_EVENTOS: u32 = 1;

/// Un evento con su sobre: versión, número de secuencia y tiempo.
///
/// También se puede leer (`Deserialize`) para reproducir trazas grabadas con
/// `copyza cp --json` (Fase 3, §2.6): los campos que falten toman su valor
/// por defecto y los desconocidos se ignoran.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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

    /// Lee una línea de JSON (la inversa de [`Self::a_json`]).
    pub fn de_json(linea: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(linea)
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
    /// Bytes que de verdad se copiaron (sin clonados, renombrados ni
    /// saltados, que no cuestan tiempo por byte). `None` en una verificación
    /// y en los eventos anteriores a la Fase 3.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes_copiados: Option<u64>,
    /// Ficheros ya copiados que aún no cuentan en `ficheros_hechos` (falta
    /// sincronizarlos, verificarlos o anotarlos).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ficheros_por_confirmar: Option<u64>,
    /// Bytes copiados cuya verificación falta.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes_por_verificar: Option<u64>,
    /// Bytes copiados que siguen en la caché del sistema, sin llegar al
    /// disco. Solo donde el sistema lo dice (Linux).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes_por_volcar: Option<u64>,
    // --- Fase 6: métricas por etapa ---
    /// Llenado de los buffers entre etapas (la última muestra de las de
    /// cada 250 ms del optimizador). `None` en los eventos anteriores a la
    /// Fase 6 y hasta la primera muestra.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buffers: Option<LlenadoBuffers>,
    // --- fin Fase 6 ---
}

/// Llenado de los buffers entre las etapas del motor, en % (Fase 6,
/// `docs/diseno/fase6.md` §2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LlenadoBuffers {
    /// Entre el escáner y el planificador.
    pub planificacion: u8,
    /// Entre los ejecutores y el sincronizador (solo con sincronización
    /// agrupada).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sincronizacion: Option<u8>,
    /// Entre los ejecutores (o el sincronizador) y los verificadores.
    pub verificacion: u8,
    /// Entre los verificadores y el diario.
    pub diario: u8,
    /// La etapa con la entrada llena y la salida vacía, si la hay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cuello: Option<copyza_opt::metricas::Etapa>,
}

impl LlenadoBuffers {
    /// Desde una muestra del optimizador.
    pub(crate) fn de(m: &copyza_opt::metricas::MuestraEtapas) -> Self {
        use copyza_opt::metricas::Etapa;
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "de 0 a 100"
        )]
        let pct = |e: Etapa| {
            m.buffers
                .iter()
                .find(|b| b.etapa == e)
                .map(|b| (b.llenado() * 100.0).round() as u8)
        };
        Self {
            planificacion: pct(Etapa::Planificacion).unwrap_or(0),
            sincronizacion: pct(Etapa::Sincronizacion),
            verificacion: pct(Etapa::Verificacion).unwrap_or(0),
            diario: pct(Etapa::Diario).unwrap_or(0),
            cuello: m.cuello,
        }
    }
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
    /// («calculando…») o si la tarea no avanza (pausa, cola, sin espacio,
    /// esperando decisiones).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restante_s: Option<u64>,
    /// Cota inferior del tiempo restante mientras el escaneo no ha terminado
    /// («al menos 3 min»): lo que queda de lo ya conocido. Ausente con el
    /// escaneo terminado (entonces vale `restante_s`) o sin datos. Fase 3.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restante_minimo_s: Option<u64>,
    /// Qué limita la copia ahora mismo (heurística, §3.2 de
    /// `docs/diseno/fase3.md`). Ausente mientras no hay datos. Fase 3.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limita: Option<Limitante>,
    /// Fichero que se está copiando (uno cualquiera de los activos).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fichero_actual: Option<RutaEvento>,
    /// Errores hasta ahora.
    pub errores: u64,
    /// Conflictos esperando decisión.
    pub conflictos_pendientes: u64,
    /// Nivel 3.
    pub motor: MetricasMotor,
    // --- R1: capacidades y reparto (rediseño §2.4) ---
    /// Lo que daría el origen si nada más frenara, en bytes/s: los bytes
    /// copiados en la ventana de «qué limita» divididos por el tiempo que los
    /// ejecutores pasaron leyendo (repartido entre los que trabajan a la
    /// vez). Ausente mientras no hay datos (o si no se leyó nada: clonados,
    /// copia en el núcleo).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capacidad_lectura: Option<u64>,
    /// Lo mismo para la escritura en el destino, en bytes/s.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capacidad_escritura: Option<u64>,
    /// Tiempo de un ejecutor por fichero que no es leer, escribir, hashear
    /// ni esperar (crear, sincronizar, renombrar, cerrar), en microsegundos.
    /// Ausente si en la ventana no terminó ningún fichero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coste_por_fichero: Option<u64>,
    /// Fracción del tiempo de los ejecutores en la ventana que se lleva cada
    /// [`Limitante`], de mayor a menor (suman 1). Vacío sin datos.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reparto: Vec<FraccionLimitante>,
    // --- fin R1 ---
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

/// Valores de un aviso, para que la interfaz componga la frase en su idioma
/// (el `texto` del aviso va en español con las cifras dentro). Solo están los
/// que tienen sentido para cada [`TipoAviso`]. Fase 3, §2.6.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DatosAviso {
    /// `caida_velocidad`: velocidad de escritura antes de la caída, bytes/s.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub velocidad_antes: Option<u64>,
    /// `caida_velocidad`: velocidad después, bytes/s.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub velocidad_despues: Option<u64>,
    /// `caida_velocidad`: `true` si a partir de ahora se copia de un fichero
    /// en uno (memorias USB).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub un_hilo: Option<bool>,
    /// `espacio_justo`: bytes que hay que escribir.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub necesario: Option<u64>,
    /// `espacio_justo`: bytes libres en el destino.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub libre: Option<u64>,
    /// `sincronizacion_lenta`: lo que tardó, en milisegundos.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duracion_ms: Option<u64>,
}

/// Ficheros y bytes de una categoría de la vista previa.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CuentaPrevista {
    /// Ficheros (o enlaces).
    pub ficheros: u64,
    /// Bytes.
    pub bytes: u64,
}

impl CuentaPrevista {
    /// Suma un fichero de `bytes`.
    pub fn sumar(&mut self, bytes: u64) {
        self.ficheros += 1;
        self.bytes += bytes;
    }
}

/// Lo que se llevaría al destino, por acción.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CopiaPrevista {
    /// Clonados (CoW): no ocupan sitio nuevo.
    pub clonar: CuentaPrevista,
    /// Copia en el núcleo.
    pub en_nucleo: CuentaPrevista,
    /// Flujo propio.
    pub flujo: CuentaPrevista,
    /// Renombrados (mover en el mismo volumen): no ocupan sitio nuevo.
    pub renombrar: CuentaPrevista,
    /// Enlaces simbólicos que se crearían.
    pub enlaces: u64,
    /// Carpetas que se crearían o se usarían.
    pub carpetas: u64,
}

impl CopiaPrevista {
    /// Ficheros y bytes de todas las acciones juntas (sin enlaces ni
    /// carpetas).
    pub fn total(&self) -> CuentaPrevista {
        let mut t = CuentaPrevista::default();
        for c in [self.clonar, self.en_nucleo, self.flujo, self.renombrar] {
            t.ficheros += c.ficheros;
            t.bytes += c.bytes;
        }
        t
    }
}

/// Ficheros que ya están en el destino y se saltarían por idénticos.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct IdenticosPrevistos {
    /// Cuántos.
    pub ficheros: u64,
    /// Sus bytes.
    pub bytes: u64,
    /// `true` si se confirmaron por hash (`comparar_en_vista_previa`);
    /// `false` si son probables: mismo tamaño y misma fecha de modificación.
    pub confirmados: bool,
}

/// Ficheros que existen en el destino y difieren, con lo que haría la
/// política de conflictos de la tarea.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ConflictosPrevistos {
    /// Política para los que difieren.
    pub politica: Resolucion,
    /// Se saltarían.
    pub saltar: CuentaPrevista,
    /// Se reemplazarían.
    pub reemplazar: CuentaPrevista,
    /// Se copiarían con otro nombre.
    pub conservar_ambos: CuentaPrevista,
    /// Se preguntaría (política `preguntar`).
    pub preguntar: CuentaPrevista,
}

impl ConflictosPrevistos {
    /// Todos los conflictos.
    pub fn total(&self) -> CuentaPrevista {
        let mut t = CuentaPrevista::default();
        for c in [
            self.saltar,
            self.reemplazar,
            self.conservar_ambos,
            self.preguntar,
        ] {
            t.ficheros += c.ficheros;
            t.bytes += c.bytes;
        }
        t
    }
}

/// Espacio en el destino.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EspacioPrevisto {
    /// Bytes que ocuparían sitio de verdad (flujo y copia en el núcleo; un
    /// clonado o un renombrado no ocupan).
    pub necesario: u64,
    /// Bytes libres en el destino ahora.
    pub libre: u64,
    /// `necesario <= libre`.
    pub cabe: bool,
}

/// Lo que fallaría en las comprobaciones previas por fichero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ProblemasPrevistos {
    /// Todos.
    pub total: u64,
    /// Ficheros más grandes de lo que admite el destino (4 GB en FAT32).
    pub demasiado_grandes: u64,
    /// Nombres o rutas que el destino no admite, y colisiones de mayúsculas.
    pub nombres_no_validos: u64,
}

/// Resumen de una vista previa (`Opciones::simular`): evento `vista_previa`,
/// emitido una vez justo antes de `fin`. Fase 3, §3.3.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ResumenVistaPrevia {
    /// Lo que se copiaría, por acción.
    pub copiar: CopiaPrevista,
    /// Lo que se saltaría por idéntico.
    pub identicos: IdenticosPrevistos,
    /// Lo que choca con algo distinto en el destino.
    pub conflictos: ConflictosPrevistos,
    /// FIFO, sockets y dispositivos que se saltarían.
    pub especiales: u64,
    /// Si cabe.
    pub espacio: EspacioPrevisto,
    /// Lo que fallaría.
    pub problemas: ProblemasPrevistos,
}

/// Contenido de un evento. En JSON, el campo `tipo` dice la variante.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
        /// Los valores del texto, para traducirlo (Fase 3). Ausente en los
        /// avisos sin cifras.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        datos: Option<DatosAviso>,
    },
    /// Cambio de estado.
    Estado {
        /// Estado nuevo.
        estado: EstadoTarea,
        /// Con `en_cola`, el disco que se espera (lo tiene otra copia), si se
        /// sabe. Ausente en los demás estados. Fase 3.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        disco: Option<DiscoFisico>,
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
    /// Resumen de la vista previa (solo con `simular`), justo antes de
    /// `fin`. Fase 3.
    VistaPrevia(ResumenVistaPrevia),
    // --- R6: turnos entre copias (fase3-rediseno §2.5) ---
    /// Turno en un disco HDD o USB que la tarea comparte con otra copia de
    /// este proceso. Sale al cambiar, justo antes del `estado`: con `espera`
    /// cuando la tarea pasa a `en_cola` por otra copia del proceso, y sin
    /// ella cuando recupera el turno. Si quien tiene el disco es otro
    /// proceso, no sale (solo el `estado` `en_cola` con su `disco`).
    Turno {
        /// Por qué espera; ausente cuando ya tiene el turno.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        espera: Option<EsperaTurno>,
        /// La copia que va antes en ese disco (16 dígitos hex).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        por: Option<String>,
    },
    // --- fin R6 ---
    /// Último evento de toda tarea.
    Fin(Informe),
    // --- R1: cola viva (rediseño §2.4) ---
    /// Instantánea de la cola de la copia: solo con
    /// `Opciones::eventos_cola`, cuando cambia y como mucho cada 250 ms.
    Cola(EstadoCola),
    // --- fin R1 ---
    // --- Fase 6: optimizador ---
    /// Una decisión del optimizador (nivel 3): qué palanca cambió, de qué
    /// valor a cuál y por qué (`docs/diseno/fase6.md` §8).
    Ajuste(copyza_opt::Decision),
    // --- fin Fase 6 ---
}

// --- R1: cola viva (rediseño §2.1-§2.4) ---

/// Identificador de un fichero dentro de una tarea, para las órdenes de cola
/// del [`crate::Mando`]. Lo asigna el escáner, de 0 en adelante. En JSON es
/// un número.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct IdFichero(pub u64);

/// Un fichero que espera en la cola.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FicheroCola {
    /// Para las órdenes del mando.
    pub id: IdFichero,
    /// Ruta en el origen.
    pub ruta: RutaEvento,
    /// Tamaño.
    pub tamano: u64,
}

/// Un fichero que un ejecutor está copiando.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FicheroActivo {
    /// Para identificarlo en la cola.
    pub id: IdFichero,
    /// Ruta en el origen.
    pub ruta: RutaEvento,
    /// Tamaño.
    pub tamano: u64,
    /// Bytes ya copiados de este fichero (progreso del fichero en curso). Lo
    /// que se copia sin pasar por el motor (clonado, copia en el núcleo) no
    /// avanza hasta el final.
    pub hechos: u64,
    /// `true` si salió del grupo de pequeños.
    pub en_grupo: bool,
}

/// Instantánea de la cola de una tarea (evento `cola`). Las listas están
/// recortadas; los totales cuentan todo.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EstadoCola {
    /// Ficheros grandes pendientes, en el orden en que se copiarán: los
    /// primeros 500.
    pub grandes: Vec<FicheroCola>,
    /// Todos los grandes pendientes.
    pub grandes_total: u64,
    /// Sus bytes.
    pub grandes_bytes: u64,
    /// Grupo de ficheros pequeños (se copian en paralelo, por lotes): los
    /// primeros 200 por peso, de mayor a menor.
    pub pequenos: Vec<FicheroCola>,
    /// Todos los del grupo.
    pub pequenos_total: u64,
    /// Sus bytes.
    pub pequenos_bytes: u64,
    /// Lo que se está copiando ahora, con lo que lleva cada uno.
    pub activos: Vec<FicheroActivo>,
    /// Ficheros que el usuario quitó de la copia (`Mando::quitar`): los
    /// primeros 500. Se pueden devolver hasta que la copia termine; al
    /// terminar cuentan como saltados por el usuario.
    pub apartados: Vec<FicheroCola>,
    /// Todos los apartados.
    pub apartados_total: u64,
    /// Sus bytes.
    pub apartados_bytes: u64,
    /// `true` si el orden lo cambió el usuario (`Mando::orden_automatico`
    /// lo deshace).
    pub orden_manual: bool,
    /// Tamaño desde el que un fichero va a la cola de grandes
    /// (`Opciones::umbral_pequeno`).
    pub umbral_pequeno: u64,
    /// Ficheros del grupo ya copiados (o fallidos) en esta copia. El grupo
    /// entero es `pequenos_hechos + pequenos_en_curso + pequenos_total`.
    pub pequenos_hechos: u64,
    /// Ficheros del grupo en lotes que se están copiando.
    pub pequenos_en_curso: u64,
}

/// Parte del tiempo de los ejecutores que se lleva un [`Limitante`]
/// (`Progreso::reparto`); desde la Fase 6, en copyza-opt.
pub use copyza_opt::FraccionLimitante;

// --- fin R1 ---

// --- R6: turnos entre copias (fase3-rediseno §2.5) ---

/// Por qué una tarea `en_cola` espera su turno en un disco que comparte con
/// otra copia del mismo proceso.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum EsperaTurno {
    /// Aún no ha empezado: otra copia tiene el disco y va antes.
    DiscoOcupado,
    /// Estaba copiando y otra copia pasó delante (`Motor::priorizar`): se
    /// pausó sola al terminar el fichero en curso y sigue sola, sin perder
    /// nada, cuando le vuelva el turno.
    Prioridad,
}

// --- fin R6 ---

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
