// SPDX-License-Identifier: GPL-3.0-or-later

//! Idioma de la interfaz (fase3 §7.K).
//!
//! Hay dos catálogos: los textos de los `.slint` (con `@tr()`, traducidos en
//! `traducciones/en/LC_MESSAGES/copyza-app.po` y empaquetados en el binario
//! con `with_bundled_translations`) y los que compone Rust (copyza-vista,
//! `textos.rs`, y cada módulo con su `match idioma`). Los dos tienen que ir
//! en el mismo idioma: [`aplicar`] elige el de Slint con el mismo [`Idioma`]
//! que recibe Rust en `Config::idioma`.
//!
//! El idioma sale de los ajustes o, si no hay, del sistema (`sys-locale`):
//! cualquier `es-*` da español y todo lo demás, inglés. El español es el
//! idioma original de los `.slint`, así que no tiene `.po`.
//!
//! Slint elige solo una traducción empaquetada al crear la primera ventana
//! según el idioma del sistema, pero si no la encuentra se queda con el
//! original (español): un sistema en francés saldría en español. Por eso se
//! elige siempre a mano tras crear la ventana.

use copyza_vista::{Ajustes, Idioma};

/// Idioma del sistema: español para cualquier `es-*` y, si no se sabe o es
/// otro, inglés.
pub fn del_sistema() -> Idioma {
    sys_locale::get_locale().map_or(Idioma::En, |l| Idioma::de_etiqueta(&l))
}

/// El idioma de los ajustes o, si no se eligió, el del sistema.
pub fn elegido(ajustes: &Ajustes) -> Idioma {
    ajustes.idioma.unwrap_or_else(del_sistema)
}

/// Nombre de la carpeta de `traducciones/` de cada idioma; el español es el
/// original (cadena vacía para Slint).
fn carpeta(idioma: Idioma) -> &'static str {
    match idioma {
        Idioma::Es => "",
        Idioma::En => "en",
    }
}

/// Pone los textos de Slint en `idioma`. Hay que llamarla después de crear
/// la primera ventana del hilo (antes no hay contexto de Slint) y vale para
/// todas las ventanas del hilo, también las que se creen después.
pub fn aplicar(idioma: Idioma) -> Result<(), slint::SelectBundledTranslationError> {
    slint::select_bundled_translation(carpeta(idioma))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ajuste_manda_sobre_el_sistema() {
        let mut a = Ajustes::default();
        a.idioma = Some(Idioma::En);
        assert_eq!(elegido(&a), Idioma::En);
        a.idioma = Some(Idioma::Es);
        assert_eq!(elegido(&a), Idioma::Es);
    }

    #[test]
    fn sin_ajuste_el_del_sistema() {
        assert_eq!(elegido(&Ajustes::default()), del_sistema());
    }
}
