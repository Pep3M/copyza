// SPDX-License-Identifier: GPL-3.0-or-later

//! Notificación del resultado de una copia programada (fase8 §7).
//!
//! La CLI no enlaza ninguna biblioteca de notificaciones (pesaría tanto como
//! la propia CLI): usa la herramienta del sistema, y si falta o falla, no
//! pasa nada (el resultado ya está en `copyza programar lista` y en el
//! historial).
//!
//! - Linux: `notify-send` (libnotify), que necesita el bus de la sesión:
//!   con los temporizadores de systemd del usuario lo hay; desde cron, no.
//! - macOS: `osascript -e 'display notification …'`.
//! - Windows: un aviso de PowerShell (`ToastNotificationManager`) con la
//!   identidad de PowerShell, la misma que usa la ventana con notify-rust.
//!
//! `COPYZA_SIN_NOTIFICACIONES` las apaga (los tests lo ponen siempre).

use copyza_programar::{Ordenes, OrdenesReales, ResultadoProgramada};

/// Título de la notificación según el resultado.
fn titulo(nombre: &str, r: ResultadoProgramada) -> String {
    let que = match r {
        ResultadoProgramada::Completada => "Copia programada hecha",
        ResultadoProgramada::ConAvisos => "Copia programada hecha, con avisos",
        ResultadoProgramada::ConErrores => "Copia programada con errores",
        ResultadoProgramada::NoEjecutada => "Copia programada no hecha",
        ResultadoProgramada::Fallida => "Copia programada fallida",
        ResultadoProgramada::Cancelada => "Copia programada cancelada",
    };
    format!("{que}: {nombre}")
}

/// Comillas de AppleScript.
fn applescript(t: &str) -> String {
    format!("\"{}\"", t.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Comillas simples de PowerShell, escapando también lo que es XML.
fn powershell_xml(t: &str) -> String {
    let x = t
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!("'{}'", x.replace('\'', "''"))
}

/// La orden que enseña la notificación en esta plataforma.
fn orden(titulo: &str, cuerpo: &str) -> (&'static str, Vec<String>) {
    if cfg!(target_os = "macos") {
        (
            "osascript",
            vec![
                "-e".to_owned(),
                format!(
                    "display notification {} with title \"Copyza\" subtitle {}",
                    applescript(cuerpo),
                    applescript(titulo)
                ),
            ],
        )
    } else if cfg!(windows) {
        let guion = format!(
            "[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] > $null; \
             [Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom.XmlDocument, ContentType = WindowsRuntime] > $null; \
             $x = New-Object Windows.Data.Xml.Dom.XmlDocument; \
             $x.LoadXml('<toast><visual><binding template=\"ToastGeneric\"><text>' + {} + '</text><text>' + {} + '</text></binding></visual></toast>'); \
             [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('{{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}}\\WindowsPowerShell\\v1.0\\powershell.exe').Show([Windows.UI.Notifications.ToastNotification]::new($x))",
            powershell_xml(titulo),
            powershell_xml(cuerpo)
        );
        (
            "powershell",
            vec![
                "-NoProfile".to_owned(),
                "-NonInteractive".to_owned(),
                "-WindowStyle".to_owned(),
                "Hidden".to_owned(),
                "-Command".to_owned(),
                guion,
            ],
        )
    } else {
        (
            "notify-send",
            vec![
                "--app-name=Copyza".to_owned(),
                "--icon=copyza".to_owned(),
                titulo.to_owned(),
                cuerpo.to_owned(),
            ],
        )
    }
}

/// Enseña el resultado. Nunca falla.
pub fn notificar(nombre: &str, resumen: &str, r: ResultadoProgramada) {
    if std::env::var_os("COPYZA_SIN_NOTIFICACIONES").is_some() {
        return;
    }
    let (programa, args) = orden(&titulo(nombre, r), resumen);
    let _ = OrdenesReales.ejecutar(programa, &args, None);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comillas() {
        assert_eq!(applescript(r#"a "b" \c"#), r#""a \"b\" \\c""#);
        assert_eq!(powershell_xml("it's <a> & b"), "'it''s &lt;a&gt; &amp; b'");
        assert!(titulo("Fotos", ResultadoProgramada::NoEjecutada).contains("no hecha"));
        let (_, args) = orden("t", "c");
        assert!(!args.is_empty());
    }
}
