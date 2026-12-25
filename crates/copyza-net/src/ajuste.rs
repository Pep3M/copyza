// SPDX-License-Identifier: GPL-3.0-or-later

//! Optimizador del emisor (Fase 6, `docs/diseno/fase6.md` §9): el bucle de
//! control de copyza-opt sobre las palancas de la red.
//!
//! - **Nivel de zstd** (si se comprime): más nivel si manda la red (cada
//!   byte que viaja vale más), menos si mandan los compresores.
//! - **Tamaño de paquete** de ficheros pequeños: de [`PAQUETE_MAXIMO`]
//!   hacia abajo (un receptor antiguo no acepta paquetes mayores).
//! - **Flujos activos** para los paquetes de pequeños (QUIC con varios
//!   flujos): de todos hacia menos. Los trozos de un fichero grande siguen
//!   en su flujo de siempre (el receptor los necesita en orden).
//!
//! Solo cambia el ritmo: lo que viaja y cómo se escribe en el destino es lo
//! mismo con cualquier valor. Se mide lo que de verdad sale por la red
//! (bytes originales ya escritos en el transporte), no lo producido: las
//! colas de salida absorberían cualquier cambio durante segundos.
//!
//! El cuello se mira en la ocupación de las dos colas del emisor (unidades
//! que esperan a los compresores y tramas que esperan a los escritores).
//! Sin ninguna llena, lo que limita es leer los orígenes (o el receptor
//! pidiendo): ninguna palanca de aquí lo mueve y no se prueba nada.
//!
//! [`PAQUETE_MAXIMO`]: crate::emisor::PAQUETE_MAXIMO

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use copyza_opt::control::{Config, ConfigPalanca, Controlador, Entorno, Paso};
use copyza_opt::energia::{EstadoEnergia, NIVEL_ZSTD_CON_BATERIA};
use copyza_opt::metricas::{Buffer, Etapa, Medidor, PERIODO, cuello_por_buffers};
use copyza_opt::{IdPalanca, Limitante, RegistroDecisiones};

/// Nivel de zstd más alto que se prueba: más arriba, cada nivel cuesta
/// mucha CPU por muy poco ahorro.
pub const NIVEL_MAXIMO: i32 = 9;

/// Paquete más pequeño que se prueba.
pub const PAQUETE_MINIMO: usize = 512 << 10;

/// Valores en vigor, que leen el productor y los compresores.
#[derive(Debug)]
pub(crate) struct Ajuste {
    pub nivel: AtomicI32,
    pub paquete: AtomicUsize,
    pub flujos: AtomicUsize,
}

impl Ajuste {
    pub fn nuevo(nivel: i32, paquete: usize, flujos: usize) -> Self {
        Self {
            nivel: AtomicI32::new(nivel),
            paquete: AtomicUsize::new(paquete),
            flujos: AtomicUsize::new(flujos.max(1)),
        }
    }
}

/// Lo que el bucle necesita de una transferencia.
pub(crate) struct Entrada<'a> {
    /// Nivel de zstd configurado (`None`: sin compresión).
    pub nivel: Option<i32>,
    /// Flujos de datos (los de QUIC; 1 por TCP o SSH).
    pub flujos_datos: usize,
    /// `false`: solo se anota el perfil y no se prueba nada (`--sin-optimizar`).
    pub optimizar: bool,
    /// Se pone a `true` al terminar la transferencia.
    pub terminar: &'a AtomicBool,
    /// Bytes originales ya escritos en el transporte y la ocupación de las
    /// colas.
    pub medir: &'a (dyn Fn() -> (u64, Vec<Buffer>) + Sync),
    /// Estado de la energía.
    pub energia: &'a (dyn Fn() -> EstadoEnergia + Sync),
}

/// Las palancas de la red y sus rangos.
fn palancas(e: &Entrada<'_>, paquete: usize) -> Vec<ConfigPalanca> {
    let mut v = Vec::new();
    let fijo = |inicial: u64, minimo: u64, maximo: u64| {
        if e.optimizar {
            (minimo.min(inicial), maximo.max(inicial))
        } else {
            (inicial, inicial)
        }
    };
    if let Some(n) = e.nivel {
        let inicial = u64::try_from(n.max(1)).unwrap_or(1);
        let (minimo, maximo) = fijo(inicial, 1, u64::try_from(NIVEL_MAXIMO).unwrap_or(1));
        v.push(ConfigPalanca {
            id: IdPalanca::NivelZstd,
            inicial,
            minimo,
            maximo,
            paso: Paso::Suma(2),
            subir_primero: true,
        });
    }
    let inicial = paquete as u64;
    let (minimo, maximo) = fijo(inicial, PAQUETE_MINIMO as u64, inicial);
    v.push(ConfigPalanca {
        id: IdPalanca::Paquete,
        inicial,
        minimo,
        maximo,
        paso: Paso::Doble,
        subir_primero: false,
    });
    if e.flujos_datos > 1 {
        let inicial = e.flujos_datos as u64;
        let (minimo, maximo) = fijo(inicial, 1, inicial);
        v.push(ConfigPalanca {
            id: IdPalanca::Flujos,
            inicial,
            minimo,
            maximo,
            paso: Paso::Suma(1),
            subir_primero: false,
        });
    }
    v
}

/// Palancas que pueden mover lo que limita, y el cuello para el registro.
fn relevantes(cuello: Option<Etapa>) -> (Option<Limitante>, &'static [IdPalanca]) {
    match cuello {
        // Los compresores no dan abasto: solo el nivel.
        Some(Etapa::Compresion) => (Some(Limitante::Cpu), &[IdPalanca::NivelZstd]),
        // La red: comprimir más, otro reparto entre flujos o paquetes de
        // otro tamaño.
        Some(Etapa::Envio) => (
            None,
            &[IdPalanca::NivelZstd, IdPalanca::Flujos, IdPalanca::Paquete],
        ),
        _ => (None, &[]),
    }
}

