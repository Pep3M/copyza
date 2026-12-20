// SPDX-License-Identifier: GPL-3.0-or-later

//! Integridad con rutas raras (§9.E.1 de `docs/diseno/fase1.md`).
//!
//! proptest genera árboles con nombres Unicode (NFC y NFD), espacios y puntos
//! finales, `\`, saltos de línea, nombres de 255 bytes, rutas profundas,
//! nombres que solo difieren en mayúsculas, nombres reservados de Windows,
//! nombres que parecen temporales de Copyza y, en Unix, bytes no UTF-8.
//!
//! Propiedad: tras copiar (o mover), cada fichero del origen está en el
//! destino con el mismo nombre, tamaño y BLAKE3, o hay un `error` con causa y
//! sugerencia que lo explica. Nunca un fichero distinto, nunca un temporal,
//! nunca nada que no venga del origen y, al mover, nunca un fichero perdido.
//!
//! Se prueba con el motor nativo (reglas reales del sistema de ficheros de
//! `TMPDIR`) y con los dobles de `pruebas` simulando un destino NTFS (sin
//! mayúsculas, nombres reservados, sin punto o espacio final, Unicode
//! obligatorio). `PROPTEST_CASES` cambia el número de casos.

mod apoyo_integridad;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use apoyo_integridad::*;
use copyza_core::pruebas::{BackendStd, SistemaStd};
use copyza_core::{Motor, Operacion, Resolucion, Resultado};
use copyza_io::{InfoVolumen, ReglasNombres, TipoSistemaFicheros};
use proptest::prelude::*;

// ---- generación ----

/// Nombres difíciles escogidos a mano.
fn nombres_dificiles() -> Vec<OsString> {
    let mut v: Vec<OsString> = [
        "caf\u{e9}",          // NFC
        "cafe\u{301}",        // NFD: mismo texto visible, otros bytes
        "\u{c5}ngstr\u{f6}m", // NFC
        "A\u{30a}ngstro\u{308}m",
        "con espacios",
        "fin ",
        "fin.",
        "...",
        " delante",
        "barra\\invertida",
        "salto\nde línea",
        "tab\tulador",
        "dos:puntos",
        "pregunta?",
        "comillas\"",
        "CON",
        "con.txt",
        "aux.tar.gz",
        "NUL",
        "COM1",
        "lpt9.log",
        "Foto.JPG",
        "foto.jpg",
        "FOTO.jpg",
        "stra\u{df}e",
        "STRASSE",
        "\u{130}stanbul",
        "\u{fb01}cha",
        "emoji \u{1f600}",
        "\u{65e5}\u{672c}\u{8a9e}",
        "\u{200b}invisible",
        ".oculto",
        ".copyza-parece-temporal.tmp",
        ".copyza-0000000000000000-0000000000000000.tmp",
        "-empieza-por-guion",
    ]
    .iter()
    .map(OsString::from)
    .collect();
    // 255 bytes: el máximo de ext4, tmpfs, Btrfs, XFS, APFS…
    v.push(OsString::from("x".repeat(255)));
    // 255 bytes con caracteres de 2 bytes (127 «é» + «a»).
    v.push(OsString::from(format!("{}a", "\u{e9}".repeat(127))));
    // 254 bytes con extensión (para conservar ambos: «nombre (1).ext»).
    v.push(OsString::from(format!("{}.txt", "n".repeat(250))));
    // APFS (macOS) solo admite nombres en UTF-8.
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        use std::os::unix::ffi::OsStringExt;
        v.push(OsString::from_vec(b"no_utf8_\xff\xfe".to_vec()));
        v.push(OsString::from_vec(b"lat\xedn1.txt".to_vec()));
        v.push(OsString::from_vec(b"\xc3".to_vec()));
    }
    v
}

