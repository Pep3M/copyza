// SPDX-License-Identifier: GPL-3.0-or-later

//! Fechas de la interfaz, en hora local: el único sitio que las escribe
//! (panel de conflictos, historial e informe en texto).
//!
//! El motor, el JSON y la CLI siguen en milisegundos desde 1970 (UTC): aquí
//! solo se les suma el desfase de la [`Zona`], que se pide para cada fecha
//! porque cambia con el horario de verano.

use crate::formato::Idioma;

/// Zona horaria con la que se escriben las fechas.
#[derive(Debug, Clone, Copy, Default)]
pub enum Zona {
    /// La del sistema, con las reglas de horario de verano de cada fecha.
    #[default]
    Sistema,
    /// Desfase en segundos al este de UTC para cada instante (ms desde 1970).
    /// Es la de los tests, que no pueden depender de la máquina.
    Reglas(fn(i64) -> i32),
}

impl Zona {
    /// UTC.
    pub const UTC: Self = Self::Reglas(|_| 0);

    /// Segundos al este de UTC en el instante `ms`.
    pub fn desfase(self, ms: i64) -> i32 {
        match self {
            // Fuera de lo que admite jiff (años -9999 a 9999) no hay reglas
            // que aplicar: se queda en UTC. Si no se sabe la zona del
            // sistema, jiff usa UTC.
            Self::Sistema => jiff::Timestamp::from_millisecond(ms)
                .map_or(0, |t| jiff::tz::TimeZone::system().to_offset(t).seconds()),
            Self::Reglas(f) => f(ms),
        }
    }
}

/// Fecha y hora local: «21/12/2026 15:03» (es) o «2026-12-21 15:03» (en).
pub fn fecha_hora(ms: i64, idioma: Idioma, zona: Zona) -> String {
    let s = ms.div_euclid(1000) + i64::from(zona.desfase(ms));
    let (a, m, d) = civil(s.div_euclid(86_400));
    let resto = s.rem_euclid(86_400);
    let (h, min) = (resto / 3600, resto / 60 % 60);
    match idioma {
        Idioma::Es => format!("{d:02}/{m:02}/{a:04} {h:02}:{min:02}"),
        Idioma::En => format!("{a:04}-{m:02}-{d:02} {h:02}:{min:02}"),
    }
}

/// Como [`fecha_hora`], con el desfase detrás: «21/12/2026 15:03 (UTC+01:00)».
/// Para el detalle y el informe exportado, que se puede leer en otra zona.
pub fn fecha_hora_con_desfase(ms: i64, idioma: Idioma, zona: Zona) -> String {
    let minutos = zona.desfase(ms) / 60;
    let signo = if minutos < 0 { '-' } else { '+' };
    let (h, min) = (minutos.abs() / 60, minutos.abs() % 60);
    format!(
        "{} (UTC{signo}{h:02}:{min:02})",
        fecha_hora(ms, idioma, zona)
    )
}

// --- R5: pestaña Registro (días y horas sueltos) ---

/// Un instante en hora local, por partes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Local {
    /// Días desde el 1/1/1970 local (para saber si dos instantes caen el
    /// mismo día, o si es hoy o ayer).
    pub dias: i64,
    /// Año.
    pub ano: i64,
    /// Mes, de 1 a 12.
    pub mes: i64,
    /// Día del mes, de 1 a 31.
    pub dia: i64,
    /// Hora, de 0 a 23.
    pub hora: i64,
    /// Minuto.
    pub minuto: i64,
    /// Segundo.
    pub segundo: i64,
}

/// `ms` (desde 1970, UTC) en hora local de `zona`, por partes.
pub fn local(ms: i64, zona: Zona) -> Local {
    let s = ms.div_euclid(1000) + i64::from(zona.desfase(ms));
    let dias = s.div_euclid(86_400);
    let (ano, mes, dia) = civil(dias);
    let resto = s.rem_euclid(86_400);
    Local {
        dias,
        ano,
        mes,
        dia,
        hora: resto / 3600,
        minuto: resto / 60 % 60,
        segundo: resto % 60,
    }
}
// --- fin R5 ---

