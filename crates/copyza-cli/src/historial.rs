// SPDX-License-Identifier: GPL-3.0-or-later

//! `copyza historial`: las copias terminadas, las de la CLI y las de la GUI
//! (fase3 §3.4). Lee el mismo historial que la ventana, así que todo lo que
//! enseña la GUI se puede pedir también desde la terminal.

use std::io::Write;
use std::path::PathBuf;

use clap::{Args, ValueEnum};
use copyza_core::historial::ErrorHistorial;
use copyza_core::{EntradaHistorial, Filtro, Historial, InformeExportado, Operacion, Resultado};

use crate::{codigos, formato, salida};

/// Entradas que se enseñan si no se dice otra cosa.
const LIMITE_POR_DEFECTO: usize = 20;

#[derive(Args, Debug)]
#[command(next_help_heading = "Opciones")]
pub struct ArgsHistorial {
    /// Palabras que tienen que salir en el origen o el destino (sin
    /// distinguir mayúsculas)
    #[arg(value_name = "TEXTO", help_heading = "Argumentos")]
    texto: Vec<String>,

    /// Solo las que empezaron este día o después (AAAA-MM-DD, UTC)
    #[arg(long, value_name = "FECHA", value_parser = fecha)]
    desde: Option<i64>,

    /// Solo las que empezaron este día o antes (AAAA-MM-DD, UTC)
    #[arg(long, value_name = "FECHA", value_parser = fecha)]
    hasta: Option<i64>,

    /// Solo con este resultado (se puede repetir)
    #[arg(long, value_enum, value_name = "RESULTADO")]
    resultado: Vec<ResultadoCli>,

    /// Como mucho N entradas, las más recientes (0 = todas)
    #[arg(short = 'n', long, value_name = "N", default_value_t = LIMITE_POR_DEFECTO)]
    limite: usize,

    /// Una entrada por línea en JSON (JSON Lines)
    #[arg(long)]
    json: bool,

    /// Escribe en stdout el informe completo de una entrada en JSON (su
    /// clave, o el identificador de la tarea o su principio)
    #[arg(long, value_name = "ID", conflicts_with_all = ["exportar", "borrar", "retener"])]
    informe: Option<String>,

    /// Exporta el informe de una entrada a CARPETA: JSON y, si lo tiene, el
    /// manifiesto
    #[arg(long, num_args = 2, value_names = ["ID", "CARPETA"], conflicts_with_all = ["borrar", "retener"])]
    exportar: Option<Vec<String>>,

    /// Borra una entrada
    #[arg(long, value_name = "ID", conflicts_with = "retener")]
    borrar: Option<String>,

    /// Cambia cuántas entradas se guardan (5 000 por defecto) y borra las
    /// más antiguas que sobren
    #[arg(long, value_name = "N")]
    retener: Option<usize>,

    /// Carpeta de los diarios (el historial está en su subcarpeta «historial»)
    #[arg(long, value_name = "CARPETA")]
    diarios: Option<PathBuf>,
}

#[derive(ValueEnum, Clone, Copy, Debug)]
enum ResultadoCli {
    /// Todo copiado
    Completada,
    /// Con errores o ficheros saltados
    ConErrores,
    /// Cancelada
    Cancelada,
    /// Fallida
    Fallida,
}

impl From<ResultadoCli> for Resultado {
    fn from(r: ResultadoCli) -> Self {
        match r {
            ResultadoCli::Completada => Self::Completada,
            ResultadoCli::ConErrores => Self::CompletadaConErrores,
            ResultadoCli::Cancelada => Self::Cancelada,
            ResultadoCli::Fallida => Self::Fallida,
        }
    }
}

const MS_DIA: i64 = 86_400_000;

/// `AAAA-MM-DD` → ms desde 1970 al empezar ese día (UTC).
fn fecha(texto: &str) -> Result<i64, String> {
    let error = || format!("«{texto}» no es una fecha AAAA-MM-DD");
    let mut partes = texto.trim().splitn(3, '-');
    let mut num = || -> Result<i64, String> {
        partes
            .next()
            .and_then(|p| p.parse::<i64>().ok())
            .ok_or_else(error)
    };
    let (a, m, d) = (num()?, num()?, num()?);
    if !(1970..=9999).contains(&a) || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return Err(error());
    }
    Ok(dias_desde_civil(a, m, d) * MS_DIA)
}

/// Días desde 1970-01-01 (algoritmo de Howard Hinnant).
fn dias_desde_civil(a: i64, m: i64, d: i64) -> i64 {
    let a = if m <= 2 { a - 1 } else { a };
    let era = a.div_euclid(400);
    let ade = a - era * 400;
    let mp = (m + 9) % 12;
    let dda = (153 * mp + 2) / 5 + d - 1;
    let dde = ade * 365 + ade / 4 - ade / 100 + dda;
    era * 146_097 + dde - 719_468
}

/// `AAAA-MM-DD HH:MM` (UTC) de unos ms desde 1970.
pub fn fecha_hora(ms: i64) -> String {
    let dias = ms.div_euclid(MS_DIA);
    let resto = ms.rem_euclid(MS_DIA) / 1000;
    let z = dias + 719_468;
    let era = z.div_euclid(146_097);
    let dde = z - era * 146_097;
    let ade = (dde - dde / 1460 + dde / 36_524 - dde / 146_096) / 365;
    let dda = dde - (365 * ade + ade / 4 - ade / 100);
    let mp = (5 * dda + 2) / 153;
    let d = dda - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let a = ade + era * 400 + i64::from(m <= 2);
    format!(
        "{a:04}-{m:02}-{d:02} {:02}:{:02}",
        resto / 3600,
        (resto / 60) % 60
    )
}

