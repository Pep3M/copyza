// SPDX-License-Identifier: GPL-3.0-or-later

//! `copyza-bench estimacion`: reproduce trazas grabadas con
//! `copyza cp --json` y mide el error del tiempo restante
//! (`docs/diseno/fase3.md`, §3.1 y criterios del paquete B).
//!
//! Para cada `progreso` entre el 10 % y el 90 % del progreso (en bytes, o en
//! ficheros si no hay bytes), compara el restante con el que de verdad
//! quedaba: los milisegundos hasta el `fin`, sin contar el tiempo en pausa,
//! en cola o esperando decisiones. Da dos columnas: el estimador actual
//! re-ejecutado sobre la traza (así una traza vieja sirve para probar un
//! estimador nuevo) y el `restante_s` que trae la traza, si lo trae.
//!
//! La columna «ventana» mide lo que se lee: por debajo de 10 s la ventana y
//! la CLI dicen «unos segundos», así que si el real y el estimado son los
//! dos menores de 10 s la muestra cuenta como acierto.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::Duration;

use copyza_core::{CuerpoEvento, EntradaEstimador, EstadoTarea, Estimador, Evento, Progreso};

/// Una muestra comparable.
#[derive(Debug, Clone, Copy)]
struct Muestra {
    /// Restante real (s).
    real: f64,
    /// Del estimador re-ejecutado.
    reproducido: Option<f64>,
    /// El de la traza.
    grabado: Option<f64>,
    /// El del modelo sin estabilizar.
    modelo: Option<f64>,
}

/// Errores de una columna.
#[derive(Debug, Clone, Copy, Default)]
pub struct Errores {
    /// Muestras entre el 10 y el 90 %.
    pub muestras: usize,
    /// De ellas, con estimación.
    pub con_estimacion: usize,
    /// Error relativo absoluto medio de las que tienen estimación.
    pub medio: f64,
    /// Fracción de las muestras (todas) dentro del ±30 %.
    pub dentro_30: f64,
}

/// Resultado de una traza.
#[derive(Debug, Clone)]
pub struct Informe {
    /// Duración (s) activa total.
    pub duracion_s: f64,
    /// Estimador actual.
    pub reproducido: Errores,
    /// Lo grabado.
    pub grabado: Errores,
    /// El modelo sin estabilizar (cuando hay estimación publicada).
    pub modelo: Errores,
    /// Estimador actual, como se lee («unos segundos» por debajo de 10 s).
    pub ventana: Errores,
}

/// Por debajo de esto (s) se lee «unos segundos» (`copyza_vista::restante`).
const UNOS_SEGUNDOS: f64 = 10.0;

fn errores(m: &[Muestra], leido: bool, f: impl Fn(&Muestra) -> Option<f64>) -> Errores {
    let mut suma = 0.0;
    let mut n = 0usize;
    let mut dentro = 0usize;
    for x in m {
        if let Some(e) = f(x) {
            let rel = if leido && e < UNOS_SEGUNDOS && x.real < UNOS_SEGUNDOS {
                0.0
            } else {
                (e - x.real).abs() / x.real.max(1.0)
            };
            suma += rel;
            n += 1;
            if rel <= 0.30 {
                dentro += 1;
            }
        }
    }
    Errores {
        muestras: m.len(),
        con_estimacion: n,
        medio: if n == 0 { f64::NAN } else { suma / n as f64 },
        dentro_30: if m.is_empty() {
            f64::NAN
        } else {
            dentro as f64 / m.len() as f64
        },
    }
}

fn fraccion(p: &Progreso) -> f64 {
    if p.bytes_total > 0 {
        p.bytes_hechos as f64 / p.bytes_total as f64
    } else if p.ficheros_total > 0 {
        p.ficheros_hechos as f64 / p.ficheros_total as f64
    } else {
        0.0
    }
}

/// Lee una traza y calcula sus errores.
pub fn analizar(traza: &Path, serie: bool) -> Result<Informe, String> {
    let f = std::fs::File::open(traza).map_err(|e| format!("{}: {e}", traza.display()))?;
    let mut eventos = Vec::new();
    for (i, l) in BufReader::new(f).lines().enumerate() {
        let l = l.map_err(|e| format!("{}: {e}", traza.display()))?;
        if l.trim().is_empty() {
            continue;
        }
        let e = Evento::de_json(&l)
            .map_err(|e| format!("{}, línea {}: {e}", traza.display(), i + 1))?;
        eventos.push(e);
    }
    analizar_eventos(&eventos, serie)
}

