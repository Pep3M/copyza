// SPDX-License-Identifier: GPL-3.0-or-later

//! Receptor: decide qué necesita de cada entrada, escribe lo que llega con las
//! mismas garantías que la copia local y confirma (fase5 §5 y §7).
//!
//! ```text
//!  transporte ──▶ hilo principal ──▶ finalizadores ×4 ──▶ diario ──▶ confirmaciones
//!                 (respuestas,        (fsync, relectura       (sync de volumen,
//!                  escritura en el     sin caché y hash,       renombrados, fsync
//!                  temporal)           metadatos)              de carpetas, redb)
//! ```
//!
//! Ciclo de un fichero, como en la copia local (fase1 §3.1):
//!
//! 1. Temporal `.copyza-<id>-<xxh3(ruta)>.tmp` en la carpeta del destino
//!    final. El nombre es determinista: al reanudar se reutiliza.
//! 2. Los datos se escriben en orden; cada 32 MiB (o 2 s) se sincroniza el
//!    temporal y se anota en el diario cuánto hay (reanudación por trozo).
//! 3. Completo: `fsync` (o sincronización del volumen agrupada), relectura
//!    sin caché y BLAKE3 contra la huella del manifiesto.
//! 4. Fecha y permisos sobre el temporal.
//! 5. Renombrado atómico al nombre final (sin sustituir, salvo que la
//!    política lo pida), `fsync` de la carpeta y anotación `hecho`.
//! 6. Confirmación al emisor.
//!
//! Nunca aparece un nombre final con contenido a medias o sin verificar.

use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};

use copyza_core::{ClaveRuta, IdTarea};
use copyza_hash::{Algoritmo, HashEnFlujo};
use copyza_io::{
    Backend, ErrorIo, Estrategia, Hecho, IdTrabajo, Lectura, Observador, PoolDeBuffers, Reemplazo,
    SincronizacionVolumen, SistemaFicheros,
};
use crossbeam_channel::{Receiver, Sender, bounded, unbounded};

use crate::compresion::Descompresor;
use crate::diario_red::{DiarioRed, EstadoRed};
use crate::informe::{Fallo, Informe, Progreso};
use crate::mensaje::{
    ClaseEntrada, Compresion, Confirmacion, Datos, Entrada, LONGITUD_HUELLA, Manifiesto,
    MensajeError, MotivoListo, Necesita, OpcionesReceptor, Respuesta, Resultado, Resumen, SiExiste,
    capacidad, tipo,
};
use crate::trama::{EscritorTramas, LectorTramas};
use crate::{ErrorRed, codec, rutas};

/// Cada cuántos bytes recibidos de un fichero se hace duradero el temporal y
/// se anota para reanudar.
const PERSISTIR_CADA: u64 = 32 << 20;
/// …o cada cuánto tiempo, si llega despacio.
const PERSISTIR_TRAS: Duration = Duration::from_secs(2);

/// Hilos que terminan ficheros (sincronizar, releer, metadatos).
const FINALIZADORES: usize = 4;

/// Tamaño mínimo para buscar el mismo contenido en otra ruta del destino
/// (hay que leer y hashear los candidatos).
const MINIMO_DEDUP_ARBOL: u64 = 64 * 1024;

/// Ficheros del destino que se indexan por tamaño, como mucho.
const MAXIMO_INDICE: usize = 200_000;

/// Dónde y cómo recibir.
#[derive(Debug, Clone)]
pub struct ConfigReceptor {
    /// Ruta de destino.
    pub destino: PathBuf,
    /// Cuántos orígenes manda el emisor.
    pub origenes: u32,
    /// Copiar dentro de `destino` aunque no exista (acababa en separador).
    pub dentro: bool,
    /// Cómo escribir.
    pub opciones: OpcionesReceptor,
    /// Identificador de la transferencia (nombre del diario y temporales).
    pub id: u64,
    /// Carpeta del diario de la red. `None`: la de por defecto; si no hay
    /// (sin carpeta personal), no se puede reanudar.
    pub carpeta_diario: Option<PathBuf>,
}

/// Un fichero que se espera recibir.
#[derive(Debug, Clone)]
struct Esperado {
    rel_bytes: Vec<u8>,
    rel: String,
    final_: PathBuf,
    temporal: PathBuf,
    tamano: u64,
    huella: [u8; LONGITUD_HUELLA],
    mtime_s: i64,
    mtime_ns: u32,
    modo: u32,
    reemplazo: bool,
    desde: u64,
}

struct Abierto {
    esp: Esperado,
    fichero: File,
    recibido: u64,
    hash: Option<HashEnFlujo>,
    persistido: u64,
    cuando: Instant,
}

#[derive(Debug, Clone)]
enum Contenido {
    Hecho(PathBuf, u64),
    Pendiente(u64),
}

enum TrabajoFinal {
    Verificar {
        id: u64,
        esp: Esperado,
        fichero: File,
        hash_memoria: Option<[u8; LONGITUD_HUELLA]>,
    },
    CopiarLocal {
        id: u64,
        esp: Esperado,
        de: PathBuf,
    },
    Parar,
}

struct Terminado {
    id: u64,
    esp: Esperado,
    /// `Ok(true)`: escrito con datos de la red; `Ok(false)`: copiado en el
    /// destino.
    resultado: Result<bool, (bool, String)>,
}

struct Compartido {
    escritor: Mutex<EscritorTramas>,
    diario: Option<DiarioRed>,
    esperados: Mutex<HashMap<u64, Esperado>>,
    contenidos: Mutex<HashMap<[u8; LONGITUD_HUELLA], Contenido>>,
    duplicados: Mutex<HashMap<u64, Vec<(u64, Esperado)>>>,
    pendientes: Mutex<u64>,
    cambio: Condvar,
    sistema: Arc<dyn SistemaFicheros>,
    backend: Arc<dyn Backend>,
    opciones: OpcionesReceptor,
    sync_volumen: SincronizacionVolumen,
    destino: PathBuf,
    progreso: Arc<Progreso>,
    escritos: AtomicU64,
    copiados_en_destino: AtomicU64,
    bytes_copiados_en_destino: AtomicU64,
    fallidos: Mutex<Vec<Fallo>>,
}

impl Compartido {
    fn sumar_pendiente(&self, n: u64) {
        if let Ok(mut p) = self.pendientes.lock() {
            *p += n;
        }
    }

