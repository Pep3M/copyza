// SPDX-License-Identifier: GPL-3.0-or-later

//! Ejecutores (copia al temporal con lectura única y hash) y verificadores
//! (relectura sin caché, metadatos, renombrado al nombre final).
//!
//! Invariantes de seguridad de esta etapa (§3.1):
//! 1. Los datos solo se escriben en un **temporal** de la tarea, en la misma
//!    carpeta que el destino final.
//! 2. El temporal se sincroniza (`fsync` del backend con
//!    `Sincronizacion::PorFichero` o en ficheros ≥ 64 MiB; si no, por grupos en
//!    [`crate::sincronizador`], que está entre ejecutores y verificadores) y
//!    se **verifica** (relectura sin caché contra la huella del origen)
//!    después, antes de nada más.
//! 3. Los metadatos se aplican al temporal, **antes** del renombrado.
//! 4. El nombre final solo aparece por un **renombrado atómico** del temporal
//!    completo y verificado (`Reemplazo::No` salvo que la política sea
//!    reemplazar).
//! 5. Solo después se manda al diario, que sincroniza la carpeta, confirma y,
//!    al mover entre volúmenes, borra el origen.
//!
//! Cualquier fallo antes del paso 4 borra el temporal y deja el destino como
//! estaba.
//!
//! Además (§6.3, [`crate::seguridad`]): antes de escribir el temporal y antes
//! de renombrarlo se comprueba que ninguna carpeta entre la de destino y la
//! del fichero es un enlace; y el hilo del diario no borra un origen cuyo
//! destino no sea otro fichero distinto (mismo volumen e identificador).

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use copyza_hash::{HashEnFlujo, Huella};
use copyza_io::{
    ClaseError, Control, ErrorIo, Estrategia, Hecho, IdTrabajo, InformeMetadatos, Observador,
    PoolDeBuffers, Trabajo, Via,
};
use crossbeam_channel::{Receiver, Sender};

use crate::cola_viva::{Activo, Tomado};

use crate::contexto::{
    BorrarOrigen, Confirmacion, Contexto, Cuenta, Entrada, Escrito, Lote, Pieza, punto_de_fallo,
    restar, sumar,
};
use crate::lectura::{comparar, huella_de};
use crate::seguridad::{NoEsCarpeta, madre};
use crate::sincronizador::{UMBRAL_ADELANTAR, UMBRAL_FSYNC_PROPIO};
use crate::util::{bloquear, nuevo_hash};
use crate::{
    Accion, ClaveRuta, CuerpoEvento, ErrorCopia, EstadoFichero, EstadoTarea, Etapa,
    MotivoEstrategia, Operacion, Registro, Resolucion, RutaEvento, TipoAviso, TipoError,
    Verificacion,
};

/// Canales de salida comunes a ejecutores y verificadores. El de los
/// verificadores va aparte (solo lo tienen los ejecutores): si un verificador
/// tuviera un emisor de su propia cola, esta nunca se cerraría.
#[derive(Clone)]
pub(crate) struct Salidas {
    pub diario: Option<Sender<Box<Confirmacion>>>,
    pub reinyectar: Sender<Box<Entrada>>,
}

fn borrar_temporal(ctx: &Contexto, ruta: &Path) {
    let _ = ctx.sistema.borrar_fichero(ruta);
}

fn al_diario(ctx: &Contexto, tx: Option<&Sender<Box<Confirmacion>>>, conf: Confirmacion) {
    match tx {
        Some(t) => {
            ctx.c.cola_diario.fetch_add(1, Ordering::Relaxed);
            if let Err(e) = t.send(Box::new(conf)) {
                ctx.aplicar_cuenta(e.0.cuenta);
            }
        }
        None => ctx.aplicar_cuenta(conf.cuenta),
    }
}

fn resolver_en_vuelo(ctx: &Contexto) {
    ctx.c.en_vuelo.fetch_sub(1, Ordering::SeqCst);
}

