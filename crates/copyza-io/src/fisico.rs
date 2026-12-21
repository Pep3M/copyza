// SPDX-License-Identifier: GPL-3.0-or-later

//! Posición física de los datos de un fichero en su disco (orden físico de
//! lectura en HDD, `docs/diseno/fase2.md` §3.7).
//!
//! - **Linux**: `ioctl(FS_IOC_FIEMAP)` con un solo extent: `fe_physical` del
//!   primero. En Btrfs es una dirección lógica del sistema de ficheros, pero
//!   crece con la posición dentro de cada dispositivo, que es lo que importa
//!   para ordenar. Los extents en línea (`INLINE`: los datos van con los
//!   metadatos) cuentan como posición 0 (al principio, sin más); los que aún
//!   no tienen sitio (`DELALLOC`, `UNKNOWN`) no tienen posición.
//! - **macOS**: `fcntl(F_LOG2PHYS_EXT)` sobre el byte 0: desplazamiento en el
//!   dispositivo.
//! - **Windows**: `FSCTL_GET_RETRIEVAL_POINTERS` desde el VCN 0: LCN del
//!   primer extent (los ficheros residentes en la MFT y los dispersos no
//!   tienen posición).
//!
//! Nunca falla: si no se puede saber (tmpfs, red, fichero vacío, sistema sin
//! la llamada) devuelve `None` y quien ordena deja el fichero donde estaba.

use std::fs::File;

/// Posición física del primer byte de datos de `fichero`, en una escala que
/// solo sirve para comparar ficheros del mismo volumen. `None` si no se sabe.
pub fn posicion_fisica(fichero: &File) -> Option<u64> {
    imp::posicion(fichero)
}

#[cfg(all(
    target_os = "linux",
    any(
        target_arch = "x86_64",
        target_arch = "x86",
        target_arch = "aarch64",
        target_arch = "arm",
        target_arch = "riscv64",
        target_arch = "loongarch64",
        target_arch = "s390x",
    )
))]
mod imp {
    use std::fs::File;
    use std::os::fd::AsRawFd;

    /// `_IOWR('f', 11, struct fiemap)` con la codificación genérica de
    /// `_IOC` (la de estas arquitecturas; mips, powerpc y sparc usan otra).
    const FS_IOC_FIEMAP: u32 = 0xC020_660B;
    const FIEMAP_EXTENT_UNKNOWN: u32 = 0x0000_0002;
    const FIEMAP_EXTENT_DELALLOC: u32 = 0x0000_0004;
    const FIEMAP_EXTENT_DATA_INLINE: u32 = 0x0000_0200;

    /// `struct fiemap_extent` de `<linux/fiemap.h>`.
    #[repr(C)]
    #[derive(Default)]
    struct Extent {
        fe_logical: u64,
        fe_physical: u64,
        fe_length: u64,
        fe_reserved64: [u64; 2],
        fe_flags: u32,
        fe_reserved: [u32; 3],
    }

    /// `struct fiemap` con sitio para un extent.
    #[repr(C)]
    #[derive(Default)]
    struct Fiemap {
        fm_start: u64,
        fm_length: u64,
        fm_flags: u32,
        fm_mapped_extents: u32,
        fm_extent_count: u32,
        fm_reserved: u32,
        fm_extents: [Extent; 1],
    }

    pub(super) fn posicion(fichero: &File) -> Option<u64> {
        let mut f = Fiemap {
            fm_length: u64::MAX,
            fm_extent_count: 1,
            ..Fiemap::default()
        };
        // Sin FIEMAP_FLAG_SYNC: obligaría a escribir lo pendiente del
        // fichero; uno recién escrito sale DELALLOC y se queda sin posición.
        // SAFETY: descriptor válido mientras viva `fichero`; `f` es un
        // `struct fiemap` con `fm_extent_count` = 1 y sitio para ese extent,
        // y vive durante la llamada.
        let r = unsafe {
            libc::ioctl(
                fichero.as_raw_fd(),
                FS_IOC_FIEMAP as libc::Ioctl,
                &raw mut f,
            )
        };
        if r != 0 || f.fm_mapped_extents == 0 {
            return None;
        }
        let e = &f.fm_extents[0];
        if e.fe_flags & (FIEMAP_EXTENT_UNKNOWN | FIEMAP_EXTENT_DELALLOC) != 0 {
            return None;
        }
        if e.fe_flags & FIEMAP_EXTENT_DATA_INLINE != 0 {
            return Some(0);
        }
        Some(e.fe_physical)
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::fs::File;
    use std::os::fd::AsRawFd;

    pub(super) fn posicion(fichero: &File) -> Option<u64> {
        let mut l = libc::log2phys {
            l2p_flags: 0,
            // Entrada: bytes que mapear desde `l2p_devoffset` (desplazamiento
            // en el fichero). Salida: contiguos y posición en el dispositivo.
            l2p_contigbytes: 1,
            l2p_devoffset: 0,
        };
        // SAFETY: descriptor válido mientras viva `fichero`; `l` es el
        // `struct log2phys` que pide `F_LOG2PHYS_EXT` y vive durante la
        // llamada.
        let r = unsafe { libc::fcntl(fichero.as_raw_fd(), libc::F_LOG2PHYS_EXT, &raw mut l) };
        if r == -1 {
            return None;
        }
        let pos = l.l2p_devoffset;
        u64::try_from(pos).ok()
    }
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::fs::File;
    use std::os::windows::io::AsRawHandle;
    use std::ptr::null_mut;

    use windows_sys::Win32::Foundation::{ERROR_MORE_DATA, GetLastError};
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Ioctl::{
        FSCTL_GET_RETRIEVAL_POINTERS, RETRIEVAL_POINTERS_BUFFER, STARTING_VCN_INPUT_BUFFER,
    };

    pub(super) fn posicion(fichero: &File) -> Option<u64> {
        let entrada = STARTING_VCN_INPUT_BUFFER { StartingVcn: 0 };
        let mut salida = RETRIEVAL_POINTERS_BUFFER::default();
        let mut devueltos = 0u32;
        // SAFETY: handle válido y síncrono mientras viva `fichero`; los
        // buffers son las estructuras que pide la FSCTL, con sus tamaños, y
        // viven durante la llamada.
        let ok = unsafe {
            DeviceIoControl(
                fichero.as_raw_handle(),
                FSCTL_GET_RETRIEVAL_POINTERS,
                (&raw const entrada).cast::<c_void>(),
                size_of::<STARTING_VCN_INPUT_BUFFER>() as u32,
                (&raw mut salida).cast::<c_void>(),
                size_of::<RETRIEVAL_POINTERS_BUFFER>() as u32,
                &mut devueltos,
                null_mut(),
            )
        };
        // ERROR_MORE_DATA: hay más extents, pero el primero ya está.
        // SAFETY: sin requisitos.
        if ok == 0 && unsafe { GetLastError() } != ERROR_MORE_DATA {
            return None;
        }
        if salida.ExtentCount == 0 {
            return None;
        }
        // LCN -1: extent virtual (disperso o comprimido sin asignar).
        u64::try_from(salida.Extents[0].Lcn).ok()
    }
}

#[cfg(not(any(
    target_os = "macos",
    windows,
    all(
        target_os = "linux",
        any(
            target_arch = "x86_64",
            target_arch = "x86",
            target_arch = "aarch64",
            target_arch = "arm",
            target_arch = "riscv64",
            target_arch = "loongarch64",
            target_arch = "s390x",
        )
    )
)))]
mod imp {
    pub(super) fn posicion(_fichero: &std::fs::File) -> Option<u64> {
        None
    }
}
