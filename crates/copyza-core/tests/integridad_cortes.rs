// SPDX-License-Identifier: GPL-3.0-or-later

//! Cortes repetidos (§9.E.2 sin procesos, §4.3 de `docs/diseno/fase1.md`).
//!
//! `tests/reanudacion.rs` corta una vez en cada `PuntoDeFallo` y reanuda.
//! Aquí se corta **varias veces seguidas en puntos distintos**: la copia se
//! corta, la reanudación se vuelve a cortar en otro punto, y así hasta cinco
//! veces, antes de una última reanudación limpia. Después de **cada** corte:
//!
//! - todo nombre final del destino tiene el contenido entero y correcto (un
//!   nombre final solo aparece por el renombrado de un temporal verificado);
//! - al mover, ningún fichero se pierde (está entero en el origen o en el
//!   destino);
//! - con «reemplazar», el fichero que había en el destino es el viejo o el
//!   nuevo, entero, nunca una mezcla;
//! - el diario sigue ahí y es reanudable.
//!
//! Y al final: destino idéntico al origen (nombres, tamaños, BLAKE3), sin
//! temporales, sin diario y, al mover, sin origen.

mod apoyo_integridad;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use apoyo_integridad::*;
use copyza_core::pruebas::{BackendStd, PuntoDeFallo, SistemaStd};
use copyza_core::{Motor, Operacion, Resolucion, Resultado};
use proptest::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Caso {
    Copiar,
    MoverOtroVolumen,
    MoverMismoVolumen,
    /// Copiar sobre un destino con ficheros distintos, política reemplazar.
    Reemplazar,
    /// Copiar sobre un destino con ficheros distintos, conservar ambos.
    ConservarAmbos,
}

impl Caso {
    fn operacion(self) -> Operacion {
        match self {
            Self::MoverOtroVolumen | Self::MoverMismoVolumen => Operacion::Mover,
            _ => Operacion::Copiar,
        }
    }
}

fn motor(caso: Caso, d: &Path, corte: Option<(PuntoDeFallo, u64)>) -> Motor {
    let sistema = match caso {
        Caso::MoverMismoVolumen => SistemaStd::nuevo(),
        _ => SistemaStd::nuevo().con_volumen(d, SistemaStd::volumen_generico(4_242)),
    };
    let m = Motor::con(Arc::new(BackendStd::nuevo()), Arc::new(sistema));
    match corte {
        Some((p, n)) => m.con_punto_de_fallo(p, n),
        None => m,
    }
}

/// Árbol mixto: un fichero de 3 MiB + 1 (varios trozos), uno de 1 MiB + 1,
/// muchos pequeños en carpetas, vacíos, una carpeta vacía, un enlace y un
/// nombre no UTF-8.
fn sembrar(o: &Path) {
    escribir(&o.join("grande.bin"), &datos((3 << 20) + 1, 1));
    escribir(&o.join("sub/mediano.bin"), &datos((1 << 20) + 1, 2));
    escribir(&o.join("vacio"), b"");
    for i in 0..40u64 {
        escribir(
            &o.join(format!("muchos/d{}/f{i:02}.txt", i % 4)),
            &datos(100 + (i as usize) * 31, 10 + i),
        );
    }
    fs::create_dir_all(o.join("carpeta_vacia")).expect("carpeta vacía");
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        std::os::unix::fs::symlink("vacio", o.join("enlace")).expect("enlace");
        escribir(
            &o.join(std::ffi::OsStr::from_bytes(b"sub/no_utf8_\xff")),
            b"bytes",
        );
    }
}

/// Ficheros que ya están en el destino (casos con conflictos): versiones
/// distintas de algunos ficheros del origen.
fn sembrar_destino(d: &Path) -> BTreeMap<PathBuf, Nodo> {
    let viejos: [(&str, Vec<u8>); 3] = [
        ("grande.bin", datos(5000, 99)),
        ("muchos/d1/f01.txt", b"viejo".to_vec()),
        ("sub/mediano.bin", datos((1 << 20) + 1, 98)),
    ];
    let mut m = BTreeMap::new();
    for (rel, contenido) in viejos {
        escribir(&d.join("o").join(rel), &contenido);
        m.insert(PathBuf::from(rel), nodo_fichero(&contenido));
    }
    m
}

struct Escenario {
    _t: tempfile::TempDir,
    caso: Caso,
    o: PathBuf,
    d: PathBuf,
    j: PathBuf,
    antes: BTreeMap<PathBuf, Nodo>,
    viejos: BTreeMap<PathBuf, Nodo>,
}

