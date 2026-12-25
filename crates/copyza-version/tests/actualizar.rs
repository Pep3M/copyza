// SPDX-License-Identifier: GPL-3.0-or-later

//! Actualizaciones firmadas (fase7 §5), de punta a punta sin red: un
//! descargador falso sirve ficheros de una carpeta, y las firmas se hacen
//! aquí en el formato de minisign (el que usa el flujo de release).
//!
//! - Un JSON bien firmado se acepta; con otra clave, retocado o con la firma
//!   de otro fichero, no.
//! - Nunca se ofrece una versión igual o anterior (un JSON viejo repetido).
//! - Lo descargado que no casa en tamaño o SHA-256 se borra y no se usa.
//! - La sustitución de los ejecutables de un archivo portable deja los
//!   nuevos en su sitio, y si falta alguno no toca nada.

#![allow(clippy::unwrap_used, clippy::expect_used)] // Ayudantes de test fuera de `#[test]`.

use std::fs;
use std::path::{Path, PathBuf};

use blake2::Digest as _;
use copyza_version::actualizar::{
    self, Artefacto, Descargador, Error, Instalacion, Manifiesto, Preferencias,
};
use ed25519_dalek::{Signer as _, SigningKey};

// ---------------------------------------------------------------------------
// Firmas en el formato de minisign
// ---------------------------------------------------------------------------

fn base64(datos: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for trozo in datos.chunks(3) {
        let b = [
            trozo[0],
            *trozo.get(1).unwrap_or(&0),
            *trozo.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= trozo.len() {
                s.push(char::from(ABC[((n >> (18 - 6 * i)) & 63) as usize]));
            } else {
                s.push('=');
            }
        }
    }
    s
}

struct Firmante {
    clave: SigningKey,
    id: [u8; 8],
}

impl Firmante {
    fn nuevo(semilla: u8) -> Self {
        Firmante {
            clave: SigningKey::from_bytes(&[semilla; 32]),
            id: [semilla, 1, 2, 3, 4, 5, 6, 7],
        }
    }

    /// La línea de la clave pública (como la segunda de `minisign.pub`).
    fn publica(&self) -> String {
        let mut b = b"Ed".to_vec();
        b.extend_from_slice(&self.id);
        b.extend_from_slice(self.clave.verifying_key().as_bytes());
        base64(&b)
    }

    /// Firma prehash («ED»), la de minisign ≥ 0.10.
    fn firmar(&self, datos: &[u8]) -> String {
        let h = blake2::Blake2b512::digest(datos);
        let firma = self.clave.sign(&h).to_bytes();
        let mut b = b"ED".to_vec();
        b.extend_from_slice(&self.id);
        b.extend_from_slice(&firma);
        let comentario = "timestamp:1766620800\tfile:copyza-actualizacion.json\thashed";
        let mut global = firma.to_vec();
        global.extend_from_slice(comentario.as_bytes());
        let global = self.clave.sign(&global).to_bytes();
        format!(
            "untrusted comment: firma de prueba\n{}\ntrusted comment: {comentario}\n{}\n",
            base64(&b),
            base64(&global)
        )
    }
}

fn clave(f: &Firmante) -> minisign_verify::PublicKey {
    actualizar::leer_clave(&format!("untrusted comment: prueba\n{}\n", f.publica()))
        .expect("clave de prueba válida")
}

// ---------------------------------------------------------------------------
// Un «servidor» en una carpeta
// ---------------------------------------------------------------------------

const BASE: &str = "https://ejemplo.invalid/descargas/";

struct Carpeta(PathBuf);

impl Descargador for Carpeta {
    fn bajar(&self, url: &str, destino: &Path, maximo: u64) -> Result<(), Error> {
        let nombre = url.strip_prefix(BASE).ok_or_else(|| Error::Descarga {
            url: url.to_owned(),
            motivo: "fuera del servidor de prueba".to_owned(),
        })?;
        let origen = self.0.join(nombre);
        let tamano = fs::metadata(&origen)
            .map_err(|e| Error::Descarga {
                url: url.to_owned(),
                motivo: e.to_string(),
            })?
            .len();
        if tamano > maximo {
            return Err(Error::Descarga {
                url: url.to_owned(),
                motivo: "demasiado grande".to_owned(),
            });
        }
        fs::copy(origen, destino)?;
        Ok(())
    }
}

