// SPDX-License-Identifier: GPL-3.0-or-later

//! El optimizador de la Fase 6 en el motor (`docs/diseno/fase6.md`): con un
//! disco simulado que se atasca con más hilos, el bucle de control baja los
//! hilos y lo deja anotado; con batería, la mitad de los hilos; con varias
//! copias a la vez, menos hilos por copia. En todos los casos el destino
//! queda idéntico al origen: el optimizador cambia el ritmo, no lo copiado.
//!
//! Un solo test en este binario: cambia variables de entorno del proceso
//! (`COPYZA_ENERGIA_FALSA`, `COPYZA_PRUEBA_REPARTO`) que leen las copias
//! mientras corren.

mod comun;

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use comun::*;
use copyza_core::pruebas::{BackendStd, SistemaStd};
use copyza_core::{
    CuerpoEvento, DecisionOptimizador, Evento, IdPalanca, MotivoAjuste as Motivo, Motor, Opciones,
};
use copyza_io::{Backend, Capacidades, InfoVolumen, Lectura, Observador, PoolDeBuffers, Trabajo};

/// Un disco que atiende un fichero cada vez y que, cuantos más esperan,
/// más tarda cada uno (como un HDD que salta de un fichero a otro): con
/// menos hilos va más rápido.
struct DiscoQueSeAtasca {
    interior: BackendStd,
    base: Duration,
    en_vuelo: AtomicUsize,
    cabeza: Mutex<()>,
}

impl Backend for DiscoQueSeAtasca {
    fn nombre(&self) -> &'static str {
        "atasco"
    }

    fn capacidades(&self, origen: &InfoVolumen, destino: &InfoVolumen) -> Capacidades {
        self.interior.capacidades(origen, destino)
    }

    fn copiar_lote(&self, lote: &[Trabajo], buffers: &mut PoolDeBuffers, obs: &mut dyn Observador) {
        for t in lote {
            let c = self.en_vuelo.fetch_add(1, Ordering::SeqCst) + 1;
            {
                let _cabeza = self.cabeza.lock().unwrap_or_else(|p| p.into_inner());
                // Penalización fuerte (50 % por cada uno que espera): con 0,15 la
                // ganancia de bajar de 8 a 4 hilos era ~40 % teórica y, en los
                // runners macOS de GitHub, el ruido de la medida la tapaba.
                std::thread::sleep(self.base.mul_f64(1.0 + 0.5 * (c - 1) as f64));
            }
            self.en_vuelo.fetch_sub(1, Ordering::SeqCst);
            self.interior
                .copiar_lote(std::slice::from_ref(t), buffers, obs);
        }
    }

    fn leer_lote(&self, lote: &[Lectura], buffers: &mut PoolDeBuffers, obs: &mut dyn Observador) {
        self.interior.leer_lote(lote, buffers, obs);
    }
}

fn motor_atasco(base: Duration) -> Motor {
    Motor::con(
        Arc::new(DiscoQueSeAtasca {
            interior: BackendStd::nuevo(),
            base,
            en_vuelo: AtomicUsize::new(0),
            cabeza: Mutex::new(()),
        }),
        Arc::new(SistemaStd::nuevo()),
    )
}

fn origen_pequenos(dir: &Path, n: usize) {
    std::fs::create_dir_all(dir).expect("carpeta");
    for i in 0..n {
        escribir(
            &dir.join(format!("f{i:05}.txt")),
            &datos(1024 + i % 300, i as u64),
        );
    }
}

fn ajustes(eventos: &[Evento]) -> Vec<DecisionOptimizador> {
    eventos
        .iter()
        .filter_map(|e| match &e.cuerpo {
            CuerpoEvento::Ajuste(d) => Some(d.clone()),
            _ => None,
        })
        .collect()
}

fn hilos_de_inicio(eventos: &[Evento]) -> u32 {
    eventos
        .iter()
        .find_map(|e| match &e.cuerpo {
            CuerpoEvento::Inicio { hilos, .. } => Some(*hilos),
            _ => None,
        })
        .expect("inicio")
}

fn igual(origen: &Path, destino: &Path) {
    let a = mapa(origen, false);
    let b = mapa(&destino.join(origen.file_name().expect("nombre")), false);
    assert_eq!(a, b, "el destino no es igual al origen");
}

