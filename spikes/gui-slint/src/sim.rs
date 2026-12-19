//! Simulador de progreso de copia: emite un evento cada 50 ms desde un hilo,
//! como hará el motor real por un canal. Este fichero es idéntico en los dos
//! spikes (gui-tauri y gui-slint).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const PERIODO: Duration = Duration::from_millis(50);

/// Un evento de progreso, ya con los textos formateados para la ventana.
#[derive(Clone, Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Progreso {
    /// Fracción completada, de 0 a 1.
    pub fraccion: f64,
    /// Velocidad instantánea en bytes por segundo (para el gráfico).
    pub velocidad_bps: f64,
    pub porcentaje: String,
    pub velocidad: String,
    pub bytes: String,
    pub ficheros: String,
    pub fichero_actual: String,
    pub restante: String,
    /// Momento de emisión en milisegundos desde la época Unix (para medir la latencia).
    pub t_emision_ms: f64,
}

pub fn ahora_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

pub fn ahora_ns() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

const RUTAS: &[&str] = &[
    "Fotos/2024/Vacaciones/IMG_4821.HEIC",
    "Fotos/2024/Vacaciones/IMG_4822.HEIC",
    "Vídeos/Boda de Lucía/C0012.MP4",
    "Proyectos/copyza/target/release/deps/libslint.rlib",
    "Documentos/Facturas 2025/factura-0193.pdf",
    "Música/Rosalía/Motomami/03 - Bizcochito.flac",
    "Proyectos/web/node_modules/typescript/lib/lib.dom.d.ts",
    "Fotos/2025/Navidad/DSC_0041.NEF",
    "Copias/disco-viejo.img",
    "Documentos/Tesis/capítulo-4-resultados.docx",
];

/// Generador pseudoaleatorio mínimo (xorshift) para no depender de crates.
struct Azar(u64);
impl Azar {
    fn siguiente(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
}

pub fn formatear_bytes(b: f64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = b;
    let mut i = 0;
    while v >= 1000.0 && i < U.len() - 1 {
        v /= 1000.0;
        i += 1;
    }
    let s = if v >= 100.0 || i == 0 {
        format!("{v:.0}")
    } else {
        format!("{v:.1}")
    };
    format!("{} {}", s.replace('.', ","), U[i])
}

fn formatear_miles(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push('\u{202F}'); // espacio fino de no separación (norma RAE/ISO)
        }
        out.push(c);
    }
    out
}

fn formatear_tiempo(seg: f64) -> String {
    let s = seg.round() as u64;
    if s >= 3600 {
        format!("{} h {:02} min", s / 3600, (s % 3600) / 60)
    } else if s >= 60 {
        format!("{} min {:02} s", s / 60, s % 60)
    } else {
        format!("{s} s")
    }
}

/// Arranca el simulador en un hilo propio. `emitir` se llama cada 50 ms salvo
/// cuando `pausado` está activo (en pausa no hay eventos: la ventana queda en reposo).
pub fn arrancar(pausado: Arc<AtomicBool>, mut emitir: impl FnMut(Progreso) + Send + 'static) {
    std::thread::Builder::new()
        .name("simulador".into())
        .spawn(move || {
            const TOTAL_BYTES: f64 = 48.3e9;
            const TOTAL_FICHEROS: u64 = 3214;
            let mut azar = Azar(0x9E37_79B9_7F4A_7C15);
            let mut copiado = 0.0f64;
            let mut velocidad_media = 0.0f64;
            let mut t = 0.0f64;
            let mut siguiente = Instant::now();
            loop {
                siguiente += PERIODO;
                let espera = siguiente.saturating_duration_since(Instant::now());
                std::thread::sleep(espera);
                if pausado.load(Ordering::Relaxed) {
                    siguiente = Instant::now();
                    continue;
                }
                t += PERIODO.as_secs_f64();
                // Velocidad con ondulación lenta, ruido y bajones de ficheros pequeños.
                let mut v = 820e6 + 140e6 * (t * 0.7).sin() + 60e6 * (azar.siguiente() - 0.5);
                if (t % 9.0) > 7.5 {
                    v *= 0.35;
                }
                copiado += v * PERIODO.as_secs_f64();
                if copiado >= TOTAL_BYTES {
                    copiado = 0.0; // vuelve a empezar para poder medir sin fin
                }
                // Media exponencial: el tiempo restante no salta (principio «honesta»).
                velocidad_media = if velocidad_media == 0.0 {
                    v
                } else {
                    velocidad_media * 0.97 + v * 0.03
                };
                let fraccion = copiado / TOTAL_BYTES;
                let hechos = (fraccion * TOTAL_FICHEROS as f64) as u64;
                let restante = if t < 1.0 {
                    "calculando…".to_string()
                } else {
                    formatear_tiempo((TOTAL_BYTES - copiado) / velocidad_media)
                };
                emitir(Progreso {
                    fraccion,
                    velocidad_bps: v,
                    porcentaje: format!("{:.1} %", fraccion * 100.0).replace('.', ","),
                    velocidad: format!("{}/s", formatear_bytes(v)),
                    bytes: format!(
                        "{} de {}",
                        formatear_bytes(copiado),
                        formatear_bytes(TOTAL_BYTES)
                    ),
                    ficheros: format!(
                        "{} de {}",
                        formatear_miles(hechos),
                        formatear_miles(TOTAL_FICHEROS)
                    ),
                    fichero_actual: RUTAS[(hechos as usize) % RUTAS.len()].to_string(),
                    restante,
                    t_emision_ms: ahora_ms(),
                });
            }
        })
        .expect("no se pudo crear el hilo del simulador");
}

/// Estadísticas de fluidez: intervalos entre fotogramas con cambios y latencia
/// desde la emisión del evento hasta que se pinta.
#[cfg_attr(feature = "serde", allow(dead_code))] // en Tauri se mide en la página
#[derive(Default)]
pub struct Fluidez {
    pub intervalos_ms: Vec<f64>,
    pub latencias_ms: Vec<f64>,
}

#[cfg_attr(feature = "serde", allow(dead_code))]
fn percentil(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    let i = ((v.len() - 1) as f64 * p).round() as usize;
    v[i]
}

#[cfg_attr(feature = "serde", allow(dead_code))]
impl Fluidez {
    pub fn informe(&mut self) -> String {
        let n = self.intervalos_ms.len();
        let dur: f64 = self.intervalos_ms.iter().sum();
        let fps = if dur > 0.0 { n as f64 / (dur / 1000.0) } else { 0.0 };
        format!(
            "FLUIDEZ fotogramas={} fps={:.1} intervalo_p50={:.1} intervalo_p99={:.1} intervalo_max={:.1} latencia_p50={:.1} latencia_p99={:.1}",
            n,
            fps,
            percentil(&mut self.intervalos_ms, 0.5),
            percentil(&mut self.intervalos_ms, 0.99),
            percentil(&mut self.intervalos_ms, 1.0),
            percentil(&mut self.latencias_ms, 0.5),
            percentil(&mut self.latencias_ms, 0.99),
        )
    }
}
