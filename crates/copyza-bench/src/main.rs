// SPDX-License-Identifier: GPL-3.0-or-later

//! `copyza-bench`: corpus reproducible y comparativa contra otros copiadores.
//!
//! ```text
//! copyza-bench corpus --dir /ruta/corpus --escala 0.1
//! copyza-bench herramientas
//! copyza-bench run --corpus /ruta/corpus --destino /otro/disco/bench
//! copyza-bench perfil --origen /ruta/corpus/pequenos --destino /otro/disco/perfil
//! copyza-bench estimacion trazas/*.jsonl
//! copyza-bench memoria --trabajo /tmp/memoria --tareas 10
//! ```

mod calma;
mod comparar;
mod corpus;
mod estimacion;
#[cfg(target_os = "linux")]
mod memoria;
mod perfil;
mod rng;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

use corpus::Conjunto;

#[derive(Parser)]
#[command(
    name = "copyza-bench",
    version,
    about = "Corpus y comparativas de Copyza"
)]
struct Cli {
    #[command(subcommand)]
    orden: Orden,
}

#[derive(Subcommand)]
enum Orden {
    /// Genera el corpus (o lo reutiliza si ya está generado con los mismos parámetros).
    Corpus {
        /// Carpeta donde se crea el corpus.
        #[arg(long)]
        dir: PathBuf,
        /// Conjuntos a generar (por defecto, todos).
        #[arg(long = "conjunto", value_enum)]
        conjuntos: Vec<Conjunto>,
        #[arg(long, default_value_t = 1)]
        semilla: u64,
        /// 1.0 = tamaño completo (~15 GiB y 100 000 ficheros pequeños); 0.1 para pruebas rápidas.
        #[arg(long, default_value_t = 1.0)]
        escala: f64,
        /// Regenera aunque ya exista.
        #[arg(long)]
        forzar: bool,
    },
    /// Lista los copiadores del catálogo para este sistema y si están instalados.
    Herramientas {
        #[arg(long)]
        herramientas: Option<PathBuf>,
    },
    /// Cronometra cada copiador sobre cada conjunto.
    Run {
        #[arg(long)]
        corpus: PathBuf,
        /// Carpeta de destino (idealmente en el disco que se quiere medir).
        #[arg(long)]
        destino: PathBuf,
        #[arg(long = "conjunto", value_enum)]
        conjuntos: Vec<Conjunto>,
        /// Solo estas herramientas (por nombre del catálogo).
        #[arg(long = "herramienta")]
        solo: Vec<String>,
        /// Catálogo alternativo en TOML.
        #[arg(long)]
        herramientas: Option<PathBuf>,
        #[arg(long, default_value_t = 3)]
        repeticiones: u32,
        /// Vacía la caché antes de cada copia: con sudo sin contraseña (Linux y macOS) o,
        /// si no lo hay, expulsando el origen con posix_fadvise (solo Linux).
        #[arg(long)]
        vaciar_cache: bool,
        /// Además de nombres y tamaños, compara el contenido con BLAKE3.
        #[arg(long)]
        verificar: bool,
        /// No esperar a que los datos lleguen al disco al terminar cada copia. Sin esta
        /// opción se espera con `sync` (Linux y macOS) o vaciando la caché de escritura
        /// del volumen de destino (Windows, como `Write-VolumeCache`; hace falta ser
        /// administrador y, si no, se mide sin esperar y se avisa).
        #[arg(long)]
        sin_sync: bool,
        /// No esperar antes de cada copia a que el disco de destino vuelva a su
        /// latencia de escritura mínima (tras escribir mucho, un SSD QLC sigue
        /// ocupado un rato y lo paga la copia siguiente).
        #[arg(long)]
        sin_esperar_disco: bool,
        #[arg(long, default_value = "bench-results")]
        salida: PathBuf,
        /// Descripción libre de la máquina («NVMe Crucial P3, Btrfs, Ryzen 7»).
        #[arg(long)]
        maquina: Option<String>,
    },
    /// Coste por fichero de cada operación del motor (escribir, sincronizar,
    /// metadatos, renombrar…), fase a fase, sobre los ficheros de una carpeta.
    Perfil {
        /// Carpeta con los ficheros (p. ej., el conjunto `pequenos` del corpus).
        #[arg(long)]
        origen: PathBuf,
        /// Carpeta de trabajo en el disco que se quiere medir (se borra lo que se crea).
        #[arg(long)]
        destino: PathBuf,
        /// Hilos con los que se repite cada fase (se puede repetir).
        #[arg(long = "hilos", default_values_t = vec![1, 8])]
        hilos: Vec<usize>,
        /// Ficheros como máximo.
        #[arg(long, default_value_t = 5000)]
        max: usize,
    },
    /// Reproduce trazas grabadas con `copyza cp --json` y da el error del
    /// tiempo restante del estimador frente al que de verdad quedaba.
    Estimacion {
        /// Trazas (JSON Lines).
        #[arg(required = true)]
        trazas: Vec<PathBuf>,
        /// Escribe en stderr, segundo a segundo, el restante real, el
        /// publicado y el del modelo sin estabilizar.
        #[arg(long)]
        serie: bool,
    },
    /// Memoria e hilos del motor con varias copias a la vez en un proceso (como la
    /// fase «diez» de medir.py, sin ventana). Solo Linux.
    Memoria {
        /// Carpeta de trabajo (origen de 80 MiB y destinos, que se borran).
        #[arg(long)]
        trabajo: PathBuf,
        #[arg(long, default_value_t = 10)]
        tareas: usize,
        /// Límite de cada copia, bytes/s (para que sigan en marcha al medir).
        #[arg(long, default_value_t = 2_500_000)]
        limite: u64,
        /// Milisegundos desde que se lanzan hasta que se mide.
        #[arg(long, default_value_t = 3000)]
        espera_ms: u64,
        /// Sin el ajuste de memoria de la ventana (umbral de mmap).
        #[arg(long)]
        sin_ajuste: bool,
    },
}