    fn restar_pendientes(&self, n: u64) {
        if let Ok(mut p) = self.pendientes.lock() {
            *p = p.saturating_sub(n);
        }
        self.cambio.notify_all();
    }

    fn esperar_pendientes(&self) {
        let Ok(mut p) = self.pendientes.lock() else {
            return;
        };
        while *p > 0 {
            match self.cambio.wait(p) {
                Ok(g) => p = g,
                Err(_) => return,
            }
        }
    }

    fn enviar(&self, t: u8, cuerpo: &[u8]) -> Result<(), ErrorRed> {
        let mut e = self
            .escritor
            .lock()
            .map_err(|_| ErrorRed::Local("escritor envenenado".into()))?;
        e.escribir(t, cuerpo)?;
        e.vaciar()
    }
}

/// Recibe por una conexión ya saludada (ver [`crate::sesion`]). Vuelve tras
/// enviar el resumen, o con el error que cortó la conexión (lo recibido
/// queda anotado para reanudar).
pub fn recibir(
    mut lector: LectorTramas,
    escritor: EscritorTramas,
    capacidades: u64,
    config: ConfigReceptor,
    progreso: Arc<Progreso>,
) -> Result<Informe, ErrorRed> {
    let inicio = Instant::now();
    let reanudar = capacidades & capacidad::REANUDACION != 0;
    let dedup = capacidades & capacidad::DEDUPLICACION != 0;
    let carpeta = config.dentro || config.origenes > 1 || config.destino.is_dir();
    let raiz_destino = if carpeta {
        config.destino.clone()
    } else {
        config
            .destino
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
    };
    if let Err(e) = std::fs::create_dir_all(&raiz_destino) {
        let m = format!(
            "no se puede crear el destino «{}»: {e}",
            raiz_destino.display()
        );
        let mut escritor = escritor;
        let _ = escritor.escribir(
            tipo::ERROR,
            &MensajeError {
                mensaje: m.clone(),
                reanudable: false,
            }
            .codificar(),
        );
        let _ = escritor.vaciar();
        return Err(ErrorRed::Local(m));
    }
    let diario = if reanudar {
        config
            .carpeta_diario
            .clone()
            .or_else(crate::diario_red::carpeta_por_defecto)
            .and_then(|c| DiarioRed::abrir(&c, config.id).ok())
    } else {
        None
    };
    let sistema = copyza_io::sistema_por_defecto();
    let sync_volumen = sistema.sincronizacion_volumen(&raiz_destino);
    let compartido = Arc::new(Compartido {
        escritor: Mutex::new(escritor),
        diario,
        esperados: Mutex::new(HashMap::new()),
        contenidos: Mutex::new(HashMap::new()),
        duplicados: Mutex::new(HashMap::new()),
        pendientes: Mutex::new(0),
        cambio: Condvar::new(),
        sistema,
        backend: copyza_io::backend_por_defecto(),
        opciones: config.opciones.clone(),
        sync_volumen,
        destino: raiz_destino.clone(),
        progreso,
        escritos: AtomicU64::new(0),
        copiados_en_destino: AtomicU64::new(0),
        bytes_copiados_en_destino: AtomicU64::new(0),
        fallidos: Mutex::new(Vec::new()),
    });

    let (final_tx, final_rx) = bounded::<TrabajoFinal>(64);
    let (term_tx, term_rx) = unbounded::<Terminado>();
    let mut finalizadores = Vec::new();
    for i in 0..FINALIZADORES {
        let c = Arc::clone(&compartido);
        let rx = final_rx.clone();
        let tx = term_tx.clone();
        finalizadores.push(
            std::thread::Builder::new()
                .name(format!("red-final-{i}"))
                .spawn(move || finalizar(&c, &rx, &tx))
                .map_err(|e| ErrorRed::Local(format!("hilo: {e}")))?,
        );
    }
    drop(final_rx);
    let h_diario = {
        let c = Arc::clone(&compartido);
        let tx = final_tx.clone();
        std::thread::Builder::new()
            .name("red-diario".into())
            .spawn(move || anotar(&c, &term_rx, &tx))
            .map_err(|e| ErrorRed::Local(format!("hilo: {e}")))?
    };

    let (persist_tx, h_persistidor) = if reanudar && compartido.diario.is_some() {
        let (tx, rx) = bounded::<Persistencia>(4);
        let c = Arc::clone(&compartido);
        let h = std::thread::Builder::new()
            .name("red-persistir".into())
            .spawn(move || persistir_en_hilo(&c, &rx))
            .map_err(|e| ErrorRed::Local(format!("hilo: {e}")))?;
        (Some(tx), Some(h))
    } else {
        (None, None)
    };
    let mut r = Recepcion {
        c: &compartido,
        config: &config,
        carpeta,
        reanudar,
        dedup,
        final_tx: &final_tx,
        term_tx: &term_tx,
        abiertos: HashMap::new(),
        descartados: HashSet::new(),
        carpetas: Vec::new(),
        indice: None,
        hashes_arbol: HashMap::new(),
        descompresor: Descompresor::nuevo()?,
        informe: Informe::default(),
        diario_vacio: compartido.diario.as_ref().is_none_or(DiarioRed::vacio),
        persistidor: persist_tx,
    };
    let resultado = r.bucle(&mut lector);
    if resultado.is_err() {
        // Corte: lo recibido de cada fichero a medias queda duradero y
        // anotado para seguir desde ahí.
        r.persistir_abiertos();
    } else {
        compartido.esperar_pendientes();
    }
    let carpetas = std::mem::take(&mut r.carpetas);
    let mut informe = std::mem::take(&mut r.informe);
    drop(r);
    if let Some(h) = h_persistidor {
        let _ = h.join();
    }
    for _ in 0..FINALIZADORES {
        let _ = final_tx.send(TrabajoFinal::Parar);
    }
    for h in finalizadores {
        let _ = h.join();
    }
    drop(term_tx);
    drop(final_tx);
    let _ = h_diario.join();
    drop(lector);

    if let Err(e) = resultado {
        let _ = compartido.enviar(tipo::ERROR, &MensajeError::de(&e).codificar());
        return Err(e);
    }

    // Fechas de las carpetas, de la más profunda a la menos (crear ficheros
    // dentro las cambia).
    if config.opciones.metadatos {
        let mut carpetas = carpetas;
        carpetas.sort_by_key(|(r, ..)| std::cmp::Reverse(r.components().count()));
        for (ruta, s, ns, modo) in carpetas {
            let _ = aplicar_metadatos(&ruta, s, ns, modo, true);
        }
    }

    informe.escritos = compartido.escritos.load(Ordering::Relaxed);
    informe.copiados_en_destino = compartido.copiados_en_destino.load(Ordering::Relaxed);
    informe.bytes_copiados_en_destino =
        compartido.bytes_copiados_en_destino.load(Ordering::Relaxed);
    if let Ok(mut f) = compartido.fallidos.lock() {
        informe.fallidos.append(&mut f);
    }
    let resumen = Resumen {
        ficheros_escritos: informe.escritos + informe.copiados_en_destino,
        bytes_escritos: Progreso::leer(&compartido.progreso.bytes_datos),
        fallidos: informe.fallidos.len() as u64,
    };
    compartido.enviar(tipo::RESUMEN, &resumen.codificar())?;
    informe.duracion = inicio.elapsed();
    if informe.fallidos.is_empty()
        && let Ok(c) = Arc::try_unwrap(compartido)
        && let Some(d) = c.diario
    {
        let _ = d.borrar();
    }
    Ok(informe)
}