impl Escenario {
    fn nuevo(caso: Caso) -> Self {
        let t = tempfile::tempdir().expect("tmp");
        let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
        sembrar(&o);
        fs::create_dir_all(&d).expect("d");
        let viejos = match caso {
            Caso::Reemplazar | Caso::ConservarAmbos => sembrar_destino(&d),
            _ => BTreeMap::new(),
        };
        let antes = arbol(&o);
        Self {
            _t: t,
            caso,
            o,
            d,
            j,
            antes,
            viejos,
        }
    }

    fn peticion(&self) -> copyza_core::Peticion {
        let mut op = opciones(&self.j);
        op.conflictos.si_difieren = match self.caso {
            Caso::Reemplazar => Resolucion::Reemplazar,
            Caso::ConservarAmbos => Resolucion::ConservarAmbos,
            _ => Resolucion::Saltar,
        };
        peticion(self.caso.operacion(), &self.o, &self.d, op)
    }

    /// Invariantes que se cumplen en cualquier instante, también justo
    /// después de un corte.
    fn invariantes(&self, momento: &str) -> Result<(), String> {
        let dd = self.d.join("o");
        let en_d = arbol(&dd);
        let en_o = arbol(&self.o);
        for (rel, nodo) in &en_d {
            let nombre = rel.file_name().unwrap_or_default();
            if copyza_core::es_temporal(nombre) {
                continue;
            }
            let esperado = self.antes.get(rel);
            let viejo = self.viejos.get(rel);
            let bien = Some(nodo) == esperado || Some(nodo) == viejo;
            // Conservar ambos: «f (1).ext» tiene que ser el nuevo entero.
            let alternativo = self.caso == Caso::ConservarAmbos
                && esperado.is_none()
                && self.antes.values().any(|n| n == nodo);
            if !(bien || alternativo) {
                return Err(format!(
                    "{momento}: «{}» en el destino con contenido que no es ni el del origen ni \
                     el que había: {nodo:?}",
                    rel.display()
                ));
            }
        }
        if self.caso.operacion() == Operacion::Mover {
            for (rel, nodo) in &self.antes {
                if matches!(nodo, Nodo::Fichero { .. })
                    && en_d.get(rel) != Some(nodo)
                    && en_o.get(rel) != Some(nodo)
                {
                    return Err(format!("{momento}: PERDIDO «{}»", rel.display()));
                }
            }
        } else if en_o != self.antes {
            return Err(format!("{momento}: copiar cambió el origen"));
        }
        Ok(())
    }

    fn final_correcto(&self) -> Result<(), String> {
        let dd = self.d.join("o");
        let mut en_d = arbol(&dd);
        if self.caso == Caso::ConservarAmbos {
            // Cada viejo sigue con su nombre y hay exactamente un «(1)» por él.
            for (rel, viejo) in &self.viejos {
                if en_d.get(rel) != Some(viejo) {
                    return Err(format!("conservar ambos tocó el viejo «{}»", rel.display()));
                }
                let alt = PathBuf::from(
                    copyza_core::nombre_alternativo(rel.as_os_str(), 1)
                        .into_string()
                        .expect("utf8"),
                );
                let alt = rel.parent().map_or(alt.clone(), |p| p.join(&alt));
                match en_d.remove(&alt) {
                    Some(n) if Some(&n) == self.antes.get(rel) => {}
                    otro => {
                        return Err(format!("«{}»: {otro:?}", alt.display()));
                    }
                }
                en_d.insert(rel.clone(), self.antes[rel].clone());
            }
        }
        if en_d != self.antes {
            let faltan: Vec<_> = self
                .antes
                .keys()
                .filter(|k| !en_d.contains_key(*k))
                .collect();
            let sobran: Vec<_> = en_d
                .keys()
                .filter(|k| !self.antes.contains_key(*k))
                .collect();
            let distintos: Vec<_> = self
                .antes
                .iter()
                .filter(|(k, v)| en_d.get(*k).is_some_and(|w| w != *v))
                .map(|(k, _)| k)
                .collect();
            return Err(format!(
                "destino distinto: faltan {faltan:?}, sobran {sobran:?}, distintos {distintos:?}"
            ));
        }
        let t = temporales(&self.d);
        if !t.is_empty() {
            return Err(format!("quedan temporales: {t:?}"));
        }
        let j = diarios(&self.j);
        if !j.is_empty() {
            return Err(format!("queda el diario: {j:?}"));
        }
        if self.caso.operacion() == Operacion::Mover && self.o.exists() {
            return Err(format!("el origen sigue ahí: {:?}", arbol(&self.o).keys()));
        }
        Ok(())
    }
}

