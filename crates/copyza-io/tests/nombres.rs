// SPDX-License-Identifier: GPL-3.0-or-later

//! `validar_nombre`, `validar_ruta` y `clave_sin_mayusculas` (§9.B, §6.2).

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

use copyza_io::{
    ErrorIo, MotivoNombre, ReglasNombres, TipoSistemaFicheros, clave_sin_mayusculas,
    validar_nombre, validar_ruta,
};

fn motivo(nombre: &OsStr, reglas: &ReglasNombres) -> Option<MotivoNombre> {
    match validar_nombre(nombre, reglas) {
        Ok(()) => None,
        Err(ErrorIo::NombreInvalido { motivo, ruta }) => {
            assert_eq!(ruta, PathBuf::from(nombre));
            Some(motivo)
        }
        Err(e) => panic!("error inesperado: {e}"),
    }
}

/// Bytes que no son UTF-8 (Unix) o UTF-16 mal formado (Windows).
fn no_unicode() -> OsString {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        OsString::from_vec(b"foto\xff.jpg".to_vec())
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        OsString::from_wide(&[u16::from(b'f'), 0xD800, u16::from(b'g')])
    }
}

#[test]
fn tabla_de_nombres_hacia_ntfs() {
    let ntfs = ReglasNombres::para(&TipoSistemaFicheros::Ntfs);
    let largo = "a".repeat(256);
    let casos: &[(&str, Option<MotivoNombre>)] = &[
        ("foto.jpg", None),
        ("CON", Some(MotivoNombre::NombreReservado)),
        ("con.txt", Some(MotivoNombre::NombreReservado)),
        ("Com1.log", Some(MotivoNombre::NombreReservado)),
        ("lpt9", Some(MotivoNombre::NombreReservado)),
        ("COM0", None),
        ("consola.txt", None),
        ("a:b", Some(MotivoNombre::CaracterProhibido)),
        ("a?b", Some(MotivoNombre::CaracterProhibido)),
        ("a\\b", Some(MotivoNombre::CaracterProhibido)),
        ("tab\tulado", Some(MotivoNombre::CaracterProhibido)),
        ("fin.", Some(MotivoNombre::PuntoOEspacioFinal)),
        ("fin ", Some(MotivoNombre::PuntoOEspacioFinal)),
        (&largo, Some(MotivoNombre::NombreDemasiadoLargo)),
        ("", Some(MotivoNombre::Vacio)),
        (".", Some(MotivoNombre::Vacio)),
        ("..", Some(MotivoNombre::Vacio)),
        ("ñandú á é", None),
    ];
    for (nombre, esperado) in casos {
        assert_eq!(motivo(OsStr::new(nombre), &ntfs), *esperado, "«{nombre}»");
    }
    assert_eq!(
        motivo(&no_unicode(), &ntfs),
        Some(MotivoNombre::CodificacionNoRepresentable)
    );
    // 255 caracteres de dos bytes en UTF-8 caben en NTFS (cuenta UTF-16).
    assert_eq!(motivo(OsStr::new(&"ñ".repeat(255)), &ntfs), None);
}

#[test]
fn tabla_de_nombres_hacia_ext4() {
    let ext4 = ReglasNombres::para(&TipoSistemaFicheros::Ext4);
    for nombre in ["CON", "con.txt", "a:b", "fin.", "fin ", "a?b"] {
        assert_eq!(
            motivo(OsStr::new(nombre), &ext4),
            None,
            "«{nombre}» vale en ext4"
        );
    }
    assert_eq!(motivo(OsStr::new(&"a".repeat(255)), &ext4), None);
    assert_eq!(
        motivo(OsStr::new(&"a".repeat(256)), &ext4),
        Some(MotivoNombre::NombreDemasiadoLargo)
    );
    // 128 «ñ» son 256 bytes: demasiado para ext4 (cuenta bytes).
    assert_eq!(
        motivo(OsStr::new(&"ñ".repeat(128)), &ext4),
        Some(MotivoNombre::NombreDemasiadoLargo)
    );
    #[cfg(unix)]
    assert_eq!(
        motivo(&no_unicode(), &ext4),
        None,
        "ext4 admite bytes no UTF-8"
    );
}

/// HFS+ cuenta 255 unidades UTF-16 (del nombre descompuesto); APFS, 255
/// bytes UTF-8. El nombre largo del corpus `mezcla` tal como lo devuelve un
/// HFS+ (NFD: «n» + tilde combinante) ocupa 314 bytes y 254 unidades.
#[test]
fn nombres_largos_en_hfs_y_apfs() {
    let hfs = ReglasNombres::para(&TipoSistemaFicheros::Hfs);
    let apfs = ReglasNombres::para(&TipoSistemaFicheros::Apfs);
    let nfd = format!("{}{}.txt", "n\u{303}".repeat(60), "x".repeat(130));
    assert_eq!(nfd.len(), 314);
    assert_eq!(nfd.encode_utf16().count(), 254);
    assert_eq!(motivo(OsStr::new(&nfd), &hfs), None);
    assert_eq!(
        motivo(OsStr::new(&nfd), &apfs),
        Some(MotivoNombre::NombreDemasiadoLargo)
    );
    // 255 «ñ» (510 bytes) caben en HFS+; 256 «a», no.
    assert_eq!(motivo(OsStr::new(&"ñ".repeat(255)), &hfs), None);
    assert_eq!(
        motivo(OsStr::new(&"a".repeat(256)), &hfs),
        Some(MotivoNombre::NombreDemasiadoLargo)
    );
    // La ruta sigue en bytes (PATH_MAX de macOS: 1024).
    let ruta = PathBuf::from(format!("/{}", "ñ".repeat(600)));
    assert!(validar_ruta(&ruta, &hfs).is_err());
}

#[test]
fn longitud_de_ruta() {
    let ext4 = ReglasNombres::para(&TipoSistemaFicheros::Ext4);
    let corta = PathBuf::from("/a/b/c");
    validar_ruta(&corta, &ext4).unwrap();
    let larga = PathBuf::from(format!("/{}", "d/".repeat(3000)));
    match validar_ruta(&larga, &ext4) {
        Err(ErrorIo::NombreInvalido { motivo, .. }) => {
            assert_eq!(motivo, MotivoNombre::RutaDemasiadoLarga);
        }
        r => panic!("{r:?}"),
    }
    let sin_limite = ReglasNombres {
        max_ruta: None,
        ..ext4
    };
    validar_ruta(&larga, &sin_limite).unwrap();
}

#[test]
fn clave_para_colisiones_de_mayusculas() {
    let a = clave_sin_mayusculas(OsStr::new("Foto.JPG")).unwrap();
    let b = clave_sin_mayusculas(OsStr::new("foto.jpg")).unwrap();
    assert_eq!(a, b);
    assert_eq!(
        clave_sin_mayusculas(OsStr::new("ÁRBOL")).unwrap(),
        clave_sin_mayusculas(OsStr::new("árbol")).unwrap()
    );
    assert_ne!(
        clave_sin_mayusculas(OsStr::new("a")).unwrap(),
        clave_sin_mayusculas(OsStr::new("b")).unwrap()
    );
    assert!(clave_sin_mayusculas(&no_unicode()).is_err());
}
