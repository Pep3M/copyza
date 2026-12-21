// SPDX-License-Identifier: GPL-3.0-or-later

//! Orden físico de lectura en HDD (`docs/diseno/fase2.md` §3.7 y §5.F), con
//! discos simulados ([`SistemaStd::con_discos`]) y posiciones simuladas
//! ([`SistemaStd::con_posiciones`]):
//!
//! - desde un «HDD» los ficheros se planifican en orden de posición, no en
//!   el del escáner, y la copia es idéntica;
//! - con el origen ordenado el HDD admite 2 ejecutores; sin orden, 1;
//! - `--orden-fisico si` ordena en cualquier disco y `no` en ninguno;
//! - con las posiciones de verdad del disco la copia también es idéntica.

mod comun;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use comun::*;
use copyza_core::pruebas::{BackendConLatencia, BackendStd, SistemaStd, disco_simulado};
use copyza_core::{Accion, ClaseDisco, CuerpoEvento, Evento, Motor, OrdenFisico, Resultado};

/// Posición simulada de «fNNNN»: una permutación de los números que no
/// sigue ni el orden de los nombres ni el de creación (tmpfs lista al revés
/// de como se crea, ext4 por hash…).
fn clave(n: u64) -> u64 {
    (n * 7919) % 10_007
}

fn posicion_simulada(ruta: &Path) -> Option<u64> {
    let n: u64 = ruta
        .file_name()?
        .to_str()?
        .strip_prefix('f')?
        .parse()
        .ok()?;
    Some(clave(n))
}

struct Copia {
    eventos: Vec<Evento>,
    backend: Arc<BackendConLatencia>,
}

/// Copia `origen` (en un disco de clase `clase`) a `destino` (en un NVMe)
/// con `orden`, latencia `latencia` por fichero y un evento `plan` por
/// fichero. Comprueba que termina y que la copia es idéntica.
fn copiar(
    t: &Path,
    origen: &Path,
    disco: &str,
    clase: ClaseDisco,
    orden: OrdenFisico,
    latencia: Duration,
    posiciones: Option<fn(&Path) -> Option<u64>>,
) -> Copia {
    let destino = t.join(format!("destino-{disco}"));
    let nvme = format!("{disco}-destino");
    let mut sistema = SistemaStd::nuevo()
        .con_discos(origen, vec![disco_simulado(disco, clase)])
        .con_discos(&destino, vec![disco_simulado(&nvme, ClaseDisco::Nvme)]);
    if let Some(p) = posiciones {
        sistema = sistema.con_posiciones(p);
    }
    let backend = Arc::new(
        BackendConLatencia::nuevo(Arc::new(BackendStd::nuevo()), latencia)
            .con_disco(origen, disco)
            .con_disco(&destino, &nvme),
    );
    let motor = Motor::con(backend.clone(), Arc::new(sistema));
    let mut op = opciones(&t.join(format!("diarios-{disco}")));
    op.orden_fisico = orden;
    op.eventos_por_fichero = true;
    let (eventos, informe) = ejecutar(
        motor
            .iniciar(peticion(origen, &destino, op))
            .expect("iniciar"),
    );
    let informe = informe.expect("informe");
    assert_eq!(informe.resultado, Resultado::Completada, "{informe:?}");
    let nombre = origen.file_name().expect("nombre");
    assert_eq!(mapa(origen, false), mapa(&destino.join(nombre), false));
    Copia { eventos, backend }
}

/// Números de los ficheros «fNNNN» de una carpeta en el orden de sus
/// eventos `plan`.
fn plan_de(eventos: &[Evento], carpeta: &str) -> Vec<u64> {
    eventos
        .iter()
        .filter_map(|e| match &e.cuerpo {
            CuerpoEvento::Plan {
                ruta,
                accion: Accion::Clonar | Accion::EnNucleo | Accion::Flujo,
                ..
            } => {
                let p = &ruta.0;
                let madre = p.parent()?.file_name()?.to_str()?;
                (madre == carpeta).then_some(())?;
                p.file_name()?.to_str()?.strip_prefix('f')?.parse().ok()
            }
            _ => None,
        })
        .collect()
}

/// Parejas fuera del orden de [`clave`], de 0 a 1 (≈ 0,5 al azar).
fn desorden(numeros: &[u64]) -> f64 {
    let n = numeros.len();
    let mut malas = 0usize;
    for i in 0..n {
        for j in i + 1..n {
            if clave(numeros[i]) > clave(numeros[j]) {
                malas += 1;
            }
        }
    }
    malas as f64 / (n * (n - 1) / 2).max(1) as f64
}

/// Un árbol con `n` ficheros pequeños en `muchos/` y unos pocos de 1 MiB
/// en `grandes/` (cada uno, su lote) y en una carpeta más honda.
fn sembrar(raiz: &Path, n: usize) {
    for i in 0..n {
        escribir(
            &raiz.join(format!("muchos/f{i:04}")),
            &datos(100 + i, i as u64),
        );
    }
    for i in 0..6 {
        escribir(
            &raiz.join(format!("grandes/f{i:04}")),
            &datos(1 << 20, 1000 + i as u64),
        );
    }
    escribir(&raiz.join("grandes/hondo/x/f0001"), b"dentro");
    escribir(&raiz.join("vacio"), b"");
}

