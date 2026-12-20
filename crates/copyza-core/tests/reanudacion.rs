// SPDX-License-Identifier: GPL-3.0-or-later

//! Reanudación sin procesos (§9.C): la copia se corta en cada `PuntoDeFallo`
//! con un pánico controlado y `Motor::reanudar` tiene que dejar el destino
//! idéntico al origen, sin temporales ni duplicados y, al mover, sin perder
//! nada (cada fichero está en el origen o en el destino, entero).

mod comun;

use std::fs;
use std::path::Path;
use std::sync::Arc;

use comun::*;
use copyza_core::pruebas::{BackendStd, PuntoDeFallo, SistemaStd};
use copyza_core::{Motor, Operacion, Resolucion, Resultado};

#[derive(Debug, Clone, Copy)]
enum Caso {
    Copiar,
    MoverMismoVolumen,
    MoverOtroVolumen,
}

fn sistema(caso: Caso, d: &Path) -> SistemaStd {
    match caso {
        Caso::MoverOtroVolumen | Caso::Copiar => {
            SistemaStd::nuevo().con_volumen(d, SistemaStd::volumen_generico(4_242))
        }
        Caso::MoverMismoVolumen => SistemaStd::nuevo(),
    }
}

fn motor(caso: Caso, d: &Path, fallo: Option<(PuntoDeFallo, u64)>) -> Motor {
    let m = Motor::con(Arc::new(BackendStd::nuevo()), Arc::new(sistema(caso, d)));
    match fallo {
        Some((p, n)) => m.con_punto_de_fallo(p, n),
        None => m,
    }
}

/// Cada fichero del árbol original está entero en el origen o en el destino.
fn nada_perdido(antes: &std::collections::BTreeMap<std::path::PathBuf, Nodo>, o: &Path, d: &Path) {
    for (rel, nodo) in antes {
        if let Nodo::Fichero(contenido, _) = nodo {
            let en = |raiz: &Path| fs::read(raiz.join(rel)).is_ok_and(|c| &c == contenido);
            assert!(en(o) || en(d), "perdido: {}", rel.display());
        }
    }
}

fn probar(caso: Caso, punto: PuntoDeFallo, n: u64) {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
    arbol(&o);
    fs::create_dir_all(&d).expect("d");
    let antes = mapa(&o, false);
    let mut p = peticion(&o, &d, opciones(&j));
    p.opciones.hilos = 2;
    if !matches!(caso, Caso::Copiar) {
        p.operacion = Operacion::Mover;
    }
    let m = motor(caso, &d, Some((punto, n)));
    let (_, r) = ejecutar(m.iniciar(p).expect("inicia"));
    let cortado = m.pasadas_por_punto_de_fallo() >= n;
    assert_eq!(r.is_err(), cortado, "{caso:?} {punto:?}: {r:?}");
    nada_perdido(&antes, &o, &d.join("o"));
    let pend = diarios(&j);
    if cortado {
        assert_eq!(pend.len(), 1, "{caso:?} {punto:?}: el diario se queda");
        let (_, r) = ejecutar(motor(caso, &d, None).reanudar(&pend[0]).expect("reanuda"));
        let inf = r.expect("informe");
        assert_eq!(
            inf.resultado,
            Resultado::Completada,
            "{caso:?} {punto:?}: {:?}",
            inf.errores
        );
    }
    assert_eq!(antes, mapa(&d.join("o"), false), "{caso:?} {punto:?}");
    assert!(temporales(&d).is_empty(), "{caso:?} {punto:?}");
    assert!(diarios(&j).is_empty(), "{caso:?} {punto:?}");
    if !matches!(caso, Caso::Copiar) {
        assert!(!o.exists(), "{caso:?} {punto:?}: el origen sigue ahí");
    }
}

#[test]
fn copiar_cortando_en_cada_punto() {
    for p in PuntoDeFallo::TODOS {
        for n in [1, 5] {
            probar(Caso::Copiar, p, n);
        }
    }
}

#[test]
fn mover_entre_volumenes_cortando_en_cada_punto() {
    for p in PuntoDeFallo::TODOS {
        for n in [1, 5] {
            probar(Caso::MoverOtroVolumen, p, n);
        }
    }
}

#[test]
fn mover_en_el_mismo_volumen_cortando_en_cada_punto() {
    for p in PuntoDeFallo::TODOS {
        probar(Caso::MoverMismoVolumen, p, 3);
    }
}

#[test]
fn conservar_ambos_no_duplica_al_reanudar() {
    for punto in [
        PuntoDeFallo::TrasRenombrar,
        PuntoDeFallo::AntesDeConfirmarDiario,
        PuntoDeFallo::AntesDeRenombrar,
    ] {
        let t = tempfile::tempdir().expect("tmp");
        let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
        escribir(&o.join("foto.jpg"), b"nueva");
        escribir(&d.join("o/foto.jpg"), b"la de antes");
        let mut p = peticion(&o, &d, opciones(&j));
        p.opciones.conflictos.si_difieren = Resolucion::ConservarAmbos;
        let m = motor(Caso::Copiar, &d, Some((punto, 1)));
        let (_, r) = ejecutar(m.iniciar(p).expect("inicia"));
        assert!(r.is_err(), "{punto:?}");
        let pend = diarios(&j);
        let (_, r) = ejecutar(
            motor(Caso::Copiar, &d, None)
                .reanudar(&pend[0])
                .expect("reanuda"),
        );
        assert_eq!(r.expect("informe").resultado, Resultado::Completada);
        let mut nombres: Vec<_> = fs::read_dir(d.join("o"))
            .expect("listar")
            .map(|e| e.expect("e").file_name())
            .collect();
        nombres.sort();
        assert_eq!(nombres, ["foto (1).jpg", "foto.jpg"], "{punto:?}");
        assert_eq!(fs::read(d.join("o/foto (1).jpg")).expect("leer"), b"nueva");
        assert_eq!(
            fs::read(d.join("o/foto.jpg")).expect("leer"),
            b"la de antes"
        );
    }
}
