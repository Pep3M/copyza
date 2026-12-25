// SPDX-License-Identifier: GPL-3.0-or-later

//! Batería y ahorro de energía (`docs/diseno/fase6.md` §7).
//!
//! Con batería (o con el ahorro de energía del sistema puesto) la copia es
//! menos agresiva: la mitad de los hilos y sin pruebas del bucle de control
//! (cada prueba es trabajo de más). Lo que se copia no cambia, solo el
//! ritmo.
//!
//! De dónde sale el estado:
//!
//! - **Linux**: `/sys/class/power_supply/*`: una batería del sistema
//!   (`type` = `Battery`, sin `scope` = `Device`, que son las de los ratones)
//!   en `Discharging`, o ninguna fuente de corriente (`Mains`, `USB`)
//!   conectada habiendo batería. El ahorro, de
//!   `/sys/firmware/acpi/platform_profile` = `low-power`.
//! - **Windows**: `GetSystemPowerStatus` (`ACLineStatus` y el ahorro de
//!   batería, `SystemStatusFlag`).
//! - **macOS**: `pmset -g batt` («Battery Power») y `pmset -g`
//!   (`lowpowermode 1`). Sin IOKit: una orden cada [`CADA`] no cuesta nada y
//!   evita enlazar con los marcos de Apple.
//!
//! Se lee como mucho cada [`CADA`] ([`Vigia`]); las pruebas usan una
//! [`FuenteFalsa`] o una carpeta con la misma forma que `/sys`.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// Cada cuánto se vuelve a mirar.
pub const CADA: Duration = Duration::from_secs(15);

/// Estado de la energía.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct EstadoEnergia {
    /// Funcionando con batería.
    pub en_bateria: bool,
    /// Carga de la batería (0-100), si se sabe.
    pub carga: Option<u8>,
    /// El ahorro de energía del sistema está puesto.
    pub ahorro: bool,
}

impl EstadoEnergia {
    /// Hay que ahorrar: con batería o con el ahorro puesto.
    pub fn ahorrar(&self) -> bool {
        self.en_bateria || self.ahorro
    }
}

/// Ejecutores con batería: la mitad del perfil (al menos 1); con menos del
/// 20 % de carga, 1.
pub fn hilos_con_bateria(perfil: usize, carga: Option<u8>) -> usize {
    if carga.is_some_and(|c| c < 20) {
        1
    } else {
        (perfil / 2).max(1)
    }
}

/// Nivel de zstd máximo con batería: comprimir más gasta CPU (y batería)
/// para ahorrar red, y en casa la red casi nunca es lo que limita.
pub const NIVEL_ZSTD_CON_BATERIA: i32 = 3;

/// De dónde se lee el estado.
pub trait FuenteEnergia: Send + Sync {
    /// El estado ahora (`None` si no se puede saber: se trata como
    /// corriente).
    fn leer(&self) -> Option<EstadoEnergia>;
}

/// Una fuente fija para las pruebas.
#[derive(Debug, Default)]
pub struct FuenteFalsa(pub Mutex<Option<EstadoEnergia>>);

impl FuenteFalsa {
    /// Fuente con este estado.
    pub fn nueva(e: Option<EstadoEnergia>) -> Self {
        Self(Mutex::new(e))
    }

    /// Cambia el estado.
    pub fn fijar(&self, e: Option<EstadoEnergia>) {
        if let Ok(mut g) = self.0.lock() {
            *g = e;
        }
    }
}

impl FuenteEnergia for FuenteFalsa {
    fn leer(&self) -> Option<EstadoEnergia> {
        self.0.lock().ok().and_then(|g| *g)
    }
}

/// La fuente del sistema.
#[derive(Debug, Default)]
pub struct FuenteSistema {
    /// Raíz de `/sys` (Linux; otra en las pruebas).
    pub sys: Option<PathBuf>,
}

impl FuenteEnergia for FuenteSistema {
    fn leer(&self) -> Option<EstadoEnergia> {
        #[cfg(target_os = "linux")]
        {
            leer_sysfs(self.sys.as_deref().unwrap_or(Path::new("/sys")))
        }
        #[cfg(windows)]
        {
            leer_windows()
        }
        #[cfg(target_os = "macos")]
        {
            leer_pmset()
        }
        #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
        {
            None
        }
    }
}

fn leer_texto(p: &Path) -> Option<String> {
    std::fs::read_to_string(p).ok().map(|s| s.trim().to_owned())
}

