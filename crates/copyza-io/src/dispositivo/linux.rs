// SPDX-License-Identifier: GPL-3.0-or-later

//! Discos físicos en Linux, con `/proc/self/mountinfo` y `/sys`.
//!
//! 1. El montaje de la ruta: `statx` con `STATX_MNT_ID` da su número en
//!    `mountinfo`; sin él (núcleos < 5.8), el punto de montaje más largo que
//!    sea prefijo de la ruta real. No se usa `st_dev`: en Btrfs cada
//!    subvolumen tiene un dispositivo anónimo distinto del de `mountinfo`.
//! 2. Del montaje, los dispositivos de bloque: `/sys/dev/block/<maj:min>` si
//!    el mayor no es 0; si no (Btrfs, bcachefs, fuseblk), el origen
//!    (`/dev/mapper/root`, `/dev/sda1`) buscado por nombre en
//!    `/sys/class/block`. En Btrfs, todos los de `/sys/fs/btrfs/<fsid>/devices`.
//! 3. De cada dispositivo se baja por `slaves/` (dm-crypt, LVM, md-RAID,
//!    bcache) anotando las capas, se sigue el fichero de un `loop` y se sube
//!    de partición a disco entero.
//! 4. Clase del disco entero: la ruta real contiene `/usb` → USB; `nvme*` →
//!    NVMe; `mmcblk*` → USB (tarjeta); `queue/rotational` → HDD o SSD.

use std::fs;
use std::path::{Path, PathBuf};

use super::{ClaseDisco, DiscoFisico, juntar};

/// Profundidad máxima al bajar por capas y `loop` (defensa contra ciclos).
const PROFUNDIDAD_MAXIMA: u32 = 16;

/// Sistemas de ficheros de red (también FUSE de red).
const DE_RED: &[&str] = &[
    "nfs",
    "nfs4",
    "cifs",
    "smb3",
    "smbfs",
    "ncpfs",
    "9p",
    "afs",
    "ceph",
    "glusterfs",
    "lustre",
    "davfs",
    "fuse.sshfs",
    "fuse.rclone",
    "fuse.s3fs",
    "fuse.gcsfuse",
    "fuse.glusterfs",
    "fuse.davfs2",
    "fuse.curlftpfs",
];

/// Detección real: `/sys`, `/proc` y `statx` de esta máquina.
pub(super) fn discos(ruta: &Path) -> Vec<DiscoFisico> {
    let real = fs::canonicalize(ruta).unwrap_or_else(|_| ruta.to_path_buf());
    let id_montaje = id_montaje(&real);
    let mut d = Detector::nuevo(Path::new("/sys"), Path::new("/proc"));
    d.resolver_dev = true;
    d.de_ruta(&real, id_montaje, 0)
}

/// `stx_mnt_id`, si el núcleo lo da (Linux ≥ 5.8).
fn id_montaje(ruta: &Path) -> Option<u64> {
    use rustix::fs::{AtFlags, CWD, StatxFlags, statx};
    let s = statx(CWD, ruta, AtFlags::empty(), StatxFlags::MNT_ID).ok()?;
    (s.stx_mask & StatxFlags::MNT_ID.bits() != 0).then_some(s.stx_mnt_id)
}

/// Detección con raíces de `/sys` y `/proc` dadas (árboles falsos en las
/// pruebas). `ruta` tiene que ser real (sin enlaces); `id_montaje` es el
/// `stx_mnt_id` de la ruta, si se tiene.
#[cfg(test)]
pub(crate) fn discos_en(
    sys: &Path,
    proc_: &Path,
    ruta: &Path,
    id_montaje: Option<u64>,
) -> Vec<DiscoFisico> {
    Detector::nuevo(sys, proc_).de_ruta(ruta, id_montaje, 0)
}

