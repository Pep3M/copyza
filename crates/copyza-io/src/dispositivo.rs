// SPDX-License-Identifier: GPL-3.0-or-later

//! Disco físico de cada volumen (`docs/diseno/fase2.md`, §3.4).
//!
//! Para una ruta, la lista de discos físicos que hay debajo de su sistema de
//! ficheros (bajando por LUKS, LVM, md-RAID, Btrfs de varios discos o un
//! `loop`) y la clase de cada uno. Con esto se forman las colas por disco
//! (§3.5), el orden físico en HDD (§3.7), los bloques adaptativos (§3.6) y el
//! modo discreto (§3.8).
//!
//! La detección **nunca** hace fallar una copia: si no se puede saber qué hay
//! debajo, sale un disco de clase [`ClaseDisco::Desconocido`].
//!
//! - Linux (`linux.rs`): `statx` (`STATX_MNT_ID`), `/proc/self/mountinfo` y
//!   `/sys`. La lógica recibe las raíces de `/sys` y `/proc`, y se prueba con
//!   árboles falsos (`pruebas/discos/*.txt`).
//! - macOS (`macos.rs`): `statfs` (`f_mntfromname`) e IOKit por FFI directa.
//! - Windows (`windows.rs`): `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS` e
//!   `IOCTL_STORAGE_QUERY_PROPERTY` (`BusType` y penalización por búsqueda).
//!
//! El código de cada sistema vive en submódulos de este en lugar de en
//! `plataforma/*`: así no choca con los paquetes que editan esos ficheros a la
//! vez, y la lógica de Linux se prueba sin depender de la máquina.

use std::fmt;
use std::path::Path;

use serde::{Deserialize, Serialize};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

/// Identificador de un disco físico, estable mientras esté conectado:
/// `major:minor` del disco entero en Linux (`259:0`), BSD name del disco
/// entero en macOS (`disk0`) y `PhysicalDriveN` en Windows. Lo que no es un
/// disco local lleva un prefijo: `red:<origen>`, `memoria:<major:minor>` o
/// `volumen:<…>` (desconocido).
///
/// Puede contener `:` y `/`: para usarlo en un nombre de fichero, pasarlo por
/// [`IdDisco::como_nombre`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct IdDisco(pub String);

impl IdDisco {
    /// El identificador con solo `[A-Za-z0-9._-]` (el resto pasa a `_`), para
    /// nombres de fichero o de mutex (`disco-<id>.lock`).
    pub fn como_nombre(&self) -> String {
        self.0
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    }
}

impl fmt::Display for IdDisco {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Clase de un disco físico: decide el paralelismo de su cola (§3.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ClaseDisco {
    /// SSD NVMe (PCIe), también el interno de los Mac.
    Nvme,
    /// SSD SATA/SAS (o un disco no rotacional sin más datos).
    Ssd,
    /// Disco rotacional.
    Hdd,
    /// Conectado por USB (aunque sea un SSD) o tarjeta SD/MMC.
    Usb,
    /// Sistema de ficheros de red (NFS, SMB, sshfs…) o disco de red (iSCSI,
    /// NBD).
    Red,
    /// En memoria: tmpfs, ramfs, zram.
    Memoria,
    /// No se pudo saber.
    Desconocido,
}

impl ClaseDisco {
    /// Nombre corto para la interfaz: «NVMe», «SSD», «HDD», «USB», «red»,
    /// «memoria», «desconocido».
    pub fn nombre(self) -> &'static str {
        match self {
            Self::Nvme => "NVMe",
            Self::Ssd => "SSD",
            Self::Hdd => "HDD",
            Self::Usb => "USB",
            Self::Red => "red",
            Self::Memoria => "memoria",
            Self::Desconocido => "desconocido",
        }
    }
}

impl fmt::Display for ClaseDisco {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.nombre())
    }
}

/// Un disco físico debajo de un volumen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoFisico {
    /// Identificador (ver [`IdDisco`]).
    pub id: IdDisco,
    /// Clase.
    pub clase: ClaseDisco,
    /// `Some(true)` si gira; `None` si el sistema no lo dice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotacional: Option<bool>,
    /// Extraíble o conectado en caliente (USB, tarjeta, medio extraíble).
    #[serde(default)]
    pub extraible: bool,
    /// Modelo, para la interfaz y el informe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modelo: Option<String>,
    /// Planificador de E/S activo (Linux: `none`, `mq-deadline`, `kyber`,
    /// `bfq`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub planificador_es: Option<String>,
    /// Capas lógicas entre este disco y el sistema de ficheros, de abajo
    /// arriba y sin el sistema de ficheros: `["LUKS"]`, `["RAID1", "LVM"]`,
    /// `["loop"]`. Vacía si el sistema de ficheros está directamente en una
    /// partición.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capas: Vec<String>,
}

impl DiscoFisico {
    /// Un disco del que solo se sabe el identificador y la clase.
    pub fn nuevo(id: impl Into<String>, clase: ClaseDisco) -> Self {
        Self {
            id: IdDisco(id.into()),
            clase,
            rotacional: None,
            extraible: false,
            modelo: None,
            planificador_es: None,
            capas: Vec::new(),
        }
    }

    /// Lo que se devuelve cuando no se puede detectar nada.
    pub fn desconocido(id: impl Into<String>) -> Self {
        Self::nuevo(id, ClaseDisco::Desconocido)
    }
}