/// Nombre que se puede crear en el origen. En Windows, además, sin lo que
/// Win32 no deja crear o reescribe en silencio (punto o espacio final,
/// `<>:"\|?*`, controles, nombres reservados): un origen de Windows nunca
/// los tiene, y si se colaran por una ruta larga (`\\?\`) no se podrían
/// volver a abrir por su ruta normal.
fn nombre_valido_en_origen(n: &OsString) -> bool {
    let s = n.to_string_lossy();
    let unix = !n.is_empty()
        && n != "."
        && n != ".."
        && !s.contains('/')
        && !s.contains('\0')
        && n.len() <= 255;
    if !cfg!(windows) {
        return unix;
    }
    let base = s
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    let reservado = ["CON", "PRN", "AUX", "NUL"].contains(&base.as_str())
        || ((base.starts_with("COM") || base.starts_with("LPT"))
            && base.len() == 4
            && base.as_bytes()[3].is_ascii_digit());
    unix && !reservado
        && !s.ends_with('.')
        && !s.ends_with(' ')
        && !s
            .chars()
            .any(|c| c.is_control() || "<>:\"\\|?*".contains(c))
}

fn nombre() -> impl Strategy<Value = OsString> {
    prop_oneof![
        3 => proptest::sample::select(nombres_dificiles()),
        2 => "[a-zA-Z0-9 ._-]{1,24}".prop_map(OsString::from),
        2 => "\\PC{1,12}".prop_map(OsString::from),
    ]
    .prop_filter("nombre imposible en el origen", nombre_valido_en_origen)
}

#[derive(Debug, Clone)]
struct Fichero {
    carpetas: Vec<OsString>,
    nombre: OsString,
    tamano: usize,
}

#[derive(Debug, Clone)]
struct Arbol {
    ficheros: Vec<Fichero>,
    /// Cadena de carpetas profundas con un fichero al final.
    profunda: Option<(usize, usize)>,
}

fn arbol_raro() -> impl Strategy<Value = Arbol> {
    let fichero = (
        proptest::collection::vec(nombre(), 0..4),
        nombre(),
        prop_oneof![3 => 0usize..64, 2 => 64usize..5000, 1 => Just(70_000usize)],
    )
        .prop_map(|(carpetas, nombre, tamano)| Fichero {
            carpetas,
            nombre,
            tamano,
        });
    (
        proptest::collection::vec(fichero, 1..24),
        proptest::option::of((5usize..60, 1usize..60)),
    )
        .prop_map(|(ficheros, profunda)| Arbol { ficheros, profunda })
}

/// Crea el árbol en `raiz`. Lo que no se pueda crear (un fichero donde ya
/// hay una carpeta con ese nombre, una ruta de más de 4096 bytes…) se omite:
/// lo que cuenta es lo que quede en el origen.
fn crear(raiz: &Path, a: &Arbol) {
    std::fs::create_dir_all(raiz).expect("raíz");
    for (i, f) in a.ficheros.iter().enumerate() {
        let mut p = raiz.to_path_buf();
        for c in &f.carpetas {
            p.push(c);
        }
        if std::fs::create_dir_all(&p).is_err() {
            continue;
        }
        p.push(&f.nombre);
        if p.exists() {
            continue;
        }
        let _ = std::fs::write(&p, datos(f.tamano, i as u64));
    }
    if let Some((niveles, largo)) = a.profunda {
        let mut p = raiz.to_path_buf();
        for i in 0..niveles {
            let siguiente = p.join(format!("{i:02}{}", "p".repeat(largo)));
            if siguiente.as_os_str().len() > 3800 {
                break;
            }
            p = siguiente;
        }
        if std::fs::create_dir_all(&p).is_ok() {
            let _ = std::fs::write(p.join("hoja.txt"), b"en lo hondo");
        }
    }
}

// ---- destinos ----

#[derive(Debug, Clone, Copy)]
enum Destino {
    /// Motor nativo, destino real.
    Nativo,
    /// Dobles `pruebas` con reglas de NTFS en el destino (otro volumen).
    NtfsSimulado,
}

fn volumen_ntfs() -> InfoVolumen {
    let mut v = SistemaStd::volumen_generico(9_001);
    v.tipo = TipoSistemaFicheros::Ntfs;
    v.reglas = ReglasNombres::para(&v.tipo);
    v
}

fn motor(destino: Destino, d: &Path) -> Motor {
    match destino {
        Destino::Nativo => Motor::nuevo(),
        Destino::NtfsSimulado => Motor::con(
            Arc::new(BackendStd::nuevo()),
            Arc::new(SistemaStd::nuevo().con_volumen(d, volumen_ntfs())),
        ),
    }
}

