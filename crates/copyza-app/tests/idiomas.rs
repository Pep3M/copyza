// SPDX-License-Identifier: GPL-3.0-or-later

//! Idiomas de la interfaz (fase3 §7.K):
//!
//! 1. **Cobertura del `.po`**: cada `@tr()` de los `.slint` tiene su
//!    traducción al inglés en `traducciones/english/LC_MESSAGES/copyza-app.po`,
//!    con los mismos huecos `{}`, y el `.po` no guarda cadenas que ya no se
//!    usan. Cero cadenas sin traducir.
//! 2. **Recorrido en inglés**: la ventana entera, con una copia de verdad
//!    (nueva copia, vista previa, detalle de la copia con la gráfica y los
//!    detalles técnicos, conflictos, salir, fin, copias sin terminar,
//!    ajustes y registro), no enseña ninguna
//!    palabra de la lista de control del español
//!    (`copyza_vista::textos::CONTROL_ESPANOL`), y todo elemento interactivo
//!    tiene nombre, en inglés y en español.

mod comun;

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use copyza_app::app::{App, Config};
use copyza_app::escritorio::{Dialogo, EscritorioFalso};
use copyza_app::{AjustesUi, HistorialUi, NuevaUi, VentanaPrincipal, al_terminar, idioma};
use copyza_core::pruebas::{BackendStd, SistemaStd};
use copyza_core::{Motor, Resolucion};
use copyza_vista::decisiones::Recordadas;
use copyza_vista::textos::parece_espanol;
use copyza_vista::{Ajustes, AlTerminar, Idioma};
use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use slint::{ComponentHandle, Global, Model, TimerMode};

// ---------------------------------------------------------------------------
// 1. Cobertura del .po
// ---------------------------------------------------------------------------

fn manifiesto() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Lee un literal de cadena de Slint que empieza en `s` (tras la comilla) y
/// devuelve su contenido y lo que queda detrás de la comilla de cierre.
fn literal(s: &str) -> (String, &str) {
    let mut out = String::new();
    let mut it = s.char_indices();
    while let Some((i, c)) = it.next() {
        match c {
            '"' => return (out, &s[i + 1..]),
            '\\' => match it.next() {
                Some((_, 'n')) => out.push('\n'),
                Some((_, 't')) => out.push('\t'),
                Some((_, otro)) => out.push(otro),
                None => break,
            },
            c => out.push(c),
        }
    }
    panic!("cadena sin cerrar: {s:.40}");
}

/// Las cadenas de cada `@tr(...)` de un `.slint`: `@tr("texto", …)`,
/// `@tr("contexto" => "texto")` y `@tr("uno" | "varios" % n)` (sin
/// contexto por defecto, como compila `build.rs`).
fn cadenas_tr(fuente: &str) -> Vec<String> {
    let mut v = Vec::new();
    let mut resto = fuente;
    while let Some(i) = resto.find("@tr(") {
        let tras = resto[i + 4..].trim_start();
        let Some(tras) = tras.strip_prefix('"') else {
            panic!("@tr sin cadena: {:.60}", &resto[i..]);
        };
        let (primera, tras) = literal(tras);
        let tras = tras.trim_start();
        let (texto, tras) = match tras.strip_prefix("=>") {
            Some(t) => match t.trim_start().strip_prefix('"') {
                Some(t) => literal(t),
                None => panic!("@tr con contexto sin texto: {:.60}", &resto[i..]),
            },
            None => (primera, tras),
        };
        v.push(texto);
        let tras = tras.trim_start();
        if let Some(t) = tras.strip_prefix('|')
            && let Some(t) = t.trim_start().strip_prefix('"')
        {
            let (plural, _) = literal(t);
            v.push(plural);
        }
        resto = tras;
    }
    v
}

