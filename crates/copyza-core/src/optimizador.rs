// SPDX-License-Identifier: GPL-3.0-or-later

//! El optimizador de copyza-opt en el motor (`docs/diseno/fase6.md` §6).
//!
//! El coordinador llama a [`Optimizador::muestrear`] en cada vuelta; cada
//! [`PERIODO`] (250 ms):
//!
//! 1. Toma las métricas por etapa: rendimiento del tramo y llenado de los
//!    buffers entre etapas ([`copyza_opt::metricas`]); la última queda en
//!    el `Contexto` para el evento `progreso` (`motor.buffers`).
//! 2. Decide qué limita la copia sobre su propia ventana (la misma función
//!    que el campo `limita`).
//! 3. Mira la energía (batería o ahorro).
//! 4. Le pasa todo al bucle de control y aplica lo que devuelve: el tope de
//!    ejecutores a la vez (`Discos::fijar_tope`) y el tamaño de bloque
//!    (`Discos::fijar_bloque`). Ninguno cambia qué se copia: los permisos
//!    solo deciden cuántos lotes van a la vez, y el bloque, de cuánto en
//!    cuánto se lee y se escribe.
//! 5. Emite cada decisión nueva como evento `ajuste` (nivel 3); el registro
//!    de la copia (R2) las guarda.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use copyza_opt::control::{Cambio, Config, ConfigPalanca, Controlador, Entorno, Paso};
use copyza_opt::energia::EstadoEnergia;
use copyza_opt::metricas::{Buffer, Etapa, Medidor, MuestraEtapas, PERIODO, cuello_por_buffers};
use copyza_opt::{IdPalanca, Limitante};

use crate::contexto::Contexto;
use crate::util::bloquear;
use crate::{CuerpoEvento, EstadoTarea};

/// Bloque mínimo y máximo que prueba el optimizador.
const BLOQUE_MINIMO: u64 = 256 << 10;
const BLOQUE_MAXIMO: u64 = 16 << 20;
/// Memoria de búferes que el bloque no puede pasar en una tarea (hilos ×
/// bloque × 2 por el lector adelantado; `docs/diseno/fase6.md` §10).
const BUFERES_MAXIMO: u64 = 64 << 20;

/// Capacidad de los buffers entre etapas (fijas al lanzar los hilos).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Capacidades {
    pub escaneo: u64,
    pub sincronizacion: u64,
    pub verificacion: u64,
    pub diario: u64,
}

/// Lo que sabe la fuente de la energía: la del sistema o, con la feature
/// `pruebas`, la de `COPYZA_ENERGIA_FALSA` («bateria:40», «corriente»,
/// «ahorro»). Sin la variable, en las pruebas siempre corriente: el estado
/// del portátil que las ejecuta no tiene que cambiarlas.
fn energia() -> EstadoEnergia {
    #[cfg(feature = "pruebas")]
    {
        let v = std::env::var("COPYZA_ENERGIA_FALSA").unwrap_or_default();
        let mut e = EstadoEnergia::default();
        if let Some(c) = v.strip_prefix("bateria") {
            e.en_bateria = true;
            e.carga = c.trim_start_matches(':').parse().ok();
        }
        e.ahorro = v == "ahorro";
        e
    }
    #[cfg(not(feature = "pruebas"))]
    {
        copyza_opt::energia::del_sistema().estado()
    }
}

/// Palancas que pueden mover lo que limita la copia.
fn relevantes(cuello: Option<Limitante>) -> &'static [IdPalanca] {
    match cuello {
        Some(Limitante::DiscoOrigen | Limitante::DiscoDestino) => {
            &[IdPalanca::Hilos, IdPalanca::Bloque]
        }
        Some(Limitante::PorFichero | Limitante::Cpu) => &[IdPalanca::Hilos],
        _ => &[],
    }
}

/// El optimizador de una tarea.
pub(crate) struct Optimizador {
    inicio: Instant,
    proximo: Instant,
    medidor: Medidor,
    muestras: copyza_opt::cuello::Muestras,
    capacidades: Capacidades,
    controlador: Option<Controlador>,
    emitidas: usize,
    /// El bucle de control está permitido (`Opciones::optimizar`, sin
    /// `--simular`).
    activo: bool,
    /// Hilos fijados por el usuario (`--hilos`): la palanca no se toca.
    hilos_fijos: bool,
    energia: EstadoEnergia,
    /// Copias a la vez en el proceso al empezar (reparto de hilos).
    tareas: usize,
}

