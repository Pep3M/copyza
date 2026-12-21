// SPDX-License-Identifier: GPL-3.0-or-later

//! Prioridad baja de E/S y de CPU para el modo discreto
//! (`docs/diseno/fase2.md`, §3.8), y los contadores de E/S que usa el
//! limitador del motor cuando el planificador de E/S del disco ignora la
//! prioridad.
//!
//! - Linux: `ioprio_set(IOPRIO_WHO_PROCESS, tid, IOPRIO_CLASS_IDLE)` y
//!   `setpriority(PRIO_PROCESS, tid, 19)`, las dos por hilo. Para la CPU se
//!   usa `nice 19` y no `SCHED_IDLE`: con la CPU llena, `SCHED_IDLE` puede
//!   dejar la copia parada del todo, y el modo discreto pide que avance.
//!   La prioridad de E/S solo la respeta `bfq` ([`respeta_prioridad`]).
//! - macOS: QoS `QOS_CLASS_BACKGROUND`, que baja la CPU y frena la E/S del
//!   hilo; si no se puede, solo
//!   `setiopolicy_np(IOPOL_TYPE_DISK, IOPOL_SCOPE_THREAD, IOPOL_THROTTLE)`
//!   (las dos juntas no: la política de E/S de un hilo le borra la QoS).
//! - Windows: `SetThreadPriority(THREAD_MODE_BACKGROUND_BEGIN)`, que baja a
//!   la vez la CPU, la E/S y la memoria del hilo.
//!
//! Nada de esto hace fallar una copia: si el sistema no deja, el hilo sigue
//! con su prioridad y [`bajar_prioridad_hilo`] lo dice en lo que devuelve.
//!
//! El código de cada sistema vive aquí y no en `plataforma/*`, como el de
//! [`crate::dispositivo`], para no chocar con los paquetes que editan esos
//! ficheros a la vez.

use crate::IdDisco;

/// Qué tiene baja un hilo: la E/S, la CPU o las dos.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PrioridadBaja {
    /// Prioridad de E/S baja (clase `idle`, `IOPOL_THROTTLE` o modo de fondo).
    pub es: bool,
    /// Prioridad de CPU baja (`nice 19`, QoS de fondo o modo de fondo).
    pub cpu: bool,
}

/// Bytes leídos y escritos (contadores acumulados desde el arranque).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BytesEs {
    /// Leídos.
    pub leidos: u64,
    /// Escritos.
    pub escritos: u64,
}

/// Baja la prioridad de E/S y de CPU del hilo que llama. Es para siempre: un
/// proceso sin privilegios no puede volver a subirla (en Linux), así que solo
/// se llama en hilos del motor, que terminan con su tarea.
pub fn bajar_prioridad_hilo() -> PrioridadBaja {
    BAJADA.with(|b| b.set(true));
    sistema::bajar()
}

