// SPDX-License-Identifier: GPL-3.0-or-later

//! Ejecuta cada copiador sobre cada conjunto del corpus, cronometra y comprueba
//! que la copia sea completa.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::calma;
use crate::corpus::{Conjunto, Manifiesto, bytes_humanos};

const CATALOGO: &str = include_str!("../herramientas.toml");

#[derive(Debug, Clone, Deserialize)]
pub struct Herramienta {
    pub nombre: String,
    pub descripcion: String,
    pub sistemas: Vec<String>,
    pub comando: Vec<String>,
    #[serde(default)]
    pub codigos_ok: Option<Vec<i32>>,
    #[serde(default)]
    pub manual: bool,
    /// Variables de entorno de la herramienta (p. ej., para forzar un modo
    /// de Copyza al medir).
    #[serde(default)]
    pub entorno: std::collections::BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct Catalogo {
    herramienta: Vec<Herramienta>,
}

pub fn sistema_actual() -> &'static str {
    match std::env::consts::OS {
        "macos" => "macos",
        "windows" => "windows",
        _ => "linux",
    }
}

pub fn cargar(fichero: Option<&Path>) -> io::Result<Vec<Herramienta>> {
    let texto = match fichero {
        Some(f) => fs::read_to_string(f)?,
        None => CATALOGO.to_string(),
    };
    let c: Catalogo = toml::from_str(&texto)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    Ok(c.herramienta
        .into_iter()
        .filter(|h| h.sistemas.iter().any(|s| s == sistema_actual()))
        .collect())
}

/// Busca un programa en el PATH (y con las extensiones de PATHEXT en Windows).
pub fn buscar(programa: &str) -> Option<PathBuf> {
    let p = Path::new(programa);
    if p.components().count() > 1 {
        return p.is_file().then(|| p.to_path_buf());
    }
    let exts: Vec<String> = if cfg!(windows) {
        let mut v = vec![String::new()];
        v.extend(
            std::env::var("PATHEXT")
                .unwrap_or(".EXE;.BAT;.CMD".into())
                .split(';')
                .map(str::to_lowercase),
        );
        v
    } else {
        vec![String::new()]
    };
    std::env::split_paths(&std::env::var_os("PATH")?).find_map(|dir| {
        exts.iter()
            .map(|e| dir.join(format!("{programa}{e}")))
            .find(|c| c.is_file())
    })
}

#[derive(Debug, Serialize)]
pub struct Medida {
    pub herramienta: String,
    pub conjunto: Conjunto,
    pub repeticion: u32,
    pub segundos: f64,
    /// CPU de usuario de la copia (el proceso y los hijos a los que esperó),
    /// en segundos. `None` donde no se mide (Windows) o si falló.
    pub cpu_usuario_s: Option<f64>,
    /// CPU de sistema (núcleo) de la copia, en segundos.
    pub cpu_sistema_s: Option<f64>,
    /// Lo que se esperó antes de la copia a que el disco de destino volviera
    /// a su latencia de escritura mínima (`calma::Sonda`), en segundos.
    pub espera_disco_s: Option<f64>,
    /// Latencia de escritura de la última sonda antes de la copia, en ms.
    pub latencia_disco_ms: Option<f64>,
    pub ok: bool,
    pub error: Option<String>,
}

/// CPU consumida por un proceso hijo: usuario y sistema, en segundos.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cpu {
    pub usuario: f64,
    pub sistema: f64,
}

impl Cpu {
    fn menos(self, antes: Self) -> Self {
        Self {
            usuario: (self.usuario - antes.usuario).max(0.0),
            sistema: (self.sistema - antes.sistema).max(0.0),
        }
    }
}

