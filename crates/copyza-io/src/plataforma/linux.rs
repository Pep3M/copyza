// SPDX-License-Identifier: GPL-3.0-or-later

//! Linux: `ioctl_ficlone` (clonar), `copy_file_range` (en el núcleo), O_DIRECT
//! con `STATX_DIOALIGN` (lectura sin caché; si da EINVAL, `fadvise(DONTNEED)`
//! tras `fsync` y lectura normal), `fallocate`, `renameat_with(NOREPLACE)`,
//! `statfs` (`f_type` → tipo de sistema de ficheros), xattrs con
//! `llistxattr`/`lgetxattr`/`lsetxattr` (las ACL POSIX viajan como
//! `system.posix_acl_access` y `system.posix_acl_default`).