/// Una línea de `mountinfo`.
#[derive(Debug, Clone)]
struct Montaje {
    id: u64,
    mayor: u32,
    menor: u32,
    punto: PathBuf,
    tipo: String,
    origen: String,
}

/// Interpreta `/proc/self/mountinfo` (`proc(5)`). Las líneas mal formadas se
/// saltan.
fn leer_mountinfo(texto: &str) -> Vec<Montaje> {
    texto.lines().filter_map(leer_linea).collect()
}

fn leer_linea(linea: &str) -> Option<Montaje> {
    let (izq, der) = linea.split_once(" - ")?;
    let mut i = izq.split(' ');
    let id = i.next()?.parse().ok()?;
    let _madre = i.next()?;
    let (mayor, menor) = i.next()?.split_once(':')?;
    let _raiz = i.next()?;
    let punto = PathBuf::from(desescapar(i.next()?));
    let mut d = der.split(' ');
    let tipo = d.next()?.to_owned();
    let origen = desescapar(d.next().unwrap_or(""));
    Some(Montaje {
        id,
        mayor: mayor.parse().ok()?,
        menor: menor.parse().ok()?,
        punto,
        tipo,
        origen,
    })
}

/// Deshace los escapes octales de `mountinfo` (`\040` es un espacio).
fn desescapar(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\'
            && i + 3 < b.len()
            && b[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c))
        {
            let v = (b[i + 1] - b'0') * 64 + (b[i + 2] - b'0') * 8 + (b[i + 3] - b'0');
            out.push(v);
            i += 4;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Primera línea de un fichero de `/sys`, sin espacios a los lados.
fn leer(ruta: &Path) -> Option<String> {
    let t = fs::read_to_string(ruta).ok()?;
    let t = t.lines().next().unwrap_or("").trim();
    (!t.is_empty()).then(|| t.to_owned())
}

/// El planificador activo de `queue/scheduler` («none mq-deadline [kyber]
/// bfq» → «kyber»).
fn planificador(texto: &str) -> Option<String> {
    let mut palabras = texto.split_whitespace();
    if let Some(p) = texto
        .split_whitespace()
        .find_map(|p| p.strip_prefix('[').and_then(|p| p.strip_suffix(']')))
    {
        return Some(p.to_owned());
    }
    // Una sola palabra sin corchetes («none»): es la activa.
    match (palabras.next(), palabras.next()) {
        (Some(p), None) => Some(p.to_owned()),
        _ => None,
    }
}

struct Detector {
    sys: PathBuf,
    montajes: Vec<Montaje>,
    /// Resolver orígenes `/dev/...` con la `/dev` real (solo en la detección
    /// real, nunca con árboles falsos).
    resolver_dev: bool,
}

impl Detector {
    fn nuevo(sys: &Path, proc_: &Path) -> Self {
        let texto = fs::read_to_string(proc_.join("self/mountinfo")).unwrap_or_default();
        // Las rutas dentro de /sys se comparan ya resueltas.
        let sys = fs::canonicalize(sys).unwrap_or_else(|_| sys.to_path_buf());
        Self {
            sys,
            montajes: leer_mountinfo(&texto),
            resolver_dev: false,
        }
    }

    fn de_ruta(&self, ruta: &Path, id_montaje: Option<u64>, prof: u32) -> Vec<DiscoFisico> {
        let por_id = id_montaje.and_then(|id| self.montajes.iter().rfind(|m| m.id == id));
        let m = por_id.or_else(|| {
            // El punto de montaje más largo que contiene la ruta; con el
            // mismo punto, el último montado (tapa a los anteriores).
            let mut mejor: Option<&Montaje> = None;
            for m in &self.montajes {
                if ruta.starts_with(&m.punto)
                    && mejor.is_none_or(|b| m.punto.as_os_str().len() >= b.punto.as_os_str().len())
                {
                    mejor = Some(m);
                }
            }
            mejor
        });
        match m {
            Some(m) => self.de_montaje(m, prof),
            None => Vec::new(),
        }
    }

    fn de_montaje(&self, m: &Montaje, prof: u32) -> Vec<DiscoFisico> {
        let maj_min = format!("{}:{}", m.mayor, m.menor);
        if DE_RED.contains(&m.tipo.as_str()) {
            return vec![DiscoFisico::nuevo(
                format!("red:{}", m.origen),
                ClaseDisco::Red,
            )];
        }
        if matches!(m.tipo.as_str(), "tmpfs" | "ramfs") {
            return vec![DiscoFisico::nuevo(
                format!("memoria:{maj_min}"),
                ClaseDisco::Memoria,
            )];
        }
        let mut discos = Vec::new();
        for dispositivo in self.dispositivos_de(m) {
            for d in self.hojas(&dispositivo, &[], prof) {
                juntar(&mut discos, d);
            }
        }
        if discos.is_empty() {
            discos.push(DiscoFisico::desconocido(format!("volumen:{maj_min}")));
        }
        discos
    }

    /// Carpetas (resueltas) de `/sys/devices/...` de los dispositivos de
    /// bloque en que está montado `m`.
    fn dispositivos_de(&self, m: &Montaje) -> Vec<PathBuf> {
        let mut v = Vec::new();
        if m.mayor != 0
            && let Ok(p) = fs::canonicalize(
                self.sys
                    .join("dev/block")
                    .join(format!("{}:{}", m.mayor, m.menor)),
            )
        {
            v.push(p);
        }
        if v.is_empty() {
            let partes: Vec<&str> = if m.tipo == "bcachefs" {
                m.origen.split(':').collect()
            } else {
                vec![m.origen.as_str()]
            };
            for parte in partes {
                if let Some(p) = self.por_origen(parte) {
                    v.push(p);
                }
            }
        }
        if m.tipo == "btrfs"
            && let Some(todos) = self.dispositivos_btrfs(&v)
        {
            return todos;
        }
        v
    }

    /// El dispositivo de bloque de un origen de `mountinfo` (`/dev/sda1`,
    /// `/dev/mapper/root`, `/dev/dm-0`).
    fn por_origen(&self, origen: &str) -> Option<PathBuf> {
        let resto = origen.strip_prefix("/dev/")?;
        if let Some(nombre) = resto.strip_prefix("mapper/")
            && let Some(p) = self.dm_por_nombre(nombre)
        {
            return Some(p);
        }
        let base = Path::new(resto).file_name()?;
        if let Some(p) = self.por_nombre(&base.to_string_lossy()) {
            return Some(p);
        }
        if self.resolver_dev {
            // /dev/disk/by-uuid/..., /dev/md/nombre, /dev/vg/lv: enlaces de
            // udev al nodo real.
            let real = fs::canonicalize(origen).ok()?;
            return self.por_nombre(&real.file_name()?.to_string_lossy());
        }
        None
    }

    /// `/sys/class/block/<nombre>` resuelto.
    fn por_nombre(&self, nombre: &str) -> Option<PathBuf> {
        fs::canonicalize(self.sys.join("class/block").join(nombre)).ok()
    }

    /// El `dm-N` cuyo `dm/name` es `nombre`.
    fn dm_por_nombre(&self, nombre: &str) -> Option<PathBuf> {
        let entradas = fs::read_dir(self.sys.join("class/block")).ok()?;
        for e in entradas.flatten() {
            let n = e.file_name();
            if n.to_string_lossy().starts_with("dm-")
                && let Ok(p) = fs::canonicalize(e.path())
                && leer(&p.join("dm/name")).as_deref() == Some(nombre)
            {
                return Some(p);
            }
        }
        None
    }

    /// Todos los dispositivos del Btrfs que contiene alguno de `conocidos`
    /// (`/sys/fs/btrfs/<fsid>/devices/*`).
    fn dispositivos_btrfs(&self, conocidos: &[PathBuf]) -> Option<Vec<PathBuf>> {
        let fsids = fs::read_dir(self.sys.join("fs/btrfs")).ok()?;
        for fsid in fsids.flatten() {
            let Ok(devs) = fs::read_dir(fsid.path().join("devices")) else {
                continue;
            };
            let mut todos: Vec<PathBuf> = devs
                .flatten()
                .filter_map(|e| fs::canonicalize(e.path()).ok())
                .collect();
            todos.sort();
            if todos.iter().any(|t| conocidos.contains(t)) {
                return Some(todos);
            }
        }
        None
    }

    /// Discos enteros bajo el dispositivo `dir`. `encima` son las capas que
    /// ya hay por encima, de abajo arriba.
    fn hojas(&self, dir: &Path, encima: &[String], prof: u32) -> Vec<DiscoFisico> {
        let nombre = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let dev = leer(&dir.join("dev")).unwrap_or_else(|| format!("?{nombre}"));
        let con_capas = |mut d: DiscoFisico| {
            d.capas.extend(encima.iter().cloned());
            d
        };
        if prof > PROFUNDIDAD_MAXIMA {
            return vec![con_capas(DiscoFisico::desconocido(format!(
                "volumen:{dev}"
            )))];
        }
        if nombre.starts_with("loop") {
            let mut capas = vec!["loop".to_owned()];
            capas.extend(encima.iter().cloned());
            let Some(fichero) = leer(&dir.join("loop/backing_file")) else {
                return vec![DiscoFisico {
                    capas,
                    ..DiscoFisico::desconocido(format!("volumen:{dev}"))
                }];
            };
            // Quitar « (deleted)» si el fichero se borró con el loop activo.
            let fichero = fichero.trim_end_matches(" (deleted)");
            let mut v = Vec::new();
            for mut d in self.de_ruta(Path::new(fichero), None, prof + 1) {
                for c in &capas {
                    if !d.capas.contains(c) {
                        d.capas.push(c.clone());
                    }
                }
                juntar(&mut v, d);
            }
            if v.is_empty() {
                v.push(DiscoFisico {
                    capas,
                    ..DiscoFisico::desconocido(format!("volumen:{dev}"))
                });
            }
            return v;
        }
        if nombre.starts_with("zram") || nombre.starts_with("ram") || nombre.starts_with("pmem") {
            let mut d = con_capas(DiscoFisico::nuevo(dev, ClaseDisco::Memoria));
            d.rotacional = Some(false);
            return vec![d];
        }
        if nombre.starts_with("nbd") || nombre.starts_with("rbd") || nombre.starts_with("drbd") {
            return vec![con_capas(DiscoFisico::nuevo(dev, ClaseDisco::Red))];
        }

        let mut esclavos: Vec<PathBuf> = fs::read_dir(dir.join("slaves"))
            .map(|r| {
                r.flatten()
                    .filter_map(|e| fs::canonicalize(e.path()).ok())
                    .collect()
            })
            .unwrap_or_default();
        esclavos.sort();
        if !esclavos.is_empty() {
            let mut abajo: Vec<String> = Vec::new();
            if let Some(c) = capa(dir, &nombre) {
                abajo.push(c);
            }
            abajo.extend(encima.iter().cloned());
            let mut v = Vec::new();
            for e in esclavos {
                for d in self.hojas(&e, &abajo, prof + 1) {
                    juntar(&mut v, d);
                }
            }
            return v;
        }

        // Hoja: de partición a disco entero.
        let disco = if dir.join("partition").exists() {
            dir.parent().unwrap_or(dir)
        } else {
            dir
        };
        vec![con_capas(self.disco_entero(disco))]
    }

    fn disco_entero(&self, dir: &Path) -> DiscoFisico {
        let nombre = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let id = leer(&dir.join("dev")).unwrap_or_else(|| format!("volumen:{nombre}"));
        let rotacional = leer(&dir.join("queue/rotational")).map(|r| r == "1");
        let removible = leer(&dir.join("removable")).as_deref() == Some("1");
        // La ruta dentro de /sys (sin la raíz, que en las pruebas es una
        // carpeta temporal con cualquier nombre).
        let relativa = dir.strip_prefix(&self.sys).unwrap_or(dir);
        let por_usb = relativa
            .components()
            .any(|c| c.as_os_str().to_string_lossy().starts_with("usb"));
        let virtual_ = relativa.starts_with("devices/virtual");
        let clase = if por_usb || nombre.starts_with("mmcblk") {
            ClaseDisco::Usb
        } else if nombre.starts_with("nvme") {
            ClaseDisco::Nvme
        } else if virtual_ {
            // Un dm sin esclavos u otro dispositivo sin hardware debajo.
            ClaseDisco::Desconocido
        } else {
            match rotacional {
                Some(true) => ClaseDisco::Hdd,
                Some(false) => ClaseDisco::Ssd,
                None => ClaseDisco::Desconocido,
            }
        };
        DiscoFisico {
            id: super::IdDisco(id),
            clase,
            rotacional,
            extraible: removible || clase == ClaseDisco::Usb,
            modelo: leer(&dir.join("device/model")),
            planificador_es: fs::read_to_string(dir.join("queue/scheduler"))
                .ok()
                .and_then(|t| planificador(&t)),
            capas: Vec::new(),
        }
    }
}

/// Nombre de la capa que pone un dispositivo con esclavos.
fn capa(dir: &Path, nombre: &str) -> Option<String> {
    if let Some(uuid) = leer(&dir.join("dm/uuid")) {
        let c = if uuid.starts_with("CRYPT-LUKS") {
            "LUKS"
        } else if uuid.starts_with("CRYPT-") {
            "dm-crypt"
        } else if uuid.starts_with("LVM-") {
            "LVM"
        } else if uuid.starts_with("mpath-") {
            "multipath"
        } else {
            "device-mapper"
        };
        return Some(c.to_owned());
    }
    if let Some(nivel) = leer(&dir.join("md/level")) {
        return Some(if nivel.starts_with("raid") {
            nivel.to_uppercase()
        } else {
            format!("md {nivel}")
        });
    }
    if nombre.starts_with("dm-") {
        return Some("device-mapper".to_owned());
    }
    if nombre.starts_with("bcache") {
        return Some("bcache".to_owned());
    }
    None
}

#[cfg(test)]
mod pruebas {
    use super::*;
    use crate::dispositivo::IdDisco;
    use std::io::Write;

    /// Construye un árbol falso en `raiz` a partir de un texto con una
    /// entrada por línea:
    ///
    /// - `d <ruta>`: carpeta.
    /// - `f <ruta> = <contenido>`: fichero de una línea.
    /// - `l <ruta> -> <objetivo>`: enlace simbólico (relativo, como en /sys).
    ///
    /// Las carpetas intermedias se crean solas. `#` empieza un comentario.
    fn construir(raiz: &Path, texto: &str) {
        for linea in texto.lines() {
            let linea = linea.trim_end();
            if linea.is_empty() || linea.starts_with('#') {
                continue;
            }
            let (tipo, resto) = linea.split_at(2);
            let crear_madre = |r: &Path| {
                if let Some(m) = r.parent() {
                    fs::create_dir_all(m).expect("crear carpeta");
                }
            };
            match tipo.trim() {
                "d" => fs::create_dir_all(raiz.join(resto)).expect("carpeta"),
                "f" => {
                    let (r, c) = resto.split_once(" = ").unwrap_or((resto, ""));
                    let r = raiz.join(r);
                    crear_madre(&r);
                    let mut f = fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(&r)
                        .expect("fichero");
                    writeln!(f, "{c}").expect("escribir");
                }
                "l" => {
                    let (r, o) = resto.split_once(" -> ").expect("enlace sin ->");
                    let r = raiz.join(r);
                    crear_madre(&r);
                    std::os::unix::fs::symlink(o, &r).expect("enlace");
                }
                otro => panic!("tipo de línea desconocido: {otro:?}"),
            }
        }
    }

    /// Construye el árbol y detecta los discos de `ruta`.
    fn detectar(arbol: &str, ruta: &str, id_montaje: Option<u64>) -> Vec<DiscoFisico> {
        let dir = tempfile::tempdir().expect("tempdir");
        construir(dir.path(), arbol);
        discos_en(
            &dir.path().join("sys"),
            &dir.path().join("proc"),
            Path::new(ruta),
            id_montaje,
        )
    }

    fn ids(d: &[DiscoFisico]) -> Vec<&str> {
        d.iter().map(|d| d.id.0.as_str()).collect()
    }

    const PORTATIL: &str = include_str!("../../pruebas/discos/portatil.txt");
    const HDD_SATA: &str = include_str!("../../pruebas/discos/hdd_sata.txt");
    const USB: &str = include_str!("../../pruebas/discos/usb.txt");
    const LVM_RAID1: &str = include_str!("../../pruebas/discos/lvm_raid1.txt");
    const BTRFS_DOS: &str = include_str!("../../pruebas/discos/btrfs_dos_discos.txt");
    const LOOP: &str = include_str!("../../pruebas/discos/loop.txt");
    const NFS: &str = include_str!("../../pruebas/discos/nfs.txt");

    #[test]
    fn portatil_nvme_bajo_luks_bajo_btrfs() {
        // /home: Btrfs (subvolumen @home, montaje 60) en dm-0 (LUKS) en
        // nvme0n1p2. Por número de montaje y por prefijo da lo mismo.
        for id in [Some(60), None] {
            let d = detectar(PORTATIL, "/home/usuario/proyecto", id);
            assert_eq!(d.len(), 1, "{d:?}");
            let d = &d[0];
            assert_eq!(d.id, IdDisco("259:0".into()));
            assert_eq!(d.clase, ClaseDisco::Nvme);
            assert_eq!(d.rotacional, Some(false));
            assert!(!d.extraible);
            assert_eq!(d.modelo.as_deref(), Some("CT1000P3PSSD8"));
            assert_eq!(d.planificador_es.as_deref(), Some("kyber"));
            assert_eq!(d.capas, ["LUKS"]);
        }
        // /tmp es tmpfs.
        let d = detectar(PORTATIL, "/tmp/x", None);
        assert_eq!(d[0].clase, ClaseDisco::Memoria);
        // /boot: FAT en nvme0n1p1, sin capas.
        let d = detectar(PORTATIL, "/boot/EFI", None);
        assert_eq!(ids(&d), ["259:0"]);
        assert!(d[0].capas.is_empty());
    }

    #[test]
    fn hdd_sata() {
        let d = detectar(HDD_SATA, "/datos/fotos", None);
        assert_eq!(ids(&d), ["8:0"]);
        assert_eq!(d[0].clase, ClaseDisco::Hdd);
        assert_eq!(d[0].rotacional, Some(true));
        assert_eq!(d[0].modelo.as_deref(), Some("WDC WD40EFRX-68N"));
        assert_eq!(d[0].planificador_es.as_deref(), Some("mq-deadline"));
        assert!(d[0].capas.is_empty());
    }

    #[test]
    fn usb_aunque_sea_ssd() {
        let d = detectar(USB, "/run/media/usuario/LLAVE/x", None);
        assert_eq!(ids(&d), ["8:16"]);
        assert_eq!(d[0].clase, ClaseDisco::Usb);
        assert_eq!(d[0].rotacional, Some(false));
        assert!(d[0].extraible);
        assert_eq!(d[0].modelo.as_deref(), Some("Extreme SSD"));
    }

    #[test]
    fn lvm_sobre_raid1_de_dos_hdd() {
        let d = detectar(LVM_RAID1, "/srv/copias", None);
        assert_eq!(ids(&d), ["8:0", "8:16"]);
        for x in &d {
            assert_eq!(x.clase, ClaseDisco::Hdd);
            assert_eq!(x.capas, ["RAID1", "LVM"]);
        }
        assert_eq!(
            crate::dispositivo::describir(&d, Some("ext4")),
            "2 × HDD (RAID1, LVM, ext4)"
        );
    }

    #[test]
    fn btrfs_de_dos_discos() {
        let d = detectar(BTRFS_DOS, "/almacen/a", None);
        assert_eq!(ids(&d), ["8:0", "259:0"], "{d:?}");
        assert_eq!(d[0].clase, ClaseDisco::Hdd);
        assert_eq!(d[1].clase, ClaseDisco::Nvme);
    }

    #[test]
    fn loop_sobre_tmpfs_y_sobre_disco() {
        // Imagen en /tmp (tmpfs): memoria.
        let d = detectar(LOOP, "/mnt/imagen/x", None);
        assert_eq!(d.len(), 1, "{d:?}");
        assert_eq!(d[0].clase, ClaseDisco::Memoria);
        assert_eq!(d[0].capas, ["loop"]);
        // Imagen en /home (ext4 en sda1): el HDD de debajo.
        let d = detectar(LOOP, "/mnt/otra/x", None);
        assert_eq!(ids(&d), ["8:0"]);
        assert_eq!(d[0].clase, ClaseDisco::Hdd);
        assert_eq!(d[0].capas, ["loop"]);
        // Un loop sin fichero (desconectado a medias): desconocido, sin fallar.
        let d = detectar(LOOP, "/mnt/rota", None);
        assert_eq!(d[0].clase, ClaseDisco::Desconocido);
    }

    #[test]
    fn nfs_y_fuse() {
        let d = detectar(NFS, "/mnt/nas/peliculas", None);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].clase, ClaseDisco::Red);
        assert_eq!(d[0].id, IdDisco("red:nas.local:/exportado".into()));
        let d = detectar(NFS, "/mnt/remoto/x", None);
        assert_eq!(d[0].clase, ClaseDisco::Red);
        // FUSE que no es de red y no tiene dispositivo: desconocido.
        let d = detectar(NFS, "/mnt/cifrado/x", None);
        assert_eq!(d[0].clase, ClaseDisco::Desconocido);
        // Ruta con espacio escapado en mountinfo.
        let d = detectar(NFS, "/mnt/con espacio/x", None);
        assert_eq!(d[0].clase, ClaseDisco::Red);
    }

    #[test]
    fn sin_sys_ni_proc_no_falla() {
        let d = discos_en(
            Path::new("/no/existe/sys"),
            Path::new("/no/existe/proc"),
            Path::new("/home"),
            None,
        );
        assert!(d.is_empty());
    }

    #[test]
    fn planificadores() {
        assert_eq!(
            planificador("none mq-deadline [kyber] bfq").as_deref(),
            Some("kyber")
        );
        assert_eq!(planificador("[none] mq-deadline").as_deref(), Some("none"));
        assert_eq!(planificador("none").as_deref(), Some("none"));
        assert_eq!(planificador(""), None);
    }

    #[test]
    fn escapes_de_mountinfo() {
        assert_eq!(desescapar(r"/mnt/con\040espacio"), "/mnt/con espacio");
        assert_eq!(desescapar(r"a\134b"), r"a\b");
        assert_eq!(desescapar(r"fin\04"), r"fin\04");
    }

    /// En esta máquina (o en la CI), la detección real de `/` no falla.
    #[test]
    fn real_de_la_raiz() {
        let d = discos(Path::new("/"));
        assert!(!d.is_empty());
    }
}
