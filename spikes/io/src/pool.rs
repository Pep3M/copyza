//! Backends 1, 2 y 5: síncrono (un hilo), pool de hilos con llamadas
//! bloqueantes y, con `--direct`, E/S directa (O_DIRECT) con buffers
//! alineados para ficheros de 1 MiB o más. También el camino de clonado
//! (FICLONE), que solo sirve para dar una cifra aparte.

use crate::{Job, Opts, Out};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::os::unix::io::AsRawFd;
use std::sync::atomic::{AtomicUsize, Ordering};

const ALIGN: usize = 4096;
const BATCH: usize = 16;

/// Buffer alineado a 4 KiB (para O_DIRECT) sin depender de un asignador.
struct AlignedBuf {
    raw: Vec<u8>,
    off: usize,
    len: usize,
}

impl AlignedBuf {
    fn new(len: usize) -> Self {
        let raw = vec![0u8; len + ALIGN];
        let off = raw.as_ptr().align_offset(ALIGN);
        Self { raw, off, len }
    }
    fn as_mut(&mut self) -> &mut [u8] {
        &mut self.raw[self.off..self.off + self.len]
    }
}

pub fn run(jobs: &[Job], o: &Opts, clone: bool) -> Out {
    let next = AtomicUsize::new(0);
    let work = || {
        let mut out = Out::default();
        let mut buf = AlignedBuf::new(o.chunk.max(ALIGN));
        loop {
            let start = next.fetch_add(BATCH, Ordering::Relaxed);
            if start >= jobs.len() {
                break;
            }
            for i in start..(start + BATCH).min(jobs.len()) {
                let j = &jobs[i];
                let r = if o.create_only {
                    OpenOptions::new().write(true).create(true).truncate(true).mode(0o644).open(&j.dst).map(|_| None)
                } else if o.read_only {
                    read_only(j, buf.as_mut(), o.hash)
                } else if clone {
                    clone_one(j).map(|_| None)
                } else if o.direct && j.size >= (1 << 20) {
                    copy_direct(j, &mut buf, o.hash)
                } else {
                    copy_one(j, buf.as_mut(), o.hash)
                };
                match r {
                    Ok(h) => {
                        out.bytes += j.size;
                        if let Some(h) = h {
                            out.hashes.push((i, h));
                        }
                    }
                    Err(e) => {
                        out.errors += 1;
                        eprintln!("{}: {e}", j.rel.display());
                    }
                }
            }
        }
        out
    };
    if o.threads <= 1 {
        return work();
    }
    std::thread::scope(|s| {
        let hs: Vec<_> = (0..o.threads).map(|_| s.spawn(work)).collect();
        let mut out = Out::default();
        for h in hs {
            out.merge(h.join().expect("hilo"));
        }
        out
    })
}

/// Lectura con caché: se lee hasta el tamaño conocido del escaneo, se
/// actualiza el hash con el mismo buffer y se escribe.
fn copy_one(j: &Job, buf: &mut [u8], hash: bool) -> io::Result<Option<[u8; 32]>> {
    let mut src = File::open(&j.src)?;
    let mut dst = OpenOptions::new().write(true).create(true).truncate(true).mode(0o644).open(&j.dst)?;
    let mut h = hash.then(blake3::Hasher::new);
    let mut done = 0u64;
    while done < j.size {
        let want = buf.len().min((j.size - done) as usize);
        let n = src.read(&mut buf[..want])?;
        if n == 0 {
            return Err(io::Error::other("el fichero ha encogido"));
        }
        if let Some(h) = h.as_mut() {
            h.update(&buf[..n]);
        }
        dst.write_all(&buf[..n])?;
        done += n as u64;
    }
    Ok(h.map(|h| *h.finalize().as_bytes()))
}

/// O_DIRECT en origen y destino. El último bloque se escribe rellenado
/// hasta 4 KiB y después se recorta el fichero a su tamaño real.
fn copy_direct(j: &Job, buf: &mut AlignedBuf, hash: bool) -> io::Result<Option<[u8; 32]>> {
    let src = OpenOptions::new().read(true).custom_flags(libc::O_DIRECT).open(&j.src)?;
    let dst = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o644)
        .custom_flags(libc::O_DIRECT)
        .open(&j.dst)?;
    let mut h = hash.then(blake3::Hasher::new);
    let b = buf.as_mut();
    let mut off = 0u64;
    while off < j.size {
        let n = src.read_at(b, off)?;
        if n == 0 {
            return Err(io::Error::other("el fichero ha encogido"));
        }
        if let Some(h) = h.as_mut() {
            h.update(&b[..n]);
        }
        let padded = n.div_ceil(ALIGN) * ALIGN;
        b[n..padded].fill(0);
        dst.write_all_at(&b[..padded], off)?;
        off += n as u64;
        if n % ALIGN != 0 {
            break;
        }
    }
    dst.set_len(j.size)?;
    Ok(h.map(|h| *h.finalize().as_bytes()))
}

fn clone_one(j: &Job) -> io::Result<()> {
    let src = File::open(&j.src)?;
    let dst = OpenOptions::new().write(true).create(true).truncate(true).mode(0o644).open(&j.dst)?;
    const FICLONE: libc::c_ulong = 0x4004_9409;
    // SAFETY: los dos descriptores son válidos durante la llamada.
    let r = unsafe { libc::ioctl(dst.as_raw_fd(), FICLONE, src.as_raw_fd()) };
    if r < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

/// Solo lectura (+ hash): para separar el coste de leer del de escribir.
fn read_only(j: &Job, buf: &mut [u8], hash: bool) -> io::Result<Option<[u8; 32]>> {
    let mut src = File::open(&j.src)?;
    let mut h = hash.then(blake3::Hasher::new);
    let mut done = 0u64;
    while done < j.size {
        let want = buf.len().min((j.size - done) as usize);
        let n = src.read(&mut buf[..want])?;
        if n == 0 {
            return Err(io::Error::other("el fichero ha encogido"));
        }
        if let Some(h) = h.as_mut() {
            h.update(&buf[..n]);
        }
        done += n as u64;
    }
    Ok(h.map(|h| *h.finalize().as_bytes()))
}