/// Descripción corta de los discos de un volumen para la interfaz:
/// «NVMe (LUKS, Btrfs)», «2 × HDD (RAID1, LVM, ext4)», «NVMe + HDD (Btrfs)».
/// `sistema_ficheros` va al final de los paréntesis. Sin discos:
/// «desconocido».
pub fn describir(discos: &[DiscoFisico], sistema_ficheros: Option<&str>) -> String {
    let mut clases: Vec<(ClaseDisco, usize)> = Vec::new();
    let mut capas: Vec<&str> = Vec::new();
    for d in discos {
        match clases.iter_mut().find(|(c, _)| *c == d.clase) {
            Some((_, n)) => *n += 1,
            None => clases.push((d.clase, 1)),
        }
        for c in &d.capas {
            if !capas.contains(&c.as_str()) {
                capas.push(c);
            }
        }
    }
    if let Some(sf) = sistema_ficheros {
        capas.push(sf);
    }
    let mut texto = if clases.is_empty() {
        ClaseDisco::Desconocido.nombre().to_owned()
    } else {
        clases
            .iter()
            .map(|(c, n)| {
                if *n > 1 {
                    format!("{n} × {c}")
                } else {
                    c.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join(" + ")
    };
    if !capas.is_empty() {
        texto.push_str(" (");
        texto.push_str(&capas.join(", "));
        texto.push(')');
    }
    texto
}

/// Detección nativa para [`crate::SistemaNativo`]. Si `ruta` no existe se usa
/// la carpeta existente más cercana hacia arriba. Nunca devuelve una lista
/// vacía: si no se sabe, un disco [`ClaseDisco::Desconocido`].
pub(crate) fn discos_nativos(ruta: &Path) -> Vec<DiscoFisico> {
    let existente = ruta
        .ancestors()
        .find(|a| !a.as_os_str().is_empty() && std::fs::symlink_metadata(a).is_ok())
        .unwrap_or(Path::new("."));
    let discos = detectar(existente);
    if discos.is_empty() {
        vec![DiscoFisico::desconocido("volumen:?")]
    } else {
        discos
    }
}

#[cfg(target_os = "linux")]
fn detectar(ruta: &Path) -> Vec<DiscoFisico> {
    linux::discos(ruta)
}

#[cfg(target_os = "macos")]
fn detectar(ruta: &Path) -> Vec<DiscoFisico> {
    macos::discos(ruta)
}

#[cfg(windows)]
fn detectar(ruta: &Path) -> Vec<DiscoFisico> {
    windows::discos(ruta)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn detectar(_ruta: &Path) -> Vec<DiscoFisico> {
    Vec::new()
}

/// Añade `d` a `lista`, o junta sus capas con las del disco con el mismo
/// identificador que ya esté (dos particiones del mismo disco en un Btrfs,
/// por ejemplo, son un solo disco).
#[cfg(any(target_os = "linux", windows))]
pub(crate) fn juntar(lista: &mut Vec<DiscoFisico>, d: DiscoFisico) {
    match lista.iter_mut().find(|x| x.id == d.id) {
        Some(x) => {
            for c in d.capas {
                if !x.capas.contains(&c) {
                    x.capas.push(c);
                }
            }
        }
        None => lista.push(d),
    }
}

#[cfg(test)]
mod pruebas {
    use super::*;
    use std::io::Write;

    #[test]
    fn describir_casos() {
        let mut nvme = DiscoFisico::nuevo("259:0", ClaseDisco::Nvme);
        nvme.capas = vec!["LUKS".into()];
        assert_eq!(describir(&[nvme], Some("Btrfs")), "NVMe (LUKS, Btrfs)");
        let mut a = DiscoFisico::nuevo("8:0", ClaseDisco::Hdd);
        a.capas = vec!["RAID1".into(), "LVM".into()];
        let mut b = a.clone();
        b.id = IdDisco("8:16".into());
        assert_eq!(
            describir(&[a, b], Some("ext4")),
            "2 × HDD (RAID1, LVM, ext4)"
        );
        let c = DiscoFisico::nuevo("8:0", ClaseDisco::Hdd);
        let d = DiscoFisico::nuevo("259:0", ClaseDisco::Nvme);
        assert_eq!(describir(&[d, c], None), "NVMe + HDD");
        assert_eq!(describir(&[], None), "desconocido");
    }

    #[test]
    fn id_como_nombre() {
        assert_eq!(IdDisco("259:0".into()).como_nombre(), "259_0");
        assert_eq!(IdDisco("red:srv:/exp".into()).como_nombre(), "red_srv__exp");
    }

    #[test]
    fn json_de_un_disco() {
        let mut d = DiscoFisico::nuevo("259:0", ClaseDisco::Nvme);
        d.rotacional = Some(false);
        d.planificador_es = Some("kyber".into());
        let j = serde_json::to_string(&d).expect("json");
        assert_eq!(
            j,
            r#"{"id":"259:0","clase":"nvme","rotacional":false,"extraible":false,"planificador_es":"kyber"}"#
        );
    }

    /// Corre en la CI de los tres sistemas: la detección del directorio
    /// temporal no falla y devuelve al menos un disco. Escribe lo detectado en
    /// stderr sin pasar por la captura de los tests, para verlo en los logs.
    #[test]
    fn detecta_el_directorio_temporal() {
        let dir = tempfile::tempdir().expect("tempdir");
        let discos = discos_nativos(dir.path());
        let _ = writeln!(
            std::io::stderr(),
            "discos de {}: {} {discos:?}",
            dir.path().display(),
            describir(&discos, None)
        );
        assert!(!discos.is_empty());
        // Una ruta que no existe usa la carpeta existente más cercana.
        let otra = discos_nativos(&dir.path().join("no/existe"));
        assert_eq!(otra, discos);
        // Y la carpeta actual (el repositorio, en disco de verdad).
        let aqui = discos_nativos(Path::new("."));
        let _ = writeln!(
            std::io::stderr(),
            "discos de la carpeta actual: {} {aqui:?}",
            describir(&aqui, None)
        );
        assert!(!aqui.is_empty());
    }
}
