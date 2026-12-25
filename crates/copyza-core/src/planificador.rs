// SPDX-License-Identifier: GPL-3.0-or-later

//! Planificador (§2.1, §2.4, §6): por cada entrada calcula el destino, hace
//! las comprobaciones previas por fichero, consulta el diario al reanudar,
//! aplica la política de conflictos, elige la acción y agrupa en lotes. Las
//! carpetas, los enlaces y los renombrados de mover en el mismo volumen los
//! hace él mismo (son una llamada).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::Duration;

use copyza_io::{
    ClaseDisco, ClaseError, DiscoFisico, ErrorIo, EstadoEntrada, Estrategia, IdVolumen,
    InfoVolumen, MotivoNombre, PoolDeBuffers, Reemplazo, Soporte, TipoEntrada,
};
use crossbeam_channel::{Receiver, Sender, TryRecvError, never, select};

use crate::cola_discos::Grupo;
use crate::cola_viva::{CerrarAlSalir, Lanzadera};
use crate::orden::Orden;

use crate::contexto::{
    BorrarOrigen, Confirmacion, Contexto, Cuenta, Entrada, Lote, Pieza, punto_de_fallo, restar,
    sumar,
};
use crate::ejecutor::confirmacion_identico;
use crate::util::ms_de;
use crate::{
    Accion, ClaveRuta, CuerpoEvento, DatosLado, Decision, ErrorCopia, EstadoFichero,
    EstrategiaPedida, Etapa, IdConflicto, MotivoEstrategia, Operacion, Registro, Resolucion,
    RutaEvento, TipoAviso, TipoError, Verificacion, nombre_alternativo, nombre_temporal,
};

/// Piezas que el planificador junta antes de meterlas en la cola viva (y
/// también las mete cada vez que no tiene nada a la vista): así los
/// ejecutores que esperan se encuentran lotes enteros y no de un fichero.
const MAX_POR_METER: usize = 32;
/// Veces que una entrada puede volver al planificador por `ya_existe`.
const MAX_REPLANIFICAR: u8 = 3;

/// Una carpeta planificada: sus metadatos se aplican al final (en orden
/// inverso de profundidad) y, al mover, se borra si queda vacía.
#[derive(Debug, Clone)]
pub(crate) struct CarpetaPlan {
    pub origen: PathBuf,
    pub destino: PathBuf,
    pub profundidad: usize,
    pub clave: ClaveRuta,
}

struct Aparcado {
    entrada: Entrada,
    clave: ClaveRuta,
    destino: PathBuf,
    existente: EstadoEntrada,
}

/// Qué hacer con un destino existente que no es idéntico.
enum Camino {
    Saltar,
    Reemplazar,
    ConservarAmbos,
    Preguntar,
}

pub(crate) struct Planificador<'a> {
    ctx: &'a Contexto,
    raices_destino: Vec<PathBuf>,
    info_destino: InfoVolumen,
    vols_origen: HashMap<IdVolumen, Option<InfoVolumen>>,
    estrategias: HashMap<(IdVolumen, IdVolumen), (Accion, MotivoEstrategia)>,
    mayusculas: HashMap<PathBuf, HashSet<String>>,
    reservados: HashSet<PathBuf>,
    carpetas: Vec<CarpetaPlan>,
    aparcados: BTreeMap<IdConflicto, Aparcado>,
    siguiente_conflicto: u64,
    decision_global: Option<Decision>,
    decisiones: HashMap<ClaveRuta, Decision>,
    bytes_a_escribir: u64,
    aviso_espacio: bool,
    /// Piezas planificadas camino de la cola viva, con `true` si su origen
    /// sale en orden físico (rediseño §2.1-§2.2).
    por_meter: Vec<Pieza>,
    /// Lanza los ejecutores de cada grupo (`None` al simular).
    colas: Option<Lanzadera>,
    /// Discos físicos de la tarea (fase2 §3.5).
    discos: DiscosTarea,
    /// Discos de cada volumen de origen, por `(índice de origen, volumen)`.
    discos_origen: HashMap<(u16, IdVolumen), DiscosOrigen>,
    /// Ventana de orden físico (paquete F).
    orden: Orden,
    tx_diario: Option<Sender<Box<Confirmacion>>>,
    buffers: PoolDeBuffers,
    simular: bool,
    /// Carpetas del origen `(índice, relativa)` cuya carpeta de destino no se
    /// pudo crear o no es una carpeta de verdad (un enlace, un fichero), con
    /// esa carpeta de destino. Todo su contenido se omite (§6.3): ni se
    /// escribe a través de ella ni, al mover, se borra su origen.
    omitidas: HashMap<(u16, PathBuf), PathBuf>,
    /// Carpetas de destino ya comprobadas (creadas o existentes, carpetas de
    /// verdad hasta la carpeta de destino).
    carpetas_ok: HashSet<PathBuf>,
    /// Carpetas de destino que este planificador acaba de crear (no
    /// existían): lo que va dentro no puede chocar con nada y se ahorra el
    /// `lstat` del destino de cada fichero (Fase 2, §3.3). Si otro proceso
    /// mete algo entre medias, el renombrado sin reemplazo falla con
    /// `ya_existe` y el fichero vuelve aquí con `replanificada > 0`, que sí
    /// mira el destino.
    carpetas_nuevas: HashSet<PathBuf>,
    /// Carpetas del origen vistas, por `(volumen, id)`: una carpeta de
    /// destino que sea una de ellas (montajes enlazados, uniones) haría
    /// escribir dentro del origen.
    ids_origen: HashSet<(IdVolumen, u128)>,
}

/// Clave para colisiones de mayúsculas. Si copyza-io no puede plegar el
/// nombre, se usa el plegado simple de Unicode (mejor detectar de más).
fn clave_mayusculas(nombre: &OsStr) -> String {
    copyza_io::clave_sin_mayusculas(nombre)
        .unwrap_or_else(|_| nombre.to_string_lossy().to_lowercase())
}

/// «N» si `nombre` es «._N» (con «N» no vacío).
fn sin_prefijo_appledouble(nombre: &OsStr) -> Option<OsString> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        nombre
            .as_bytes()
            .strip_prefix(b"._")
            .filter(|r| !r.is_empty())
            .map(|r| OsStr::from_bytes(r).to_os_string())
    }
    #[cfg(not(unix))]
    {
        nombre
            .to_str()?
            .strip_prefix("._")
            .filter(|r| !r.is_empty())
            .map(OsString::from)
    }
}

/// Discos de un volumen de origen, su clase más lenta y su grupo de
/// ejecutores con `true` si ya se pidió como ordenado.
type DiscosOrigen = (Vec<DiscoFisico>, Option<ClaseDisco>, Option<(usize, bool)>);

/// Discos físicos de los orígenes (de su raíz) y del destino, detectados
/// por el coordinador al empezar.
#[derive(Debug, Clone, Default)]
pub(crate) struct DiscosTarea {
    pub origenes: Vec<Vec<DiscoFisico>>,
    pub destino: Vec<DiscoFisico>,
}

fn padre(p: &Path) -> PathBuf {
    p.parent().map_or_else(PathBuf::new, Path::to_path_buf)
}

impl<'a> Planificador<'a> {
    pub(crate) fn nuevo(
        ctx: &'a Contexto,
        raices_destino: Vec<PathBuf>,
        info_destino: InfoVolumen,
        colas: Option<Lanzadera>,
        discos: DiscosTarea,
        tx_diario: Option<Sender<Box<Confirmacion>>>,
    ) -> Self {
        let (decision_global, decisiones) = match &ctx.diario {
            Some(d) if ctx.reanudada => d.decisiones().unwrap_or_default(),
            _ => (None, HashMap::new()),
        };
        Self {
            ctx,
            raices_destino,
            info_destino,
            vols_origen: HashMap::new(),
            estrategias: HashMap::new(),
            mayusculas: HashMap::new(),
            reservados: HashSet::new(),
            carpetas: Vec::new(),
            aparcados: BTreeMap::new(),
            siguiente_conflicto: 0,
            decision_global,
            decisiones,
            bytes_a_escribir: 0,
            aviso_espacio: false,
            por_meter: Vec::new(),
            colas,
            discos,
            discos_origen: HashMap::new(),
            orden: Orden::nuevo(ctx),
            tx_diario,
            buffers: PoolDeBuffers::default(),
            simular: ctx.peticion.opciones.simular,
            omitidas: HashMap::new(),
            carpetas_ok: HashSet::new(),
            carpetas_nuevas: HashSet::new(),
            ids_origen: HashSet::new(),
        }
    }

