// SPDX-License-Identifier: GPL-3.0-or-later

//! Que la ventana quepa en la pantalla al abrirse (ventana-windows).
//!
//! Slint la crea con el tamaño preferido de `ui/app.slint` (900×640 lógicos
//! sin copias), sin mirar la pantalla. En un portátil de 1366×768 a 150 %
//! (911×512 lógicos) quedaría más alta que la pantalla, con el borde de abajo
//! detrás de la barra de tareas. Aquí, en cuanto existe la ventana de winit,
//! se encoge a lo que cabe y se centra en su monitor.
//!
//! winit 0.30 no da el área de trabajo (la pantalla sin la barra de tareas
//! ni el Dock): se deja un margen fijo, [`MARGEN_ALTO`] y [`MARGEN_ANCHO`].

use slint::winit_030::winit;

/// Parte del alto de la pantalla que puede ocupar la ventana, con su marco:
/// el resto es para la barra de tareas (48 px a 100 % en Windows 11) o el
/// Dock y la barra de menús de macOS.
const MARGEN_ALTO: f64 = 0.90;
/// Parte del ancho.
const MARGEN_ANCHO: f64 = 0.96;

/// `min-width` y `min-height` de `VentanaPrincipal` (ui/app.slint).
const MINIMO_LOGICO: (f64, f64) = (400.0, 300.0);

/// Un rectángulo en píxeles físicos.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    /// Esquina superior izquierda.
    pub x: i32,
    /// Esquina superior izquierda.
    pub y: i32,
    /// Ancho.
    pub ancho: u32,
    /// Alto.
    pub alto: u32,
}

/// Dónde poner la ventana para que quepa en `monitor`.
///
/// `ventana` es el rectángulo exterior (con el marco) y `marco`, lo que el
/// marco añade al interior (ancho, alto). Devuelve el tamaño interior nuevo y
/// la posición exterior nueva, o `None` si ya cabe entera. `minimo` es el
/// tamaño interior mínimo de la ventana, en píxeles físicos.
#[must_use]
pub fn encajar(
    monitor: Rect,
    ventana: Rect,
    marco: (u32, u32),
    minimo: (u32, u32),
) -> Option<((u32, u32), (i32, i32))> {
    // Nunca por debajo del mínimo de la ventana (con su marco): en una
    // pantalla aún más pequeña, mejor que sobresalga a que se corte dentro.
    let max_ancho = ((f64::from(monitor.ancho) * MARGEN_ANCHO) as u32).max(minimo.0 + marco.0);
    let max_alto = ((f64::from(monitor.alto) * MARGEN_ALTO) as u32).max(minimo.1 + marco.1);
    let ancho = ventana.ancho.min(max_ancho);
    let alto = ventana.alto.min(max_alto);
    let dentro = |v: i32, tam: u32, ini: i32, total: u32| {
        v >= ini && i64::from(v) + i64::from(tam) <= i64::from(ini) + i64::from(total)
    };
    let cabe = ancho == ventana.ancho
        && alto == ventana.alto
        && dentro(ventana.x, ventana.ancho, monitor.x, monitor.ancho)
        && dentro(ventana.y, ventana.alto, monitor.y, max_alto);
    if cabe {
        return None;
    }
    let interior = (
        ancho.saturating_sub(marco.0).max(1),
        alto.saturating_sub(marco.1).max(1),
    );
    // Centrada en horizontal; en vertical, centrada en la parte útil.
    let x = monitor.x + i32::try_from(monitor.ancho.saturating_sub(ancho) / 2).unwrap_or(0);
    let y =
        monitor.y + i32::try_from(max_alto.min(monitor.alto).saturating_sub(alto) / 2).unwrap_or(0);
    Some((interior, (x, y)))
}

