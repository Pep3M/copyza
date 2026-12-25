// SPDX-License-Identifier: GPL-3.0-or-later

//! Estado compartido por los hilos de una tarea y los mensajes que circulan
//! entre ellos (ver `docs/diseno/fase1.md`, §2).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use copyza_hash::Huella;
use copyza_io::{Backend, EstadoEntrada, Estrategia, IdVolumen, Reemplazo, SistemaFicheros, Via};
use crossbeam_channel::Sender;

use crate::mando::EstadoMando;
use crate::seguridad::{CarpetasComprobadas, NoEsCarpeta, madre, primera_no_carpeta};
use crate::util::bloquear;
use crate::{
    Accion, ClaveRuta, CuerpoEvento, Diario, ErrorCopia, ErrorMotor, EstadoFichero, Evento,
    IdTarea, MotivoEstrategia, Peticion, Registro, ResumenAcciones, RutaEvento, TipoAviso,
    VERSION_EVENTOS,
};

/// Emisor de eventos: numera (`seq`) y fecha (`ms`) cada evento. El cerrojo
/// garantiza que `seq` crece en el mismo orden en que se envían.
pub(crate) struct Emisor {
    tx: Sender<Evento>,
    seq: Mutex<u64>,
    inicio: Instant,
    // --- R2: recogida del registro ---
    registro: Option<crate::registro::Recolector>,
    // --- fin R2 ---
}

impl Emisor {
    pub(crate) fn nuevo(tx: Sender<Evento>) -> Self {
        Self {
            tx,
            seq: Mutex::new(0),
            inicio: Instant::now(),
            // R2
            registro: None,
        }
    }

    // --- R2: recogida del registro ---
    /// Emisor que además recoge el registro de la copia para el historial
    /// (`registro.rs`): ve cada evento, con el cerrojo de `seq` ya tomado.
    pub(crate) fn con_registro(tx: Sender<Evento>) -> Self {
        Self {
            registro: Some(crate::registro::Recolector::nuevo()),
            ..Self::nuevo(tx)
        }
    }

    pub(crate) fn registro(&self) -> Option<&crate::registro::Recolector> {
        self.registro.as_ref()
    }
    // --- fin R2 ---