/// Lo mismo sobre eventos ya leídos.
pub fn analizar_eventos(eventos: &[Evento], serie: bool) -> Result<Informe, String> {
    let fin = eventos
        .iter()
        .find(|e| matches!(e.cuerpo, CuerpoEvento::Fin(_)))
        .ok_or("la traza no tiene evento fin")?
        .ms;
    // Tiempo inactivo (pausa, cola…) a partir de cada instante: se resta del
    // restante real.
    let mut estado = EstadoTarea::EnCurso;
    let mut inactivo: Vec<(u64, u64)> = Vec::new(); // (desde, hasta)
    let mut desde: Option<u64> = None;
    for e in eventos {
        if let CuerpoEvento::Estado { estado: s, .. } = &e.cuerpo {
            let activo = *s == EstadoTarea::EnCurso;
            match (activo, desde) {
                (false, None) => desde = Some(e.ms),
                (true, Some(d)) => {
                    inactivo.push((d, e.ms));
                    desde = None;
                }
                _ => {}
            }
        }
    }
    if let Some(d) = desde {
        inactivo.push((d, fin));
    }
    let inactivo_desde = |t: u64| -> u64 {
        inactivo
            .iter()
            .map(|&(a, b)| b.saturating_sub(a.max(t)))
            .sum()
    };
    let mut est = Estimador::nuevo();
    let mut muestras = Vec::new();
    let mut ultimo: Option<Progreso> = None;
    for e in eventos {
        match &e.cuerpo {
            CuerpoEvento::Estado { estado: s, .. } => {
                estado = *s;
                // El estimador tiene que ver el cambio aunque no llegue un
                // `progreso` en medio (una traza recortada).
                if let Some(p) = &ultimo {
                    est.muestra(
                        Duration::from_millis(e.ms),
                        &EntradaEstimador::de_progreso(p, estado),
                    );
                }
            }
            CuerpoEvento::Progreso(p) => {
                ultimo = Some(p.clone());
                let r = est.muestra(
                    Duration::from_millis(e.ms),
                    &EntradaEstimador::de_progreso(p, estado),
                );
                let fr = fraccion(p);
                if serie && e.ms % 1000 < 100 {
                    let real = fin
                        .saturating_sub(e.ms)
                        .saturating_sub(inactivo_desde(e.ms));
                    eprintln!(
                        "{:>7.1} s  {:>5.1} %  real {:>6.1}  publicado {:>6}  modelo {:>6.1}  grabado {:>6}",
                        e.ms as f64 / 1000.0,
                        100.0 * fr,
                        real as f64 / 1000.0,
                        r.restante_s.map_or("—".to_owned(), |x| x.to_string()),
                        est.modelo_s().unwrap_or(f64::NAN),
                        p.restante_s.map_or("—".to_owned(), |x| x.to_string()),
                    );
                }
                if p.total_definitivo
                    && (0.10..=0.90).contains(&fr)
                    && estado == EstadoTarea::EnCurso
                {
                    let real = fin
                        .saturating_sub(e.ms)
                        .saturating_sub(inactivo_desde(e.ms));
                    muestras.push(Muestra {
                        real: real as f64 / 1000.0,
                        reproducido: r.restante_s.map(|s| s as f64),
                        grabado: p.restante_s.map(|s| s as f64),
                        modelo: r.restante_s.and(est.modelo_s()),
                    });
                }
            }
            _ => {}
        }
    }
    Ok(Informe {
        duracion_s: fin.saturating_sub(inactivo_desde(0)) as f64 / 1000.0,
        reproducido: errores(&muestras, false, |m| m.reproducido),
        grabado: errores(&muestras, false, |m| m.grabado),
        modelo: errores(&muestras, false, |m| m.modelo),
        ventana: errores(&muestras, true, |m| m.reproducido),
    })
}