/// CPU acumulada de los hijos ya esperados de este proceso
/// (`getrusage(RUSAGE_CHILDREN)`). La diferencia entre antes y después de
/// esperar a un hijo es lo que gastó él (y sus descendientes esperados): es
/// el perfil mínimo sin `perf`.
#[cfg(unix)]
fn cpu_hijos() -> Option<Cpu> {
    use nix::sys::resource::{UsageWho, getrusage};
    use nix::sys::time::TimeVal;
    let u = getrusage(UsageWho::RUSAGE_CHILDREN).ok()?;
    let s = |t: TimeVal| t.tv_sec() as f64 + t.tv_usec() as f64 / 1e6;
    Some(Cpu {
        usuario: s(u.user_time()),
        sistema: s(u.system_time()),
    })
}

/// En Windows no se mide: haría falta `GetProcessTimes` sobre el hijo, con
/// `unsafe` fuera de copyza-io.
#[cfg(not(unix))]
fn cpu_hijos() -> Option<Cpu> {
    None
}

#[derive(Debug, Serialize)]
struct Informe<'a> {
    fecha_unix: u64,
    sistema: &'static str,
    arquitectura: &'static str,
    nucleo: Option<String>,
    maquina: Option<&'a str>,
    cache_vaciada: bool,
    metodo_cache: MetodoCache,
    incluye_sync: bool,
    metodo_sync: MetodoSync,
    espera_disco: bool,
    corpus: Vec<Manifiesto>,
    medidas: &'a [Medida],
}

pub struct Opciones<'a> {
    pub corpus: &'a Path,
    pub destino: &'a Path,
    pub conjuntos: Vec<Conjunto>,
    pub herramientas: Vec<Herramienta>,
    pub repeticiones: u32,
    pub vaciar_cache: bool,
    pub verificar: bool,
    pub sync: bool,
    /// Antes de cada copia, esperar a que el disco de destino se calme.
    pub esperar_disco: bool,
    pub salida: &'a Path,
    pub maquina: Option<&'a str>,
}

fn ejecutar_silencioso(prog: &str, args: &[&str]) -> bool {
    Command::new(prog)
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Cómo se espera a que los datos de cada copia lleguen al disco (queda en
/// el JSON). Sin esperar, una herramienta que deja los datos en la caché
/// (Robocopy, `cp`) parecería más rápida que Copyza, que sí espera.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MetodoSync {
    /// `sync` (Linux y macOS): todo el sistema.
    Sync,
    /// `FlushFileBuffers` sobre el volumen de destino (Windows, como
    /// `Write-VolumeCache`): exige ser administrador.
    Volumen,
    /// Sin esperar (`--sin-sync`, o Windows sin ser administrador).
    Ninguno,
}

/// Decide cómo sincronizar. En Windows prueba a vaciar el volumen de
/// `destino` una vez; si no puede (no es administrador), avisa y mide sin
/// esperar.
fn elegir_metodo_sync(pedido: bool, destino: &Path) -> MetodoSync {
    if !pedido {
        return MetodoSync::Ninguno;
    }
    if cfg!(unix) {
        return MetodoSync::Sync;
    }
    match copyza_io::sistema_por_defecto().sincronizar_volumen(destino) {
        Ok(()) => MetodoSync::Volumen,
        Err(e) => {
            eprintln!(
                "aviso: no se pudo vaciar la caché de escritura del volumen de {} ({e}); hace \
                 falta ser administrador (consola elevada). Se mide sin esperar a que los datos \
                 lleguen al disco: las herramientas que los dejan en la caché parecerán más rápidas",
                destino.display()
            );
            MetodoSync::Ninguno
        }
    }
}

/// Espera a que lo escrito en el volumen de `destino` (una carpeta que
/// existe) llegue al disco.
fn sincronizar(metodo: MetodoSync, destino: &Path) {
    match metodo {
        MetodoSync::Sync => {
            ejecutar_silencioso("sync", &[]);
        }
        MetodoSync::Volumen => {
            if let Err(e) = copyza_io::sistema_por_defecto().sincronizar_volumen(destino) {
                eprintln!(
                    "aviso: falló el vaciado del volumen de {}: {e}",
                    destino.display()
                );
            }
        }
        MetodoSync::Ninguno => {}
    }
}

/// Cómo se vació la caché de páginas antes de cada copia (queda en el JSON).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MetodoCache {
    /// `echo 3 > /proc/sys/vm/drop_caches` con sudo (Linux): datos y metadatos.
    DropCaches,
    /// `purge` con sudo (macOS).
    Purge,
    /// `posix_fadvise(POSIX_FADV_DONTNEED)` en cada fichero del origen (Linux, sin root).
    /// Solo expulsa las páginas de datos; los metadatos (dentries, inodos, árboles de
    /// Btrfs) siguen en memoria.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Fadvise,
    /// Caché caliente.
    Ninguno,
}