struct Recepcion<'a> {
    c: &'a Arc<Compartido>,
    config: &'a ConfigReceptor,
    carpeta: bool,
    reanudar: bool,
    dedup: bool,
    final_tx: &'a Sender<TrabajoFinal>,
    term_tx: &'a Sender<Terminado>,
    abiertos: HashMap<u64, Abierto>,
    descartados: HashSet<u64>,
    carpetas: Vec<(PathBuf, i64, u32, u32)>,
    indice: Option<HashMap<u64, Vec<PathBuf>>>,
    hashes_arbol: HashMap<PathBuf, Option<[u8; LONGITUD_HUELLA]>>,
    descompresor: Descompresor,
    informe: Informe,
    /// El diario estaba vacío al empezar: no hace falta consultarlo.
    diario_vacio: bool,
    /// Hilo que hace duradero lo recibido de los ficheros a medias.
    persistidor: Option<Sender<Persistencia>>,
}

/// Lo recibido de un fichero a medias, para hacerlo duradero y anotarlo.
struct Persistencia {
    fichero: File,
    clave: Vec<u8>,
    estado: EstadoRed,
}

fn persistir_en_hilo(c: &Compartido, rx: &Receiver<Persistencia>) {
    while let Ok(p) = rx.recv() {
        if let Some(d) = &c.diario
            && p.fichero.sync_data().is_ok()
        {
            let _ = d.anotar_parcial(&p.clave, &p.estado);
        }
    }
}

