// SPDX-License-Identifier: GPL-3.0-or-later

//! `copyza historial`: las copias terminadas, las de la CLI y las de la GUI
//! (fase3 §3.4). Lee el mismo historial que la ventana, así que todo lo que
//! enseña la GUI se puede pedir también desde la terminal.

use std::io::Write;
use std::path::PathBuf;

use clap::{Args, ValueEnum};
use copyza_core::historial::ErrorHistorial;
use copyza_core::registro::{QuienDecide, RegistroCopia, Suceso, TipoDecision};
use copyza_core::{
    EntradaHistorial, EstadoTarea, Filtro, Historial, InformeExportado, Operacion, Resultado,
};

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
    #[arg(long, value_name = "ID", conflicts_with_all = ["exportar", "borrar", "retener", "detalle"])]
    informe: Option<String>,

    /// Enseña el registro de una entrada: velocidad, qué la frenó,
    /// conflictos y línea de tiempo
    #[arg(long, value_name = "ID", conflicts_with_all = ["exportar", "borrar", "retener"])]
    detalle: Option<String>,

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

    /// Cambia cuántos días se guardan las entradas (90 por defecto; un
    /// número o «siempre») y borra las que terminaron antes
    #[arg(long, value_name = "DÍAS", value_parser = dias, conflicts_with = "retener")]
    retener_dias: Option<Dias>,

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

/// Retención por días: `Some(n)` o siempre (`None`).
#[derive(Debug, Clone, Copy)]
struct Dias(Option<u32>);

fn dias(texto: &str) -> Result<Dias, String> {
    let t = texto.trim();
    if t.eq_ignore_ascii_case("siempre") {
        return Ok(Dias(None));
    }
    match t.parse::<u32>() {
        Ok(n) if n > 0 => Ok(Dias(Some(n))),
        _ => Err(format!(
            "«{texto}» no es un número de días (al menos 1) ni «siempre»"
        )),
    }
}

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
    if let Some(Dias(d)) = a.retener_dias {
        return match h.fijar_retencion_dias(d) {
            Ok(borradas) => {
                let cuanto = match d {
                    Some(n) => format!(
                        "las de los últimos {} {}",
                        formato::entero(u64::from(n)),
                        formato::plural(u64::from(n), "día", "días")
                    ),
                    None => "todas, sin límite de días".to_owned(),
                };
                let _ = writeln!(
                    out,
                    "El historial guarda ahora {cuanto}; {} {}.",
                    formato::entero(borradas as u64),
                    formato::plural(borradas as u64, "borrada", "borradas")
                );
                codigos::EXITO
            }
            Err(e) => fallo(&e),
        };
    }
    if let Some(id) = &a.detalle {
        let e = match buscar_entrada(&h, id) {
            Ok(e) => e,
            Err(c) => return c,
        };
        let _ = out.write_all(texto_detalle(&e).as_bytes());
        return codigos::EXITO;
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
        "\nFechas en UTC. Registro: copyza historial --detalle ID · \
         Informe completo: copyza historial --informe ID"
    );
    codigos::EXITO
}

fn texto_decision(t: TipoDecision) -> &'static str {
    match t {
        TipoDecision::SaltarIdenticos => "saltados por idénticos",
        TipoDecision::Saltar => "saltados",
        TipoDecision::Reemplazar => "reemplazados",
        TipoDecision::ReemplazarSiMasNuevo => "reemplazados si eran más nuevos",
        TipoDecision::ConservarAmbos => "conservados los dos",
        _ => "otra decisión",
    }
}

/// El nombre de una variante en JSON, con espacios: `sin_permiso` →
/// «sin permiso».
fn nombre_serde<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|j| j.as_str().map(|s| s.replace('_', " ")))
        .unwrap_or_default()
}

fn texto_estado(e: EstadoTarea) -> &'static str {
    match e {
        EstadoTarea::EnCurso => "en curso",
        EstadoTarea::Pausada => "pausada",
        EstadoTarea::SinEspacio => "pausada: sin espacio",
        EstadoTarea::EsperandoDecisiones => "esperando decisiones",
        EstadoTarea::Cancelando => "cancelando",
        EstadoTarea::Cancelada => "cancelada",
        EstadoTarea::Terminada => "terminada",
        EstadoTarea::Fallida => "fallida",
        EstadoTarea::EnCola => "en cola",
    }
}

