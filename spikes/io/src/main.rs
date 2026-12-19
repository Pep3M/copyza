//! Spike de E/S de la Fase 0: copia de un árbol con varios backends y la
//! misma semántica (crear carpetas, copiar el contenido real sin clonar,
//! cerrar), con BLAKE3 opcional en la misma lectura.
//!
//! Subórdenes:
//!   copy   --backend sync|pool|compio|uring|clone --src S --dst D [opciones]
//!   verify --src S --dst D [--hash]   compara entradas, tamaños y (opcional) BLAKE3
//!   digest --src S                    huella agregada BLAKE3 del origen
//!   evict  --src S                    posix_fadvise(DONTNEED) en cada fichero

mod cmp;
mod pool;
mod uring;

use std::fs;
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

/// Un fichero que hay que copiar. `size` sale del escaneo.
pub struct Job {
    pub rel: PathBuf,
    pub src: PathBuf,
    pub dst: PathBuf,
    pub size: u64,
}

#[derive(Clone)]
pub struct Opts {
    pub threads: usize,
    pub qd: usize,
    pub hash: bool,
    pub direct: bool,
    pub chunk: usize,
    pub small_max: usize,
    pub read_only: bool,
    pub create_only: bool,
    pub iowq: usize,
}

/// Resultado de un backend: hash por fichero (si se pidió), errores y bytes.
#[derive(Default)]
pub struct Out {
    pub hashes: Vec<(usize, [u8; 32])>,
    pub errors: usize,
    pub bytes: u64,
}

impl Out {
    pub fn merge(&mut self, o: Out) {
        self.hashes.extend(o.hashes);
        self.errors += o.errors;
        self.bytes += o.bytes;
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        eprintln!("uso: spike-io copy|verify|digest|evict ...");
        std::process::exit(2);
    }
    let get = |k: &str| -> Option<String> {
        args.iter().position(|a| a == k).and_then(|i| args.get(i + 1).cloned())
    };
    let has = |k: &str| args.iter().any(|a| a == k);
    let num = |k: &str, d: usize| -> usize { get(k).map(|v| v.parse().expect(k)).unwrap_or(d) };
    let src = PathBuf::from(get("--src").expect("falta --src"));
    match args[1].as_str() {
        "copy" => {
            let backend = get("--backend").expect("falta --backend");
            let dst = PathBuf::from(get("--dst").expect("falta --dst"));
            let o = Opts {
                threads: num("--threads", 1),
                qd: num("--qd", 32),
                hash: has("--hash"),
                direct: has("--direct"),
                chunk: num("--chunk", 1 << 20),
                small_max: num("--small-max", 256 << 10),
                read_only: has("--solo-lectura"),
                create_only: has("--solo-crear"),
                iowq: num("--iowq", 0),
            };
            copy(&backend, &src, &dst, &o, !has("--no-sync"), has("--intercalar"));
        }
        "verify" => {
            let dst = PathBuf::from(get("--dst").expect("falta --dst"));
            verify(&src, &dst, has("--hash"));
        }
        "digest" => {
            let (_, jobs) = scan(&src, Path::new("/nonexistent"));
            let hs = par_hash(&jobs.iter().map(|j| j.src.clone()).collect::<Vec<_>>());
            println!("{}", digest(&jobs, &hs));
        }
        "evict" => evict(&src),
        o => panic!("orden desconocida: {o}"),
    }
}

/// Recorre el origen: carpetas (relativas, ordenadas) y ficheros regulares.
pub fn scan(src: &Path, dst: &Path) -> (Vec<PathBuf>, Vec<Job>) {
    let mut dirs = Vec::new();
    let mut jobs = Vec::new();
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        for e in fs::read_dir(src.join(&rel)).expect("read_dir") {
            let e = e.expect("entrada");
            let ft = e.file_type().expect("tipo");
            let r = rel.join(e.file_name());
            if ft.is_dir() {
                dirs.push(r.clone());
                stack.push(r);
            } else if ft.is_file() {
                let size = e.metadata().expect("metadata").len();
                jobs.push(Job { src: src.join(&r), dst: dst.join(&r), rel: r, size });
            }
        }
    }
    dirs.sort();
    jobs.sort_by(|a, b| a.rel.cmp(&b.rel));
    (dirs, jobs)
}

