// SPDX-License-Identifier: GPL-3.0-or-later

use serde::{Deserialize, Serialize};

/// Identificador de volumen: `st_dev` en Unix, número de serie del volumen en
/// Windows. Varias particiones de un mismo disco físico tienen identificadores
/// distintos (la cola por disco físico es de la Fase 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct IdVolumen(pub u64);

/// Sistema de ficheros de un volumen.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum TipoSistemaFicheros {
    /// Btrfs (clona).
    Btrfs,
    /// XFS (clona si se creó con reflink).
    Xfs,
    /// ext2/3/4.
    Ext4,
    /// ZFS (clona desde OpenZFS 2.2 con `block_cloning`).
    Zfs,
    /// bcachefs (clona).
    Bcachefs,
    /// tmpfs o ramfs.
    Tmpfs,
    /// APFS (clona).
    Apfs,
    /// HFS+.
    Hfs,
    /// NTFS.
    Ntfs,
    /// ReFS (clona, también Dev Drive).
    Refs,
    /// FAT32 / vfat: ficheros de 4 GiB - 1 como máximo.
    Fat32,
    /// exFAT.
    Exfat,
    /// SMB/CIFS.
    Smb,
    /// NFS.
    Nfs,
    /// Cualquier FUSE.
    Fuse,
    /// Otro, con el nombre que da el sistema.
    Otro(String),
}

/// Reglas de nombres del sistema de ficheros de destino.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReglasNombres {
    /// Prohíbe `< > : " | ? *`, `\` y caracteres de control 0-31.
    pub caracteres_windows: bool,
    /// Prohíbe `CON`, `PRN`, `AUX`, `NUL`, `COM1`-`COM9`, `LPT1`-`LPT9`.
    pub nombres_reservados_windows: bool,
    /// Prohíbe acabar en punto o espacio.
    pub sin_punto_o_espacio_final: bool,
    /// Exige que el nombre sea Unicode válido (NTFS, FAT, exFAT, APFS).
    pub exige_unicode: bool,
    /// Máximo de un nombre, en las unidades del sistema (bytes en Unix,
    /// unidades UTF-16 en NTFS/FAT/exFAT y HFS+; ver `nombre_en_utf16`).
    pub max_nombre: usize,
    /// `max_nombre` cuenta unidades UTF-16 y no bytes: NTFS, FAT, exFAT y
    /// HFS+ (que guarda 255 unidades UTF-16 del nombre descompuesto, NFD;
    /// APFS, en cambio, 255 bytes UTF-8). Las rutas se miden aparte.
    #[serde(default)]
    pub nombre_en_utf16: bool,
    /// Máximo de la ruta completa, si lo hay (4096 en Linux, 1024 en macOS,
    /// 32 767 en Windows con `\\?\`).
    pub max_ruta: Option<usize>,
    /// `false` si `A.txt` y `a.txt` son el mismo fichero (NTFS, APFS y HFS+
    /// por defecto, FAT, exFAT). `None` si no se sabe.
    pub distingue_mayusculas: Option<bool>,
    /// macOS guarda los xattrs de cada «X» en un fichero «._X» aparte
    /// (AppleDouble: volúmenes sin xattrs nativos como exFAT o FAT). Al
    /// renombrar algo a «X», el sistema sustituye o borra «._X», así que un
    /// «._X» del usuario no puede convivir con «X». Solo lo pone copyza-io en
    /// macOS.
    #[serde(default)]
    pub appledouble: bool,
}

impl ReglasNombres {
    /// Reglas típicas de un sistema de ficheros. copyza-io puede afinarlas con
    /// consultas reales (p. ej. si APFS distingue mayúsculas).
    pub fn para(tipo: &TipoSistemaFicheros) -> Self {
        let posix = Self {
            caracteres_windows: false,
            nombres_reservados_windows: false,
            sin_punto_o_espacio_final: false,
            exige_unicode: false,
            max_nombre: 255,
            nombre_en_utf16: false,
            max_ruta: Some(4096),
            distingue_mayusculas: Some(true),
            appledouble: false,
        };
        let windows = Self {
            caracteres_windows: true,
            nombres_reservados_windows: true,
            sin_punto_o_espacio_final: true,
            exige_unicode: true,
            max_nombre: 255,
            nombre_en_utf16: true,
            max_ruta: Some(32_767),
            distingue_mayusculas: Some(false),
            appledouble: false,
        };
        match tipo {
            TipoSistemaFicheros::Ntfs
            | TipoSistemaFicheros::Refs
            | TipoSistemaFicheros::Fat32
            | TipoSistemaFicheros::Exfat
            | TipoSistemaFicheros::Smb => windows,
            TipoSistemaFicheros::Apfs | TipoSistemaFicheros::Hfs => Self {
                exige_unicode: true,
                nombre_en_utf16: *tipo == TipoSistemaFicheros::Hfs,
                max_ruta: Some(1024),
                distingue_mayusculas: Some(false),
                ..posix
            },
            _ => posix,
        }
    }
}

/// Lo que el motor sabe de un volumen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InfoVolumen {
    /// Identificador.
    pub id: IdVolumen,
    /// Sistema de ficheros.
    pub tipo: TipoSistemaFicheros,
    /// Bytes libres para el usuario actual.
    pub libre: u64,
    /// Bytes totales.
    pub total: u64,
    /// Tamaño máximo de un fichero (4 GiB - 1 en FAT32).
    pub max_fichero: Option<u64>,
    /// Alineación que exige la E/S sin caché (bloque lógico; `STATX_DIOALIGN`
    /// en Linux).
    pub alineacion_directa: usize,
    /// Reglas de nombres.
    pub reglas: ReglasNombres,
    /// Montado en solo lectura.
    pub solo_lectura: bool,
}