thread_local! {
    /// Este hilo pidió [`bajar_prioridad_hilo`].
    static BAJADA: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// `true` si el hilo que llama pidió [`bajar_prioridad_hilo`]. Los hilos
/// auxiliares que lanza este crate (el lector adelantado de `flujo.rs`) lo
/// miran para pedirla también: Windows no la hereda, y así no depende de lo
/// que herede cada sistema.
pub(crate) fn prioridad_bajada() -> bool {
    BAJADA.with(std::cell::Cell::get)
}

/// Prioridad del hilo que llama, si el sistema deja consultarla.
pub fn prioridad_hilo_actual() -> Option<PrioridadBaja> {
    sistema::consultar_actual()
}

/// Prioridad del hilo `tid` de este proceso (Linux: el `tid` de
/// `/proc/self/task`). `None` fuera de Linux o si no se puede leer.
pub fn prioridad_hilo(tid: u32) -> Option<PrioridadBaja> {
    #[cfg(target_os = "linux")]
    {
        sistema::consultar(tid)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = tid;
        None
    }
}

/// `Some(true)` si el planificador de E/S del disco respeta la prioridad de
/// E/S de los hilos (`bfq` en Linux; en macOS y Windows, siempre).
/// `Some(false)` si la ignora (`kyber`, `none`, `mq-deadline`): entonces el
/// motor añade su limitador. `None` si no se sabe.
pub fn respeta_prioridad(disco: &IdDisco) -> Option<bool> {
    #[cfg(target_os = "linux")]
    {
        sistema::respeta_prioridad(disco)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = disco;
        Some(true)
    }
}

/// Bytes leídos y escritos en el disco entero por todos los procesos
/// (Linux: `/proc/diskstats`). `None` fuera de Linux o si no aparece.
pub fn bytes_disco(disco: &IdDisco) -> Option<BytesEs> {
    #[cfg(target_os = "linux")]
    {
        let texto = std::fs::read_to_string("/proc/diskstats").ok()?;
        linea_diskstats(&texto, &disco.0)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = disco;
        None
    }
}

/// Bytes que este proceso ha hecho leer o escribir al almacenamiento
/// (Linux: `read_bytes` y `write_bytes` de `/proc/self/io`; lo leído de la
/// caché no cuenta). `None` fuera de Linux.
pub fn bytes_proceso() -> Option<BytesEs> {
    #[cfg(target_os = "linux")]
    {
        let texto = std::fs::read_to_string("/proc/self/io").ok()?;
        proc_io(&texto)
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// La línea de `/proc/diskstats` del disco `maj:min`: sectores (de 512 bytes
/// siempre, sea cual sea el del disco) leídos (campo 6) y escritos (10).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn linea_diskstats(texto: &str, id: &str) -> Option<BytesEs> {
    let (mayor, menor) = id.split_once(':')?;
    texto.lines().find_map(|l| {
        let c: Vec<&str> = l.split_whitespace().collect();
        if c.len() < 10 || c[0] != mayor || c[1] != menor {
            return None;
        }
        let leidos = c[5].parse::<u64>().ok()?;
        let escritos = c[9].parse::<u64>().ok()?;
        Some(BytesEs {
            leidos: leidos.saturating_mul(512),
            escritos: escritos.saturating_mul(512),
        })
    })
}

/// `read_bytes` y `write_bytes` de `/proc/<pid>/io`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn proc_io(texto: &str) -> Option<BytesEs> {
    let campo = |nombre: &str| {
        texto.lines().find_map(|l| {
            l.strip_prefix(nombre)
                .and_then(|v| v.trim().parse::<u64>().ok())
        })
    };
    Some(BytesEs {
        leidos: campo("read_bytes:")?,
        escritos: campo("write_bytes:")?,
    })
}

/// El planificador activo de `queue/scheduler` («mq-deadline kyber [bfq]
/// none» → «bfq»).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn planificador_activo(texto: &str) -> Option<&str> {
    let inicio = texto.find('[')? + 1;
    let fin = inicio + texto[inicio..].find(']')?;
    Some(&texto[inicio..fin])
}

/// El `nice` (campo 19) de una línea de `/proc/<pid>/task/<tid>/stat`. El
/// nombre (campo 2) va entre paréntesis y puede llevar espacios: se cuenta
/// desde el último `)`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn nice_de_stat(texto: &str) -> Option<i32> {
    let resto = &texto[texto.rfind(')')? + 1..];
    // Tras el `)` viene el campo 3; el 19 es el 17.º.
    resto.split_whitespace().nth(16)?.parse().ok()
}

#[cfg(target_os = "linux")]
mod sistema {
    use super::{PrioridadBaja, nice_de_stat, planificador_activo};
    use crate::IdDisco;

    const IOPRIO_WHO_PROCESS: libc::c_int = 1;
    const IOPRIO_CLASS_IDLE: libc::c_int = 3;
    const IOPRIO_CLASS_SHIFT: libc::c_int = 13;
    const NICE_DISCRETO: libc::c_int = 19;