#[test]
fn optimizador_en_el_motor() {
    let t = tempfile::tempdir().unwrap();
    let diarios = t.path().join("diarios");

    // ---- 1. Con un disco que se atasca, baja los hilos midiendo. ----
    let origen = t.path().join("pequenos");
    origen_pequenos(&origen, 2500);
    let destino = t.path().join("destino-1");
    std::fs::create_dir_all(&destino).unwrap();
    let motor = motor_atasco(Duration::from_millis(2));
    let tarea = motor
        .iniciar(peticion(&origen, &destino, opciones(&diarios)))
        .unwrap();
    let (ev, inf) = ejecutar(tarea);
    inf.unwrap();
    sobre_correcto(&ev);
    igual(&origen, &destino);
    let d = ajustes(&ev);
    // El perfil, primero: hilos y bloque.
    assert!(
        d.iter()
            .any(|d| d.palanca == IdPalanca::Hilos && d.motivo == Motivo::Perfil && d.a == 8),
        "{d:#?}"
    );
    assert!(
        d.iter()
            .any(|d| d.palanca == IdPalanca::Bloque && d.motivo == Motivo::Perfil),
        "{d:#?}"
    );
    // Siempre: el bucle ve el cuello y prueba a bajar hilos.
    assert!(
        d.iter().any(|d| d.palanca == IdPalanca::Hilos
            && matches!(d.motivo, Motivo::Prueba { .. })
            && d.a < d.de.unwrap_or(0)),
        "{d:#?}"
    );
    // Y que la bajada mejoró, salvo en macOS: en sus runners de GitHub la
    // copia real de cada fichero (APFS) pesa más que el atasco simulado,
    // 8 y 4 hilos rinden casi igual y el optimizador hace bien en no
    // aceptar el cambio. El juicio en sí está probado en copyza-opt.
    if cfg!(not(target_os = "macos")) {
        assert!(
            d.iter().any(|d| d.palanca == IdPalanca::Hilos
                && matches!(d.motivo, Motivo::Mejora { .. })
                && d.a < d.de.unwrap_or(0)),
            "{d:#?}"
        );
    }
    // Métricas por etapa en el progreso.
    assert!(ev.iter().any(|e| matches!(
        &e.cuerpo,
        CuerpoEvento::Progreso(p) if p.motor.buffers.is_some()
    )));

    // ---- 2. Sin optimizar, nada de pruebas. ----
    let destino = t.path().join("destino-2");
    std::fs::create_dir_all(&destino).unwrap();
    let pocos = t.path().join("pocos");
    origen_pequenos(&pocos, 300);
    let tarea = motor
        .iniciar(peticion(
            &pocos,
            &destino,
            Opciones {
                optimizar: false,
                ..opciones(&diarios)
            },
        ))
        .unwrap();
    let (ev, inf) = ejecutar(tarea);
    inf.unwrap();
    igual(&pocos, &destino);
    assert!(
        ajustes(&ev).iter().all(|d| d.motivo == Motivo::Perfil),
        "{:#?}",
        ajustes(&ev)
    );

    // ---- 3. Con batería: la mitad de los hilos. ----
    // SAFETY: este binario tiene un solo test y la copia anterior ya
    // terminó: ningún otro hilo lee el entorno a la vez.
    unsafe { std::env::set_var("COPYZA_ENERGIA_FALSA", "bateria:40") };
    let destino = t.path().join("destino-3");
    std::fs::create_dir_all(&destino).unwrap();
    let motor = motor_atasco(Duration::from_millis(1));
    let tarea = motor
        .iniciar(peticion(&pocos, &destino, opciones(&diarios)))
        .unwrap();
    let (ev, inf) = ejecutar(tarea);
    inf.unwrap();
    igual(&pocos, &destino);
    let d = ajustes(&ev);
    assert!(
        d.iter().any(|d| d.palanca == IdPalanca::Hilos
            && d.motivo
                == Motivo::Bateria {
                    porcentaje: Some(40)
                }
            && d.a == 4),
        "{d:#?}"
    );
    assert!(!d.iter().any(|d| matches!(d.motivo, Motivo::Prueba { .. })));
    // SAFETY: como arriba.
    unsafe { std::env::remove_var("COPYZA_ENERGIA_FALSA") };

    // ---- 4. Varias copias a la vez: menos hilos por copia. ----
    // SAFETY: como arriba.
    unsafe { std::env::set_var("COPYZA_PRUEBA_REPARTO", "1") };
    let motor = Arc::new(motor_atasco(Duration::from_millis(2)));
    let hilos: Vec<_> = (0..4)
        .map(|i| {
            let destino = t.path().join(format!("destino-4-{i}"));
            std::fs::create_dir_all(&destino).unwrap();
            let tarea = motor
                .iniciar(peticion(&pocos, &destino, opciones(&diarios)))
                .unwrap();
            std::thread::spawn(move || {
                let (ev, inf) = ejecutar(tarea);
                inf.unwrap();
                (destino, ev)
            })
        })
        .collect();
    let mut minimo = u32::MAX;
    let mut presupuesto = false;
    for h in hilos {
        let (destino, ev) = h.join().unwrap();
        igual(&pocos, &destino);
        minimo = minimo.min(hilos_de_inicio(&ev));
        presupuesto |= ajustes(&ev)
            .iter()
            .any(|d| matches!(d.motivo, Motivo::Presupuesto { .. }));
    }
    // SAFETY: como arriba.
    unsafe { std::env::remove_var("COPYZA_PRUEBA_REPARTO") };
    assert!(
        minimo <= 6,
        "con 4 copias a la vez, alguna con menos hilos: {minimo}"
    );
    assert!(presupuesto, "el reparto queda anotado");
}