    pub(crate) fn ms(&self) -> u64 {
        u64::try_from(self.inicio.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// Envía un evento discreto: bloquea si el canal está lleno (quien
    /// consume tiene que vaciarlo). Si ya nadie escucha, se descarta.
    pub(crate) fn emitir(&self, cuerpo: CuerpoEvento) {
        let mut seq = bloquear(&self.seq);
        let e = Evento {
            v: VERSION_EVENTOS,
            seq: *seq,
            ms: self.ms(),
            cuerpo,
        };
        *seq += 1;
        // R2: registro
        if let Some(r) = &self.registro {
            r.observar(&e);
        }
        let _ = self.tx.send(e);
    }

    /// Envía un `progreso` sin bloquear: si el canal está lleno se descarta
    /// (deja un hueco en `seq`, como dice el contrato).
    pub(crate) fn emitir_progreso(&self, cuerpo: CuerpoEvento) {
        let mut seq = bloquear(&self.seq);
        let e = Evento {
            v: VERSION_EVENTOS,
            seq: *seq,
            ms: self.ms(),
            cuerpo,
        };
        *seq += 1;
        // R2: registro
        if let Some(r) = &self.registro {
            r.observar(&e);
        }
        let _ = self.tx.try_send(e);
    }
}

/// Contadores atómicos que muestrea el coordinador.
#[derive(Default)]
pub(crate) struct Contadores {
    pub bytes_hechos: AtomicU64,
    pub bytes_total: AtomicU64,
    pub ficheros_hechos: AtomicU64,
    pub ficheros_total: AtomicU64,
    pub bytes_verificados: AtomicU64,
    /// Bytes que pasaron por el flujo o el núcleo (sin clonados, renombrados
    /// ni saltados): los que cuestan tiempo por byte.
    pub bytes_copiados: AtomicU64,
    /// Ficheros copiados (o clonados) por los ejecutores.
    pub ficheros_copiados: AtomicU64,
    /// Ficheros que el backend dio por terminados, según los termina (sin
    /// esperar al final de su lote): lo que mide el optimizador (Fase 6).
    pub ficheros_terminados: AtomicU64,
    /// De ellos, los ya confirmados en el diario (cuentan en
    /// `ficheros_hechos`).
    pub ficheros_copiados_confirmados: AtomicU64,
    /// De `bytes_copiados`, los ya sincronizados (se suma por fichero).
    pub bytes_sincronizados: AtomicU64,
    /// Bytes clonados que también se releen (`Verificacion::Completa`).
    pub clonados_por_verificar: AtomicU64,
    /// Bytes cuya verificación se dejó a medias (error de lectura).
    pub verificacion_abandonada: AtomicU64,
    pub errores: AtomicU64,
    pub conflictos_pendientes: AtomicU64,
    pub avisos: AtomicU64,
    pub escaneo_terminado: AtomicBool,
    pub esperando_decisiones: AtomicBool,
    /// Ficheros y bytes llevados al destino (informe).
    pub ficheros_llevados: AtomicU64,
    pub bytes_llevados: AtomicU64,
    /// Ocupación de las colas (aproximada: se suma al enviar y se resta al
    /// recibir).
    pub cola_escaneo: AtomicI64,
    // La de ejecución la lleva la cola viva (`ColaViva::lotes_pendientes`).
    pub cola_verificacion: AtomicI64,
    /// Ficheros escritos en el sincronizador (sincronización agrupada).
    pub cola_sincronizacion: AtomicI64,
    pub cola_diario: AtomicI64,
    pub ejecutores_activos: AtomicU64,
    /// Pausas por falta de espacio cuyo `espacio_insuficiente` falta por
    /// emitir: se emiten cuando ningún ejecutor tiene un lote entre manos (ver
    /// `ejecutor::emitir_espacio_si_toca`). Es un contador y no un `bool`:
    /// cada pausa tiene su evento aunque la siguiente llegue antes de emitir
    /// el de la anterior.
    pub espacio_pendiente: AtomicU64,
    pub verificadores_activos: AtomicU64,
    /// Entradas despachadas por el planificador a los ejecutores y aún sin
    /// resolver (copiando, en reintento, verificando o camino del diario). El
    /// planificador no termina hasta que vale 0.
    pub en_vuelo: AtomicI64,
}

pub(crate) fn sumar(a: &AtomicU64, n: u64) {
    a.fetch_add(n, Ordering::Relaxed);
}

pub(crate) fn restar(a: &AtomicU64, n: u64) {
    // Bucle CAS a mano: `fetch_update` está obsoleto en las versiones nuevas y
    // su sustituto no existe en la MSRV.
    let mut v = a.load(Ordering::Relaxed);
    while let Err(actual) =
        a.compare_exchange_weak(v, v.saturating_sub(n), Ordering::Relaxed, Ordering::Relaxed)
    {
        v = actual;
    }
}

/// Una entrada del origen tal como la ve el escáner.
#[derive(Debug, Clone)]
pub(crate) struct Entrada {
    pub indice: u16,
    /// Ruta relativa a la raíz del origen (vacía para la raíz).
    pub relativa: PathBuf,
    /// Ruta absoluta en el origen.
    pub origen: PathBuf,
    pub estado: EstadoEntrada,
    pub profundidad: usize,
    /// Veces que ha vuelto al planificador (renombrado con `ya_existe`).
    pub replanificada: u8,
    /// Ya se comparó con el destino existente y no son idénticos.
    pub sabido_distinto: bool,
    /// Identificador para las órdenes de cola (lo asigna el escáner).
    pub id: crate::IdFichero,
}

impl Entrada {
    pub(crate) fn clave(&self) -> ClaveRuta {
        ClaveRuta::nueva(self.indice, &self.relativa)
    }
}

/// Un fichero planificado que va a los ejecutores.
#[derive(Debug, Clone)]
pub(crate) struct Pieza {
    pub entrada: Entrada,
    pub clave: ClaveRuta,
    /// Nombre final en el destino.
    pub destino: PathBuf,
    /// Temporal en la carpeta del destino final.
    pub temporal: PathBuf,
    pub estrategia: Estrategia,
    pub reemplazo: Reemplazo,
    /// Mover entre volúmenes: borrar el origen cuando el diario confirme el
    /// destino.
    pub borrar_origen: bool,
    /// Intentos hechos (el siguiente es `intentos + 1`).
    pub intentos: u32,
    /// `Some` si el nombre final no es el del origen («conservar ambos»).
    pub nombre_final: Option<PathBuf>,
    pub par: (IdVolumen, IdVolumen),
    /// Comparación por reanudación (destino sin anotar): si son idénticos se
    /// anota como hecho con un aviso.
    pub reanudacion: bool,
    /// Grupo de ejecutores de su clave de cola (fase2 §3.5,
    /// [`crate::cola_discos`]).
    pub grupo: usize,
}

/// Unidad de trabajo de los ejecutores.
#[derive(Debug)]
pub(crate) enum Lote {
    /// Copiar al temporal.
    Copia(Vec<Pieza>),
    /// Comparar origen y destino existente (conflicto con el mismo tamaño).
    Comparar(Box<Pieza>),
}

impl Lote {
    pub(crate) fn len(&self) -> usize {
        match self {
            Self::Copia(v) => v.len(),
            Self::Comparar(_) => 1,
        }
    }

    /// Grupo de ejecutores del lote (todas sus piezas son del mismo).
    pub(crate) fn grupo(&self) -> usize {
        match self {
            Self::Copia(v) => v.first().map_or(0, |p| p.grupo),
            Self::Comparar(p) => p.grupo,
        }
    }
}

/// Fichero escrito en su temporal, camino del verificador.
#[derive(Debug)]
pub(crate) struct Escrito {
    pub pieza: Pieza,
    pub huella: Option<Huella>,
    pub via: Via,
    /// Metadatos que el backend ya aplicó sobre el temporal abierto (Fase 2,
    /// §3.3), con lo que falló. `None`: los aplica el verificador por ruta.
    pub metadatos: Option<copyza_io::InformeMetadatos>,
    /// El ejecutor ya lo sincronizó (`fsync` propio): no espera a ningún
    /// grupo del sincronizador.
    pub sincronizado: bool,
    /// Lo hizo duradero una sincronización de volumen completa del
    /// sincronizador: su renombrado tampoco tiene que esperar al disco (lo
    /// cubre la siguiente, ver [`crate::sincronizador::EstadoSincronizacion`]).
    pub por_volumen: bool,
    /// Tamaño del temporal según el backend ([`copyza_io::Hecho::tamano_destino`]).
    /// `None`: el verificador lo mira con `estado`.
    pub tamano_temporal: Option<u64>,
}

/// Lo que se cuenta cuando el diario confirma un mensaje.
#[derive(Debug, Default)]
pub(crate) struct Cuenta {
    /// Acción para el desglose del informe.
    pub accion: Option<Accion>,
    /// Bytes llevados al destino (copiados, clonados o renombrados).
    pub llevado: Option<u64>,
    /// Es un fichero terminado (cuenta en `ficheros_hechos`).
    pub fichero: bool,
    /// Lo copió un ejecutor (cuenta ya en `ficheros_copiados`).
    pub copiado: bool,
    /// Evento `fichero_terminado` que emitir tras confirmar.
    pub evento: Option<CuerpoEvento>,
}

/// Mensaje para el hilo del diario.
#[derive(Debug, Default)]
pub(crate) struct Confirmacion {
    pub registros: Vec<Registro>,
    /// Carpetas que sincronizar (`fsync`) antes de confirmar.
    pub sincronizar: Vec<PathBuf>,
    /// Mover: tras confirmar, borrar este origen y volver a anotar el fichero
    /// con `origen_borrado`.
    pub borrar_origen: Option<BorrarOrigen>,
    pub cuenta: Cuenta,
}

/// Origen que se borra al mover cuando el diario confirma su destino.
#[derive(Debug)]
pub(crate) struct BorrarOrigen {
    pub clave: ClaveRuta,
    pub origen: PathBuf,
    /// Destino final confirmado: antes de borrar se comprueba que existe, que
    /// es del mismo tipo y que **no es el mismo fichero** que el origen.
    pub destino: PathBuf,
    /// Estado con `origen_borrado` que se anota tras borrar.
    pub estado: EstadoFichero,
}

/// Datos que acaban en el informe.
#[derive(Default)]
pub(crate) struct DatosInforme {
    pub errores: Vec<ErrorCopia>,
    pub acciones: ResumenAcciones,
}

impl DatosInforme {
    pub(crate) fn contar(&mut self, accion: Accion) {
        let a = &mut self.acciones;
        match accion {
            Accion::Renombrar => a.renombrados += 1,
            Accion::Clonar => a.clonados += 1,
            Accion::EnNucleo => a.en_nucleo += 1,
            Accion::Flujo => a.flujo += 1,
            Accion::CrearCarpeta => a.carpetas += 1,
            Accion::CrearEnlace => a.enlaces += 1,
            Accion::SaltarIdentico => a.saltados_identicos += 1,
            Accion::SaltarExistente => a.saltados_existentes += 1,
            Accion::SaltarEspecial => a.saltados_especiales += 1,
            Accion::SaltarPorUsuario => a.saltados_por_usuario += 1,
            Accion::Comparar => {}
        }
    }
}

/// Todo lo que comparten los hilos de una tarea.
pub(crate) struct Contexto {
    pub backend: Arc<dyn Backend>,
    pub sistema: Arc<dyn SistemaFicheros>,
    pub id: IdTarea,
    /// Petición con rutas absolutas.
    pub peticion: Peticion,
    pub mando: Arc<EstadoMando>,
    pub emisor: Arc<Emisor>,
    pub c: Contadores,
    pub diario: Option<Arc<Diario>>,
    pub reanudada: bool,
    pub informe: Mutex<DatosInforme>,
    /// Un hilo entró en pánico (corte simulado o fallo): todos paran sin
    /// limpiar y el coordinador no toca el diario.
    pub abortado: AtomicBool,
    /// Error de la tarea entera (diario, `fsync` de carpeta…).
    pub fatal: Mutex<Option<ErrorMotor>>,
    pub fichero_actual: Mutex<Option<PathBuf>>,
    /// Parejas de volúmenes donde el clonado degradó a flujo.
    pub no_clona: Mutex<HashSet<(IdVolumen, IdVolumen)>>,
    // --- F8B ---
    /// Parejas de volúmenes donde la copia en el núcleo degradó a flujo (el
    /// servidor no copia por su cuenta, o EXDEV): no se vuelve a pedir.
    pub no_en_servidor: Mutex<HashSet<(IdVolumen, IdVolumen)>>,
    // --- fin F8B ---
    /// Reintentos con su plazo (y trabajos devueltos por falta de espacio).
    pub reintentos: Mutex<Vec<(Instant, Lote)>>,
    pub aviso_cache: AtomicBool,
    /// Carpeta de destino (la base de confianza de [`crate::seguridad`] y la
    /// de `espacio_insuficiente`).
    pub destino_raiz: PathBuf,
    /// Carpetas del destino ya comprobadas sin enlaces (ver
    /// [`crate::seguridad`]).
    pub carpetas_comprobadas: CarpetasComprobadas,
    /// Orígenes que no se escanean: al reanudar un `mover`, los que ya no
    /// existen y el diario da enteros por movidos (§4.3).
    pub origenes_movidos: HashSet<u16>,
    /// Sincronización agrupada: si está activa y qué renombrados ya son
    /// duraderos ([`crate::sincronizador`]).
    pub sinc: crate::sincronizador::EstadoSincronizacion,
    /// Discos físicos y grupos de ejecutores de la tarea (fase2 §3.5).
    pub discos: Arc<crate::cola_discos::Discos>,
    /// Verificadores lanzados (0 hasta lanzarlos).
    pub verificadores: std::sync::atomic::AtomicU32,
    /// Detector de caída de velocidad del destino (paquete G; provisional
    /// hasta que D lo ponga por cola de disco).
    pub ritmo: crate::ritmo::RitmoDestino,
    /// Resumen de la vista previa (solo al simular; Fase 3, §3.3).
    pub vista_previa: Mutex<crate::ResumenVistaPrevia>,
    /// Tiempo por etapa, para «qué limita la copia» (Fase 3, §3.2).
    pub tiempos: Arc<crate::limitante::TiemposEtapa>,
    /// Última muestra de las métricas por etapa del optimizador (Fase 6).
    pub etapas: Mutex<Option<copyza_opt::metricas::MuestraEtapas>>,
    #[cfg(feature = "pruebas")]
    pub fallos: Option<Arc<crate::pruebas::PuntosDeFallo>>,
}

/// Punto del ciclo de vida donde los tests pueden simular un corte. Sin la
/// feature `pruebas` no genera código.
macro_rules! punto_de_fallo {
    ($ctx:expr, $p:ident) => {
        #[cfg(feature = "pruebas")]
        {
            $ctx.punto_de_fallo($crate::pruebas::PuntoDeFallo::$p);
        }
    };
}
pub(crate) use punto_de_fallo;

impl Contexto {
    #[cfg(feature = "pruebas")]
    pub(crate) fn punto_de_fallo(&self, p: crate::pruebas::PuntoDeFallo) {
        crate::pruebas::punto_de_fallo(p);
        if let Some(f) = &self.fallos {
            f.comprobar(p);
        }
    }

    pub(crate) fn cancelado(&self) -> bool {
        self.mando.cancelado()
    }

    /// Carpeta de `carpeta` (incluida) por debajo de la carpeta de destino
    /// que no es una carpeta de verdad (enlace, unión, fichero). Ver
    /// [`crate::seguridad`].
    pub(crate) fn destino_con_enlace(&self, carpeta: &Path) -> Option<NoEsCarpeta> {
        self.carpetas_comprobadas
            .primera_no_carpeta(&*self.sistema, &self.destino_raiz, carpeta)
    }

    /// Lo mismo en el origen: entre la madre de la raíz del origen de `clave`
    /// y la carpeta de `origen`.
    pub(crate) fn origen_con_enlace(
        &self,
        clave: &ClaveRuta,
        origen: &Path,
    ) -> Option<NoEsCarpeta> {
        let raiz = self
            .peticion
            .origenes
            .get(usize::from(clave.indice_origen()))?;
        primera_no_carpeta(&*self.sistema, &madre(raiz), &madre(origen))
    }

    pub(crate) fn emitir(&self, cuerpo: CuerpoEvento) {
        self.emisor.emitir(cuerpo);
    }

    pub(crate) fn aviso(&self, aviso: TipoAviso, ruta: Option<PathBuf>, texto: impl Into<String>) {
        self.aviso_con_datos(aviso, ruta, texto, None);
    }

    /// Aviso con los valores de su texto, para traducirlo (Fase 3).
    pub(crate) fn aviso_con_datos(
        &self,
        aviso: TipoAviso,
        ruta: Option<PathBuf>,
        texto: impl Into<String>,
        datos: Option<crate::DatosAviso>,
    ) {
        sumar(&self.c.avisos, 1);
        self.emitir(CuerpoEvento::Aviso {
            aviso,
            ruta: ruta.map(RutaEvento),
            texto: texto.into(),
            datos,
        });
    }

    /// Error definitivo de una entrada: evento, informe y registros para el
    /// diario (el error y, si es de un fichero, `fallido`).
    pub(crate) fn fallo(&self, err: ErrorCopia, clave: Option<ClaveRuta>) -> Confirmacion {
        sumar(&self.c.errores, 1);
        let intentos = err.intentos;
        bloquear(&self.informe).errores.push(err.clone());
        self.emitir(CuerpoEvento::Error { error: err.clone() });
        let mut registros = vec![Registro::Error(err)];
        let fichero = clave.is_some();
        if let Some(clave) = clave {
            registros.push(Registro::Fichero {
                clave,
                estado: EstadoFichero::Fallido { intentos },
            });
        }
        Confirmacion {
            registros,
            cuenta: Cuenta {
                fichero,
                ..Cuenta::default()
            },
            ..Confirmacion::default()
        }
    }

    /// Cuenta lo confirmado: desglose del informe, ficheros llevados,
    /// progreso y `fichero_terminado`.
    pub(crate) fn aplicar_cuenta(&self, cuenta: Cuenta) {
        if let Some(a) = cuenta.accion {
            bloquear(&self.informe).contar(a);
        }
        if let Some(b) = cuenta.llevado {
            sumar(&self.c.ficheros_llevados, 1);
            sumar(&self.c.bytes_llevados, b);
        }
        if cuenta.fichero {
            sumar(&self.c.ficheros_hechos, 1);
            if cuenta.copiado {
                sumar(&self.c.ficheros_copiados_confirmados, 1);
            }
        }
        if let Some(ev) = cuenta.evento {
            self.emitir(ev);
        }
    }

    /// Error de la tarea entera: se guarda (el primero) y se cancela todo.
    pub(crate) fn error_fatal(&self, e: ErrorMotor) {
        let mut f = bloquear(&self.fatal);
        if f.is_none() {
            *f = Some(e);
        }
        drop(f);
        self.mando.cancelar();
    }

    /// Un hilo entró en pánico: se para todo sin limpiar.
    pub(crate) fn abortar(&self) {
        self.abortado.store(true, Ordering::SeqCst);
        self.mando.cancelar();
    }

    pub(crate) fn abortado(&self) -> bool {
        self.abortado.load(Ordering::SeqCst)
    }

    /// Evento `estrategia`. Desde un ejecutor, con las clases de disco de su
    /// grupo.
    pub(crate) fn emitir_estrategia(&self, accion: Accion, motivo: MotivoEstrategia) {
        let (o, d) = crate::cola_discos::grupo_actual()
            .map_or((None, None), |g| (g.clase_origen, g.clase_destino));
        self.emitir_estrategia_con(accion, motivo, o, d);
    }

    /// Evento `estrategia` con la clase más lenta de los discos de origen y
    /// de destino de la pareja.
    pub(crate) fn emitir_estrategia_con(
        &self,
        accion: Accion,
        motivo: MotivoEstrategia,
        clase_origen: Option<copyza_io::ClaseDisco>,
        clase_destino: Option<copyza_io::ClaseDisco>,
    ) {
        self.emitir(CuerpoEvento::Estrategia {
            accion,
            motivo,
            texto: motivo.texto().to_owned(),
            clase_origen,
            clase_destino,
        });
    }

    /// Deja un trabajo para reintentarlo a partir de `cuando`.
    pub(crate) fn reintentar(&self, cuando: Instant, lote: Lote) {
        bloquear(&self.reintentos).push((cuando, lote));
    }

    /// Saca el reintento vencido más antiguo, si lo hay. Un ejecutor solo
    /// toma los de su grupo (los demás son de otros discos).
    pub(crate) fn reintento_vencido(&self) -> Option<Lote> {
        let grupo = crate::cola_discos::indice_grupo_actual();
        let mut r = bloquear(&self.reintentos);
        let ahora = Instant::now();
        let i = r
            .iter()
            .enumerate()
            .filter(|(_, (t, l))| *t <= ahora && grupo.is_none_or(|g| l.grupo() == g))
            .min_by_key(|(_, (t, _))| *t)
            .map(|(i, _)| i)?;
        Some(r.swap_remove(i).1)
    }

    pub(crate) fn hay_reintentos(&self) -> bool {
        !bloquear(&self.reintentos).is_empty()
    }
}

/// Ejecuta el cuerpo de un hilo del motor. Si entra en pánico (un fallo o un
/// corte simulado), marca la tarea como abortada para que los demás paren.
pub(crate) fn lanzar<T: Send + 'static>(
    nombre: &str,
    ctx: &Arc<Contexto>,
    cuerpo: impl FnOnce() -> T + Send + 'static,
) -> Result<std::thread::JoinHandle<Option<T>>, ErrorMotor> {
    let c = Arc::clone(ctx);
    let nombre_hilo = nombre.to_owned();
    std::thread::Builder::new()
        .name(format!("copyza-{nombre}"))
        .spawn(move || {
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                crate::limitador::al_arrancar_hilo(&c, &nombre_hilo);
                cuerpo()
            })) {
                Ok(v) => Some(v),
                Err(_) => {
                    c.abortar();
                    None
                }
            }
        })
        .map_err(|e| {
            ctx.abortar();
            ErrorMotor::Interno(format!("no se pudo lanzar el hilo {nombre}: {e}"))
        })
}