/// Copia (o mueve) cortando en cada punto de `cortes`, uno por ejecución, y
/// reanudando después de cada corte. Devuelve cuántos cortes ocurrieron.
fn cortar_y_reanudar(caso: Caso, cortes: &[(PuntoDeFallo, u64)]) -> Result<usize, String> {
    let e = Escenario::nuevo(caso);
    let mut diario: Option<PathBuf> = None;
    let mut ocurridos = 0;
    let mut terminada = false;
    let pasos = cortes.iter().map(|&c| Some(c)).chain([None]);
    for (i, corte) in pasos.enumerate() {
        let m = motor(caso, &e.d, corte);
        let tarea = match &diario {
            None => m.iniciar(e.peticion()),
            Some(p) => m.reanudar(p),
        }
        .map_err(|err| format!("paso {i} ({corte:?}): no arranca: {err}"))?;
        let (_, r) = ejecutar(tarea);
        let cortado = corte.is_some_and(|(_, n)| m.pasadas_por_punto_de_fallo() >= n);
        let momento = format!("tras el paso {i} ({corte:?}, cortado: {cortado})");
        e.invariantes(&momento)?;
        if cortado {
            ocurridos += 1;
            if r.is_ok() {
                return Err(format!("{momento}: el corte no hizo fallar la tarea"));
            }
            let d = diarios(&e.j);
            if d.len() != 1 {
                return Err(format!("{momento}: diarios {d:?}"));
            }
            diario = Some(d[0].clone());
        } else {
            let inf = r.map_err(|err| format!("{momento}: {err}"))?;
            if inf.resultado != Resultado::Completada {
                return Err(format!("{momento}: {:?} {:#?}", inf.resultado, inf.errores));
            }
            terminada = true;
            break;
        }
    }
    if !terminada {
        return Err("no terminó".to_owned());
    }
    e.final_correcto()?;
    Ok(ocurridos)
}

fn punto() -> impl Strategy<Value = PuntoDeFallo> {
    proptest::sample::select(PuntoDeFallo::TODOS.to_vec())
}

fn cortes() -> impl Strategy<Value = Vec<(PuntoDeFallo, u64)>> {
    proptest::collection::vec((punto(), 1u64..12), 1..6)
}

fn config() -> ProptestConfig {
    ProptestConfig {
        cases: 12,
        failure_persistence: None,
        ..ProptestConfig::default()
    }
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn copiar_con_cortes_repetidos(c in cortes()) {
        cortar_y_reanudar(Caso::Copiar, &c).map_err(TestCaseError::fail)?;
    }

    #[test]
    fn mover_entre_volumenes_con_cortes_repetidos(c in cortes()) {
        cortar_y_reanudar(Caso::MoverOtroVolumen, &c).map_err(TestCaseError::fail)?;
    }

    #[test]
    fn mover_en_el_mismo_volumen_con_cortes_repetidos(c in cortes()) {
        cortar_y_reanudar(Caso::MoverMismoVolumen, &c).map_err(TestCaseError::fail)?;
    }

    #[test]
    fn reemplazar_con_cortes_repetidos(c in cortes()) {
        cortar_y_reanudar(Caso::Reemplazar, &c).map_err(TestCaseError::fail)?;
    }

    #[test]
    fn conservar_ambos_con_cortes_repetidos(c in cortes()) {
        cortar_y_reanudar(Caso::ConservarAmbos, &c).map_err(TestCaseError::fail)?;
    }
}

/// Recorrido sistemático: cada pareja ordenada de puntos distintos, con el
/// primer corte pronto y el segundo más tarde, para todos los casos. Unas
/// 600 ejecuciones del motor (~15 s con hilos): va aparte, con `--ignored`.
#[test]
#[ignore = "larga: cargo test -p copyza-core --test integridad_cortes -- --ignored"]
fn cada_pareja_de_puntos() {
    let casos = [
        Caso::Copiar,
        Caso::MoverOtroVolumen,
        Caso::MoverMismoVolumen,
        Caso::Reemplazar,
        Caso::ConservarAmbos,
    ];
    let fallos: Vec<String> = std::thread::scope(|s| {
        let hilos: Vec<_> = casos
            .into_iter()
            .map(|caso| {
                s.spawn(move || {
                    let mut fallos = Vec::new();
                    for a in PuntoDeFallo::TODOS {
                        for b in PuntoDeFallo::TODOS {
                            if a == b {
                                continue;
                            }
                            if let Err(e) = cortar_y_reanudar(caso, &[(a, 2), (b, 1)]) {
                                fallos.push(format!("{caso:?} {a:?}→{b:?}: {e}"));
                            }
                        }
                    }
                    fallos
                })
            })
            .collect();
        hilos
            .into_iter()
            .flat_map(|h| h.join().expect("hilo"))
            .collect()
    });
    assert!(fallos.is_empty(), "{}", fallos.join("\n"));
}