/// Copia o mueve `a` y comprueba la propiedad. Devuelve el informe de lo que
/// no se pudo copiar para que el caso falle con detalle.
fn comprobar(a: &Arbol, destino: Destino, operacion: Operacion) -> Result<(), TestCaseError> {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
    crear(&o, a);
    std::fs::create_dir_all(&d).expect("d");
    let antes = arbol(&o);
    let m = motor(destino, &d);
    let (_, r) = ejecutar(
        m.iniciar(peticion(operacion, &o, &d, opciones(&j)))
            .map_err(|e| TestCaseError::fail(format!("no inicia: {e}")))?,
    );
    let inf = r.map_err(|e| TestCaseError::fail(format!("la tarea falla: {e}")))?;
    prop_assert!(
        matches!(
            inf.resultado,
            Resultado::Completada | Resultado::CompletadaConErrores
        ),
        "resultado {:?}",
        inf.resultado
    );
    if inf.errores.is_empty() {
        prop_assert_eq!(inf.resultado, Resultado::Completada);
    }
    match operacion {
        Operacion::Copiar => {
            destino_fiel(&antes, &o, &d.join("o"), &inf).map_err(TestCaseError::fail)?;
            // Copiar no toca el origen.
            prop_assert_eq!(&antes, &arbol(&o), "el origen cambió al copiar");
        }
        _ => mover_sin_perdidas(&antes, &o, &d.join("o"), &inf)?,
    }
    // Sin errores, el diario se borra; con errores, no queda como pendiente.
    let pend = copyza_core::pendientes(Some(&j)).expect("pendientes");
    prop_assert!(pend.is_empty(), "queda una tarea pendiente: {pend:?}");
    Ok(())
}

/// Al mover: cada fichero está entero en el destino o sigue entero en el
/// origen, y si sigue en el origen un error lo explica.
fn mover_sin_perdidas(
    antes: &BTreeMap<PathBuf, Nodo>,
    o: &Path,
    d: &Path,
    inf: &copyza_core::Informe,
) -> Result<(), TestCaseError> {
    let en_o = arbol(o);
    let en_d = arbol(d);
    for (rel, nodo) in antes {
        if !matches!(nodo, Nodo::Fichero { .. }) {
            continue;
        }
        let bien_d = en_d.get(rel) == Some(nodo);
        let bien_o = en_o.get(rel) == Some(nodo);
        prop_assert!(bien_d || bien_o, "PERDIDO al mover: {}", rel.display());
        if let Some(n) = en_d.get(rel) {
            prop_assert_eq!(n, nodo, "distinto en el destino: {}", rel.display());
        }
        if !bien_d {
            prop_assert!(
                error_que_explica(&inf.errores, &o.join(rel)).is_some(),
                "{} sigue en el origen sin error; errores: {:#?}",
                rel.display(),
                inf.errores
            );
        }
    }
    for rel in en_d.keys() {
        prop_assert!(
            antes.contains_key(rel),
            "sobra en el destino: {}",
            rel.display()
        );
    }
    let t: Vec<_> = temporales(d)
        .into_iter()
        .filter(|p| p.strip_prefix(d).is_ok_and(|r| !antes.contains_key(r)))
        .collect();
    prop_assert!(t.is_empty(), "temporales: {t:?}");
    Ok(())
}

fn config() -> ProptestConfig {
    ProptestConfig {
        cases: 24,
        failure_persistence: None,
        ..ProptestConfig::default()
    }
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn copiar_nativo_rutas_raras(a in arbol_raro()) {
        comprobar(&a, Destino::Nativo, Operacion::Copiar)?;
    }

    #[test]
    fn copiar_hacia_ntfs_simulado(a in arbol_raro()) {
        comprobar(&a, Destino::NtfsSimulado, Operacion::Copiar)?;
    }

    #[test]
    fn mover_nativo_rutas_raras(a in arbol_raro()) {
        comprobar(&a, Destino::Nativo, Operacion::Mover)?;
    }

    #[test]
    fn mover_hacia_ntfs_simulado(a in arbol_raro()) {
        comprobar(&a, Destino::NtfsSimulado, Operacion::Mover)?;
    }
}

// ---- casos fijos ----

