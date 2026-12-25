// SPDX-License-Identifier: GPL-3.0-or-later

//! Compila la interfaz (`ui/app.slint`) a Rust.
//!
//! En el perfil `debug` (el de `cargo test`) se activa la información de
//! depuración del compilador de Slint, que necesita `i-slint-backend-testing`
//! para buscar elementos por su nombre accesible (fase3 §5.1). El binario
//! release no la lleva.

include!("../../empaquetado/windows/recursos.rs");

fn main() {
    let depuracion = std::env::var("PROFILE").is_ok_and(|p| p == "debug");
    let config = slint_build::CompilerConfiguration::new()
        .embed_resources(slint_build::EmbedResourcesKind::EmbedFiles)
        .with_debug_info(depuracion)
        // --- K: traducciones empaquetadas en el binario (fase3 §7.K) ---
        // `traducciones/<idioma>/LC_MESSAGES/copyza-app.po`; el español es el
        // original. Sin contexto por componente: la misma frase se traduce
        // igual en todas partes y el `.po` no depende de cómo se llamen los
        // componentes.
        .with_bundled_translations("traducciones")
        .with_default_translation_context(slint_build::DefaultTranslationContext::None);
    if let Err(e) = slint_build::compile_with_config("ui/app.slint", config) {
        // Un error de compilación de los .slint es un error del build script:
        // se informa y se sale con código distinto de cero (sin pánico).
        eprintln!("error al compilar ui/app.slint: {e}");
        std::process::exit(1);
    }
    // --- ventana-windows: icono y VERSIONINFO del .exe ---
    incrustar_recursos("Copyza", "copyza-app.exe");
    println!("cargo::rerun-if-changed=fuente");
    println!("cargo::rerun-if-changed=traducciones");
}