fn manifiesto(version: &str, artefactos: &[(&str, &Path)]) -> Manifiesto {
    Manifiesto {
        version: version.to_owned(),
        fecha: "2026-12-25".to_owned(),
        notas: "https://github.com/Pep3M/copyza/releases".to_owned(),
        artefactos: artefactos
            .iter()
            .map(|(k, f)| {
                let nombre = f.file_name().unwrap().to_string_lossy().into_owned();
                (
                    (*k).to_owned(),
                    Artefacto {
                        url: format!("{BASE}{nombre}"),
                        sha256: actualizar::sha256_fichero(f).unwrap(),
                        tamano: fs::metadata(f).unwrap().len(),
                    },
                )
            })
            .collect(),
    }
}

/// Publica `m` firmado por `f` en el servidor.
fn publicar(servidor: &Path, m: &Manifiesto, f: &Firmante) {
    let json = serde_json::to_vec_pretty(m).unwrap();
    fs::write(servidor.join("copyza-actualizacion.json"), &json).unwrap();
    fs::write(
        servidor.join("copyza-actualizacion.json.minisig"),
        f.firmar(&json),
    )
    .unwrap();
}

fn url() -> String {
    format!("{BASE}copyza-actualizacion.json")
}

// ---------------------------------------------------------------------------
// Pruebas
// ---------------------------------------------------------------------------