/// Confirmación de un fichero idéntico al destino existente. Al mover, el
/// origen se borra después de confirmar (el destino es idéntico byte a byte).
pub(crate) fn confirmacion_identico(
    ctx: &Contexto,
    entrada: &Entrada,
    clave: ClaveRuta,
    destino: &Path,
    huella: Huella,
    nombre_final: Option<PathBuf>,
) -> Confirmacion {
    let tamano = entrada.estado.tamano;
    sumar(&ctx.c.bytes_hechos, tamano);
    let hecho = |borrado| EstadoFichero::Hecho {
        accion: Accion::SaltarIdentico,
        tamano,
        huella: Some(huella),
        nombre_final: nombre_final.clone().map(RutaEvento),
        origen_borrado: borrado,
    };
    let mut conf = Confirmacion {
        cuenta: Cuenta {
            accion: Some(Accion::SaltarIdentico),
            fichero: true,
            ..Cuenta::default()
        },
        ..Confirmacion::default()
    };
    if ctx.peticion.operacion == Operacion::Mover {
        conf.registros.push(Registro::Fichero {
            clave: clave.clone(),
            estado: hecho(false),
        });
        conf.borrar_origen = Some(BorrarOrigen {
            clave,
            origen: entrada.origen.clone(),
            destino: destino.to_path_buf(),
            estado: hecho(true),
        });
    } else if nombre_final.is_some() || ctx.reanudada {
        conf.registros.push(Registro::Fichero {
            clave,
            estado: hecho(false),
        });
    } else {
        conf.registros.push(Registro::Fichero {
            clave,
            estado: EstadoFichero::Saltado {
                accion: Accion::SaltarIdentico,
            },
        });
    }
    conf
}

/// Error de un fichero en ejecución o verificación: reintento con espera,
/// pausa por falta de espacio o error definitivo.
pub(crate) fn manejar_error(
    ctx: &Contexto,
    mut pieza: Pieza,
    err: ErrorCopia,
    es_comparacion: bool,
    s: &Salidas,
) {
    if err.tipo == TipoError::Cancelado || ctx.cancelado() {
        resolver_en_vuelo(ctx);
        return;
    }
    let lote = |p: Pieza| {
        if es_comparacion {
            Lote::Comparar(Box::new(p))
        } else {
            Lote::Copia(vec![p])
        }
    };
    if err.tipo.pausa_la_tarea() {
        // Disco lleno (§5.4): el trabajo vuelve a la cola (el temporal ya se
        // borró) y la tarea se pausa hasta `Mando::reanudar`.
        if ctx.mando.marcar_sin_espacio() {
            ctx.c.espacio_pendiente.fetch_add(1, Ordering::SeqCst);
        }
        ctx.reintentar(Instant::now(), lote(pieza));
        emitir_espacio_si_toca(ctx);
        return;
    }
    pieza.intentos += 1;
    let politica = ctx.peticion.opciones.reintentos;
    if err.reintentable && pieza.intentos < politica.intentos {
        let espera_ms = politica
            .espera_inicial_ms
            .saturating_mul(4u64.saturating_pow(pieza.intentos.saturating_sub(1)));
        ctx.emitir(CuerpoEvento::Reintento {
            intento: pieza.intentos + 1,
            espera_ms,
            error: err,
        });
        ctx.reintentar(
            Instant::now() + Duration::from_millis(espera_ms),
            lote(pieza),
        );
        return;
    }
    let conf = ctx.fallo(err, Some(pieza.clave));
    al_diario(ctx, s.diario.as_ref(), conf);
    resolver_en_vuelo(ctx);
}

/// Emite `espacio_insuficiente` si la tarea pasó a `sin_espacio` y ya no hay
/// ningún ejecutor con un lote entre manos. Así, cuando llega el evento, lo
/// que estaba en vuelo ya terminó o se limpió y ningún ejecutor va a abrir un
/// temporal nuevo hasta `reanudar` (cada ejecutor vuelve a mirar el estado
/// tras apuntarse como activo, ver [`ejecutor`]). Solo quedan temporales ya
/// escritos camino de la verificación, que acaban renombrados o borrados.
fn emitir_espacio_si_toca(ctx: &Contexto) {
    if ctx.c.ejecutores_activos.load(Ordering::SeqCst) != 0 {
        return;
    }
    let pendientes = ctx.c.espacio_pendiente.swap(0, Ordering::SeqCst);
    if pendientes == 0 {
        return;
    }
    let libre = ctx
        .sistema
        .volumen(&ctx.destino_raiz)
        .map(|v| v.libre)
        .unwrap_or(0);
    let necesario = ctx
        .c
        .bytes_total
        .load(Ordering::Relaxed)
        .saturating_sub(ctx.c.bytes_hechos.load(Ordering::Relaxed));
    for _ in 0..pendientes {
        ctx.emitir(CuerpoEvento::EspacioInsuficiente {
            destino: RutaEvento(ctx.destino_raiz.clone()),
            necesario,
            libre,
        });
    }
}

// ---- ejecutores ----

struct ObsCopia<'a> {
    ctx: &'a Contexto,
    /// Lo que este ejecutor copia ahora, para el evento `cola`.
    activo: &'a Activo,
    /// El lote salió del grupo de pequeños.
    en_grupo: bool,
    /// Fichero del lote que se muestra como activo (el último empezado).
    actual: usize,
    ids: Vec<crate::IdFichero>,
    origenes: Vec<PathBuf>,
    tamanos: Vec<u64>,
    hashes: Vec<Option<HashEnFlujo>>,
    contados: Vec<u64>,
    primero: Vec<bool>,
    resultados: Vec<Option<Result<Hecho, ErrorIo>>>,
    metadatos: Vec<Option<InformeMetadatos>>,
}