fn aplicar(ajuste: &Ajuste, palanca: IdPalanca, valor: u64) {
    match palanca {
        IdPalanca::NivelZstd => ajuste
            .nivel
            .store(i32::try_from(valor).unwrap_or(1), Ordering::Relaxed),
        IdPalanca::Paquete => ajuste.paquete.store(
            usize::try_from(valor).unwrap_or(PAQUETE_MINIMO),
            Ordering::Relaxed,
        ),
        IdPalanca::Flujos => ajuste.flujos.store(
            usize::try_from(valor).unwrap_or(1).max(1),
            Ordering::Relaxed,
        ),
        _ => {}
    }
}

/// El bucle: una muestra cada [`PERIODO`] hasta `terminar`. Devuelve las
/// decisiones tomadas.
pub(crate) fn bucle(ajuste: &Ajuste, e: &Entrada<'_>) -> RegistroDecisiones {
    let inicio = Instant::now();
    let paquete = ajuste.paquete.load(Ordering::Relaxed);
    let mut control = Controlador::nuevo(Config::default(), &palancas(e, paquete));
    if e.nivel.is_some() {
        control.tope_con_bateria(
            IdPalanca::NivelZstd,
            u64::try_from(NIVEL_ZSTD_CON_BATERIA).unwrap_or(1),
        );
    }
    let mut medidor = Medidor::nuevo();
    let mut proximo = PERIODO;
    while !e.terminar.load(Ordering::Relaxed) {
        // Se duerme a trozos para salir enseguida al terminar.
        std::thread::sleep(Duration::from_millis(50));
        let t = inicio.elapsed();
        if t < proximo {
            continue;
        }
        proximo = t + PERIODO;
        for c in control.fijar_energia(t, (e.energia)()) {
            aplicar(ajuste, c.palanca, c.valor);
        }
        let (bytes, buffers) = (e.medir)();
        let cuello = cuello_por_buffers(&buffers);
        let Some(tramo) = medidor.muestra(t, bytes, 0) else {
            continue;
        };
        let (limitante, relevantes) = relevantes(cuello);
        let entorno = Entorno {
            medible: e.optimizar && !relevantes.is_empty(),
            cuello: limitante,
            relevantes,
        };
        for c in control.muestra(t, tramo.bytes_s, entorno) {
            aplicar(ajuste, c.palanca, c.valor);
        }
    }
    control.registro().clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicU64;

    #[test]
    fn sin_optimizar_solo_anota_el_perfil() {
        let ajuste = Ajuste::nuevo(3, 4 << 20, 4);
        let terminar = AtomicBool::new(false);
        let bytes = AtomicU64::new(0);
        let medir = || {
            let b = bytes.fetch_add(10 << 20, Ordering::Relaxed);
            (
                b,
                vec![Buffer {
                    etapa: Etapa::Envio,
                    en_cola: 64,
                    capacidad: 64,
                }],
            )
        };
        let energia = EstadoEnergia::default;
        let e = Entrada {
            nivel: Some(3),
            flujos_datos: 4,
            optimizar: false,
            terminar: &terminar,
            medir: &medir,
            energia: &energia,
        };
        let r = std::thread::scope(|s| {
            let h = s.spawn(|| bucle(&ajuste, &e));
            std::thread::sleep(Duration::from_millis(400));
            terminar.store(true, Ordering::Relaxed);
            h.join().expect("bucle")
        });
        let ids: Vec<_> = r.decisiones.iter().map(|d| d.palanca).collect();
        assert_eq!(
            ids,
            [IdPalanca::NivelZstd, IdPalanca::Paquete, IdPalanca::Flujos]
        );
        assert_eq!(ajuste.nivel.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn con_bateria_baja_el_nivel() {
        let ajuste = Ajuste::nuevo(7, 4 << 20, 1);
        let terminar = AtomicBool::new(false);
        let medir = || (0, Vec::new());
        let estado = Mutex::new(EstadoEnergia {
            en_bateria: true,
            carga: Some(50),
            ahorro: false,
        });
        let energia = || estado.lock().map(|g| *g).unwrap_or_default();
        let e = Entrada {
            nivel: Some(7),
            flujos_datos: 1,
            optimizar: true,
            terminar: &terminar,
            medir: &medir,
            energia: &energia,
        };
        let r = std::thread::scope(|s| {
            let h = s.spawn(|| bucle(&ajuste, &e));
            let limite = Instant::now() + Duration::from_secs(5);
            while ajuste.nivel.load(Ordering::Relaxed) != NIVEL_ZSTD_CON_BATERIA
                && Instant::now() < limite
            {
                std::thread::sleep(Duration::from_millis(20));
            }
            terminar.store(true, Ordering::Relaxed);
            h.join().expect("bucle")
        });
        assert_eq!(ajuste.nivel.load(Ordering::Relaxed), NIVEL_ZSTD_CON_BATERIA);
        assert!(
            r.decisiones
                .iter()
                .any(|d| d.palanca == IdPalanca::NivelZstd
                    && matches!(d.motivo, copyza_opt::Motivo::Bateria { .. })),
            "{r:?}"
        );
    }

    #[test]
    fn relevantes_por_cuello() {
        assert_eq!(
            relevantes(Some(Etapa::Compresion)).1,
            &[IdPalanca::NivelZstd]
        );
        assert!(
            relevantes(Some(Etapa::Envio))
                .1
                .contains(&IdPalanca::Flujos)
        );
        assert!(relevantes(None).1.is_empty());
        assert!(relevantes(Some(Etapa::Produccion)).1.is_empty());
    }
}