/// Vacía la caché de toda la máquina con sudo sin contraseña; si no se puede, devuelve false.
fn vaciar_cache_sistema() -> bool {
    match sistema_actual() {
        "linux" => ejecutar_silencioso(
            "sudo",
            &[
                "-n",
                "sh",
                "-c",
                "sync && echo 3 > /proc/sys/vm/drop_caches",
            ],
        ),
        "macos" => ejecutar_silencioso("sudo", &["-n", "purge"]),
        _ => false,
    }
}

/// Saca de la caché de páginas los datos de todos los ficheros de `raiz` con
/// `posix_fadvise(DONTNEED)`. Las páginas limpias se liberan al momento; por eso
/// conviene hacer `sync` antes. Devuelve cuántos ficheros ha tratado.
#[cfg(target_os = "linux")]
fn expulsar_de_cache(raiz: &Path) -> io::Result<u64> {
    use rustix::fs::{Advice, fadvise};
    let mut n = 0;
    let mut pila = vec![raiz.to_path_buf()];
    while let Some(d) = pila.pop() {
        for e in fs::read_dir(&d)? {
            let e = e?;
            let tipo = e.file_type()?;
            if tipo.is_dir() {
                pila.push(e.path());
            } else if tipo.is_file() {
                let f = fs::File::open(e.path())?;
                // Longitud `None` = hasta el final del fichero.
                fadvise(&f, 0, None, Advice::DontNeed)?;
                n += 1;
            }
        }
    }
    Ok(n)
}

/// Decide cómo vaciar la caché: con sudo si se puede y, si no, con fadvise en Linux.
fn elegir_metodo_cache(origenes: &[PathBuf]) -> MetodoCache {
    if vaciar_cache_sistema() {
        return match sistema_actual() {
            "macos" => MetodoCache::Purge,
            _ => MetodoCache::DropCaches,
        };
    }
    #[cfg(target_os = "linux")]
    {
        ejecutar_silencioso("sync", &[]);
        if origenes.iter().all(|o| expulsar_de_cache(o).is_ok()) {
            eprintln!(
                "aviso: sin sudo sin contraseña; se expulsa el origen de la caché con posix_fadvise \
                 (solo datos: los metadatos del sistema de ficheros siguen en memoria)"
            );
            return MetodoCache::Fadvise;
        }
    }
    let _ = origenes;
    eprintln!(
        "aviso: no se pudo vaciar la caché (hace falta sudo sin contraseña); se mide con caché caliente"
    );
    MetodoCache::Ninguno
}

/// Vacía la caché antes de una copia con el método elegido.
fn vaciar_cache(metodo: MetodoCache, origen: &Path) {
    match metodo {
        MetodoCache::DropCaches | MetodoCache::Purge => {
            vaciar_cache_sistema();
        }
        MetodoCache::Fadvise =>
        {
            #[cfg(target_os = "linux")]
            if let Err(e) = expulsar_de_cache(origen) {
                eprintln!("aviso: fadvise falló en {}: {e}", origen.display());
            }
        }
        MetodoCache::Ninguno => {}
    }
    let _ = origen;
}