    /// Bucle del planificador. Termina cuando el escáner acabó, no queda nada
    /// en vuelo ni conflictos aparcados (o al cancelar). Devuelve las carpetas
    /// planificadas para la fase final.
    pub(crate) fn ejecutar(
        mut self,
        rx: Receiver<Box<Entrada>>,
        rx_reiny: Receiver<Box<Entrada>>,
    ) -> Vec<CarpetaPlan> {
        let ctx = self.ctx;
        let c = &ctx.c;
        let cola = &ctx.mando.cola;
        // Si el planificador sale (también por un pánico), los ejecutores
        // dejan de esperar trabajo.
        let _cierre = CerrarAlSalir(cola);
        let mut escaneo_abierto = true;
        loop {
            if self.ctx.cancelado() {
                break;
            }
            self.aplicar_decisiones();
            if escaneo_abierto {
                match rx.try_recv() {
                    Ok(e) => {
                        c.cola_escaneo.fetch_sub(1, Ordering::Relaxed);
                        self.entrar(*e);
                        continue;
                    }
                    Err(TryRecvError::Disconnected) => escaneo_abierto = false,
                    Err(TryRecvError::Empty) => {}
                }
            }
            if let Ok(e) = rx_reiny.try_recv() {
                c.en_vuelo.fetch_sub(1, Ordering::SeqCst);
                self.planificar(*e);
                continue;
            }
            // Nada listo: se suelta la ventana de orden y se manda el lote a
            // medias para no retrasarlo.
            while let Some(e) = self.orden.siguiente(true) {
                self.planificar(e);
            }
            self.vaciar_lote();
            // Todo hecho salvo lo apartado por el usuario (que sigue en
            // `en_vuelo` hasta el final, por si lo devuelve).
            let apartados = i64::try_from(cola.apartados().0).unwrap_or(i64::MAX);
            let hecho = !escaneo_abierto
                && rx_reiny.is_empty()
                && c.en_vuelo.load(Ordering::SeqCst) <= apartados;
            if hecho && self.aparcados.is_empty() && cola.cerrar_si_solo_apartados(&c.en_vuelo) {
                break;
            }
            c.esperando_decisiones
                .store(hecho && !self.aparcados.is_empty(), Ordering::SeqCst);
            let rx_esc = if escaneo_abierto { rx.clone() } else { never() };
            select! {
                recv(rx_esc) -> m => {
                    match m {
                        Ok(e) => {
                            c.cola_escaneo.fetch_sub(1, Ordering::Relaxed);
                            self.entrar(*e);
                        }
                        Err(_) => escaneo_abierto = false,
                    }
                }
                recv(rx_reiny) -> m => {
                    if let Ok(e) = m {
                        c.en_vuelo.fetch_sub(1, Ordering::SeqCst);
                        self.planificar(*e);
                    }
                }
                default(Duration::from_millis(20)) => {}
            }
        }
        if !self.ctx.cancelado() {
            self.vaciar_lote();
        }
        cola.cerrar();
        // Al cancelar: lo que no llegó a empezar se descarta.
        for l in cola.vaciar_todo() {
            c.en_vuelo.fetch_sub(l.len() as i64, Ordering::SeqCst);
        }
        for p in std::mem::take(&mut self.por_meter) {
            drop(p);
            c.en_vuelo.fetch_sub(1, Ordering::SeqCst);
        }
        if !self.ctx.abortado() {
            self.confirmar_apartados();
        }
        c.esperando_decisiones.store(false, Ordering::SeqCst);
        self.cerrar_vista_previa();
        self.carpetas
    }

    // ---- colas por disco (fase2 §3.5) ----

    /// Discos del volumen de origen de `e` y su clase más lenta. La primera
    /// entrada de cada origen es su raíz, cuyos discos ya detectó el
    /// coordinador; los demás volúmenes (puntos de montaje dentro del
    /// origen) se detectan una vez.
    fn discos_de_origen(&mut self, e: &Entrada) -> (Vec<DiscoFisico>, Option<ClaseDisco>) {
        let k = (e.indice, e.estado.volumen);
        if let Some((d, c, _)) = self.discos_origen.get(&k) {
            return (d.clone(), *c);
        }
        let raiz_vista = self.discos_origen.keys().any(|(i, _)| *i == e.indice);
        let discos = match self.discos.origenes.get(usize::from(e.indice)) {
            Some(d) if !raiz_vista => d.clone(),
            _ => crate::DiscosRuta::de(&*self.ctx.sistema, &e.origen).discos,
        };
        let clase = crate::cola_discos::mas_lenta(&discos);
        self.discos_origen.insert(k, (discos.clone(), clase, None));
        (discos, clase)
    }

    /// Clase más lenta del volumen de origen de `e` (sin copiar la lista).
    fn clase_de_origen(&mut self, e: &Entrada) -> Option<ClaseDisco> {
        match self.discos_origen.get(&(e.indice, e.estado.volumen)) {
            Some((_, c, _)) => *c,
            None => self.discos_de_origen(e).1,
        }
    }

    /// Grupo de ejecutores de una entrada: el de su clave de cola (se
    /// calcula una vez por volumen de origen).
    ///
    /// Si el grupo se creó cuando aún no se sabía si el origen sale en orden
    /// físico (el primer fichero planificado no tenía posición: uno vacío,
    /// soltado solo de la ventana) y ahora se sabe, sube a los ejecutores de
    /// «ordenado» (un HDD, de 1 a 2). Si no, cuántos ejecutores tiene una
    /// copia dependería de qué fichero llega primero al planificador.
    fn grupo_de(&mut self, e: &Entrada) -> usize {
        let k = (e.indice, e.estado.volumen);
        let ordenado = self.orden.ordenado(e.estado.volumen);
        let g = match self.discos_origen.get(&k) {
            Some((_, _, Some((g, ya)))) if *ya || !ordenado => return *g,
            Some((_, _, Some((g, _)))) => *g,
            _ => {
                let (origen, _) = self.discos_de_origen(e);
                let g: std::sync::Arc<Grupo> =
                    self.ctx
                        .discos
                        .grupo(&origen, &self.discos.destino, ordenado);
                g.indice
            }
        };
        if let Some(c) = self.discos_origen.get_mut(&k) {
            c.2 = Some((g, ordenado));
        }
        // El grupo pudo crearse sin orden (por este volumen o por otro con
        // los mismos discos): si ahora va ordenado, sube.
        if ordenado
            && self.ctx.discos.ordenar(g)
            && let Some(colas) = &mut self.colas
        {
            colas.completar(self.ctx, g);
        }
        g
    }

    /// Una entrada del escáner: pasa por la ventana de orden físico.
    fn entrar(&mut self, e: Entrada) {
        let clase = self.clase_de_origen(&e);
        self.orden
            .entrar(self.ctx, e, clase.unwrap_or(ClaseDisco::Desconocido));
        while let Some(e) = self.orden.siguiente(false) {
            self.planificar(e);
        }
    }

    // ---- envío ----

    fn confirmar(&self, conf: Confirmacion) {
        match &self.tx_diario {
            Some(t) => {
                self.ctx.c.cola_diario.fetch_add(1, Ordering::Relaxed);
                if let Err(e) = t.send(Box::new(conf)) {
                    // El hilo del diario murió: se cuenta igualmente para que
                    // el progreso no se quede colgado.
                    self.ctx.aplicar_cuenta(e.0.cuenta);
                }
            }
            None => self.ctx.aplicar_cuenta(conf.cuenta),
        }
    }

    fn fallar(&self, err: ErrorCopia, clave: Option<ClaveRuta>) {
        let tipo = err.tipo;
        self.prevista(|r| {
            r.problemas.total += 1;
            match tipo {
                TipoError::DemasiadoGrande => r.problemas.demasiado_grandes += 1,
                TipoError::NombreInvalido | TipoError::ColisionMayusculas => {
                    r.problemas.nombres_no_validos += 1;
                }
                _ => {}
            }
        });
        let conf = self.ctx.fallo(err, clave);
        self.confirmar(conf);
    }

    /// Al simular, anota en el resumen de la vista previa (Fase 3, §3.3).
    fn prevista(&self, f: impl FnOnce(&mut crate::ResumenVistaPrevia)) {
        if self.simular {
            f(&mut crate::util::bloquear(&self.ctx.vista_previa));
        }
    }