fn texto_suceso(s: &Suceso) -> String {
    match s {
        Suceso::Inicio { reanudada: true } => "inicio (reanudada)".to_owned(),
        Suceso::Inicio { .. } => "inicio".to_owned(),
        Suceso::Estado { estado } => texto_estado(*estado).to_owned(),
        Suceso::ConflictoPendiente => "conflicto pendiente".to_owned(),
        Suceso::ConflictoDecidido {
            decision,
            para_todos,
        } => format!(
            "decidiste: {}{}",
            texto_decision(*decision),
            if *para_todos { " (para todos)" } else { "" }
        ),
        Suceso::ConflictoResuelto { decision } => {
            format!("conflicto resuelto: {}", texto_decision(*decision))
        }
        Suceso::Error { error } => format!("error: {}", nombre_serde(error)),
        Suceso::Aviso { aviso } => format!("aviso: {}", nombre_serde(aviso)),
        Suceso::EspacioInsuficiente { necesario, libre } => format!(
            "sin espacio: faltan {}, quedan {}",
            formato::bytes(*necesario),
            formato::bytes(*libre)
        ),
        Suceso::Fin { resultado } => format!("fin: {}", resultado_texto(*resultado)),
        _ => "otro suceso".to_owned(),
    }
}

/// El registro de una entrada en texto (`--detalle`).
fn texto_detalle(e: &EntradaHistorial) -> String {
    use std::fmt::Write as _;
    let i = &e.informe;
    let mut t = String::new();
    let _ = writeln!(
        t,
        "{}  {}  {} → {}",
        fecha_hora(i.inicio_ms),
        resultado_texto(i.resultado),
        i.id_tarea,
        e.peticion.destino
    );
    let r: &RegistroCopia = match &e.registro {
        Some(r) if !r.vacio() => r,
        _ => {
            let _ = writeln!(
                t,
                "Esta entrada no tiene registro (es de una versión anterior de Copyza)."
            );
            return t;
        }
    };
    let _ = write!(
        t,
        "Velocidad media {}",
        formato::velocidad(i.velocidad_media)
    );
    if let Some(p) = r.pico {
        let _ = write!(
            t,
            "; pico {} a los {}",
            formato::velocidad(p.bytes_s),
            formato::duracion_ms(p.t_ms)
        );
    }
    let _ = writeln!(
        t,
        " ({} {} de {})",
        formato::entero(r.velocidad.len() as u64),
        formato::plural(r.velocidad.len() as u64, "muestra", "muestras"),
        formato::duracion_ms(r.paso_ms)
    );
    if !r.reparto.is_empty() {
        let partes: Vec<String> = r
            .reparto
            .iter()
            .map(|x| {
                format!(
                    "{} {:.0} %",
                    crate::salida::texto_limita(x.limita, None, None),
                    x.porcentaje
                )
            })
            .collect();
        let _ = writeln!(t, "Qué la frenó: {}", partes.join(", "));
    }
    if !r.decisiones.is_empty() {
        let _ = writeln!(t, "Conflictos:");
        for d in &r.decisiones {
            let quien = match d.quien {
                QuienDecide::Automatico => "automático",
                QuienDecide::Usuario => "tú",
            };
            let _ = writeln!(
                t,
                "  {:>8} {} ({quien}), entre {} y {}",
                formato::entero(d.cuantos),
                texto_decision(d.tipo),
                formato::duracion_ms(d.primera_ms),
                formato::duracion_ms(d.ultima_ms)
            );
        }
    }
    if !r.linea.is_empty() {
        let _ = writeln!(t, "Línea de tiempo:");
        for p in &r.linea {
            let veces = if p.veces > 1 {
                format!(" ×{}", formato::entero(p.veces))
            } else {
                String::new()
            };
            let ruta = p
                .ruta
                .as_ref()
                .map(|r| format!(" · {r}"))
                .unwrap_or_default();
            let _ = writeln!(
                t,
                "  {:>12}  {}{veces}{ruta}",
                formato::duracion_ms(p.t_ms),
                texto_suceso(&p.suceso)
            );
        }
        if r.linea_omitidos > 0 {
            let _ = writeln!(
                t,
                "  … y {} sucesos más que no caben",
                formato::entero(r.linea_omitidos)
            );
        }
    }
    t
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