#[test]
fn desde_un_hdd_se_planifica_en_orden_fisico_y_con_dos_ejecutores() {
    let t = tempfile::tempdir().expect("tmp");
    let origen = t.path().join("origen");
    sembrar(&origen, 300);
    let latencia = Duration::from_millis(4);

    let ordenada = copiar(
        t.path(),
        &origen,
        "orden-hdd",
        ClaseDisco::Hdd,
        OrdenFisico::Auto,
        latencia,
        Some(posicion_simulada),
    );
    let sin = copiar(
        t.path(),
        &origen,
        "orden-hdd-no",
        ClaseDisco::Hdd,
        OrdenFisico::No,
        latencia,
        Some(posicion_simulada),
    );

    // El escáner da los nombres en el orden de la carpeta, que no sigue las
    // posiciones simuladas (la mitad de las parejas fuera de orden, más o
    // menos). Con orden, la ventana los recoloca. No es del todo exacto porque el
    // planificador vacía la ventana cuando el escáner no le da nada, pero
    // una carpeta de 300 entradas llega casi entera de golpe.
    let con = plan_de(&ordenada.eventos, "muchos");
    let no = plan_de(&sin.eventos, "muchos");
    assert_eq!(con.len(), 300);
    assert_eq!(no.len(), 300);
    let (d_con, d_no) = (desorden(&con), desorden(&no));
    eprintln!("desorden con orden {d_con:.3}, sin orden {d_no:.3}");
    assert!(
        d_con < 0.1,
        "con orden físico hay {d_con:.3} de parejas fuera de orden: {con:?}"
    );
    assert!(d_no > 0.2, "sin orden sale el del escáner: {d_no:.3}");
    let mut nombres = no.clone();
    nombres.sort_unstable();
    nombres.dedup();
    assert_eq!(nombres.len(), 300, "cada fichero, una vez");

    // Origen ordenado: el HDD admite 2 ejecutores; sin orden, 1.
    assert_eq!(
        ordenada.backend.max_a_la_vez("orden-hdd"),
        2,
        "con el origen ordenado el HDD tiene 2 ejecutores"
    );
    assert_eq!(sin.backend.max_a_la_vez("orden-hdd-no"), 1);
}

#[test]
fn si_ordena_en_cualquier_disco_y_auto_solo_en_hdd() {
    let t = tempfile::tempdir().expect("tmp");
    let origen = t.path().join("origen");
    sembrar(&origen, 200);
    let sin_latencia = Duration::ZERO;

    let si = copiar(
        t.path(),
        &origen,
        "orden-ssd-si",
        ClaseDisco::Ssd,
        OrdenFisico::Si,
        sin_latencia,
        Some(posicion_simulada),
    );
    let d = desorden(&plan_de(&si.eventos, "muchos"));
    assert!(d < 0.1, "con `si` en un SSD: {d:.3} fuera de orden");

    // `auto` en un SSD: no pregunta ninguna posición (la función entra en
    // pánico si se la llama).
    fn sin_preguntar(_: &Path) -> Option<u64> {
        panic!("auto en un SSD no pregunta posiciones")
    }
    let auto = copiar(
        t.path(),
        &origen,
        "orden-ssd-auto",
        ClaseDisco::Ssd,
        OrdenFisico::Auto,
        sin_latencia,
        Some(sin_preguntar),
    );
    assert_eq!(plan_de(&auto.eventos, "muchos").len(), 200);
}

/// Sin posiciones (tmpfs, red…) no pasa nada: se copia en el orden del
/// escáner y el HDD se queda con 1 ejecutor.
#[test]
fn sin_posiciones_se_copia_igual() {
    let t = tempfile::tempdir().expect("tmp");
    let origen = t.path().join("origen");
    sembrar(&origen, 150);
    let c = copiar(
        t.path(),
        &origen,
        "orden-sin-posiciones",
        ClaseDisco::Hdd,
        OrdenFisico::Si,
        Duration::from_millis(5),
        None,
    );
    assert_eq!(c.backend.max_a_la_vez("orden-sin-posiciones"), 1);
}

/// Con las posiciones de verdad del disco donde estén los ficheros (en
/// tmpfs no hay: se cubre igual el camino sin posiciones).
#[test]
fn con_posiciones_reales_la_copia_es_identica() {
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(&base).expect("carpeta");
    let t = tempfile::tempdir_in(base).expect("tmp");
    let origen = t.path().join("origen");
    sembrar(&origen, 100);
    let destino = t.path().join("destino");
    let sistema = SistemaStd::nuevo()
        .con_discos(&origen, vec![disco_simulado("orden-real", ClaseDisco::Hdd)])
        .con_posiciones_reales();
    let motor = Motor::con(Arc::new(BackendStd::nuevo()), Arc::new(sistema));
    let op = opciones(&t.path().join("diarios"));
    let (eventos, informe) = ejecutar(
        motor
            .iniciar(peticion(&origen, &destino, op))
            .expect("iniciar"),
    );
    let informe = informe.expect("informe");
    assert_eq!(informe.resultado, Resultado::Completada, "{informe:?}");
    assert_eq!(mapa(&origen, true), mapa(&destino.join("origen"), true));
    sobre_correcto(&eventos);
}