    /// Resumen final de la vista previa: espacio y política.
    fn cerrar_vista_previa(&self) {
        let necesario = self.bytes_a_escribir;
        let libre = self.info_destino.libre;
        let politica = self.ctx.peticion.opciones.conflictos.si_difieren;
        self.prevista(|r| {
            r.conflictos.politica = politica;
            r.espacio = crate::EspacioPrevisto {
                necesario,
                libre,
                cabe: necesario <= libre,
            };
        });
    }

    /// Una comparación con el destino existente: a la cola viva enseguida.
    fn enviar_comparacion(&mut self, lote: Lote) {
        let n = lote.len() as i64;
        let grupo = lote.grupo();
        let preparado = match &mut self.colas {
            Some(colas) => colas.preparar(self.ctx, grupo),
            None => false,
        };
        if !preparado || !self.ctx.mando.esperar_si_pausa() {
            self.ctx.c.en_vuelo.fetch_sub(n, Ordering::SeqCst);
            return;
        }
        self.ctx.mando.cola.meter_otro(lote);
    }

    /// Una pieza para copiar: se junta con otras y va a la cola viva.
    fn enviar_pieza(&mut self, pieza: Pieza) {
        self.por_meter.push(pieza);
        if self.por_meter.len() >= MAX_POR_METER {
            self.vaciar_lote();
        }
    }

    /// Mete en la cola viva lo que se ha ido juntando (lanzando los
    /// ejecutores de cada grupo nuevo). Espera mientras la tarea esté en
    /// pausa o la cola, llena.
    fn vaciar_lote(&mut self) {
        if self.por_meter.is_empty() {
            return;
        }
        let mut piezas = std::mem::take(&mut self.por_meter);
        let ctx = self.ctx;
        let c = &ctx.c;
        if let Some(colas) = &mut self.colas {
            piezas.retain(|p| {
                let ok = colas.preparar(ctx, p.grupo);
                if !ok {
                    c.en_vuelo.fetch_sub(1, Ordering::SeqCst);
                }
                ok
            });
        } else {
            c.en_vuelo.fetch_sub(piezas.len() as i64, Ordering::SeqCst);
            return;
        }
        if !ctx.mando.esperar_si_pausa() {
            c.en_vuelo.fetch_sub(piezas.len() as i64, Ordering::SeqCst);
            return;
        }
        let umbral = ctx.peticion.opciones.umbral_pequeno;
        let grandes = piezas
            .iter()
            .filter(|p| p.entrada.estado.tamano >= umbral)
            .count();
        let cola = &ctx.mando.cola;
        cola.esperar_sitio(&ctx.mando, grandes, piezas.len() - grandes);
        cola.meter(piezas);
    }

    /// Los ficheros que el usuario quitó de la cola, ya cerrada: se anotan
    /// como saltados por el usuario (en el diario, para no copiarlos al
    /// reanudar) y salen de los totales.
    fn confirmar_apartados(&self) {
        let c = &self.ctx.c;
        for p in self.ctx.mando.cola.tomar_apartados() {
            restar(&c.bytes_total, p.entrada.estado.tamano);
            restar(&c.ficheros_total, 1);
            c.en_vuelo.fetch_sub(1, Ordering::SeqCst);
            self.confirmar(Confirmacion {
                registros: vec![Registro::Fichero {
                    clave: p.clave,
                    estado: EstadoFichero::Saltado {
                        accion: Accion::SaltarPorUsuario,
                    },
                }],
                cuenta: Cuenta {
                    accion: Some(Accion::SaltarPorUsuario),
                    ..Cuenta::default()
                },
                ..Confirmacion::default()
            });
        }
    }

    fn emitir_plan(&self, entrada: &Entrada, destino: &Path, accion: Accion) {
        if self.simular || self.ctx.peticion.opciones.eventos_por_fichero {
            self.ctx.emitir(CuerpoEvento::Plan {
                ruta: RutaEvento(entrada.origen.clone()),
                destino: RutaEvento(destino.to_path_buf()),
                accion,
                tamano: entrada.estado.tamano,
            });
        }
    }

    /// Un fichero que ya estaba hecho (reanudación): solo cuenta en el
    /// progreso.
    fn ya_hecho(&self, tamano: u64) {
        sumar(&self.ctx.c.ficheros_hechos, 1);
        sumar(&self.ctx.c.bytes_hechos, tamano);
    }

    // ---- decisiones de conflictos ----

    fn aplicar_decisiones(&mut self) {
        for (id, decision, para_todos) in self.ctx.mando.tomar_decisiones() {
            if para_todos {
                self.decision_global = Some(decision);
                self.confirmar(Confirmacion {
                    registros: vec![Registro::Decision {
                        clave: None,
                        decision,
                    }],
                    ..Confirmacion::default()
                });
                self.ctx.emitir(CuerpoEvento::ConflictoDecidido {
                    id,
                    decision,
                    para_todos,
                });
                let todos = std::mem::take(&mut self.aparcados);
                for (_, a) in todos {
                    restar(&self.ctx.c.conflictos_pendientes, 1);
                    self.resolver(a.entrada, a.clave, a.destino, &a.existente, Some(decision));
                }
            } else if let Some(a) = self.aparcados.remove(&id) {
                restar(&self.ctx.c.conflictos_pendientes, 1);
                self.confirmar(Confirmacion {
                    registros: vec![Registro::Decision {
                        clave: Some(a.clave.clone()),
                        decision,
                    }],
                    ..Confirmacion::default()
                });
                self.ctx.emitir(CuerpoEvento::ConflictoDecidido {
                    id,
                    decision,
                    para_todos,
                });
                self.resolver(a.entrada, a.clave, a.destino, &a.existente, Some(decision));
            }
        }
    }

    fn camino(&self, clave: &ClaveRuta, decision: Option<Decision>) -> (Resolucion, Camino) {
        let d = decision
            .or_else(|| self.decisiones.get(clave).copied())
            .or(self.decision_global);
        let r = match d {
            Some(Decision::Saltar) => Resolucion::Saltar,
            Some(Decision::Reemplazar) => Resolucion::Reemplazar,
            Some(Decision::ConservarAmbos) => Resolucion::ConservarAmbos,
            Some(Decision::ReemplazarSiMasNuevo) => Resolucion::ReemplazarSiMasNuevo,
            None => self.ctx.peticion.opciones.conflictos.si_difieren,
        };
        let c = match r {
            Resolucion::Saltar => Camino::Saltar,
            Resolucion::Reemplazar => Camino::Reemplazar,
            Resolucion::ConservarAmbos => Camino::ConservarAmbos,
            Resolucion::Preguntar => Camino::Preguntar,
            Resolucion::ReemplazarSiMasNuevo => Camino::Saltar,
        };
        (r, c)
    }

    // ---- planificación ----

    fn destino_de(&self, e: &Entrada) -> PathBuf {
        let raiz = &self.raices_destino[usize::from(e.indice)];
        if e.relativa.as_os_str().is_empty() {
            raiz.clone()
        } else {
            raiz.join(&e.relativa)
        }
    }

    pub(crate) fn planificar(&mut self, entrada: Entrada) {
        let clave = entrada.clave();
        let destino = self.destino_de(&entrada);
        let es_fichero = entrada.estado.tipo == TipoEntrada::Fichero;
        let es_carpeta = entrada.estado.tipo == TipoEntrada::Carpeta;
        if es_carpeta && entrada.estado.id_fichero != 0 {
            self.ids_origen
                .insert((entrada.estado.volumen, entrada.estado.id_fichero));
        }
        // Dentro de una carpeta omitida (el escáner va en preorden: la carpeta
        // llega antes que su contenido) no se hace nada.
        if let Some(madre) = entrada.relativa.parent()
            && let Some(carpeta) = self.omitidas.get(&(entrada.indice, madre.to_path_buf()))
        {
            let carpeta = carpeta.clone();
            if es_carpeta {
                self.omitidas
                    .insert((entrada.indice, entrada.relativa.clone()), carpeta);
            } else {
                self.fallar(
                    ErrorCopia::nuevo(
                        Etapa::Plan,
                        TipoError::YaExiste,
                        entrada.origen.clone(),
                        Some(destino),
                        format!(
                            "no se copia: su carpeta de destino «{}» no se pudo crear o no es una carpeta",
                            carpeta.display()
                        ),
                        1,
                    ),
                    es_fichero.then_some(clave),
                );
            }
            return;
        }
        // Defensa en profundidad: nada se escribe a través de un enlace en
        // la ruta de destino (§6.3).
        if !self.simular && !es_carpeta {
            let carpeta = padre(&destino);
            if !self.carpetas_ok.contains(&carpeta)
                && let Some(x) = self.ctx.destino_con_enlace(&carpeta)
            {
                self.fallar(
                    x.error(Etapa::Plan, entrada.origen.clone(), Some(destino)),
                    es_fichero.then_some(clave),
                );
                return;
            }
        }
        if entrada.replanificada == 0
            && !entrada.sabido_distinto
            && let Err(err) = self.comprobar_nombre(&entrada, &destino)
        {
            self.fallar(*err, es_fichero.then_some(clave));
            return;
        }
        match entrada.estado.tipo {
            TipoEntrada::Especial => self.especial(&entrada, clave, &destino),
            TipoEntrada::Carpeta => self.carpeta(&entrada, clave, destino),
            TipoEntrada::Enlace => self.enlace(entrada, clave, destino),
            TipoEntrada::Fichero => self.fichero(entrada, clave, destino),
        }
    }

