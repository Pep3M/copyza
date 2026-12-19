//! Backend 4: io_uring propio con el crate `io-uring`.
//!
//! - Un anillo por hilo (`--threads` anillos), `--qd` ficheros en vuelo por
//!   anillo. Descriptores directos (fixed files): el slot k usa 2k (origen)
//!   y 2k+1 (destino), así que no hay fds en la tabla del proceso.
//! - Ficheros pequeños (≤ `--small-max`): una sola cadena enlazada de seis
//!   operaciones por fichero, enviada de una vez:
//!     openat(origen) → read → close → openat(destino) → write → close
//!   El tamaño sale del escaneo; una lectura corta rompe la cadena.
//!   BLAKE3 se calcula al llegar la CQE del read, con el mismo buffer.
//! - Ficheros grandes: máquina de estados por slot con dos buffers: lee el
//!   trozo i+1 mientras escribe el i. El hash se actualiza en orden porque
//!   solo hay una lectura en vuelo por fichero.

use crate::{Job, Opts, Out};
use io_uring::{IoUring, opcode, squeue, types};
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::sync::atomic::{AtomicUsize, Ordering};

const BATCH: usize = 32;

// Pasos (8 bits bajos de user_data).
const S_OPEN_SRC: u64 = 0;
const S_READ: u64 = 1;
const S_CLOSE_SRC: u64 = 2;
const S_OPEN_DST: u64 = 3;
const S_WRITE: u64 = 4;
const S_CLOSE_DST: u64 = 5;
const L_OPEN: u64 = 10;
const L_READ0: u64 = 11; // + buffer
const L_WRITE0: u64 = 13; // + buffer
const L_CLOSE: u64 = 15;

#[derive(PartialEq, Clone, Copy)]
enum Phase {
    Idle,
    Small,
    Opening,
    Data,
    Closing,
}

#[derive(PartialEq, Clone, Copy)]
enum BufState {
    Free,
    Reading,
    Writing,
}

struct Slot {
    job: usize,
    phase: Phase,
    inflight: u32,
    failed: bool,
    srcp: CString,
    dstp: CString,
    hasher: Option<blake3::Hasher>,
    size: u64,
    bufs: [Vec<u8>; 2],
    bstate: [BufState; 2],
    boff: [u64; 2],
    blen: [usize; 2],
    read_off: u64,
    reading: bool,
    written: u64,
}

fn ud(slot: usize, step: u64) -> u64 {
    ((slot as u64) << 8) | step
}

pub fn run(jobs: &[Job], o: &Opts) -> Out {
    let next = AtomicUsize::new(0);
    std::thread::scope(|s| {
        let hs: Vec<_> = (0..o.threads.max(1)).map(|_| s.spawn(|| ring_worker(jobs, &next, o))).collect();
        let mut out = Out::default();
        for h in hs {
            out.merge(h.join().expect("hilo"));
        }
        out
    })
}

struct Ring {
    ring: IoUring,
}

impl Ring {
    fn push(&mut self, es: &[squeue::Entry]) {
        loop {
            {
                let mut sq = self.ring.submission();
                if sq.capacity() - sq.len() >= es.len() {
                    for e in es {
                        // SAFETY: los punteros (rutas y buffers) viven en el
                        // slot hasta que llegan todas sus CQE.
                        unsafe { sq.push(e).expect("sq llena") };
                    }
                    return;
                }
            }
            self.ring.submit().expect("submit");
        }
    }
}