/// Estado desde una carpeta con la forma de `/sys` (`class/power_supply` y
/// `firmware/acpi/platform_profile`). `None` si no hay ninguna fuente.
pub fn leer_sysfs(sys: &Path) -> Option<EstadoEnergia> {
    let ahorro =
        leer_texto(&sys.join("firmware/acpi/platform_profile")).is_some_and(|p| p == "low-power");
    let mut hay_bateria = false;
    let mut descargando = false;
    let mut corriente = false;
    let mut carga: Option<u8> = None;
    let mut entradas: Vec<_> = std::fs::read_dir(sys.join("class/power_supply"))
        .ok()?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .collect();
    entradas.sort();
    for d in entradas {
        let tipo = leer_texto(&d.join("type")).unwrap_or_default();
        match tipo.as_str() {
            "Battery" => {
                if leer_texto(&d.join("scope")).is_some_and(|s| s == "Device") {
                    continue;
                }
                hay_bateria = true;
                if leer_texto(&d.join("status")).is_some_and(|s| s == "Discharging") {
                    descargando = true;
                }
                if let Some(c) = leer_texto(&d.join("capacity")).and_then(|c| c.parse::<u8>().ok())
                {
                    carga = Some(carga.map_or(c, |x: u8| x.min(c)));
                }
            }
            "Mains" | "USB" | "USB_C" | "USB_PD"
                if leer_texto(&d.join("online")).is_some_and(|o| o == "1") =>
            {
                corriente = true;
            }
            _ => {}
        }
    }
    if !hay_bateria && !corriente && !ahorro {
        return None;
    }
    Some(EstadoEnergia {
        en_bateria: hay_bateria && (descargando || !corriente),
        carga: carga.map(|c| c.min(100)),
        ahorro,
    })
}

#[cfg(windows)]
fn leer_windows() -> Option<EstadoEnergia> {
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    // SAFETY: estructura de datos simples que la llamada rellena; se pasa un
    // puntero válido a una variable local.
    let mut s: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
    // SAFETY: `s` vive durante la llamada.
    if unsafe { GetSystemPowerStatus(&mut s) } == 0 {
        return None;
    }
    Some(EstadoEnergia {
        en_bateria: s.ACLineStatus == 0,
        carga: (s.BatteryLifePercent <= 100).then_some(s.BatteryLifePercent),
        ahorro: s.SystemStatusFlag == 1,
    })
}

#[cfg(target_os = "macos")]
fn leer_pmset() -> Option<EstadoEnergia> {
    let orden = |args: &[&str]| {
        std::process::Command::new("/usr/bin/pmset")
            .args(args)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
    };
    let batt = orden(&["-g", "batt"])?;
    let mut e = interpretar_pmset(&batt);
    if let Some(g) = orden(&["-g"]) {
        e.ahorro = interpretar_ahorro_pmset(&g);
    }
    Some(e)
}

/// Lo que dice `pmset -g batt`.
pub fn interpretar_pmset(salida: &str) -> EstadoEnergia {
    let en_bateria = salida.contains("'Battery Power'");
    let carga = salida
        .split(|c: char| c.is_whitespace() || c == ';')
        .find_map(|p| p.strip_suffix('%').and_then(|n| n.parse::<u8>().ok()));
    EstadoEnergia {
        en_bateria,
        carga,
        ahorro: false,
    }
}

/// `lowpowermode 1` en la salida de `pmset -g`.
pub fn interpretar_ahorro_pmset(salida: &str) -> bool {
    salida.lines().any(|l| {
        let mut p = l.split_whitespace();
        p.next() == Some("lowpowermode") && p.next() == Some("1")
    })
}

/// Lee una fuente como mucho cada [`CADA`].
pub struct Vigia {
    fuente: Box<dyn FuenteEnergia>,
    ultimo: Mutex<Option<(Instant, EstadoEnergia)>>,
    cada: Duration,
}

impl std::fmt::Debug for Vigia {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Vigia").finish_non_exhaustive()
    }
}

impl Vigia {
    /// Vigía de una fuente.
    pub fn nuevo(fuente: Box<dyn FuenteEnergia>, cada: Duration) -> Self {
        Self {
            fuente,
            ultimo: Mutex::new(None),
            cada,
        }
    }

    /// El estado (de la caché si es reciente).
    pub fn estado(&self) -> EstadoEnergia {
        let ahora = Instant::now();
        let Ok(mut g) = self.ultimo.lock() else {
            return EstadoEnergia::default();
        };
        if let Some((t, e)) = *g
            && ahora.duration_since(t) < self.cada
        {
            return e;
        }
        let e = self.fuente.leer().unwrap_or_default();
        *g = Some((ahora, e));
        e
    }
}