/// Todas las cadenas traducibles de `ui/`.
fn cadenas_de_la_interfaz() -> BTreeSet<String> {
    let mut v = BTreeSet::new();
    let base = manifiesto().join("ui");
    for dir in [base.clone(), base.join("componentes")] {
        let Ok(l) = fs::read_dir(&dir) else {
            panic!("no se pudo leer {}", dir.display());
        };
        for e in l.flatten() {
            let p = e.path();
            if p.extension().is_some_and(|x| x == "slint") {
                let s = fs::read_to_string(&p)
                    .unwrap_or_default()
                    .replace("\r\n", "\n");
                v.extend(cadenas_tr(&s));
            }
        }
    }
    v
}

/// Lee una cadena de un `.po` (`"…"` con los escapes de C).
fn cadena_po(linea: &str) -> String {
    let l = linea.trim();
    let Some(dentro) = l.strip_prefix('"').and_then(|l| l.strip_suffix('"')) else {
        panic!("línea del .po mal formada: {l}");
    };
    literal(&format!("{dentro}\"")).0
}

/// msgid → (msgstr, difusa) de un `.po`.
fn leer_po(ruta: &Path) -> BTreeMap<String, (String, bool)> {
    let texto = match fs::read_to_string(ruta) {
        // En Windows, git lo saca con CRLF.
        Ok(t) => t.replace("\r\n", "\n"),
        Err(e) => panic!("no se pudo leer {}: {e}", ruta.display()),
    };
    let mut v = BTreeMap::new();
    for bloque in texto.split("\n\n") {
        let mut id = None::<String>;
        let mut str_ = None::<String>;
        let mut difusa = false;
        let mut actual: Option<&mut String> = None;
        for linea in bloque.lines() {
            if linea.starts_with("#,") && linea.contains("fuzzy") {
                difusa = true;
            }
            if linea.starts_with('#') {
                continue;
            }
            assert!(
                !linea.starts_with("msgctxt") && !linea.starts_with("msgid_plural"),
                "el .po no usa contextos ni plurales todavía: {linea}"
            );
            if let Some(r) = linea.strip_prefix("msgid ") {
                id = Some(cadena_po(r));
                actual = id.as_mut();
            } else if let Some(r) = linea.strip_prefix("msgstr ") {
                str_ = Some(cadena_po(r));
                actual = str_.as_mut();
            } else if linea.trim_start().starts_with('"')
                && let Some(a) = actual.as_deref_mut()
            {
                a.push_str(&cadena_po(linea));
            }
        }
        if let (Some(i), Some(s)) = (id, str_)
            && !i.is_empty()
        {
            v.insert(i, (s, difusa));
        }
    }
    v
}

#[test]
fn el_po_ingles_cubre_todas_las_cadenas() {
    let fuentes = cadenas_de_la_interfaz();
    assert!(fuentes.len() > 100, "pocas cadenas: {}", fuentes.len());
    let po = leer_po(&manifiesto().join("traducciones/english/LC_MESSAGES/copyza-app.po"));
    let mut sin_traducir = Vec::new();
    for c in &fuentes {
        match po.get(c) {
            Some((t, false)) if !t.is_empty() => {
                assert_eq!(
                    c.matches("{}").count(),
                    t.matches("{}").count(),
                    "«{c}» → «{t}»: no tienen los mismos huecos"
                );
                if let Some(p) = parece_espanol(t) {
                    panic!("«{c}» → «{t}»: el inglés tiene «{p}»");
                }
            }
            _ => sin_traducir.push(c.clone()),
        }
    }
    assert!(
        sin_traducir.is_empty(),
        "{} cadenas sin traducir al inglés (regenerar el .po con slint-tr-extractor y msgmerge, ver src/idioma.rs):\n{}",
        sin_traducir.len(),
        sin_traducir.join("\n")
    );
    let sobran: Vec<&String> = po.keys().filter(|k| !fuentes.contains(*k)).collect();
    assert!(
        sobran.is_empty(),
        "el .po tiene cadenas que ya no usa ningún .slint: {sobran:?}"
    );
}

