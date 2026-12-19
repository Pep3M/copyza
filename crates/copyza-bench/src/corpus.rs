// SPDX-License-Identifier: GPL-3.0-or-later

//! Corpus reproducible: la misma semilla y escala dan los mismos bytes en
//! cualquier sistema, para comparar copiadores entre máquinas.

use std::collections::BTreeSet;
use std::fs;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::rng::Rng;

/// Versión del formato del corpus. Súbela si cambia cualquier cosa que altere
/// los bytes generados.
pub const VERSION_CORPUS: u32 = 1;

const KIB: u64 = 1024;
const MIB: u64 = 1024 * KIB;
const GIB: u64 = 1024 * MIB;

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, clap::ValueEnum,
)]
#[serde(rename_all = "lowercase")]
pub enum Conjunto {
    /// Pocos ficheros de varios GB (límite del disco).
    Grandes,
    /// 100 000 ficheros de 0,5 a 16 KB (latencia por fichero).
    Pequenos,
    /// Mezcla realista: tamaños variados, nombres Unicode, vacíos, rutas largas.
    Mezcla,
    /// Clips de vídeo: incompresibles, de 50 a 400 MB.
    Video,
    /// Árbol de código fuente profundo, muy compresible, con un `.git`.
    Codigo,
}

impl Conjunto {
    pub const TODOS: [Conjunto; 5] = [
        Conjunto::Grandes,
        Conjunto::Pequenos,
        Conjunto::Mezcla,
        Conjunto::Video,
        Conjunto::Codigo,
    ];

    pub fn nombre(self) -> &'static str {
        match self {
            Conjunto::Grandes => "grandes",
            Conjunto::Pequenos => "pequenos",
            Conjunto::Mezcla => "mezcla",
            Conjunto::Video => "video",
            Conjunto::Codigo => "codigo",
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Contenido {
    /// Bytes aleatorios: incompresible (vídeo, zip, fotos).
    Aleatorio,
    /// Texto tipo código: zstd lo deja en un 25-35 %.
    Texto,
    /// Binario con zonas repetidas (ejecutables, bases de datos): ratio ~2×.
    Binario,
}

struct Fichero {
    ruta: String,
    tam: u64,
    contenido: Contenido,
}

#[derive(Default)]
struct Plan {
    ficheros: Vec<Fichero>,
    /// Directorios que deben existir aunque estén vacíos.
    dirs_vacios: Vec<String>,
}

/// Lo que queda escrito junto al corpus para saber si sigue valiendo.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Manifiesto {
    pub conjunto: Conjunto,
    pub version: u32,
    pub semilla: u64,
    pub escala: f64,
    pub ficheros: u64,
    pub directorios: u64,
    pub bytes: u64,
}

impl Manifiesto {
    pub fn ruta(raiz: &Path, conjunto: Conjunto) -> PathBuf {
        raiz.join(format!("{}.json", conjunto.nombre()))
    }