impl ObsCopia<'_> {
    fn al_empezar(&mut self, i: usize) {
        if self.primero.get(i).copied().unwrap_or(false) {
            self.primero[i] = false;
            *bloquear(&self.ctx.fichero_actual) = Some(self.origenes[i].clone());
            self.actual = i;
            self.activo.empezar(
                self.ids[i],
                &self.origenes[i],
                self.tamanos[i],
                self.en_grupo,
            );
            punto_de_fallo!(self.ctx, MitadDeEscritura);
        }
    }

    fn control(&self) -> Control {
        // Disco lleno: se abandona lo que se está escribiendo (el backend
        // borra el temporal y libera su espacio) y vuelve a la cola. Pausa
        // del usuario: se bloquea aquí, con el fichero abierto, hasta
        // reanudar (o hasta quedarse sin espacio).
        if self.ctx.mando.seguir_escribiendo() {
            Control::Seguir
        } else {
            Control::Cancelar
        }
    }
}

impl Observador for ObsCopia<'_> {
    fn trozo(&mut self, id: IdTrabajo, _desp: u64, datos: &[u8]) -> Control {
        let i = usize::try_from(id.0).unwrap_or(usize::MAX);
        if i >= self.hashes.len() {
            return Control::Cancelar;
        }
        self.al_empezar(i);
        if let Some(h) = &mut self.hashes[i] {
            h.actualizar(datos);
        }
        self.contados[i] += datos.len() as u64;
        if i == self.actual {
            self.activo.avanzar(self.contados[i]);
        }
        sumar(&self.ctx.c.bytes_hechos, datos.len() as u64);
        sumar(&self.ctx.c.bytes_copiados, datos.len() as u64);
        let tamano = self.tamanos.get(i).copied().unwrap_or(0);
        self.ctx
            .ritmo
            .registrar_trozo(tamano, datos.len() as u64, Instant::now());
        self.control()
    }

    fn hueco(&mut self, id: IdTrabajo, _desp: u64, longitud: u64) -> Control {
        let i = usize::try_from(id.0).unwrap_or(usize::MAX);
        if i >= self.hashes.len() {
            return Control::Cancelar;
        }
        self.al_empezar(i);
        if let Some(h) = &mut self.hashes[i] {
            h.actualizar_ceros(longitud);
        }
        self.contados[i] += longitud;
        if i == self.actual {
            self.activo.avanzar(self.contados[i]);
        }
        sumar(&self.ctx.c.bytes_hechos, longitud);
        sumar(&self.ctx.c.bytes_copiados, longitud);
        self.control()
    }

    fn metadatos(&mut self, id: IdTrabajo, informe: InformeMetadatos) {
        if let Some(m) = usize::try_from(id.0)
            .ok()
            .and_then(|i| self.metadatos.get_mut(i))
        {
            *m = Some(informe);
        }
    }

    fn terminado(&mut self, id: IdTrabajo, resultado: Result<Hecho, ErrorIo>) {
        // Fase 6: el optimizador mide con los ficheros según los termina el
        // backend, no al cerrar el lote (a golpes de un lote entero).
        if resultado.is_ok() {
            self.ctx
                .c
                .ficheros_terminados
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        if let Some(r) = usize::try_from(id.0)
            .ok()
            .and_then(|i| self.resultados.get_mut(i))
        {
            *r = Some(resultado);
        }
    }
}