#[test]
fn el_lector_de_cadenas_entiende_las_formas_de_tr() {
    let s = r#"a: @tr("Hola {}", x); b: @tr("ctx" => "Con \"comillas\""); c: @tr("un fichero" | "{n} ficheros" % n);"#;
    assert_eq!(
        cadenas_tr(s),
        ["Hola {}", "Con \"comillas\"", "un fichero", "{n} ficheros"]
    );
}

// ---------------------------------------------------------------------------
// 2. Recorrido de la ventana en inglés
// ---------------------------------------------------------------------------

const PLAZO: Duration = Duration::from_secs(60);

/// Corre el bucle de eventos hasta que `paso` diga que sí o pase el plazo.
fn correr(
    ui: &VentanaPrincipal,
    mut paso: impl FnMut(&VentanaPrincipal) -> bool + 'static,
) -> bool {
    let hecho = Rc::new(Cell::new(false));
    let inicio = Instant::now();
    let reloj = slint::Timer::default();
    let debil = ui.as_weak();
    let h = hecho.clone();
    reloj.start(TimerMode::Repeated, Duration::from_millis(10), move || {
        let Some(ui) = debil.upgrade() else {
            let _ = slint::quit_event_loop();
            return;
        };
        if paso(&ui) {
            h.set(true);
            let _ = slint::quit_event_loop();
        } else if inicio.elapsed() > PLAZO {
            let _ = slint::quit_event_loop();
        }
    });
    // Una salida pendiente de una vuelta anterior (el reloj puede pedir
    // salir dos veces antes de que el bucle pare) termina el bucle en el
    // acto: se vuelve a entrar hasta que el paso diga que sí o pase el plazo.
    loop {
        if let Err(e) = slint::run_event_loop() {
            panic!("bucle de eventos: {e}");
        }
        if hecho.get() || inicio.elapsed() > PLAZO {
            break;
        }
    }
    reloj.stop();
    hecho.get()
}

/// Lo que puede leer o ver el usuario de cada elemento visible.
fn textos_visibles(ui: &VentanaPrincipal) -> Vec<String> {
    let mut v = Vec::new();
    for e in comun::con_rol(ui) {
        for t in [
            e.accessible_label(),
            e.accessible_value(),
            e.accessible_description(),
            e.accessible_placeholder_text(),
        ]
        .into_iter()
        .flatten()
        {
            if !t.is_empty() {
                v.push(t.to_string());
            }
        }
    }
    v
}

/// Roles que el usuario puede activar o editar.
const INTERACTIVOS: [AccessibleRole; 10] = [
    AccessibleRole::Button,
    AccessibleRole::Checkbox,
    AccessibleRole::Combobox,
    AccessibleRole::Slider,
    AccessibleRole::Spinbox,
    AccessibleRole::Switch,
    AccessibleRole::Tab,
    AccessibleRole::TextInput,
    AccessibleRole::ListItem,
    AccessibleRole::Image,
];

