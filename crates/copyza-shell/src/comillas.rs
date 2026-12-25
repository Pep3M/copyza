// SPDX-License-Identifier: GPL-3.0-or-later

//! Cómo se escribe una ruta en cada formato sin que un espacio, una comilla o
//! un `%` la rompan (fase4 §4.1). La ruta ya viene comprobada: absoluta,
//! UTF-8 y sin caracteres de control.

/// Un argumento de `Exec=` de un `.desktop` (especificación Desktop Entry
/// 1.5, «The Exec key»), ya con el escape de cadena del fichero: entre
/// comillas dobles si tiene algo reservado, `"`, `` ` ``, `$` y `\` con `\`
/// delante, `%` doblado y, al final, cada `\` doblado por ser un valor de
/// cadena.
pub fn exec_desktop(arg: &str) -> String {
    const RESERVADOS: &str = " \t\"'\\><~|&;$*?#()`";
    let entre_comillas = if arg.chars().any(|c| RESERVADOS.contains(c)) {
        let mut s = String::with_capacity(arg.len() + 2);
        s.push('"');
        for c in arg.chars() {
            if matches!(c, '"' | '`' | '$' | '\\') {
                s.push('\\');
            }
            s.push(c);
        }
        s.push('"');
        s
    } else {
        arg.to_owned()
    };
    entre_comillas.replace('%', "%%").replace('\\', "\\\\")
}

/// Un argumento para `sh` entre comillas simples.
pub fn sh(arg: &str) -> String {
    format!("'{}'", arg.replace('\'', r"'\''"))
}

/// Texto dentro de un elemento o atributo XML.
pub fn xml(texto: &str) -> String {
    let mut s = String::with_capacity(texto.len());
    for c in texto.chars() {
        match c {
            '&' => s.push_str("&amp;"),
            '<' => s.push_str("&lt;"),
            '>' => s.push_str("&gt;"),
            '"' => s.push_str("&quot;"),
            '\'' => s.push_str("&apos;"),
            _ => s.push(c),
        }
    }
    s
}

/// Un valor de un fichero de claves de GLib (`.nemo_action`): `\` doblado.
pub fn valor_glib(texto: &str) -> String {
    texto.replace('\\', "\\\\")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_sin_nada_raro_va_tal_cual() {
        assert_eq!(
            exec_desktop("/opt/copyza/copyza-app"),
            "/opt/copyza/copyza-app"
        );
    }

    #[test]
    fn exec_con_espacios_comillas_dolar_y_porcentaje() {
        assert_eq!(
            exec_desktop(r#"/home/a b/c"d/$x/100%/e\f"#),
            r#""/home/a b/c\\"d/\\$x/100%%/e\\\\f""#
        );
    }

    #[test]
    fn sh_con_comilla_simple() {
        assert_eq!(sh("/a b/l'x"), r"'/a b/l'\''x'");
    }

    #[test]
    fn xml_escapa_los_cinco() {
        assert_eq!(xml(r#"a&b<c>d"e'f"#), "a&amp;b&lt;c&gt;d&quot;e&apos;f");
    }
}