/// Ruta como texto para la línea de órdenes. En Windows, `canonicalize` devuelve
/// rutas `\\?\C:\…` que Robocopy, FastCopy o TeraCopy no siempre aceptan: se
/// quita el prefijo (todas manejan rutas largas por su cuenta).
fn texto_ruta(p: &Path) -> String {
    sin_prefijo_literal(&p.to_string_lossy())
}

fn sin_prefijo_literal(s: &str) -> String {
    if let Some(resto) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{resto}")
    } else if let Some(resto) = s.strip_prefix(r"\\?\") {
        resto.to_owned()
    } else {
        s.to_owned()
    }
}

/// Carpeta de diarios (e historial) de Copyza para las copias que mide
/// copyza-bench: el `{diarios}` de los comandos. Está junto a la de estado
/// de Copyza (mismo disco, así que el diario cuesta lo mismo que en una copia
/// normal) pero no es la suya: las tandas no dejan diarios ni entradas en el
/// historial del usuario. Una por proceso, y se vacía tras cada copia.
fn carpeta_diarios_bench() -> PathBuf {
    copyza_core::carpeta_diarios_por_defecto()
        .and_then(|d| d.parent()?.parent().map(Path::to_path_buf))
        .unwrap_or_else(std::env::temp_dir)
        .join("copyza-bench")
        .join(format!("diarios-{}", std::process::id()))
}

/// Ejecuta la herramienta y devuelve el tiempo (con el `sync` final según
/// `sync`) y la CPU del hijo (sin la del `sync`).
fn medir(
    h: &Herramienta,
    origen: &Path,
    destino: &Path,
    sync: MetodoSync,
) -> Result<(f64, Option<Cpu>), String> {
    let padre = destino.parent().unwrap_or(destino);
    let diarios = h
        .comando
        .iter()
        .any(|a| a.contains("{diarios}"))
        .then(carpeta_diarios_bench);
    let args: Vec<String> = h
        .comando
        .iter()
        .map(|a| {
            let a = a
                .replace("{origen}", &texto_ruta(origen))
                .replace("{destino}", &texto_ruta(destino))
                .replace("{padre_destino}", &texto_ruta(padre));
            match &diarios {
                Some(d) => a.replace("{diarios}", &texto_ruta(d)),
                None => a,
            }
        })
        .collect();
    let resultado = ejecutar_medido(h, &args, padre, sync);
    if let Some(d) = &diarios {
        borrar(d);
        // La de copyza-bench, si quedó vacía (otro copyza-bench a la vez
        // tendría la suya dentro).
        if let Some(p) = d.parent() {
            let _ = fs::remove_dir(p);
        }
    }
    resultado
}

fn ejecutar_medido(
    h: &Herramienta,
    args: &[String],
    padre: &Path,
    sync: MetodoSync,
) -> Result<(f64, Option<Cpu>), String> {
    let cpu_antes = cpu_hijos();
    let inicio = Instant::now();
    let salida = Command::new(&args[0])
        .args(&args[1..])
        .envs(&h.entorno)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("no se pudo lanzar {}: {e}", args[0]))?;
    // Antes del `sync`, que también es un hijo.
    let cpu = cpu_hijos()
        .zip(cpu_antes)
        .map(|(despues, antes)| despues.menos(antes));
    // Sin el sync, una herramienta que deja los datos en la caché parecería más rápida.
    sincronizar(sync, padre);
    let segundos = inicio.elapsed().as_secs_f64();
    let codigo = salida.status.code().unwrap_or(-1);
    let ok = match &h.codigos_ok {
        Some(v) => v.contains(&codigo),
        None => codigo == 0,
    };
    if ok {
        Ok((segundos, cpu))
    } else {
        let err = String::from_utf8_lossy(&salida.stderr);
        Err(format!(
            "código {codigo}: {}",
            err.lines().take(3).collect::<Vec<_>>().join(" | ")
        ))
    }
}

