// SPDX-License-Identifier: GPL-3.0-or-later

//! Cuándo se ejecuta una copia programada y cómo se escribe para cada
//! programador: `OnCalendar` de systemd, la línea de cron, el
//! `StartCalendarInterval` de launchd y los disparadores del Programador de
//! tareas de Windows.
//!
//! Solo tres formas, las que cubren las copias de seguridad de casa: cada
//! día a una hora, ciertos días de la semana a una hora y cada N horas. La
//! hora es la local del equipo (la que usan los cuatro programadores).

use serde::{Deserialize, Serialize};

use crate::Error;

/// Día de la semana.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dia {
    /// Lunes.
    Lunes,
    /// Martes.
    Martes,
    /// Miércoles.
    Miercoles,
    /// Jueves.
    Jueves,
    /// Viernes.
    Viernes,
    /// Sábado.
    Sabado,
    /// Domingo.
    Domingo,
}

impl Dia {
    /// Todos, de lunes a domingo.
    pub const TODOS: [Dia; 7] = [
        Dia::Lunes,
        Dia::Martes,
        Dia::Miercoles,
        Dia::Jueves,
        Dia::Viernes,
        Dia::Sabado,
        Dia::Domingo,
    ];

    /// Abreviatura en español: «lun», «mar», «mié»…
    pub fn corto(self) -> &'static str {
        match self {
            Self::Lunes => "lun",
            Self::Martes => "mar",
            Self::Miercoles => "mié",
            Self::Jueves => "jue",
            Self::Viernes => "vie",
            Self::Sabado => "sáb",
            Self::Domingo => "dom",
        }
    }

    /// Nombre en inglés de systemd («Mon»…).
    fn systemd(self) -> &'static str {
        match self {
            Self::Lunes => "Mon",
            Self::Martes => "Tue",
            Self::Miercoles => "Wed",
            Self::Jueves => "Thu",
            Self::Viernes => "Fri",
            Self::Sabado => "Sat",
            Self::Domingo => "Sun",
        }
    }

    /// Número de cron y de launchd: 0 = domingo.
    fn numero(self) -> u8 {
        match self {
            Self::Domingo => 0,
            Self::Lunes => 1,
            Self::Martes => 2,
            Self::Miercoles => 3,
            Self::Jueves => 4,
            Self::Viernes => 5,
            Self::Sabado => 6,
        }
    }

    /// Elemento de `<DaysOfWeek>` del Programador de tareas.
    fn windows(self) -> &'static str {
        match self {
            Self::Lunes => "Monday",
            Self::Martes => "Tuesday",
            Self::Miercoles => "Wednesday",
            Self::Jueves => "Thursday",
            Self::Viernes => "Friday",
            Self::Sabado => "Saturday",
            Self::Domingo => "Sunday",
        }
    }

    /// Lee «lun», «lunes», «mie», «miércoles», «mon»… sin distinguir
    /// mayúsculas ni tildes.
    pub fn desde_texto(t: &str) -> Option<Self> {
        let t: String = t
            .trim()
            .to_lowercase()
            .chars()
            .map(|c| match c {
                'á' => 'a',
                'é' => 'e',
                'í' => 'i',
                'ó' => 'o',
                'ú' => 'u',
                otro => otro,
            })
            .collect();
        Some(match t.as_str() {
            "l" | "lu" | "lun" | "lunes" | "mon" | "monday" => Self::Lunes,
            "ma" | "mar" | "martes" | "tue" | "tuesday" => Self::Martes,
            "x" | "mi" | "mie" | "miercoles" | "wed" | "wednesday" => Self::Miercoles,
            "j" | "ju" | "jue" | "jueves" | "thu" | "thursday" => Self::Jueves,
            "v" | "vi" | "vie" | "viernes" | "fri" | "friday" => Self::Viernes,
            "s" | "sa" | "sab" | "sabado" | "sat" | "saturday" => Self::Sabado,
            "d" | "do" | "dom" | "domingo" | "sun" | "sunday" => Self::Domingo,
            _ => return None,
        })
    }
}

