// SPDX-License-Identifier: GPL-3.0-or-later

//! `SistemaFicheros::renombrar_en_carpeta` del sistema nativo: renombra el
//! temporal sobre un descriptor de su carpeta con la identidad pedida, sin
//! volver a resolver la ruta de la carpeta.
//!
//! En un binario de test propio: la caché de carpetas es por hilo, pero se
//! vacía cuando cualquier hilo del proceso renombra algo que no es un
//! temporal o borra una carpeta, y los tests de `sistema.rs` lo hacen en
//! paralelo. Aquí nadie lo hace, así que cada test sabe qué tiene abierto.

#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

use copyza_io::{ClaseError, IdentidadCarpeta, Reemplazo, SistemaFicheros, SistemaNativo};

fn identidad(s: &SistemaNativo, carpeta: &Path) -> IdentidadCarpeta {
    let e = s.estado(carpeta).expect("estado");
    IdentidadCarpeta {
        volumen: e.volumen,
        id_fichero: e.id_fichero,
    }
}

fn temporal(n: u32) -> String {
    format!(".copyza-prueba-{n}.tmp")
}

/// La carpeta se abre con el primer renombrado; después alguien la aparta y
/// deja en su sitio un enlace a una carpeta ajena. El siguiente renombrado
/// ocurre en la carpeta de verdad (la abierta), nunca en la ajena.
#[test]
fn un_enlace_puesto_despues_de_abrir_la_carpeta_no_se_sigue() {
    let t = tempfile::tempdir().expect("tmp");
    let base = fs::canonicalize(t.path()).expect("canónica");
    let (c, real, ajena) = (base.join("c"), base.join("c-real"), base.join("ajena"));
    fs::create_dir(&c).expect("c");
    fs::create_dir(&ajena).expect("ajena");
    let s = SistemaNativo::nuevo();
    let id = identidad(&s, &c);

    fs::write(c.join(temporal(1)), b"uno").expect("temporal 1");
    let hecho = s
        .renombrar_en_carpeta(&c.join(temporal(1)), &c.join("uno"), id, Reemplazo::No)
        .expect("renombrar 1");
    assert!(hecho, "la carpeta comprobada se renombra por descriptor");
    assert_eq!(fs::read(c.join("uno")).expect("uno"), b"uno");

    // El cambiazo: la carpeta se aparta y su ruta pasa a ser un enlace.
    fs::rename(&c, &real).expect("apartar c");
    symlink(&ajena, &c).expect("enlace");
    fs::write(real.join(temporal(2)), b"dos").expect("temporal 2");
    // Un temporal con el mismo nombre en la ajena, por si se siguiera el
    // enlace: tampoco se toca.
    fs::write(ajena.join(temporal(2)), b"ajeno").expect("temporal ajeno");

    let hecho = s
        .renombrar_en_carpeta(&c.join(temporal(2)), &c.join("dos"), id, Reemplazo::No)
        .expect("renombrar 2");
    assert!(hecho);
    assert_eq!(fs::read(real.join("dos")).expect("dos"), b"dos");
    assert!(!real.join(temporal(2)).exists());
    assert!(!ajena.join("dos").exists(), "se renombró en la ajena");
    assert_eq!(fs::read(ajena.join(temporal(2))).expect("ajeno"), b"ajeno");
}

/// Si la carpeta abierta no tiene la identidad pedida (la ruta lleva a otra
/// carpeta), no se toca nada y se devuelve `false`.
#[test]
fn otra_identidad_no_renombra() {
    let t = tempfile::tempdir().expect("tmp");
    let base = fs::canonicalize(t.path()).expect("canónica");
    let (c, otra) = (base.join("c"), base.join("otra"));
    fs::create_dir(&c).expect("c");
    fs::create_dir(&otra).expect("otra");
    let s = SistemaNativo::nuevo();
    let id_otra = identidad(&s, &otra);
    fs::write(c.join(temporal(1)), b"uno").expect("temporal");
    let hecho = s
        .renombrar_en_carpeta(&c.join(temporal(1)), &c.join("uno"), id_otra, Reemplazo::No)
        .expect("renombrar");
    assert!(!hecho);
    assert!(c.join(temporal(1)).exists());
    assert!(!c.join("uno").exists());
    // Con la buena, sí (la carpeta se vuelve a abrir).
    let id = identidad(&s, &c);
    assert!(
        s.renombrar_en_carpeta(&c.join(temporal(1)), &c.join("uno"), id, Reemplazo::No)
            .expect("renombrar")
    );
    assert_eq!(fs::read(c.join("uno")).expect("uno"), b"uno");
}

/// Sin reemplazo no pisa un nombre que ya existe; con reemplazo, sí.
#[test]
fn sin_reemplazo_no_pisa() {
    let t = tempfile::tempdir().expect("tmp");
    let c = fs::canonicalize(t.path()).expect("canónica");
    let s = SistemaNativo::nuevo();
    let id = identidad(&s, &c);
    fs::write(c.join(temporal(1)), b"nuevo").expect("temporal");
    fs::write(c.join("f"), b"viejo").expect("f");
    let e = s
        .renombrar_en_carpeta(&c.join(temporal(1)), &c.join("f"), id, Reemplazo::No)
        .expect_err("ya existe");
    assert_eq!(e.clase(), ClaseError::YaExiste, "{e}");
    assert_eq!(fs::read(c.join("f")).expect("f"), b"viejo");
    assert!(
        s.renombrar_en_carpeta(&c.join(temporal(1)), &c.join("f"), id, Reemplazo::Si)
            .expect("reemplazar")
    );
    assert_eq!(fs::read(c.join("f")).expect("f"), b"nuevo");
}

/// Solo temporales del motor a su nombre en la misma carpeta: lo demás
/// (que podría mover una carpeta) se deja al renombrado por ruta.
#[test]
fn solo_temporales_en_su_carpeta() {
    let t = tempfile::tempdir().expect("tmp");
    let c = fs::canonicalize(t.path()).expect("canónica");
    fs::create_dir(c.join("sub")).expect("sub");
    let s = SistemaNativo::nuevo();
    let id = identidad(&s, &c);
    fs::write(c.join("normal"), b"x").expect("normal");
    fs::write(c.join(temporal(1)), b"x").expect("temporal");
    assert!(
        !s.renombrar_en_carpeta(&c.join("normal"), &c.join("otro"), id, Reemplazo::No)
            .expect("normal")
    );
    assert!(
        !s.renombrar_en_carpeta(&c.join(temporal(1)), &c.join("sub/f"), id, Reemplazo::No)
            .expect("otra carpeta")
    );
    assert!(c.join("normal").exists() && c.join(temporal(1)).exists());
}