impl Optimizador {
    pub(crate) fn nuevo(ctx: &Contexto, capacidades: Capacidades, tareas: usize) -> Self {
        let op = &ctx.peticion.opciones;
        let ahora = Instant::now();
        Self {
            inicio: ahora,
            proximo: ahora,
            medidor: Medidor::nuevo(),
            muestras: copyza_opt::cuello::Muestras::default(),
            capacidades,
            controlador: None,
            emitidas: 0,
            activo: op.optimizar && !op.simular,
            hilos_fijos: op.hilos != 0,
            energia: EstadoEnergia::default(),
            tareas,
        }
    }

    /// Crea el controlador en cuanto la tarea tiene su primer grupo de
    /// ejecutores (antes no se sabe la clase ni cuántos hay).
    fn controlador(&mut self, ctx: &Contexto) -> Option<&mut Controlador> {
        if self.controlador.is_none() {
            let hilos = ctx.discos.max_hilos_grupo() as u64;
            let clase = ctx.discos.clase_principal()?;
            if hilos == 0 {
                return None;
            }
            let bloque = ctx.discos.bloque(clase) as u64;
            let mut palancas = Vec::with_capacity(2);
            palancas.push(ConfigPalanca {
                id: IdPalanca::Hilos,
                inicial: hilos,
                minimo: if self.activo && !self.hilos_fijos {
                    1
                } else {
                    hilos
                },
                maximo: hilos,
                paso: Paso::Doble,
                subir_primero: false,
            });
            let maximo_bloque = (BUFERES_MAXIMO / (2 * hilos)).clamp(bloque, BLOQUE_MAXIMO);
            palancas.push(ConfigPalanca {
                id: IdPalanca::Bloque,
                inicial: bloque,
                minimo: if self.activo {
                    BLOQUE_MINIMO.min(bloque)
                } else {
                    bloque
                },
                maximo: if self.activo { maximo_bloque } else { bloque },
                paso: Paso::Doble,
                subir_primero: true,
            });
            let mut c = Controlador::nuevo(Config::default(), &palancas);
            c.tope_con_bateria(
                IdPalanca::Hilos,
                copyza_opt::energia::hilos_con_bateria(usize::try_from(hilos).unwrap_or(1), None)
                    as u64,
            );
            // Menos hilos que el perfil por haber otras copias a la vez.
            let perfil = copyza_opt::perfil::hilos(clase, false) as u64;
            if self.tareas > 1 && !self.hilos_fijos && hilos < perfil {
                c.registrar(copyza_opt::Decision {
                    t_ms: 0,
                    palanca: IdPalanca::Hilos,
                    de: Some(perfil),
                    a: hilos,
                    motivo: copyza_opt::Motivo::Presupuesto {
                        tareas: u32::try_from(self.tareas).unwrap_or(u32::MAX),
                    },
                    rendimiento: None,
                });
            }
            self.controlador = Some(c);
        }
        self.controlador.as_mut()
    }