/// `copyza-bench estimacion TRAZA...`: una línea por traza y el total.
pub fn ejecutar(
    trazas: &[PathBuf],
    serie: bool,
    out: &mut dyn std::io::Write,
) -> Result<bool, String> {
    let mut todos = Vec::new();
    let _ = writeln!(
        out,
        "{:<26} {:>7} {:>8} {:>8} {:>9} {:>7} {:>8} {:>7} {:>8} {:>7} {:>8} {:>7}",
        "traza",
        "dur (s)",
        "muestras",
        "con est.",
        "error med",
        "±30 %",
        "modelo",
        "±30 %",
        "grabado",
        "±30 %",
        "ventana",
        "±30 %"
    );
    for t in trazas {
        let i = analizar(t, serie)?;
        let nombre = t
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let _ = writeln!(
            out,
            "{:<26} {:>7.1} {:>8} {:>8} {:>8.1}% {:>6.1}% {:>7.1}% {:>6.1}% {:>7.1}% {:>6.1}% {:>7.1}% {:>6.1}%",
            nombre,
            i.duracion_s,
            i.reproducido.muestras,
            i.reproducido.con_estimacion,
            100.0 * i.reproducido.medio,
            100.0 * i.reproducido.dentro_30,
            100.0 * i.modelo.medio,
            100.0 * i.modelo.dentro_30,
            100.0 * i.grabado.medio,
            100.0 * i.grabado.dentro_30,
            100.0 * i.ventana.medio,
            100.0 * i.ventana.dentro_30,
        );
        todos.push(i);
    }
    // Criterio del paquete B: error medio ≤ 20 % y el 90 % dentro del ±30 %
    // en cada traza.
    let cumple = todos
        .iter()
        .all(|i| i.reproducido.medio <= 0.20 && i.reproducido.dentro_30 >= 0.90);
    let _ = writeln!(
        out,
        "criterio (error medio ≤ 20 % y ≥ 90 % de las muestras dentro del ±30 %): {}",
        if cumple { "cumple" } else { "NO cumple" }
    );
    let leido = todos
        .iter()
        .all(|i| i.ventana.medio <= 0.20 && i.ventana.dentro_30 >= 0.90);
    let _ = writeln!(
        out,
        "el mismo criterio con lo que se lee («unos segundos» < 10 s): {}",
        if leido { "cumple" } else { "NO cumple" }
    );
    Ok(cumple)
}

#[cfg(test)]
mod tests {
    use super::*;
    use copyza_core::{Fase, Informe as InformeCore, MetricasMotor, VERSION_EVENTOS};

    fn ev(ms: u64, cuerpo: CuerpoEvento) -> Evento {
        Evento {
            v: VERSION_EVENTOS,
            seq: 0,
            ms,
            cuerpo,
        }
    }

    fn progreso(b: u64, total: u64) -> CuerpoEvento {
        CuerpoEvento::Progreso(Progreso {
            capacidad_lectura: None,
            capacidad_escritura: None,
            coste_por_fichero: None,
            reparto: Vec::new(),
            fase: Fase::Copiando,
            bytes_hechos: b,
            bytes_total: total,
            ficheros_hechos: b / 1_000_000,
            ficheros_total: total / 1_000_000,
            total_definitivo: true,
            bytes_verificados: 0,
            velocidad: 0,
            restante_s: None,
            restante_minimo_s: None,
            limita: None,
            fichero_actual: None,
            errores: 0,
            conflictos_pendientes: 0,
            motor: MetricasMotor::default(),
        })
    }

    fn fin() -> CuerpoEvento {
        let i: InformeCore = serde_json::from_str(
            r#"{"id_tarea":"0","resultado":"completada","estado":"terminada","inicio_ms":0,"duracion_ms":0,"ficheros":0,"bytes":0,"bytes_verificados":0,"velocidad_media":0,"acciones":{},"avisos":0,"errores":[]}"#,
        )
        .expect("informe");
        CuerpoEvento::Fin(i)
    }

    #[test]
    fn traza_a_velocidad_constante_con_pausa() {
        // 60 s a 100 MB/s con una pausa de 20 s a los 30 s.
        let total = 6_000_000_000u64;
        let mut v = Vec::new();
        let mut b = 0;
        let mut ms = 0;
        while b < total {
            ms += 100;
            if ms == 30_000 {
                v.push(ev(
                    ms,
                    CuerpoEvento::Estado {
                        estado: EstadoTarea::Pausada,
                        disco: None,
                    },
                ));
                ms += 20_000;
                v.push(ev(
                    ms,
                    CuerpoEvento::Estado {
                        estado: EstadoTarea::EnCurso,
                        disco: None,
                    },
                ));
            }
            b += 10_000_000;
            v.push(ev(ms, progreso(b, total)));
        }
        v.push(ev(ms, fin()));
        let i = analizar_eventos(&v, false).expect("se analiza");
        assert!((i.duracion_s - 60.0).abs() < 0.5, "{}", i.duracion_s);
        assert!(i.reproducido.muestras > 400);
        assert!(i.reproducido.medio < 0.05, "{:?}", i.reproducido);
        assert!(i.reproducido.dentro_30 > 0.95, "{:?}", i.reproducido);
        assert_eq!(i.grabado.con_estimacion, 0);
    }
}