#[test]
fn json_bien_firmado_ofrece_la_version_nueva() {
    let d = tempfile::tempdir().unwrap();
    let servidor = d.path().join("servidor");
    fs::create_dir(&servidor).unwrap();
    let appimage = servidor.join("copyza-1.0.0-linux-x86_64.AppImage");
    fs::write(&appimage, b"nuevo AppImage").unwrap();
    let f = Firmante::nuevo(7);
    let clave_arq = format!("linux-{}-appimage", std::env::consts::ARCH);
    publicar(
        &servidor,
        &manifiesto("1.0.0", &[(&clave_arq, &appimage)]),
        &f,
    );

    let inst = Instalacion::AppImage(d.path().join("Copyza.AppImage"));
    let n = actualizar::comprobar(
        &Carpeta(servidor.clone()),
        &clave(&f),
        &url(),
        "0.9.0-beta.1",
        &inst,
        &d.path().join("tmp"),
    )
    .unwrap()
    .expect("hay novedad");
    assert_eq!(n.version(), "1.0.0");
    let a = n.artefacto.expect("artefacto para AppImage");

    // Descargar y aplicar: el AppImage queda sustituido y ejecutable.
    fs::write(d.path().join("Copyza.AppImage"), b"viejo").unwrap();
    let bajado = actualizar::descargar(&Carpeta(servidor), &a, &d.path().join("tmp")).unwrap();
    assert_eq!(
        actualizar::aplicar(&inst, &bajado).unwrap(),
        actualizar::Aplicada::Sustituida
    );
    assert_eq!(
        fs::read(d.path().join("Copyza.AppImage")).unwrap(),
        b"nuevo AppImage"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let modo = fs::metadata(d.path().join("Copyza.AppImage"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(modo & 0o777, 0o755);
    }
}

#[test]
fn version_igual_o_anterior_no_es_novedad() {
    let d = tempfile::tempdir().unwrap();
    let f = Firmante::nuevo(7);
    for (publicada, actual) in [
        ("0.9.0-beta.1", "0.9.0-beta.1"),
        ("0.9.0-beta.1", "0.9.0-beta.2"),
        ("0.9.0", "1.0.0"),
    ] {
        publicar(d.path(), &manifiesto(publicada, &[]), &f);
        let n = actualizar::comprobar(
            &Carpeta(d.path().to_owned()),
            &clave(&f),
            &url(),
            actual,
            &Instalacion::Suelta,
            &d.path().join("tmp"),
        )
        .unwrap();
        assert!(n.is_none(), "{publicada} frente a {actual}");
    }
    // La beta siguiente sí, y la final después de la beta también.
    for (publicada, actual) in [("0.9.0-beta.2", "0.9.0-beta.1"), ("0.9.0", "0.9.0-beta.9")] {
        publicar(d.path(), &manifiesto(publicada, &[]), &f);
        let n = actualizar::comprobar(
            &Carpeta(d.path().to_owned()),
            &clave(&f),
            &url(),
            actual,
            &Instalacion::Gestionada("apt".into()),
            &d.path().join("tmp"),
        )
        .unwrap()
        .expect("novedad");
        // Gestionada: se avisa, pero no hay artefacto que bajar.
        assert!(n.artefacto.is_none());
    }
}

#[test]
fn firma_de_otra_clave_retocada_o_ajena_se_rechaza() {
    let d = tempfile::tempdir().unwrap();
    let buena = Firmante::nuevo(7);
    let otra = Firmante::nuevo(9);
    let m = manifiesto("9.9.9", &[]);
    let json = serde_json::to_vec_pretty(&m).unwrap();

    // Firmado con otra clave.
    let r = actualizar::verificar_manifiesto(&json, &otra.firmar(&json), &clave(&buena));
    assert!(matches!(r, Err(Error::Firma(_))), "{r:?}");

    // Retocado tras firmar (otra URL de descarga).
    let firma = buena.firmar(&json);
    let mut retocado = json.clone();
    let pos = retocado.iter().position(|&b| b == b'9').unwrap();
    retocado[pos] = b'8';
    let r = actualizar::verificar_manifiesto(&retocado, &firma, &clave(&buena));
    assert!(matches!(r, Err(Error::Firma(_))), "{r:?}");

    // La firma de otro fichero.
    let r = actualizar::verificar_manifiesto(&json, &buena.firmar(b"otra cosa"), &clave(&buena));
    assert!(matches!(r, Err(Error::Firma(_))), "{r:?}");

    // Basura.
    let r = actualizar::verificar_manifiesto(&json, "no es una firma", &clave(&buena));
    assert!(matches!(r, Err(Error::Firma(_))), "{r:?}");

    // Y la buena, sí.
    assert_eq!(
        actualizar::verificar_manifiesto(&json, &firma, &clave(&buena)).unwrap(),
        m
    );
    let _ = d;
}

#[test]
fn firmado_pero_con_url_sin_https_o_huella_mal_formada_se_rechaza() {
    let f = Firmante::nuevo(7);
    for (url, sha) in [
        ("http://ejemplo.invalid/x.zip", "0".repeat(64)),
        ("https://ejemplo.invalid/x.zip", "zz".repeat(32)),
        ("https://ejemplo.invalid/x.zip", "0".repeat(63)),
    ] {
        let mut m = manifiesto("2.0.0", &[]);
        m.artefactos.insert(
            "linux-x86_64-tar".into(),
            Artefacto {
                url: url.into(),
                sha256: sha,
                tamano: 1,
            },
        );
        let json = serde_json::to_vec(&m).unwrap();
        let r = actualizar::verificar_manifiesto(&json, &f.firmar(&json), &clave(&f));
        assert!(matches!(r, Err(Error::Manifiesto(_))), "{url}: {r:?}");
    }
}

#[test]
fn descarga_que_no_casa_se_borra() {
    let d = tempfile::tempdir().unwrap();
    let servidor = d.path().join("servidor");
    fs::create_dir(&servidor).unwrap();
    let fichero = servidor.join("copyza-2.0.0-linux-x86_64.tar.gz");
    fs::write(&fichero, b"contenido firmado").unwrap();
    let m = manifiesto("2.0.0", &[("x", &fichero)]);
    let a = m.artefactos["x"].clone();
    // El servidor sirve otra cosa del mismo tamaño.
    fs::write(&fichero, b"contenido FALSO!!").unwrap();
    let tmp = d.path().join("tmp");
    let r = actualizar::descargar(&Carpeta(servidor.clone()), &a, &tmp);
    assert!(matches!(r, Err(Error::Huella(_))), "{r:?}");
    assert!(!tmp.join("copyza-2.0.0-linux-x86_64.tar.gz").exists());
    // Y una más grande de lo firmado ni se baja.
    fs::write(&fichero, b"contenido firmado y algo mas").unwrap();
    let r = actualizar::descargar(&Carpeta(servidor), &a, &tmp);
    assert!(r.is_err(), "{r:?}");
}

#[test]
fn una_instalacion_gestionada_no_se_toca() {
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("x");
    fs::write(&f, b"x").unwrap();
    let r = actualizar::aplicar(&Instalacion::Gestionada("Flatpak".into()), &f);
    assert!(
        matches!(r, Err(Error::Gestionada(ref g)) if g == "Flatpak"),
        "{r:?}"
    );
}

/// `tar` está en los tres sistemas de la CI (bsdtar en Windows).
fn crear_tar(carpeta: &Path, archivo: &Path) {
    let ok = std::process::Command::new("tar")
        .arg("-czf")
        .arg(archivo)
        .arg("-C")
        .arg(carpeta)
        .arg(".")
        .status()
        .unwrap()
        .success();
    assert!(ok);
}

#[test]
fn archivo_portable_sustituye_los_ejecutables() {
    let d = tempfile::tempdir().unwrap();
    let (cli, app) = if cfg!(windows) {
        ("copyza.exe", "copyza-app.exe")
    } else {
        ("copyza", "copyza-app")
    };
    // Lo instalado.
    let instalada = d.path().join("instalada");
    fs::create_dir(&instalada).unwrap();
    fs::write(instalada.join(cli), b"cli viejo").unwrap();
    fs::write(instalada.join(app), b"app vieja").unwrap();
    fs::write(instalada.join("LEEME.txt"), b"del usuario").unwrap();
    // El archivo nuevo, con su carpeta como los de release.
    let fuente = d.path().join("fuente");
    let dentro = fuente.join("copyza-2.0.0-linux-x86_64");
    fs::create_dir_all(&dentro).unwrap();
    fs::write(dentro.join(cli), b"cli nuevo").unwrap();
    fs::write(dentro.join(app), b"app nueva").unwrap();
    let archivo = d.path().join("nueva.tar.gz");
    crear_tar(&fuente, &archivo);

    actualizar::sustituir_desde_archivo(&archivo, &instalada).unwrap();
    assert_eq!(fs::read(instalada.join(cli)).unwrap(), b"cli nuevo");
    assert_eq!(fs::read(instalada.join(app)).unwrap(), b"app nueva");
    assert_eq!(
        fs::read(instalada.join("LEEME.txt")).unwrap(),
        b"del usuario"
    );
    assert!(!instalada.join(".copyza-actualizacion").exists());

    // Un archivo al que le falta la aplicación no toca nada.
    fs::remove_file(dentro.join(app)).unwrap();
    fs::write(dentro.join(cli), b"cli a medias").unwrap();
    let incompleto = d.path().join("incompleto.tar.gz");
    crear_tar(&fuente, &incompleto);
    assert!(actualizar::sustituir_desde_archivo(&incompleto, &instalada).is_err());
    assert_eq!(fs::read(instalada.join(cli)).unwrap(), b"cli nuevo");
    assert!(!instalada.join(".copyza-actualizacion").exists());
}

#[test]
fn preferencias_ida_y_vuelta_y_fichero_roto() {
    let d = tempfile::tempdir().unwrap();
    let ruta = d.path().join("sub").join("actualizaciones.json");
    assert_eq!(Preferencias::cargar(&ruta), Preferencias::default());
    let p = Preferencias {
        buscar: true,
        ultima: Some(1_800_000_000),
    };
    p.guardar(&ruta).unwrap();
    assert_eq!(Preferencias::cargar(&ruta), p);
    fs::write(&ruta, b"{roto").unwrap();
    assert_eq!(Preferencias::cargar(&ruta), Preferencias::default());
}