/// Lista ficheros y directorios de un árbol (ruta relativa con `/`, tamaño).
/// Los directorios acaban en `/` y tienen tamaño 0.
fn listar(raiz: &Path) -> io::Result<Vec<(String, u64)>> {
    let mut out = Vec::new();
    let mut pila = vec![raiz.to_path_buf()];
    while let Some(d) = pila.pop() {
        for e in fs::read_dir(&d)? {
            let e = e?;
            let tipo = e.file_type()?;
            let rel = e
                .path()
                .strip_prefix(raiz)
                .map_err(io::Error::other)?
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            if tipo.is_dir() {
                // Los directorios también cuentan: una copia sin los vacíos está incompleta.
                out.push((format!("{rel}/"), 0));
                pila.push(e.path());
            } else {
                out.push((rel, e.metadata()?.len()));
            }
        }
    }
    out.sort();
    Ok(out)
}

fn hash(p: &Path) -> io::Result<blake3::Hash> {
    let mut h = blake3::Hasher::new();
    h.update_reader(fs::File::open(p)?)?;
    Ok(h.finalize())
}

/// Comprueba que la copia tenga los mismos ficheros y tamaños (y, si se pide, el mismo contenido).
fn comprobar(origen: &Path, destino: &Path, contenido: bool) -> Result<(), String> {
    let a = listar(origen).map_err(|e| format!("listando el origen: {e}"))?;
    let b = listar(destino).map_err(|e| format!("listando el destino: {e}"))?;
    if a != b {
        // Las dos listas están ordenadas: la primera posición distinta dice qué falta o sobra.
        let distinto = a.iter().zip(&b).find(|(x, y)| x != y);
        let detalle = match distinto {
            Some((x, y)) => format!("origen {:?} frente a destino {:?}", x, y),
            None if b.len() < a.len() => "al destino le faltan entradas al final".to_string(),
            None => "al destino le sobran entradas al final".to_string(),
        };
        return Err(format!(
            "copia incompleta: {} entradas en el origen y {} en el destino; {detalle}",
            a.len(),
            b.len()
        ));
    }
    if !contenido {
        return Ok(());
    }
    let error = Mutex::new(None);
    let siguiente = std::sync::atomic::AtomicUsize::new(0);
    let hilos = std::thread::available_parallelism().map_or(4, |n| n.get());
    std::thread::scope(|s| {
        for _ in 0..hilos {
            s.spawn(|| {
                while let Some((rel, _)) =
                    a.get(siguiente.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
                {
                    if rel.ends_with('/') {
                        continue;
                    }
                    let iguales = match (hash(&origen.join(rel)), hash(&destino.join(rel))) {
                        (Ok(x), Ok(y)) => x == y,
                        _ => false,
                    };
                    if !iguales {
                        error
                            .lock()
                            .expect("mutex")
                            .get_or_insert_with(|| format!("contenido distinto: {rel}"));
                        return;
                    }
                }
            });
        }
    });
    match error.into_inner().expect("mutex") {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

fn texto_cpu(cpu: Option<Cpu>) -> String {
    match cpu {
        Some(c) => format!("usr {:.2} s  sys {:.2} s", c.usuario, c.sistema),
        None => "sin medir".to_owned(),
    }
}

fn borrar(p: &Path) {
    if p.exists() {
        let _ = fs::remove_dir_all(p);
    }
}

fn mediana(v: &mut [f64]) -> f64 {
    v.sort_by(f64::total_cmp);
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    }
}

pub fn ejecutar(o: Opciones<'_>) -> io::Result<()> {
    fs::create_dir_all(o.destino)?;
    fs::create_dir_all(o.salida)?;
    let mut manifiestos = Vec::new();
    for &c in &o.conjuntos {
        match Manifiesto::leer(o.corpus, c) {
            Some(m) => manifiestos.push(m),
            None => {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!(
                        "falta el conjunto «{}»: genera el corpus primero con `copyza-bench corpus`",
                        c.nombre()
                    ),
                ));
            }
        }
    }

    let origenes = manifiestos
        .iter()
        .map(|m| fs::canonicalize(o.corpus.join(m.conjunto.nombre())))
        .collect::<io::Result<Vec<_>>>()?;
    let metodo_cache = if o.vaciar_cache {
        elegir_metodo_cache(&origenes)
    } else {
        MetodoCache::Ninguno
    };
    let cache_vaciada = metodo_cache != MetodoCache::Ninguno;
    let destino_raiz = fs::canonicalize(o.destino)?;
    let metodo_sync = elegir_metodo_sync(o.sync, &destino_raiz);

    let mut sonda = o.esperar_disco.then(|| calma::Sonda::nueva(o.destino));
    let mut medidas = Vec::new();
    for (m, origen) in manifiestos.iter().zip(&origenes) {
        let origen = origen.as_path();
        eprintln!(
            "\n== {} ({} ficheros, {}) ==",
            m.conjunto.nombre(),
            m.ficheros,
            bytes_humanos(m.bytes)
        );
        // Ronda a ronda y girando quién empieza (ver `calma`): con las
        // repeticiones seguidas, la primera herramienta de cada conjunto se
        // llevaba lo que el disco arrastraba de las escrituras anteriores.
        for (rep, i) in calma::orden(o.herramientas.len(), o.repeticiones) {
            let h = &o.herramientas[i];
            let destino = destino_raiz.join(format!("{}-{}", m.conjunto.nombre(), h.nombre));
            borrar(&destino);
            sincronizar(metodo_sync, &destino_raiz);
            let espera = sonda.as_mut().map(calma::Sonda::esperar);
            vaciar_cache(metodo_cache, origen);
            let r = medir(h, origen, &destino, metodo_sync)
                .and_then(|s| comprobar(origen, &destino, o.verificar).map(|()| s));
            let (segundos, cpu, ok, error) = match r {
                Ok((s, cpu)) => (s, cpu, true, None),
                Err(e) => (0.0, None, false, Some(e)),
            };
            let texto_espera = espera.map_or(String::new(), |e| {
                format!("  (esperó {:.1} s al disco)", e.segundos)
            });
            match &error {
                None => eprintln!(
                    "  {:<26} #{rep}  {:>8.2} s  {:>9.1} MB/s  {:>9.0} ficheros/s  CPU {}{texto_espera}",
                    h.nombre,
                    segundos,
                    m.bytes as f64 / 1e6 / segundos,
                    m.ficheros as f64 / segundos,
                    texto_cpu(cpu)
                ),
                Some(e) => eprintln!("  {:<26} #{rep}  FALLO: {e}", h.nombre),
            }
            medidas.push(Medida {
                herramienta: h.nombre.clone(),
                conjunto: m.conjunto,
                repeticion: rep,
                segundos,
                cpu_usuario_s: cpu.map(|c| c.usuario),
                cpu_sistema_s: cpu.map(|c| c.sistema),
                espera_disco_s: espera.map(|e| e.segundos),
                latencia_disco_ms: espera.map(|e| e.latencia_ms),
                ok,
                error,
            });
            borrar(&destino);
        }
    }

    let fecha = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let nucleo = Command::new("uname")
        .arg("-r")
        .output()
        .ok()
        .map(|s| String::from_utf8_lossy(&s.stdout).trim().to_string())
        .filter(|s| !s.is_empty());
    let informe = Informe {
        fecha_unix: fecha,
        sistema: sistema_actual(),
        arquitectura: std::env::consts::ARCH,
        nucleo,
        maquina: o.maquina,
        cache_vaciada,
        metodo_cache,
        incluye_sync: metodo_sync != MetodoSync::Ninguno,
        metodo_sync,
        espera_disco: o.esperar_disco,
        corpus: manifiestos.clone(),
        medidas: &medidas,
    };
    let fichero = o
        .salida
        .join(format!("resultado-{}-{fecha}.json", sistema_actual()));
    fs::write(&fichero, serde_json::to_string_pretty(&informe)?)?;

    // Resumen en Markdown, listo para pegar en docs/benchmarks.md.
    // La CPU es la mediana de cada columna por separado.
    println!(
        "\n| Conjunto | Herramienta | Mediana (s) | MB/s | Ficheros/s | CPU usr (s) | CPU sys (s) |"
    );
    println!("|---|---|---:|---:|---:|---:|---:|");
    for m in &manifiestos {
        for h in &o.herramientas {
            let buenas: Vec<&Medida> = medidas
                .iter()
                .filter(|x| x.conjunto == m.conjunto && x.herramienta == h.nombre && x.ok)
                .collect();
            if buenas.is_empty() {
                println!("| {} | {} | fallo | | | | |", m.conjunto.nombre(), h.nombre);
                continue;
            }
            let mut t: Vec<f64> = buenas.iter().map(|x| x.segundos).collect();
            let s = mediana(&mut t);
            let cpu = |f: fn(&Medida) -> Option<f64>| {
                let mut v: Vec<f64> = buenas.iter().filter_map(|x| f(x)).collect();
                if v.is_empty() {
                    "—".to_owned()
                } else {
                    format!("{:.2}", mediana(&mut v))
                }
            };
            println!(
                "| {} | {} | {:.2} | {:.0} | {:.0} | {} | {} |",
                m.conjunto.nombre(),
                h.nombre,
                s,
                m.bytes as f64 / 1e6 / s,
                m.ficheros as f64 / s,
                cpu(|x| x.cpu_usuario_s),
                cpu(|x| x.cpu_sistema_s)
            );
        }
    }
    eprintln!("\nResultados completos en {}", fichero.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rutas_sin_prefijo_literal() {
        assert_eq!(sin_prefijo_literal(r"\\?\C:\a\b"), r"C:\a\b");
        assert_eq!(sin_prefijo_literal(r"\\?\UNC\srv\c"), r"\\srv\c");
        assert_eq!(sin_prefijo_literal("/home/x"), "/home/x");
    }

    #[test]
    fn el_catalogo_incluido_es_valido() {
        let c: Catalogo = toml::from_str(CATALOGO).unwrap();
        assert!(c.herramienta.len() >= 10);
        for h in &c.herramienta {
            assert!(!h.comando.is_empty(), "{} sin comando", h.nombre);
            assert!(
                h.manual || h.comando.iter().any(|a| a.contains("{origen}")),
                "{} sin {{origen}}",
                h.nombre
            );
        }
    }

    #[test]
    fn el_catalogo_tiene_las_variantes_de_copyza() {
        let c: Catalogo = toml::from_str(CATALOGO).unwrap();
        let comando = |nombre: &str| {
            c.herramienta
                .iter()
                .find(|h| h.nombre == nombre)
                .unwrap_or_else(|| panic!("falta {nombre}"))
                .comando
                .join(" ")
        };
        assert!(comando("copyza-sin-clonar").contains("--estrategia flujo"));
        let sin_verificar = comando("copyza-flujo-sin-verificar");
        assert!(sin_verificar.contains("--estrategia flujo"));
        assert!(sin_verificar.contains("--verificar=ninguna"));
        assert!(comando("copyza-fichero").contains("--sincronizacion fichero"));
        assert!(comando("copyza-orden-fisico").contains("--orden-fisico si"));
        assert!(comando("copyza-sin-orden-fisico").contains("--orden-fisico no"));
    }

    /// Ninguna copia medida escribe en los diarios ni en el historial del
    /// usuario: todas las de Copyza llevan `--diarios {diarios}`.
    #[test]
    fn las_copias_de_copyza_no_tocan_el_historial_del_usuario() {
        let c: Catalogo = toml::from_str(CATALOGO).unwrap();
        for h in c.herramienta.iter().filter(|h| h.comando[0] == "copyza") {
            assert!(
                h.comando.join(" ").contains("--diarios {diarios}"),
                "{} sin --diarios {{diarios}}",
                h.nombre
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn mide_la_cpu_del_hijo() {
        // Un hijo que gasta CPU de usuario a propósito.
        let h = Herramienta {
            nombre: "gastar".into(),
            descripcion: String::new(),
            sistemas: vec![sistema_actual().into()],
            comando: vec![
                "sh".into(),
                "-c".into(),
                "i=0; while [ $i -lt 200000 ]; do i=$((i+1)); done".into(),
            ],
            codigos_ok: None,
            manual: false,
            entorno: Default::default(),
        };
        let base = std::env::temp_dir();
        let (s, cpu) = medir(&h, &base, &base.join("no-existe"), MetodoSync::Ninguno).unwrap();
        let cpu = cpu.expect("CPU medida en Unix");
        assert!(cpu.usuario + cpu.sistema > 0.0, "{cpu:?}");
        assert!(cpu.usuario <= s * 1.5 + 0.05, "{cpu:?} en {s} s");
    }

    #[test]
    fn el_json_lleva_la_cpu() {
        let m = Medida {
            herramienta: "x".into(),
            conjunto: Conjunto::Pequenos,
            repeticion: 1,
            segundos: 1.0,
            cpu_usuario_s: Some(0.5),
            cpu_sistema_s: None,
            espera_disco_s: Some(2.0),
            latencia_disco_ms: None,
            ok: true,
            error: None,
        };
        let v = serde_json::to_value(&m).unwrap();
        assert_eq!(v["espera_disco_s"], 2.0);
        assert_eq!(v["cpu_usuario_s"], 0.5);
        assert!(v["cpu_sistema_s"].is_null());
    }

    #[test]
    fn mediana_par_e_impar() {
        assert_eq!(mediana(&mut [3.0, 1.0, 2.0]), 2.0);
        assert_eq!(mediana(&mut [4.0, 1.0, 2.0, 3.0]), 2.5);
    }

    #[test]
    fn detecta_copia_incompleta() {
        let base = std::env::temp_dir().join(format!("copyza-comprobar-{}", std::process::id()));
        let (a, b) = (base.join("a"), base.join("b"));
        fs::create_dir_all(a.join("x")).unwrap();
        fs::create_dir_all(b.join("x")).unwrap();
        fs::write(a.join("x/1.txt"), b"hola").unwrap();
        fs::write(b.join("x/1.txt"), b"hola").unwrap();
        assert!(comprobar(&a, &b, true).is_ok());
        fs::write(b.join("x/1.txt"), b"HOLA").unwrap();
        assert!(comprobar(&a, &b, false).is_ok());
        assert!(comprobar(&a, &b, true).is_err());
        fs::write(a.join("2.txt"), b"").unwrap();
        assert!(comprobar(&a, &b, false).is_err());
        fs::write(b.join("2.txt"), b"").unwrap();
        fs::create_dir(a.join("vacio")).unwrap();
        assert!(
            comprobar(&a, &b, false).is_err(),
            "falta un directorio vacío"
        );
        fs::remove_dir_all(&base).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn fadvise_recorre_todo_el_origen() {
        let base = std::env::temp_dir().join(format!("copyza-fadvise-{}", std::process::id()));
        fs::create_dir_all(base.join("a/b")).unwrap();
        fs::create_dir(base.join("vacia")).unwrap();
        fs::write(base.join("1.bin"), vec![7u8; 64 * 1024]).unwrap();
        fs::write(base.join("a/b/2.txt"), b"hola").unwrap();
        fs::write(base.join("a/0.txt"), b"").unwrap();
        assert_eq!(expulsar_de_cache(&base).unwrap(), 3);
        fs::remove_dir_all(&base).unwrap();
    }
}
