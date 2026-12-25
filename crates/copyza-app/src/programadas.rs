// SPDX-License-Identifier: GPL-3.0-or-later

//! Copias programadas en la ventana (fase8 §7.6): «Programar…» en la nueva
//! copia y la lista en los ajustes.
//!
//! La lista se lee del mismo `programadas.json` que la línea de órdenes
//! (`copyza-programar`). Añadir, quitar y ejecutar van por el `copyza` que
//! acompaña a la aplicación ([`crate::equipos::programa`]), en un hilo
//! aparte: es él quien se registra en el programador del sistema (systemd,
//! cron, launchd o el Programador de tareas), así que tiene que ser el
//! mismo programa el que luego se ejecute.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use copyza_programar::{Almacen, Dia, Horario, ResultadoProgramada, TareaProgramada, Trabajo};
use copyza_vista::Idioma;
use slint::{ComponentHandle, Global, Model, ModelRc, SharedString, VecModel};

use crate::{NuevaUi, ProgramadaUi, ProgramadasUi, VentanaPrincipal};

/// Conecta `ProgramadasUi`. Llamar una vez, desde el hilo de la interfaz.
pub fn conectar(ui: &VentanaPrincipal, idioma: Idioma) {
    let g = ProgramadasUi::get(ui);
    let programa = crate::equipos::programa();
    g.set_disponible(programa.is_some());
    g.set_tareas(ModelRc::new(VecModel::<ProgramadaUi>::default()));
    let debil = ui.as_weak();
    g.on_actualizar(move || {
        if let Some(ui) = debil.upgrade() {
            actualizar(&ui, idioma);
        }
    });
    let debil = ui.as_weak();
    let p = programa.clone();
    g.on_programar(move || {
        if let (Some(ui), Some(p)) = (debil.upgrade(), p.as_deref()) {
            programar(&ui, p, idioma);
        }
    });
    let debil = ui.as_weak();
    let p = programa.clone();
    g.on_ejecutar(move |i| {
        if let (Some(ui), Some(p)) = (debil.upgrade(), p.as_deref()) {
            orden_sobre(&ui, p, idioma, i, "ejecutar");
        }
    });
    let debil = ui.as_weak();
    g.on_quitar(move |i| {
        if let (Some(ui), Some(p)) = (debil.upgrade(), programa.as_deref()) {
            orden_sobre(&ui, p, idioma, i, "quitar");
        }
    });
}

fn es(idioma: Idioma) -> bool {
    matches!(idioma, Idioma::Es)
}

fn avisar(ui: &VentanaPrincipal, texto: impl Into<SharedString>, error: bool) {
    let g = ProgramadasUi::get(ui);
    g.set_aviso(texto.into());
    g.set_aviso_es_error(error);
}

/// Cuándo, en el idioma de la ventana.
pub fn cuando(h: &Horario, idioma: Idioma) -> String {
    if es(idioma) {
        return h.texto();
    }
    let dia = |d: &Dia| match d {
        Dia::Lunes => "Mon",
        Dia::Martes => "Tue",
        Dia::Miercoles => "Wed",
        Dia::Jueves => "Thu",
        Dia::Viernes => "Fri",
        Dia::Sabado => "Sat",
        Dia::Domingo => "Sun",
    };
    match h {
        Horario::Diaria { hora, minuto } => format!("every day at {hora:02}:{minuto:02}"),
        Horario::Semanal { dias, hora, minuto } => format!(
            "{} at {hora:02}:{minuto:02}",
            dias.iter().map(dia).collect::<Vec<_>>().join(", ")
        ),
        Horario::CadaHoras { horas: 1 } => "every hour".to_owned(),
        Horario::CadaHoras { horas } => format!("every {horas} h"),
    }
}

/// Qué hace, en el idioma de la ventana.
pub fn que(t: &Trabajo, idioma: Idioma) -> String {
    match t {
        Trabajo::Copia {
            origenes, destino, ..
        } => {
            let o = match origenes.as_slice() {
                [uno] => uno.clone(),
                v if es(idioma) => format!("{} orígenes", v.len()),
                v => format!("{} sources", v.len()),
            };
            format!("{o} → {destino}")
        }
        Trabajo::Espejo {
            origen, destino, ..
        } => {
            if es(idioma) {
                format!("espejo {origen} → {destino}")
            } else {
                format!("mirror {origen} → {destino}")
            }
        }
    }
}

fn fila(t: &TareaProgramada, idioma: Idioma) -> ProgramadaUi {
    let (ultima, fallo) = match &t.ultima {
        None => (String::new(), false),
        Some(u) => (
            format!(
                "{} {}: {}",
                if es(idioma) { "Última," } else { "Last run," },
                copyza_vista::fecha::fecha_hora(
                    u.inicio_ms,
                    idioma,
                    copyza_vista::fecha::Zona::Sistema
                ),
                u.resumen
            ),
            matches!(
                u.resultado,
                ResultadoProgramada::ConErrores
                    | ResultadoProgramada::Fallida
                    | ResultadoProgramada::NoEjecutada
            ),
        ),
    };
    ProgramadaUi {
        id: t.id.clone().into(),
        nombre: t.nombre.clone().into(),
        cuando: cuando(&t.horario, idioma).into(),
        que: que(&t.trabajo, idioma).into(),
        ultima: ultima.into(),
        fallo,
    }
}

