// SPDX-License-Identifier: GPL-3.0-or-later

//! Trampas en el destino que pueden hacer que el motor tome el origen por su
//! propia copia (§6 de `docs/diseno/fase1.md`): enlaces simbólicos en el
//! destino que apuntan al origen, enlaces duros y orígenes repetidos. Al
//! mover es donde duele: si el motor cree que el destino ya tiene el fichero
//! y borra el origen, el dato se pierde.
//!
//! Propiedad: tras la operación, el contenido de cada fichero del origen se
//! puede leer en el origen o en el destino (siguiendo enlaces).

#![cfg(unix)]

mod apoyo_integridad;

use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

use apoyo_integridad::*;
use copyza_core::{Motor, Operacion, Resolucion};

/// El contenido `contenido` se puede leer en `o/rel`, en `d/rel` o (por
/// «conservar ambos») en `d/<rel con «(n)»>`.
fn legible(o: &Path, d: &Path, rel: &str, contenido: &[u8]) -> bool {
    let en = |p: &Path| fs::read(p).is_ok_and(|c| c == contenido);
    let rel = Path::new(rel);
    let alternativos = (1..4).map(|n| {
        let nombre = copyza_core::nombre_alternativo(rel.file_name().unwrap_or_default(), n);
        d.join(rel.with_file_name(nombre))
    });
    en(&o.join(rel)) || en(&d.join(rel)) || alternativos.into_iter().any(|p| en(&p))
}

fn ejecutar_en(operacion: Operacion, o: &Path, d: &Path, j: &Path, si_difieren: Resolucion) {
    let mut op = opciones(j);
    op.conflictos.si_difieren = si_difieren;
    if let Ok(t) = Motor::nuevo().iniciar(peticion(operacion, o, d, op)) {
        let (_, r) = ejecutar(t);
        let _ = r;
    }
}

const RESOLUCIONES: [Resolucion; 4] = [
    Resolucion::Saltar,
    Resolucion::Reemplazar,
    Resolucion::ReemplazarSiMasNuevo,
    Resolucion::ConservarAmbos,
];

/// En el destino ya hay `d/o/f.txt` como enlace simbólico a `o/f.txt`.
#[test]
fn fichero_del_destino_es_un_enlace_al_origen() {
    for operacion in [Operacion::Copiar, Operacion::Mover] {
        for res in RESOLUCIONES {
            let t = tempfile::tempdir().expect("tmp");
            let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
            escribir(&o.join("f.txt"), b"unico ejemplar");
            escribir(&o.join("otro.txt"), b"otro");
            fs::create_dir_all(d.join("o")).expect("d/o");
            symlink(o.join("f.txt"), d.join("o/f.txt")).expect("enlace");
            ejecutar_en(operacion, &o, &d, &j, res);
            assert!(
                legible(&o, &d.join("o"), "f.txt", b"unico ejemplar"),
                "{operacion:?} {res:?}: PERDIDO f.txt (el destino era un enlace al origen)"
            );
            assert!(legible(&o, &d.join("o"), "otro.txt", b"otro"));
            assert!(temporales(&d).is_empty());
        }
    }
}

/// En el destino ya hay `d/o/sub` como enlace simbólico a la carpeta
/// `o/sub`: escribir en `d/o/sub/x` es escribir en el origen.
#[test]
#[ignore = "fallo: PÉRDIDA DE DATOS. Si en el destino hay un enlace simbólico donde va una \
            carpeta, el planificador da el error `ya_existe` de la carpeta pero sigue con su \
            contenido a través del enlace. Si el enlace apunta a la carpeta de origen, cada \
            fichero se compara consigo mismo («idéntico»), se salta y, al mover, se BORRA el \
            origen. Reproducción: mkdir -p o/sub d/o; echo aaa > o/sub/a.txt; \
            ln -s $PWD/o/sub d/o/sub; copyza mv o d  → a.txt desaparece"]
fn carpeta_del_destino_es_un_enlace_al_origen() {
    for operacion in [Operacion::Copiar, Operacion::Mover] {
        for res in RESOLUCIONES {
            let t = tempfile::tempdir().expect("tmp");
            let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
            escribir(&o.join("sub/a.txt"), b"aaa");
            escribir(&o.join("sub/b.bin"), &datos(300_000, 3));
            escribir(&o.join("raiz.txt"), b"raiz");
            fs::create_dir_all(d.join("o")).expect("d/o");
            symlink(o.join("sub"), d.join("o/sub")).expect("enlace");
            ejecutar_en(operacion, &o, &d, &j, res);
            let caso = format!("{operacion:?} {res:?}");
            assert!(
                legible(&o, &d.join("o"), "sub/a.txt", b"aaa"),
                "{caso}: PERDIDO sub/a.txt"
            );
            assert!(
                legible(&o, &d.join("o"), "sub/b.bin", &datos(300_000, 3)),
                "{caso}: PERDIDO sub/b.bin"
            );
            assert!(legible(&o, &d.join("o"), "raiz.txt", b"raiz"), "{caso}");
            // Y nada a medias en el origen a través del enlace.
            assert!(temporales(&o).is_empty(), "{caso}: temporales en el origen");
        }
    }
}