fn ring_worker(jobs: &[Job], next: &AtomicUsize, o: &Opts) -> Out {
    let k = o.qd.max(1);
    let entries = (k * 8).next_power_of_two().max(64) as u32;
    let ring = IoUring::builder()
        .setup_coop_taskrun()
        .setup_single_issuer()
        .setup_defer_taskrun()
        .build(entries)
        .expect("io_uring");
    ring.submitter().register_files_sparse((2 * k) as u32).expect("register_files_sparse");
    if o.iowq > 0 {
        let mut v = [o.iowq as u32, o.iowq as u32];
        ring.submitter().register_iowq_max_workers(&mut v).expect("iowq");
    }
    let mut r = Ring { ring };
    let mut slots: Vec<Slot> = (0..k)
        .map(|_| Slot {
            job: 0,
            phase: Phase::Idle,
            inflight: 0,
            failed: false,
            srcp: CString::default(),
            dstp: CString::default(),
            hasher: None,
            size: 0,
            bufs: [Vec::new(), Vec::new()],
            bstate: [BufState::Free; 2],
            boff: [0; 2],
            blen: [0; 2],
            read_off: 0,
            reading: false,
            written: 0,
        })
        .collect();
    let mut out = Out::default();
    let (mut cur, mut end) = (0usize, 0usize);
    let mut exhausted = false;
    let mut active = 0usize;
    let mut cqes: Vec<(u64, i32)> = Vec::with_capacity(entries as usize * 2);

    loop {
        // Llenar slots libres.
        for (si, slot) in slots.iter_mut().enumerate() {
            if slot.phase != Phase::Idle {
                continue;
            }
            if cur >= end {
                if exhausted {
                    break;
                }
                cur = next.fetch_add(BATCH, Ordering::Relaxed);
                end = (cur + BATCH).min(jobs.len());
                if cur >= jobs.len() {
                    exhausted = true;
                    break;
                }
            }
            let ji = cur;
            cur += 1;
            start(&mut r, si, slot, ji, &jobs[ji], o);
            active += 1;
        }
        if active == 0 {
            break;
        }
        r.ring.submit_and_wait(1).expect("submit_and_wait");
        cqes.clear();
        cqes.extend(r.ring.completion().map(|c| (c.user_data(), c.result())));
        for &(u, res) in &cqes {
            let si = (u >> 8) as usize;
            let step = u & 0xff;
            let slot = &mut slots[si];
            slot.inflight -= 1;
            on_cqe(&mut r, si, slot, step, res, o);
            if slot.inflight == 0 && (slot.phase == Phase::Small || slot.phase == Phase::Closing) {
                // Fichero terminado.
                let j = &jobs[slot.job];
                if slot.failed {
                    out.errors += 1;
                    eprintln!("{}: error en io_uring", j.rel.display());
                } else {
                    out.bytes += j.size;
                    if let Some(h) = slot.hasher.take() {
                        out.hashes.push((slot.job, *h.finalize().as_bytes()));
                    }
                }
                slot.phase = Phase::Idle;
                active -= 1;
            }
        }
    }
    out
}

fn cstr(p: &std::path::Path) -> CString {
    CString::new(p.as_os_str().as_bytes()).expect("ruta con NUL")
}

fn start(r: &mut Ring, si: usize, slot: &mut Slot, ji: usize, j: &Job, o: &Opts) {
    slot.job = ji;
    slot.failed = false;
    slot.size = j.size;
    slot.srcp = cstr(&j.src);
    slot.dstp = cstr(&j.dst);
    slot.hasher = o.hash.then(blake3::Hasher::new);
    let fs = (2 * si) as u32;
    let fd = fs + 1;
    let open_src = opcode::OpenAt::new(types::Fd(libc::AT_FDCWD), slot.srcp.as_ptr())
        .flags(libc::O_RDONLY)
        .file_index(Some(types::DestinationSlot::try_from_slot_target(fs).expect("slot")));
    let open_dst = opcode::OpenAt::new(types::Fd(libc::AT_FDCWD), slot.dstp.as_ptr())
        .flags(libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC)
        .mode(0o644)
        .file_index(Some(types::DestinationSlot::try_from_slot_target(fd).expect("slot")));
    let link = squeue::Flags::IO_LINK;

    if j.size == 0 {
        slot.phase = Phase::Small;
        slot.inflight = 2;
        r.push(&[
            open_dst.build().flags(link).user_data(ud(si, S_OPEN_DST)),
            opcode::Close::new(types::Fixed(fd)).build().user_data(ud(si, S_CLOSE_DST)),
        ]);
    } else if j.size as usize <= o.small_max {
        let n = j.size as usize;
        if slot.bufs[0].len() < n {
            slot.bufs[0].resize(n, 0);
        }
        let p = slot.bufs[0].as_mut_ptr();
        slot.phase = Phase::Small;
        slot.inflight = 6;
        r.push(&[
            open_src.build().flags(link).user_data(ud(si, S_OPEN_SRC)),
            opcode::Read::new(types::Fixed(fs), p, n as u32)
                .offset(0)
                .build()
                .flags(link)
                .user_data(ud(si, S_READ)),
            opcode::Close::new(types::Fixed(fs)).build().flags(link).user_data(ud(si, S_CLOSE_SRC)),
            open_dst.build().flags(link).user_data(ud(si, S_OPEN_DST)),
            opcode::Write::new(types::Fixed(fd), p, n as u32)
                .offset(0)
                .build()
                .flags(link)
                .user_data(ud(si, S_WRITE)),
            opcode::Close::new(types::Fixed(fd)).build().user_data(ud(si, S_CLOSE_DST)),
        ]);
    } else {
        for b in 0..2 {
            if slot.bufs[b].len() < o.chunk {
                slot.bufs[b].resize(o.chunk, 0);
            }
        }
        slot.phase = Phase::Opening;
        slot.inflight = 2;
        slot.bstate = [BufState::Free; 2];
        slot.read_off = 0;
        slot.reading = false;
        slot.written = 0;
        r.push(&[
            open_src.build().user_data(ud(si, L_OPEN)),
            open_dst.build().user_data(ud(si, L_OPEN)),
        ]);
    }
}