    fn tid() -> libc::pid_t {
        // SAFETY: `gettid` no recibe nada y no puede fallar.
        unsafe { libc::gettid() }
    }

    pub(super) fn bajar() -> PrioridadBaja {
        let tid = tid();
        // SAFETY: llamada al sistema con tres enteros; con
        // `IOPRIO_WHO_PROCESS` y un `tid` del propio proceso solo cambia la
        // prioridad de E/S de ese hilo. Bajar a `idle` no pide privilegios
        // desde Linux 2.6.25; si falla, devuelve -1 y no toca nada.
        let es = unsafe {
            libc::syscall(
                libc::SYS_ioprio_set,
                IOPRIO_WHO_PROCESS,
                tid,
                IOPRIO_CLASS_IDLE << IOPRIO_CLASS_SHIFT,
            )
        } == 0;
        // `id_t` es `u32` y un `tid` siempre es positivo.
        let quien = libc::id_t::try_from(tid).unwrap_or_default();
        // SAFETY: `setpriority` con enteros; en Linux el `nice` es de cada
        // hilo y `PRIO_PROCESS` con un `tid` cambia solo ese hilo. Subir el
        // `nice` (bajar la prioridad) no pide privilegios.
        let cpu = unsafe { libc::setpriority(libc::PRIO_PROCESS, quien, NICE_DISCRETO) } == 0;
        PrioridadBaja { es, cpu }
    }

    pub(super) fn consultar_actual() -> Option<PrioridadBaja> {
        consultar(u32::try_from(tid()).ok()?)
    }

    pub(super) fn consultar(tid: u32) -> Option<PrioridadBaja> {
        let quien = libc::c_int::try_from(tid).ok()?;
        // SAFETY: llamada al sistema de solo lectura con dos enteros;
        // devuelve -1 si el hilo no existe.
        let ioprio = unsafe { libc::syscall(libc::SYS_ioprio_get, IOPRIO_WHO_PROCESS, quien) };
        if ioprio < 0 {
            return None;
        }
        let stat = std::fs::read_to_string(format!("/proc/self/task/{tid}/stat")).ok()?;
        let nice = nice_de_stat(&stat)?;
        Some(PrioridadBaja {
            es: ioprio >> IOPRIO_CLASS_SHIFT == libc::c_long::from(IOPRIO_CLASS_IDLE),
            cpu: nice >= NICE_DISCRETO,
        })
    }

    pub(super) fn respeta_prioridad(disco: &IdDisco) -> Option<bool> {
        let (mayor, menor) = disco.0.split_once(':')?;
        if mayor.parse::<u32>().is_err() || menor.parse::<u32>().is_err() {
            // `red:…`, `memoria:…`, `volumen:…`: no es un disco de bloques.
            return None;
        }
        let texto =
            std::fs::read_to_string(format!("/sys/dev/block/{}/queue/scheduler", disco.0)).ok()?;
        Some(planificador_activo(&texto)? == "bfq")
    }
}

#[cfg(target_os = "macos")]
mod sistema {
    use std::ffi::c_int;

    use super::PrioridadBaja;

    const IOPOL_TYPE_DISK: c_int = 0;
    const IOPOL_SCOPE_THREAD: c_int = 1;
    const IOPOL_THROTTLE: c_int = 3;
    /// `QOS_CLASS_BACKGROUND` de `<sys/qos.h>`.
    const QOS_CLASS_BACKGROUND: u32 = 0x09;

    // libSystem (`<sys/resource.h>` y `<pthread/qos.h>`). `qos_class_t` es
    // un `unsigned int`.
    unsafe extern "C" {
        fn setiopolicy_np(tipo: c_int, ambito: c_int, politica: c_int) -> c_int;
        fn getiopolicy_np(tipo: c_int, ambito: c_int) -> c_int;
        fn pthread_set_qos_class_self_np(clase: u32, prioridad_relativa: c_int) -> c_int;
        fn qos_class_self() -> u32;
    }

