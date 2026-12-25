// SPDX-License-Identifier: GPL-3.0-or-later

//! Instalar y quitar los menús de ficheros (Linux y macOS) en un `HOME`
//! temporal: lo que se pone sale bien formado y `quitar` deja el árbol
//! exactamente como estaba, con lo del usuario intacto (fase4 §8).
//!
//! Solo en Unix: las rutas de ejemplo son de Unix, y en Windows estos menús no
//! se usan (lo de Windows está en `explorador.rs`; la orden entera se prueba
//! también en Windows en `copyza-cli/tests/integrar.rs`).

#![cfg(unix)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use copyza_shell::{Entorno, Estado, Gestor, MARCA, Opciones, estado, instalar, quitar};

const ARCHIVOS: [Gestor; 6] = [
    Gestor::Escritorio,
    Gestor::Nautilus,
    Gestor::Dolphin,
    Gestor::Thunar,
    Gestor::Nemo,
    Gestor::Finder,
];

/// Todo el árbol: ruta relativa → contenido (las carpetas, con `None`) y, en
/// Unix, el modo.
fn foto(raiz: &Path) -> BTreeMap<PathBuf, (Option<Vec<u8>>, u32)> {
    let mut m = BTreeMap::new();
    let mut pendientes = vec![raiz.to_path_buf()];
    while let Some(d) = pendientes.pop() {
        for e in std::fs::read_dir(&d).expect("leer carpeta") {
            let e = e.expect("entrada");
            let p = e.path();
            let meta = e.metadata().expect("metadatos");
            #[cfg(unix)]
            let modo = std::os::unix::fs::PermissionsExt::mode(&meta.permissions());
            #[cfg(not(unix))]
            let modo = 0;
            let rel = p.strip_prefix(raiz).expect("dentro").to_path_buf();
            if meta.is_dir() {
                m.insert(rel, (None, modo));
                pendientes.push(p);
            } else {
                m.insert(rel, (Some(std::fs::read(&p).expect("leer")), modo));
            }
        }
    }
    m
}

fn entorno(raiz: &Path) -> Entorno {
    Entorno::de_pruebas(raiz, PathBuf::from("/opt/Mis programas/copyza-app"))
}

fn poner(ruta: &Path, texto: &str) {
    std::fs::create_dir_all(ruta.parent().expect("padre")).expect("carpeta");
    std::fs::write(ruta, texto).expect("escribir");
}

/// `uca.xml` del sistema, como el que trae Thunar.
const UCA_SISTEMA: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<actions>\n<action>\n\t<icon>utilities-terminal</icon>\n\t<name>Open Terminal Here</name>\n\t<unique-id>1-1</unique-id>\n\t<command>exo-open --working-directory %f --launch TerminalEmulator</command>\n\t<description>Example for a custom action</description>\n\t<patterns>*</patterns>\n\t<startup-notify/>\n\t<directories/>\n</action>\n</actions>\n";

#[test]
fn en_un_home_vacio_quitar_no_deja_nada() {
    let t = tempfile::tempdir().expect("tmp");
    let e = entorno(t.path());
    std::fs::create_dir_all(&e.home).expect("home");
    let antes = foto(t.path());
    for g in ARCHIVOS {
        assert_eq!(estado(&e, g).expect("estado").estado, Estado::No, "{g}");
        instalar(&e, g, &Opciones::default()).expect("instalar");
        assert_eq!(estado(&e, g).expect("estado").estado, Estado::Si, "{g}");
    }
    for g in ARCHIVOS {
        quitar(&e, g).expect("quitar");
        assert_eq!(estado(&e, g).expect("estado").estado, Estado::No, "{g}");
    }
    assert_eq!(foto(t.path()), antes);
}