/// Vuelve a leer la lista.
pub fn actualizar(ui: &VentanaPrincipal, idioma: Idioma) {
    let tareas = Almacen::por_defecto().map(|a| a.cargar());
    let filas: Vec<ProgramadaUi> = match tareas {
        Some(Ok(t)) => t.iter().map(|t| fila(t, idioma)).collect(),
        Some(Err(e)) => {
            avisar(ui, e.to_string(), true);
            Vec::new()
        }
        None => Vec::new(),
    };
    ProgramadasUi::get(ui).set_tareas(ModelRc::new(VecModel::from(filas)));
}

/// Lanza `copyza programar …` en un hilo; al acabar, enseña su salida en
/// el aviso y vuelve a leer la lista.
fn lanzar(ui: &VentanaPrincipal, programa: &Path, idioma: Idioma, args: Vec<String>, cerrar: bool) {
    let debil = ui.as_weak();
    let programa = programa.to_path_buf();
    std::thread::spawn(move || {
        let r = Command::new(&programa)
            .arg("programar")
            .args(&args)
            .env("NO_COLOR", "1")
            .stdin(Stdio::null())
            .output();
        let (texto, error) = match r {
            Ok(o) => {
                let mut t = String::from_utf8_lossy(&o.stdout).trim().to_owned();
                let err = String::from_utf8_lossy(&o.stderr).trim().to_owned();
                if !err.is_empty() {
                    if !t.is_empty() {
                        t.push('\n');
                    }
                    t.push_str(err.trim_start_matches("copyza: "));
                }
                (t, !o.status.success())
            }
            Err(e) => (e.to_string(), true),
        };
        let _ = debil.upgrade_in_event_loop(move |ui| {
            avisar(&ui, texto, error);
            if cerrar && !error {
                ProgramadasUi::get(&ui).set_abierto(false);
            }
            actualizar(&ui, idioma);
        });
    });
}

fn orden_sobre(ui: &VentanaPrincipal, programa: &Path, idioma: Idioma, i: i32, orden: &str) {
    let g = ProgramadasUi::get(ui);
    let Some(t) = usize::try_from(i)
        .ok()
        .and_then(|i| g.get_tareas().row_data(i))
    else {
        return;
    };
    if orden == "ejecutar" {
        avisar(
            ui,
            if es(idioma) {
                format!("Ejecutando «{}»…", t.nombre)
            } else {
                format!("Running “{}”…", t.nombre)
            },
            false,
        );
    }
    lanzar(
        ui,
        programa,
        idioma,
        vec![orden.to_owned(), t.id.to_string()],
        false,
    );
}

/// Los argumentos de `copyza programar añadir` para la nueva copia.
pub fn argumentos(hora: &str, dias: i32, origenes: &[PathBuf], destino: &str) -> Vec<String> {
    let mut a = vec![
        "añadir".to_owned(),
        "--hora".to_owned(),
        hora.trim().to_owned(),
    ];
    match dias {
        1 => a.extend(["--dias".to_owned(), "lun,mar,mie,jue,vie".to_owned()]),
        2 => a.extend(["--dias".to_owned(), "sab,dom".to_owned()]),
        _ => {}
    }
    a.push("cp".to_owned());
    a.push("--".to_owned());
    a.extend(origenes.iter().map(|o| o.to_string_lossy().into_owned()));
    a.push(destino.to_owned());
    a
}

fn programar(ui: &VentanaPrincipal, programa: &Path, idioma: Idioma) {
    let n = NuevaUi::get(ui);
    let origenes: Vec<PathBuf> = n
        .get_origenes()
        .iter()
        .map(|o| PathBuf::from(o.ruta.as_str()))
        .collect();
    let destino = n.get_destino().trim().to_owned();
    if origenes.is_empty() || destino.is_empty() {
        avisar(
            ui,
            if es(idioma) {
                "Para programarla, elige primero qué copiar y el destino."
            } else {
                "To schedule it, first choose what to copy and the destination."
            },
            true,
        );
        return;
    }
    let g = ProgramadasUi::get(ui);
    let args = argumentos(&g.get_hora(), g.get_dias(), &origenes, &destino);
    lanzar(ui, programa, idioma, args, true);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argumentos_de_anadir() {
        let a = argumentos(" 03:30 ", 1, &[PathBuf::from("/a b")], "/media/usb");
        assert_eq!(
            a,
            [
                "añadir",
                "--hora",
                "03:30",
                "--dias",
                "lun,mar,mie,jue,vie",
                "cp",
                "--",
                "/a b",
                "/media/usb"
            ]
        );
        assert!(!argumentos("03:00", 0, &[], "/d").contains(&"--dias".to_owned()));
    }

    #[test]
    fn textos_en_los_dos_idiomas() {
        let h = Horario::Semanal {
            dias: vec![Dia::Sabado, Dia::Domingo],
            hora: 3,
            minuto: 5,
        };
        assert_eq!(cuando(&h, Idioma::En), "Sat, Sun at 03:05");
        assert!(cuando(&h, Idioma::Es).contains("03:05"));
    }
}