/// Todos los nombres difíciles a la vez, en la raíz y en una subcarpeta.
#[test]
fn todos_los_nombres_dificiles_juntos() {
    let ficheros = nombres_dificiles()
        .into_iter()
        .enumerate()
        .flat_map(|(i, n)| {
            [
                Fichero {
                    carpetas: vec![],
                    nombre: n.clone(),
                    tamano: i * 7,
                },
                Fichero {
                    carpetas: vec![n.clone()],
                    nombre: OsString::from("dentro"),
                    tamano: i,
                },
            ]
        })
        .collect();
    let a = Arbol {
        ficheros,
        profunda: Some((40, 50)),
    };
    for destino in [Destino::Nativo, Destino::NtfsSimulado] {
        for op in [Operacion::Copiar, Operacion::Mover] {
            if let Err(e) = comprobar(&a, destino, op) {
                panic!("{destino:?} {op:?}: {e}");
            }
        }
    }
}

/// Ficheros «._*» que no se mueven y se quedan solos en su carpeta de origen.
/// El `rmdir` de macOS los toma por AppleDouble huérfanos y los borra con la
/// carpeta: la proptest `mover_hacia_ntfs_simulado` lo encontró con un único
/// fichero «._ » (el espacio final no vale en NTFS). Tienen que seguir en el
/// origen con su error. Fuera de Windows: allí el origen no puede tener esos
/// nombres.
#[cfg(unix)]
#[test]
fn mover_no_pierde_los_appledouble_que_quedan_en_el_origen() {
    let fichero = |carpetas: &[&str], nombre: &str, tamano| Fichero {
        carpetas: carpetas.iter().map(OsString::from).collect(),
        nombre: OsString::from(nombre),
        tamano,
    };
    let casos = [
        // El caso mínimo de la CI (macos-arm64).
        vec![fichero(&[], "._ ", 0)],
        // Con hermanos que sí se mueven y en subcarpetas.
        vec![
            fichero(&[], "._fin.", 10),
            fichero(&[], "bien", 5),
            fichero(&["sub"], "._dos:puntos", 70),
            fichero(&["sub"], "fin", 3),
            fichero(&["sub", "honda"], "._CON", 1),
            fichero(&["sub", "honda"], "._ ", 2),
        ],
    ];
    for ficheros in casos {
        let a = Arbol {
            ficheros,
            profunda: None,
        };
        if let Err(e) = comprobar(&a, Destino::NtfsSimulado, Operacion::Mover) {
            panic!("{a:?}: {e}");
        }
    }
}

/// Lo mismo con el motor nativo: un «._x» que se salta por conflicto se queda
/// solo en su carpeta de origen y no se puede borrar con ella.
#[test]
fn mover_nativo_no_pierde_un_appledouble_saltado() {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
    escribir(&o.join("sub").join("._x"), b"del usuario");
    escribir(&o.join("sub").join("x"), b"se mueve");
    escribir(&d.join("o").join("sub").join("._x"), b"otro distinto");
    let mut op = opciones(&j);
    op.conflictos.si_difieren = Resolucion::Saltar;
    let (_, r) = ejecutar(
        Motor::nuevo()
            .iniciar(peticion(Operacion::Mover, &o, &d, op))
            .expect("inicia"),
    );
    r.expect("informe");
    assert_eq!(
        std::fs::read(o.join("sub").join("._x")).expect("el saltado sigue en el origen"),
        b"del usuario"
    );
    assert_eq!(
        std::fs::read(d.join("o").join("sub").join("._x")).expect("destino"),
        b"otro distinto"
    );
    assert_eq!(
        std::fs::read(d.join("o").join("sub").join("x")).expect("movido"),
        b"se mueve"
    );
    assert!(!o.join("sub").join("x").exists());
}