impl Recepcion<'_> {
    fn bucle(&mut self, lector: &mut LectorTramas) -> Result<(), ErrorRed> {
        loop {
            let t = lector.leer()?;
            self.informe.bytes_red = lector.leidos();
            match t.tipo {
                tipo::MANIFIESTO => {
                    let m = Manifiesto::decodificar(&t.cuerpo)?;
                    let mut respuesta = Respuesta::default();
                    for e in m.entradas {
                        let id = e.id;
                        let n = self.decidir(e);
                        respuesta.items.push((id, n));
                    }
                    self.c.enviar(tipo::RESPUESTA, &respuesta.codificar())?;
                }
                tipo::FIN_MANIFIESTO => {
                    self.c.progreso.total_definitivo.store(1, Ordering::Relaxed);
                    self.c.enviar(tipo::FIN_MANIFIESTO, &[])?;
                }
                tipo::DATOS => self.datos(&t.cuerpo)?,
                tipo::ABANDONO => {
                    let mut l = codec::Lector::nuevo(&t.cuerpo);
                    let id = l.var()?;
                    let mensaje = l.texto()?.to_owned();
                    self.abandonar(id, &mensaje)?;
                }
                tipo::FIN_DATOS => {
                    if let Some(id) = self.abiertos.keys().next() {
                        return Err(ErrorRed::Protocolo(format!(
                            "fin de los datos con la entrada {id} a medias"
                        )));
                    }
                    self.informe.bytes_red = lector.leidos();
                    // Lo que se pidió y no llegó (el emisor dejó de
                    // reintentarlo): fallido.
                    let sin_llegar: Vec<Esperado> = self
                        .c
                        .esperados
                        .lock()
                        .map(|mut m| m.drain().map(|(_, e)| e).collect())
                        .unwrap_or_default();
                    for e in sin_llegar {
                        let _ = std::fs::remove_file(&e.temporal);
                        self.fallo(e.rel, "no se recibió (falló al verificarlo)".into());
                    }
                    return Ok(());
                }
                tipo::ERROR => {
                    return Err(MensajeError::decodificar(&t.cuerpo)?.a_error());
                }
                otro if otro >= tipo::PRIMERO_OPCIONAL => {}
                otro => {
                    return Err(ErrorRed::Protocolo(format!(
                        "mensaje inesperado {otro:#04x} en el receptor"
                    )));
                }
            }
        }
    }

    fn final_de(&self, rel: &Path) -> PathBuf {
        if self.carpeta {
            return self.config.destino.join(rel);
        }
        let mut c = rel.components();
        c.next();
        let resto = c.as_path();
        if resto.as_os_str().is_empty() {
            self.config.destino.clone()
        } else {
            self.config.destino.join(resto)
        }
    }

    fn temporal_de(&self, final_: &Path, rel: &Path) -> PathBuf {
        let nombre =
            copyza_core::nombre_temporal(IdTarea(self.config.id), &ClaveRuta::nueva(0, rel));
        final_
            .parent()
            .map_or_else(|| PathBuf::from(&nombre), |p| p.join(&nombre))
    }

    fn fallo(&mut self, rel: String, mensaje: String) -> Necesita {
        Progreso::sumar(&self.c.progreso.ficheros_hechos, 1);
        if let Ok(mut f) = self.c.fallidos.lock() {
            f.push(Fallo {
                ruta: rel,
                mensaje: mensaje.clone(),
            });
        }
        Necesita::Fallida { mensaje }
    }

    fn decidir(&mut self, e: Entrada) -> Necesita {
        let rel_texto = String::from_utf8_lossy(&e.ruta).into_owned();
        let rel = match rutas::a_ruta_local(&e.ruta) {
            Ok(r) => r,
            Err(m) => return self.fallo(rel_texto, m),
        };
        let rel_texto = rel.display().to_string();
        let final_ = self.final_de(&rel);
        match &e.clase {
            ClaseEntrada::Carpeta => {
                self.informe.carpetas += 1;
                match std::fs::symlink_metadata(&final_) {
                    Ok(m) if m.is_dir() => {}
                    Ok(_) => {
                        return self
                            .fallo(rel_texto, "existe en el destino y no es una carpeta".into());
                    }
                    Err(_) => {
                        if let Err(err) = std::fs::create_dir_all(&final_) {
                            return self
                                .fallo(rel_texto, format!("no se puede crear la carpeta: {err}"));
                        }
                    }
                }
                self.carpetas.push((final_, e.mtime_s, e.mtime_ns, e.modo));
                Necesita::Nada(MotivoListo::Creada)
            }
            ClaseEntrada::Enlace { objetivo } => self.enlace(&rel, rel_texto, &final_, objetivo),
            ClaseEntrada::Fichero { huella } => {
                Progreso::sumar(&self.c.progreso.ficheros_total, 1);
                Progreso::sumar(&self.c.progreso.bytes_total, e.tamano);
                self.informe.ficheros += 1;
                self.informe.bytes += e.tamano;
                self.fichero(&e, *huella, &rel, rel_texto, final_)
            }
        }
    }

    fn enlace(
        &mut self,
        rel: &Path,
        rel_texto: String,
        final_: &Path,
        objetivo: &[u8],
    ) -> Necesita {
        let objetivo = match rutas::os_de(objetivo) {
            Ok(o) => PathBuf::from(o),
            Err(m) => return self.fallo(rel_texto, m.to_string()),
        };
        let mut reemplazo = Reemplazo::No;
        if let Ok(m) = std::fs::symlink_metadata(final_) {
            if m.file_type().is_symlink() && std::fs::read_link(final_).is_ok_and(|o| o == objetivo)
            {
                return Necesita::Nada(MotivoListo::YaEsta);
            }
            match self.config.opciones.si_existe {
                SiExiste::Reemplazar if !m.is_dir() => reemplazo = Reemplazo::Si,
                _ => {
                    self.informe.saltados += 1;
                    return Necesita::Nada(MotivoListo::Saltada);
                }
            }
        }
        if let Some(p) = final_.parent() {
            let _ = std::fs::create_dir_all(p);
        }
        let temporal = self.temporal_de(final_, rel);
        let _ = std::fs::remove_file(&temporal);
        let r = self
            .c
            .sistema
            .crear_enlace(&objetivo, &temporal, false)
            .and_then(|()| self.c.sistema.renombrar(&temporal, final_, reemplazo));
        match r {
            Ok(()) => Necesita::Nada(MotivoListo::Creada),
            Err(err) => {
                let _ = std::fs::remove_file(&temporal);
                self.fallo(rel_texto, format!("no se pudo crear el enlace: {err}"))
            }
        }
    }

    fn hash_de(&mut self, ruta: &Path) -> Option<[u8; LONGITUD_HUELLA]> {
        if let Some(h) = self.hashes_arbol.get(ruta) {
            return *h;
        }
        let h = copyza_hash::hash_fichero(Algoritmo::Blake3, ruta)
            .ok()
            .and_then(|(h, _)| <[u8; LONGITUD_HUELLA]>::try_from(h.como_bytes()).ok());
        self.hashes_arbol.insert(ruta.to_path_buf(), h);
        h
    }

    fn fichero(
        &mut self,
        e: &Entrada,
        huella: [u8; LONGITUD_HUELLA],
        rel: &Path,
        rel_texto: String,
        mut final_: PathBuf,
    ) -> Necesita {
        let ya_esta = |s: &mut Self| {
            s.informe.ya_estaban += 1;
            s.informe.bytes_ya_estaban += e.tamano;
            Progreso::sumar(&s.c.progreso.ficheros_hechos, 1);
            Progreso::sumar(&s.c.progreso.bytes_hechos, e.tamano);
            Necesita::Nada(MotivoListo::YaEsta)
        };
        let anotado = if self.diario_vacio {
            None
        } else {
            self.c
                .diario
                .as_ref()
                .and_then(|d| d.consultar(&e.ruta).ok().flatten())
        };
        let mut reemplazo = false;
        match std::fs::symlink_metadata(&final_) {
            Ok(m) if m.is_dir() => {
                return self.fallo(rel_texto, "existe una carpeta con ese nombre".into());
            }
            Ok(m) => {
                // ¿Ya está? Lo anotado como hecho con el mismo contenido y
                // tamaño basta; si no, se compara por hash.
                if m.is_file() && m.len() == e.tamano {
                    let hecho = matches!(anotado, Some(EstadoRed::Hecho { huella: h, tamano })
                        if h == huella && tamano == e.tamano);
                    if hecho
                        || (self.config.opciones.saltar_identicos
                            && self.hash_de(&final_) == Some(huella))
                    {
                        self.registrar_contenido(huella, &final_, e.tamano);
                        return ya_esta(self);
                    }
                }
                match self.config.opciones.si_existe {
                    SiExiste::Saltar => {
                        self.informe.saltados += 1;
                        Progreso::sumar(&self.c.progreso.ficheros_hechos, 1);
                        return Necesita::Nada(MotivoListo::Saltada);
                    }
                    SiExiste::Reemplazar => reemplazo = true,
                    SiExiste::MasNuevo => {
                        let destino_s = m
                            .modified()
                            .ok()
                            .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
                            .map_or(i64::MIN, |d| d.as_secs() as i64);
                        if e.mtime_s > destino_s {
                            reemplazo = true;
                        } else {
                            self.informe.saltados += 1;
                            Progreso::sumar(&self.c.progreso.ficheros_hechos, 1);
                            return Necesita::Nada(MotivoListo::Saltada);
                        }
                    }
                    SiExiste::Ambos => match alternativo(&final_) {
                        Some(a) => final_ = a,
                        None => {
                            return self.fallo(rel_texto, "no hay nombre alternativo libre".into());
                        }
                    },
                }
            }
            Err(_) => {}
        }
        let temporal = self.temporal_de(&final_, rel);
        let mut esp = Esperado {
            rel_bytes: e.ruta.clone(),
            rel: rel_texto,
            final_,
            temporal,
            tamano: e.tamano,
            huella,
            mtime_s: e.mtime_s,
            mtime_ns: e.mtime_ns,
            modo: e.modo,
            reemplazo,
            desde: 0,
        };

        // Reanudación: lo recibido en una transferencia cortada.
        if self.reanudar
            && let Some(EstadoRed::Parcial {
                huella: h,
                tamano,
                recibido,
            }) = anotado
        {
            let en_disco = std::fs::metadata(&esp.temporal).map_or(0, |m| m.len());
            if h == huella && tamano == e.tamano && recibido <= tamano && en_disco >= recibido {
                esp.desde = recibido;
                self.informe.bytes_reanudados += recibido;
                self.registrar_pendiente(huella, e.id);
                return self.esperar(e.id, esp);
            }
        }

        // Deduplicación: el mismo contenido en esta transferencia o ya en el
        // destino.
        if self.dedup && e.tamano > 0 {
            // Con `contenidos` tomado hasta apuntar el duplicado (y en el
            // mismo orden que el hilo del diario: contenidos, duplicados):
            // si no, el original podría terminar entre medias y el duplicado
            // se quedaría esperando para siempre.
            let mut hecho_en = None;
            if let Ok(cont) = self.c.contenidos.lock() {
                match cont.get(&huella) {
                    Some(Contenido::Hecho(de, tamano)) if *tamano == e.tamano => {
                        hecho_en = Some(de.clone());
                    }
                    Some(Contenido::Pendiente(original)) => {
                        let original = *original;
                        if let Ok(mut d) = self.c.duplicados.lock() {
                            self.c.sumar_pendiente(1);
                            d.entry(original).or_default().push((e.id, esp));
                            return Necesita::Duplicado { de: original };
                        }
                    }
                    _ => {}
                }
            }
            if let Some(de) = hecho_en
                && std::fs::metadata(&de).is_ok_and(|m| m.len() == e.tamano)
            {
                return self.copiar_local(e.id, esp, de);
            }
            if e.tamano >= MINIMO_DEDUP_ARBOL
                && let Some(de) = self.buscar_en_arbol(e.tamano, huella)
            {
                return self.copiar_local(e.id, esp, de);
            }
        }
        self.registrar_pendiente(huella, e.id);
        self.esperar(e.id, esp)
    }

    fn registrar_pendiente(&self, huella: [u8; LONGITUD_HUELLA], id: u64) {
        if self.dedup
            && let Ok(mut c) = self.c.contenidos.lock()
        {
            c.entry(huella).or_insert(Contenido::Pendiente(id));
        }
    }

    fn registrar_contenido(&self, huella: [u8; LONGITUD_HUELLA], ruta: &Path, tamano: u64) {
        if self.dedup
            && let Ok(mut c) = self.c.contenidos.lock()
        {
            c.entry(huella)
                .or_insert_with(|| Contenido::Hecho(ruta.to_path_buf(), tamano));
        }
    }

    fn esperar(&mut self, id: u64, esp: Esperado) -> Necesita {
        let desde = esp.desde;
        Progreso::sumar(&self.c.progreso.bytes_hechos, desde);
        if let Ok(mut m) = self.c.esperados.lock() {
            m.insert(id, esp);
        }
        Necesita::Datos { desde }
    }

    fn copiar_local(&mut self, id: u64, esp: Esperado, de: PathBuf) -> Necesita {
        self.c.sumar_pendiente(1);
        if self
            .final_tx
            .send(TrabajoFinal::CopiarLocal { id, esp, de })
            .is_err()
        {
            self.c.restar_pendientes(1);
        }
        Necesita::Duplicado { de: id }
    }

    fn buscar_en_arbol(&mut self, tamano: u64, huella: [u8; LONGITUD_HUELLA]) -> Option<PathBuf> {
        if self.indice.is_none() {
            self.indice = Some(indexar(&self.c.destino));
        }
        let candidatos = self.indice.as_ref()?.get(&tamano)?.clone();
        candidatos
            .into_iter()
            .find(|p| self.hash_de(p) == Some(huella))
    }

    fn datos(&mut self, cuerpo: &[u8]) -> Result<(), ErrorRed> {
        let d = Datos::decodificar(cuerpo)?;
        let en_red = d.cuerpo.len() as u64;
        let datos = match d.compresion {
            Compresion::Ninguna => d.cuerpo,
            Compresion::Zstd => self
                .descompresor
                .descomprimir(&d.cuerpo, d.longitud_original as usize)?,
        };
        Progreso::sumar(&self.c.progreso.bytes_datos, d.longitud_original);
        self.informe.bytes_datos += d.longitud_original;
        self.informe.bytes_datos_en_red += en_red;
        let mut pos = 0usize;
        for p in d.piezas {
            let n = p.longitud as usize;
            let trozo = datos
                .get(pos..pos + n)
                .ok_or_else(|| ErrorRed::TramaDanada("pieza fuera del paquete".into()))?;
            pos += n;
            if self.descartados.contains(&p.id) {
                continue;
            }
            if !self.abiertos.contains_key(&p.id) {
                let esp = self
                    .c
                    .esperados
                    .lock()
                    .ok()
                    .and_then(|mut m| m.remove(&p.id))
                    .ok_or_else(|| {
                        ErrorRed::Protocolo(format!(
                            "datos de la entrada {}, que no se pidió",
                            p.id
                        ))
                    })?;
                if p.desplazamiento != esp.desde {
                    return Err(ErrorRed::Protocolo(format!(
                        "la entrada {} empieza en {} y se esperaba {}",
                        p.id, p.desplazamiento, esp.desde
                    )));
                }
                match abrir_temporal(&esp) {
                    Ok(fichero) => {
                        let hash = (esp.desde == 0)
                            .then(|| HashEnFlujo::para_fichero(Algoritmo::Blake3, esp.tamano));
                        let recibido = esp.desde;
                        self.abiertos.insert(
                            p.id,
                            Abierto {
                                esp,
                                fichero,
                                recibido,
                                hash,
                                persistido: recibido,
                                cuando: Instant::now(),
                            },
                        );
                    }
                    Err(err) => {
                        self.fallar(p.id, esp, false, format!("no se puede escribir: {err}"));
                        continue;
                    }
                }
            }
            let Some(a) = self.abiertos.get_mut(&p.id) else {
                continue;
            };
            if p.desplazamiento != a.recibido || a.recibido + p.longitud > a.esp.tamano {
                return Err(ErrorRed::Protocolo(format!(
                    "pieza de la entrada {} fuera de orden",
                    p.id
                )));
            }
            if let Err(err) = a.fichero.write_all(trozo) {
                if let Some(a) = self.abiertos.remove(&p.id) {
                    drop(a.fichero);
                    let _ = std::fs::remove_file(&a.esp.temporal);
                    self.fallar(p.id, a.esp, false, format!("error al escribir: {err}"));
                }
                continue;
            }
            if let Some(h) = a.hash.as_mut() {
                h.actualizar(trozo);
            }
            a.recibido += p.longitud;
            Progreso::sumar(&self.c.progreso.bytes_hechos, p.longitud);
            if a.recibido == a.esp.tamano {
                if let Some(a) = self.abiertos.remove(&p.id) {
                    let hash_memoria = a
                        .hash
                        .map(HashEnFlujo::finalizar)
                        .and_then(|h| <[u8; LONGITUD_HUELLA]>::try_from(h.como_bytes()).ok());
                    self.c.sumar_pendiente(1);
                    let t = TrabajoFinal::Verificar {
                        id: p.id,
                        esp: a.esp,
                        fichero: a.fichero,
                        hash_memoria,
                    };
                    if self.final_tx.send(t).is_err() {
                        return Err(ErrorRed::Local("los finalizadores se pararon".into()));
                    }
                }
            } else if self.reanudar
                && (a.recibido - a.persistido >= PERSISTIR_CADA
                    || a.cuando.elapsed() >= PERSISTIR_TRAS)
            {
                // En otro hilo: el `fsync` de un fichero grande tarda y aquí
                // pararía la recepción. Si va atrasado, se salta esta vez.
                a.cuando = Instant::now();
                if let (Some(tx), Ok(f)) = (&self.persistidor, a.fichero.try_clone()) {
                    let p = Persistencia {
                        fichero: f,
                        clave: a.esp.rel_bytes.clone(),
                        estado: EstadoRed::Parcial {
                            huella: a.esp.huella,
                            tamano: a.esp.tamano,
                            recibido: a.recibido,
                        },
                    };
                    if tx.try_send(p).is_ok() {
                        a.persistido = a.recibido;
                    }
                }
            }
        }
        Ok(())
    }

    fn fallar(&mut self, id: u64, esp: Esperado, reintentable: bool, mensaje: String) {
        self.descartados.insert(id);
        self.c.sumar_pendiente(1);
        let _ = self.term_tx.send(Terminado {
            id,
            esp,
            resultado: Err((reintentable, mensaje)),
        });
    }

    fn abandonar(&mut self, id: u64, mensaje: &str) -> Result<(), ErrorRed> {
        let esp = if let Some(a) = self.abiertos.remove(&id) {
            drop(a.fichero);
            let _ = std::fs::remove_file(&a.esp.temporal);
            a.esp
        } else {
            self.c
                .esperados
                .lock()
                .ok()
                .and_then(|mut m| m.remove(&id))
                .ok_or_else(|| ErrorRed::Protocolo(format!("abandono de la entrada {id}")))?
        };
        if let Some(d) = &self.c.diario {
            let _ = d.anotar(&[(esp.rel_bytes.clone(), None)]);
        }
        self.c.sumar_pendiente(1);
        let _ = self.term_tx.send(Terminado {
            id,
            esp,
            resultado: Err((false, mensaje.to_owned())),
        });
        Ok(())
    }

    fn persistir_abiertos(&mut self) {
        for (_, mut a) in self.abiertos.drain() {
            if self.reanudar && self.c.diario.is_some() {
                persistir(self.c, &mut a);
            } else {
                drop(a.fichero);
                let _ = std::fs::remove_file(&a.esp.temporal);
            }
        }
    }
}