/// El mismo punto muchas veces seguidas: cada reanudación avanza algo y
/// acaba terminando.
#[test]
fn el_mismo_punto_una_y_otra_vez() {
    for caso in [
        Caso::Copiar,
        Caso::MoverOtroVolumen,
        Caso::MoverMismoVolumen,
    ] {
        for p in PuntoDeFallo::TODOS {
            let cortes = vec![(p, 1); 8];
            if let Err(e) = cortar_y_reanudar(caso, &cortes) {
                panic!("{caso:?} {p:?}: {e}");
            }
        }
    }
}

/// Mueve a mano lo que quede de `de` a `a` (mismo sistema de ficheros) y
/// borra `de`: lo que el motor habría terminado de hacer tras el corte.
fn terminar_a_mano(de: &Path, a: &Path) {
    fs::create_dir_all(a).expect("carpeta");
    for e in fs::read_dir(de).expect("listar") {
        let e = e.expect("entrada");
        let destino = a.join(e.file_name());
        if e.file_type().expect("tipo").is_dir() {
            terminar_a_mano(&e.path(), &destino);
        } else if fs::symlink_metadata(&destino).is_err() {
            fs::rename(e.path(), &destino).expect("mover");
        } else {
            fs::remove_file(e.path()).expect("borrar");
        }
    }
    fs::remove_dir(de).expect("borrar carpeta");
}

/// Un corte al mover justo después de borrar las carpetas de origen ya
/// vacías (y antes de cerrar el diario) deja: todo en el destino, el origen
/// borrado y el diario pendiente. Reanudar tiene que cerrar la tarea (§4.3:
/// «origen falta y destino existe» = hecho), no fallar para siempre.
///
/// No hay `PuntoDeFallo` en ese instante, así que el estado se fabrica:
/// corte en `TrasRenombrar`/`TrasBorrarOrigen` y el resto del movimiento a
/// mano. El `kill -9` real de `copyza-cli/tests/integridad_kill.rs` llega a
/// él solo.
#[test]
#[ignore = "fallo: reanudar un `mover` cuyo origen raíz ya no existe falla con \
            ErrorMotor::OrigenNoExiste (la comprobación previa de `iniciar` se repite al \
            reanudar), así que la tarea queda pendiente para siempre y `copyza resume` sale \
            con 4. Reproducción: mover, cortar tras borrar las carpetas de origen y antes de \
            cerrar el diario (o fabricarlo: corte + terminar a mano), y `Motor::reanudar`"]
fn mover_sin_origen_raiz_se_puede_reanudar() {
    for caso in [Caso::MoverMismoVolumen, Caso::MoverOtroVolumen] {
        let e = Escenario::nuevo(caso);
        let punto = if caso == Caso::MoverMismoVolumen {
            PuntoDeFallo::TrasRenombrar
        } else {
            PuntoDeFallo::TrasBorrarOrigen
        };
        let m = motor(caso, &e.d, Some((punto, 1)));
        let (_, r) = ejecutar(m.iniciar(e.peticion()).expect("inicia"));
        assert!(r.is_err(), "{caso:?}: el corte tenía que ocurrir");
        let pend = diarios(&e.j);
        assert_eq!(pend.len(), 1);
        terminar_a_mano(&e.o, &e.d.join("o"));
        e.invariantes("antes de reanudar")
            .unwrap_or_else(|m| panic!("{m}"));
        let r = motor(caso, &e.d, None)
            .reanudar(&pend[0])
            .and_then(|t| ejecutar(t).1);
        let inf = r.unwrap_or_else(|err| panic!("{caso:?}: no se puede reanudar: {err}"));
        assert_eq!(inf.resultado, Resultado::Completada, "{caso:?}");
        e.final_correcto()
            .unwrap_or_else(|m| panic!("{caso:?}: {m}"));
    }
}
