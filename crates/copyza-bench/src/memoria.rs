// SPDX-License-Identifier: GPL-3.0-or-later

//! Memoria y hilos con varias copias a la vez en un mismo proceso
//! (`docs/diseno/fase6.md` §10): lo que hace la fase «diez» de
//! `crates/copyza-app/medir/medir.py` (diez copias frenadas de 20 ficheros
//! de 4 MiB), pero sin ventana: solo el motor, para medir sus búferes e
//! hilos sin compilar la interfaz.
//!
//! Solo Linux (lee `/proc/self`).

use std::path::Path;
use std::time::Duration;

use copyza_core::{Destino, Motor, Opciones, Operacion, Peticion};

/// Lo medido.
#[derive(Debug, serde::Serialize)]
pub struct Medida {
    pub tareas: usize,
    pub rss_kib: u64,
    pub pss_kib: u64,
    pub hilos: u64,
    pub pico_rss_kib: u64,
    /// Bytes en búferes de copia vivos (`copyza_io::memoria_en_buffers`).
    pub buffers_kib: u64,
}

fn campo(texto: &str, nombre: &str) -> u64 {
    texto
        .lines()
        .find_map(|l| l.strip_prefix(nombre))
        .and_then(|r| r.split_whitespace().next())
        .and_then(|n| n.parse().ok())
        .unwrap_or(0)
}

fn medir_ahora(tareas: usize) -> Medida {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let smaps = std::fs::read_to_string("/proc/self/smaps_rollup").unwrap_or_default();
    Medida {
        tareas,
        rss_kib: campo(&status, "VmRSS:"),
        pss_kib: campo(&smaps, "Pss:"),
        hilos: campo(&status, "Threads:"),
        pico_rss_kib: campo(&status, "VmHWM:"),
        buffers_kib: (copyza_io::memoria_en_buffers() / 1024) as u64,
    }
}

/// Las 20 regiones con más memoria residente (a stderr), para ver de
/// dónde sale.
fn mapas() {
    let smaps = std::fs::read_to_string("/proc/self/smaps").unwrap_or_default();
    let mut regiones: Vec<(u64, String)> = Vec::new();
    let mut actual = String::new();
    for l in smaps.lines() {
        if l.split_whitespace().next().is_some_and(|c| {
            c.contains('-') && c.chars().all(|x| x.is_ascii_hexdigit() || x == '-')
        }) {
            actual = l.to_owned();
        } else if let Some(r) = l.strip_prefix("Rss:") {
            let kib = r
                .split_whitespace()
                .next()
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
            regiones.push((kib, actual.clone()));
        }
    }
    regiones.sort_by_key(|r| std::cmp::Reverse(r.0));
    let mut histograma: std::collections::BTreeMap<u64, u32> = Default::default();
    for (kib, _) in &regiones {
        *histograma.entry(*kib / 1024).or_default() += 1;
    }
    for (kib, r) in regiones.iter().take(20) {
        eprintln!("{kib:>8} KiB  {r}");
    }
    eprintln!("regiones por MiB residentes: {histograma:?}");
}

/// Crea (si no está) el origen de la fase «diez»: 20 ficheros de 4 MiB.
fn origen(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
    for i in 0..20 {
        let p = dir.join(format!("f{i:04}"));
        if p.metadata().is_ok_and(|m| m.len() == 4 << 20) {
            continue;
        }
        let datos: Vec<u8> = (0..(4usize << 20))
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x as u8
            })
            .collect();
        std::fs::write(p, datos)?;
    }
    Ok(())
}

/// Lanza `tareas` copias de `trabajo/origen` a `trabajo/destino-N`, cada una
/// a `limite` bytes/s, espera `espera` y mide. Cancela las copias y borra
/// los destinos.
pub fn ejecutar(
    trabajo: &Path,
    tareas: usize,
    limite: u64,
    espera: Duration,
    como_ventana: bool,
) -> Result<Medida, String> {
    if como_ventana {
        // Lo que hace la ventana al abrirse (umbral de mmap de glibc).
        copyza_io::preparar_proceso_largo();
    }
    let origen_dir = trabajo.join("origen");
    origen(&origen_dir).map_err(|e| format!("origen: {e}"))?;
    let diarios = trabajo.join("diarios");
    let mut en_marcha = Vec::new();
    for i in 0..tareas {
        let destino = trabajo.join(format!("destino-{i}"));
        std::fs::create_dir_all(&destino).map_err(|e| e.to_string())?;
        let peticion = Peticion {
            operacion: Operacion::Copiar,
            origenes: vec![origen_dir.clone()],
            destino: Destino::Carpeta(destino.clone()),
            opciones: Opciones {
                limite_bytes_s: Some(limite),
                carpeta_diarios: Some(diarios.clone()),
                ..Opciones::default()
            },
        };
        let tarea = Motor::nuevo()
            .iniciar(peticion)
            .map_err(|e| e.to_string())?;
        en_marcha.push((tarea, destino));
    }
    // Los eventos se vacían en un hilo por tarea (como el puente de la
    // ventana).
    let mut lectores = Vec::new();
    let mut mandos = Vec::new();
    for (tarea, destino) in en_marcha {
        mandos.push(tarea.mando());
        lectores.push(std::thread::spawn(move || {
            for _ in tarea.eventos().iter() {}
            let _ = tarea.esperar();
            let _ = std::fs::remove_dir_all(destino);
        }));
    }
    std::thread::sleep(espera);
    let m = medir_ahora(tareas);
    if std::env::var_os("COPYZA_BENCH_MAPAS").is_some() {
        mapas();
    }
    for mando in mandos {
        let _ = mando.cancelar();
    }
    for l in lectores {
        let _ = l.join();
    }
    let _ = std::fs::remove_dir_all(&diarios);
    Ok(m)
}