/// Hace duradero lo recibido de un fichero a medias y lo anota.
fn persistir(c: &Compartido, a: &mut Abierto) {
    a.cuando = Instant::now();
    let Some(d) = &c.diario else {
        return;
    };
    if a.fichero.sync_data().is_err() {
        return;
    }
    let estado = EstadoRed::Parcial {
        huella: a.esp.huella,
        tamano: a.esp.tamano,
        recibido: a.recibido,
    };
    if d.anotar(&[(a.esp.rel_bytes.clone(), Some(estado))]).is_ok() {
        a.persistido = a.recibido;
    }
}

fn abrir_temporal(esp: &Esperado) -> std::io::Result<File> {
    if let Some(p) = esp.temporal.parent() {
        std::fs::create_dir_all(p)?;
    }
    if esp.desde == 0 {
        return OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&esp.temporal);
    }
    let mut f = OpenOptions::new().write(true).open(&esp.temporal)?;
    // Lo que haya después de lo anotado no es fiable: fuera.
    f.set_len(esp.desde)?;
    f.seek(SeekFrom::Start(esp.desde))?;
    Ok(f)
}

fn alternativo(final_: &Path) -> Option<PathBuf> {
    let nombre = final_.file_name()?;
    let carpeta = final_.parent()?;
    (1..10_000)
        .map(|n| carpeta.join(copyza_core::nombre_alternativo(nombre, n)))
        .find(|p| std::fs::symlink_metadata(p).is_err())
}