/// Huella agregada: BLAKE3 de (ruta relativa, tamaño, hash) en orden de ruta.
pub fn digest(jobs: &[Job], hashes: &[[u8; 32]]) -> String {
    let mut h = blake3::Hasher::new();
    let mut idx: Vec<usize> = (0..jobs.len()).collect();
    idx.sort_by(|&a, &b| jobs[a].rel.cmp(&jobs[b].rel));
    for i in idx {
        let (j, fh) = (&jobs[i], &hashes[i]);
        h.update(j.rel.as_os_str().as_bytes());
        h.update(&[0]);
        h.update(&j.size.to_le_bytes());
        h.update(fh);
    }
    h.finalize().to_hex().to_string()
}

fn hash_file(p: &Path) -> io::Result<[u8; 32]> {
    let mut f = fs::File::open(p)?;
    let mut h = blake3::Hasher::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(*h.finalize().as_bytes())
}

fn par_hash(paths: &[PathBuf]) -> Vec<[u8; 32]> {
    let next = AtomicUsize::new(0);
    let mut out = vec![[0u8; 32]; paths.len()];
    let res: Vec<Vec<(usize, [u8; 32])>> = std::thread::scope(|s| {
        let hs: Vec<_> = (0..8)
            .map(|_| {
                s.spawn(|| {
                    let mut v = Vec::new();
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        if i >= paths.len() {
                            break;
                        }
                        v.push((i, hash_file(&paths[i]).unwrap_or([0xff; 32])));
                    }
                    v
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().expect("hilo")).collect()
    });
    for v in res {
        for (i, h) in v {
            out[i] = h;
        }
    }
    out
}

fn cpu_times() -> (f64, f64) {
    // SAFETY: getrusage escribe en la estructura que le pasamos.
    let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut ru) };
    let t = |tv: libc::timeval| tv.tv_sec as f64 + tv.tv_usec as f64 / 1e6;
    (t(ru.ru_utime), t(ru.ru_stime))
}

/// (ocupado, total) en ticks de todo el sistema, de /proc/stat.
fn sys_ticks() -> (u64, u64) {
    let s = fs::read_to_string("/proc/stat").unwrap_or_default();
    let l = s.lines().next().unwrap_or("");
    let v: Vec<u64> = l.split_whitespace().skip(1).filter_map(|x| x.parse().ok()).collect();
    if v.len() < 5 {
        return (0, 1);
    }
    let total: u64 = v.iter().take(8).sum();
    let idle = v[3] + v[4];
    (total - idle, total)
}

/// Reparte el orden de copia entre carpetas (round robin por carpeta madre),
/// para que los hilos no creen ficheros a la vez en la misma carpeta.
fn interleave(jobs: Vec<Job>) -> Vec<Job> {
    let mut groups: Vec<Vec<Job>> = Vec::new();
    let mut last: Option<PathBuf> = None;
    for j in jobs {
        let p = j.rel.parent().map(Path::to_path_buf);
        if p != last {
            groups.push(Vec::new());
            last = p;
        }
        groups.last_mut().expect("grupo").push(j);
    }
    for g in &mut groups {
        g.reverse();
    }
    let mut out = Vec::new();
    loop {
        let mut any = false;
        for g in &mut groups {
            if let Some(j) = g.pop() {
                out.push(j);
                any = true;
            }
        }
        if !any {
            break;
        }
    }
    out
}