/// (año, mes, día) de unos días desde 1970 (algoritmo de Howard Hinnant,
/// calendario gregoriano proléptico).
fn civil(dias: i64) -> (i64, i64, i64) {
    let z = dias + 719_468;
    let era = z.div_euclid(146_097);
    let dde = z.rem_euclid(146_097);
    let ade = (dde - dde / 1460 + dde / 36_524 - dde / 146_096) / 365;
    let dda = dde - (365 * ade + ade / 4 - ade / 100);
    let mp = (5 * dda + 2) / 153;
    let d = dda - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (ade + era * 400 + i64::from(m <= 2), m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 25/10/2026 01:00 UTC: fin del horario de verano en Europa.
    const FIN_VERANO: i64 = 1_792_890_000_000;

    /// Como Madrid en otoño de 2026: UTC+2 hasta el cambio y UTC+1 después.
    const MADRID: Zona = Zona::Reglas(|ms| if ms < FIN_VERANO { 7200 } else { 3600 });

    #[test]
    fn fechas_conocidas_en_utc() {
        let es = |ms| fecha_hora(ms, Idioma::Es, Zona::UTC);
        assert_eq!(es(0), "01/01/1970 00:00");
        assert_eq!(es(1_797_861_780_000), "21/12/2026 14:03");
        assert_eq!(es(951_782_400_000), "29/02/2000 00:00");
        assert_eq!(es(-1000), "31/12/1969 23:59");
        assert_eq!(
            fecha_hora(1_797_861_780_000, Idioma::En, Zona::UTC),
            "2026-12-21 14:03"
        );
    }

    #[test]
    fn cada_fecha_con_su_desfase() {
        let es = |ms| fecha_hora_con_desfase(ms, Idioma::Es, MADRID);
        assert_eq!(es(FIN_VERANO - 60_000), "25/10/2026 02:59 (UTC+02:00)");
        assert_eq!(es(FIN_VERANO), "25/10/2026 02:00 (UTC+01:00)");
        assert_eq!(es(1_797_861_780_000), "21/12/2026 15:03 (UTC+01:00)");
    }

    #[test]
    fn el_desfase_cambia_de_dia_y_admite_medias_horas() {
        let terranova = Zona::Reglas(|_| -(3 * 3600 + 1800));
        assert_eq!(
            fecha_hora_con_desfase(0, Idioma::En, terranova),
            "1969-12-31 20:30 (UTC-03:30)"
        );
        let india = Zona::Reglas(|_| 5 * 3600 + 1800);
        assert_eq!(
            fecha_hora_con_desfase(0, Idioma::Es, india),
            "01/01/1970 05:30 (UTC+05:30)"
        );
    }

    /// Fechas absurdas de un fichero no hacen caer la interfaz.
    #[test]
    fn la_zona_del_sistema_admite_cualquier_fecha() {
        for ms in [
            0,
            -11_644_473_600_000,
            -62_200_000_000_000,
            253_402_300_800_000,
            8_000_000_000_000_000,
            -8_000_000_000_000_000,
            i64::MAX,
            i64::MIN,
        ] {
            assert!(Zona::Sistema.desfase(ms).abs() <= 26 * 3600, "{ms}");
            assert!(!fecha_hora(ms, Idioma::Es, Zona::Sistema).is_empty());
        }
    }

    /// Lo que lee el test siguiente en un proceso aparte.
    #[cfg(unix)]
    #[test]
    fn hijo_con_su_zona() {
        if std::env::var_os("COPYZA_PRUEBA_ZONA").is_some() {
            // Julio y diciembre de 2026.
            assert_eq!(Zona::Sistema.desfase(1_784_000_000_000), 7200);
            assert_eq!(Zona::Sistema.desfase(1_797_861_780_000), 3600);
        }
    }

    /// La zona del sistema aplica el horario de verano de cada fecha. En un
    /// proceso hijo, para no tocar el entorno de este con más hilos.
    #[cfg(unix)]
    #[test]
    fn la_zona_del_sistema_sigue_el_horario_de_verano() {
        let salida = std::process::Command::new(std::env::current_exe().expect("exe"))
            .args(["--exact", "fecha::tests::hijo_con_su_zona"])
            .env("TZ", "CET-1CEST,M3.5.0,M10.5.0/3")
            .env("COPYZA_PRUEBA_ZONA", "1")
            .output()
            .expect("hijo");
        let texto = String::from_utf8_lossy(&salida.stdout);
        assert!(
            salida.status.success() && texto.contains("1 passed"),
            "{texto}"
        );
    }
}