/// Ficheros del destino por tamaño (para buscar contenido repetido).
fn indexar(raiz: &Path) -> HashMap<u64, Vec<PathBuf>> {
    let mut indice: HashMap<u64, Vec<PathBuf>> = HashMap::new();
    let mut pila = vec![raiz.to_path_buf()];
    let mut n = 0usize;
    while let Some(c) = pila.pop() {
        let Ok(it) = std::fs::read_dir(&c) else {
            continue;
        };
        for e in it.filter_map(Result::ok) {
            let Ok(t) = e.file_type() else { continue };
            if t.is_dir() {
                pila.push(e.path());
            } else if t.is_file() && !copyza_core::es_temporal(&e.file_name()) {
                if let Ok(m) = e.metadata()
                    && m.len() >= MINIMO_DEDUP_ARBOL
                {
                    indice.entry(m.len()).or_default().push(e.path());
                }
                n += 1;
                if n >= MAXIMO_INDICE {
                    return indice;
                }
            }
        }
    }
    indice
}

/// Observador que solo calcula el hash de lo leído.
struct ObservadorHash {
    hash: Option<HashEnFlujo>,
    resultado: Option<Result<Hecho, ErrorIo>>,
}

impl Observador for ObservadorHash {
    fn trozo(&mut self, _: IdTrabajo, _: u64, datos: &[u8]) -> copyza_io::Control {
        if let Some(h) = self.hash.as_mut() {
            h.actualizar(datos);
        }
        copyza_io::Control::Seguir
    }

    fn hueco(&mut self, _: IdTrabajo, _: u64, longitud: u64) -> copyza_io::Control {
        if let Some(h) = self.hash.as_mut() {
            h.actualizar_ceros(longitud);
        }
        copyza_io::Control::Seguir
    }