/// Un ejecutor: el número `numero` de su grupo (el del hilo,
/// [`crate::cola_discos::con_grupo`]). Pide el trabajo a la cola viva de la
/// tarea, de su carril (rediseño §2.2).
pub(crate) fn ejecutor(
    ctx: &Contexto,
    numero: usize,
    tx_verificar: Sender<Box<Escrito>>,
    s: Salidas,
) {
    let mut buffers = PoolDeBuffers::default();
    let cola = &ctx.mando.cola;
    let grupo = crate::cola_discos::grupo_actual();
    let indice = grupo.as_ref().map_or(0, |g| g.indice);
    let activo = cola.nuevo_activo();
    loop {
        if ctx.cancelado() {
            // Cancelar: las colas se vacían sin ejecutar (lo que quede al
            // cerrarse lo vacía el planificador).
            let pendientes: Vec<_> = std::mem::take(&mut *bloquear(&ctx.reintentos));
            for (_, l) in pendientes {
                ctx.c.en_vuelo.fetch_sub(l.len() as i64, Ordering::SeqCst);
            }
            for l in cola.vaciar_grupo(indice) {
                ctx.c.en_vuelo.fetch_sub(l.len() as i64, Ordering::SeqCst);
            }
            return;
        }
        // Pausa entre lotes.
        if !ctx.mando.esperar_si_pausa() {
            continue;
        }
        let (lote, en_grupo) = match ctx.reintento_vencido() {
            Some(l) => (l, false),
            None => {
                let hilos = grupo.as_ref().map_or(1, |g| g.hilos());
                match crate::limitante::cronometrar(&ctx.tiempos.esperando_trabajo, || {
                    cola.tomar(indice, numero, hilos, Duration::from_millis(20))
                }) {
                    Tomado::Lote(l, en_grupo) => (l, en_grupo),
                    Tomado::Nada => continue,
                    Tomado::Cerrada => {
                        if ctx.hay_reintentos() {
                            std::thread::sleep(Duration::from_millis(10));
                            continue;
                        }
                        return;
                    }
                }
            }
        };
        // Primero se apunta como activo y después mira el estado: si otro
        // hilo acaba de pasar a `sin_espacio` y ve 0 activos, este ve ya
        // `sin_espacio` y no empieza ningún temporal (devuelve el lote).
        // Ficheros del grupo en este lote (para `EstadoCola::pequenos_hechos`).
        let del_grupo = match &lote {
            Lote::Copia(p) if en_grupo => p.len(),
            _ => 0,
        };
        ctx.c.ejecutores_activos.fetch_add(1, Ordering::SeqCst);
        if ctx.mando.estado() == EstadoTarea::SinEspacio {
            // Sale del grupo a la cola de reintentos (donde ya no cuenta como
            // del grupo).
            cola.grupo_hecho(del_grupo);
            ctx.reintentar(Instant::now(), lote);
            ctx.c.ejecutores_activos.fetch_sub(1, Ordering::SeqCst);
            emitir_espacio_si_toca(ctx);
            continue;
        }
        crate::limitante::lote(&ctx.tiempos, || match lote {
            Lote::Copia(piezas) => copiar(
                ctx,
                piezas,
                (&activo, en_grupo),
                &mut buffers,
                &tx_verificar,
                &s,
            ),
            Lote::Comparar(p) => comparar_pieza(ctx, *p, &mut buffers, &s),
        });
        activo.terminar();
        cola.grupo_hecho(del_grupo);
        ctx.c.ejecutores_activos.fetch_sub(1, Ordering::SeqCst);
        emitir_espacio_si_toca(ctx);
    }
}