/// Cuándo se ejecuta.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "tipo", rename_all = "snake_case")]
pub enum Horario {
    /// Cada día a una hora.
    Diaria {
        /// Hora (0-23).
        hora: u8,
        /// Minuto (0-59).
        minuto: u8,
    },
    /// Ciertos días de la semana a una hora.
    Semanal {
        /// Días (ordenados, sin repetir, al menos uno).
        dias: Vec<Dia>,
        /// Hora (0-23).
        hora: u8,
        /// Minuto (0-59).
        minuto: u8,
    },
    /// Cada N horas, en punto, empezando a medianoche.
    CadaHoras {
        /// Horas entre ejecuciones (1-24).
        horas: u8,
    },
}

/// Lee «HH:MM» (o «H»).
pub fn hora_desde_texto(t: &str) -> Result<(u8, u8), Error> {
    let mal = || {
        Error::Valor(format!(
            "hora no válida «{t}»: se escribe HH:MM, p. ej. 03:30"
        ))
    };
    let (h, m) = match t.trim().split_once(':') {
        Some((h, m)) => (h, m),
        None => (t.trim(), "0"),
    };
    let h: u8 = h.parse().map_err(|_| mal())?;
    let m: u8 = m.parse().map_err(|_| mal())?;
    if h > 23 || m > 59 {
        return Err(mal());
    }
    Ok((h, m))
}

impl Horario {
    /// El horario de las opciones de la CLI: `--hora HH:MM` (cada día),
    /// con `--dias lun,mie` (esos días) o `--cada-horas N`.
    pub fn desde_opciones(
        hora: Option<&str>,
        dias: Option<&str>,
        cada_horas: Option<u8>,
    ) -> Result<Self, Error> {
        match (hora, dias, cada_horas) {
            (None, None, Some(n)) => {
                if (1..=24).contains(&n) {
                    Ok(Self::CadaHoras { horas: n })
                } else {
                    Err(Error::Valor("--cada-horas va de 1 a 24".to_owned()))
                }
            }
            (_, _, Some(_)) => Err(Error::Valor(
                "--cada-horas no se combina con --hora ni con --dias".to_owned(),
            )),
            (None, _, None) => Err(Error::Valor(
                "falta cuándo: --hora HH:MM (con --dias si no es cada día) o --cada-horas N"
                    .to_owned(),
            )),
            (Some(h), None, None) => {
                let (hora, minuto) = hora_desde_texto(h)?;
                Ok(Self::Diaria { hora, minuto })
            }
            (Some(h), Some(d), None) => {
                let (hora, minuto) = hora_desde_texto(h)?;
                let mut dias = Vec::new();
                for parte in d.split([',', ' ']).filter(|p| !p.trim().is_empty()) {
                    let dia = Dia::desde_texto(parte).ok_or_else(|| {
                        Error::Valor(format!(
                            "día no válido «{parte}» (lun, mar, mie, jue, vie, sab, dom)"
                        ))
                    })?;
                    dias.push(dia);
                }
                dias.sort();
                dias.dedup();
                match dias.len() {
                    0 => Err(Error::Valor("--dias está vacío".to_owned())),
                    7 => Ok(Self::Diaria { hora, minuto }),
                    _ => Ok(Self::Semanal { dias, hora, minuto }),
                }
            }
        }
    }

    /// Comprueba los rangos (para lo que viene de un fichero o de la
    /// ventana).
    pub fn comprobar(&self) -> Result<(), Error> {
        let ok = match self {
            Self::Diaria { hora, minuto } => *hora < 24 && *minuto < 60,
            Self::Semanal { dias, hora, minuto } => !dias.is_empty() && *hora < 24 && *minuto < 60,
            Self::CadaHoras { horas } => (1..=24).contains(horas),
        };
        if ok {
            Ok(())
        } else {
            Err(Error::Valor("horario no válido".to_owned()))
        }
    }

