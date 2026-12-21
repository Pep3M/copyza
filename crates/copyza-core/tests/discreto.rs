// SPDX-License-Identifier: GPL-3.0-or-later

//! Modo discreto y límite de velocidad (§3.8 de `docs/diseno/fase2.md`).
//!
//! Todas las copias de este binario van con `discreto: true`: el test de
//! prioridades mira todos los hilos `copyza-*` del proceso, y los de otro
//! test que corriera a la vez sin modo discreto lo confundirían.

mod comun;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use comun::*;
use copyza_core::{EstrategiaPedida, Opciones, Resultado};

const MIB: u64 = 1024 * 1024;

fn opciones_discretas(j: &std::path::Path, limite: u64) -> Opciones {
    let mut op = opciones(j);
    op.discreto = true;
    op.limite_bytes_s = Some(limite);
    op.estrategia = EstrategiaPedida::Flujo;
    op
}

/// Copia `n` ficheros de `tamano` bytes con el límite dado y devuelve lo que
/// tardó. Mientras copia, llama a `mientras` en otro hilo hasta que termine.
fn copiar_limitado(
    n: usize,
    tamano: usize,
    limite: u64,
    mientras: impl FnMut() + Send + 'static,
) -> Duration {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
    for i in 0..n {
        escribir(
            &o.join(format!("f{i}")),
            &datos(tamano, u64::try_from(i).expect("i")),
        );
    }
    let antes = mapa(&o, false);
    let (motor, _) = motor_std();
    let fin = Arc::new(AtomicBool::new(false));
    let f = Arc::clone(&fin);
    let mut mientras = mientras;
    let observador = std::thread::spawn(move || {
        while !f.load(Ordering::Acquire) {
            mientras();
            std::thread::sleep(Duration::from_millis(40));
        }
    });
    let inicio = Instant::now();
    let (_, r) = ejecutar(
        motor
            .iniciar(peticion(&o, &d, opciones_discretas(&j, limite)))
            .expect("inicia"),
    );
    let tardo = inicio.elapsed();
    fin.store(true, Ordering::Release);
    observador.join().expect("observador");
    let inf = r.expect("informe");
    assert_eq!(inf.resultado, Resultado::Completada, "{:?}", inf.errores);
    assert_eq!(antes, mapa(&d.join("o"), false));
    tardo
}

/// 8 MiB a 4 MiB/s tardan unos 2 s, repartidos en varios ejecutores.
#[test]
fn el_limite_de_bytes_por_segundo_se_respeta() {
    let tardo = copiar_limitado(4, 2 * MIB as usize, 4 * MIB, || {});
    assert!(tardo >= Duration::from_millis(1600), "{tardo:?}");
    // Holgura amplia para runners lentos: lo que importa es que no se
    // pase del límite.
    assert!(tardo < Duration::from_secs(20), "{tardo:?}");
}

/// Mientras copia, todos los hilos `copyza-*` tienen la prioridad de E/S en
/// `idle` y `nice 19` (leído con `ioprio_get` y `/proc/self/task/*/stat`).
#[cfg(target_os = "linux")]
#[test]
fn linux_los_hilos_del_motor_quedan_con_prioridad_baja() {
    // tid → (nombre, veces visto, baja en la última vez).
    type Visto = HashMap<u32, (String, u32, bool)>;
    let vistos: Arc<Mutex<Visto>> = Arc::default();
    let v = Arc::clone(&vistos);
    copiar_limitado(3, 2 * MIB as usize, 3 * MIB, move || {
        let Ok(tareas) = std::fs::read_dir("/proc/self/task") else {
            return;
        };
        for t in tareas.flatten() {
            let Some(tid) = t.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else {
                continue;
            };
            let Ok(nombre) = std::fs::read_to_string(t.path().join("comm")) else {
                continue;
            };
            let nombre = nombre.trim().to_owned();
            if !nombre.starts_with("copyza-") {
                continue;
            }
            let Some(p) = copyza_io::prioridad_hilo(tid) else {
                continue;
            };
            let mut v = v.lock().expect("mutex");
            let e = v.entry(tid).or_insert((nombre, 0, false));
            e.1 += 1;
            e.2 = p.es && p.cpu;
        }
    });
    let vistos = vistos.lock().expect("mutex");
    // Un hilo recién lanzado puede verse un instante antes de bajar su
    // prioridad: cuenta lo visto a partir de la segunda vez.
    let maduros: Vec<_> = vistos.values().filter(|(_, n, _)| *n >= 2).collect();
    assert!(
        maduros
            .iter()
            .any(|(nombre, _, _)| nombre.starts_with("copyza-ejecuto")),
        "{vistos:?}"
    );
    assert!(maduros.iter().all(|(_, _, baja)| *baja), "{vistos:?}");
}
