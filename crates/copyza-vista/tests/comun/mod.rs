// SPDX-License-Identifier: GPL-3.0-or-later

//! Ayudas para construir eventos y tareas de prueba.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use copyza_core::pruebas::{BackendStd, SistemaStd};
use copyza_core::{
    CuerpoEvento, DatosLado, Destino, ErrorCopia, EstadoTarea, Etapa, Evento, Fase, IdConflicto,
    Informe, MetricasMotor, Motor, Opciones, Operacion, Peticion, PoliticaReintentos, Progreso,
    Resultado, ResumenAcciones, RutaEvento, TipoError, VERSION_EVENTOS,
};

pub fn ev(seq: u64, ms: u64, cuerpo: CuerpoEvento) -> Evento {
    Evento {
        v: VERSION_EVENTOS,
        seq,
        ms,
        cuerpo,
    }
}

pub fn r(s: &str) -> RutaEvento {
    RutaEvento(PathBuf::from(s))
}

pub fn progreso(bytes_hechos: u64, bytes_total: u64, velocidad: u64) -> CuerpoEvento {
    CuerpoEvento::Progreso(Progreso {
        capacidad_lectura: None,
        capacidad_escritura: None,
        coste_por_fichero: None,
        reparto: Vec::new(),
        fase: Fase::Copiando,
        bytes_hechos,
        bytes_total,
        ficheros_hechos: bytes_hechos / 100,
        ficheros_total: bytes_total / 100,
        total_definitivo: true,
        bytes_verificados: 0,
        velocidad,
        restante_s: Some(bytes_total.saturating_sub(bytes_hechos) / velocidad.max(1)),
        restante_minimo_s: None,
        limita: None,
        fichero_actual: Some(r(&format!("/o/f{bytes_hechos}"))),
        errores: 0,
        conflictos_pendientes: 0,
        motor: MetricasMotor::default(),
    })
}

pub fn error(n: u64) -> CuerpoEvento {
    CuerpoEvento::Error {
        error: ErrorCopia::nuevo(
            Etapa::Copia,
            TipoError::EnUso,
            PathBuf::from(format!("/o/e{n}")),
            Some(PathBuf::from(format!("/d/e{n}"))),
            "ocupado",
            1,
        ),
    }
}

pub fn conflicto(id: u64) -> CuerpoEvento {
    CuerpoEvento::ConflictoPendiente {
        id: IdConflicto(id),
        ruta: r(&format!("/o/c{id}")),
        destino: r(&format!("/d/c{id}")),
        origen: DatosLado {
            tamano: 10,
            modificado_ms: Some(2),
        },
        existente: DatosLado {
            tamano: 20,
            modificado_ms: Some(1),
        },
    }
}

pub fn estado(e: EstadoTarea) -> CuerpoEvento {
    CuerpoEvento::Estado {
        estado: e,
        disco: None,
    }
}

pub fn fin() -> CuerpoEvento {
    CuerpoEvento::Fin(Informe {
        id_tarea: "0000000000000001".to_owned(),
        resultado: Resultado::Completada,
        estado: EstadoTarea::Terminada,
        inicio_ms: 0,
        duracion_ms: 1000,
        ficheros: 1,
        bytes: 100,
        bytes_verificados: 100,
        velocidad_media: 100,
        acciones: ResumenAcciones::default(),
        avisos: 0,
        errores: Vec::new(),
    })
}

/// Un árbol pequeño con `n` ficheros de `tamano` bytes.
pub fn sembrar(dir: &Path, n: usize, tamano: usize) {
    std::fs::create_dir_all(dir.join("sub")).expect("carpeta");
    for i in 0..n {
        let datos: Vec<u8> = (0..tamano).map(|j| ((i * 31 + j) % 251) as u8).collect();
        let sitio = if i % 2 == 0 {
            dir.join(format!("f{i}.bin"))
        } else {
            dir.join("sub").join(format!("f{i}.bin"))
        };
        std::fs::write(sitio, datos).expect("escribir");
    }
}

/// Motor con los dobles de `copyza_core::pruebas` (sin detectar discos ni
/// tomar cerrojos de verdad).
pub fn motor() -> Motor {
    Motor::con(Arc::new(BackendStd::nuevo()), Arc::new(SistemaStd::nuevo()))
}

pub fn peticion(origen: &Path, destino: &Path, diarios: &Path) -> Peticion {
    Peticion {
        operacion: Operacion::Copiar,
        origenes: vec![origen.to_path_buf()],
        destino: Destino::Carpeta(destino.to_path_buf()),
        opciones: Opciones {
            carpeta_diarios: Some(diarios.to_path_buf()),
            reintentos: PoliticaReintentos {
                intentos: 3,
                espera_inicial_ms: 5,
            },
            intervalo_progreso_ms: 20,
            ..Opciones::default()
        },
    }
}