fn resultado_texto(r: Resultado) -> &'static str {
    match r {
        Resultado::Completada => "completada",
        Resultado::CompletadaConErrores => "con errores",
        Resultado::Cancelada => "cancelada",
        Resultado::Fallida => "fallida",
    }
}

fn fallo(e: &ErrorHistorial) -> u8 {
    salida::error_general(&e.to_string());
    codigos::FALLIDA
}

fn buscar_entrada(h: &Historial, id: &str) -> Result<EntradaHistorial, u8> {
    match h.entrada(id) {
        Ok(Some(e)) => Ok(e),
        Ok(None) => {
            salida::error_general(&format!("no hay ninguna entrada «{id}» en el historial"));
            Err(codigos::USO)
        }
        Err(e) => Err(fallo(&e)),
    }
}

pub fn ejecutar(a: ArgsHistorial) -> u8 {
    let h = match Historial::para_diarios(a.diarios.as_deref()) {
        Ok(h) => h,
        Err(e) => return fallo(&e),
    };
    let mut out = std::io::stdout().lock();

    if let Some(n) = a.retener {
        if n == 0 {
            salida::error_general("--retener tiene que ser al menos 1");
            return codigos::USO;
        }
        return match h.fijar_retencion(n) {
            Ok(borradas) => {
                let _ = writeln!(
                    out,
                    "El historial guarda ahora como mucho {} entradas; {} {}.",
                    formato::entero(n as u64),
                    formato::entero(borradas as u64),
                    formato::plural(borradas as u64, "borrada", "borradas")
                );
                codigos::EXITO
            }
            Err(e) => fallo(&e),
        };
    }
    if let Some(id) = &a.borrar {
        let e = match buscar_entrada(&h, id) {
            Ok(e) => e,
            Err(c) => return c,
        };
        return match h.borrar(&e.clave) {
            Ok(_) => {
                let _ = writeln!(out, "Borrada la entrada {}.", e.clave);
                codigos::EXITO
            }
            Err(e) => fallo(&e),
        };
    }
    if let Some(id) = &a.informe {
        let e = match buscar_entrada(&h, id) {
            Ok(e) => e,
            Err(c) => return c,
        };
        return match serde_json::to_string_pretty(&InformeExportado::from(&e)) {
            Ok(j) => {
                let _ = writeln!(out, "{j}");
                codigos::EXITO
            }
            Err(e) => {
                salida::error_general(&e.to_string());
                codigos::FALLIDA
            }
        };
    }
    if let Some(v) = &a.exportar {
        let [id, carpeta] = v.as_slice() else {
            return codigos::USO;
        };
        let e = match buscar_entrada(&h, id) {
            Ok(e) => e,
            Err(c) => return c,
        };
        return match h.exportar(&e, std::path::Path::new(carpeta)) {
            Ok(x) => {
                let _ = writeln!(out, "{}", x.json.display());
                if let Some(m) = x.manifiesto {
                    let _ = writeln!(out, "{}", m.display());
                }
                codigos::EXITO
            }
            Err(e) => fallo(&e),
        };
    }

    let filtro = Filtro {
        texto: a.texto.join(" "),
        desde_ms: a.desde,
        hasta_ms: a.hasta.map(|h| h + MS_DIA),
        resultados: a.resultado.iter().map(|r| (*r).into()).collect(),
        limite: (a.limite > 0).then_some(a.limite),
    };
    let entradas = match h.buscar(&filtro) {
        Ok(v) => v,
        Err(e) => return fallo(&e),
    };
    if a.json {
        for e in &entradas {
            if let Ok(l) = serde_json::to_string(e) {
                let _ = writeln!(out, "{l}");
            }
        }
        return codigos::EXITO;
    }
    if entradas.is_empty() {
        let _ = writeln!(out, "No hay ninguna copia en el historial que encaje.");
        return codigos::EXITO;
    }
    for e in &entradas {
        let i = &e.informe;
        let verbo = if e.peticion.operacion == Operacion::Mover {
            "mover"
        } else {
            "copiar"
        };
        let origen = match e.peticion.origenes.as_slice() {
            [uno] => uno.to_string(),
            v => format!("{} orígenes", v.len()),
        };
        let errores = if e.errores_total > 0 {
            format!(
                ", {} {}",
                formato::entero(e.errores_total),
                formato::plural(e.errores_total, "error", "errores")
            )
        } else {
            String::new()
        };
        let _ = writeln!(
            out,
            "{}  {:<11} {verbo} {origen} → {}\n                  {} {} ({}) en {}{errores} · {}",
            fecha_hora(i.inicio_ms),
            resultado_texto(i.resultado),
            e.peticion.destino,
            formato::entero(i.ficheros),
            formato::plural(i.ficheros, "fichero", "ficheros"),
            formato::bytes(i.bytes),
            formato::duracion_ms(i.duracion_ms),
            i.id_tarea,
        );
    }
    let _ = writeln!(
        out,
        "\nFechas en UTC. Informe completo: copyza historial --informe ID"
    );
    codigos::EXITO
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fechas_de_ida_y_vuelta() {
        assert_eq!(fecha("1970-01-01"), Ok(0));
        assert_eq!(fecha("2000-03-01"), Ok(951_868_800_000));
        let ms = fecha("2026-12-21").expect("fecha");
        assert_eq!(
            fecha_hora(ms + 13 * 3_600_000 + 5 * 60_000),
            "2026-12-21 13:05"
        );
        assert_eq!(
            fecha_hora(fecha("2024-02-29").expect("bisiesto")),
            "2024-02-29 00:00"
        );
        assert!(fecha("2026-13-01").is_err());
        assert!(fecha("ayer").is_err());
    }
}
