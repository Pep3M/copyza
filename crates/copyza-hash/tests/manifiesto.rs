// SPDX-License-Identifier: GPL-3.0-or-later

//! Manifiestos compatibles con `b3sum` y `sha256sum`.

#![allow(clippy::unwrap_used)]

use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use copyza_hash::manifiesto::{self, EntradaManifiesto};
use copyza_hash::{Algoritmo, ErrorHash, hash_bytes};

/// Ficheros con que se generaron los manifiestos de `tests/datos/`
/// (`b3sum`, `sha256sum` y `sha256sum -b` sobre estas rutas, en este orden).
const EJEMPLO: [(&[u8], &[u8]); 5] = [
    (b"normal.txt", b"hola\n"),
    (b"con espacios.txt", b""),
    (b"barra\\invertida", b"abc"),
    ("salto\nde línea".as_bytes(), b"copyza"),
    (b"sub/anidado.txt", b"dentro\n"),
];

fn datos(nombre: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/datos")
        .join(nombre)
}

fn leer_bytes(texto: &[u8], alg: Algoritmo) -> Result<Vec<EntradaManifiesto>, ErrorHash> {
    manifiesto::leer(&mut Cursor::new(texto), alg)
}

fn escribir_bytes(entradas: &[EntradaManifiesto]) -> Result<Vec<u8>, ErrorHash> {
    let mut salida = Vec::new();
    manifiesto::escribir(&mut salida, entradas)?;
    Ok(salida)
}

/// Rutas con todo lo que exige escape o rompe un análisis ingenuo.
fn rutas_raras() -> Vec<Vec<u8>> {
    let mut rutas: Vec<Vec<u8>> = vec![
        b"normal.txt".to_vec(),
        b"con espacios .txt".to_vec(),
        b"  empieza con espacios".to_vec(),
        b"*asterisco".to_vec(),
        b"barra\\invertida".to_vec(),
        b"\\".to_vec(),
        b"salto\nde linea".to_vec(),
        b"\n".to_vec(),
        b"retorno\rde carro".to_vec(),
        b"literal \\n que no es salto".to_vec(),
        "tildes y eñes: canción".as_bytes().to_vec(),
        b"sub/carpeta/fichero".to_vec(),
    ];
    // No UTF-8 (Latin-1 «ñ» y un byte suelto).
    rutas.push(b"no-utf8-\xf1-\xff".to_vec());
    rutas.push(b"no-utf8\\y\nsalto-\xfe".to_vec());
    rutas
}

fn entradas_de(alg: Algoritmo, rutas: &[Vec<u8>]) -> Vec<EntradaManifiesto> {
    rutas
        .iter()
        .map(|ruta| EntradaManifiesto {
            ruta: ruta.clone(),
            huella: hash_bytes(alg, ruta),
        })
        .collect()
}

#[test]
fn ida_y_vuelta_con_nombres_raros() {
    for alg in [Algoritmo::Blake3, Algoritmo::Sha256] {
        let entradas = entradas_de(alg, &rutas_raras());
        let texto = escribir_bytes(&entradas).unwrap();
        assert_eq!(leer_bytes(&texto, alg).unwrap(), entradas);
    }
}

#[test]
fn formato_escrito() {
    let entradas = vec![
        EntradaManifiesto {
            ruta: b"a b".to_vec(),
            huella: hash_bytes(Algoritmo::Sha256, b""),
        },
        EntradaManifiesto {
            ruta: b"x\\y\nz".to_vec(),
            huella: hash_bytes(Algoritmo::Sha256, b"abc"),
        },
    ];
    let texto = escribir_bytes(&entradas).unwrap();
    assert_eq!(
        String::from_utf8(texto).unwrap(),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855  a b\n\
         \\ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  x\\\\y\\nz\n"
    );
}

#[test]
fn escribir_nada_no_escribe_nada() {
    assert!(escribir_bytes(&[]).unwrap().is_empty());
}

#[test]
fn escribir_rechaza_xxh3() {
    let entradas = entradas_de(Algoritmo::Xxh3_128, &[b"a".to_vec()]);
    let r = escribir_bytes(&entradas);
    assert!(
        matches!(r, Err(ErrorHash::Manifiesto { linea: 1, .. })),
        "{r:?}"
    );
}

#[test]
fn escribir_rechaza_algoritmos_mezclados() {
    let mut entradas = entradas_de(Algoritmo::Blake3, &[b"a".to_vec(), b"b".to_vec()]);
    entradas.push(EntradaManifiesto {
        ruta: b"c".to_vec(),
        huella: hash_bytes(Algoritmo::Sha256, b"c"),
    });
    let r = escribir_bytes(&entradas);
    assert!(
        matches!(r, Err(ErrorHash::Manifiesto { linea: 3, .. })),
        "{r:?}"
    );
}

