// SPDX-License-Identifier: GPL-3.0-or-later

//! Copia lanzada por argumentos (`copyza-app ORIGEN... DESTINO`) con el nivel 1.
//!
//! **Provisional** (paquete A): lee los eventos del motor en un hilo y le pasa
//! a la ventana el último progreso como mucho cada 100 ms, sin `EstadoTareas`
//! ni formato localizado. Lo sustituyen el puente de copyza-vista (paquete C)
//! y la ventana del paquete D; entonces este módulo se borra.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use copyza_core::{
    CuerpoEvento, Destino, EstadoTarea, Motor, Opciones, Operacion, Peticion, Progreso, Resultado,
};
use slint::{ComponentHandle, SharedString, Weak};

use crate::VentanaPrincipal;

const TIC: Duration = Duration::from_millis(100);

/// Lanza la copia en un hilo aparte (el hilo de la interfaz nunca hace E/S).
pub(crate) fn lanzar_copia(ui: Weak<VentanaPrincipal>, mut rutas: Vec<PathBuf>) {
    let Some(destino) = rutas.pop() else {
        return;
    };
    let titulo = format!("Copiando a «{}»", nombre_corto(&destino));
    let peticion = Peticion {
        operacion: Operacion::Copiar,
        origenes: rutas,
        destino: Destino::Carpeta(destino),
        opciones: Opciones::default(),
    };
    let lanzado = std::thread::Builder::new()
        .name("copia".into())
        .spawn(move || copiar(ui, peticion, titulo));
    if let Err(e) = lanzado {
        eprintln!("copyza-app: no se pudo crear el hilo de la copia: {e}");
    }
}

fn copiar(ui: Weak<VentanaPrincipal>, peticion: Peticion, titulo: String) {
    let tarea = match Motor::nuevo().iniciar(peticion) {
        Ok(t) => t,
        Err(e) => {
            let texto = format!("No se pudo empezar: {e}");
            let _ = ui.upgrade_in_event_loop(move |v| {
                v.set_hay_copia(true);
                v.set_titulo_copia(texto.into());
            });
            return;
        }
    };
    let mando = tarea.mando();
    {
        let (pausar, cancelar) = (mando.clone(), mando);
        let titulo = titulo.clone();
        let _ = ui.upgrade_in_event_loop(move |v| {
            v.set_hay_copia(true);
            v.set_titulo_copia(titulo.into());
            let debil = v.as_weak();
            v.on_pausar(move || {
                let Some(v) = debil.upgrade() else { return };
                let r = if v.get_pausada() {
                    pausar.reanudar()
                } else {
                    pausar.pausar()
                };
                if let Err(e) = r {
                    eprintln!("copyza-app: {e}");
                }
            });
            v.on_cancelar(move || {
                if let Err(e) = cancelar.cancelar() {
                    eprintln!("copyza-app: {e}");
                }
            });
        });
    }

    let mut ultimo: Option<Progreso> = None;
    let mut entregado = Instant::now() - TIC;
    for evento in tarea.eventos().iter() {
        match evento.cuerpo {
            CuerpoEvento::Progreso(p) => ultimo = Some(p),
            CuerpoEvento::Estado { estado, .. } => {
                let pausada = estado == EstadoTarea::Pausada;
                let _ = ui.upgrade_in_event_loop(move |v| v.set_pausada(pausada));
            }
            CuerpoEvento::Fin(informe) => {
                let texto = match informe.resultado {
                    Resultado::Completada => "Copia terminada",
                    Resultado::CompletadaConErrores => "Copia terminada con errores",
                    Resultado::Cancelada => "Copia cancelada",
                    _ => "Copia fallida",
                };
                let _ = ui.upgrade_in_event_loop(move |v| {
                    v.set_titulo_copia(texto.into());
                    v.set_restante("—".into());
                    v.set_velocidad("—".into());
                    v.set_unidad_velocidad(SharedString::new());
                });
            }
            _ => {}
        }
        if entregado.elapsed() >= TIC
            && let Some(p) = ultimo.take()
        {
            entregado = Instant::now();
            let _ = ui.upgrade_in_event_loop(move |v| aplicar(&v, &p));
        }
    }
    if let Some(p) = ultimo {
        let _ = ui.upgrade_in_event_loop(move |v| aplicar(&v, &p));
    }
    if let Err(e) = tarea.esperar() {
        eprintln!("copyza-app: {e}");
    }
}

fn aplicar(v: &VentanaPrincipal, p: &Progreso) {
    let fraccion = if p.bytes_total == 0 {
        0.0
    } else {
        p.bytes_hechos as f64 / p.bytes_total as f64
    };
    v.set_fraccion(fraccion as f32);
    v.set_porcentaje(format!("{:.0}", fraccion * 100.0).into());
    let (cifra, unidad) = bytes(p.velocidad);
    v.set_velocidad(cifra.into());
    v.set_unidad_velocidad(format!("{unidad}/s").into());
    v.set_ficheros(format!("{} de {}", p.ficheros_hechos, p.ficheros_total).into());
    v.set_restante(match p.restante_s {
        Some(s) if s >= 60 => format!("{} min", s.div_ceil(60)).into(),
        Some(s) => format!("{s} s").into(),
        None => "calculando…".into(),
    });
    if let Some(f) = &p.fichero_actual {
        v.set_fichero_actual(f.to_string().into());
    }
}

/// Bytes en unidades decimales, con coma (el formato de verdad es de C).
fn bytes(n: u64) -> (String, &'static str) {
    const UNIDADES: [&str; 5] = ["B", "kB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1000.0 && i + 1 < UNIDADES.len() {
        v /= 1000.0;
        i += 1;
    }
    let texto = if i == 0 {
        format!("{n}")
    } else {
        format!("{v:.1}").replace('.', ",")
    };
    (texto, UNIDADES[i])
}

fn nombre_corto(ruta: &std::path::Path) -> String {
    ruta.file_name().map_or_else(
        || ruta.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_con_coma() {
        assert_eq!(bytes(999), ("999".into(), "B"));
        assert_eq!(bytes(85_300_000), ("85,3".into(), "MB"));
    }
}
