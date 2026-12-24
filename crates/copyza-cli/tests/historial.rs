// SPDX-License-Identifier: GPL-3.0-or-later

//! `copyza historial` (fase3 §3.4 y §7.I): las copias de la CLI salen en el
//! historial que lee la GUI y las de la GUI (el motor en el mismo proceso,
//! como lo lanza `copyza-app`) salen en `copyza historial`.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;

use copyza_core::pruebas::{BackendStd, SistemaStd};
use copyza_core::{
    Destino, EntradaHistorial, Historial, InformeExportado, Motor, Opciones, Operacion, Peticion,
    Resultado,
};

fn copyza(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_copyza"))
        .args(args)
        .env("NO_COLOR", "1")
        .output()
        .expect("no se pudo lanzar copyza")
}

#[track_caller]
fn bien(out: &Output) -> String {
    assert_eq!(
        out.status.code(),
        Some(0),
        "--- stdout ---\n{}\n--- stderr ---\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn sembrar(raiz: &Path, n: usize) {
    std::fs::create_dir_all(raiz.join("sub")).expect("carpeta");
    for i in 0..n {
        std::fs::write(raiz.join(format!("sub/f{i}.txt")), format!("dato {i}")).expect("escribir");
    }
}

fn json_lineas(texto: &str) -> Vec<EntradaHistorial> {
    texto
        .lines()
        .map(|l| serde_json::from_str(l).expect("entrada JSON"))
        .collect()
}

/// Lo que hace la GUI: el motor en el mismo proceso, con la carpeta de
/// diarios de siempre (aquí, la del test).
fn copia_como_la_gui(origen: &Path, destino: &Path, diarios: &Path) {
    let motor = Motor::con(Arc::new(BackendStd::nuevo()), Arc::new(SistemaStd::nuevo()));
    let tarea = motor
        .iniciar(Peticion {
            operacion: Operacion::Copiar,
            origenes: vec![origen.to_path_buf()],
            destino: Destino::Carpeta(destino.to_path_buf()),
            opciones: Opciones {
                carpeta_diarios: Some(diarios.to_path_buf()),
                ..Opciones::default()
            },
        })
        .expect("iniciar");
    for _ in tarea.eventos().iter() {}
    let informe = tarea.esperar().expect("informe");
    assert_eq!(informe.resultado, Resultado::Completada);
}

fn temporal() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("historial-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .expect("temporal")
}

#[test]
fn las_copias_de_la_cli_y_de_la_gui_salen_en_los_dos_lados() {
    let t = temporal();
    let r = |x: &str| -> PathBuf { t.path().join(x) };
    let j = s(&r("diarios"));
    sembrar(&r("Fotos"), 3);
    sembrar(&r("Música"), 2);

    // Vacío.
    let out = bien(&copyza(&["historial", "--diarios", &j]));
    assert!(out.contains("No hay ninguna copia"), "{out}");

    // Copia desde la CLI.
    bien(&copyza(&[
        "cp",
        "--diarios",
        &j,
        &s(&r("Fotos")),
        &s(&r("usb")),
    ]));
    // Copia «desde la GUI».
    copia_como_la_gui(&r("Música"), &r("nas"), &r("diarios"));

    // La CLI ve las dos.
    let todas = json_lineas(&bien(&copyza(&["historial", "--diarios", &j, "--json"])));
    assert_eq!(todas.len(), 2);
    assert_eq!(
        todas[0].peticion.origenes[0].0,
        r("Música"),
        "la más reciente primero"
    );
    assert_eq!(todas[1].peticion.origenes[0].0, r("Fotos"));
    assert_eq!(todas[1].informe.ficheros, 3);

    // La GUI (que carga el historial con la misma API) ve las dos.
    let gui = Historial::para_diarios(Some(&r("diarios")))
        .expect("historial")
        .cargar()
        .expect("cargar");
    assert_eq!(gui.entradas(), todas.as_slice());

    // Búsqueda por texto, sin distinguir mayúsculas, y por resultado.
    let fotos = json_lineas(&bien(&copyza(&[
        "historial",
        "--diarios",
        &j,
        "--json",
        "FOTOS",
    ])));
    assert_eq!(fotos.len(), 1);
    assert_eq!(fotos[0].peticion.destino.0, r("usb"));
    let ninguna = json_lineas(&bien(&copyza(&[
        "historial",
        "--diarios",
        &j,
        "--json",
        "--resultado",
        "fallida",
    ])));
    assert!(ninguna.is_empty());
    let hoy = json_lineas(&bien(&copyza(&[
        "historial",
        "--diarios",
        &j,
        "--json",
        "--desde",
        "2020-01-01",
        "-n",
        "1",
    ])));
    assert_eq!(hoy.len(), 1);

    // Texto para personas.
    let texto = bien(&copyza(&["historial", "--diarios", &j, "música"]));
    assert!(texto.contains("completada"), "{texto}");
    assert!(texto.contains("copiar"), "{texto}");
    assert!(texto.contains(&todas[0].informe.id_tarea), "{texto}");
    assert!(!texto.contains("Fotos"), "{texto}");

    // Informe completo en JSON por el principio del id: el mismo Informe.
    let id = &todas[1].informe.id_tarea;
    let informe: InformeExportado = serde_json::from_str(&bien(&copyza(&[
        "historial",
        "--diarios",
        &j,
        "--informe",
        &id[..8],
    ])))
    .expect("informe JSON");
    assert_eq!(informe.informe, todas[1].informe);

    // Exportar a una carpeta.
    let exportado = bien(&copyza(&[
        "historial",
        "--diarios",
        &j,
        "--exportar",
        id,
        &s(&r("informes")),
    ]));
    let fichero = PathBuf::from(exportado.trim());
    let leido: InformeExportado =
        serde_json::from_slice(&std::fs::read(&fichero).expect("leer")).expect("serde");
    assert_eq!(leido, informe);

    // Una que no existe: error de uso.
    assert_eq!(
        copyza(&["historial", "--diarios", &j, "--informe", "zzzz"])
            .status
            .code(),
        Some(2)
    );

    // Retención y borrado.
    let out = bien(&copyza(&["historial", "--diarios", &j, "--retener", "1"]));
    assert!(out.contains("1 borrada"), "{out}");
    let quedan = json_lineas(&bien(&copyza(&["historial", "--diarios", &j, "--json"])));
    assert_eq!(quedan.len(), 1);
    assert_eq!(quedan[0].clave, todas[0].clave, "queda la más reciente");
    bien(&copyza(&[
        "historial",
        "--diarios",
        &j,
        "--borrar",
        &quedan[0].clave,
    ]));
    assert!(json_lineas(&bien(&copyza(&["historial", "--diarios", &j, "--json"]))).is_empty());
}

/// El registro completo (fase3-rediseno §2.6) desde la terminal: `--detalle`
/// lo enseña en texto, `--informe` lo lleva en el JSON y `--retener-dias`
/// fija la retención por días.
#[test]
fn detalle_del_registro_y_retencion_por_dias() {
    let t = temporal();
    let r = |x: &str| -> PathBuf { t.path().join(x) };
    let j = s(&r("diarios"));
    sembrar(&r("Fotos"), 3);
    // Un conflicto: la CLI salta por defecto los que difieren.
    std::fs::create_dir_all(r("usb/Fotos/sub")).expect("carpeta");
    std::fs::write(r("usb/Fotos/sub/f0.txt"), "otra cosa").expect("escribir");
    let _ = copyza(&["cp", "--diarios", &j, &s(&r("Fotos")), &s(&r("usb"))]);
    let todas = json_lineas(&bien(&copyza(&["historial", "--diarios", &j, "--json"])));
    assert_eq!(todas.len(), 1);
    let id = todas[0].informe.id_tarea.clone();
    assert!(todas[0].registro.is_none(), "la lista va sin registro");

    let detalle = bien(&copyza(&["historial", "--diarios", &j, "--detalle", &id]));
    for parte in [
        "Velocidad media",
        "Conflictos:",
        "1 saltados (automático)",
        "Línea de tiempo:",
        "inicio",
        "conflicto resuelto: saltados",
        "fin: con errores",
    ] {
        assert!(detalle.contains(parte), "falta «{parte}»:\n{detalle}");
    }
    let informe: InformeExportado = serde_json::from_str(&bien(&copyza(&[
        "historial",
        "--diarios",
        &j,
        "--informe",
        &id,
    ])))
    .expect("informe");
    assert!(informe.registro.is_some_and(|x| !x.linea.is_empty()));

    let out = bien(&copyza(&[
        "historial",
        "--diarios",
        &j,
        "--retener-dias",
        "30",
    ]));
    assert!(out.contains("los últimos 30 días; 0 borradas"), "{out}");
    let out = bien(&copyza(&[
        "historial",
        "--diarios",
        &j,
        "--retener-dias",
        "siempre",
    ]));
    assert!(out.contains("sin límite de días"), "{out}");
    let h = Historial::para_diarios(Some(&r("diarios"))).expect("historial");
    assert_eq!(h.retencion_dias().expect("días"), None);
    assert_eq!(
        copyza(&["historial", "--diarios", &j, "--retener-dias", "0"])
            .status
            .code(),
        Some(2)
    );
}