fn copiar(
    ctx: &Contexto,
    piezas: Vec<Pieza>,
    (activo, en_grupo): (&Activo, bool),
    buffers: &mut PoolDeBuffers,
    tx_verificar: &Sender<Box<Escrito>>,
    s: &Salidas,
) {
    let opciones = &ctx.peticion.opciones;
    let entregar = opciones.verificacion != Verificacion::Ninguna;
    // Sincronización agrupada: los escritos van al sincronizador y solo los
    // grandes se sincronizan aquí.
    let agrupada = ctx.sinc.agrupada();
    // Defensa en profundidad (§6.3): el temporal nunca se escribe a través
    // de un enlace en la ruta de destino, aunque haya aparecido después de
    // planificar. Una vez por carpeta del lote (los lotes van agrupados por
    // carpeta y se escriben justo después).
    let mut piezas = piezas;
    let mut comprobadas: Vec<(PathBuf, Option<NoEsCarpeta>)> = Vec::new();
    let mut con_enlace = |carpeta: PathBuf| {
        if let Some((_, x)) = comprobadas.iter().find(|(c, _)| *c == carpeta) {
            return x.clone();
        }
        let x = ctx.destino_con_enlace(&carpeta);
        comprobadas.push((carpeta, x.clone()));
        x
    };
    piezas.retain_mut(|p| match con_enlace(madre(&p.temporal)) {
        None => true,
        Some(x) => {
            let err = x.error(
                Etapa::Copia,
                p.entrada.origen.clone(),
                Some(p.destino.clone()),
            );
            manejar_error(ctx, p.clone(), err, false, s);
            false
        }
    });
    if piezas.is_empty() {
        return;
    }
    let trabajos: Vec<Trabajo> = piezas
        .iter()
        .enumerate()
        .map(|(i, p)| Trabajo {
            id: IdTrabajo(i as u64),
            origen: p.entrada.origen.clone(),
            destino: p.temporal.clone(),
            tamano: p.entrada.estado.tamano,
            estrategia: p.estrategia,
            entregar_datos: entregar,
            sincronizar: !agrupada || p.entrada.estado.tamano >= UMBRAL_FSYNC_PROPIO,
            conservar_huecos: true,
            escritura_suave: opciones.discreto,
            metadatos: hay_metadatos(&opciones.metadatos).then_some(opciones.metadatos),
        })
        .collect();
    let n = piezas.len();
    let mut obs = ObsCopia {
        ctx,
        activo,
        en_grupo,
        actual: usize::MAX,
        ids: piezas.iter().map(|p| p.entrada.id).collect(),
        origenes: piezas.iter().map(|p| p.entrada.origen.clone()).collect(),
        tamanos: piezas.iter().map(|p| p.entrada.estado.tamano).collect(),
        // Sin verificación ni manifiesto nadie usa la huella: no se calcula
        // (al reanudar, sin huella anotada se compara con el destino).
        hashes: piezas
            .iter()
            .map(|p| {
                (entregar || opciones.calcular_huellas).then(|| {
                    nuevo_hash(
                        opciones.algoritmo,
                        p.entrada.estado.tamano,
                        opciones.discreto,
                    )
                })
            })
            .collect(),
        contados: vec![0; n],
        primero: vec![true; n],
        resultados: (0..n).map(|_| None).collect(),
        metadatos: (0..n).map(|_| None).collect(),
    };
    ctx.backend.copiar_lote(&trabajos, buffers, &mut obs);
    // Tiempo bloqueado entregando a la cola siguiente: se suma una vez por
    // lote (sumar por fichero desde todos los ejecutores cuesta).
    let mut salida = Duration::ZERO;
    for (i, pieza) in piezas.into_iter().enumerate() {
        let r = obs.resultados[i]
            .take()
            .unwrap_or(Err(ErrorIo::NoImplementado(
                "el backend no llamó a terminado",
            )));
        match r {
            Ok(h) => {
                if pieza.estrategia == Estrategia::Clonar
                    && h.via != Via::Clonado
                    && bloquear(&ctx.no_clona).insert(pieza.par)
                {
                    ctx.emitir_estrategia(Accion::Flujo, MotivoEstrategia::ClonadoNoSoportado);
                }
                // --- F8B: la copia en el núcleo degradó a flujo ---
                if pieza.estrategia == Estrategia::EnNucleo && h.via != Via::EnNucleo {
                    bloquear(&ctx.no_en_servidor).insert(pieza.par);
                }
                // --- fin F8B ---
                let huella = if h.datos_entregados {
                    obs.hashes[i].take().map(HashEnFlujo::finalizar)
                } else {
                    None
                };
                // Lo que no pasó por el observador (clonado, núcleo) cuenta ahora.
                if h.bytes > obs.contados[i] {
                    let n = h.bytes - obs.contados[i];
                    sumar(&ctx.c.bytes_hechos, n);
                    if h.via != Via::Clonado {
                        sumar(&ctx.c.bytes_copiados, n);
                    } else if opciones.verificacion == Verificacion::Completa {
                        // El clonado también se relee.
                        sumar(&ctx.c.clonados_por_verificar, n);
                    }
                }
                sumar(&ctx.c.ficheros_copiados, 1);
                if h.sincronizado && h.via != Via::Clonado {
                    sumar(&ctx.c.bytes_sincronizados, h.bytes);
                }
                if agrupada
                    && !h.sincronizado
                    && h.via != Via::Clonado
                    && pieza.entrada.estado.tamano >= UMBRAL_ADELANTAR
                {
                    // Que la sincronización del grupo no se lo encuentre
                    // todo por escribir.
                    let _ = ctx.sistema.adelantar_escritura(&pieza.temporal);
                }
                punto_de_fallo!(ctx, AntesDeSincronizar);
                let cola = if agrupada {
                    &ctx.c.cola_sincronizacion
                } else {
                    &ctx.c.cola_verificacion
                };
                cola.fetch_add(1, Ordering::Relaxed);
                let escrito = Escrito {
                    pieza,
                    huella,
                    via: h.via,
                    metadatos: obs.metadatos[i].take(),
                    sincronizado: h.sincronizado,
                    por_volumen: false,
                    tamano_temporal: h.tamano_destino,
                };
                if agrupada {
                    ctx.sinc.entra(&escrito);
                }
                let antes = Instant::now();
                let enviado = tx_verificar.send(Box::new(escrito));
                salida += antes.elapsed();
                if let Err(e) = enviado {
                    if agrupada {
                        ctx.sinc.sale(&e.0);
                    }
                    cola.fetch_sub(1, Ordering::Relaxed);
                    borrar_temporal(ctx, &e.0.pieza.temporal);
                    resolver_en_vuelo(ctx);
                } else if agrupada && opciones.discreto {
                    // Que la escritura diferida no se acumule (ver
                    // `ATRASO_DISCRETO`).
                    crate::sincronizador::esperar_atraso(ctx);
                }
            }
            Err(e) => {
                restar(&ctx.c.bytes_hechos, obs.contados[i]);
                restar(&ctx.c.bytes_copiados, obs.contados[i]);
                // El backend ya lo borra; se repite por si acaso (no existe = bien).
                borrar_temporal(ctx, &pieza.temporal);
                if e.clase() == ClaseError::Cancelado && !ctx.cancelado() {
                    // Abandonado por falta de espacio: vuelve a la cola tal cual.
                    ctx.reintentar(Instant::now(), Lote::Copia(vec![pieza]));
                    continue;
                }
                let err = ErrorCopia::desde_io(
                    Etapa::Copia,
                    pieza.entrada.origen.clone(),
                    Some(pieza.destino.clone()),
                    &e,
                    pieza.intentos + 1,
                );
                manejar_error(ctx, pieza, err, false, s);
            }
        }
    }
    crate::limitante::sumar_tiempo(&ctx.tiempos.esperando_salida, salida);
}