    pub(super) fn bajar() -> PrioridadBaja {
        // La QoS de fondo baja la CPU y pone la E/S del hilo en el nivel
        // más frenado. No se combina con `setiopolicy_np`: la política de
        // E/S de un hilo le borra la QoS, y con ella puesta el sistema ya no
        // deja pedir QoS (visto en la CI). `setiopolicy_np` queda para
        // cuando la QoS no se puede pedir.
        // SAFETY: solo cambia la QoS del hilo que llama; enteros por valor.
        if unsafe { pthread_set_qos_class_self_np(QOS_CLASS_BACKGROUND, 0) } == 0 {
            return PrioridadBaja {
                es: true,
                cpu: true,
            };
        }
        // SAFETY: solo cambia la política de E/S del hilo que llama.
        let es =
            unsafe { setiopolicy_np(IOPOL_TYPE_DISK, IOPOL_SCOPE_THREAD, IOPOL_THROTTLE) } == 0;
        PrioridadBaja { es, cpu: false }
    }

    pub(super) fn consultar_actual() -> Option<PrioridadBaja> {
        // SAFETY: consultas del hilo que llama, sin punteros.
        let (politica, qos) = unsafe {
            (
                getiopolicy_np(IOPOL_TYPE_DISK, IOPOL_SCOPE_THREAD),
                qos_class_self(),
            )
        };
        if politica < 0 {
            return None;
        }
        let fondo = qos == QOS_CLASS_BACKGROUND;
        Some(PrioridadBaja {
            es: fondo || politica == IOPOL_THROTTLE,
            cpu: fondo,
        })
    }
}