/// Encoge y centra la ventana de winit si no cabe en su monitor. No hace
/// nada si no se sabe el monitor (Wayland no da la posición: allí manda el
/// compositor, que ya la ajusta).
pub fn encajar_ventana(ventana: &winit::window::Window) {
    let Some(monitor) = ventana.current_monitor() else {
        return;
    };
    let (Ok(pos), pos_monitor) = (ventana.outer_position(), monitor.position()) else {
        return;
    };
    let (fuera, dentro, pantalla) = (ventana.outer_size(), ventana.inner_size(), monitor.size());
    let rect_monitor = Rect {
        x: pos_monitor.x,
        y: pos_monitor.y,
        ancho: pantalla.width,
        alto: pantalla.height,
    };
    let rect_ventana = Rect {
        x: pos.x,
        y: pos.y,
        ancho: fuera.width,
        alto: fuera.height,
    };
    let marco = (
        fuera.width.saturating_sub(dentro.width),
        fuera.height.saturating_sub(dentro.height),
    );
    // El mínimo de ui/app.slint (400×300 lógicos) a la escala de la ventana.
    let escala = ventana.scale_factor();
    let minimo = (
        (MINIMO_LOGICO.0 * escala).ceil() as u32,
        (MINIMO_LOGICO.1 * escala).ceil() as u32,
    );
    if let Some(((ancho, alto), (x, y))) = encajar(rect_monitor, rect_ventana, marco, minimo) {
        let _ = ventana.request_inner_size(winit::dpi::PhysicalSize::new(ancho, alto));
        ventana.set_outer_position(winit::dpi::PhysicalPosition::new(x, y));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FHD: Rect = Rect {
        x: 0,
        y: 0,
        ancho: 1920,
        alto: 1080,
    };

    #[test]
    fn si_cabe_no_se_toca() {
        let v = Rect {
            x: 100,
            y: 100,
            ancho: 1125 + 16,
            alto: 800 + 39,
        };
        assert_eq!(encajar(FHD, v, (16, 39), (400, 300)), None);
    }

    #[test]
    fn mas_alta_que_la_pantalla_se_encoge_y_se_centra() {
        // 1366×768 a 150 %: 900×640 lógicos son 1350×960 físicos.
        let m = Rect {
            x: 0,
            y: 0,
            ancho: 1366,
            alto: 768,
        };
        let v = Rect {
            x: 26,
            y: 26,
            ancho: 1350 + 16,
            alto: 960 + 46,
        };
        let ((ancho, alto), (x, y)) = encajar(m, v, (16, 46), (400, 300)).expect("no cabe");
        assert_eq!(alto + 46, 691, "el 90 % de 768");
        assert!(ancho + 16 <= 1311, "el 96 % de 1366: {ancho}");
        assert!(x >= 0 && y >= 0);
        assert!(y as u32 + alto + 46 <= 768);
    }

    #[test]
    fn cabe_pero_se_sale_por_abajo_se_mueve() {
        let v = Rect {
            x: 200,
            y: 600,
            ancho: 916,
            alto: 686,
        };
        let ((ancho, alto), (_, y)) = encajar(FHD, v, (16, 46), (400, 300)).expect("se sale");
        assert_eq!((ancho, alto), (900, 640), "el tamaño no cambia");
        assert!(y as u32 + 686 <= 972);
    }

    #[test]
    fn nunca_por_debajo_del_minimo() {
        // 800×600 a 200 %: el mínimo (800×600 físicos) no cabe; se queda en él.
        let m = Rect {
            x: 0,
            y: 0,
            ancho: 800,
            alto: 600,
        };
        let v = Rect {
            x: 0,
            y: 0,
            ancho: 1816,
            alto: 1326,
        };
        let ((ancho, alto), _) = encajar(m, v, (16, 46), (800, 600)).expect("no cabe");
        assert_eq!((ancho, alto), (800, 600));
    }

    #[test]
    fn segundo_monitor_a_la_derecha() {
        let m = Rect {
            x: 1920,
            y: 0,
            ancho: 1280,
            alto: 720,
        };
        let v = Rect {
            x: 1950,
            y: 30,
            ancho: 1366,
            alto: 1006,
        };
        let (_, (x, y)) = encajar(m, v, (16, 46), (400, 300)).expect("no cabe");
        assert!(x >= 1920 && y >= 0);
    }
}