fn on_cqe(r: &mut Ring, si: usize, slot: &mut Slot, step: u64, res: i32, o: &Opts) {
    match step {
        S_OPEN_SRC | S_CLOSE_SRC | S_OPEN_DST | S_CLOSE_DST => {
            if res < 0 {
                slot.failed = true;
            }
        }
        S_READ => {
            if res as i64 != slot.size as i64 {
                slot.failed = true;
            } else if let Some(h) = slot.hasher.as_mut() {
                h.update(&slot.bufs[0][..res as usize]);
            }
        }
        S_WRITE => {
            if res as i64 != slot.size as i64 {
                slot.failed = true;
            }
        }
        L_OPEN => {
            if res < 0 {
                slot.failed = true;
            }
        }
        L_CLOSE => {}
        s if s == L_READ0 || s == L_READ0 + 1 => {
            let b = (s - L_READ0) as usize;
            slot.reading = false;
            if res <= 0 {
                slot.failed = true;
                slot.bstate[b] = BufState::Free;
            } else {
                let n = res as usize;
                if let Some(h) = slot.hasher.as_mut() {
                    h.update(&slot.bufs[b][..n]);
                }
                slot.bstate[b] = BufState::Writing;
                slot.blen[b] = n;
                slot.read_off += n as u64;
                let fd = (2 * si + 1) as u32;
                let e = opcode::Write::new(types::Fixed(fd), slot.bufs[b].as_mut_ptr(), n as u32)
                    .offset(slot.boff[b])
                    .build()
                    .user_data(ud(si, L_WRITE0 + b as u64));
                slot.inflight += 1;
                r.push(&[e]);
            }
        }
        s if s == L_WRITE0 || s == L_WRITE0 + 1 => {
            let b = (s - L_WRITE0) as usize;
            slot.bstate[b] = BufState::Free;
            if res < 0 || res as usize != slot.blen[b] {
                slot.failed = true;
            } else {
                slot.written += res as u64;
            }
        }
        _ => unreachable!(),
    }
    if matches!(slot.phase, Phase::Opening | Phase::Data) {
        advance(r, si, slot, o);
    }
}

/// Decide qué enviar a continuación en un fichero grande.
fn advance(r: &mut Ring, si: usize, slot: &mut Slot, o: &Opts) {
    if slot.phase == Phase::Opening {
        if slot.inflight > 0 {
            return;
        }
        slot.phase = Phase::Data;
    }
    let done = slot.failed || slot.written >= slot.size;
    if done {
        if slot.inflight == 0 {
            slot.phase = Phase::Closing;
            slot.inflight = 2;
            r.push(&[
                opcode::Close::new(types::Fixed((2 * si) as u32)).build().user_data(ud(si, L_CLOSE)),
                opcode::Close::new(types::Fixed((2 * si + 1) as u32)).build().user_data(ud(si, L_CLOSE)),
            ]);
        }
        return;
    }
    if !slot.reading && slot.read_off < slot.size {
        if let Some(b) = (0..2).find(|&b| slot.bstate[b] == BufState::Free) {
            let len = o.chunk.min((slot.size - slot.read_off) as usize);
            slot.bstate[b] = BufState::Reading;
            slot.boff[b] = slot.read_off;
            slot.reading = true;
            slot.inflight += 1;
            let e = opcode::Read::new(types::Fixed((2 * si) as u32), slot.bufs[b].as_mut_ptr(), len as u32)
                .offset(slot.read_off)
                .build()
                .user_data(ud(si, L_READ0 + b as u64));
            r.push(&[e]);
        }
    }
}