#[test]
fn lo_del_usuario_queda_intacto() {
    let t = tempfile::tempdir().expect("tmp");
    let e = entorno(t.path());
    // Lo que ya tenía el usuario en las mismas carpetas.
    poner(
        &e.datos.join("nautilus/scripts/Mi script"),
        "#!/bin/sh\necho hola\n",
    );
    poner(
        &e.datos.join("applications/otra.desktop"),
        "[Desktop Entry]\nName=Otra\n",
    );
    poner(
        &e.datos.join("kio/servicemenus/suyo.desktop"),
        "[Desktop Entry]\nType=Service\n",
    );
    poner(
        &e.datos.join("nemo/actions/suya.nemo_action"),
        "[Nemo Action]\nName=Suya\n",
    );
    poner(
        &e.home
            .join("Library/Services/Suyo.workflow/Contents/Info.plist"),
        "<plist/>",
    );
    let uca_usuario = UCA_SISTEMA.replace("Open Terminal Here", "Mi terminal");
    poner(&e.config.join("Thunar/uca.xml"), &uca_usuario);
    // Un fichero con el nombre de uno de Copyza pero que no es suyo.
    poner(
        &e.datos.join("nemo/actions/copyza-mover.nemo_action"),
        "[Nemo Action]\nName=Mío\n",
    );
    poner(&e.config_sistema[0].join("Thunar/uca.xml"), UCA_SISTEMA);
    let antes = foto(t.path());

    for g in ARCHIVOS {
        instalar(&e, g, &Opciones::default()).expect("instalar");
        // Dos veces: no se duplica nada.
        instalar(&e, g, &Opciones::default()).expect("reinstalar");
    }
    let uca = std::fs::read_to_string(e.config.join("Thunar/uca.xml")).expect("uca");
    assert_eq!(
        uca.matches(&format!("<unique-id>{MARCA}-copiar")).count(),
        1
    );
    assert!(uca.contains("Mi terminal"));
    // El ajeno no se pisó, así que Nemo queda a medias.
    assert_eq!(
        std::fs::read_to_string(e.datos.join("nemo/actions/copyza-mover.nemo_action"))
            .expect("ajeno"),
        "[Nemo Action]\nName=Mío\n"
    );
    assert_eq!(
        estado(&e, Gestor::Nemo).expect("estado").estado,
        Estado::Parcial
    );

    for g in ARCHIVOS {
        quitar(&e, g).expect("quitar");
    }
    assert_eq!(foto(t.path()), antes);
}

#[test]
fn thunar_sin_uca_del_usuario_parte_del_del_sistema_y_lo_devuelve() {
    let t = tempfile::tempdir().expect("tmp");
    let e = entorno(t.path());
    poner(&e.config_sistema[0].join("Thunar/uca.xml"), UCA_SISTEMA);
    std::fs::create_dir_all(&e.home).expect("home");
    let antes = foto(t.path());
    instalar(&e, Gestor::Thunar, &Opciones::default()).expect("instalar");
    let uca = std::fs::read_to_string(e.config.join("Thunar/uca.xml")).expect("uca");
    // Se conserva «Abrir terminal aquí» del sistema.
    assert!(uca.contains("Open Terminal Here"), "{uca}");
    assert_eq!(uca.matches("<action>").count(), 4);
    quitar(&e, Gestor::Thunar).expect("quitar");
    assert_eq!(foto(t.path()), antes);
}

#[test]
fn thunar_reescrito_por_thunar_tambien_se_quita() {
    let t = tempfile::tempdir().expect("tmp");
    let e = entorno(t.path());
    poner(&e.config.join("Thunar/uca.xml"), UCA_SISTEMA);
    instalar(&e, Gestor::Thunar, &Opciones::default()).expect("instalar");
    // Thunar lo guarda a su manera: otra sangría y un bloque añadido después.
    let ruta = e.config.join("Thunar/uca.xml");
    let reescrito = std::fs::read_to_string(&ruta)
        .expect("uca")
        .replace('\t', "  ")
        .replace(
            "</actions>",
            "<action>\n  <name>Nueva del usuario</name>\n  <unique-id>9-9</unique-id>\n</action>\n</actions>",
        );
    std::fs::write(&ruta, reescrito).expect("escribir");
    quitar(&e, Gestor::Thunar).expect("quitar");
    let uca = std::fs::read_to_string(&ruta).expect("uca");
    assert!(!uca.contains(MARCA), "{uca}");
    assert!(uca.contains("Nueva del usuario"));
    assert!(uca.contains("Open Terminal Here"));
    assert_eq!(uca.matches("<action>").count(), 2);
}