fn conjuntos_o_todos(v: Vec<Conjunto>) -> Vec<Conjunto> {
    if v.is_empty() {
        Conjunto::TODOS.to_vec()
    } else {
        v
    }
}

fn principal() -> Result<(), String> {
    match Cli::parse().orden {
        Orden::Corpus {
            dir,
            conjuntos,
            semilla,
            escala,
            forzar,
        } => {
            if !(escala > 0.0 && escala <= 10.0) {
                return Err("la escala debe estar entre 0 y 10".into());
            }
            for c in conjuntos_o_todos(conjuntos) {
                corpus::generar(&dir, c, semilla, escala, forzar).map_err(|e| e.to_string())?;
            }
        }
        Orden::Herramientas { herramientas } => {
            let lista = comparar::cargar(herramientas.as_deref()).map_err(|e| e.to_string())?;
            for h in lista {
                let estado = if h.manual {
                    "manual".to_string()
                } else {
                    match comparar::buscar(&h.comando[0]) {
                        Some(p) => format!("ok ({})", p.display()),
                        None => "no instalada".to_string(),
                    }
                };
                println!("{:<26} {:<40} {}", h.nombre, estado, h.descripcion);
            }
        }
        Orden::Run {
            corpus,
            destino,
            conjuntos,
            solo,
            herramientas,
            repeticiones,
            vaciar_cache,
            verificar,
            sin_sync,
            sin_esperar_disco,
            salida,
            maquina,
        } => {
            let mut lista = comparar::cargar(herramientas.as_deref()).map_err(|e| e.to_string())?;
            if !solo.is_empty() {
                if let Some(x) = solo.iter().find(|n| !lista.iter().any(|h| &h.nombre == *n)) {
                    return Err(format!(
                        "la herramienta «{x}» no está en el catálogo de este sistema"
                    ));
                }
                lista.retain(|h| solo.contains(&h.nombre));
            } else {
                lista.retain(|h| !h.manual);
            }
            lista.retain(|h| {
                let hay = comparar::buscar(&h.comando[0]).is_some();
                if !hay {
                    eprintln!("· se salta {}: no está instalada", h.nombre);
                }
                hay
            });
            if lista.is_empty() {
                return Err("no hay ninguna herramienta instalada que medir".into());
            }
            comparar::ejecutar(comparar::Opciones {
                corpus: &corpus,
                destino: &destino,
                conjuntos: conjuntos_o_todos(conjuntos),
                herramientas: lista,
                repeticiones: repeticiones.max(1),
                vaciar_cache,
                verificar,
                sync: !sin_sync,
                esperar_disco: !sin_esperar_disco,
                salida: &salida,
                maquina: maquina.as_deref(),
            })
            .map_err(|e| e.to_string())?;
        }
        Orden::Perfil {
            origen,
            destino,
            hilos,
            max,
        } => {
            perfil::ejecutar(
                &origen,
                &destino,
                &hilos,
                max.max(1),
                &mut std::io::stdout(),
            )
            .map_err(|e| e.to_string())?;
        }
        #[cfg(target_os = "linux")]
        Orden::Memoria {
            trabajo,
            tareas,
            limite,
            espera_ms,
            sin_ajuste,
        } => {
            let m = memoria::ejecutar(
                &trabajo,
                tareas.max(1),
                limite.max(1),
                std::time::Duration::from_millis(espera_ms),
                !sin_ajuste,
            )?;
            println!("{}", serde_json::to_string(&m).map_err(|e| e.to_string())?);
        }
        #[cfg(not(target_os = "linux"))]
        Orden::Memoria { .. } => return Err("solo en Linux".into()),
        Orden::Estimacion { trazas, serie } => {
            if !estimacion::ejecutar(&trazas, serie, &mut std::io::stdout())? {
                return Err("el estimador no cumple el criterio en alguna traza".into());
            }
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    match principal() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("copyza-bench: {e}");
            ExitCode::FAILURE
        }
    }
}