fn copy(backend: &str, src: &Path, dst: &Path, o: &Opts, do_sync: bool, intercalar: bool) {
    let (u0, s0) = cpu_times();
    let (b0, t0s) = sys_ticks();
    let t0 = Instant::now();
    let (dirs, jobs) = scan(src, dst);
    let t_scan = t0.elapsed().as_secs_f64();
    let t1 = Instant::now();
    fs::create_dir_all(dst).expect("crear destino");
    for d in &dirs {
        fs::create_dir(dst.join(d)).expect("crear carpeta");
    }
    let t_mkdir = t1.elapsed().as_secs_f64();
    let jobs = Arc::new(if intercalar { interleave(jobs) } else { jobs });
    let t2 = Instant::now();
    let out = match backend {
        "sync" => pool::run(&jobs, &Opts { threads: 1, ..o.clone() }, false),
        "pool" => pool::run(&jobs, o, false),
        "clone" => pool::run(&jobs, o, true),
        "compio" => cmp::run(jobs.clone(), o),
        "uring" => uring::run(&jobs, o),
        b => panic!("backend desconocido: {b}"),
    };
    let t_copy = t2.elapsed().as_secs_f64();
    let t3 = Instant::now();
    if do_sync {
        // SAFETY: sync() no tiene precondiciones.
        unsafe { libc::sync() };
    }
    let t_sync = t3.elapsed().as_secs_f64();
    let total = t0.elapsed().as_secs_f64();
    let (u1, s1) = cpu_times();
    let (b1, t1s) = sys_ticks();
    let dg = if o.hash {
        let mut hs = vec![[0u8; 32]; jobs.len()];
        for (i, h) in &out.hashes {
            hs[*i] = *h;
        }
        digest(&jobs, &hs)
    } else {
        String::new()
    };
    let total_bytes: u64 = jobs.iter().map(|j| j.size).sum();
    let j = serde_json::json!({
        "backend": backend, "threads": o.threads, "qd": o.qd, "hash": o.hash, "direct": o.direct, "iowq": o.iowq, "intercalar": intercalar, "read_only": o.read_only,
        "chunk": o.chunk, "small_max": o.small_max,
        "files": jobs.len(), "dirs": dirs.len(), "bytes": total_bytes, "bytes_copied": out.bytes,
        "errors": out.errors,
        "t_scan": t_scan, "t_mkdir": t_mkdir, "t_copy": t_copy, "t_sync": t_sync, "t_total": total,
        "files_per_s": jobs.len() as f64 / total,
        "mb_per_s": total_bytes as f64 / 1e6 / total,
        "cpu_user": u1 - u0, "cpu_sys": s1 - s0,
        "cpu_pct": 100.0 * ((u1 - u0) + (s1 - s0)) / total,
        "sys_busy_pct": 100.0 * (b1 - b0) as f64 / (t1s - t0s).max(1) as f64,
        "digest": dg,
    });
    println!("{j}");
    if out.errors > 0 {
        std::process::exit(1);
    }
}

fn verify(src: &Path, dst: &Path, hash: bool) {
    let (dirs, jobs) = scan(src, dst);
    let mut bad = 0usize;
    for d in &dirs {
        if !dst.join(d).is_dir() {
            bad += 1;
            if bad < 10 {
                eprintln!("falta carpeta {}", d.display());
            }
        }
    }
    for j in jobs.iter() {
        match fs::metadata(&j.dst) {
            Ok(m) if m.len() == j.size => {}
            _ => {
                bad += 1;
                if bad < 10 {
                    eprintln!("tamaño distinto o falta: {}", j.rel.display());
                }
            }
        }
    }
    // Entradas de más en el destino.
    let (ddirs, djobs) = if dst.is_dir() { scan(dst, Path::new("/nonexistent")) } else { (vec![], vec![]) };
    if ddirs.len() != dirs.len() || djobs.len() != jobs.len() {
        bad += 1;
        eprintln!("número de entradas distinto");
    }
    let mut ds = String::new();
    let mut dd = String::new();
    if hash && bad == 0 {
        let hs = par_hash(&jobs.iter().map(|j| j.src.clone()).collect::<Vec<_>>());
        let hd = par_hash(&jobs.iter().map(|j| j.dst.clone()).collect::<Vec<_>>());
        for (i, (a, b)) in hs.iter().zip(&hd).enumerate() {
            if a != b {
                bad += 1;
                eprintln!("contenido distinto: {}", jobs[i].rel.display());
            }
        }
        ds = digest(&jobs, &hs);
        dd = digest(&jobs, &hd);
    }
    println!(
        "{}",
        serde_json::json!({"ok": bad == 0, "bad": bad, "files": jobs.len(), "dirs": dirs.len(),
            "digest_src": ds, "digest_dst": dd})
    );
    if bad > 0 {
        std::process::exit(1);
    }
}

fn evict(src: &Path) {
    let (_, jobs) = scan(src, Path::new("/nonexistent"));
    for j in jobs.iter() {
        if let Ok(f) = fs::File::open(&j.src) {
            // SAFETY: descriptor válido mientras vive `f`.
            unsafe { libc::posix_fadvise(f.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) };
        }
    }
}