#[test]
fn escribir_rechaza_ruta_vacia() {
    let entradas = entradas_de(Algoritmo::Blake3, &[Vec::new()]);
    let r = escribir_bytes(&entradas);
    assert!(
        matches!(r, Err(ErrorHash::Manifiesto { linea: 1, .. })),
        "{r:?}"
    );
}

fn comprobar_ejemplo(entradas: &[EntradaManifiesto], alg: Algoritmo) {
    assert_eq!(entradas.len(), EJEMPLO.len());
    for (entrada, (ruta, contenido)) in entradas.iter().zip(EJEMPLO) {
        assert_eq!(entrada.ruta, ruta);
        assert_eq!(entrada.huella, hash_bytes(alg, contenido));
    }
}

#[test]
fn lee_manifiesto_de_b3sum() {
    let texto = fs::read(datos("b3sum.txt")).unwrap();
    let entradas = leer_bytes(&texto, Algoritmo::Blake3).unwrap();
    comprobar_ejemplo(&entradas, Algoritmo::Blake3);
    // Y lo que se escribe es idéntico byte a byte a lo de b3sum.
    assert_eq!(escribir_bytes(&entradas).unwrap(), texto);
}

#[test]
fn lee_manifiesto_de_sha256sum() {
    let texto = fs::read(datos("sha256sum.txt")).unwrap();
    let entradas = leer_bytes(&texto, Algoritmo::Sha256).unwrap();
    comprobar_ejemplo(&entradas, Algoritmo::Sha256);
    assert_eq!(escribir_bytes(&entradas).unwrap(), texto);
}

#[test]
fn lee_manifiesto_binario_de_sha256sum() {
    let texto = fs::read(datos("sha256sum-binario.txt")).unwrap();
    let entradas = leer_bytes(&texto, Algoritmo::Sha256).unwrap();
    comprobar_ejemplo(&entradas, Algoritmo::Sha256);
}

#[test]
fn ignora_lineas_vacias_y_acepta_sin_salto_final() {
    let hex = hash_bytes(Algoritmo::Blake3, b"").a_hex();
    let texto = format!("\n{hex}  uno\n\n\n{hex}  dos");
    let entradas = leer_bytes(texto.as_bytes(), Algoritmo::Blake3).unwrap();
    let rutas: Vec<_> = entradas.iter().map(|e| e.ruta.as_slice()).collect();
    assert_eq!(rutas, [b"uno".as_slice(), b"dos"]);
}

#[test]
fn acepta_hex_en_mayusculas_y_escape_de_retorno() {
    let huella = hash_bytes(Algoritmo::Sha256, b"x");
    let texto = format!("\\{}  a\\rb\n", huella.a_hex().to_uppercase());
    let entradas = leer_bytes(texto.as_bytes(), Algoritmo::Sha256).unwrap();
    assert_eq!(entradas[0].ruta, b"a\rb");
    assert_eq!(entradas[0].huella, huella);
}

#[test]
fn sin_prefijo_la_barra_es_literal() {
    let hex = hash_bytes(Algoritmo::Blake3, b"").a_hex();
    let texto = format!("{hex}  c:\\n\\dir\n");
    let entradas = leer_bytes(texto.as_bytes(), Algoritmo::Blake3).unwrap();
    assert_eq!(entradas[0].ruta, b"c:\\n\\dir");
}

#[test]
fn lineas_mal_formadas() {
    let hex = hash_bytes(Algoritmo::Blake3, b"").a_hex();
    let buena = format!("{hex}  bien\n");
    let malas = [
        "esto no es un manifiesto".to_owned(),
        format!("{hex} un-espacio"),
        format!("{hex}\tdos"),
        format!("{hex}  "),
        format!("{}  corta", &hex[..62]),
        format!("{}zz  no-hex", &hex[..62]),
        format!("\\{hex}  escape\\x"),
        format!("\\{hex}  termina\\"),
    ];
    for mala in malas {
        let texto = format!("{buena}{buena}{mala}\n{buena}");
        let r = leer_bytes(texto.as_bytes(), Algoritmo::Blake3);
        assert!(
            matches!(r, Err(ErrorHash::Manifiesto { linea: 3, .. })),
            "«{mala}» → {r:?}"
        );
    }
    // Una línea vacía cuenta para el número de línea.
    let texto = format!("{buena}\nbasura\n");
    let r = leer_bytes(texto.as_bytes(), Algoritmo::Blake3);
    assert!(
        matches!(r, Err(ErrorHash::Manifiesto { linea: 3, .. })),
        "{r:?}"
    );
    // Algoritmo que no corresponde a la longitud de las huellas.
    let r = leer_bytes(buena.as_bytes(), Algoritmo::Xxh3_128);
    assert!(
        matches!(r, Err(ErrorHash::Manifiesto { linea: 1, .. })),
        "{r:?}"
    );
}