#[cfg(windows)]
mod sistema {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, GetThreadPriority, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN,
        THREAD_PRIORITY_NORMAL,
    };

    use super::PrioridadBaja;

    /// Lo que devuelve `GetThreadPriority` si falla.
    const ERROR_PRIORIDAD: i32 = 0x7FFF_FFFF;

    pub(super) fn bajar() -> PrioridadBaja {
        // SAFETY: `GetCurrentThread` devuelve un pseudo-identificador del
        // hilo que llama (no hay que cerrarlo), el único con el que se
        // admite `THREAD_MODE_BACKGROUND_BEGIN`.
        let ok =
            unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN) } != 0;
        PrioridadBaja { es: ok, cpu: ok }
    }

    pub(super) fn consultar_actual() -> Option<PrioridadBaja> {
        // SAFETY: consulta con el pseudo-identificador del hilo que llama.
        let p = unsafe { GetThreadPriority(GetCurrentThread()) };
        if p == ERROR_PRIORIDAD {
            return None;
        }
        // En modo de fondo la prioridad base del hilo baja a 4, por debajo
        // de la normal de su proceso; la E/S y la memoria bajan con ella.
        let baja = p < THREAD_PRIORITY_NORMAL;
        Some(PrioridadBaja {
            es: baja,
            cpu: baja,
        })
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod sistema {
    use super::PrioridadBaja;

    pub(super) fn bajar() -> PrioridadBaja {
        PrioridadBaja::default()
    }

    pub(super) fn consultar_actual() -> Option<PrioridadBaja> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lee_diskstats() {
        let texto = "\
 259       0 nvme0n1 3155 0 1294104 400 9001 0 2048 900 0 0 0 0 0 0 0 0 0
 259       1 nvme0n1p1 10 0 80 1 0 0 0 0 0 0 0 0 0 0 0 0 0
   8      16 sdb 1 2 3 4 5 6 7 8 9 10 11
";
        assert_eq!(
            linea_diskstats(texto, "259:0"),
            Some(BytesEs {
                leidos: 1_294_104 * 512,
                escritos: 2048 * 512
            })
        );
        assert_eq!(
            linea_diskstats(texto, "8:16"),
            Some(BytesEs {
                leidos: 3 * 512,
                escritos: 7 * 512
            })
        );
        assert_eq!(linea_diskstats(texto, "8:0"), None);
        assert_eq!(linea_diskstats(texto, "red:servidor"), None);
    }

    #[test]
    fn lee_proc_io() {
        let texto = "rchar: 10\nwchar: 20\nsyscr: 1\nsyscw: 2\nread_bytes: 4096\n\
                     write_bytes: 8192\ncancelled_write_bytes: 0\n";
        assert_eq!(
            proc_io(texto),
            Some(BytesEs {
                leidos: 4096,
                escritos: 8192
            })
        );
        assert_eq!(proc_io("rchar: 1\n"), None);
    }

    #[test]
    fn planificador_entre_corchetes() {
        assert_eq!(
            planificador_activo("mq-deadline kyber [bfq] none\n"),
            Some("bfq")
        );
        assert_eq!(planificador_activo("[none] mq-deadline\n"), Some("none"));
        assert_eq!(planificador_activo("none\n"), None);
    }

    #[test]
    fn nice_con_parentesis_en_el_nombre() {
        let stat = "1234 (copyza (x) y) S 1 1234 1234 0 -1 4194560 100 0 0 0 5 3 0 0 \
                    39 19 8 0 100 0 0";
        assert_eq!(nice_de_stat(stat), Some(19));
        let normal = "77 (bash) S 1 77 77 34816 77 4194304 1 0 0 0 0 0 0 0 20 0 1 0";
        assert_eq!(nice_de_stat(normal), Some(0));
    }

    /// El hilo queda con la prioridad pedida, y los demás no cambian.
    #[test]
    fn baja_la_prioridad_del_hilo() {
        let mia = prioridad_hilo_actual();
        let (pedida, despues) = std::thread::spawn(|| {
            let pedida = bajar_prioridad_hilo();
            (pedida, prioridad_hilo_actual())
        })
        .join()
        .expect("hilo");
        if cfg!(any(target_os = "linux", target_os = "macos", windows)) {
            let baja = PrioridadBaja {
                es: true,
                cpu: true,
            };
            assert_eq!(pedida, baja);
            assert_eq!(despues, Some(baja));
            // El hilo de este test no ha cambiado.
            assert_eq!(prioridad_hilo_actual(), mia);
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_queda_en_modo_de_fondo() {
        use windows_sys::Win32::Foundation::{ERROR_THREAD_MODE_ALREADY_BACKGROUND, GetLastError};
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN,
        };
        std::thread::spawn(|| {
            assert_eq!(
                bajar_prioridad_hilo(),
                PrioridadBaja {
                    es: true,
                    cpu: true
                }
            );
            // SAFETY: pseudo-identificador del hilo actual; el hilo ya está
            // en modo de fondo, así que la llamada no cambia nada y falla.
            let (ok, error) = unsafe {
                (
                    SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN),
                    GetLastError(),
                )
            };
            assert_eq!(ok, 0);
            assert_eq!(error, ERROR_THREAD_MODE_ALREADY_BACKGROUND);
        })
        .join()
        .expect("hilo");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_prioridad_de_otro_hilo() {
        let (tx, rx) = std::sync::mpsc::channel();
        let (tx_fin, rx_fin) = std::sync::mpsc::channel::<()>();
        let h = std::thread::spawn(move || {
            bajar_prioridad_hilo();
            let tid = std::fs::read_link("/proc/thread-self")
                .ok()
                .and_then(|p| p.file_name()?.to_str()?.parse::<u32>().ok())
                .expect("tid");
            tx.send(tid).expect("enviar");
            let _ = rx_fin.recv();
        });
        let tid = rx.recv().expect("tid");
        assert_eq!(
            prioridad_hilo(tid),
            Some(PrioridadBaja {
                es: true,
                cpu: true
            })
        );
        drop(tx_fin);
        h.join().expect("hilo");
    }
}
