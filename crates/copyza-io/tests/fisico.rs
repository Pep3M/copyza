// SPDX-License-Identifier: GPL-3.0-or-later

//! Posición física de los datos (orden de lectura en HDD, fase2 §3.7).

#![allow(clippy::unwrap_used)] // Ayudantes de test fuera de `#[test]`.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use copyza_io::{SistemaFicheros, SistemaNativo, posicion_fisica};

/// Carpeta en el disco de `target` (no en `/tmp`, que puede ser tmpfs).
fn carpeta_en_disco(nombre: &str) -> tempfile::TempDir {
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    fs::create_dir_all(&base).unwrap();
    tempfile::Builder::new()
        .prefix(nombre)
        .tempdir_in(base)
        .unwrap()
}

/// Escribe un fichero de `tam` bytes poco comprimibles y lo lleva al disco
/// (sin `fsync` un fichero recién escrito aún no tiene sitio en el disco).
fn escribir(ruta: &Path, tam: usize, semilla: u64) {
    let mut x = semilla.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let datos: Vec<u8> = (0..tam)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x.to_le_bytes()[0]
        })
        .collect();
    let mut f = File::create(ruta).unwrap();
    f.write_all(&datos).unwrap();
    f.sync_all().unwrap();
}

/// Sistemas de ficheros de disco de la CI y de este portátil (ext4, Btrfs,
/// APFS, NTFS): cada fichero con datos tiene posición y no hay dos iguales.
///
/// No se exige que crezcan con el orden de escritura: en este Btrfs (SSD,
/// con otros procesos escribiendo) ficheros escritos uno tras otro con
/// `fsync` caen en huecos libres repartidos (medido: 12 ficheros de 256 KiB,
/// solo 7 de 11 parejas crecen). Por eso mismo hace falta ordenar.
#[test]
fn cada_fichero_con_datos_tiene_su_posicion() {
    if cfg!(not(any(target_os = "linux", target_os = "macos", windows))) {
        return;
    }
    let dir = carpeta_en_disco("fisico-");
    let mut posiciones = Vec::new();
    for i in 0..12 {
        let ruta = dir.path().join(format!("f{i:02}"));
        escribir(&ruta, 256 << 10, i);
        let p = posicion_fisica(&File::open(&ruta).unwrap());
        let s = SistemaNativo::nuevo().posicion_fisica(&ruta);
        assert_eq!(p, s, "la función y el sistema nativo coinciden");
        posiciones.push(p);
    }
    eprintln!("posiciones: {posiciones:?}");
    assert!(
        posiciones.iter().all(Option::is_some),
        "un fichero con datos en un disco tiene posición: {posiciones:?}"
    );
    let mut distintas = posiciones.clone();
    distintas.sort_unstable();
    distintas.dedup();
    assert_eq!(
        distintas.len(),
        posiciones.len(),
        "dos ficheros no empiezan en el mismo sitio: {posiciones:?}"
    );
}

#[test]
fn fichero_vacio_o_inexistente_no_tiene_posicion() {
    let dir = carpeta_en_disco("fisico-vacio-");
    let vacio = dir.path().join("vacio");
    File::create(&vacio).unwrap().sync_all().unwrap();
    assert_eq!(posicion_fisica(&File::open(&vacio).unwrap()), None);
    let s = SistemaNativo::nuevo();
    assert_eq!(s.posicion_fisica(&vacio), None);
    assert_eq!(s.posicion_fisica(&dir.path().join("no-existe")), None);
}

/// En tmpfs no hay disco: `None`, sin error.
#[cfg(target_os = "linux")]
#[test]
fn en_tmpfs_no_hay_posicion() {
    let shm = Path::new("/dev/shm");
    let es_tmpfs = rustix::fs::statfs(shm)
        .map(|s| s.f_type == libc::TMPFS_MAGIC)
        .unwrap_or(false);
    if !es_tmpfs {
        eprintln!("/dev/shm no es tmpfs: se salta");
        return;
    }
    let dir = tempfile::tempdir_in(shm).unwrap();
    let ruta = dir.path().join("f");
    escribir(&ruta, 64 << 10, 7);
    assert_eq!(posicion_fisica(&File::open(&ruta).unwrap()), None);
    assert_eq!(SistemaNativo::nuevo().posicion_fisica(&ruta), None);
}

/// Un enlace simbólico no se sigue: no tiene posición.
#[cfg(unix)]
#[test]
fn un_enlace_no_se_sigue() {
    let dir = carpeta_en_disco("fisico-enlace-");
    let ruta = dir.path().join("f");
    escribir(&ruta, 64 << 10, 3);
    let enlace = dir.path().join("e");
    std::os::unix::fs::symlink(&ruta, &enlace).unwrap();
    assert_eq!(SistemaNativo::nuevo().posicion_fisica(&enlace), None);
}
