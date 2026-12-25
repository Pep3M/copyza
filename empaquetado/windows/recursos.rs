// SPDX-License-Identifier: GPL-3.0-or-later
//
// Icono y VERSIONINFO de los .exe de Windows (ventana-windows). Lo incluyen
// con `include!` los build.rs de copyza-app y copyza-cli: el mismo código
// para los dos binarios.
//
// Sin esto, el Explorador, la barra de tareas y «Propiedades → Detalles»
// enseñaban el icono genérico y ningún nombre de producto ni editor.
// El VERSIONINFO no quita el aviso de SmartScreen (eso solo lo hace la
// firma, ver docs/diseno/fase7.md §«Firma»), pero sí que el fichero diga
// qué es y de quién.

/// Escribe el .rc en `OUT_DIR` y lo compila con el compilador de recursos
/// del SDK de Windows (`rc.exe`, vía embed-resource). Solo al compilar en
/// Windows para Windows: en Linux y macOS no hace nada.
#[allow(dead_code)]
fn incrustar_recursos(descripcion: &str, fichero: &str) {
    println!("cargo::rerun-if-changed=../../empaquetado/icono/copyza.ico");
    println!("cargo::rerun-if-changed=../../empaquetado/windows/recursos.rs");
    // Compilando en Linux o macOS, nada: el compilador de recursos es del
    // SDK de Windows.
    #[cfg(not(windows))]
    let _ = (descripcion, fichero);
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
        // «0.9.0-beta.2» → 0,9,0,2 (el cuarto número, el de la beta o 0).
        let (base, pre) = version.split_once('-').unwrap_or((&version, ""));
        let mut n: Vec<u16> = base.split('.').map(|p| p.parse().unwrap_or(0)).collect();
        n.resize(3, 0);
        n.push(pre.rsplit('.').next().and_then(|p| p.parse().ok()).unwrap_or(0));
        let coma = format!("{},{},{},{}", n[0], n[1], n[2], n[3]);
        let manifiesto = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
        let icono = std::path::Path::new(&manifiesto)
            .join("..")
            .join("..")
            .join("empaquetado")
            .join("icono")
            .join("copyza.ico");
        let icono = icono.display().to_string().replace('\\', "\\\\");
        let rc = format!(
            r#"#pragma code_page(65001)
1 ICON "{icono}"
1 VERSIONINFO
FILEVERSION {coma}
PRODUCTVERSION {coma}
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "0c0a04b0"
        BEGIN
            VALUE "CompanyName", "Proyecto Copyza (github.com/Pep3M/copyza)"
            VALUE "FileDescription", "{descripcion}"
            VALUE "FileVersion", "{version}"
            VALUE "InternalName", "{fichero}"
            VALUE "LegalCopyright", "© 2026 Los autores de Copyza. Software libre: GPL-3.0-or-later"
            VALUE "OriginalFilename", "{fichero}"
            VALUE "ProductName", "Copyza"
            VALUE "ProductVersion", "{version}"
            VALUE "Comments", "Copiar, mover y verificar ficheros con integridad garantizada"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0c0a, 1200
    END
END
"#
        );
        let salida = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap_or_default());
        let ruta = salida.join("copyza.rc");
        if let Err(e) = std::fs::write(&ruta, rc) {
            eprintln!("no se pudo escribir {}: {e}", ruta.display());
            std::process::exit(1);
        }
        if let Err(e) = embed_resource::compile(&ruta, embed_resource::NONE).manifest_optional() {
            eprintln!("no se pudieron incrustar el icono y la versión: {e}");
            std::process::exit(1);
        }
    }
}