/// El vigía del sistema, compartido por todas las copias del proceso.
pub fn del_sistema() -> &'static Vigia {
    static VIGIA: std::sync::OnceLock<Vigia> = std::sync::OnceLock::new();
    VIGIA.get_or_init(|| Vigia::nuevo(Box::new(FuenteSistema::default()), CADA))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fuente(dir: &Path, nombre: &str, campos: &[(&str, &str)]) {
        let d = dir.join("class/power_supply").join(nombre);
        std::fs::create_dir_all(&d).unwrap();
        for (k, v) in campos {
            std::fs::write(d.join(k), format!("{v}\n")).unwrap();
        }
    }

    #[test]
    fn sysfs_portatil_con_y_sin_corriente() {
        let t = tempfile::tempdir().unwrap();
        fuente(t.path(), "AC", &[("type", "Mains"), ("online", "1")]);
        fuente(
            t.path(),
            "BAT0",
            &[
                ("type", "Battery"),
                ("status", "Charging"),
                ("capacity", "80"),
            ],
        );
        // Un ratón con batería no cuenta.
        fuente(
            t.path(),
            "hidpp_battery_0",
            &[
                ("type", "Battery"),
                ("scope", "Device"),
                ("status", "Discharging"),
                ("capacity", "5"),
            ],
        );
        let e = leer_sysfs(t.path()).unwrap();
        assert_eq!(
            e,
            EstadoEnergia {
                en_bateria: false,
                carga: Some(80),
                ahorro: false
            }
        );
        assert!(!e.ahorrar());
        fuente(t.path(), "AC", &[("online", "0")]);
        fuente(
            t.path(),
            "BAT0",
            &[("status", "Discharging"), ("capacity", "35")],
        );
        let e = leer_sysfs(t.path()).unwrap();
        assert!(e.en_bateria);
        assert_eq!(e.carga, Some(35));
        // Ahorro de energía del firmware.
        std::fs::create_dir_all(t.path().join("firmware/acpi")).unwrap();
        std::fs::write(
            t.path().join("firmware/acpi/platform_profile"),
            "low-power\n",
        )
        .unwrap();
        assert!(leer_sysfs(t.path()).unwrap().ahorro);
    }

    #[test]
    fn sysfs_sobremesa_y_sin_nada() {
        let t = tempfile::tempdir().unwrap();
        assert_eq!(leer_sysfs(t.path()), None);
        fuente(t.path(), "AC", &[("type", "Mains"), ("online", "1")]);
        assert_eq!(leer_sysfs(t.path()), Some(EstadoEnergia::default()));
    }

    #[test]
    fn pmset() {
        let s = "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=4653155)\t85%; discharging; 4:12 remaining present: true\n";
        assert_eq!(
            interpretar_pmset(s),
            EstadoEnergia {
                en_bateria: true,
                carga: Some(85),
                ahorro: false
            }
        );
        let s = "Now drawing from 'AC Power'\n -InternalBattery-0 (id=1)\t100%; charged; 0:00 remaining\n";
        assert!(!interpretar_pmset(s).en_bateria);
        assert!(interpretar_ahorro_pmset(
            "System-wide power settings:\n lowpowermode         1\n"
        ));
        assert!(!interpretar_ahorro_pmset(" lowpowermode         0\n"));
    }

    #[test]
    fn vigia_con_fuente_falsa() {
        let f = std::sync::Arc::new(FuenteFalsa::nueva(None));
        struct Compartida(std::sync::Arc<FuenteFalsa>);
        impl FuenteEnergia for Compartida {
            fn leer(&self) -> Option<EstadoEnergia> {
                self.0.leer()
            }
        }
        let v = Vigia::nuevo(Box::new(Compartida(f.clone())), Duration::ZERO);
        assert!(!v.estado().ahorrar());
        f.fijar(Some(EstadoEnergia {
            en_bateria: true,
            carga: Some(10),
            ahorro: false,
        }));
        assert!(v.estado().en_bateria);
        // Con caché larga, no se vuelve a leer.
        let v = Vigia::nuevo(Box::new(Compartida(f.clone())), Duration::from_secs(3600));
        assert!(v.estado().en_bateria);
        f.fijar(None);
        assert!(v.estado().en_bateria);
    }

    #[test]
    fn hilos_con_bateria_por_carga() {
        assert_eq!(hilos_con_bateria(8, Some(80)), 4);
        assert_eq!(hilos_con_bateria(8, None), 4);
        assert_eq!(hilos_con_bateria(8, Some(15)), 1);
        assert_eq!(hilos_con_bateria(1, Some(80)), 1);
    }
}
