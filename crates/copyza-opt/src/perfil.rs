// SPDX-License-Identifier: GPL-3.0-or-later

//! Perfiles iniciales por tipo de hardware (`docs/diseno/fase6.md` §4).
//!
//! Lo que usa una copia antes de haber medido nada, y lo único que usa una
//! copia corta: el bucle de control ([`crate::control`]) no prueba nada
//! hasta tener [`crate::control::Config::arranque`] de medidas, así que una
//! copia de pocos segundos acaba con el perfil. Los valores salen de las
//! medidas de las Fases 2 y 5 (`docs/benchmarks.md`), no de suposiciones:
//!
//! | Clase | Hilos | Bloque | Por qué |
//! |---|---|---|---|
//! | NVMe | 8 | 1 MiB | profundidad de cola alta; más bloque no gana (fase2 §3.6) |
//! | SSD SATA | 4 | 1 MiB | NCQ de 32, pero SATA satura con pocos |
//! | HDD | 1 (2 en orden físico) | 4 MiB | cada búsqueda cuesta ms; en orden, 2 solapan la latencia |
//! | USB | 2 | 4 MiB | cada orden USB mueve más datos; el controlador no paraleliza |
//! | Red (SMB, NFS) | 4 | 8 MiB | cubrir la latencia de ida y vuelta |
//! | tmpfs | 8 | 1 MiB | la escritura no escala con hilos, los metadatos sí |
//! | Desconocido | 8 | 1 MiB | como NVMe: lo más probable en un equipo actual |
//!
//! Por la red (copyza-net): zstd al nivel 3, paquetes de 4 MiB y 4 flujos
//! QUIC (fase5 §6 y §11).

use copyza_io::ClaseDisco;
use serde::{Deserialize, Serialize};

/// Valores iniciales de las palancas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Perfil {
    /// Ejecutores a la vez.
    pub hilos: usize,
    /// Tamaño de bloque de lectura y escritura, en bytes.
    pub bloque: usize,
}

/// Ejecutores a la vez en un disco de esta clase. `ordenado`: el origen sale
/// en orden físico, y un HDD admite 2.
pub fn hilos(clase: ClaseDisco, ordenado: bool) -> usize {
    match clase {
        ClaseDisco::Hdd if ordenado => 2,
        ClaseDisco::Hdd => 1,
        ClaseDisco::Usb => 2,
        ClaseDisco::Ssd | ClaseDisco::Red => 4,
        _ => 8,
    }
}

/// Tamaño de bloque para un disco de esta clase.
pub fn bloque(clase: ClaseDisco) -> usize {
    copyza_io::tamano_bloque(clase)
}

/// Perfil de una copia local cuya clave de cola tiene `clase` como la más
/// lenta.
pub fn local(clase: ClaseDisco, ordenado: bool) -> Perfil {
    Perfil {
        hilos: hilos(clase, ordenado),
        bloque: bloque(clase),
    }
}

/// Ejecutores por tarea cuando hay `tareas` copias a la vez en el proceso
/// (`docs/diseno/fase6.md` §10). Entre todas no pasan de unos
/// [`HILOS_PROCESO`]: diez copias a 8 ejecutores (más sus verificadores)
/// eran 224 hilos y diez juegos de búferes para discos que, casi siempre,
/// son los mismos. Nunca más que el perfil ni menos de 1.
pub fn hilos_con_tareas(perfil: usize, tareas: usize) -> usize {
    let tareas = tareas.max(1);
    perfil.min(HILOS_PROCESO.div_ceil(tareas)).max(1)
}

/// Ejecutores entre todas las copias del proceso (orientativo: cada tarea
/// redondea hacia arriba).
pub const HILOS_PROCESO: usize = 16;

/// Perfil de la red (copyza-net).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PerfilRed {
    /// Nivel de zstd (0: sin comprimir).
    pub nivel_zstd: i32,
    /// Bytes de un paquete de ficheros pequeños.
    pub paquete: usize,
    /// Flujos de datos por los que se reparten los paquetes.
    pub flujos: usize,
}

/// El de siempre (fase5 §6 y §11).
pub const RED: PerfilRed = PerfilRed {
    nivel_zstd: 3,
    paquete: 4 << 20,
    flujos: 4,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn por_clase() {
        assert_eq!(hilos(ClaseDisco::Nvme, false), 8);
        assert_eq!(hilos(ClaseDisco::Ssd, false), 4);
        assert_eq!(hilos(ClaseDisco::Hdd, false), 1);
        assert_eq!(hilos(ClaseDisco::Hdd, true), 2);
        assert_eq!(hilos(ClaseDisco::Usb, false), 2);
        assert_eq!(hilos(ClaseDisco::Red, false), 4);
        assert_eq!(hilos(ClaseDisco::Memoria, false), 8);
        assert_eq!(hilos(ClaseDisco::Desconocido, false), 8);
        assert_eq!(local(ClaseDisco::Hdd, false).bloque, 4 << 20);
        assert_eq!(local(ClaseDisco::Nvme, false).bloque, 1 << 20);
        assert_eq!(local(ClaseDisco::Red, false).bloque, 8 << 20);
    }

    #[test]
    fn menos_hilos_con_muchas_tareas() {
        assert_eq!(hilos_con_tareas(8, 1), 8);
        assert_eq!(hilos_con_tareas(8, 2), 8);
        assert_eq!(hilos_con_tareas(8, 3), 6);
        assert_eq!(hilos_con_tareas(8, 4), 4);
        assert_eq!(hilos_con_tareas(8, 10), 2);
        assert_eq!(hilos_con_tareas(8, 40), 1);
        assert_eq!(hilos_con_tareas(1, 1), 1);
        assert_eq!(hilos_con_tareas(2, 0), 2);
    }
}