    /// Comprobaciones previas por fichero (§6.2): nombre válido, longitud de
    /// ruta y colisiones de mayúsculas.
    fn comprobar_nombre(&mut self, e: &Entrada, destino: &Path) -> Result<(), Box<ErrorCopia>> {
        let reglas = &self.info_destino.reglas;
        let error = |io: &ErrorIo| {
            Box::new(ErrorCopia::desde_io(
                Etapa::Plan,
                e.origen.clone(),
                Some(destino.to_path_buf()),
                io,
                1,
            ))
        };
        let nombre = destino.file_name();
        if let Some(n) = nombre
            && let Err(io) = copyza_io::validar_nombre(n, reglas)
        {
            return Err(error(&io));
        }
        if let Err(io) = copyza_io::validar_ruta(destino, reglas) {
            return Err(error(&io));
        }
        if reglas.appledouble
            && let Some(n) = nombre
        {
            self.comprobar_appledouble(e, destino, n)?;
        }
        if reglas.distingue_mayusculas == Some(false)
            && let Some(n) = nombre
        {
            let k = clave_mayusculas(n);
            if !self.mayusculas.entry(padre(destino)).or_default().insert(k) {
                return Err(Box::new(ErrorCopia::nuevo(
                    Etapa::Plan,
                    TipoError::ColisionMayusculas,
                    e.origen.clone(),
                    Some(destino.to_path_buf()),
                    format!(
                        "«{}» choca en el destino con otro nombre que solo difiere en mayúsculas",
                        n.to_string_lossy()
                    ),
                    1,
                )));
            }
        }
        Ok(())
    }

    /// Destino donde macOS guarda los xattrs de «N» en «._N» (AppleDouble).
    /// Al renombrar el temporal a «N» (y al crear la carpeta «N»), el sistema
    /// sustituye o borra «._N»: un «._N» del usuario no puede convivir con
    /// «N». Nunca se pierde: un «._N» del origen da error si «N» está en el
    /// origen o en el destino, y «N» da error si en el destino ya hay un
    /// «._N» sin su «N».
    fn comprobar_appledouble(
        &self,
        e: &Entrada,
        destino: &Path,
        nombre: &OsStr,
    ) -> Result<(), Box<ErrorCopia>> {
        let existe = |p: &Path| self.ctx.sistema.estado(p).is_ok();
        if let Some(base) = sin_prefijo_appledouble(nombre) {
            let base = base.as_os_str();
            let en_origen = e.origen.parent().is_some_and(|o| existe(&o.join(base)));
            if en_origen || existe(&padre(destino).join(base)) {
                return Err(Box::new(ErrorCopia::desde_io(
                    Etapa::Plan,
                    e.origen.clone(),
                    Some(destino.to_path_buf()),
                    &ErrorIo::NombreInvalido {
                        ruta: destino.to_path_buf(),
                        motivo: MotivoNombre::AppleDouble,
                    },
                    1,
                )));
            }
        }
        let mut doble = OsString::from("._");
        doble.push(nombre);
        if existe(&padre(destino).join(&doble)) && !existe(destino) {
            return Err(Box::new(ErrorCopia::nuevo(
                Etapa::Plan,
                TipoError::YaExiste,
                e.origen.clone(),
                Some(destino.to_path_buf()),
                format!(
                    "en el destino hay un «{}» que macOS sustituiría o borraría al crear «{}» (AppleDouble)",
                    doble.to_string_lossy(),
                    nombre.to_string_lossy()
                ),
                1,
            )));
        }
        Ok(())
    }

    fn especial(&self, e: &Entrada, clave: ClaveRuta, destino: &Path) {
        self.emitir_plan(e, destino, Accion::SaltarEspecial);
        self.prevista(|r| r.especiales += 1);
        self.ctx.aviso(
            TipoAviso::EntradaEspecialSaltada,
            Some(e.origen.clone()),
            "FIFO, socket o dispositivo: no se copia.",
        );
        self.confirmar(Confirmacion {
            registros: if self.simular {
                Vec::new()
            } else {
                vec![Registro::Fichero {
                    clave,
                    estado: EstadoFichero::Saltado {
                        accion: Accion::SaltarEspecial,
                    },
                }]
            },
            cuenta: Cuenta {
                accion: Some(Accion::SaltarEspecial),
                ..Cuenta::default()
            },
            ..Confirmacion::default()
        });
    }

    fn carpeta(&mut self, e: &Entrada, clave: ClaveRuta, destino: PathBuf) {
        self.emitir_plan(e, &destino, Accion::CrearCarpeta);
        if self.simular {
            self.prevista(|r| r.copiar.carpetas += 1);
            self.ctx.aplicar_cuenta(Cuenta {
                accion: Some(Accion::CrearCarpeta),
                ..Cuenta::default()
            });
            return;
        }
        // Nunca se reemplaza nada por una carpeta ni se entra en un enlace. Si
        // la carpeta no se puede crear o no es una carpeta de verdad, se omite
        // con todo su contenido.
        let nueva = match self.preparar_carpeta(e, &destino) {
            Ok(nueva) => nueva,
            Err(err) => {
                self.omitidas
                    .insert((e.indice, e.relativa.clone()), destino.clone());
                self.fallar(*err, None);
                return;
            }
        };
        if nueva && !self.ctx.reanudada {
            self.carpetas_nuevas.insert(destino.clone());
        } else {
            // Dos orígenes con el mismo nombre comparten carpeta de destino.
            self.carpetas_nuevas.remove(&destino);
        }
        self.carpetas_ok.insert(destino.clone());
        self.carpetas.push(CarpetaPlan {
            origen: e.origen.clone(),
            destino: destino.clone(),
            profundidad: e.profundidad,
            clave: clave.clone(),
        });
        self.confirmar(Confirmacion {
            registros: vec![Registro::CarpetaCreada(clave)],
            sincronizar: vec![padre(&destino)],
            cuenta: Cuenta {
                accion: Some(Accion::CrearCarpeta),
                ..Cuenta::default()
            },
            ..Confirmacion::default()
        });
    }

    /// Crea la carpeta de destino (o acepta la que haya) y comprueba que es
    /// una carpeta de verdad: ni un enlace, ni con enlaces en su ruta, ni una
    /// carpeta del propio origen. `true` si no existía y la creó.
    fn preparar_carpeta(&self, e: &Entrada, destino: &Path) -> Result<bool, Box<ErrorCopia>> {
        let error = |texto: &str| {
            Box::new(ErrorCopia::nuevo(
                Etapa::Plan,
                TipoError::YaExiste,
                e.origen.clone(),
                Some(destino.to_path_buf()),
                format!("{texto}: se omite la carpeta con todo su contenido"),
                1,
            ))
        };
        let con_enlace = |x: crate::seguridad::NoEsCarpeta| {
            let mut err = x.error(Etapa::Plan, e.origen.clone(), Some(destino.to_path_buf()));
            err.causa
                .push_str(": se omite la carpeta con todo su contenido");
            Box::new(err)
        };
        if let Some(x) = self.ctx.destino_con_enlace(&padre(destino)) {
            return Err(con_enlace(x));
        }
        let antes = self.ctx.sistema.estado(destino);
        if let Ok(ex) = &antes
            && ex.tipo != TipoEntrada::Carpeta
        {
            return Err(error(
                "en el destino hay un fichero o un enlace donde va una carpeta",
            ));
        }
        let nueva = antes.is_err_and(|io| io.clase() == ClaseError::NoExiste);
        self.ctx.sistema.crear_carpeta(destino).map_err(|io| {
            let mut err = ErrorCopia::desde_io(
                Etapa::Plan,
                e.origen.clone(),
                Some(destino.to_path_buf()),
                &io,
                1,
            );
            err.causa
                .push_str(": se omite la carpeta con todo su contenido");
            Box::new(err)
        })?;
        // Otra vez, ya creada: lo que haya ahora tiene que ser una carpeta de
        // verdad y no una del origen.
        match self.ctx.sistema.estado(destino) {
            Ok(x) if x.tipo != TipoEntrada::Carpeta => Err(error(
                "en el destino hay un fichero o un enlace donde va una carpeta",
            )),
            Ok(x) if x.id_fichero != 0 && self.ids_origen.contains(&(x.volumen, x.id_fichero)) => {
                Err(error(
                    "la carpeta de destino es una carpeta del propio origen (¿un montaje enlazado?)",
                ))
            }
            Ok(_) => Ok(nueva),
            Err(io) => Err(Box::new(ErrorCopia::desde_io(
                Etapa::Plan,
                e.origen.clone(),
                Some(destino.to_path_buf()),
                &io,
                1,
            ))),
        }
    }