// --- Compatibilidad real con las herramientas, si están instaladas ---

/// Comprueba si la herramienta existe; si no, avisa y el test se salta.
#[cfg(unix)]
fn disponible(herramienta: &str) -> bool {
    let salida = std::process::Command::new(herramienta)
        .arg("--version")
        .output();
    let Some(salida) = salida.ok().filter(|s| s.status.success()) else {
        eprintln!("«{herramienta}» no está instalado: se salta la prueba de compatibilidad");
        return false;
    };
    // El formato de referencia es el de GNU coreutils. El `sha256sum` de macOS
    // no escapa los saltos de línea en los nombres y no es compatible.
    if herramienta == "sha256sum" && !String::from_utf8_lossy(&salida.stdout).contains("GNU") {
        eprintln!(
            "«{herramienta}» no es el de GNU coreutils: se salta la prueba de compatibilidad"
        );
        return false;
    }
    true
}

#[cfg(unix)]
fn a_ruta(bytes: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(std::ffi::OsStr::from_bytes(bytes))
}

/// Rutas para las herramientas reales: las raras, salvo las que no pueden ser
/// nombres de fichero o que la herramienta no admite.
#[cfg(unix)]
fn rutas_para(herramienta: &str) -> Vec<Vec<u8>> {
    rutas_raras()
        .into_iter()
        .filter(|r| {
            // Los nombres que no son UTF-8 se quedan fuera: APFS (macOS) no los
            // admite, `b3sum` los cambia por U+FFFD y `sha256sum` hace lo mismo
            // según la versión y el locale. Su ida y vuelta por el manifiesto se
            // prueba aparte, sin herramientas externas.
            let _ = herramienta;
            std::str::from_utf8(r).is_ok()
        })
        .collect()
}

#[cfg(unix)]
fn crear_ficheros(raiz: &Path, rutas: &[Vec<u8>]) {
    for ruta in rutas {
        let ruta = raiz.join(a_ruta(ruta));
        fs::create_dir_all(ruta.parent().unwrap()).unwrap();
        fs::write(&ruta, ruta.as_os_str().as_encoded_bytes()).unwrap();
    }
}

#[cfg(unix)]
fn compatibilidad(herramienta: &str, alg: Algoritmo) {
    if !disponible(herramienta) {
        return;
    }
    let carpeta = tempfile::tempdir().unwrap();
    let rutas = rutas_para(herramienta);
    crear_ficheros(carpeta.path(), &rutas);
    let entradas: Vec<_> = rutas
        .iter()
        .map(|ruta| EntradaManifiesto {
            ruta: ruta.clone(),
            huella: copyza_hash::hash_fichero(alg, &carpeta.path().join(a_ruta(ruta)))
                .unwrap()
                .0,
        })
        .collect();

    // 1. Lo que escribe copyza lo acepta la herramienta.
    let manifiesto = carpeta.path().join("copyza.manifiesto");
    fs::write(&manifiesto, escribir_bytes(&entradas).unwrap()).unwrap();
    let salida = std::process::Command::new(herramienta)
        .arg("--check")
        .arg(&manifiesto)
        .current_dir(carpeta.path())
        .output()
        .unwrap();
    assert!(
        salida.status.success(),
        "{herramienta} --check rechaza el manifiesto de copyza:\n{}{}",
        String::from_utf8_lossy(&salida.stdout),
        String::from_utf8_lossy(&salida.stderr)
    );

    // 2. Lo que escribe la herramienta lo lee copyza.
    let salida = std::process::Command::new(herramienta)
        .args(rutas.iter().map(|r| a_ruta(r)))
        .current_dir(carpeta.path())
        .output()
        .unwrap();
    assert!(salida.status.success(), "{herramienta} falla");
    assert_eq!(leer_bytes(&salida.stdout, alg).unwrap(), entradas);
}

#[cfg(unix)]
#[test]
fn compatible_con_b3sum() {
    compatibilidad("b3sum", Algoritmo::Blake3);
}

#[cfg(unix)]
#[test]
fn compatible_con_sha256sum() {
    compatibilidad("sha256sum", Algoritmo::Sha256);
}