/// En el destino ya hay `d/o/sub` como enlace simbólico a una carpeta
/// ajena `x`: nada se puede escribir fuera del destino a través del enlace.
#[test]
#[ignore = "fallo: tras el error `ya_existe` de una carpeta que en el destino es un enlace \
            simbólico, el motor escribe su contenido A TRAVÉS del enlace, fuera del destino \
            (con --si-existe reemplazar, sobrescribe ficheros ajenos). Reproducción: \
            mkdir -p o/sub d/o x; echo nuevo > o/sub/a.txt; echo ajeno > x/a.txt; \
            ln -s $PWD/x d/o/sub; copyza cp --si-existe reemplazar o d  → x/a.txt = nuevo"]
fn carpeta_del_destino_es_un_enlace_a_otra_parte() {
    for operacion in [Operacion::Copiar, Operacion::Mover] {
        for res in RESOLUCIONES {
            let t = tempfile::tempdir().expect("tmp");
            let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
            let x = t.path().join("x");
            escribir(&o.join("sub/a.txt"), b"nuevo");
            escribir(&x.join("a.txt"), b"ajeno");
            fs::create_dir_all(d.join("o")).expect("d/o");
            symlink(&x, d.join("o/sub")).expect("enlace");
            ejecutar_en(operacion, &o, &d, &j, res);
            let caso = format!("{operacion:?} {res:?}");
            let ajena: Vec<_> = fs::read_dir(&x)
                .expect("x")
                .map(|e| e.expect("e").file_name())
                .collect();
            assert_eq!(ajena, ["a.txt"], "{caso}: se escribió en la carpeta ajena");
            assert_eq!(
                fs::read(x.join("a.txt")).expect("x/a.txt"),
                b"ajeno",
                "{caso}: se sobrescribió un fichero ajeno a través del enlace"
            );
            assert!(
                legible(&o, &d.join("o"), "sub/a.txt", b"nuevo"),
                "{caso}: PERDIDO"
            );
        }
    }
}

/// La carpeta de destino entera es un enlace simbólico al origen
/// (`d/o` → `o`): el motor lo tiene que rechazar o no tocar nada.
#[test]
fn raiz_del_destino_es_un_enlace_al_origen() {
    for operacion in [Operacion::Copiar, Operacion::Mover] {
        let t = tempfile::tempdir().expect("tmp");
        let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
        escribir(&o.join("f.txt"), b"unico");
        fs::create_dir_all(&d).expect("d");
        symlink(&o, d.join("o")).expect("enlace");
        ejecutar_en(operacion, &o, &d, &j, Resolucion::Reemplazar);
        assert_eq!(
            fs::read(o.join("f.txt")).ok().as_deref(),
            Some(&b"unico"[..]),
            "{operacion:?}"
        );
    }
}

/// Mover una carpeta a la carpeta que ya la contiene (`mv a/o a`): origen y
/// destino son lo mismo.
#[test]
fn mover_a_su_propia_carpeta() {
    let t = tempfile::tempdir().expect("tmp");
    let (o, j) = (t.path().join("o"), t.path().join("j"));
    escribir(&o.join("f.txt"), b"no me pierdas");
    for operacion in [Operacion::Copiar, Operacion::Mover] {
        ejecutar_en(operacion, &o, t.path(), &j, Resolucion::Reemplazar);
        assert_eq!(
            fs::read(o.join("f.txt")).ok().as_deref(),
            Some(&b"no me pierdas"[..]),
            "{operacion:?}"
        );
    }
}

/// En el destino ya hay un enlace duro al mismo fichero del origen. Al
/// mover, el dato sigue (el destino es el mismo inodo); al copiar, nada se
/// trunca a cero por escribir sobre el propio origen.
#[test]
fn fichero_del_destino_es_un_enlace_duro_al_origen() {
    for operacion in [Operacion::Copiar, Operacion::Mover] {
        for res in RESOLUCIONES {
            let t = tempfile::tempdir().expect("tmp");
            let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
            let contenido = datos(200_000, 9);
            escribir(&o.join("f.bin"), &contenido);
            fs::create_dir_all(d.join("o")).expect("d/o");
            fs::hard_link(o.join("f.bin"), d.join("o/f.bin")).expect("enlace duro");
            ejecutar_en(operacion, &o, &d, &j, res);
            assert!(
                legible(&o, &d.join("o"), "f.bin", &contenido),
                "{operacion:?} {res:?}: PERDIDO f.bin"
            );
            assert!(temporales(&d).is_empty());
        }
    }
}