#[test]
fn las_rutas_raras_van_bien_citadas() {
    let t = tempfile::tempdir().expect("tmp");
    let mut e = entorno(t.path());
    e.app = PathBuf::from("/opt/a b/l'x $y/100%/c\"d/copyza-app");
    for g in ARCHIVOS {
        instalar(&e, g, &Opciones::default()).expect("instalar");
    }
    let leer = |p: PathBuf| std::fs::read_to_string(p).expect("leer");
    let desktop = leer(e.datos.join("applications/copyza.desktop"));
    assert!(
        desktop.contains(r#"Exec="/opt/a b/l'x \\$y/100%%/c\\"d/copyza-app" --nueva -- %F"#),
        "{desktop}"
    );
    let script = leer(e.datos.join("nautilus/scripts/Copiar con Copyza…"));
    assert!(
        script.contains(r#"'/opt/a b/l'\''x $y/100%/c"d/copyza-app' --nueva -- "$@""#),
        "{script}"
    );
    let uca = leer(e.config.join("Thunar/uca.xml"));
    assert!(
        uca.contains("<command>&apos;/opt/a b/l&apos;\\&apos;&apos;x $y/100%%/c&quot;d/copyza-app&apos; --nueva -- %F</command>"),
        "{uca}"
    );
    // Una ruta relativa, o con un salto de línea, no se acepta.
    e.app = PathBuf::from("relativa/copyza-app");
    assert!(instalar(&e, Gestor::Nemo, &Opciones::default()).is_err());
    e.app = PathBuf::from("/a\nb/copyza-app");
    assert!(instalar(&e, Gestor::Dolphin, &Opciones::default()).is_err());
}

#[cfg(unix)]
#[test]
fn los_scripts_y_menus_de_kde_son_ejecutables() {
    use std::os::unix::fs::PermissionsExt;
    let t = tempfile::tempdir().expect("tmp");
    let e = entorno(t.path());
    instalar(&e, Gestor::Nautilus, &Opciones::default()).expect("instalar");
    instalar(&e, Gestor::Dolphin, &Opciones::default()).expect("instalar");
    for p in [
        e.datos.join("nautilus/scripts/Copiar con Copyza…"),
        e.datos.join("kio/servicemenus/copyza.desktop"),
    ] {
        let modo = std::fs::metadata(&p).expect("meta").permissions().mode();
        assert_eq!(modo & 0o111, 0o111, "{}", p.display());
    }
}

#[test]
fn con_nautilus_python_va_la_extension_y_no_los_scripts() {
    let t = tempfile::tempdir().expect("tmp");
    let mut e = entorno(t.path());
    e.nautilus_python = true;
    instalar(&e, Gestor::Nautilus, &Opciones::default()).expect("instalar");
    let py = std::fs::read_to_string(e.datos.join("nautilus-python/extensions/copyza.py"))
        .expect("extensión");
    assert!(
        py.contains(r#"APP = "/opt/Mis programas/copyza-app""#),
        "{py}"
    );
    assert!(!e.datos.join("nautilus/scripts").exists());
    quitar(&e, Gestor::Nautilus).expect("quitar");
    assert!(!e.datos.join("nautilus-python").exists());
}

/// Si hay `python3`, la extensión se compila (sin Nautilus: solo la sintaxis).
#[test]
fn la_extension_de_nautilus_es_python_valido() {
    let t = tempfile::tempdir().expect("tmp");
    let mut e = entorno(t.path());
    e.nautilus_python = true;
    e.app = PathBuf::from("/opt/a \"b\"/c'd\\e/copyza-app");
    instalar(&e, Gestor::Nautilus, &Opciones::default()).expect("instalar");
    let py = e.datos.join("nautilus-python/extensions/copyza.py");
    let Ok(salida) = std::process::Command::new("python3")
        .args([
            "-I",
            "-c",
            "import ast,sys; ast.parse(open(sys.argv[1]).read())",
        ])
        .arg(&py)
        .output()
    else {
        eprintln!("sin python3: no se comprueba la sintaxis");
        return;
    };
    assert!(
        salida.status.success(),
        "{}",
        String::from_utf8_lossy(&salida.stderr)
    );
}

#[test]
fn los_desktop_son_validos_si_hay_desktop_file_validate() {
    let t = tempfile::tempdir().expect("tmp");
    let e = entorno(t.path());
    instalar(&e, Gestor::Escritorio, &Opciones::default()).expect("instalar");
    let Ok(salida) = std::process::Command::new("desktop-file-validate")
        .arg(e.datos.join("applications/copyza.desktop"))
        .output()
    else {
        eprintln!("sin desktop-file-validate: no se comprueba");
        return;
    };
    assert!(
        salida.status.success(),
        "{}{}",
        String::from_utf8_lossy(&salida.stdout),
        String::from_utf8_lossy(&salida.stderr)
    );
}

/// En macOS, `plutil` valida las listas de propiedades de los servicios y del
/// paquete, y Automator ejecuta de verdad el flujo: el script recibe las
/// rutas como argumentos.
#[cfg(target_os = "macos")]
#[test]
fn los_servicios_de_finder_son_validos_y_se_ejecutan() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    let t = tempfile::tempdir().expect("tmp");
    let mut e = entorno(t.path());
    // Un `copyza-app` falso que apunta sus argumentos.
    let anotados = t.path().join("argumentos.txt");
    let falso = t.path().join("copyza app falso");
    std::fs::write(
        &falso,
        format!(
            "#!/bin/sh\nfor a in \"$@\"; do echo \"$a\"; done > '{}'\n",
            anotados.display()
        ),
    )
    .expect("falso");
    std::fs::set_permissions(&falso, std::fs::Permissions::from_mode(0o755)).expect("modo");
    e.app = falso;
    instalar(&e, Gestor::Finder, &Opciones::default()).expect("instalar");
    let servicios = e.home.join("Library/Services");
    let mut flujos = Vec::new();
    for d in std::fs::read_dir(&servicios).expect("servicios") {
        let d = d.expect("entrada").path();
        for f in ["Contents/Info.plist", "Contents/document.wflow"] {
            let s = std::process::Command::new("plutil")
                .arg("-lint")
                .arg(d.join(f))
                .output()
                .expect("plutil");
            assert!(s.status.success(), "{}", String::from_utf8_lossy(&s.stdout));
        }
        flujos.push(d);
    }
    assert_eq!(flujos.len(), 3);
    let paquete = t.path().join("Info.plist");
    std::fs::write(&paquete, copyza_shell::info_plist_paquete("0.0.0")).expect("plist");
    let s = std::process::Command::new("plutil")
        .arg("-lint")
        .arg(&paquete)
        .output()
        .expect("plutil");
    assert!(s.status.success(), "{}", String::from_utf8_lossy(&s.stdout));

    // Automator ejecuta «Copiar con Copyza…» con una ruta de entrada.
    let copiar = servicios.join("Copiar con Copyza….workflow");
    let mut hijo = std::process::Command::new("automator")
        .arg("-i")
        .arg("/tmp/con espacio")
        .arg(&copiar)
        .spawn()
        .expect("automator");
    let inicio = Instant::now();
    let estado = loop {
        if let Some(s) = hijo.try_wait().expect("esperar") {
            break Some(s);
        }
        if inicio.elapsed() > Duration::from_secs(120) {
            let _ = hijo.kill();
            let _ = hijo.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    let estado = estado.expect("automator no terminó en 2 minutos");
    assert!(estado.success(), "automator: {estado}");
    // El script va en segundo plano: puede tardar un momento en escribir.
    let inicio = Instant::now();
    let texto = loop {
        let t = std::fs::read_to_string(&anotados).unwrap_or_default();
        if t.lines().count() >= 3 || inicio.elapsed() > Duration::from_secs(20) {
            break t;
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    assert_eq!(texto, "--nueva\n--\n/tmp/con espacio\n");
}