    fn terminado(&mut self, _: IdTrabajo, resultado: Result<Hecho, ErrorIo>) {
        self.resultado = Some(resultado);
    }
}

/// Relee `ruta` sin caché con el backend y devuelve su BLAKE3.
fn releer(
    c: &Compartido,
    ruta: &Path,
    tamano: u64,
    buffers: &mut PoolDeBuffers,
) -> Result<[u8; LONGITUD_HUELLA], String> {
    let mut obs = ObservadorHash {
        hash: Some(HashEnFlujo::para_fichero(Algoritmo::Blake3, tamano)),
        resultado: None,
    };
    let lectura = Lectura {
        id: IdTrabajo(0),
        ruta: ruta.to_path_buf(),
        tamano,
        sin_cache: true,
    };
    c.backend.leer_lote(&[lectura], buffers, &mut obs);
    match obs.resultado {
        Some(Ok(_)) => {}
        Some(Err(e)) => return Err(format!("error al releer: {e}")),
        None => return Err("el backend no terminó la relectura".into()),
    }
    obs.hash
        .map(HashEnFlujo::finalizar)
        .and_then(|h| <[u8; LONGITUD_HUELLA]>::try_from(h.como_bytes()).ok())
        .ok_or_else(|| "sin hash".to_owned())
}

/// Fecha (y permisos) de una ruta. Primero la fecha: con permisos de solo
/// lectura ya no se podría abrir para cambiarla en Windows.
fn aplicar_metadatos(
    ruta: &Path,
    s: i64,
    ns: u32,
    modo: u32,
    carpeta: bool,
) -> std::io::Result<()> {
    let t = if s >= 0 {
        SystemTime::UNIX_EPOCH + Duration::new(s as u64, ns)
    } else {
        SystemTime::UNIX_EPOCH - Duration::from_secs(s.unsigned_abs())
            + Duration::from_nanos(ns.into())
    };
    if !(cfg!(windows) && carpeta) {
        let f = if cfg!(windows) {
            OpenOptions::new().write(true).open(ruta)?
        } else {
            File::open(ruta)?
        };
        f.set_modified(t)?;
    }
    #[cfg(unix)]
    if modo != 0 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(ruta, std::fs::Permissions::from_mode(modo))?;
    }
    let _ = modo;
    Ok(())
}

fn finalizar(c: &Compartido, rx: &Receiver<TrabajoFinal>, tx: &Sender<Terminado>) {
    let mut buffers = PoolDeBuffers::default();
    while let Ok(t) = rx.recv() {
        let (id, esp, resultado) = match t {
            TrabajoFinal::Parar => return,
            TrabajoFinal::Verificar {
                id,
                esp,
                fichero,
                hash_memoria,
            } => {
                let r = terminar_fichero(c, &esp, Some(fichero), hash_memoria, &mut buffers)
                    .map(|()| true);
                (id, esp, r)
            }
            TrabajoFinal::CopiarLocal { id, esp, de } => {
                let r = copiar_en_destino(c, &esp, &de, &mut buffers).map(|()| false);
                (id, esp, r)
            }
        };
        if tx.send(Terminado { id, esp, resultado }).is_err() {
            return;
        }
    }
}

/// Sincroniza, verifica y aplica metadatos al temporal. El renombrado lo hace
/// el hilo del diario (después de sincronizar el volumen, si se agrupa).
fn terminar_fichero(
    c: &Compartido,
    esp: &Esperado,
    fichero: Option<File>,
    hash_memoria: Option<[u8; LONGITUD_HUELLA]>,
    buffers: &mut PoolDeBuffers,
) -> Result<(), (bool, String)> {
    let borrar = |m: String, reintentable: bool| {
        let _ = std::fs::remove_file(&esp.temporal);
        (reintentable, m)
    };
    if let Some(f) = fichero {
        if c.sync_volumen != SincronizacionVolumen::Completa
            && let Err(e) = f.sync_all()
        {
            return Err(borrar(format!("no se pudo sincronizar: {e}"), true));
        }
        drop(f);
    }
    let huella = match hash_memoria {
        Some(h) if !c.opciones.releer => h,
        _ => releer(c, &esp.temporal, esp.tamano, buffers).map_err(|m| borrar(m, true))?,
    };
    if huella != esp.huella {
        return Err(borrar(
            "verificación fallida: lo escrito no coincide con el hash del origen".into(),
            true,
        ));
    }
    if c.opciones.metadatos {
        let _ = aplicar_metadatos(&esp.temporal, esp.mtime_s, esp.mtime_ns, esp.modo, false);
    }
    Ok(())
}

fn copiar_en_destino(
    c: &Compartido,
    esp: &Esperado,
    de: &Path,
    buffers: &mut PoolDeBuffers,
) -> Result<(), (bool, String)> {
    if let Some(p) = esp.temporal.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    let trabajo = copyza_io::Trabajo {
        id: IdTrabajo(0),
        origen: de.to_path_buf(),
        destino: esp.temporal.clone(),
        tamano: esp.tamano,
        estrategia: Estrategia::Clonar,
        entregar_datos: false,
        sincronizar: c.sync_volumen != SincronizacionVolumen::Completa,
        conservar_huecos: true,
        escritura_suave: false,
        metadatos: None,
    };
    let mut obs = ObservadorHash {
        hash: None,
        resultado: None,
    };
    c.backend.copiar_lote(&[trabajo], buffers, &mut obs);
    match obs.resultado {
        Some(Ok(_)) => {}
        Some(Err(e)) => {
            let _ = std::fs::remove_file(&esp.temporal);
            return Err((true, format!("no se pudo copiar en el destino: {e}")));
        }
        None => return Err((true, "el backend no terminó la copia".into())),
    }
    // El fichero de partida pudo cambiar: se verifica como uno recibido.
    terminar_fichero(c, esp, None, None, buffers)
}

/// Hilo del diario: agrupa lo terminado, renombra, hace duraderas las
/// carpetas, anota en redb y confirma.
fn anotar(c: &Compartido, rx: &Receiver<Terminado>, final_tx: &Sender<TrabajoFinal>) {
    loop {
        let Ok(primero) = rx.recv() else {
            return;
        };
        let mut grupo = vec![primero];
        // Con sincronización de volumen, grupos grandes como en la copia
        // local (fase2 §3.1): un `syncfs` cuesta lo mismo con 10 ficheros que
        // con 4000.
        let (ventana, maximo) = if c.sync_volumen == SincronizacionVolumen::Completa {
            (Duration::from_millis(250), 4096)
        } else {
            (Duration::from_millis(50), 256)
        };
        let limite = Instant::now() + ventana;
        while grupo.len() < maximo {
            match rx.recv_deadline(limite) {
                Ok(t) => grupo.push(t),
                Err(_) => break,
            }
        }
        anotar_grupo(c, grupo, final_tx);
    }
}