    pub fn leer(raiz: &Path, conjunto: Conjunto) -> Option<Manifiesto> {
        let texto = fs::read_to_string(Self::ruta(raiz, conjunto)).ok()?;
        serde_json::from_str(&texto).ok()
    }
}

fn escalar(n: u64, escala: f64) -> u64 {
    ((n as f64 * escala).round() as u64).max(1)
}

fn plan(conjunto: Conjunto, semilla: u64, escala: f64) -> Plan {
    let mut r = Rng::derivar(semilla, conjunto.nombre());
    let mut p = Plan::default();
    match conjunto {
        Conjunto::Grandes => {
            let t = |gb: u64| escalar(gb * GIB, escala);
            p.ficheros = vec![
                Fichero {
                    ruta: "imagen-disco.img".into(),
                    tam: t(2),
                    contenido: Contenido::Binario,
                },
                Fichero {
                    ruta: "pelicula.mkv".into(),
                    tam: t(1),
                    contenido: Contenido::Aleatorio,
                },
                Fichero {
                    ruta: "registros.log".into(),
                    tam: t(1),
                    contenido: Contenido::Texto,
                },
            ];
        }
        Conjunto::Pequenos => {
            let n = escalar(100_000, escala);
            for i in 0..n {
                let contenido = if i % 2 == 0 {
                    Contenido::Texto
                } else {
                    Contenido::Aleatorio
                };
                p.ficheros.push(Fichero {
                    ruta: format!("d{:03}/f{:06}.dat", i / 1000, i),
                    tam: r.log_uniforme(512, 16 * KIB),
                    contenido,
                });
            }
        }
        Conjunto::Video => {
            let n = escalar(30, escala);
            for i in 0..n {
                p.ficheros.push(Fichero {
                    ruta: format!("DCIM/100CLIPS/CLIP{:04}.MP4", i + 1),
                    tam: r.log_uniforme(50 * MIB, 400 * MIB),
                    contenido: Contenido::Aleatorio,
                });
            }
        }
        Conjunto::Codigo => plan_codigo(&mut r, &mut p, escala),
        Conjunto::Mezcla => plan_mezcla(&mut r, &mut p, escala),
    }
    p
}

const DIRS_CODIGO: &[&str] = &[
    "src",
    "lib",
    "core",
    "utils",
    "components",
    "tests",
    "internal",
    "pkg",
    "api",
    "models",
    "views",
    "services",
    "hooks",
    "styles",
    "assets",
    "fixtures",
    "vendor",
    "node_modules",
];
const EXT_CODIGO: &[&str] = &[
    "rs", "ts", "tsx", "js", "py", "go", "c", "h", "md", "json", "toml", "css",
];

fn plan_codigo(r: &mut Rng, p: &mut Plan, escala: f64) {
    let n = escalar(30_000, escala);
    // Unos cientos de directorios de profundidad 2 a 8, como un proyecto con dependencias.
    let ndirs = (n / 40).max(1);
    let dirs: Vec<String> = (0..ndirs)
        .map(|_| {
            let prof = r.rango(2, 8);
            (0..prof)
                .map(|_| DIRS_CODIGO[r.rango(0, DIRS_CODIGO.len() as u64 - 1) as usize])
                .collect::<Vec<_>>()
                .join("/")
        })
        .collect();
    for i in 0..n {
        let dir = &dirs[r.rango(0, dirs.len() as u64 - 1) as usize];
        let ext = EXT_CODIGO[r.rango(0, EXT_CODIGO.len() as u64 - 1) as usize];
        p.ficheros.push(Fichero {
            ruta: format!("proyecto/{dir}/m{i:05}.{ext}"),
            tam: r.log_uniforme(200, 60 * KIB),
            contenido: Contenido::Texto,
        });
    }
    // Objetos de git: pequeños e incompresibles (ya van con zlib).
    for i in 0..escalar(5_000, escala) {
        let h = r.next_u64();
        p.ficheros.push(Fichero {
            ruta: format!("proyecto/.git/objects/{:02x}/{:016x}{i:06}", h >> 56, h),
            tam: r.log_uniforme(100, 20 * KIB),
            contenido: Contenido::Aleatorio,
        });
    }
}

const NOMBRES_MEZCLA: &[&str] = &[
    "Documentos",
    "Fotos del verano",
    "año 2024",
    "Résumé et données",
    "日本語のフォルダ",
    "Ελληνικά",
    "Proyectos 🎉",
    "facturas",
    "copia de seguridad (2)",
    "música",
];

fn plan_mezcla(r: &mut Rng, p: &mut Plan, escala: f64) {
    let n = escalar(10_000, escala);
    for i in 0..n {
        let x = r.unidad();
        // Reparto por tramos: muchísimos pequeños y unos pocos enormes.
        let (tam, contenido) = if x < 0.01 {
            (0, Contenido::Texto)
        } else if x < 0.88 {
            (r.log_uniforme(KIB, 64 * KIB), Contenido::Texto)
        } else if x < 0.98 {
            (r.log_uniforme(64 * KIB, 4 * MIB), Contenido::Binario)
        } else if x < 0.999 {
            (r.log_uniforme(4 * MIB, 32 * MIB), Contenido::Aleatorio)
        } else {
            (r.log_uniforme(32 * MIB, 256 * MIB), Contenido::Aleatorio)
        };
        let a = NOMBRES_MEZCLA[r.rango(0, NOMBRES_MEZCLA.len() as u64 - 1) as usize];
        let b = NOMBRES_MEZCLA[r.rango(0, NOMBRES_MEZCLA.len() as u64 - 1) as usize];
        p.ficheros.push(Fichero {
            ruta: format!("{a}/{b}/fichero {i:05}.bin"),
            tam,
            contenido,
        });
    }
    // Nombre al límite: 194 caracteres que ocupan 254 bytes en UTF-8 (el máximo es 255).
    let largo = format!("{}.txt", "ñ".repeat(60) + &"x".repeat(130));
    p.ficheros.push(Fichero {
        ruta: format!("nombres-largos/{largo}"),
        tam: 4 * KIB,
        contenido: Contenido::Texto,
    });
    // Ruta total de más de 260 caracteres: rompe a quien no usa rutas largas en Windows.
    let profundo = (0..8)
        .map(|i| format!("carpeta-anidada-numero-{i:02}-xxxxxxxx"))
        .collect::<Vec<_>>()
        .join("/");
    p.ficheros.push(Fichero {
        ruta: format!("rutas-largas/{profundo}/final.txt"),
        tam: 2 * KIB,
        contenido: Contenido::Texto,
    });
    // Directorios vacíos: también hay que copiarlos.
    for i in 0..escalar(50, escala) {
        p.dirs_vacios.push(format!("vacios/vacio-{i:02}"));
    }
}

const PALABRAS: &[&str] = &[
    "fn",
    "let",
    "mut",
    "const",
    "return",
    "if",
    "else",
    "for",
    "while",
    "match",
    "impl",
    "struct",
    "pub",
    "use",
    "self",
    "Some",
    "None",
    "Ok",
    "Err",
    "async",
    "await",
    "import",
    "from",
    "export",
    "function",
    "class",
    "def",
    "true",
    "false",
    "null",
    "value",
    "index",
    "buffer",
    "length",
    "result",
    "error",
    "config",
    "options",
    "request",
    "response",
    "data",
    "item",
    "user",
    "path",
    "file",
    "copy",
    "read",
    "write",
    "{",
    "}",
    "(",
    ")",
    ";",
    "=",
    "=>",
    "->",
    "//",
    "0",
    "1",
    "42",
    "\"texto\"",
    "string",
    "number",
    "vec",
    "map",
    "filter",
    "iter",
];

fn rellenar_texto(r: &mut Rng, buf: &mut [u8]) {
    let mut i = 0;
    let mut col = 0;
    while i < buf.len() {
        let x = r.next_u64();
        let palabra = PALABRAS[(x % PALABRAS.len() as u64) as usize].as_bytes();
        let sep: &[u8] = if col > 60 + (x >> 58) as usize {
            col = 0;
            b"\n    "
        } else {
            b" "
        };
        for &b in palabra.iter().chain(sep) {
            if i == buf.len() {
                return;
            }
            buf[i] = b;
            i += 1;
        }
        col += palabra.len() + 1;
    }
}

fn rellenar_binario(r: &mut Rng, buf: &mut [u8]) {
    // Bloques de 4 KB: la mitad aleatorios y la otra mitad, patrones repetidos.
    for bloque in buf.chunks_mut(4096) {
        let x = r.next_u64();
        if x & 1 == 0 {
            r.llenar(bloque);
        } else {
            let patron = x.to_le_bytes();
            for (j, b) in bloque.iter_mut().enumerate() {
                *b = patron[j % 8];
            }
        }
    }
}

/// Tamaño del trozo de generación. Forma parte del formato: el texto se genera
/// trozo a trozo, así que cambiarlo cambia los bytes (y obliga a subir `VERSION_CORPUS`).
const TROZO: usize = MIB as usize;

/// Genera el contenido de un fichero y lo vuelca en `w`.
fn volcar(f: &Fichero, semilla: u64, buf: &mut [u8], w: &mut impl Write) -> io::Result<()> {
    debug_assert_eq!(buf.len(), TROZO);
    let mut r = Rng::derivar(semilla, &f.ruta);
    let mut quedan = f.tam;
    while quedan > 0 {
        let n = quedan.min(TROZO as u64) as usize;
        let trozo = &mut buf[..n];
        match f.contenido {
            Contenido::Aleatorio => r.llenar(trozo),
            Contenido::Texto => rellenar_texto(&mut r, trozo),
            Contenido::Binario => rellenar_binario(&mut r, trozo),
        }
        w.write_all(trozo)?;
        quedan -= n as u64;
    }
    Ok(())
}

fn escribir(raiz: &Path, f: &Fichero, semilla: u64, buf: &mut [u8]) -> io::Result<()> {
    let mut w = BufWriter::with_capacity(TROZO, fs::File::create(raiz.join(&f.ruta))?);
    volcar(f, semilla, buf, &mut w)?;
    w.flush()
}

/// Genera el conjunto en `raiz/<conjunto>` si no está ya generado con los mismos parámetros.
pub fn generar(
    raiz: &Path,
    conjunto: Conjunto,
    semilla: u64,
    escala: f64,
    forzar: bool,
) -> io::Result<Manifiesto> {
    let destino = raiz.join(conjunto.nombre());
    if !forzar
        && let Some(m) = Manifiesto::leer(raiz, conjunto)
        && m.version == VERSION_CORPUS
        && m.semilla == semilla
        && m.escala == escala
        && destino.is_dir()
    {
        eprintln!(
            "· {}: ya generado ({} ficheros, {})",
            conjunto.nombre(),
            m.ficheros,
            bytes_humanos(m.bytes)
        );
        return Ok(m);
    }
    if destino.exists() {
        fs::remove_dir_all(&destino)?;
    }
    let _ = fs::remove_file(Manifiesto::ruta(raiz, conjunto));

    let plan = plan(conjunto, semilla, escala);
    let bytes: u64 = plan.ficheros.iter().map(|f| f.tam).sum();
    eprintln!(
        "· {}: generando {} ficheros, {}…",
        conjunto.nombre(),
        plan.ficheros.len(),
        bytes_humanos(bytes)
    );
    let inicio = Instant::now();

    let mut dirs = BTreeSet::new();
    for f in &plan.ficheros {
        if let Some((d, _)) = f.ruta.rsplit_once('/') {
            dirs.insert(d.to_string());
        }
    }
    dirs.extend(plan.dirs_vacios.iter().cloned());
    fs::create_dir_all(&destino)?;
    for d in &dirs {
        fs::create_dir_all(destino.join(d))?;
    }

    // Se escribe en paralelo: generar el corpus no es lo que se mide.
    let siguiente = AtomicUsize::new(0);
    let hilos = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(16);
    std::thread::scope(|s| -> io::Result<()> {
        let tareas: Vec<_> = (0..hilos)
            .map(|_| {
                s.spawn(|| -> io::Result<()> {
                    let mut buf = vec![0u8; TROZO];
                    loop {
                        let i = siguiente.fetch_add(1, Ordering::Relaxed);
                        let Some(f) = plan.ficheros.get(i) else {
                            return Ok(());
                        };
                        escribir(&destino, f, semilla, &mut buf)
                            .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", f.ruta)))?;
                    }
                })
            })
            .collect();
        for t in tareas {
            t.join()
                .map_err(|_| io::Error::other("un hilo del generador falló"))??;
        }
        Ok(())
    })?;

    let m = Manifiesto {
        conjunto,
        version: VERSION_CORPUS,
        semilla,
        escala,
        ficheros: plan.ficheros.len() as u64,
        directorios: dirs.len() as u64,
        bytes,
    };
    fs::write(
        Manifiesto::ruta(raiz, conjunto),
        serde_json::to_string_pretty(&m)?,
    )?;
    eprintln!("  hecho en {:.1} s", inicio.elapsed().as_secs_f64());
    Ok(m)
}

pub fn bytes_humanos(b: u64) -> String {
    let b = b as f64;
    if b >= GIB as f64 {
        format!("{:.2} GiB", b / GIB as f64)
    } else if b >= MIB as f64 {
        format!("{:.1} MiB", b / MIB as f64)
    } else {
        format!("{:.0} KiB", b / KIB as f64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HUELLA_V1: &str = "9ad594daee924eac566c42911d487f49d301c941d89e53442c7571462c78a267";

    #[test]
    fn el_plan_es_determinista() {
        for c in Conjunto::TODOS {
            let a = plan(c, 1, 0.01);
            let b = plan(c, 1, 0.01);
            assert_eq!(a.ficheros.len(), b.ficheros.len());
            for (x, y) in a.ficheros.iter().zip(&b.ficheros) {
                assert_eq!((&x.ruta, x.tam), (&y.ruta, y.tam));
            }
        }
    }

    /// Huella de los planes y del contenido de una muestra de ficheros. Si cambia,
    /// el corpus ya no es comparable con mediciones anteriores: sube `VERSION_CORPUS`
    /// y actualiza el valor. La CI la comprueba en Linux, macOS y Windows.
    fn huella(escala: f64) -> String {
        let mut h = blake3::Hasher::new();
        let mut buf = vec![0u8; TROZO];
        for c in Conjunto::TODOS {
            let p = plan(c, 1, escala);
            for (i, f) in p.ficheros.iter().enumerate() {
                h.update(f.ruta.as_bytes());
                h.update(&f.tam.to_le_bytes());
                if i % 97 == 0 && f.tam <= 8 * MIB {
                    let mut contenido = Vec::new();
                    volcar(f, 1, &mut buf, &mut contenido).unwrap();
                    h.update(&contenido);
                }
            }
            for d in &p.dirs_vacios {
                h.update(d.as_bytes());
            }
        }
        h.finalize().to_hex().to_string()
    }

    #[test]
    fn huella_estable_entre_sistemas() {
        assert_eq!(huella(0.02), HUELLA_V1);
    }

    #[test]
    fn escala_uno_da_cien_mil_pequenos() {
        assert_eq!(plan(Conjunto::Pequenos, 1, 1.0).ficheros.len(), 100_000);
    }

    #[test]
    fn nombres_validos_en_todos_los_sistemas() {
        for c in Conjunto::TODOS {
            for f in plan(c, 1, 0.05).ficheros {
                for parte in f.ruta.split('/') {
                    assert!(
                        parte.len() <= 255,
                        "componente de más de 255 bytes: {parte}"
                    );
                    assert!(
                        !parte.ends_with(' ') && !parte.ends_with('.'),
                        "Windows lo rechaza: {parte}"
                    );
                    assert!(
                        !parte.chars().any(|ch| "<>:\"\\|?*".contains(ch)),
                        "carácter inválido: {parte}"
                    );
                }
            }
        }
    }

    #[test]
    fn genera_y_reutiliza() {
        let raiz = std::env::temp_dir().join(format!("copyza-bench-test-{}", std::process::id()));
        let m = generar(&raiz, Conjunto::Mezcla, 3, 0.01, false).unwrap();
        let mut total = 0;
        let mut ficheros = 0;
        let mut pila = vec![raiz.join("mezcla")];
        while let Some(d) = pila.pop() {
            for e in fs::read_dir(d).unwrap() {
                let e = e.unwrap();
                if e.file_type().unwrap().is_dir() {
                    pila.push(e.path());
                } else {
                    ficheros += 1;
                    total += e.metadata().unwrap().len();
                }
            }
        }
        assert_eq!((ficheros, total), (m.ficheros, m.bytes));
        assert_eq!(generar(&raiz, Conjunto::Mezcla, 3, 0.01, false).unwrap(), m);
        fs::remove_dir_all(&raiz).unwrap();
    }
}