fn comparar_pieza(ctx: &Contexto, pieza: Pieza, buffers: &mut PoolDeBuffers, s: &Salidas) {
    let tamano = pieza.entrada.estado.tamano;
    *bloquear(&ctx.fichero_actual) = Some(pieza.entrada.origen.clone());
    match comparar(ctx, &pieza.entrada.origen, &pieza.destino, tamano, buffers) {
        Ok((true, huella)) => {
            if pieza.reanudacion {
                ctx.aviso(
                    TipoAviso::ReanudacionComparada,
                    Some(pieza.destino.clone()),
                    "Destino sin anotar en el diario e idéntico al origen: se da por copiado.",
                );
            } else {
                ctx.emitir(CuerpoEvento::ConflictoResuelto {
                    ruta: RutaEvento(pieza.entrada.origen.clone()),
                    destino: RutaEvento(pieza.destino.clone()),
                    resolucion: Resolucion::Saltar,
                    identicos: true,
                    huella: Some(huella),
                    nombre_final: None,
                });
            }
            let conf = confirmacion_identico(
                ctx,
                &pieza.entrada,
                pieza.clave,
                &pieza.destino,
                huella,
                None,
            );
            al_diario(ctx, s.diario.as_ref(), conf);
            resolver_en_vuelo(ctx);
        }
        Ok((false, _)) => {
            // Distintos: vuelve al planificador, que aplica la política (puede
            // aparcarlo o buscar otro nombre). El planificador resta el
            // `en_vuelo` al recibirlo.
            let mut e = pieza.entrada;
            e.sabido_distinto = true;
            if s.reinyectar.send(Box::new(e)).is_err() {
                resolver_en_vuelo(ctx);
            }
        }
        Err(e) => {
            let err = ErrorCopia::desde_io(
                Etapa::Comparacion,
                pieza.entrada.origen.clone(),
                Some(pieza.destino.clone()),
                &e,
                pieza.intentos + 1,
            );
            manejar_error(ctx, pieza, err, true, s);
        }
    }
}

// ---- verificadores ----

pub(crate) fn verificador(ctx: &Contexto, rx: Receiver<Box<Escrito>>, s: Salidas) {
    let mut buffers = PoolDeBuffers::default();
    for e in rx.iter() {
        ctx.c.cola_verificacion.fetch_sub(1, Ordering::Relaxed);
        if ctx.cancelado() || !ctx.mando.esperar_si_pausa_usuario() {
            // Al cancelar se borra el temporal; en un corte simulado no se
            // toca nada (la reanudación lo limpia).
            if !ctx.abortado() {
                borrar_temporal(ctx, &e.pieza.temporal);
            }
            resolver_en_vuelo(ctx);
            continue;
        }
        sumar(&ctx.c.verificadores_activos, 1);
        crate::limitante::cronometrar(&ctx.tiempos.verificando, || {
            verificar_uno(ctx, *e, &mut buffers, &s);
        });
        restar(&ctx.c.verificadores_activos, 1);
    }
}

/// Renombra por ruta. Si el temporal lo hizo duradero una sincronización
/// de volumen completa, el renombrado no espera al disco (Windows: sin
/// `MOVEFILE_WRITE_THROUGH`): lo hace duradero la sincronización siguiente
/// del mismo volumen, que el diario espera antes de anotarlo.
fn renombrar_por_ruta(
    ctx: &Contexto,
    por_volumen: bool,
    de: &Path,
    a: &Path,
    reemplazo: copyza_io::Reemplazo,
) -> Result<(), ErrorIo> {
    if por_volumen {
        // Antes de renombrar: el diario tiene que saberlo si después no
        // puede sincronizar el volumen.
        ctx.sinc.renombrado_sin_esperar();
        if ctx.sistema.renombrar_sin_esperar(de, a, reemplazo)? {
            return Ok(());
        }
    }
    ctx.sistema.renombrar(de, a, reemplazo)
}