fn sincroniza_volumen(c: &Compartido) -> bool {
    matches!(
        c.sync_volumen,
        SincronizacionVolumen::Completa | SincronizacionVolumen::CacheDelDisco
    )
}

fn anotar_grupo(c: &Compartido, mut grupo: Vec<Terminado>, final_tx: &Sender<TrabajoFinal>) {
    let n = grupo.len() as u64;
    // Datos duraderos antes de renombrar. Si la sincronización del volumen
    // falla, fichero a fichero; lo que no se pueda sincronizar no se renombra.
    if sincroniza_volumen(c)
        && grupo.iter().any(|t| t.resultado.is_ok())
        && c.sistema.sincronizar_volumen(&c.destino).is_err()
    {
        for t in &mut grupo {
            if t.resultado.is_ok()
                && let Err(e) = c.sistema.sincronizar_fichero(&t.esp.temporal)
            {
                let _ = std::fs::remove_file(&t.esp.temporal);
                t.resultado = Err((true, format!("no se pudo sincronizar: {e}")));
            }
        }
    }
    let mut carpetas: HashSet<PathBuf> = HashSet::new();
    let mut confirmacion = Confirmacion::default();
    let mut cambios = Vec::new();
    let mut hechos = Vec::new();
    let mut fallidos = Vec::new();
    for Terminado { id, esp, resultado } in grupo {
        let t = Terminado {
            id,
            esp,
            resultado: Ok(true),
        };
        let resultado = resultado.and_then(|red| {
            let reemplazo = if t.esp.reemplazo {
                Reemplazo::Si
            } else {
                Reemplazo::No
            };
            c.sistema
                .renombrar(&t.esp.temporal, &t.esp.final_, reemplazo)
                .map(|()| red)
                .map_err(|e| {
                    let _ = std::fs::remove_file(&t.esp.temporal);
                    (false, format!("no se pudo poner el nombre final: {e}"))
                })
        });
        match resultado {
            Ok(red) => {
                if let Some(p) = t.esp.final_.parent() {
                    carpetas.insert(p.to_path_buf());
                }
                if red {
                    c.escritos.fetch_add(1, Ordering::Relaxed);
                } else {
                    c.copiados_en_destino.fetch_add(1, Ordering::Relaxed);
                    c.bytes_copiados_en_destino
                        .fetch_add(t.esp.tamano, Ordering::Relaxed);
                    Progreso::sumar(&c.progreso.bytes_hechos, t.esp.tamano);
                }
                Progreso::sumar(&c.progreso.ficheros_hechos, 1);
                cambios.push((
                    t.esp.rel_bytes.clone(),
                    Some(EstadoRed::Hecho {
                        huella: t.esp.huella,
                        tamano: t.esp.tamano,
                    }),
                ));
                confirmacion.items.push((t.id, Resultado::Hecho));
                hechos.push(t);
            }
            Err((reintentable, mensaje)) => {
                cambios.push((t.esp.rel_bytes.clone(), None));
                confirmacion.items.push((
                    t.id,
                    Resultado::Fallido {
                        reintentable,
                        mensaje: mensaje.clone(),
                    },
                ));
                fallidos.push((t, reintentable, mensaje));
            }
        }
    }
    // Renombrados duraderos antes de anotarlos: un `syncfs` en lugar de un
    // `fsync` por carpeta si el volumen lo permite.
    let por_volumen = c.sync_volumen == SincronizacionVolumen::Completa
        && !carpetas.is_empty()
        && c.sistema.sincronizar_volumen(&c.destino).is_ok();
    if !por_volumen {
        for carpeta in &carpetas {
            let _ = c.sistema.sincronizar_carpeta(carpeta);
        }
        if c.sync_volumen == SincronizacionVolumen::CacheDelDisco && !carpetas.is_empty() {
            let _ = c.sistema.sincronizar_volumen(&c.destino);
        }
    }
    if let Some(d) = &c.diario {
        let _ = d.anotar(&cambios);
    }

    // Contenidos y duplicados que esperaban a estos ficheros.
    let mut para_copiar = Vec::new();
    let mut liberados = 0u64;
    if let (Ok(mut cont), Ok(mut dups), Ok(mut esperados)) =
        (c.contenidos.lock(), c.duplicados.lock(), c.esperados.lock())
    {
        for t in &hechos {
            cont.insert(
                t.esp.huella,
                Contenido::Hecho(t.esp.final_.clone(), t.esp.tamano),
            );
            for (id, esp) in dups.remove(&t.id).unwrap_or_default() {
                para_copiar.push(TrabajoFinal::CopiarLocal {
                    id,
                    de: t.esp.final_.clone(),
                    esp,
                });
            }
        }
        for (t, reintentable, mensaje) in &fallidos {
            if matches!(cont.get(&t.esp.huella), Some(Contenido::Pendiente(p)) if *p == t.id) {
                cont.remove(&t.esp.huella);
            }
            // Los que esperaban a este: que el emisor los mande él.
            for (id, mut esp) in dups.remove(&t.id).unwrap_or_default() {
                esp.desde = 0;
                esperados.insert(id, esp);
                confirmacion.items.push((
                    id,
                    Resultado::Fallido {
                        reintentable: true,
                        mensaje: "el fichero con el mismo contenido falló; se envía".into(),
                    },
                ));
                liberados += 1;
            }
            if *reintentable {
                let mut esp = t.esp.clone();
                esp.desde = 0;
                esperados.insert(t.id, esp);
            } else if let Ok(mut f) = c.fallidos.lock() {
                Progreso::sumar(&c.progreso.ficheros_hechos, 1);
                f.push(Fallo {
                    ruta: t.esp.rel.clone(),
                    mensaje: mensaje.clone(),
                });
            }
        }
    }
    let _ = c.enviar(tipo::CONFIRMACION, &confirmacion.codificar());
    for t in para_copiar {
        // Siguen contando como pendientes hasta que se copien.
        if final_tx.send(t).is_err() {
            liberados += 1;
        }
    }
    c.restar_pendientes(n + liberados);
}