/// Hacia NTFS, los nombres inválidos dan un error `nombre_invalido` y las
/// colisiones de mayúsculas `colision_mayusculas`: no se copian a medias.
/// Solo en Unix con un origen que distingue mayúsculas: un origen de
/// Windows no puede tener esos nombres, y en APFS (macOS, sin distinguir
/// mayúsculas) `Foto.JPG` y `foto.jpg` son el mismo fichero.
#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn ntfs_simulado_explica_cada_nombre_invalido() {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
    for n in [
        "CON",
        "fin.",
        "fin ",
        "dos:puntos",
        "Foto.JPG",
        "foto.jpg",
        "bien",
    ] {
        escribir(&o.join(n), n.as_bytes());
    }
    std::fs::create_dir_all(&d).expect("d");
    let (_, r) = ejecutar(
        motor(Destino::NtfsSimulado, &d)
            .iniciar(peticion(Operacion::Copiar, &o, &d, opciones(&j)))
            .expect("inicia"),
    );
    let inf = r.expect("informe");
    let mut tipos: Vec<_> = inf.errores.iter().map(|e| e.tipo).collect();
    tipos.sort_by_key(|t| format!("{t:?}"));
    assert_eq!(
        tipos,
        [
            copyza_core::TipoError::ColisionMayusculas,
            copyza_core::TipoError::NombreInvalido,
            copyza_core::TipoError::NombreInvalido,
            copyza_core::TipoError::NombreInvalido,
            copyza_core::TipoError::NombreInvalido,
        ],
        "{:#?}",
        inf.errores
    );
    assert!(
        inf.errores
            .iter()
            .all(|e| e.motivo_nombre.is_some()
                || e.tipo == copyza_core::TipoError::ColisionMayusculas)
    );
    assert_eq!(inf.ficheros, 2);
    assert_eq!(std::fs::read(d.join("o/bien")).expect("bien"), b"bien");
}

/// Ruta de destino de más de 4096 bytes: error con causa, nunca a medias.
#[test]
fn destino_mas_largo_que_path_max() {
    let t = tempfile::tempdir().expect("tmp");
    let base = t.path();
    let mut o = base.join("o");
    // Linux: PATH_MAX = 4096. macOS: 1024, así que el origen (que se tiene
    // que poder crear) es más corto y el destino lo pasa igual.
    let largo = if cfg!(target_os = "macos") { 700 } else { 3700 };
    while o.as_os_str().len() < largo {
        o.push("c".repeat(200));
    }
    escribir(&o.join("hondo.txt"), b"muy hondo");
    let raiz_o = base.join("o");
    let mut d = base.join("d");
    for _ in 0..3 {
        d.push("d".repeat(200));
    }
    std::fs::create_dir_all(&d).expect("d");
    let j = base.join("j");
    let antes = arbol(&raiz_o);
    for destino in [Destino::Nativo, Destino::NtfsSimulado] {
        let dd = d.join(format!("{destino:?}"));
        std::fs::create_dir_all(&dd).expect("dd");
        let (_, r) = ejecutar(
            motor(destino, &dd)
                .iniciar(peticion(Operacion::Copiar, &raiz_o, &dd, opciones(&j)))
                .expect("inicia"),
        );
        let inf = r.expect("informe");
        let explicados =
            destino_fiel(&antes, &raiz_o, &dd.join("o"), &inf).unwrap_or_else(|e| panic!("{e}"));
        // En Unix no cabe (PATH_MAX); Windows admite rutas largas (`\\?\`).
        if matches!(destino, Destino::Nativo) && cfg!(unix) {
            assert!(explicados > 0, "la ruta larga no debería caber");
        }
    }
}

/// Conservar ambos con un nombre de 255 bytes: «nombre (1).ext» no cabe. Se
/// tiene que informar, no copiar con otro nombre a medias ni en silencio.
#[test]
fn conservar_ambos_con_nombre_de_255_bytes() {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
    let largo = format!("{}.txt", "n".repeat(251));
    assert_eq!(largo.len(), 255);
    escribir(&o.join(&largo), b"nuevo");
    escribir(&d.join("o").join(&largo), b"el de antes");
    let mut op = opciones(&j);
    op.conflictos.si_difieren = Resolucion::ConservarAmbos;
    let (_, r) = ejecutar(
        Motor::nuevo()
            .iniciar(peticion(Operacion::Copiar, &o, &d, op))
            .expect("inicia"),
    );
    let inf = r.expect("informe");
    let despues = arbol(&d.join("o"));
    assert_eq!(
        despues.get(Path::new(&largo)),
        Some(&nodo_fichero(b"el de antes")),
        "el existente no se toca"
    );
    let copia = despues
        .iter()
        .find(|(_, n)| **n == nodo_fichero(b"nuevo"))
        .map(|(p, _)| p.clone());
    match copia {
        Some(p) => assert!(p.as_os_str().len() <= 255, "{}", p.display()),
        None => assert!(
            error_que_explica(&inf.errores, &o.join(&largo)).is_some(),
            "el nuevo no está y nada lo explica: {inf:#?}"
        ),
    }
    assert!(temporales(&d).is_empty());
}