    fn enlace(&mut self, e: Entrada, clave: ClaveRuta, destino: PathBuf) {
        let objetivo = match self.ctx.sistema.leer_enlace(&e.origen) {
            Ok(o) => o,
            Err(io) => {
                self.fallar(
                    ErrorCopia::desde_io(Etapa::Plan, e.origen.clone(), Some(destino), &io, 1),
                    None,
                );
                return;
            }
        };
        let mover = self.ctx.peticion.operacion == Operacion::Mover;
        let mut final_ = destino.clone();
        let mut reemplazo = Reemplazo::No;
        if let Ok(ex) = self.ctx.sistema.estado(&destino) {
            if ex.tipo == TipoEntrada::Carpeta {
                self.fallar(
                    ErrorCopia::nuevo(
                        Etapa::Plan,
                        TipoError::YaExiste,
                        e.origen.clone(),
                        Some(destino),
                        "en el destino hay una carpeta donde va un enlace",
                        1,
                    ),
                    None,
                );
                return;
            }
            let identico = ex.tipo == TipoEntrada::Enlace
                && self
                    .ctx
                    .sistema
                    .leer_enlace(&destino)
                    .is_ok_and(|o| o == objetivo);
            if identico {
                self.emitir_plan(&e, &destino, Accion::SaltarIdentico);
                self.prevista(|r| {
                    r.identicos.ficheros += 1;
                    r.identicos.confirmados = true;
                });
                if !self.simular {
                    self.ctx.emitir(CuerpoEvento::ConflictoResuelto {
                        ruta: RutaEvento(e.origen.clone()),
                        destino: RutaEvento(destino.clone()),
                        resolucion: Resolucion::Saltar,
                        identicos: true,
                        huella: None,
                        nombre_final: None,
                    });
                }
                let estado = |b| EstadoFichero::Hecho {
                    accion: Accion::SaltarIdentico,
                    tamano: 0,
                    huella: None,
                    nombre_final: None,
                    origen_borrado: b,
                };
                self.confirmar(Confirmacion {
                    registros: if self.simular {
                        Vec::new()
                    } else {
                        vec![Registro::Fichero {
                            clave: clave.clone(),
                            estado: estado(false),
                        }]
                    },
                    borrar_origen: (mover && !self.simular).then(|| BorrarOrigen {
                        clave,
                        origen: e.origen.clone(),
                        destino: destino.clone(),
                        estado: estado(true),
                    }),
                    cuenta: Cuenta {
                        accion: Some(Accion::SaltarIdentico),
                        ..Cuenta::default()
                    },
                    ..Confirmacion::default()
                });
                return;
            }
            let (res, camino) = self.camino(&clave, None);
            let camino = match (res, camino) {
                (Resolucion::ReemplazarSiMasNuevo, _) if e.estado.modificado > ex.modificado => {
                    Camino::Reemplazar
                }
                (_, Camino::Preguntar) if !self.simular => {
                    self.aparcar(e, clave, destino, ex);
                    return;
                }
                (_, c) => c,
            };
            self.prevista_conflicto(&camino, 0);
            match camino {
                Camino::Reemplazar => reemplazo = Reemplazo::Si,
                Camino::ConservarAmbos => match self.nombre_libre(&destino) {
                    Some(n) => final_ = n,
                    None => {
                        self.saltar_existente(&e, clave, &destino, res);
                        return;
                    }
                },
                Camino::Saltar | Camino::Preguntar => {
                    self.saltar_existente(&e, clave, &destino, res);
                    return;
                }
            }
            if !self.simular {
                self.ctx.emitir(CuerpoEvento::ConflictoResuelto {
                    ruta: RutaEvento(e.origen.clone()),
                    destino: RutaEvento(destino.clone()),
                    resolucion: res,
                    identicos: false,
                    huella: None,
                    nombre_final: None,
                });
            }
        }
        self.emitir_plan(&e, &final_, Accion::CrearEnlace);
        if self.simular {
            self.prevista(|r| r.copiar.enlaces += 1);
            self.ctx.aplicar_cuenta(Cuenta {
                accion: Some(Accion::CrearEnlace),
                ..Cuenta::default()
            });
            return;
        }
        let mismo_volumen = e.estado.volumen == self.info_destino.id;
        let r = if mover && mismo_volumen {
            self.ctx.sistema.renombrar(&e.origen, &final_, reemplazo)
        } else {
            // Se crea con el nombre temporal y se renombra: el nombre final
            // solo aparece completo (fechas del enlace incluidas).
            let temporal = padre(&final_).join(nombre_temporal(self.ctx.id, &clave));
            let _ = self.ctx.sistema.borrar_fichero(&temporal);
            let es_carpeta = e.origen.is_dir();
            self.ctx
                .sistema
                .crear_enlace(&objetivo, &temporal, es_carpeta)
                .and_then(|()| {
                    if let Ok(inf) = self.ctx.sistema.copiar_metadatos(
                        &e.origen,
                        &temporal,
                        &self.ctx.peticion.opciones.metadatos,
                    ) && !inf.fallos.is_empty()
                    {
                        self.ctx.aviso(
                            TipoAviso::MetadatosParciales,
                            Some(final_.clone()),
                            "No se pudieron copiar todos los metadatos del enlace.",
                        );
                    }
                    self.ctx.sistema.renombrar(&temporal, &final_, reemplazo)
                })
                .inspect_err(|_| {
                    let _ = self.ctx.sistema.borrar_fichero(&temporal);
                })
        };
        match r {
            Ok(()) => {
                let renombrado = mover && mismo_volumen;
                let estado = |b| EstadoFichero::Hecho {
                    accion: Accion::CrearEnlace,
                    tamano: 0,
                    huella: None,
                    nombre_final: (final_ != destino).then(|| RutaEvento(final_.clone())),
                    origen_borrado: b,
                };
                let mut sincronizar = vec![padre(&final_)];
                if renombrado {
                    sincronizar.push(padre(&e.origen));
                }
                self.confirmar(Confirmacion {
                    registros: vec![Registro::Fichero {
                        clave: clave.clone(),
                        estado: estado(renombrado),
                    }],
                    sincronizar,
                    borrar_origen: (mover && !renombrado).then(|| BorrarOrigen {
                        clave,
                        origen: e.origen.clone(),
                        destino: final_.clone(),
                        estado: estado(true),
                    }),
                    cuenta: Cuenta {
                        accion: Some(Accion::CrearEnlace),
                        ..Cuenta::default()
                    },
                });
            }
            Err(io) if io.clase() == ClaseError::YaExiste && e.replanificada < MAX_REPLANIFICAR => {
                let mut e = e;
                e.replanificada += 1;
                self.planificar(e);
            }
            Err(io) => self.fallar(
                ErrorCopia::desde_io(Etapa::Copia, e.origen.clone(), Some(final_), &io, 1),
                None,
            ),
        }
    }

