// SPDX-License-Identifier: GPL-3.0-or-later

//! Coordinador de una tarea (§2.1): comprobaciones previas, diario, lanzamiento
//! de los hilos, progreso, estado, fase final e informe.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use copyza_io::{
    Backend, ClaseError, ErrorIo, InfoVolumen, Operacion as OperacionIo, SincronizacionVolumen,
    SistemaFicheros, TipoEntrada,
};
use crossbeam_channel::{bounded, unbounded};

use crate::cola_discos::{BackendEnCola, Discos, con_grupo};
use crate::contexto::{
    Confirmacion, Contadores, Contexto, Emisor, Entrada, Escrito, lanzar as lanzar_hilo,
};
use crate::ejecutor::{Salidas, ejecutor, verificador};
use crate::escaner::escanear;
use crate::hilo_diario::hilo_diario;
use crate::planificador::{CarpetaPlan, DiscosTarea, Planificador};
use crate::sincronizador::sincronizador;
use crate::util::{ahora_ms, bloquear};
use crate::{
    CuerpoEvento, Destino, Diario, ErrorMotor, EstadoTarea, Fase, IdTarea, Informe, Mando,
    MetricasMotor, Operacion, PREFIJO_TEMPORAL, Peticion, Progreso, Registro, Resultado,
    RutaEvento, Sincronizacion, Tarea, TipoAviso, carpeta_diarios_por_defecto, es_temporal,
};

/// Lo que el motor presta a cada tarea.
pub(crate) struct Piezas {
    pub backend: Arc<dyn Backend>,
    pub sistema: Arc<dyn SistemaFicheros>,
    #[cfg(feature = "pruebas")]
    pub fallos: Option<Arc<crate::pruebas::PuntosDeFallo>>,
}

/// Petición validada, con rutas absolutas.
pub(crate) struct Preparada {
    pub peticion: Peticion,
    /// Destino de cada origen (la ruta que corresponde a su raíz).
    pub raices: Vec<PathBuf>,
    pub info_destino: InfoVolumen,
    /// Carpeta de destino (la de `Destino::Carpeta` o la madre de
    /// `Destino::Ruta`).
    pub base: PathBuf,
    /// Orígenes que no existen (solo al reanudar un `mover`; si no, es un
    /// error de la petición).
    pub ausentes: Vec<u16>,
}

pub(crate) fn io_motor(e: ErrorIo) -> ErrorMotor {
    match e {
        ErrorIo::NoImplementado(s) => ErrorMotor::NoImplementado(s),
        e => ErrorMotor::Io(e),
    }
}

pub(crate) fn absoluta(p: &Path) -> Result<PathBuf, ErrorMotor> {
    std::path::absolute(p)
        .map_err(|e| ErrorMotor::PeticionInvalida(format!("ruta no válida «{}»: {e}", p.display())))
}

/// Ruta canónica aunque no exista: se canonicaliza el antepasado existente
/// más cercano y se le añade el resto.
fn canonica(p: &Path) -> PathBuf {
    if let Ok(c) = std::fs::canonicalize(p) {
        return c;
    }
    let mut resto = Vec::new();
    let mut actual = p;
    while let Some(padre) = actual.parent() {
        if let Some(n) = actual.file_name() {
            resto.push(n.to_os_string());
        }
        actual = padre;
        if let Ok(mut c) = std::fs::canonicalize(actual) {
            for n in resto.iter().rev() {
                c.push(n);
            }
            return c;
        }
    }
    p.to_path_buf()
}

/// Antepasado existente más cercano (para consultar el volumen al simular).
fn existente_mas_cercano(sistema: &dyn SistemaFicheros, p: &Path) -> PathBuf {
    let mut a = Some(p);
    while let Some(x) = a {
        if sistema.estado(x).is_ok() {
            return x.to_path_buf();
        }
        a = x.parent();
    }
    p.to_path_buf()
}

fn crear_carpetas(sistema: &dyn SistemaFicheros, base: &Path) -> Result<(), ErrorMotor> {
    let mut faltan = Vec::new();
    let mut a = Some(base);
    while let Some(p) = a {
        match sistema.estado(p) {
            Ok(e) if e.tipo == TipoEntrada::Fichero || e.tipo == TipoEntrada::Especial => {
                return Err(ErrorMotor::PeticionInvalida(format!(
                    "«{}» no es una carpeta",
                    p.display()
                )));
            }
            Ok(_) => break,
            Err(e) if e.clase() == ClaseError::NoExiste => {
                faltan.push(p.to_path_buf());
                a = p.parent();
            }
            Err(e) => return Err(io_motor(e)),
        }
    }
    for p in faltan.iter().rev() {
        sistema.crear_carpeta(p).map_err(io_motor)?;
    }
    Ok(())
}

