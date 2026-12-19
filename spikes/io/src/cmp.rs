//! Backend 3: compio (io_uring en Linux, IOCP en Windows, polling y hilos
//! en macOS). Un runtime por hilo (modelo thread-per-core de compio) y
//! `qd` tareas por runtime, cada una copiando ficheros de la cola común.

use crate::{Job, Opts, Out};
use compio::BufResult;
use compio::fs::{File, OpenOptions};
use compio::io::{AsyncReadAt, AsyncWriteAtExt};
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

pub fn run(jobs: Arc<Vec<Job>>, o: &Opts) -> Out {
    let next = Arc::new(AtomicUsize::new(0));
    std::thread::scope(|s| {
        let hs: Vec<_> = (0..o.threads.max(1))
            .map(|_| {
                let jobs = jobs.clone();
                let next = next.clone();
                let o = o.clone();
                s.spawn(move || {
                    let mut pb = compio::driver::ProactorBuilder::new();
                    pb.capacity((o.qd * 4).max(64) as u32);
                    let rt = compio::runtime::RuntimeBuilder::new()
                        .with_proactor(pb)
                        .build()
                        .expect("runtime de compio");
                    rt.block_on(async move {
                        let mut tasks = Vec::new();
                        for _ in 0..o.qd {
                            tasks.push(compio::runtime::spawn(worker(
                                jobs.clone(),
                                next.clone(),
                                o.hash,
                                o.chunk,
                            )));
                        }
                        let mut out = Out::default();
                        for t in tasks {
                            out.merge(t.await.expect("tarea"));
                        }
                        out
                    })
                })
            })
            .collect();
        let mut out = Out::default();
        for h in hs {
            out.merge(h.join().expect("hilo"));
        }
        out
    })
}

async fn worker(jobs: Arc<Vec<Job>>, next: Arc<AtomicUsize>, hash: bool, chunk: usize) -> Out {
    let mut out = Out::default();
    let mut buf: Vec<u8> = Vec::with_capacity(chunk);
    loop {
        let i = next.fetch_add(1, Ordering::Relaxed);
        if i >= jobs.len() {
            break;
        }
        let j = &jobs[i];
        let (r, b) = copy_one(j, buf, hash, chunk).await;
        buf = b;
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
    out
}

async fn copy_one(
    j: &Job,
    mut buf: Vec<u8>,
    hash: bool,
    chunk: usize,
) -> (io::Result<Option<[u8; 32]>>, Vec<u8>) {
    let src = match File::open(&j.src).await {
        Ok(f) => f,
        Err(e) => return (Err(e), buf),
    };
    let mut dst = match OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o644)
        .open(&j.dst)
        .await
    {
        Ok(f) => f,
        Err(e) => return (Err(e), buf),
    };
    let mut h = hash.then(blake3::Hasher::new);
    let mut off = 0u64;
    while off < j.size {
        // La capacidad del buffer es `chunk`: con ficheros pequeños, una
        // sola lectura trae el fichero entero.
        buf.clear();
        let BufResult(r, b) = src.read_at(buf, off).await;
        buf = b;
        let n = match r {
            Ok(0) => return (Err(io::Error::other("el fichero ha encogido")), buf),
            Ok(n) => n,
            Err(e) => return (Err(e), buf),
        };
        if let Some(h) = h.as_mut() {
            h.update(&buf[..n]);
        }
        let BufResult(r, b) = dst.write_all_at(buf, off).await;
        buf = b;
        if let Err(e) = r {
            return (Err(e), buf);
        }
        off += n as u64;
    }
    let _ = chunk;
    if let Err(e) = src.close().await {
        return (Err(e), buf);
    }
    if let Err(e) = dst.close().await {
        return (Err(e), buf);
    }
    (Ok(h.map(|h| *h.finalize().as_bytes())), buf)
}