    fn fichero(&mut self, e: Entrada, clave: ClaveRuta, destino: PathBuf) {
        let tamano = e.estado.tamano;
        let mover = self.ctx.peticion.operacion == Operacion::Mover;
        if e.replanificada == 0 && !e.sabido_distinto {
            if let Some(max) = self.info_destino.max_fichero
                && tamano > max
            {
                self.fallar(
                    ErrorCopia::nuevo(
                        Etapa::Plan,
                        TipoError::DemasiadoGrande,
                        e.origen.clone(),
                        Some(destino),
                        format!(
                            "el fichero ocupa {tamano} bytes y el destino admite como mucho {max}"
                        ),
                        1,
                    ),
                    Some(clave),
                );
                return;
            }
            if self.ctx.reanudada
                && let Some(d) = &self.ctx.diario
            {
                match d.fichero(&clave) {
                    Err(err) => {
                        self.fallar(
                            ErrorCopia::nuevo(
                                Etapa::Plan,
                                TipoError::Otro,
                                e.origen.clone(),
                                Some(destino),
                                err.to_string(),
                                1,
                            ),
                            Some(clave),
                        );
                        return;
                    }
                    Ok(Some(EstadoFichero::Saltado { .. })) => {
                        self.ya_hecho(tamano);
                        return;
                    }
                    Ok(Some(EstadoFichero::Hecho {
                        tamano: t,
                        huella,
                        nombre_final,
                        origen_borrado,
                        accion,
                    })) => {
                        let final_ = nombre_final
                            .as_ref()
                            .map_or_else(|| destino.clone(), |r| r.0.clone());
                        let intacto = matches!(
                            self.ctx.sistema.estado(&final_),
                            Ok(x) if x.tipo == TipoEntrada::Fichero && x.tamano == t
                        );
                        if intacto {
                            if !(mover && !origen_borrado) {
                                self.ya_hecho(tamano);
                                return;
                            }
                            // Mover: el diario confirmó el destino pero el
                            // origen sigue ahí. Solo se borra si es
                            // exactamente lo que se copió.
                            if tamano == t && self.mismo_contenido(&e.origen, &final_, t, huella) {
                                let estado = EstadoFichero::Hecho {
                                    accion,
                                    tamano: t,
                                    huella,
                                    nombre_final,
                                    origen_borrado: true,
                                };
                                sumar(&self.ctx.c.bytes_hechos, tamano);
                                self.confirmar(Confirmacion {
                                    borrar_origen: Some(BorrarOrigen {
                                        clave,
                                        origen: e.origen.clone(),
                                        destino: final_,
                                        estado,
                                    }),
                                    cuenta: Cuenta {
                                        fichero: true,
                                        ..Cuenta::default()
                                    },
                                    ..Confirmacion::default()
                                });
                                return;
                            }
                            // El origen ya no es lo copiado: se trata como un
                            // fichero nuevo frente a lo que hay en el destino.
                        } else {
                            self.ctx.aviso(
                                TipoAviso::DestinoModificado,
                                Some(final_),
                                "Anotado como copiado pero falta en el destino o cambió de tamaño: se vuelve a copiar.",
                            );
                        }
                    }
                    Ok(_) => {}
                }
            }
        }
        // En una carpeta que acabamos de crear no hay nada con que chocar.
        let nueva = e.replanificada == 0
            && !e.sabido_distinto
            && self.carpetas_nuevas.contains(padre(&destino).as_path());
        if nueva {
            self.despachar(e, clave, destino, Reemplazo::No, None);
            return;
        }
        let existente = match self.ctx.sistema.estado(&destino) {
            Ok(x) => Some(x),
            Err(io) if io.clase() == ClaseError::NoExiste => None,
            Err(io) => {
                self.fallar(
                    ErrorCopia::desde_io(Etapa::Plan, e.origen.clone(), Some(destino), &io, 1),
                    Some(clave),
                );
                return;
            }
        };
        let Some(ex) = existente else {
            self.despachar(e, clave, destino, Reemplazo::No, None);
            return;
        };
        if ex.tipo == TipoEntrada::Carpeta {
            self.fallar(
                ErrorCopia::nuevo(
                    Etapa::Plan,
                    TipoError::YaExiste,
                    e.origen.clone(),
                    Some(destino),
                    "en el destino hay una carpeta donde va un fichero",
                    1,
                ),
                Some(clave),
            );
            return;
        }
        // Al reanudar, un destino sin anotar pudo ser nuestro (renombrado sin
        // confirmar): se compara siempre, aunque no se pidiera saltar
        // idénticos.
        let saltar_identicos =
            self.ctx.peticion.opciones.conflictos.saltar_identicos || self.ctx.reanudada;
        if !e.sabido_distinto
            && saltar_identicos
            && ex.tipo == TipoEntrada::Fichero
            && ex.tamano == tamano
        {
            if self.simular {
                self.comparar_en_vista_previa(e, clave, destino, &ex);
            } else {
                self.comparar(e, clave, destino);
            }
            return;
        }
        self.resolver(e, clave, destino, &ex, None);
    }

    /// `true` si el origen es lo que se copió: por la huella anotada o, sin
    /// ella, comparando con el destino.
    fn mismo_contenido(
        &mut self,
        origen: &Path,
        destino: &Path,
        tamano: u64,
        huella: Option<copyza_hash::Huella>,
    ) -> bool {
        match huella {
            Some(h) if h.algoritmo() == self.ctx.peticion.opciones.algoritmo => {
                crate::lectura::huella_de(self.ctx, origen, tamano, false, false, &mut self.buffers)
                    .is_ok_and(|(x, _)| x == h)
            }
            _ => crate::lectura::comparar(self.ctx, origen, destino, tamano, &mut self.buffers)
                .is_ok_and(|(iguales, _)| iguales),
        }
    }

    /// Vista previa de un destino con el mismo tamaño: idéntico probable si
    /// tiene la misma fecha de modificación o, con
    /// `Opciones::comparar_en_vista_previa`, idéntico de verdad si el
    /// contenido coincide (lee los dos lados). Si no, es un conflicto.
    fn comparar_en_vista_previa(
        &mut self,
        mut e: Entrada,
        clave: ClaveRuta,
        destino: PathBuf,
        ex: &EstadoEntrada,
    ) {
        let tamano = e.estado.tamano;
        let confirmar = self.ctx.peticion.opciones.comparar_en_vista_previa;
        let identicos = if confirmar {
            crate::lectura::comparar(self.ctx, &e.origen, &destino, tamano, &mut self.buffers)
                .is_ok_and(|(iguales, _)| iguales)
        } else {
            e.estado.modificado == ex.modificado
        };
        if !identicos {
            e.sabido_distinto = true;
            self.resolver(e, clave, destino, ex, None);
            return;
        }
        self.emitir_plan(&e, &destino, Accion::SaltarIdentico);
        self.prevista(|r| {
            r.identicos.ficheros += 1;
            r.identicos.bytes += tamano;
            r.identicos.confirmados = confirmar;
        });
        sumar(&self.ctx.c.bytes_hechos, tamano);
        self.ctx.aplicar_cuenta(Cuenta {
            accion: Some(Accion::SaltarIdentico),
            fichero: true,
            ..Cuenta::default()
        });
    }

    /// Vista previa: un conflicto y lo que se haría con él.
    fn prevista_conflicto(&self, camino: &Camino, tamano: u64) {
        self.prevista(|r| {
            let c = &mut r.conflictos;
            match camino {
                Camino::Saltar => c.saltar.sumar(tamano),
                Camino::Reemplazar => c.reemplazar.sumar(tamano),
                Camino::ConservarAmbos => c.conservar_ambos.sumar(tamano),
                Camino::Preguntar => c.preguntar.sumar(tamano),
            }
        });
    }

    fn comparar(&mut self, e: Entrada, clave: ClaveRuta, destino: PathBuf) {
        self.emitir_plan(&e, &destino, Accion::Comparar);
        if self.simular {
            return;
        }
        let grupo = self.grupo_de(&e);
        let par = (e.estado.volumen, self.info_destino.id);
        let temporal = padre(&destino).join(nombre_temporal(self.ctx.id, &clave));
        let pieza = Pieza {
            reanudacion: self.ctx.reanudada,
            entrada: e,
            clave,
            destino,
            temporal,
            estrategia: Estrategia::Flujo { directo: false },
            reemplazo: Reemplazo::No,
            borrar_origen: false,
            intentos: 0,
            nombre_final: None,
            par,
            grupo,
        };
        self.ctx.c.en_vuelo.fetch_add(1, Ordering::SeqCst);
        self.enviar_comparacion(Lote::Comparar(Box::new(pieza)));
    }