/// Comprobaciones previas de la tarea entera (§6.2). Cualquier fallo aquí
/// impide empezar.
///
/// Con `admitir_ausentes` (reanudar un `mover`), un origen que no existe no es
/// un error aquí: va en [`Preparada::ausentes`] y quien reanuda decide con el
/// diario.
pub(crate) fn comprobaciones_previas(
    sistema: &dyn SistemaFicheros,
    peticion: &Peticion,
    admitir_ausentes: bool,
) -> Result<Preparada, ErrorMotor> {
    let simular = peticion.opciones.simular;
    if peticion.operacion == Operacion::Verificar {
        return Err(ErrorMotor::PeticionInvalida(
            "para verificar se usa Motor::verificar".to_owned(),
        ));
    }
    if peticion.origenes.is_empty() {
        return Err(ErrorMotor::PeticionInvalida("no hay orígenes".to_owned()));
    }
    if peticion.origenes.len() > usize::from(u16::MAX) {
        return Err(ErrorMotor::PeticionInvalida(
            "demasiados orígenes (máximo 65 535)".to_owned(),
        ));
    }
    let origenes = peticion
        .origenes
        .iter()
        .map(|o| absoluta(o))
        .collect::<Result<Vec<_>, _>>()?;
    let destino = match &peticion.destino {
        Destino::Carpeta(d) => Destino::Carpeta(absoluta(d)?),
        Destino::Ruta(r) => {
            if origenes.len() != 1 {
                return Err(ErrorMotor::PeticionInvalida(
                    "con un destino que no es carpeta solo puede haber un origen".to_owned(),
                ));
            }
            Destino::Ruta(absoluta(r)?)
        }
    };
    let mut tipos = Vec::with_capacity(origenes.len());
    let mut ausentes = Vec::new();
    for (i, o) in origenes.iter().enumerate() {
        match sistema.estado(o) {
            Ok(e) => tipos.push(Some(e.tipo)),
            Err(e) if e.clase() == ClaseError::NoExiste && admitir_ausentes => {
                tipos.push(None);
                ausentes.push(u16::try_from(i).unwrap_or(u16::MAX));
            }
            Err(e) if e.clase() == ClaseError::NoExiste => {
                return Err(ErrorMotor::OrigenNoExiste(o.clone()));
            }
            Err(e) => return Err(io_motor(e)),
        }
    }
    let raices = origenes
        .iter()
        .map(|o| match &destino {
            Destino::Carpeta(d) => o.file_name().map(|n| d.join(n)).ok_or_else(|| {
                ErrorMotor::PeticionInvalida(format!("el origen «{}» no tiene nombre", o.display()))
            }),
            Destino::Ruta(r) => Ok(r.clone()),
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut vistas = BTreeSet::new();
    for r in &raices {
        if !vistas.insert(r.clone()) {
            return Err(ErrorMotor::PeticionInvalida(format!(
                "dos orígenes irían al mismo destino «{}»",
                r.display()
            )));
        }
    }
    for ((o, r), tipo) in origenes.iter().zip(&raices).zip(&tipos) {
        let co = canonica(o);
        let cr = canonica(r);
        if co == cr {
            return Err(ErrorMotor::PeticionInvalida(format!(
                "el origen y el destino son el mismo: «{}»",
                o.display()
            )));
        }
        if *tipo == Some(TipoEntrada::Carpeta) && cr.starts_with(&co) {
            return Err(ErrorMotor::DestinoDentroDeOrigen {
                origen: o.clone(),
                destino: r.clone(),
            });
        }
    }
    let base = match &destino {
        Destino::Carpeta(d) => d.clone(),
        Destino::Ruta(r) => r.parent().map(Path::to_path_buf).ok_or_else(|| {
            ErrorMotor::PeticionInvalida(format!("destino no válido «{}»", r.display()))
        })?,
    };
    if !simular {
        crear_carpetas(sistema, &base)?;
    }
    let info_destino = sistema
        .volumen(&existente_mas_cercano(sistema, &base))
        .map_err(io_motor)?;
    if info_destino.solo_lectura && !simular {
        return Err(ErrorMotor::Io(ErrorIo::sistema(
            OperacionIo::Volumen,
            &base,
            std::io::Error::from(std::io::ErrorKind::ReadOnlyFilesystem),
        )));
    }
    Ok(Preparada {
        peticion: Peticion {
            operacion: peticion.operacion,
            origenes,
            destino,
            opciones: peticion.opciones.clone(),
        },
        raices,
        info_destino,
        base,
        ausentes,
    })
}

/// Al reanudar un `mover` cuyo origen número `indice` ya no existe: `true` si
/// el diario lo da entero por movido y el destino lo confirma (§4.3, «origen
/// falta y destino existe» = hecho). Pasa cuando el corte cae entre el
/// borrado de las carpetas de origen ya vacías y el cierre del diario.
///
/// Hace falta que todo lo anotado de ese origen esté `hecho` (un `saltado` o
/// un `fallido` seguiría en el origen, que no podría haberse borrado), que
/// haya algo anotado y que cada fichero hecho esté en su destino con el tamaño
/// anotado, igual que cada carpeta creada. Nunca se borra nada aquí.
fn origen_ya_movido(
    sistema: &dyn SistemaFicheros,
    diario: &Diario,
    indice: u16,
    raiz: &Path,
) -> Result<bool, ErrorMotor> {
    let (ficheros, carpetas) = diario.anotado_de_origen(indice)?;
    if ficheros.is_empty() && carpetas.is_empty() {
        return Ok(false);
    }
    // Lo que hay en el destino, por clave (sin seguir enlaces). La clave no
    // se puede volver a convertir en ruta sin ambigüedad (en Windows es
    // UTF-16), así que se recorre el destino y se compara por clave.
    let mut destino: HashMap<crate::ClaveRuta, copyza_io::EstadoEntrada> = HashMap::new();
    let mut pila = vec![PathBuf::new()];
    while let Some(rel) = pila.pop() {
        let ruta = if rel.as_os_str().is_empty() {
            raiz.to_path_buf()
        } else {
            raiz.join(&rel)
        };
        let Ok(e) = sistema.estado(&ruta) else {
            continue;
        };
        if e.tipo == TipoEntrada::Carpeta
            && let Ok(hijos) = sistema.listar(&ruta)
        {
            pila.extend(hijos.into_iter().map(|h| rel.join(h.nombre)));
        }
        destino.insert(crate::ClaveRuta::nueva(indice, &rel), e);
    }
    for c in &carpetas {
        if !destino
            .get(c)
            .is_some_and(|e| e.tipo == TipoEntrada::Carpeta)
        {
            return Ok(false);
        }
    }
    for (clave, estado) in &ficheros {
        let crate::EstadoFichero::Hecho {
            tamano,
            nombre_final,
            ..
        } = estado
        else {
            return Ok(false);
        };
        let e = match nombre_final {
            Some(r) => sistema.estado(&r.0).ok(),
            None => destino.get(clave).cloned(),
        };
        let bien = match e {
            Some(e) if e.tipo == TipoEntrada::Fichero => e.tamano == *tamano,
            Some(e) => e.tipo == TipoEntrada::Enlace,
            None => false,
        };
        if !bien {
            return Ok(false);
        }
    }
    Ok(true)
}

#[allow(clippy::too_many_arguments, reason = "constructor interno")]
pub(crate) fn nuevo_contexto(
    piezas: Piezas,
    id: IdTarea,
    peticion: Peticion,
    emisor: Arc<Emisor>,
    mando: &Mando,
    diario: Option<Arc<Diario>>,
    reanudada: bool,
    destino_raiz: PathBuf,
) -> Contexto {
    let peticion_hilos = peticion.opciones.hilos;
    // Los ejecutores de cada grupo toman los permisos de sus discos dentro
    // del backend (fase2 §3.5).
    #[cfg(feature = "pruebas")]
    let piezas = match crate::pruebas::latencia_forzada() {
        Some(l) => Piezas {
            backend: Arc::new(crate::pruebas::BackendConLatencia::nuevo(piezas.backend, l)),
            ..piezas
        },
        None => piezas,
    };
    let discos = Arc::new(Discos::nuevo(peticion_hilos));
    let backend: Arc<dyn Backend> = Arc::new(BackendEnCola::nuevo(
        piezas.backend,
        Arc::clone(&mando.interno),
        Arc::clone(&discos),
    ));
    Contexto {
        backend,
        sistema: piezas.sistema,
        id,
        peticion,
        mando: Arc::clone(&mando.interno),
        emisor,
        c: Contadores::default(),
        diario,
        reanudada,
        informe: Mutex::default(),
        abortado: AtomicBool::new(false),
        fatal: Mutex::new(None),
        fichero_actual: Mutex::new(None),
        no_clona: Mutex::default(),
        no_en_servidor: Mutex::default(),
        reintentos: Mutex::default(),
        aviso_cache: AtomicBool::new(false),
        destino_raiz,
        carpetas_comprobadas: Default::default(),
        origenes_movidos: HashSet::new(),
        sinc: Default::default(),
        discos,
        verificadores: std::sync::atomic::AtomicU32::new(0),
        ritmo: Default::default(),
        vista_previa: Mutex::default(),
        tiempos: Arc::default(),
        etapas: Mutex::default(),
        #[cfg(feature = "pruebas")]
        fallos: piezas.fallos,
    }
}

/// Valida, crea o abre el diario y lanza el coordinador.
pub(crate) fn lanzar(
    piezas: Piezas,
    mut peticion: Peticion,
    previo: Option<(IdTarea, Diario)>,
) -> Result<Tarea, ErrorMotor> {
    if previo.is_some() {
        peticion.opciones.simular = false;
    }
    let simular = peticion.opciones.simular;
    let reanudada = previo.is_some();
    let prep = comprobaciones_previas(
        &*piezas.sistema,
        &peticion,
        reanudada && peticion.operacion == Operacion::Mover,
    )?;
    let mut origenes_movidos = HashSet::new();
    if let Some((_, d)) = &previo {
        for &i in &prep.ausentes {
            let n = usize::from(i);
            if !origen_ya_movido(&*piezas.sistema, d, i, &prep.raices[n])? {
                return Err(ErrorMotor::OrigenNoExiste(
                    prep.peticion.origenes[n].clone(),
                ));
            }
            origenes_movidos.insert(i);
        }
    }
    let (id, diario) = match previo {
        Some((id, d)) => {
            d.registrar(&[Registro::Estado(EstadoTarea::EnCurso)])?;
            (id, Some(d))
        }
        None if simular => (IdTarea::nuevo(), None),
        None => {
            let id = IdTarea::nuevo();
            let carpeta = prep
                .peticion
                .opciones
                .carpeta_diarios
                .clone()
                .or_else(carpeta_diarios_por_defecto)
                .ok_or_else(|| {
                    ErrorMotor::PeticionInvalida(
                        "no se sabe dónde guardar el diario (falta HOME)".to_owned(),
                    )
                })?;
            std::fs::create_dir_all(&carpeta).map_err(|e| {
                ErrorMotor::Io(ErrorIo::sistema(OperacionIo::CrearCarpeta, &carpeta, e))
            })?;
            let ruta = carpeta.join(format!("{id}.redb"));
            (id, Some(Diario::crear(&ruta, id, &prep.peticion)?))
        }
    };
    let diario = diario.map(Arc::new);
    let (tx, rx) = bounded(1024);
    // --- R2: recogida del registro ---
    // Al simular no hay entrada en el historial: nada que recoger.
    let emisor = Arc::new(if simular {
        Emisor::nuevo(tx)
    } else {
        Emisor::con_registro(tx)
    });
    // --- fin R2 ---
    let mando = Mando::nuevo();
    let mut ctx = nuevo_contexto(
        piezas,
        id,
        prep.peticion.clone(),
        Arc::clone(&emisor),
        &mando,
        diario.clone(),
        reanudada,
        prep.base.clone(),
    );
    ctx.origenes_movidos = origenes_movidos;
    let ctx = Arc::new(ctx);
    let hilo = std::thread::Builder::new()
        .name("copyza-coordinador".to_owned())
        .spawn(move || {
            crate::limitador::al_arrancar_hilo(&ctx, "coordinador");
            coordinar(ctx, prep, emisor, diario)
        })
        .map_err(|e| ErrorMotor::Interno(format!("no se pudo lanzar el coordinador: {e}")))?;
    Ok(Tarea {
        id,
        eventos: rx,
        mando,
        hilo,
    })
}

/// Velocidad suavizada, tiempo restante honesto (§7.2 de fase1; §3.1 de
/// fase3) y qué limita la copia (§3.2 de fase3).
pub(crate) struct Muestreo {
    inicio: Instant,
    ultimo_t: Instant,
    ultimo_bytes: u64,
    ema: f64,
    estimador: crate::Estimador,
    muestras: crate::limitante::Muestras,
    histeresis: crate::Histeresis,
}

impl Muestreo {
    pub(crate) fn nuevo() -> Self {
        let ahora = Instant::now();
        Self {
            inicio: ahora,
            ultimo_t: ahora,
            ultimo_bytes: 0,
            ema: 0.0,
            estimador: crate::Estimador::nuevo(),
            muestras: crate::limitante::Muestras::default(),
            histeresis: crate::Histeresis::nueva(),
        }
    }

    pub(crate) fn progreso(&mut self, ctx: &Contexto, fase: Fase) -> Progreso {
        let c = &ctx.c;
        let bytes = c.bytes_hechos.load(Ordering::Relaxed);
        let ahora = Instant::now();
        let dt = ahora.duration_since(self.ultimo_t).as_secs_f64();
        if dt > 0.0 {
            let instantanea = bytes.saturating_sub(self.ultimo_bytes) as f64 / dt;
            // Media móvil exponencial con constante de ~5 s.
            let alfa = 1.0 - (-dt / 5.0).exp();
            self.ema += alfa * (instantanea - self.ema);
            self.ultimo_t = ahora;
            self.ultimo_bytes = bytes;
        }
        // --- R1: lo apartado por el usuario no cuenta en los totales ---
        let (ficheros_apartados, bytes_apartados) = ctx.mando.cola.apartados();
        let total = c
            .bytes_total
            .load(Ordering::Relaxed)
            .saturating_sub(bytes_apartados);
        let definitivo = c.escaneo_terminado.load(Ordering::Relaxed);
        let ficheros_hechos = c.ficheros_hechos.load(Ordering::Relaxed);
        let ficheros_total = c
            .ficheros_total
            .load(Ordering::Relaxed)
            .saturating_sub(ficheros_apartados);
        // --- fin R1 ---
        let t = self.inicio.elapsed();
        let estado = efectivo(ctx, ctx.mando.estado());
        let trabajo = trabajo_pendiente(ctx);
        let estimacion = self.estimador.muestra(
            t,
            &crate::EntradaEstimador {
                bytes_hechos: bytes,
                bytes_total: total,
                ficheros_hechos,
                ficheros_total,
                total_definitivo: definitivo,
                activa: estado == EstadoTarea::EnCurso,
                bytes_copiados: trabajo.map(|x| x.copiados),
                ficheros_por_confirmar: trabajo.map(|x| x.ficheros_por_confirmar),
                bytes_por_verificar: trabajo.map(|x| x.por_verificar),
                bytes_por_volcar: trabajo.and_then(|x| x.por_volcar),
            },
        );
        let cola = |a: &std::sync::atomic::AtomicI64| {
            u32::try_from(a.load(Ordering::Relaxed).max(0)).unwrap_or(u32::MAX)
        };
        let n = |a: &std::sync::atomic::AtomicU64| {
            u32::try_from(a.load(Ordering::Relaxed)).unwrap_or(u32::MAX)
        };
        let op = &ctx.peticion.opciones;
        let ejecutores = match ctx.discos.ejecutores.load(Ordering::Relaxed) {
            0 if op.hilos == 0 => 8,
            0 => op.hilos,
            n => u32::try_from(n).unwrap_or(u32::MAX),
        };
        let verificadores_n = match ctx.verificadores.load(Ordering::Relaxed) {
            0 => verificadores(op, ctx.sinc.agrupada(), ejecutores),
            m => m,
        };
        let mut acumulado = ctx.tiempos.leer();
        acumulado.ficheros = ficheros_hechos;
        acumulado.bytes = bytes;
        acumulado.tamano_medio = total.checked_div(ficheros_total).unwrap_or(0);
        acumulado.escaneo_terminado = definitivo;
        acumulado.en_cola = estado == EstadoTarea::EnCola;
        acumulado.capacidad_verificacion = u64::from(verificadores_n);
        // --- R1 ---
        acumulado.bytes_copiados = c.bytes_copiados.load(Ordering::Relaxed);
        // --- fin R1 ---
        let (reparto, ventana) = self.muestras.muestra(t, acumulado);
        let decidido = (reparto.en_cola || ventana >= crate::limitante::VENTANA_MINIMA)
            .then(|| crate::decidir_limitante(&reparto))
            .flatten();
        let limita = match estado {
            EstadoTarea::EnCurso | EstadoTarea::EnCola => self.histeresis.muestra(t, decidido),
            _ => None,
        };
        // --- R1: capacidades y reparto (rediseño §2.4) ---
        let activa = matches!(estado, EstadoTarea::EnCurso | EstadoTarea::EnCola);
        let con_datos = activa && (reparto.en_cola || ventana >= crate::limitante::VENTANA_MINIMA);
        let capacidades = if con_datos {
            crate::limitante::capacidades(&reparto, ventana)
        } else {
            crate::limitante::Capacidades::default()
        };
        let reparto_limitantes = if con_datos {
            crate::limitante::repartir(&reparto)
        } else {
            Vec::new()
        };
        // --- fin R1 ---
        Progreso {
            fase,
            bytes_hechos: bytes,
            bytes_total: total,
            ficheros_hechos,
            ficheros_total,
            total_definitivo: definitivo,
            bytes_verificados: c.bytes_verificados.load(Ordering::Relaxed),
            velocidad: self.ema.max(0.0) as u64,
            restante_s: estimacion.restante_s,
            restante_minimo_s: estimacion.restante_minimo_s,
            limita,
            fichero_actual: bloquear(&ctx.fichero_actual).clone().map(RutaEvento),
            errores: c.errores.load(Ordering::Relaxed),
            conflictos_pendientes: c.conflictos_pendientes.load(Ordering::Relaxed),
            motor: MetricasMotor {
                cola_escaneo: cola(&c.cola_escaneo),
                // --- R1: lotes en la cola viva ---
                cola_ejecucion: u32::try_from(ctx.mando.cola.lotes_pendientes().max(0))
                    .unwrap_or(u32::MAX),
                // --- fin R1 ---
                cola_verificacion: cola(&c.cola_verificacion),
                cola_diario: cola(&c.cola_diario),
                ejecutores_activos: n(&c.ejecutores_activos),
                ejecutores,
                verificadores_activos: n(&c.verificadores_activos),
                verificadores: verificadores_n,
                cola_sincronizacion: ctx.sinc.agrupada().then(|| cola(&c.cola_sincronizacion)),
                bytes_copiados: trabajo.map(|x| x.copiados),
                ficheros_por_confirmar: trabajo.map(|x| x.ficheros_por_confirmar),
                bytes_por_verificar: trabajo.map(|x| x.por_verificar),
                bytes_por_volcar: trabajo.and_then(|x| x.por_volcar),
                buffers: bloquear(&ctx.etapas)
                    .as_ref()
                    .map(crate::evento::LlenadoBuffers::de),
            },
            // --- R1 ---
            capacidad_lectura: capacidades.lectura,
            capacidad_escritura: capacidades.escritura,
            coste_por_fichero: capacidades.coste_por_fichero,
            reparto: reparto_limitantes,
            // --- fin R1 ---
        }
    }
}

// --- R1: evento `cola` (rediseño §2.4) ---

/// Lo que dura como mínimo entre dos eventos `cola`.
const INTERVALO_COLA: Duration = Duration::from_millis(250);

/// Emite la instantánea de la cola cuando cambia, como mucho cada
/// [`INTERVALO_COLA`].
struct EventoCola {
    activo: bool,
    ultimo: Option<crate::EstadoCola>,
    proximo: Instant,
}

impl EventoCola {
    fn nuevo(activo: bool) -> Self {
        Self {
            activo,
            ultimo: None,
            proximo: Instant::now(),
        }
    }

    /// `ya`: sin esperar al intervalo (la última, al terminar).
    fn muestrear(&mut self, ctx: &Contexto, ya: bool) {
        if !self.activo || (!ya && Instant::now() < self.proximo) {
            return;
        }
        self.proximo = Instant::now() + INTERVALO_COLA;
        let estado = ctx.mando.cola.instantanea();
        if self.ultimo.as_ref() != Some(&estado) {
            self.ultimo = Some(estado.clone());
            // Discreto (bloqueante): sin huecos en `seq`. Como mucho 4 por
            // segundo.
            ctx.emitir(CuerpoEvento::Cola(estado));
        }
    }
}

// --- fin R1 ---

/// Trabajo por hacer de lo ya copiado (ver [`crate::EntradaEstimador`]).
#[derive(Debug, Clone, Copy)]
struct Trabajo {
    copiados: u64,
    ficheros_por_confirmar: u64,
    por_verificar: u64,
    por_volcar: Option<u64>,
}

fn trabajo_pendiente(ctx: &Contexto) -> Option<Trabajo> {
    let op = &ctx.peticion;
    if op.operacion == crate::Operacion::Verificar {
        return None;
    }
    let c = &ctx.c;
    let leer = |a: &std::sync::atomic::AtomicU64| a.load(Ordering::Relaxed);
    let copiados = leer(&c.bytes_copiados);
    let por_verificar = if op.opciones.verificacion == crate::Verificacion::Ninguna {
        0
    } else {
        (copiados + leer(&c.clonados_por_verificar))
            .saturating_sub(leer(&c.bytes_verificados) + leer(&c.verificacion_abandonada))
    };
    // Lo que el sistema tiene sin escribir es de todos los procesos: como
    // mucho, lo nuestro sin sincronizar.
    let por_volcar = ctx
        .sistema
        .bytes_sucios()
        .map(|sucios| sucios.min(copiados.saturating_sub(leer(&c.bytes_sincronizados))));
    // Un fichero copiado que después falla queda contado como copiado y sin
    // confirmar: el error es de un fichero por fallo, y solo en la estimación.
    let ficheros_por_confirmar =
        leer(&c.ficheros_copiados).saturating_sub(leer(&c.ficheros_copiados_confirmados));
    Some(Trabajo {
        copiados,
        ficheros_por_confirmar,
        por_verificar,
        por_volcar,
    })
}

/// Verificadores: los pedidos o, en automático, la mitad de los ejecutores;
/// con sincronización agrupada, tantos como ejecutores (sin `fsync` por
/// fichero, verificar, aplicar metadatos y renombrar pasa a ser lo más
/// lento de cada fichero).
fn verificadores(op: &crate::Opciones, agrupada: bool, ejecutores: u32) -> u32 {
    match op.hilos_verificacion {
        0 if agrupada => ejecutores,
        0 => (ejecutores / 2).max(1),
        v => v,
    }
}

fn fase_actual(ctx: &Contexto) -> Fase {
    let c = &ctx.c;
    if c.escaneo_terminado.load(Ordering::Relaxed)
        && ctx.mando.cola.lotes_pendientes() <= 0
        && c.ejecutores_activos.load(Ordering::Relaxed) == 0
        && (c.verificadores_activos.load(Ordering::Relaxed) > 0
            || c.cola_verificacion.load(Ordering::Relaxed) > 0)
    {
        Fase::Verificando
    } else {
        Fase::Copiando
    }
}

/// Estado de la tarea a partir del del mando: `en_curso` sin nada más que
/// hacer que esperar decisiones es `esperando_decisiones`.
fn efectivo(ctx: &Contexto, estado: EstadoTarea) -> EstadoTarea {
    match estado {
        EstadoTarea::EnCurso if ctx.c.esperando_decisiones.load(Ordering::SeqCst) => {
            EstadoTarea::EsperandoDecisiones
        }
        e => e,
    }
}

/// Informe a partir de los contadores.
pub(crate) fn informe(
    ctx: &Contexto,
    resultado: Resultado,
    estado: EstadoTarea,
    inicio_ms: i64,
    duracion: Duration,
) -> Informe {
    let datos = std::mem::take(&mut *bloquear(&ctx.informe));
    let duracion_ms = u64::try_from(duracion.as_millis()).unwrap_or(u64::MAX);
    let bytes = ctx.c.bytes_llevados.load(Ordering::Relaxed);
    Informe {
        id_tarea: ctx.id.to_string(),
        resultado,
        estado,
        inicio_ms,
        duracion_ms,
        ficheros: ctx.c.ficheros_llevados.load(Ordering::Relaxed),
        bytes,
        bytes_verificados: ctx.c.bytes_verificados.load(Ordering::Relaxed),
        velocidad_media: bytes
            .saturating_mul(1000)
            .checked_div(duracion_ms)
            .unwrap_or(0),
        acciones: datos.acciones,
        avisos: ctx.c.avisos.load(Ordering::Relaxed),
        errores: datos.errores,
    }
}

fn guardar<T>(
    r: Result<JoinHandle<Option<T>>, ErrorMotor>,
    v: &mut Vec<JoinHandle<Option<T>>>,
    error: &mut Option<ErrorMotor>,
) {
    match r {
        Ok(h) => v.push(h),
        Err(e) => {
            if error.is_none() {
                *error = Some(e);
            }
        }
    }
}

// --- Fase 6: presupuesto de hilos entre copias del proceso (fase6 §10) ---

/// Copias en marcha en el proceso (la ventana lleva varias a la vez).
static TAREAS_EN_MARCHA: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Cuenta una copia en marcha mientras vive.
struct EnMarcha;

impl EnMarcha {
    /// Cuenta esta copia y devuelve cuántas hay con ella.
    fn nueva() -> (Self, usize) {
        let n = TAREAS_EN_MARCHA.fetch_add(1, Ordering::SeqCst) + 1;
        (Self, n)
    }
}

impl Drop for EnMarcha {
    fn drop(&mut self) {
        TAREAS_EN_MARCHA.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Copias con las que se reparten los hilos. En los tests del motor (que
/// lanzan muchas copias a la vez en el mismo proceso, de pruebas distintas)
/// solo si se pide con `COPYZA_PRUEBA_REPARTO`.
fn tareas_para_reparto(n: usize) -> usize {
    #[cfg(feature = "pruebas")]
    {
        if std::env::var_os("COPYZA_PRUEBA_REPARTO").is_none() {
            return 1;
        }
    }
    n
}

// --- fin Fase 6 ---

fn coordinar(
    ctx: Arc<Contexto>,
    prep: Preparada,
    emisor: Arc<Emisor>,
    diario: Option<Arc<Diario>>,
) -> Result<Informe, ErrorMotor> {
    let inicio_ms = ahora_ms();
    let inicio = Instant::now();
    let op = ctx.peticion.opciones.clone();
    let simular = op.simular;
    // Discos físicos de los orígenes y del destino (fase2 §3.4, §3.5).
    let destino_tarea = match &ctx.peticion.destino {
        Destino::Carpeta(d) | Destino::Ruta(d) => d.clone(),
    };
    let discos_origenes: Vec<crate::DiscosRuta> = ctx
        .peticion
        .origenes
        .iter()
        .map(|o| crate::DiscosRuta::de(&*ctx.sistema, o))
        .collect();
    let discos_destino = crate::DiscosRuta::de(&*ctx.sistema, &destino_tarea);
    ctx.ritmo.fijar_discos(&discos_destino.discos);
    // --- Fase 6: con muchas copias a la vez, menos hilos por copia ---
    let (_en_marcha, tareas) = EnMarcha::nueva();
    let tareas = tareas_para_reparto(tareas);
    ctx.discos.fijar_tareas(tareas);
    // --- fin Fase 6 ---
    let discos = DiscosTarea {
        origenes: discos_origenes.iter().map(|d| d.discos.clone()).collect(),
        destino: discos_destino.discos.clone(),
    };
    // Ejecutores previstos: los de cada clave de cola de las raíces de los
    // orígenes (los grupos se crean al planificar el primer lote de cada
    // clave; un punto de montaje dentro de un origen puede añadir otro).
    let (n, _varias_claves) = {
        let mut claves = Vec::new();
        let mut n = 0;
        for o in &discos.origenes {
            let clave = Discos::clave(o, &discos.destino);
            if !claves.contains(&clave) {
                let clase = o
                    .iter()
                    .chain(&discos.destino)
                    .map(crate::cola_discos::clase_efectiva)
                    .min_by_key(|c| crate::cola_discos::paralelismo(*c, false))
                    .unwrap_or(copyza_io::ClaseDisco::Desconocido);
                n += ctx.discos.paralelismo(clase, false);
                claves.push(clave);
            }
        }
        (n.max(1), claves.len() > 1)
    };
    // Sincronización agrupada (fase2 §3.1): hay sincronizador entre
    // ejecutores y verificadores si se pide y el destino lo admite.
    let agrupada = !simular
        && op.sincronizacion == Sincronizacion::Agrupada
        && ctx.sistema.sincronizacion_volumen(&prep.base) != SincronizacionVolumen::No;
    ctx.sinc.activar(agrupada);
    let m = verificadores(&op, agrupada, u32::try_from(n).unwrap_or(u32::MAX)) as usize;
    ctx.verificadores
        .store(u32::try_from(m).unwrap_or(u32::MAX), Ordering::Relaxed);
    ctx.emitir(CuerpoEvento::Inicio {
        id_tarea: ctx.id.to_string(),
        operacion: ctx.peticion.operacion,
        origenes: ctx
            .peticion
            .origenes
            .iter()
            .cloned()
            .map(RutaEvento)
            .collect(),
        destino: RutaEvento(match &ctx.peticion.destino {
            Destino::Carpeta(d) | Destino::Ruta(d) => d.clone(),
        }),
        reanudada: ctx.reanudada,
        backend: ctx.backend.nombre().to_owned(),
        hilos: u32::try_from(n).unwrap_or(u32::MAX),
        diario: diario.as_ref().map(|d| RutaEvento(d.ruta().to_path_buf())),
        discos_origenes,
        discos_destino: Some(discos_destino),
    });

    // Entre tareas (fase2 §3.5): en HDD y USB, una tarea por disco. Si otra
    // lo tiene, esta espera en `en_cola` (Ctrl+C la cancela sin más).
    let mut ultimo_estado = EstadoTarea::EnCurso;
    let mut muestreo = Muestreo::nuevo();
    let _cerrojos = if simular {
        crate::cola_discos::Cerrojos::default()
    } else {
        let mut todos: Vec<copyza_io::DiscoFisico> = discos.destino.clone();
        todos.extend(discos.origenes.iter().flatten().cloned());
        let ids = crate::cola_discos::exclusivos(&todos);
        // --- R6: el árbitro de turnos del proceso la conoce por su id ---
        let id = ctx.id;
        // --- fin R6 ---
        crate::cola_discos::esperar_discos(id, &ids, &todos, &ctx.mando, || {
            emitir_estados(&ctx, &mut ultimo_estado, diario.as_deref());
            // En la cola también hay progreso: lleva `limita: en_cola`.
            if ultimo_estado == EstadoTarea::EnCola {
                emisor.emitir_progreso(CuerpoEvento::Progreso(
                    muestreo.progreso(&ctx, Fase::Preparando),
                ));
            }
        })
    };

    // Canales (§2.1). Todos acotados salvo el de reinyección al planificador
    // (pocos mensajes; acotarlo podría interbloquear). Los mensajes van en
    // `Box`: un canal acotado reserva sus huecos al crearse, y con los
    // mensajes en línea (144, 352 y 528 bytes) eran 17 MiB por copia aunque
    // la cola estuviera vacía (`docs/diseno/fase6.md` §10).
    let (tx_ent, rx_ent) = bounded::<Box<Entrada>>(65_536);
    // Con sincronización agrupada, el sincronizador suelta un grupo entero
    // de una vez y se pone con el siguiente mientras los verificadores
    // trabajan: la cola tiene que caber al menos un grupo.
    let (tx_ver, rx_ver) = bounded::<Box<Escrito>>(if agrupada {
        2 * crate::sincronizador::MAX_FICHEROS
    } else {
        2 * m
    });
    let (tx_dia, rx_dia) = bounded::<Box<Confirmacion>>(8_192);
    let (tx_rei, rx_rei) = unbounded::<Box<Entrada>>();

    let mut otros: Vec<JoinHandle<Option<()>>> = Vec::new();
    let mut error_lanzar = None;
    let tx_dia = match diario.clone() {
        Some(d) => {
            let c = Arc::clone(&ctx);
            guardar(
                lanzar_hilo("diario", &ctx, move || hilo_diario(&c, &d, rx_dia)),
                &mut otros,
                &mut error_lanzar,
            );
            Some(tx_dia)
        }
        None => None,
    };
    let dinamicos: Arc<Mutex<Vec<JoinHandle<Option<()>>>>> = Arc::default();
    let colas = if simular {
        None
    } else {
        let salidas = Salidas {
            diario: tx_dia.clone(),
            reinyectar: tx_rei.clone(),
        };
        for i in 0..m {
            let (c, rx, s) = (Arc::clone(&ctx), rx_ver.clone(), salidas.clone());
            guardar(
                lanzar_hilo(&format!("verificador-{i}"), &ctx, move || {
                    verificador(&c, rx, s);
                }),
                &mut otros,
                &mut error_lanzar,
            );
        }
        let tx_escritos = if agrupada {
            let (tx_sin, rx_sin) = bounded::<Box<Escrito>>(2 * n);
            let (c, tv, s) = (Arc::clone(&ctx), tx_ver.clone(), salidas.clone());
            guardar(
                lanzar_hilo("sincronizador", &ctx, move || {
                    sincronizador(&c, rx_sin, tv, s)
                }),
                &mut otros,
                &mut error_lanzar,
            );
            tx_sin
        } else {
            tx_ver.clone()
        };
        // --- R1: cola viva (rediseño §2.1-§2.2) ---
        // Los ejecutores de cada grupo se lanzan con su primer trabajo (los
        // lanza el planificador a través de la `Lanzadera`) y lo piden a la
        // cola viva.
        ctx.mando.cola.configurar(op.umbral_pequeno, op.orden_cola);
        let ctx_l = Arc::clone(&ctx);
        let din = Arc::clone(&dinamicos);
        Some(crate::cola_viva::Lanzadera::nueva(Box::new(
            move |g, numeros| {
                for i in numeros {
                    let (c, tv, s, g) = (
                        Arc::clone(&ctx_l),
                        tx_escritos.clone(),
                        salidas.clone(),
                        Arc::clone(&g),
                    );
                    let nombre = format!("ejecutor-{}-{i}", g.indice);
                    if let Ok(h) = lanzar_hilo(&nombre, &ctx_l, move || {
                        con_grupo(g, || ejecutor(&c, i, tv, s));
                    }) {
                        ctx_l.discos.ejecutores.fetch_add(1, Ordering::Relaxed);
                        bloquear(&din).push(h);
                    }
                }
            },
        )))
        // --- fin R1 ---
    };
    drop((rx_ver, tx_rei, tx_ver));
    let mut planificador = Vec::new();
    {
        let c = Arc::clone(&ctx);
        let raices = prep.raices.clone();
        let info = prep.info_destino.clone();
        let tx_d = tx_dia.clone();
        guardar(
            lanzar_hilo("planificador", &ctx, move || {
                Planificador::nuevo(&c, raices, info, colas, discos, tx_d).ejecutar(rx_ent, rx_rei)
            }),
            &mut planificador,
            &mut error_lanzar,
        );
    }
    {
        let c = Arc::clone(&ctx);
        let tx_d = tx_dia.clone();
        guardar(
            lanzar_hilo("escaner", &ctx, move || escanear(&c, tx_ent, tx_d)),
            &mut otros,
            &mut error_lanzar,
        );
    }
    // El coordinador no se queda con ningún extremo de los canales: así cada
    // etapa ve el cierre de la anterior.
    drop(tx_dia);

    // Progreso y estado hasta que terminen todos.
    let mut ritmo = crate::ritmo::Ritmo::nuevo(&ctx);
    // --- Fase 6: optimizador ---
    let mut optimizador = crate::optimizador::Optimizador::nuevo(
        &ctx,
        crate::optimizador::Capacidades {
            escaneo: 65_536,
            sincronizacion: if agrupada { 2 * n as u64 } else { 0 },
            verificacion: if agrupada {
                2 * crate::sincronizador::MAX_FICHEROS as u64
            } else {
                2 * m as u64
            },
            diario: 8_192,
        },
        tareas,
    );
    // --- fin Fase 6 ---
    let mut limitador = crate::limitador::Limitador::nuevo(&ctx);
    let intervalo = Duration::from_millis(op.intervalo_progreso_ms.max(10));
    let mut proximo = Instant::now() + intervalo;
    // --- R1: evento `cola` ---
    let mut cola_evento = EventoCola::nuevo(op.eventos_cola && !simular);
    // --- fin R1 ---
    loop {
        // Los ejecutores solo los lanza el planificador: cuando él termina,
        // la lista ya no crece.
        let terminado = planificador.iter().all(JoinHandle::is_finished)
            && otros.iter().all(JoinHandle::is_finished)
            && bloquear(&dinamicos).iter().all(JoinHandle::is_finished);
        emitir_estados(&ctx, &mut ultimo_estado, diario.as_deref());
        if terminado {
            break;
        }
        ritmo.muestrear(&ctx);
        optimizador.muestrear(&ctx);
        // --- R1: límite en caliente y evento `cola` ---
        if let Some(limite) = ctx.mando.tomar_limite() {
            ctx.discos.freno.fijar_fijo(limite);
            limitador.fijar_limite(limite);
        }
        cola_evento.muestrear(&ctx, false);
        // --- fin R1 ---
        limitador.muestrear(&ctx);
        if Instant::now() >= proximo {
            proximo = Instant::now() + intervalo;
            emisor.emitir_progreso(CuerpoEvento::Progreso(
                muestreo.progreso(&ctx, fase_actual(&ctx)),
            ));
        }
        std::thread::sleep(Duration::from_millis(5));
    }

    // --- R1: la última instantánea (la cola vacía) ---
    cola_evento.muestrear(&ctx, true);
    // --- fin R1 ---
    let mut carpetas: Vec<CarpetaPlan> = Vec::new();
    for h in planificador {
        match h.join() {
            Ok(Some(c)) => carpetas = c,
            _ => ctx.abortar(),
        }
    }
    otros.append(&mut bloquear(&dinamicos));
    for h in otros {
        if !matches!(h.join(), Ok(Some(()))) {
            ctx.abortar();
        }
    }
    if error_lanzar.is_some() {
        ctx.abortar();
    }

    let abortado = ctx.abortado();
    let mut fatal = bloquear(&ctx.fatal).take().or(error_lanzar);
    let cancelada = ctx.cancelado() && !abortado && fatal.is_none();
    if !abortado && fatal.is_none() && !simular {
        emisor.emitir_progreso(CuerpoEvento::Progreso(
            muestreo.progreso(&ctx, Fase::Terminando),
        ));
        fatal = fase_final(&ctx, &prep, &carpetas, cancelada, diario.as_deref());
    }
    let estado_final = if abortado || fatal.is_some() {
        EstadoTarea::Fallida
    } else if cancelada {
        EstadoTarea::Cancelada
    } else {
        EstadoTarea::Terminada
    };
    // En un corte (pánico) no se toca el diario: queda como lo dejaría un
    // `kill -9`.
    if !abortado && let Some(d) = &diario {
        let _ = d.registrar(&[Registro::Estado(estado_final)]);
    }
    if estado_final != ultimo_estado {
        ctx.emitir(CuerpoEvento::Estado {
            estado: estado_final,
            disco: None,
        });
    }
    let hay_errores = !bloquear(&ctx.informe).errores.is_empty();
    let saltados = bloquear(&ctx.informe).acciones.saltados_existentes > 0;
    let resultado = if estado_final == EstadoTarea::Fallida {
        Resultado::Fallida
    } else if cancelada {
        Resultado::Cancelada
    } else if hay_errores || saltados {
        Resultado::CompletadaConErrores
    } else {
        Resultado::Completada
    };
    let informe = informe(&ctx, resultado, estado_final, inicio_ms, inicio.elapsed());
    let vista_previa =
        (simular && estado_final == EstadoTarea::Terminada).then(|| *bloquear(&ctx.vista_previa));
    let mando = Arc::clone(&ctx.mando);
    drop(ctx);
    // --- I: historial ---
    if !simular && !abortado {
        // --- R2: recogida del registro ---
        let registro = emisor
            .registro()
            .map(|r| r.cerrar(informe.resultado, emisor.ms()));
        // --- fin R2 ---
        crate::historial::anotar_tarea(&prep, &informe, diario.as_deref(), registro);
    }
    // --- fin I ---
    // Terminada sin errores: el diario ya no hace falta. Con errores se
    // conserva (estado `terminada`, no se lista como pendiente).
    if let Some(d) = diario {
        let ruta = d.ruta().to_path_buf();
        drop(d);
        if estado_final == EstadoTarea::Terminada && informe.errores.is_empty() {
            let _ = std::fs::remove_file(&ruta);
        }
    }
    mando.marcar_terminada();
    if let Some(resumen) = vista_previa {
        emisor.emitir(CuerpoEvento::VistaPrevia(resumen));
    }
    emisor.emitir(CuerpoEvento::Fin(informe.clone()));
    drop(emisor);
    if abortado {
        return Err(ErrorMotor::Interno(
            "un hilo del motor se detuvo de forma inesperada (corte o pánico)".to_owned(),
        ));
    }
    match fatal {
        Some(e) => Err(e),
        None => Ok(informe),
    }
}

/// Emite cada cambio de estado del mando, en orden y sin muestrear (una
/// pausa por falta de espacio que dure menos que una vuelta también tiene su
/// `estado`), y después el estado de ahora, que además cubre
/// `esperando_decisiones` (lo decide el planificador). Lo anota en el diario,
/// salvo `en_cola`, que no es un estado de la tarea guardada.
fn emitir_estados(ctx: &Contexto, ultimo_estado: &mut EstadoTarea, diario: Option<&Diario>) {
    // --- R6: el turno entre copias, antes que el estado que lo acompaña ---
    if let Some((espera, por)) = ctx.mando.tomar_turno() {
        ctx.emitir(CuerpoEvento::Turno {
            espera,
            por: por.map(|p| p.to_string()),
        });
    }
    // --- fin R6 ---
    let mut estados = ctx.mando.tomar_transiciones();
    estados.push(ctx.mando.estado());
    for estado in estados {
        let estado = efectivo(ctx, estado);
        if estado != *ultimo_estado {
            *ultimo_estado = estado;
            let disco = if estado == EstadoTarea::EnCola {
                ctx.mando.disco_en_cola()
            } else {
                None
            };
            ctx.emitir(CuerpoEvento::Estado { estado, disco });
            if estado != EstadoTarea::EnCola
                && let Some(d) = diario
                && !ctx.abortado()
                && let Err(e) = d.registrar(&[Registro::Estado(estado)])
            {
                ctx.error_fatal(e);
            }
        }
    }
}

fn hay_metadatos(m: &copyza_io::OpcionesMetadatos) -> bool {
    m.fechas || m.permisos || m.propietario || m.xattrs || m.acl || m.flujos_alternativos
}

/// Fase final (§3.2): metadatos de carpetas de dentro afuera (crear ficheros
/// dentro cambia su fecha), borrado de carpetas de origen vacías al mover y
/// limpieza de temporales de esta tarea.
fn fase_final(
    ctx: &Contexto,
    prep: &Preparada,
    carpetas: &[CarpetaPlan],
    cancelada: bool,
    diario: Option<&Diario>,
) -> Option<ErrorMotor> {
    // Temporales de esta tarea que pudieran quedar (de un corte anterior).
    // Antes que los metadatos: borrar un fichero cambia la fecha de su carpeta.
    let mut dirs: BTreeSet<PathBuf> = carpetas.iter().map(|c| c.destino.clone()).collect();
    for r in &prep.raices {
        if let Some(p) = r.parent() {
            dirs.insert(p.to_path_buf());
        }
    }
    // Orígenes ya movidos que no se escanearon: sus carpetas de destino no
    // están en el plan, pero pueden tener temporales del corte. Se recorren
    // sin seguir enlaces.
    for &i in &ctx.origenes_movidos {
        let mut pila = vec![prep.raices[usize::from(i)].clone()];
        while let Some(d) = pila.pop() {
            if !ctx
                .sistema
                .estado(&d)
                .is_ok_and(|e| e.tipo == TipoEntrada::Carpeta)
            {
                continue;
            }
            if let Ok(hijos) = ctx.sistema.listar(&d) {
                pila.extend(
                    hijos
                        .into_iter()
                        .filter(|h| h.estado.tipo == TipoEntrada::Carpeta)
                        .map(|h| d.join(h.nombre)),
                );
            }
            dirs.insert(d);
        }
    }
    let prefijo = format!("{PREFIJO_TEMPORAL}{}-", ctx.id);
    for d in dirs {
        // Nada se borra a través de un enlace (§6.3).
        if ctx.destino_con_enlace(&d).is_some() {
            continue;
        }
        // Solo los nombres: con el `lstat` de cada entrada serían una
        // llamada al sistema más por fichero copiado.
        if let Ok(lista) = ctx.sistema.listar_nombres(&d) {
            for nombre in lista {
                if es_temporal(&nombre) && nombre.to_str().is_some_and(|s| s.starts_with(&prefijo))
                {
                    let _ = ctx.sistema.borrar_fichero(&d.join(&nombre));
                }
            }
        }
    }
    let mut registros = Vec::new();
    let mut orden: Vec<&CarpetaPlan> = carpetas.iter().collect();
    orden.sort_by_key(|c| std::cmp::Reverse(c.profundidad));
    if !cancelada {
        let opciones = &ctx.peticion.opciones.metadatos;
        for c in &orden {
            if hay_metadatos(opciones) && ctx.destino_con_enlace(&c.destino).is_none() {
                let fallo = match ctx
                    .sistema
                    .copiar_metadatos(&c.origen, &c.destino, opciones)
                {
                    Ok(inf) => !inf.fallos.is_empty(),
                    Err(_) => true,
                };
                if fallo {
                    ctx.aviso(
                        TipoAviso::MetadatosParciales,
                        Some(c.destino.clone()),
                        "No se pudieron copiar todos los metadatos de la carpeta.",
                    );
                }
            }
            registros.push(Registro::CarpetaTerminada(c.clave.clone()));
        }
        // Mover: las carpetas de origen se borran solo si quedaron vacías
        // (lo que falló o se saltó sigue en el origen). Antes del `rmdir` se
        // comprueba que está vacía: en macOS, `rmdir` de una carpeta en la
        // que solo quedan ficheros «._*» los borra sin avisar (los toma por
        // AppleDouble huérfanos) y se perdería lo que no se pudo mover.
        if ctx.peticion.operacion == Operacion::Mover {
            for c in &orden {
                if ctx.origen_con_enlace(&c.clave, &c.origen).is_none()
                    && ctx.sistema.listar(&c.origen).is_ok_and(|l| l.is_empty())
                    && ctx.sistema.borrar_carpeta_vacia(&c.origen).is_ok()
                {
                    registros.push(Registro::CarpetaOrigenBorrada(c.clave.clone()));
                }
            }
        }
    }
    if let Some(d) = diario
        && !registros.is_empty()
        && let Err(e) = d.registrar(&registros)
    {
        return Some(e);
    }
    None
}