    /// Texto para la lista y la ventana: «cada día a las 03:00», «lun, mié
    /// a las 03:00», «cada 6 h».
    pub fn texto(&self) -> String {
        match self {
            Self::Diaria { hora, minuto } => format!("cada día a las {hora:02}:{minuto:02}"),
            Self::Semanal { dias, hora, minuto } => format!(
                "{} a las {hora:02}:{minuto:02}",
                dias.iter()
                    .map(|d| d.corto())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::CadaHoras { horas: 1 } => "cada hora".to_owned(),
            Self::CadaHoras { horas: 24 } => "cada día a las 00:00".to_owned(),
            Self::CadaHoras { horas } => format!("cada {horas} h"),
        }
    }

    /// `OnCalendar=` de un temporizador de systemd.
    pub fn systemd(&self) -> String {
        match self {
            Self::Diaria { hora, minuto } => format!("*-*-* {hora:02}:{minuto:02}:00"),
            Self::Semanal { dias, hora, minuto } => format!(
                "{} *-*-* {hora:02}:{minuto:02}:00",
                dias.iter()
                    .map(|d| d.systemd())
                    .collect::<Vec<_>>()
                    .join(",")
            ),
            Self::CadaHoras { horas: 24 } => "*-*-* 00:00:00".to_owned(),
            Self::CadaHoras { horas } => format!("*-*-* 00/{horas}:00:00"),
        }
    }

    /// Los cinco campos de cron (minuto, hora, día, mes, día de la semana).
    pub fn cron(&self) -> String {
        match self {
            Self::Diaria { hora, minuto } => format!("{minuto} {hora} * * *"),
            Self::Semanal { dias, hora, minuto } => format!(
                "{minuto} {hora} * * {}",
                dias.iter()
                    .map(|d| d.numero().to_string())
                    .collect::<Vec<_>>()
                    .join(",")
            ),
            Self::CadaHoras { horas: 24 } => "0 0 * * *".to_owned(),
            Self::CadaHoras { horas: 1 } => "0 * * * *".to_owned(),
            Self::CadaHoras { horas } => format!("0 */{horas} * * *"),
        }
    }

    /// Las claves de launchd (dentro del `<dict>` del plist):
    /// `StartCalendarInterval` o `StartInterval`.
    pub fn launchd(&self) -> String {
        let dict = |dia: Option<Dia>, hora: u8, minuto: u8| {
            let mut s = String::from("\t\t<dict>\n");
            if let Some(d) = dia {
                s += &format!(
                    "\t\t\t<key>Weekday</key>\n\t\t\t<integer>{}</integer>\n",
                    d.numero()
                );
            }
            s += &format!(
                "\t\t\t<key>Hour</key>\n\t\t\t<integer>{hora}</integer>\n\t\t\t<key>Minute</key>\n\t\t\t<integer>{minuto}</integer>\n\t\t</dict>\n"
            );
            s
        };
        match self {
            Self::Diaria { hora, minuto } => format!(
                "\t<key>StartCalendarInterval</key>\n\t<array>\n{}\t</array>\n",
                dict(None, *hora, *minuto)
            ),
            Self::Semanal { dias, hora, minuto } => format!(
                "\t<key>StartCalendarInterval</key>\n\t<array>\n{}\t</array>\n",
                dias.iter()
                    .map(|d| dict(Some(*d), *hora, *minuto))
                    .collect::<String>()
            ),
            Self::CadaHoras { horas } => format!(
                "\t<key>StartInterval</key>\n\t<integer>{}</integer>\n",
                u32::from(*horas) * 3600
            ),
        }
    }

    /// `<Triggers>` del XML del Programador de tareas. El inicio es una
    /// fecha pasada fija: la tarea vale desde ya.
    pub fn windows(&self) -> String {
        match self {
            Self::Diaria { hora, minuto } => format!(
                "    <CalendarTrigger>\n      <StartBoundary>2026-01-01T{hora:02}:{minuto:02}:00</StartBoundary>\n      <Enabled>true</Enabled>\n      <ScheduleByDay>\n        <DaysInterval>1</DaysInterval>\n      </ScheduleByDay>\n    </CalendarTrigger>\n"
            ),
            Self::Semanal { dias, hora, minuto } => format!(
                "    <CalendarTrigger>\n      <StartBoundary>2026-01-01T{hora:02}:{minuto:02}:00</StartBoundary>\n      <Enabled>true</Enabled>\n      <ScheduleByWeek>\n        <DaysOfWeek>\n{}        </DaysOfWeek>\n        <WeeksInterval>1</WeeksInterval>\n      </ScheduleByWeek>\n    </CalendarTrigger>\n",
                dias.iter()
                    .map(|d| format!("          <{}/>\n", d.windows()))
                    .collect::<String>()
            ),
            Self::CadaHoras { horas } => format!(
                "    <TimeTrigger>\n      <StartBoundary>2026-01-01T00:00:00</StartBoundary>\n      <Enabled>true</Enabled>\n      <Repetition>\n        <Interval>PT{horas}H</Interval>\n        <StopAtDurationEnd>false</StopAtDurationEnd>\n      </Repetition>\n    </TimeTrigger>\n"
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opciones_a_horario() {
        assert_eq!(
            Horario::desde_opciones(Some("3:05"), None, None).unwrap(),
            Horario::Diaria { hora: 3, minuto: 5 }
        );
        assert_eq!(
            Horario::desde_opciones(Some("22:00"), Some("mie,lun, Miércoles"), None).unwrap(),
            Horario::Semanal {
                dias: vec![Dia::Lunes, Dia::Miercoles],
                hora: 22,
                minuto: 0
            }
        );
        assert_eq!(
            Horario::desde_opciones(Some("1:00"), Some("l,ma,x,j,v,s,d"), None).unwrap(),
            Horario::Diaria { hora: 1, minuto: 0 }
        );
        assert_eq!(
            Horario::desde_opciones(None, None, Some(6)).unwrap(),
            Horario::CadaHoras { horas: 6 }
        );
        for (h, d, c) in [
            (None, None, None),
            (Some("24:00"), None, None),
            (Some("10:60"), None, None),
            (Some("x"), None, None),
            (Some("10:00"), Some("lunes,funday"), None),
            (None, None, Some(0)),
            (None, None, Some(25)),
            (Some("10:00"), None, Some(2)),
        ] {
            assert!(
                Horario::desde_opciones(h, d, c).is_err(),
                "{h:?} {d:?} {c:?}"
            );
        }
    }

    #[test]
    fn formatos_de_cada_programador() {
        let d = Horario::Diaria { hora: 3, minuto: 5 };
        let s = Horario::Semanal {
            dias: vec![Dia::Lunes, Dia::Domingo],
            hora: 22,
            minuto: 30,
        };
        let c = Horario::CadaHoras { horas: 6 };
        assert_eq!(d.systemd(), "*-*-* 03:05:00");
        assert_eq!(s.systemd(), "Mon,Sun *-*-* 22:30:00");
        assert_eq!(c.systemd(), "*-*-* 00/6:00:00");
        assert_eq!(d.cron(), "5 3 * * *");
        assert_eq!(s.cron(), "30 22 * * 1,0");
        assert_eq!(c.cron(), "0 */6 * * *");
        assert!(
            s.launchd()
                .contains("<key>Weekday</key>\n\t\t\t<integer>0</integer>")
        );
        assert!(c.launchd().contains("<integer>21600</integer>"));
        assert!(s.windows().contains("<Monday/>") && s.windows().contains("<Sunday/>"));
        assert!(c.windows().contains("<Interval>PT6H</Interval>"));
        assert_eq!(d.texto(), "cada día a las 03:05");
        assert_eq!(s.texto(), "lun, dom a las 22:30");
        assert_eq!(c.texto(), "cada 6 h");
    }
}