    /// Destino existente y distinto: política de conflictos o decisión.
    fn resolver(
        &mut self,
        e: Entrada,
        clave: ClaveRuta,
        destino: PathBuf,
        ex: &EstadoEntrada,
        decision: Option<Decision>,
    ) {
        let (res, camino) = self.camino(&clave, decision);
        let camino = match res {
            Resolucion::ReemplazarSiMasNuevo if e.estado.modificado > ex.modificado => {
                Camino::Reemplazar
            }
            _ => camino,
        };
        self.prevista_conflicto(&camino, e.estado.tamano);
        match camino {
            Camino::Saltar => self.saltar_existente(&e, clave, &destino, res),
            Camino::Preguntar if self.simular => self.saltar_existente(&e, clave, &destino, res),
            Camino::Preguntar => self.aparcar(e, clave, destino, ex.clone()),
            Camino::Reemplazar => {
                self.resuelto(&e, &destino, res);
                self.despachar(e, clave, destino, Reemplazo::Si, None);
            }
            Camino::ConservarAmbos => self.conservar_ambos(e, clave, destino),
        }
    }

    fn resuelto(&self, e: &Entrada, destino: &Path, resolucion: Resolucion) {
        if !self.simular {
            self.ctx.emitir(CuerpoEvento::ConflictoResuelto {
                ruta: RutaEvento(e.origen.clone()),
                destino: RutaEvento(destino.to_path_buf()),
                resolucion,
                identicos: false,
                huella: None,
                nombre_final: None,
            });
        }
    }

    fn saltar_existente(&self, e: &Entrada, clave: ClaveRuta, destino: &Path, res: Resolucion) {
        self.emitir_plan(e, destino, Accion::SaltarExistente);
        self.resuelto(e, destino, res);
        let es_fichero = e.estado.tipo == TipoEntrada::Fichero;
        if es_fichero {
            sumar(&self.ctx.c.bytes_hechos, e.estado.tamano);
        }
        self.confirmar(Confirmacion {
            registros: if self.simular {
                Vec::new()
            } else {
                vec![Registro::Fichero {
                    clave,
                    estado: EstadoFichero::Saltado {
                        accion: Accion::SaltarExistente,
                    },
                }]
            },
            cuenta: Cuenta {
                accion: Some(Accion::SaltarExistente),
                fichero: es_fichero,
                ..Cuenta::default()
            },
            ..Confirmacion::default()
        });
    }

    fn aparcar(&mut self, e: Entrada, clave: ClaveRuta, destino: PathBuf, ex: EstadoEntrada) {
        let id = IdConflicto(self.siguiente_conflicto);
        self.siguiente_conflicto += 1;
        sumar(&self.ctx.c.conflictos_pendientes, 1);
        self.ctx.emitir(CuerpoEvento::ConflictoPendiente {
            id,
            ruta: RutaEvento(e.origen.clone()),
            destino: RutaEvento(destino.clone()),
            origen: DatosLado {
                tamano: e.estado.tamano,
                modificado_ms: ms_de(e.estado.modificado),
            },
            existente: DatosLado {
                tamano: ex.tamano,
                modificado_ms: ms_de(ex.modificado),
            },
        });
        self.aparcados.insert(
            id,
            Aparcado {
                entrada: e,
                clave,
                destino,
                existente: ex,
            },
        );
    }

    /// Primer nombre `x (n)` libre (ni en el destino ni reservado en esta
    /// tarea).
    fn nombre_libre(&mut self, destino: &Path) -> Option<PathBuf> {
        let nombre = destino.file_name()?;
        let dir = padre(destino);
        for n in 1..=9999 {
            let cand = dir.join(nombre_alternativo(nombre, n));
            if self.reservados.contains(&cand) || self.ctx.sistema.estado(&cand).is_ok() {
                continue;
            }
            self.reservados.insert(cand.clone());
            return Some(cand);
        }
        None
    }

    /// «Conservar ambos» (§6.1): antes de elegir número se comparan los
    /// candidatos que ya existen con el mismo tamaño; si uno es idéntico (un
    /// resto de un corte), se toma como hecho y no se crea otro.
    fn conservar_ambos(&mut self, e: Entrada, clave: ClaveRuta, destino: PathBuf) {
        let Some(nombre) = destino.file_name().map(OsStr::to_os_string) else {
            self.saltar_existente(&e, clave, &destino, Resolucion::ConservarAmbos);
            return;
        };
        let dir = padre(&destino);
        let tamano = e.estado.tamano;
        for n in 1..=9999 {
            let cand = dir.join(nombre_alternativo(&nombre, n));
            if self.reservados.contains(&cand) {
                continue;
            }
            match self.ctx.sistema.estado(&cand) {
                Err(_) => {
                    self.reservados.insert(cand.clone());
                    self.resuelto(&e, &destino, Resolucion::ConservarAmbos);
                    self.despachar(e, clave, cand.clone(), Reemplazo::No, Some(cand));
                    return;
                }
                Ok(x) if x.tipo == TipoEntrada::Fichero && x.tamano == tamano && !self.simular => {
                    if let Ok((true, h)) = crate::lectura::comparar(
                        self.ctx,
                        &e.origen,
                        &cand,
                        tamano,
                        &mut self.buffers,
                    ) {
                        self.ctx.emitir(CuerpoEvento::ConflictoResuelto {
                            ruta: RutaEvento(e.origen.clone()),
                            destino: RutaEvento(destino.clone()),
                            resolucion: Resolucion::ConservarAmbos,
                            identicos: true,
                            huella: Some(h),
                            nombre_final: Some(RutaEvento(cand.clone())),
                        });
                        let conf = confirmacion_identico(
                            self.ctx,
                            &e,
                            clave,
                            &cand,
                            h,
                            Some(cand.clone()),
                        );
                        self.confirmar(conf);
                        return;
                    }
                }
                Ok(_) => {}
            }
        }
        self.fallar(
            ErrorCopia::nuevo(
                Etapa::Plan,
                TipoError::Otro,
                e.origen.clone(),
                Some(destino),
                "no queda ningún nombre libre para conservar ambos",
                1,
            ),
            Some(clave),
        );
    }

    // ---- estrategia y despacho ----

    fn info_origen(&mut self, e: &Entrada) -> Option<InfoVolumen> {
        let id = e.estado.volumen;
        if let Some(i) = self.vols_origen.get(&id) {
            return i.clone();
        }
        let i = self.ctx.sistema.volumen(&e.origen).ok();
        self.vols_origen.insert(id, i.clone());
        i
    }

    /// Elección de acción (§2.4 de fase1), respetando la estrategia forzada
    /// de las opciones salvo al mover en el mismo volumen.
    fn elegir(&mut self, e: &Entrada) -> (Accion, Estrategia, (IdVolumen, IdVolumen)) {
        let par = (e.estado.volumen, self.info_destino.id);
        let mismo = par.0 == par.1;
        let mover = self.ctx.peticion.operacion == Operacion::Mover;
        let (accion, motivo) = if mover && mismo {
            (Accion::Renombrar, MotivoEstrategia::MismoVolumen)
        } else {
            let caps = self
                .info_origen(e)
                .map(|o| self.ctx.backend.capacidades(&o, &self.info_destino));
            let clonar = caps.is_some_and(|c| c.clonar != Soporte::No);
            let nucleo = caps.is_some_and(|c| c.en_nucleo != Soporte::No);
            let no_clona = crate::util::bloquear(&self.ctx.no_clona).contains(&par);
            let puede_clonar = mismo && clonar && !no_clona;
            // --- F8B: copia en el servidor (NFS 4.2 COPY, SMB copychunk) ---
            let en_servidor = nucleo
                && !crate::util::bloquear(&self.ctx.no_en_servidor).contains(&par)
                && self.info_origen(e).is_some_and(|o| {
                    self.ctx.backend.copia_en_servidor(&o, &self.info_destino) != Soporte::No
                });
            // --- fin F8B ---
            let auto = || {
                // F8B: en un recurso de red, la copia en el servidor antes que
                // clonar: el clonado casi nunca funciona ahí (Samba sobre ext4,
                // NAS sin reflink) y, si el servidor puede, ya clona él.
                if en_servidor {
                    (Accion::EnNucleo, MotivoEstrategia::CopiaEnServidor)
                } else if puede_clonar {
                    (Accion::Clonar, MotivoEstrategia::ClonadoDisponible)
                } else if self.ctx.peticion.opciones.verificacion == Verificacion::Ninguna && nucleo
                {
                    (Accion::EnNucleo, MotivoEstrategia::SinVerificacion)
                } else if mismo && no_clona {
                    (Accion::Flujo, MotivoEstrategia::ClonadoNoSoportado)
                } else if mismo {
                    (Accion::Flujo, MotivoEstrategia::HaceFaltaHash)
                } else {
                    (Accion::Flujo, MotivoEstrategia::VolumenesDistintos)
                }
            };
            match self.ctx.peticion.opciones.estrategia {
                EstrategiaPedida::Auto => auto(),
                EstrategiaPedida::Clonar if puede_clonar => {
                    (Accion::Clonar, MotivoEstrategia::Forzada)
                }
                EstrategiaPedida::EnNucleo if nucleo => {
                    (Accion::EnNucleo, MotivoEstrategia::Forzada)
                }
                EstrategiaPedida::Flujo => (Accion::Flujo, MotivoEstrategia::Forzada),
                // La forzada no es posible aquí: flujo propio, y el evento lo dice.
                _ => (Accion::Flujo, MotivoEstrategia::ForzadaNoPosible),
            }
        };
        let clase_origen = self.clase_de_origen(e);
        self.fijar(par, accion, motivo, clase_origen)
    }

