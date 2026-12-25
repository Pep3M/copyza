// SPDX-License-Identifier: GPL-3.0-or-later

//! Soltar ficheros sobre el icono de `Copyza.app` en el Dock o en Finder
//! (Fase 7, `docs/diseno/fase7.md` §3.2; pendiente de fase4 §5).
//!
//! macOS no pasa lo soltado como argumentos: manda un evento de Apple que
//! AppKit entrega al delegado de la aplicación como
//! `application:openURLs:`. El delegado es el de winit 0.30, que no tiene
//! ese método, y la aplicación no se reescribe por esto: se le **añade** el
//! método a la clase del delegado con `class_addMethod`, antes de que corra
//! el bucle de eventos (antes de `finishLaunching`, para que también llegue
//! lo soltado al abrir la aplicación). Si un día winit lo implementa,
//! `class_addMethod` no pisa el suyo: devuelve `NO` y se avisa.
//!
//! Lo recibido se trata como el resto de pedidos de otra instancia:
//! «Nueva copia» con esos orígenes ([`crate::bandeja::recibir`]).

use std::path::PathBuf;

use objc2::runtime::{AnyObject, Imp, Sel};
use objc2::{MainThreadMarker, sel};
use objc2_app_kit::NSApplication;
use objc2_foundation::{NSArray, NSURL};

use crate::argumentos::{Encargo, Pedido};

/// Añade `application:openURLs:` al delegado de la aplicación. Llamar en el
/// hilo principal, con la ventana ya creada (winit ya puso su delegado) y
/// antes de `run_event_loop`.
pub fn recibir_lo_soltado() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    let Some(delegado) = app.delegate() else {
        eprintln!(
            "copyza-app: sin delegado de la aplicación: no se atenderá lo soltado en el icono"
        );
        return;
    };
    let objeto: &AnyObject = (*delegado).as_ref();
    let clase = objeto.class();
    let funcion: unsafe extern "C-unwind" fn(
        *mut AnyObject,
        Sel,
        *mut AnyObject,
        *mut NSArray<NSURL>,
    ) = abrir_urls;
    // SAFETY: `Imp` es un puntero a función genérico; el runtime la llama
    // con la firma de los tipos «v@:@@» (void; self, _cmd, NSApplication,
    // NSArray), que es la de `abrir_urls`.
    let imp: Imp = unsafe { std::mem::transmute(funcion) };
    // SAFETY: la clase existe (es la de un objeto vivo), el selector y los
    // tipos son los del método de NSApplicationDelegate, y la cadena de
    // tipos acaba en NUL.
    let anadido = unsafe {
        objc2::ffi::class_addMethod(
            std::ptr::from_ref(clase).cast_mut(),
            sel!(application:openURLs:),
            imp,
            c"v@:@@".as_ptr(),
        )
    };
    if !anadido.as_bool() {
        eprintln!("copyza-app: el delegado ya atiende application:openURLs:; no se toca");
    }
}

/// `-[delegado application:openURLs:]`.
unsafe extern "C-unwind" fn abrir_urls(
    _yo: *mut AnyObject,
    _cmd: Sel,
    _app: *mut AnyObject,
    urls: *mut NSArray<NSURL>,
) {
    // SAFETY: AppKit pasa un NSArray<NSURL> válido durante la llamada.
    let Some(urls) = (unsafe { urls.as_ref() }) else {
        return;
    };
    let rutas: Vec<PathBuf> = urls
        .to_vec()
        .iter()
        .filter_map(|u| u.to_file_path())
        .collect();
    if rutas.is_empty() {
        return;
    }
    // Prueba de la CI (release.yml): «open -a Copyza.app fichero» y la
    // aplicación dice qué recibió.
    if std::env::var_os("COPYZA_PRUEBA_SOLTAR").is_some() {
        for r in &rutas {
            println!("SOLTADO {}", r.display());
        }
    }
    let pedido = Pedido {
        encargo: Encargo::Nueva,
        mover: false,
        rutas,
    };
    crate::bandeja::recibir(pedido);
}
