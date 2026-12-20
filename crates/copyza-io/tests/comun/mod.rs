// SPDX-License-Identifier: GPL-3.0-or-later

//! Utilidades compartidas por los tests de copyza-io.

#![allow(dead_code)]

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use copyza_io::{Control, ErrorIo, Hecho, IdTrabajo, InformeMetadatos, Observador};

/// Bytes pseudoaleatorios deterministas (xorshift), para que un error de
/// desplazamiento no pase desapercibido como con un patrón repetido.
pub fn datos(longitud: usize, semilla: u64) -> Vec<u8> {
    let mut x = semilla | 1;
    (0..longitud)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        })
        .collect()
}

/// Escribe un fichero con `longitud` bytes de [`datos`].
pub fn fichero(ruta: &Path, longitud: usize, semilla: u64) -> Vec<u8> {
    let d = datos(longitud, semilla);
    fs::write(ruta, &d).expect("escribir el origen");
    d
}

/// Qué recibió el observador de un trabajo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Suceso {
    /// `trozo(desplazamiento, longitud)`.
    Trozo(u64, u64),
    /// `hueco(desplazamiento, longitud)`.
    Hueco(u64, u64),
}

/// Observador que lo apunta todo y comprueba las reglas del contrato: orden,
/// sin solapes y un solo `terminado` por trabajo.
#[derive(Default)]
pub struct Registro {
    /// Sucesos por trabajo, en orden.
    pub sucesos: HashMap<IdTrabajo, Vec<Suceso>>,
    /// Contenido reconstruido (huecos como ceros) si `guardar_contenido`.
    pub contenido: HashMap<IdTrabajo, Vec<u8>>,
    /// Resultado de cada trabajo.
    pub resultados: HashMap<IdTrabajo, Result<Hecho, ErrorIo>>,
    /// Metadatos que el backend dice haber aplicado, por trabajo.
    pub metadatos: HashMap<IdTrabajo, InformeMetadatos>,
    /// Guardar los bytes recibidos.
    pub guardar_contenido: bool,
    /// Pedir `Cancelar` cuando se hayan recibido tantos trozos.
    pub cancelar_tras: Option<usize>,
    /// Se llama en cada trozo (antes de responder).
    pub al_recibir: Option<Box<dyn FnMut(u64)>>,
    cubierto: HashMap<IdTrabajo, u64>,
    trozos: usize,
}

impl Registro {
    pub fn con_contenido() -> Self {
        Self {
            guardar_contenido: true,
            ..Self::default()
        }
    }

    fn avanzar(&mut self, id: IdTrabajo, desplazamiento: u64, longitud: u64) {
        let cubierto = self.cubierto.entry(id).or_default();
        assert_eq!(
            *cubierto, desplazamiento,
            "los trozos tienen que llegar en orden y sin solapes"
        );
        *cubierto += longitud;
    }

    /// Bytes cubiertos (trozos + huecos) de un trabajo.
    pub fn cubierto(&self, id: IdTrabajo) -> u64 {
        self.cubierto.get(&id).copied().unwrap_or(0)
    }

    /// Resultado de un trabajo (exactamente uno).
    pub fn resultado(&mut self, id: IdTrabajo) -> Result<Hecho, ErrorIo> {
        self.resultados
            .remove(&id)
            .expect("cada trabajo termina con una llamada a terminado")
    }
}

impl Observador for Registro {
    fn trozo(&mut self, id: IdTrabajo, desplazamiento: u64, datos: &[u8]) -> Control {
        assert!(!datos.is_empty(), "un trozo vacío no aporta nada");
        self.avanzar(id, desplazamiento, datos.len() as u64);
        self.sucesos
            .entry(id)
            .or_default()
            .push(Suceso::Trozo(desplazamiento, datos.len() as u64));
        if self.guardar_contenido {
            self.contenido
                .entry(id)
                .or_default()
                .extend_from_slice(datos);
        }
        self.trozos += 1;
        if let Some(f) = self.al_recibir.as_mut() {
            f(desplazamiento);
        }
        match self.cancelar_tras {
            Some(n) if self.trozos >= n => Control::Cancelar,
            _ => Control::Seguir,
        }
    }

    fn hueco(&mut self, id: IdTrabajo, desplazamiento: u64, longitud: u64) -> Control {
        assert!(longitud > 0, "un hueco vacío no aporta nada");
        self.avanzar(id, desplazamiento, longitud);
        self.sucesos
            .entry(id)
            .or_default()
            .push(Suceso::Hueco(desplazamiento, longitud));
        if self.guardar_contenido {
            let c = self.contenido.entry(id).or_default();
            c.resize(c.len() + longitud as usize, 0);
        }
        Control::Seguir
    }

    fn metadatos(&mut self, id: IdTrabajo, informe: InformeMetadatos) {
        assert!(
            !self.resultados.contains_key(&id),
            "los metadatos llegan antes de terminado"
        );
        let anterior = self.metadatos.insert(id, informe);
        assert!(anterior.is_none(), "metadatos dos veces para {id:?}");
    }

    fn terminado(&mut self, id: IdTrabajo, resultado: Result<Hecho, ErrorIo>) {
        let anterior = self.resultados.insert(id, resultado);
        assert!(anterior.is_none(), "terminado dos veces para {id:?}");
    }
}

/// Avisa de que un test se salta por el entorno (nunca falla por eso).
pub fn saltar(motivo: &str) {
    eprintln!("SALTADO: {motivo}");
}