    /// Anota la acción elegida para la pareja de volúmenes, emite el evento
    /// `estrategia` si cambió y la traduce a la del backend.
    fn fijar(
        &mut self,
        par: (IdVolumen, IdVolumen),
        accion: Accion,
        motivo: MotivoEstrategia,
        clase_origen: Option<ClaseDisco>,
    ) -> (Accion, Estrategia, (IdVolumen, IdVolumen)) {
        if self.estrategias.get(&par) != Some(&(accion, motivo)) {
            self.estrategias.insert(par, (accion, motivo));
            // El de clonado no soportado ya lo emitió el ejecutor que lo vio.
            if motivo != MotivoEstrategia::ClonadoNoSoportado {
                let clase_destino = crate::cola_discos::mas_lenta(&self.discos.destino);
                self.ctx
                    .emitir_estrategia_con(accion, motivo, clase_origen, clase_destino);
            }
        }
        let estrategia = match accion {
            Accion::Clonar => Estrategia::Clonar,
            Accion::EnNucleo => Estrategia::EnNucleo,
            _ => Estrategia::Flujo { directo: false },
        };
        (accion, estrategia, par)
    }

    fn despachar(
        &mut self,
        e: Entrada,
        clave: ClaveRuta,
        destino: PathBuf,
        reemplazo: Reemplazo,
        nombre_final: Option<PathBuf>,
    ) {
        let (accion, estrategia, par) = self.elegir(&e);
        if accion == Accion::Renombrar {
            self.renombrar(e, clave, destino, reemplazo, nombre_final);
        } else {
            self.copiar(
                e,
                clave,
                destino,
                reemplazo,
                nombre_final,
                accion,
                estrategia,
                par,
            );
        }
    }

    /// Mover en el mismo volumen: un renombrado, sin temporal. Lo hace el
    /// planificador. Si el sistema dice que no se puede (EXDEV en montajes
    /// enlazados), se copia y se borra el origen como entre volúmenes.
    fn renombrar(
        &mut self,
        e: Entrada,
        clave: ClaveRuta,
        destino: PathBuf,
        reemplazo: Reemplazo,
        nombre_final: Option<PathBuf>,
    ) {
        self.emitir_plan(&e, &destino, Accion::Renombrar);
        let tamano = e.estado.tamano;
        if self.simular {
            self.prevista(|r| r.copiar.renombrar.sumar(tamano));
            self.ctx.aplicar_cuenta(Cuenta {
                accion: Some(Accion::Renombrar),
                llevado: Some(tamano),
                fichero: true,
                copiado: false,
                evento: None,
            });
            return;
        }
        match self.ctx.sistema.renombrar(&e.origen, &destino, reemplazo) {
            Ok(()) => {
                punto_de_fallo!(self.ctx, TrasRenombrar);
                sumar(&self.ctx.c.bytes_hechos, tamano);
                // Un renombrado no lee datos: la huella solo si se pide
                // (manifiestos). Si la lectura falla, el fichero ya está bien
                // movido: se deja sin huella y el consumidor la calculará.
                let huella = if self.ctx.peticion.opciones.calcular_huellas {
                    crate::lectura::huella_de(
                        self.ctx,
                        &destino,
                        tamano,
                        false,
                        false,
                        &mut self.buffers,
                    )
                    .ok()
                    .map(|(h, _)| h)
                } else {
                    None
                };
                let evento = self.ctx.peticion.opciones.eventos_por_fichero.then(|| {
                    CuerpoEvento::FicheroTerminado {
                        ruta: RutaEvento(e.origen.clone()),
                        destino: RutaEvento(destino.clone()),
                        accion: Accion::Renombrar,
                        tamano,
                        huella,
                        verificado: false,
                    }
                });
                self.confirmar(Confirmacion {
                    registros: vec![Registro::Fichero {
                        clave,
                        estado: EstadoFichero::Hecho {
                            accion: Accion::Renombrar,
                            tamano,
                            huella,
                            nombre_final: nombre_final.map(RutaEvento),
                            // El renombrado ya quitó el origen.
                            origen_borrado: true,
                        },
                    }],
                    sincronizar: vec![padre(&destino), padre(&e.origen)],
                    borrar_origen: None,
                    cuenta: Cuenta {
                        accion: Some(Accion::Renombrar),
                        llevado: Some(tamano),
                        fichero: true,
                        copiado: false,
                        evento,
                    },
                });
            }
            Err(io) if io.clase() == ClaseError::YaExiste && e.replanificada < MAX_REPLANIFICAR => {
                let mut e = e;
                e.replanificada += 1;
                self.planificar(e);
            }
            Err(io) if io.clase() == ClaseError::NoSoportado => {
                let par = (e.estado.volumen, self.info_destino.id);
                self.copiar(
                    e,
                    clave,
                    destino,
                    reemplazo,
                    nombre_final,
                    Accion::Flujo,
                    Estrategia::Flujo { directo: false },
                    par,
                );
            }
            Err(io) => self.fallar(
                ErrorCopia::desde_io(Etapa::Renombrado, e.origen.clone(), Some(destino), &io, 1),
                Some(clave),
            ),
        }
    }

    #[allow(clippy::too_many_arguments, reason = "función interna de un solo uso")]
    fn copiar(
        &mut self,
        e: Entrada,
        clave: ClaveRuta,
        destino: PathBuf,
        reemplazo: Reemplazo,
        nombre_final: Option<PathBuf>,
        accion: Accion,
        estrategia: Estrategia,
        par: (IdVolumen, IdVolumen),
    ) {
        self.emitir_plan(&e, &destino, accion);
        let tamano = e.estado.tamano;
        if matches!(accion, Accion::Flujo | Accion::EnNucleo) {
            self.bytes_a_escribir += tamano;
            if !self.aviso_espacio && self.bytes_a_escribir > self.info_destino.libre {
                self.aviso_espacio = true;
                let falta = self.bytes_a_escribir - self.info_destino.libre;
                self.ctx.aviso_con_datos(
                    TipoAviso::EspacioJusto,
                    None,
                    format!(
                        "Lo que hay que copiar supera el espacio libre del destino en {falta} bytes (puede caber con compresión o deduplicación)."
                    ),
                    Some(crate::DatosAviso {
                        necesario: Some(self.bytes_a_escribir),
                        libre: Some(self.info_destino.libre),
                        ..crate::DatosAviso::default()
                    }),
                );
            }
        }
        if self.simular {
            self.prevista(|r| {
                let c = &mut r.copiar;
                match accion {
                    Accion::Clonar => c.clonar.sumar(tamano),
                    Accion::EnNucleo => c.en_nucleo.sumar(tamano),
                    _ => c.flujo.sumar(tamano),
                }
            });
            self.ctx.aplicar_cuenta(Cuenta {
                accion: Some(accion),
                llevado: Some(tamano),
                fichero: true,
                copiado: false,
                evento: None,
            });
            return;
        }
        let temporal = padre(&destino).join(nombre_temporal(self.ctx.id, &clave));
        let grupo = self.grupo_de(&e);
        let pieza = Pieza {
            grupo,
            borrar_origen: self.ctx.peticion.operacion == Operacion::Mover,
            entrada: e,
            clave,
            destino,
            temporal,
            estrategia,
            reemplazo,
            intentos: 0,
            nombre_final,
            par,
            reanudacion: false,
        };
        self.ctx.c.en_vuelo.fetch_add(1, Ordering::SeqCst);
        self.enviar_pieza(pieza);
    }
}
