// SPDX-License-Identifier: GPL-3.0-or-later

//! Vectores conocidos y conversión de `Huella` a texto y JSON.

#![allow(clippy::unwrap_used)]

use copyza_hash::{Algoritmo, ErrorHash, Huella, hash_bytes};

const TODOS: [Algoritmo; 3] = [Algoritmo::Blake3, Algoritmo::Xxh3_128, Algoritmo::Sha256];

#[test]
fn vectores_blake3() {
    assert_eq!(
        hash_bytes(Algoritmo::Blake3, b"").a_hex(),
        "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
    );
    assert_eq!(
        hash_bytes(Algoritmo::Blake3, b"abc").a_hex(),
        "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85"
    );
}

#[test]
fn vectores_sha256() {
    assert_eq!(
        hash_bytes(Algoritmo::Sha256, b"").a_hex(),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        hash_bytes(Algoritmo::Sha256, b"abc").a_hex(),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn vector_xxh3_128() {
    // Forma canónica (big endian) de XXH3_128bits(""), la que imprime `xxhsum -H2`.
    assert_eq!(
        hash_bytes(Algoritmo::Xxh3_128, b"").a_hex(),
        "99aa06d3014798d86001c324468d497f"
    );
}

#[test]
fn ida_y_vuelta_texto() {
    for alg in TODOS {
        let huella = hash_bytes(alg, b"copyza");
        let texto = huella.to_string();
        assert_eq!(texto, format!("{}:{}", alg.nombre(), huella.a_hex()));
        assert_eq!(texto.parse::<Huella>().unwrap(), huella);
        assert_eq!(Huella::desde_hex(alg, &huella.a_hex()).unwrap(), huella);
        assert_eq!(alg.nombre().parse::<Algoritmo>().unwrap(), alg);
    }
}

#[test]
fn hex_en_mayusculas() {
    let huella = hash_bytes(Algoritmo::Sha256, b"abc");
    let mayusculas = huella.a_hex().to_uppercase();
    assert_eq!(
        Huella::desde_hex(Algoritmo::Sha256, &mayusculas).unwrap(),
        huella
    );
    assert_eq!(
        format!("sha256:{mayusculas}").parse::<Huella>().unwrap(),
        huella
    );
}

#[test]
fn ida_y_vuelta_json() {
    for alg in TODOS {
        let huella = hash_bytes(alg, b"json");
        let json = serde_json::to_string(&huella).unwrap();
        assert_eq!(json, format!("\"{huella}\""));
        assert_eq!(serde_json::from_str::<Huella>(&json).unwrap(), huella);

        let json_alg = serde_json::to_string(&alg).unwrap();
        assert_eq!(json_alg, format!("\"{}\"", alg.nombre()));
        assert_eq!(serde_json::from_str::<Algoritmo>(&json_alg).unwrap(), alg);
    }
}

#[test]
fn json_mal_formado_falla() {
    assert!(serde_json::from_str::<Huella>("\"blake3:zz\"").is_err());
    assert!(serde_json::from_str::<Huella>("\"md5:00\"").is_err());
    assert!(serde_json::from_str::<Huella>("12").is_err());
}

#[test]
fn hex_impar() {
    let r = Huella::desde_hex(Algoritmo::Xxh3_128, &"0".repeat(31));
    assert!(matches!(r, Err(ErrorHash::HexInvalido(_))), "{r:?}");
}

#[test]
fn caracter_no_hex() {
    let mut hex = "0".repeat(64);
    hex.replace_range(10..11, "g");
    let r = Huella::desde_hex(Algoritmo::Blake3, &hex);
    assert!(matches!(r, Err(ErrorHash::HexInvalido(_))), "{r:?}");

    // Un carácter de varios bytes no debe hacer que falle el troceo por pares.
    let r = Huella::desde_hex(Algoritmo::Xxh3_128, &format!("ñ{}", "0".repeat(30)));
    assert!(matches!(r, Err(ErrorHash::HexInvalido(_))), "{r:?}");
}

#[test]
fn longitud_mala() {
    let r = Huella::desde_hex(Algoritmo::Blake3, &"ab".repeat(16));
    assert!(
        matches!(
            r,
            Err(ErrorHash::LongitudInvalida {
                esperada: 32,
                recibida: 16
            })
        ),
        "{r:?}"
    );
    let r = Huella::desde_hex(Algoritmo::Xxh3_128, "");
    assert!(
        matches!(
            r,
            Err(ErrorHash::LongitudInvalida {
                esperada: 16,
                recibida: 0
            })
        ),
        "{r:?}"
    );
    let r = Huella::nueva(Algoritmo::Sha256, &[0; 31]);
    assert!(
        matches!(r, Err(ErrorHash::LongitudInvalida { .. })),
        "{r:?}"
    );
}

#[test]
fn algoritmo_desconocido() {
    let r = format!("md5:{}", "0".repeat(32)).parse::<Huella>();
    assert!(
        matches!(r, Err(ErrorHash::AlgoritmoDesconocido(ref a)) if a == "md5"),
        "{r:?}"
    );
    let r = "BLAKE3".parse::<Algoritmo>();
    assert!(
        matches!(r, Err(ErrorHash::AlgoritmoDesconocido(_))),
        "{r:?}"
    );
}

#[test]
fn sin_prefijo_falla() {
    let r = "0".repeat(64).parse::<Huella>();
    assert!(matches!(r, Err(ErrorHash::HexInvalido(_))), "{r:?}");
}

#[test]
fn igualdad_exige_mismo_algoritmo() {
    let a = Huella::nueva(Algoritmo::Blake3, &[7; 32]).unwrap();
    let b = Huella::nueva(Algoritmo::Sha256, &[7; 32]).unwrap();
    assert_ne!(a, b);
    assert_eq!(a.como_bytes(), b.como_bytes());
}
