// SPDX-License-Identifier: GPL-3.0-or-later

//! Común a Linux, macOS y otros Unix (rustix): `openat`, `read`/`write`,
//! `fsync`, `fchmod`, `utimensat`, `symlinkat`, `readlinkat`, `unlinkat`,
//! SEEK_DATA/SEEK_HOLE y `fsync` de carpetas.

// Dependencia del contrato; la usa el paquete B.
use rustix as _;