/// Un identificador de tarea: 16 cifras hexadecimales (como lo escribe
/// `ventana::id_texto`).
fn es_id_hex(w: &str) -> bool {
    w.len() == 16 && w.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Comprueba una pantalla: nada en español y todo lo interactivo con nombre.
fn revisar(ui: &VentanaPrincipal, pantalla: &str, vistas: &mut usize) {
    let textos = textos_visibles(ui);
    assert!(!textos.is_empty(), "{pantalla}: no se ve nada");
    for t in &textos {
        // Las rutas son datos, no texto de la interfaz (y el temporal tiene
        // letras al azar: «.tmpJQ2h1y» da una «y» suelta). El identificador
        // de una tarea (16 cifras hexadecimales al azar) también: con
        // «46de10b40040bcde» salía un «de» (run 51144654362).
        let sin_rutas: Vec<&str> = t
            .split_whitespace()
            .filter(|w| !w.contains(['/', '\\']))
            .filter(|w| !es_id_hex(w))
            .collect();
        if let Some(p) = parece_espanol(&sin_rutas.join(" ")) {
            panic!("{pantalla}: «{t}» tiene «{p}» (lista de control del español)");
        }
    }
    sin_nombre(ui, pantalla);
    *vistas += textos.len();
}

/// Todo elemento con rol interactivo tiene nombre accesible.
fn sin_nombre(ui: &VentanaPrincipal, pantalla: &str) {
    for rol in INTERACTIVOS {
        for e in ElementQuery::from_root(ui)
            .match_descendants()
            .match_accessible_role(rol)
            .find_all()
        {
            let nombre = e.accessible_label().unwrap_or_default();
            assert!(
                !nombre.trim().is_empty(),
                "{pantalla}: un elemento con rol {rol:?} no tiene nombre ({:?}, {:?})",
                e.type_name(),
                e.id()
            );
        }
    }
}

fn pulsar(ui: &VentanaPrincipal, nombre: &str) {
    match ElementQuery::from_root(ui)
        .match_descendants()
        .match_accessible_label(nombre)
        .match_accessible_role(AccessibleRole::Button)
        .find_first()
    {
        Some(b) => b.invoke_accessible_default_action(),
        None => panic!("no está el botón «{nombre}»"),
    }
}

/// El primer botón cuyo nombre empieza por `prefijo`.
fn pulsar_empieza(ui: &VentanaPrincipal, prefijo: &str) {
    let b = ElementQuery::from_root(ui)
        .match_descendants()
        .match_accessible_role(AccessibleRole::Button)
        .match_predicate({
            let p = prefijo.to_owned();
            move |e: &ElementHandle| e.accessible_label().is_some_and(|l| l.starts_with(&p))
        })
        .find_first();
    match b {
        Some(b) => b.invoke_accessible_default_action(),
        None => panic!("no hay ningún botón «{prefijo}…»"),
    }
}

fn escribir(p: &Path, datos: &[u8]) {
    if let Some(c) = p.parent() {
        fs::create_dir_all(c).expect("carpeta");
    }
    fs::write(p, datos).expect("escribir");
}

/// Orígenes con ficheros nuevos y tres que chocan con el destino.
fn escenario(t: &Path) -> (PathBuf, PathBuf) {
    let origen = t.join("photos");
    let destino = t.join("backup");
    for i in 0..8u8 {
        escribir(
            &origen.join(format!("new/n{i}.bin")),
            &vec![i; 1000 + usize::from(i)],
        );
    }
    for i in 0..3u8 {
        let rel = format!("clash/c{i}.bin");
        escribir(&origen.join(&rel), &vec![i; 3000]);
        escribir(&destino.join("photos").join(&rel), &[i + 100; 10]);
    }
    (origen, destino)
}

fn config(t: &Path, origen: PathBuf, destino: PathBuf, idioma: Idioma) -> Config {
    let mut c = Config::con_ajustes(Ajustes {
        conflictos: Resolucion::Preguntar,
        // Un perfil, para que la nueva copia y los ajustes lo enseñen.
        // Lento (1 kB/s): con él, la segunda copia aún va por la mitad
        // cuando se cancela, por rápida que sea la máquina.
        perfiles: vec![copyza_vista::Perfil {
            limite_bytes_s: Some(1000),
            ..copyza_vista::Perfil::nuevo("Photos")
        }],
        ..Ajustes::default()
    });
    c.motor = Arc::new(|| Motor::con(Arc::new(BackendStd::nuevo()), Arc::new(SistemaStd::nuevo())));
    c.carpeta_diarios = Some(t.join("diarios"));
    c.carpeta_eventos = Some(t.join("eventos"));
    c.idioma = idioma;
    c.recordadas = Recordadas::nueva(Some(t.join("config").join("ajustes.json")));
    c.elegir = Some(Arc::new(move |d, respuesta| {
        respuesta(Some(vec![match d {
            Dialogo::Destino => destino.clone(),
            _ => origen.clone(),
        }]));
    }));
    c
}

/// La tarjeta de la primera tarea, si la hay.
fn tarjeta(ui: &VentanaPrincipal) -> Option<copyza_app::TarjetaUi> {
    ui.get_tarjetas().row_data(0)
}

#[test]
fn la_ventana_en_ingles_no_tiene_espanol() {
    i_slint_backend_testing::init_integration_test_with_system_time();
    let t = tempfile::tempdir().expect("tmp");
    let (origen, destino) = escenario(t.path());

    let ui = VentanaPrincipal::new().expect("ventana");
    ui.window().set_size(slint::LogicalSize::new(640.0, 2400.0));
    ui.show().expect("mostrar");
    // Lo mismo que hace `ejecutar`: Rust y Slint en el mismo idioma.
    let cfg = config(t.path(), origen, destino.clone(), Idioma::En);
    idioma::aplicar(cfg.idioma).expect("traducción inglesa empaquetada");
    let app = App::conectar(&ui, cfg).expect("conectar");
    al_terminar::conectar(
        &ui,
        Arc::new(EscritorioFalso::nuevo()),
        AlTerminar::Notificar,
        Idioma::En,
        al_terminar::Modo::EnElActo,
    );
    let mut vistas = 0;

    // Ventana vacía.
    revisar(&ui, "ventana vacía", &mut vistas);
    // Una cadena de Slint, traducida.
    comun::uno(&ui, "Log", AccessibleRole::Tab);

    // Nueva copia y vista previa (con sus tres listas).
    pulsar(&ui, "Open files to copy");
    pulsar(&ui, "Choose the destination folder");
    revisar(&ui, "nueva copia", &mut vistas);
    let g = NuevaUi::get(&ui);
    pulsar(&ui, "Preview");
    assert!(
        correr(&ui, |ui| NuevaUi::get(ui).get_estado_previa() >= 2),
        "la vista previa no terminó"
    );
    for lista in 0..3 {
        g.set_lista_previa(lista);
        revisar(&ui, &format!("vista previa, lista {lista}"), &mut vistas);
    }

    // La copia: los tres conflictos esperan decisión.
    pulsar(&ui, "Start copying");
    assert!(
        correr(&ui, |ui| tarjeta(ui).is_some_and(
            |t| t.conflictos == 3 && t.estado.contains("Waiting")
        )),
        "la copia no llegó a esperar decisiones: {:?}",
        tarjeta(&ui).map(|t| t.estado)
    );
    // El detalle: con la gráfica (se abre así por defecto), con los
    // detalles técnicos y sin la gráfica.
    revisar(&ui, "detalle con la gráfica", &mut vistas);
    pulsar(&ui, "Technical details");
    revisar(&ui, "detalle con los detalles técnicos", &mut vistas);
    pulsar(&ui, "Speed chart");
    revisar(&ui, "detalle sin la gráfica", &mut vistas);
    // --- R4: el detalle con la cola ---
    pulsar(&ui, "Queue of this copy");
    assert!(
        correr(&ui, |ui| copyza_app::ColaUi::get(ui).get_hay_datos()),
        "la cola no llegó"
    );
    revisar(&ui, "detalle con la cola", &mut vistas);
    pulsar(&ui, "Queue of this copy");
    // --- fin R4 ---
    // La región viva dijo que hay conflictos.
    assert!(
        ui.get_anuncio().contains("conflicts await your decision"),
        "{}",
        ui.get_anuncio()
    );
    ui.set_confirmar_salida(true);
    revisar(&ui, "confirmar salida", &mut vistas);
    ui.set_confirmar_salida(false);

    // Panel de conflictos.
    pulsar_empieza(&ui, "Decide conflicts");
    revisar(&ui, "panel de conflictos", &mut vistas);
    pulsar(&ui, "Skip all");
    assert!(
        correr(&ui, |ui| tarjeta(ui).is_some_and(|t| t.terminada)),
        "la copia no terminó"
    );
    revisar(&ui, "copia terminada", &mut vistas);
    assert!(
        ui.get_anuncio().starts_with("Copy to “backup”: completed"),
        "{}",
        ui.get_anuncio()
    );

    // Una copia sin terminar de otra sesión: se cancela una y se recarga.
    pulsar_empieza(&ui, "Close this copy");
    // A un destino vacío (sin conflictos que esperar) y con el perfil lento.
    fs::remove_dir_all(&destino).expect("vaciar el destino");
    g.invoke_abrir(false, 0);
    pulsar(&ui, "Choose the destination folder");
    pulsar(&ui, "Profile: Photos");
    pulsar(&ui, "Start copying");
    // La tarjeta nueva, no la anterior que aún se está quitando: espera a
    // que haya un «Cancel».
    let _ = correr(&ui, |ui| {
        ElementQuery::from_root(ui)
            .match_accessible_label("Cancel")
            .match_accessible_role(AccessibleRole::Button)
            .find_first()
            .is_some()
    });
    pulsar(&ui, "Cancel");
    assert!(
        correr(&ui, |ui| tarjeta(ui).is_some_and(|t| t.terminada)),
        "la cancelación no terminó"
    );
    app.cargar_pendientes();
    let _ = correr(&ui, |ui| ui.get_pendientes().row_count() > 0);
    revisar(&ui, "copias sin terminar", &mut vistas);

    // Ajustes (paquete J), con el editor de perfiles abierto.
    ui.invoke_abrir_ajustes();
    comun::uno(&ui, "Settings", AccessibleRole::Groupbox);
    comun::uno(&ui, "Language: English", AccessibleRole::Button);
    // --- R7: cada sección de la pestaña Ajustes ---
    for s in [
        "General",
        "Copy",
        "Small files",
        "Profiles",
        "Favorite destinations",
        "Copy log",
    ] {
        comun::uno(&ui, s, AccessibleRole::Tab).invoke_accessible_default_action();
        if s == "Profiles" {
            pulsar(&ui, "New profile");
        }
        revisar(&ui, &format!("ajustes: {s}"), &mut vistas);
    }
    // --- fin R7 ---
    pulsar(&ui, "Close the settings");

    // Registro: lista y detalle.
    comun::uno(&ui, "Log", AccessibleRole::Tab).invoke_accessible_default_action();
    assert!(
        correr(&ui, |ui| HistorialUi::get(ui).get_filas().row_count() > 0),
        "el historial no cargó"
    );
    revisar(&ui, "historial", &mut vistas);
    let clave = HistorialUi::get(&ui)
        .get_filas()
        .row_data(0)
        .map(|f| f.clave)
        .unwrap_or_default();
    HistorialUi::get(&ui).invoke_elegir(clave);
    let _ = correr(&ui, |ui| {
        !HistorialUi::get(ui).get_detalle_titulo().is_empty()
    });
    revisar(&ui, "detalle del historial", &mut vistas);

    assert!(vistas > 200, "el recorrido vio pocos textos: {vistas}");
    app.cerrar();
    drop(ui);
}

#[test]
fn en_espanol_todo_lo_interactivo_tambien_tiene_nombre() {
    let ui = comun::ventana();
    ui.window().set_size(slint::LogicalSize::new(640.0, 2400.0));
    comun::mostrar(&ui);
    idioma::aplicar(Idioma::Es).expect("idioma original");
    comun::uno(&ui, "Registro", AccessibleRole::Tab);
    sin_nombre(&ui, "ventana vacía");
    NuevaUi::get(&ui).set_abierta(true);
    sin_nombre(&ui, "nueva copia");
    comun::uno(&ui, "Cerrar la nueva copia", AccessibleRole::Button);
    NuevaUi::get(&ui).set_abierta(false);
    AjustesUi::get(&ui).set_abierto(true);
    sin_nombre(&ui, "ajustes");
    comun::uno(&ui, "Idioma: inglés", AccessibleRole::Button);
}