fn hay_metadatos(m: &copyza_io::OpcionesMetadatos) -> bool {
    m.fechas || m.permisos || m.propietario || m.xattrs || m.acl || m.flujos_alternativos
}

fn verificar_uno(ctx: &Contexto, e: Escrito, buffers: &mut PoolDeBuffers, s: &Salidas) {
    let p = e.pieza;
    let opciones = &ctx.peticion.opciones;
    let tamano = p.entrada.estado.tamano;
    let error_io = |etapa, io: &ErrorIo, intentos| {
        ErrorCopia::desde_io(
            etapa,
            p.entrada.origen.clone(),
            Some(p.destino.clone()),
            io,
            intentos,
        )
    };

    // 1. Verificación del temporal.
    let necesita_hash = !matches!(
        (e.via, opciones.verificacion),
        (_, Verificacion::Ninguna) | (Via::Clonado, Verificacion::Normal)
    );
    let comprobacion: Result<(Option<Huella>, bool), Box<ErrorCopia>> = (|| {
        if !necesita_hash {
            // Solo tamaño: el sistema de ficheros garantiza el contenido. Si
            // el backend ya lo sabe, sin volver a preguntar.
            let t = match e.tamano_temporal {
                Some(t) => t,
                None => {
                    ctx.sistema
                        .estado(&p.temporal)
                        .map_err(|io| Box::new(error_io(Etapa::Verificacion, &io, p.intentos + 1)))?
                        .tamano
                }
            };
            if t != tamano {
                return Err(Box::new(ErrorCopia::nuevo(
                    Etapa::Verificacion,
                    TipoError::VerificacionFallida,
                    p.entrada.origen.clone(),
                    Some(p.destino.clone()),
                    format!("el destino tiene {t} bytes y el origen {tamano}"),
                    p.intentos + 1,
                )));
            }
            if e.huella.is_none() && opciones.calcular_huellas {
                // Clonado o copia en el núcleo: la huella sale del destino ya
                // escrito (con caché; no es una verificación).
                let (h, _) = huella_de(ctx, &p.temporal, tamano, false, false, buffers)
                    .map_err(|io| Box::new(error_io(Etapa::Verificacion, &io, p.intentos + 1)))?;
                return Ok((Some(h), false));
            }
            return Ok((e.huella, false));
        }
        let h_origen = match e.huella {
            Some(h) if e.via != Via::Clonado => h,
            // Sin datos entregados (o clonado con verificación completa): se
            // lee el origen. Con `Completa`, sin caché.
            _ => {
                huella_de(
                    ctx,
                    &p.entrada.origen,
                    tamano,
                    opciones.verificacion == Verificacion::Completa,
                    false,
                    buffers,
                )
                .map_err(|io| {
                    sumar(&ctx.c.verificacion_abandonada, tamano);
                    Box::new(error_io(Etapa::Verificacion, &io, p.intentos + 1))
                })?
                .0
            }
        };
        let (h_destino, via) = huella_de(ctx, &p.temporal, tamano, true, true, buffers)
            .map_err(|io| Box::new(error_io(Etapa::Verificacion, &io, p.intentos + 1)))?;
        if via == Via::LecturaConCache && !ctx.aviso_cache.swap(true, Ordering::SeqCst) {
            ctx.aviso(
                TipoAviso::VerificacionConCache,
                Some(p.destino.clone()),
                "El destino no admite lectura sin caché: la verificación leyó de la caché del sistema.",
            );
        }
        if h_destino != h_origen {
            return Err(Box::new(ErrorCopia::nuevo(
                Etapa::Verificacion,
                TipoError::VerificacionFallida,
                p.entrada.origen.clone(),
                Some(p.destino.clone()),
                format!(
                    "la huella del destino ({h_destino}) no coincide con la del origen ({h_origen})"
                ),
                p.intentos + 1,
            )));
        }
        Ok((Some(h_origen), true))
    })();
    let (huella, verificado) = match comprobacion {
        Ok(x) => x,
        Err(err) => {
            borrar_temporal(ctx, &p.temporal);
            manejar_error(ctx, p, *err, false, s);
            return;
        }
    };

    // 2. Metadatos sobre el temporal (las fechas, al final, las pone el
    //    sistema). Un fallo es un aviso, nunca un error.
    //    Si el backend ya los aplicó sobre el temporal abierto, solo queda
    //    avisar de lo que falló.
    if hay_metadatos(&opciones.metadatos) {
        let r = match e.metadatos {
            Some(inf) => Ok(inf),
            None => {
                ctx.sistema
                    .copiar_metadatos(&p.entrada.origen, &p.temporal, &opciones.metadatos)
            }
        };
        let fallo = match r {
            Ok(inf) if inf.fallos.is_empty() => None,
            Ok(inf) => Some(
                inf.fallos
                    .iter()
                    .map(|(parte, e)| format!("{parte:?}: {e}"))
                    .collect::<Vec<_>>()
                    .join("; "),
            ),
            Err(e) => Some(e.to_string()),
        };
        if let Some(texto) = fallo {
            ctx.aviso(
                TipoAviso::MetadatosParciales,
                Some(p.destino.clone()),
                format!("No se pudieron copiar todos los metadatos: {texto}"),
            );
        }
    }

    // 3. Renombrado atómico al nombre final, nunca a través de un enlace en
    //    la ruta de destino (§6.3). Si la carpeta ya se recorrió entera, sobre
    //    un descriptor suyo con la identidad recordada: sin volver a mirar la
    //    ruta y sin carrera entre comprobar y renombrar. Si no se puede, se
    //    comprueba la ruta y se renombra por ella.
    punto_de_fallo!(ctx, AntesDeRenombrar);
    let carpeta = madre(&p.destino);
    let por_descriptor = match ctx.carpetas_comprobadas.recordada(&carpeta) {
        Some(id) => ctx
            .sistema
            .renombrar_en_carpeta(&p.temporal, &p.destino, id, p.reemplazo),
        None => Ok(false),
    };
    let renombrado = match por_descriptor {
        Ok(true) => Ok(()),
        Ok(false) => {
            if let Some(x) = ctx.destino_con_enlace(&carpeta) {
                borrar_temporal(ctx, &p.temporal);
                let err = x.error(
                    Etapa::Renombrado,
                    p.entrada.origen.clone(),
                    Some(p.destino.clone()),
                );
                manejar_error(ctx, p, err, false, s);
                return;
            }
            renombrar_por_ruta(ctx, e.por_volumen, &p.temporal, &p.destino, p.reemplazo)
        }
        Err(io) => Err(io),
    };
    if let Err(io) = renombrado {
        borrar_temporal(ctx, &p.temporal);
        if io.clase() == ClaseError::YaExiste {
            // Alguien creó el destino entre el plan y ahora: vuelve a pasar
            // por la política de conflictos.
            let mut en = p.entrada;
            en.replanificada += 1;
            if en.replanificada > 3 {
                let err = ErrorCopia::desde_io(
                    Etapa::Renombrado,
                    en.origen.clone(),
                    Some(p.destino.clone()),
                    &io,
                    1,
                );
                let conf = ctx.fallo(err, Some(p.clave));
                al_diario(ctx, s.diario.as_ref(), conf);
                resolver_en_vuelo(ctx);
            } else if s.reinyectar.send(Box::new(en)).is_err() {
                resolver_en_vuelo(ctx);
            }
            return;
        }
        let err = error_io(Etapa::Renombrado, &io, p.intentos + 1);
        manejar_error(ctx, p, err, false, s);
        return;
    }
    punto_de_fallo!(ctx, TrasRenombrar);

    // 4. Al diario: `fsync` de la carpeta, confirmación y, al mover, borrado
    //    del origen.
    let accion = match e.via {
        Via::Clonado => Accion::Clonar,
        Via::EnNucleo => Accion::EnNucleo,
        _ => Accion::Flujo,
    };
    let hecho = |borrado| EstadoFichero::Hecho {
        accion,
        tamano,
        huella,
        nombre_final: p.nombre_final.clone().map(RutaEvento),
        origen_borrado: borrado,
    };
    let evento = opciones
        .eventos_por_fichero
        .then(|| CuerpoEvento::FicheroTerminado {
            ruta: RutaEvento(p.entrada.origen.clone()),
            destino: RutaEvento(p.destino.clone()),
            accion,
            tamano,
            huella,
            verificado,
        });
    let conf = Confirmacion {
        registros: vec![Registro::Fichero {
            clave: p.clave.clone(),
            estado: hecho(false),
        }],
        sincronizar: vec![
            p.destino
                .parent()
                .map_or_else(PathBuf::new, Path::to_path_buf),
        ],
        borrar_origen: p.borrar_origen.then(|| BorrarOrigen {
            clave: p.clave.clone(),
            origen: p.entrada.origen.clone(),
            destino: p.destino.clone(),
            estado: hecho(true),
        }),
        cuenta: Cuenta {
            accion: Some(accion),
            llevado: Some(tamano),
            fichero: true,
            copiado: true,
            evento,
        },
    };
    al_diario(ctx, s.diario.as_ref(), conf);
    resolver_en_vuelo(ctx);
}
