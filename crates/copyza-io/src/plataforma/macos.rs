// SPDX-License-Identifier: GPL-3.0-or-later

//! macOS: `clonefile` (clonar; exige que el destino no exista y copia también
//! los metadatos), `fcopyfile` con COPYFILE_DATA (en el núcleo) y con
//! COPYFILE_METADATA (ACL, xattrs, resource fork, etiquetas de Finder),
//! `fcntl_nocache` + `fcntl_fullfsync` (sin caché, mejor esfuerzo),
//! `F_PREALLOCATE`, `renamex_np(RENAME_EXCL)` y `setattrlist` para la fecha de
//! creación. Funciones de libc que rustix no tiene.

// Dependencia del contrato; la usa el paquete B.
use libc as _;
