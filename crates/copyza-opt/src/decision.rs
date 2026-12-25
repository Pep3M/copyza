// SPDX-License-Identifier: GPL-3.0-or-later

//! Registro de decisiones del optimizador con su motivo (nivel 3) y su
//! exportación a JSON (`docs/diseno/fase6.md` §8).
//!
//! Cada cambio de una palanca queda anotado con el valor de antes, el de
//! después, el motivo (un código, nunca un texto en español: la interfaz
//! compone la frase en su idioma) y el rendimiento medido. El motor las
//! emite como eventos `ajuste` y el registro de la copia (R2) las guarda.

use serde::{Deserialize, Serialize};

use crate::Limitante;

/// Una palanca del optimizador.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum IdPalanca {
    /// Ejecutores a la vez.
    Hilos,
    /// Tamaño de bloque de lectura y escritura (bytes).
    Bloque,
    /// Nivel de zstd (0: sin comprimir).
    NivelZstd,
    /// Tamaño de los paquetes de ficheros pequeños (bytes).
    Paquete,
    /// Flujos de datos por los que se reparten los paquetes.
    Flujos,
    /// Diccionario zstd entrenado (1: en uso, 0: no).
    Diccionario,
    /// Temporal sin nombre (`O_TMPFILE`) para los ficheros pequeños (1: en
    /// uso, 0: no).
    TemporalSinNombre,
}

/// Por qué cambió una palanca.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "tipo", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Motivo {
    /// Valor inicial del perfil del hardware.
    Perfil,
    /// Se prueba un valor nuevo para medir si mejora.
    Prueba {
        /// Lo que frenaba la copia al probar.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cuello: Option<Limitante>,
    },
    /// El valor probado mejora el rendimiento y se queda.
    Mejora {
        /// Ganancia medida (0,12 = un 12 % más).
        ganancia: f32,
    },
    /// El valor probado no mejora lo suficiente: se vuelve al anterior.
    SinMejora {
        /// Ganancia medida (negativa si empeoró).
        ganancia: f32,
    },
    /// La palanca no mejoró en ninguna dirección: se queda en el valor del
    /// perfil y no se vuelve a tocar en esta copia.
    Desactivada {
        /// Pruebas hechas.
        pruebas: u32,
    },
    /// Con batería: menos hilos y menos CPU.
    Bateria {
        /// Carga, si se sabe.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        porcentaje: Option<u8>,
    },
    /// De vuelta a la corriente: se recupera el valor de antes.
    Corriente,
    /// Muchas copias a la vez en el proceso: se reparte el presupuesto de
    /// hilos y búferes.
    Presupuesto {
        /// Copias a la vez.
        tareas: u32,
    },
    /// La comprobación de la palanca (una medida al empezar) dice que no
    /// compensa aquí.
    NoCompensa,
}

/// Una decisión.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Decision {
    /// Milisegundos desde el inicio de la copia.
    pub t_ms: u64,
    /// Qué palanca.
    pub palanca: IdPalanca,
    /// Valor de antes (`None` en la primera, la del perfil).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub de: Option<u64>,
    /// Valor nuevo.
    pub a: u64,
    /// Por qué.
    pub motivo: Motivo,
    /// Rendimiento medido justo antes de decidir (bytes/s equivalentes,
    /// [`crate::metricas::Tramo::trabajo_s`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rendimiento: Option<u64>,
}

/// Decisiones guardadas como mucho por copia (las primeras: después se
/// cuentan las que no caben).
pub const MAX_DECISIONES: usize = 1000;

/// Registro acotado de decisiones.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RegistroDecisiones {
    /// Las decisiones, en orden.
    pub decisiones: Vec<Decision>,
    /// Las que no cupieron.
    #[serde(default, skip_serializing_if = "es_cero")]
    pub omitidas: u64,
}

fn es_cero(n: &u64) -> bool {
    *n == 0
}

impl RegistroDecisiones {
    /// Registro vacío.
    pub fn nuevo() -> Self {
        Self::default()
    }

    /// `true` si no hay ninguna.
    pub fn es_vacio(&self) -> bool {
        self.decisiones.is_empty() && self.omitidas == 0
    }

    /// Anota una decisión.
    pub fn anotar(&mut self, d: Decision) {
        if self.decisiones.len() < MAX_DECISIONES {
            self.decisiones.push(d);
        } else {
            self.omitidas += 1;
        }
    }

    /// JSON estable (`{"decisiones":[…]}`), para exportar.
    pub fn a_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_de_ida_y_vuelta() {
        let mut r = RegistroDecisiones::nuevo();
        r.anotar(Decision {
            t_ms: 0,
            palanca: IdPalanca::Hilos,
            de: None,
            a: 8,
            motivo: Motivo::Perfil,
            rendimiento: None,
        });
        r.anotar(Decision {
            t_ms: 2250,
            palanca: IdPalanca::Hilos,
            de: Some(8),
            a: 4,
            motivo: Motivo::Prueba {
                cuello: Some(Limitante::DiscoDestino),
            },
            rendimiento: Some(400_000_000),
        });
        r.anotar(Decision {
            t_ms: 5000,
            palanca: IdPalanca::Hilos,
            de: Some(4),
            a: 8,
            motivo: Motivo::SinMejora { ganancia: -0.25 },
            rendimiento: Some(300_000_000),
        });
        let j = r.a_json();
        assert!(j.contains("\"palanca\": \"hilos\""), "{j}");
        assert!(j.contains("\"tipo\": \"sin_mejora\""), "{j}");
        assert!(j.contains("\"cuello\": \"disco_destino\""), "{j}");
        assert!(!j.contains("omitidas"), "{j}");
        let r2: RegistroDecisiones = serde_json::from_str(&j).unwrap();
        assert_eq!(r, r2);
    }

    #[test]
    fn tiene_tope() {
        let mut r = RegistroDecisiones::nuevo();
        for i in 0..(MAX_DECISIONES as u64 + 5) {
            r.anotar(Decision {
                t_ms: i,
                palanca: IdPalanca::Bloque,
                de: Some(1),
                a: 2,
                motivo: Motivo::Corriente,
                rendimiento: None,
            });
        }
        assert_eq!(r.decisiones.len(), MAX_DECISIONES);
        assert_eq!(r.omitidas, 5);
    }
}
