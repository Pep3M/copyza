// SPDX-License-Identifier: GPL-3.0-or-later

use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::{ErrorIo, IdVolumen};

/// Tipo de una entrada del sistema de ficheros, **sin seguir** enlaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TipoEntrada {
    /// Fichero normal.
    Fichero,
    /// Carpeta.
    Carpeta,
    /// Enlace simbólico (en Windows también las uniones, *junctions*).
    Enlace,
    /// FIFO, socket, dispositivo… Se saltan con un aviso.
    Especial,
}

/// Resultado de `lstat` (o `GetFileInformationByHandleEx`): lo que el escáner
/// y el planificador necesitan, sin xattrs ni ACL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EstadoEntrada {
    /// Tipo.
    pub tipo: TipoEntrada,
    /// Tamaño lógico en bytes (0 en carpetas).
    pub tamano: u64,
    /// Fecha de modificación.
    pub modificado: Option<SystemTime>,
    /// Volumen donde vive (`st_dev`, número de serie del volumen).
    pub volumen: IdVolumen,
    /// Identificador del fichero en su volumen (`st_ino`, `FileId`). Sirve para
    /// detectar bucles al seguir enlaces y, en el futuro, enlaces duros.
    pub id_fichero: u128,
    /// Bloques asignados menores que el tamaño: probablemente disperso.
    pub disperso_probable: bool,
    /// Solo lectura (sin permiso de escritura del dueño, o
    /// `FILE_ATTRIBUTE_READONLY`).
    pub solo_lectura: bool,
}

/// Qué metadatos copiar. Lo que falle se informa como aviso, nunca detiene la
/// copia del contenido.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OpcionesMetadatos {
    /// Fechas de modificación y acceso (y creación donde se pueda fijar:
    /// macOS y Windows).
    pub fechas: bool,
    /// Permisos Unix o atributos de Windows (oculto, sistema, solo lectura…).
    pub permisos: bool,
    /// Dueño y grupo. Solo funciona como root o administrador; por defecto no.
    pub propietario: bool,
    /// Atributos extendidos (xattrs), incluidas las etiquetas de Finder.
    pub xattrs: bool,
    /// ACL (POSIX en Linux, extendidas en macOS, DACL en Windows).
    pub acl: bool,
    /// Flujos alternativos: ADS en Windows, *resource fork* en macOS.
    pub flujos_alternativos: bool,
}

impl Default for OpcionesMetadatos {
    fn default() -> Self {
        Self {
            fechas: true,
            permisos: true,
            propietario: false,
            xattrs: true,
            acl: true,
            flujos_alternativos: true,
        }
    }
}

/// Una parte de los metadatos, para decir cuál falló.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParteMetadatos {
    /// Fechas.
    Fechas,
    /// Permisos o atributos.
    Permisos,
    /// Dueño y grupo.
    Propietario,
    /// Atributos extendidos.
    Xattrs,
    /// ACL.
    Acl,
    /// ADS o resource fork.
    FlujosAlternativos,
}

/// Resultado de copiar metadatos: lo que no se pudo copiar. Vacío = todo bien.
#[derive(Debug, Default)]
pub struct InformeMetadatos {
    /// Partes que fallaron, con su error.
    pub fallos: Vec<(ParteMetadatos, ErrorIo)>,
}
