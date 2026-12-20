// SPDX-License-Identifier: GPL-3.0-or-later

//! Windows (windows-sys): `FSCTL_DUPLICATE_EXTENTS_TO_FILE` (clonar en ReFS y
//! Dev Drive; destino reservado al tamaño y rangos alineados al clúster),
//! `CopyFile2` (en el núcleo, con ODX y copia en el servidor SMB3),
//! `FILE_FLAG_NO_BUFFERING` (sin caché; buffers, desplazamientos y longitudes
//! alineados al sector), `SetFileInformationByHandle(FileAllocationInfo)`,
//! `MoveFileExW` con MOVEFILE_WRITE_THROUGH, `FindFirstStreamW` (ADS),
//! `GetSecurityInfo`/`SetSecurityInfo` (DACL), `FileBasicInfo` (fechas y
//! atributos), `FSCTL_QUERY_ALLOCATED_RANGES` + `FSCTL_SET_SPARSE` (huecos) y
//! rutas largas con el prefijo `\\?\`.

// Dependencia del contrato; la usa el paquete B.
use windows_sys as _;
