// SPDX-License-Identifier: GPL-3.0-or-later

//! Notificaciones del sistema (fase3 §7.G): los textos, puros, y el envío con
//! `notify-rust` (D-Bus en Linux, el centro de notificaciones en macOS y WinRT
//! en Windows).
//!
//! Hasta que haya instaladores (Fase 7) la aplicación no tiene identidad en
//! macOS ni en Windows: la notificación puede salir a nombre del Finder o de
//! PowerShell, o no salir (fase3 §9).

use copyza_core::{Operacion, Resultado};
use copyza_vista::estado::InstantaneaTarea;
use copyza_vista::{Idioma, formato, textos};

use crate::escritorio::Notificacion;
use crate::ventana::nombre_corto;

/// Notificación del fin de una tarea. `None` si no ha terminado, si la canceló
/// el usuario (ya lo sabe) o si era una vista previa.
pub fn fin(t: &InstantaneaTarea, idioma: Idioma) -> Option<Notificacion> {
    let informe = t.informe.as_deref()?;
    if t.vista_previa.is_some() {
        return None;
    }
    let es = idioma == Idioma::Es;
    let (que, terminada) = match (t.operacion, es) {
        (Some(Operacion::Mover), true) => ("El movimiento", "Movimiento terminado"),
        (Some(Operacion::Mover), false) => ("The move", "Move finished"),
        (Some(Operacion::Verificar), true) => ("La verificación", "Verificación terminada"),
        (Some(Operacion::Verificar), false) => ("The verification", "Verification finished"),
        (_, true) => ("La copia", "Copia terminada"),
        (_, false) => ("The copy", "Copy finished"),
    };
    let titulo = match informe.resultado {
        Resultado::Cancelada => return None,
        Resultado::Completada => terminada.to_owned(),
        // Sin errores, solo quedaron ficheros saltados por conflicto.
        Resultado::CompletadaConErrores if t.errores_total == 0 && informe.errores.is_empty() => {
            if es {
                format!("{terminada} con ficheros saltados")
            } else {
                format!("{terminada} with skipped files")
            }
        }
        Resultado::CompletadaConErrores => {
            let n = t.errores_total.max(informe.errores.len() as u64);
            let n_txt = formato::entero(n, idioma);
            match (es, n) {
                (true, 1) => format!("{terminada} con 1 error"),
                (true, _) => format!("{terminada} con {n_txt} errores"),
                (false, 1) => format!("{terminada} with 1 error"),
                (false, _) => format!("{terminada} with {n_txt} errors"),
            }
        }
        Resultado::Fallida => {
            if es {
                format!("{que} ha fallado")
            } else {
                format!("{que} failed")
            }
        }
    };
    let cuerpo = if informe.resultado == Resultado::Fallida {
        let causa = informe
            .errores
            .first()
            .or_else(|| t.errores.first())
            .map(|e| textos::tipo_error(e.tipo, idioma));
        con_destino(t, causa.unwrap_or_default())
    } else {
        let n = formato::entero(informe.ficheros, idioma);
        let ficheros = match (es, informe.ficheros) {
            (true, 1) => "1 fichero".to_owned(),
            (true, _) => format!("{n} ficheros"),
            (false, 1) => "1 file".to_owned(),
            (false, _) => format!("{n} files"),
        };
        let bytes = formato::bytes(informe.bytes, idioma);
        let duracion = formato::duracion_ms(informe.duracion_ms, idioma);
        let en = if es { "en" } else { "in" };
        con_destino(t, &format!("{ficheros}, {bytes} {en} {duracion}"))
    };
    Some(Notificacion { titulo, cuerpo })
}

/// Notificación de una tarea que ya solo espera al usuario
/// (`esperando_decisiones`).
pub fn esperando(t: &InstantaneaTarea, idioma: Idioma) -> Notificacion {
    let n = t.conflictos_pendientes.max(1);
    let n_txt = formato::entero(n, idioma);
    let (titulo, cuerpo) = match (idioma, n) {
        (Idioma::Es, 1) => (
            "La copia te espera".to_owned(),
            "Lo demás está hecho: falta decidir 1 conflicto".to_owned(),
        ),
        (Idioma::Es, _) => (
            "La copia te espera".to_owned(),
            format!("Lo demás está hecho: falta decidir {n_txt} conflictos"),
        ),
        (Idioma::En, 1) => (
            "The copy is waiting for you".to_owned(),
            "Everything else is done: 1 conflict to decide".to_owned(),
        ),
        (Idioma::En, _) => (
            "The copy is waiting for you".to_owned(),
            format!("Everything else is done: {n_txt} conflicts to decide"),
        ),
    };
    Notificacion {
        titulo,
        cuerpo: con_destino(t, &cuerpo),
    }
}

/// La primera vez que cerrar la ventana la oculta en la bandeja (§2.5).
pub fn oculta(idioma: Idioma) -> Notificacion {
    match idioma {
        Idioma::Es => Notificacion {
            titulo: "Copyza sigue copiando".to_owned(),
            cuerpo: "La ventana está en la bandeja del sistema. Para salir, usa el menú de su \
                     icono."
                .to_owned(),
        },
        Idioma::En => Notificacion {
            titulo: "Copyza is still copying".to_owned(),
            cuerpo: "The window is in the system tray. To quit, use the menu of its icon."
                .to_owned(),
        },
    }
}

/// «USB: …»; sin destino conocido, solo el texto.
fn con_destino(t: &InstantaneaTarea, texto: &str) -> String {
    match &t.destino {
        Some(d) if texto.is_empty() => nombre_corto(d),
        Some(d) => format!("{}: {texto}", nombre_corto(d)),
        None => texto.to_owned(),
    }
}

/// El cuerpo de una notificación de D-Bus admite marcado: el nombre de una
/// carpeta con `<` o `&` no puede romperlo.
#[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
fn escapar(texto: &str) -> String {
    texto
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Enseña la notificación. Puede tardar (D-Bus, XPC): nunca en el hilo de la
/// interfaz.
pub fn enviar(n: &Notificacion) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        // Sin paquete `.app` no hay identidad propia. Si no se fija una, la
        // biblioteca busca con AppleScript una aplicación llamada
        // «use_default», y macOS puede enseñar un diálogo para elegirla.
        static UNA_VEZ: std::sync::Once = std::sync::Once::new();
        UNA_VEZ.call_once(|| {
            if let Err(e) = notify_rust::set_application("com.apple.Finder") {
                eprintln!("copyza-app: notificaciones sin identidad: {e}");
            }
        });
    }
    let mut aviso = notify_rust::Notification::new();
    aviso.summary(&n.titulo);
    #[cfg(any(windows, target_os = "macos"))]
    aviso.body(&n.cuerpo);
    #[cfg(not(any(windows, target_os = "macos")))]
    aviso.appname("Copyza").body(&escapar(&n.cuerpo));
    aviso.show().map(|_| ()).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn el_marcado_se_escapa() {
        assert_eq!(escapar("a <b> & c"), "a &lt;b&gt; &amp; c");
    }
}