    /// En cada vuelta del coordinador.
    pub(crate) fn muestrear(&mut self, ctx: &Contexto) {
        let ahora = Instant::now();
        if ahora < self.proximo {
            return;
        }
        self.proximo = ahora + PERIODO;
        let t = self.inicio.elapsed();
        let c = &ctx.c;
        let bytes = c.bytes_hechos.load(Ordering::Relaxed);
        let ficheros = c.ficheros_hechos.load(Ordering::Relaxed);
        let estado = ctx.mando.estado();
        // El rendimiento, con los ficheros que terminan los ejecutores (no
        // con los confirmados, que llegan a golpes de grupo de
        // sincronización: con ellos, el ruido de cada tramo tapa cualquier
        // mejora).
        let tramo = self
            .medidor
            .muestra(t, bytes, c.ficheros_terminados.load(Ordering::Relaxed));

        // 1. Buffers entre etapas, en el orden de la tubería.
        let n = |a: &std::sync::atomic::AtomicI64| {
            u64::try_from(a.load(Ordering::Relaxed)).unwrap_or(0)
        };
        let mut buffers = vec![Buffer {
            etapa: Etapa::Planificacion,
            en_cola: n(&c.cola_escaneo),
            capacidad: self.capacidades.escaneo,
        }];
        buffers.push(Buffer {
            etapa: Etapa::Ejecucion,
            en_cola: u64::try_from(ctx.mando.cola.lotes_pendientes().max(0)).unwrap_or(0),
            capacidad: 0,
        });
        if ctx.sinc.agrupada() {
            buffers.push(Buffer {
                etapa: Etapa::Sincronizacion,
                en_cola: n(&c.cola_sincronizacion),
                capacidad: self.capacidades.sincronizacion,
            });
        }
        buffers.push(Buffer {
            etapa: Etapa::Verificacion,
            en_cola: n(&c.cola_verificacion),
            capacidad: self.capacidades.verificacion,
        });
        buffers.push(Buffer {
            etapa: Etapa::Diario,
            en_cola: n(&c.cola_diario),
            capacidad: self.capacidades.diario,
        });

        // 2. Qué limita, sobre la ventana del optimizador.
        let mut acumulado = ctx.tiempos.leer();
        acumulado.ficheros = ficheros;
        acumulado.bytes = bytes;
        let total = c.bytes_total.load(Ordering::Relaxed);
        let ficheros_total = c.ficheros_total.load(Ordering::Relaxed);
        acumulado.tamano_medio = total.checked_div(ficheros_total).unwrap_or(0);
        acumulado.escaneo_terminado = c.escaneo_terminado.load(Ordering::Relaxed);
        acumulado.en_cola = estado == EstadoTarea::EnCola;
        acumulado.capacidad_verificacion =
            u64::from(ctx.verificadores.load(Ordering::Relaxed).max(1));
        acumulado.bytes_copiados = c.bytes_copiados.load(Ordering::Relaxed);
        acumulado.llenado_verificacion = buffers
            .iter()
            .find(|b| b.etapa == Etapa::Verificacion)
            .map_or(0.0, Buffer::llenado);
        let (reparto, ventana) = self.muestras.muestra(t, acumulado);
        let cuello = (ventana >= copyza_opt::cuello::VENTANA_MINIMA)
            .then(|| copyza_opt::cuello::decidir(&reparto))
            .flatten();

        let muestra = MuestraEtapas {
            t_ms: u64::try_from(t.as_millis()).unwrap_or(u64::MAX),
            bytes_s: tramo.map_or(0, |x| x.bytes_s as u64),
            ficheros_s: tramo.map_or(0, |x| x.ficheros_s as u64),
            cuello: cuello_por_buffers(&buffers),
            buffers,
        };
        *bloquear(&ctx.etapas) = Some(muestra);

        // 3. Energía.
        let energia = energia();
        let mut cambios: Vec<Cambio> = Vec::new();
        if energia != self.energia && self.controlador(ctx).is_some() {
            self.energia = energia;
            if let Some(ctl) = self.controlador.as_mut() {
                cambios.extend(ctl.fijar_energia(t, energia));
            }
        }

        // 4. Bucle de control.
        let medible = estado == EstadoTarea::EnCurso
            && !matches!(
                cuello,
                None | Some(
                    Limitante::Limite
                        | Limitante::Discreto
                        | Limitante::EnCola
                        | Limitante::Escaneo
                )
            )
            && !relevantes(cuello).is_empty();
        if estado != EstadoTarea::EnCurso {
            self.medidor.reiniciar();
        }
        if let (Some(tramo), true) = (tramo, self.activo)
            && let Some(ctl) = self.controlador(ctx)
        {
            cambios.extend(ctl.muestra(
                t,
                tramo.trabajo_s(),
                Entorno {
                    medible,
                    cuello,
                    relevantes: relevantes(cuello),
                },
            ));
        }
        for cambio in cambios {
            aplicar(ctx, cambio);
        }

        // 5. Decisiones nuevas como eventos.
        if let Some(ctl) = &self.controlador {
            let nuevas: Vec<_> = ctl.decisiones_desde(self.emitidas).to_vec();
            self.emitidas += nuevas.len();
            for d in nuevas {
                ctx.emitir(CuerpoEvento::Ajuste(d));
            }
        }
    }

    /// Lo que se tarda entre muestras (para dormir lo justo).
    #[allow(dead_code, reason = "lo usa quien quiera dormir hasta la siguiente")]
    pub(crate) fn periodo() -> Duration {
        PERIODO
    }
}

fn aplicar(ctx: &Contexto, c: Cambio) {
    let v = usize::try_from(c.valor).unwrap_or(usize::MAX);
    match c.palanca {
        IdPalanca::Hilos => ctx.discos.fijar_tope(v),
        IdPalanca::Bloque => ctx.discos.fijar_bloque(v),
        _ => {}
    }
}
