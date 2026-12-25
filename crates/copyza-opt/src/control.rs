// SPDX-License-Identifier: GPL-3.0-or-later

//! Bucle de control con histéresis (`docs/diseno/fase6.md` §5).
//!
//! Un controlador por copia mueve **una palanca cada vez** y mide:
//!
//! 1. **Base**: con los valores actuales, la media del rendimiento
//!    ([`crate::metricas::Tramo::trabajo_s`]) durante una ventana, tras
//!    dejar asentarse la copia.
//! 2. **Prueba**: cambia una palanca un paso (×2 o ÷2, o ±1) y mide otra
//!    ventana.
//! 3. **Juicio**: si mejora al menos un [`Config::umbral`] (5 %) **y** más
//!    que el ruido de las dos medidas (dos errores típicos), se queda y se
//!    sigue en esa dirección. Si no, se vuelve al valor anterior y se prueba
//!    la otra dirección. La palanca que no mejora en ninguna dirección
//!    sin haber mejorado nunca se **desactiva**: vuelve al perfil y no se
//!    toca más en esa copia. La que sí mejoró y ya no mejora más se
//!    **asienta** en su mejor valor; se vuelve a explorar si cambia lo que
//!    limita la copia.
//!
//! La histéresis está en las tres cosas a la vez: el tiempo de asentarse
//! antes de medir, el umbral para aceptar un cambio y la vuelta atrás si
//! no lo supera. Un valor nunca cambia por una muestra suelta.
//!
//! Nada de esto cambia **qué** se copia, solo a qué ritmo: las palancas son
//! hilos, tamaño de bloque, nivel de zstd, tamaño de paquete y flujos.
//!
//! Con batería ([`Controlador::fijar_energia`]) no se prueba nada y las
//! palancas con tope bajan a él; con corriente vuelven a su valor.
//!
//! No mira el reloj: el instante llega con cada muestra, así que se prueba
//! con plantas simuladas.

use std::time::Duration;

use crate::decision::{Decision, IdPalanca, Motivo, RegistroDecisiones};
use crate::energia::EstadoEnergia;
use crate::{Limitante, metricas::PERIODO};

/// Cómo cambia una palanca en cada prueba.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Paso {
    /// Multiplicar o dividir por 2.
    Doble,
    /// Sumar o restar.
    Suma(u64),
}

/// Una palanca: su valor inicial, su rango y su paso.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfigPalanca {
    /// Cuál.
    pub id: IdPalanca,
    /// Valor del perfil.
    pub inicial: u64,
    /// Mínimo.
    pub minimo: u64,
    /// Máximo.
    pub maximo: u64,
    /// Paso.
    pub paso: Paso,
    /// Primera dirección que se prueba (`true`: hacia arriba).
    pub subir_primero: bool,
}

/// Tiempos y umbrales.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Config {
    /// Lo que se espera tras un cambio antes de medir (la cola se
    /// reacomoda, los hilos toman permisos, la caché se vacía).
    pub asentar: Duration,
    /// Lo que dura cada medida.
    pub ventana: Duration,
    /// Lo que se espera al empezar antes de la primera medida: las copias
    /// más cortas acaban con el perfil.
    pub arranque: Duration,
    /// Mejora mínima para aceptar un cambio (0,05 = 5 %).
    pub umbral: f64,
    /// Pruebas fallidas seguidas tras las que una palanca se desactiva (o
    /// se asienta).
    pub max_fallos: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            asentar: Duration::from_millis(750),
            ventana: Duration::from_secs(2),
            arranque: Duration::from_secs(2),
            umbral: 0.05,
            max_fallos: 2,
        }
    }
}

/// Un cambio que hay que aplicar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cambio {
    /// Qué palanca.
    pub palanca: IdPalanca,
    /// Valor nuevo.
    pub valor: u64,
}

/// Estado de una palanca.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EstadoPalanca {
    /// Se prueba cuando le toca.
    Activa,
    /// Mejoró y ya no mejora más: en su mejor valor.
    Asentada,
    /// No mejoró nunca: en el valor del perfil, sin tocar más.
    Desactivada,
}

#[derive(Debug, Clone)]
struct Palanca {
    cfg: ConfigPalanca,
    valor: u64,
    estado: EstadoPalanca,
    subir: bool,
    fallos: u32,
    pruebas: u32,
    mejoras: u32,
    /// Tope con batería.
    tope_bateria: Option<u64>,
    /// Valor de antes de bajar al tope.
    antes_de_bateria: Option<u64>,
}

impl Palanca {
    fn siguiente(&self, subir: bool) -> Option<u64> {
        let v = self.valor;
        let n = match (self.cfg.paso, subir) {
            (Paso::Doble, true) => v.saturating_mul(2),
            (Paso::Doble, false) => v / 2,
            (Paso::Suma(s), true) => v.saturating_add(s),
            (Paso::Suma(s), false) => v.saturating_sub(s),
        };
        let maximo = self
            .tope_bateria
            .map_or(self.cfg.maximo, |t| t.min(self.cfg.maximo));
        let n = n.clamp(self.cfg.minimo, maximo.max(self.cfg.minimo));
        (n != v).then_some(n)
    }
}

/// Media y error típico de una medida.
/// Una prueba se corta antes de acabar su ventana si va claramente peor que
/// la base: con [`MUESTRAS_CORTE`] muestras, más de un [`PERDIDA_CORTE`] por
/// debajo y fuera del ruido. Una prueba fallida cuesta lo que dura, y las
/// que empeoran mucho (la mitad de hilos en un SSD) son las caras: medido
/// en el portátil de desarrollo, −25 a −62 % durante 2,75 s.
const MUESTRAS_CORTE: usize = 4;
/// Ver [`MUESTRAS_CORTE`].
const PERDIDA_CORTE: f64 = 0.2;

#[derive(Debug, Clone, Copy, PartialEq)]
struct Medida {
    media: f64,
    error: f64,
}

#[allow(clippy::cast_precision_loss, reason = "estadística de pocas muestras")]
fn medir(v: &[f64]) -> Option<Medida> {
    if v.len() < 2 {
        return None;
    }
    let n = v.len() as f64;
    let media = v.iter().sum::<f64>() / n;
    let var = v.iter().map(|x| (x - media).powi(2)).sum::<f64>() / (n - 1.0);
    Some(Medida {
        media,
        error: (var / n).sqrt(),
    })
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Fase {
    /// Midiendo la base desde `desde` (incluye el asentarse).
    Base { desde: Duration },
    /// Probando `indice` (con `anterior`) desde `desde`.
    Prueba {
        indice: usize,
        anterior: u64,
        desde: Duration,
        base: Medida,
    },
}

/// Lo que pasa alrededor en cada muestra.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Entorno<'a> {
    /// La copia avanza sin freno ajeno: ni pausada, ni en cola, ni frenada
    /// por el límite o el modo discreto, ni esperando al escaneo. Si no, las
    /// medidas no dicen nada de las palancas y se descartan.
    pub medible: bool,
    /// Lo que limita la copia ahora (para el registro y para volver a
    /// explorar cuando cambia).
    pub cuello: Option<Limitante>,
    /// Palancas que pueden mover lo que limita (vacío: todas).
    pub relevantes: &'a [IdPalanca],
}

/// El bucle de control de una copia.
#[derive(Debug, Clone)]
pub struct Controlador {
    cfg: Config,
    palancas: Vec<Palanca>,
    fase: Fase,
    muestras: Vec<f64>,
    turno: usize,
    cuello: Option<Limitante>,
    bateria: bool,
    registro: RegistroDecisiones,
    ultimo: Option<f64>,
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "rendimientos positivos, muy por debajo de u64::MAX"
)]
fn a_u64(x: f64) -> u64 {
    x.max(0.0) as u64
}

#[allow(clippy::cast_possible_truncation, reason = "ganancia pequeña")]
fn ganancia(base: f64, nuevo: f64) -> f32 {
    if base <= 0.0 {
        0.0
    } else {
        (nuevo / base - 1.0) as f32
    }
}

fn ms(t: Duration) -> u64 {
    u64::try_from(t.as_millis()).unwrap_or(u64::MAX)
}

impl Controlador {
    /// Controlador con las palancas en el valor de su perfil (queda anotado
    /// con motivo `perfil`).
    pub fn nuevo(cfg: Config, palancas: &[ConfigPalanca]) -> Self {
        let mut registro = RegistroDecisiones::nuevo();
        for p in palancas {
            registro.anotar(Decision {
                t_ms: 0,
                palanca: p.id,
                de: None,
                a: p.inicial,
                motivo: Motivo::Perfil,
                rendimiento: None,
            });
        }
        Self {
            cfg,
            palancas: palancas
                .iter()
                .map(|c| Palanca {
                    cfg: *c,
                    valor: c.inicial,
                    estado: if c.minimo >= c.maximo {
                        EstadoPalanca::Desactivada
                    } else {
                        EstadoPalanca::Activa
                    },
                    subir: c.subir_primero,
                    fallos: 0,
                    pruebas: 0,
                    mejoras: 0,
                    tope_bateria: None,
                    antes_de_bateria: None,
                })
                .collect(),
            fase: Fase::Base {
                desde: Duration::ZERO,
            },
            muestras: Vec::new(),
            turno: 0,
            cuello: None,
            bateria: false,
            registro,
            ultimo: None,
        }
    }

    /// Valor actual de una palanca.
    pub fn valor(&self, id: IdPalanca) -> Option<u64> {
        self.palancas
            .iter()
            .find(|p| p.cfg.id == id)
            .map(|p| p.valor)
    }

    /// Estado de una palanca.
    pub fn estado(&self, id: IdPalanca) -> Option<EstadoPalanca> {
        self.palancas
            .iter()
            .find(|p| p.cfg.id == id)
            .map(|p| p.estado)
    }

    /// Decisiones tomadas hasta ahora.
    pub fn registro(&self) -> &RegistroDecisiones {
        &self.registro
    }

    /// Decisiones desde la `desde`-ésima (para emitirlas como eventos).
    pub fn decisiones_desde(&self, desde: usize) -> &[Decision] {
        self.registro.decisiones.get(desde..).unwrap_or_default()
    }

    /// Anota una decisión tomada fuera del bucle (el reparto entre copias, una
    /// comprobación al empezar).
    pub fn registrar(&mut self, d: Decision) {
        self.registro.anotar(d);
    }

    /// Fija el tope con batería de una palanca (con corriente no hay).
    pub fn tope_con_bateria(&mut self, id: IdPalanca, tope: u64) {
        if let Some(p) = self.palancas.iter_mut().find(|p| p.cfg.id == id) {
            p.tope_bateria = Some(tope.max(p.cfg.minimo));
        }
    }

    fn anotar(&mut self, t: Duration, id: IdPalanca, de: u64, a: u64, motivo: Motivo) {
        let rendimiento = self.ultimo.map(a_u64);
        self.registro.anotar(Decision {
            t_ms: ms(t),
            palanca: id,
            de: Some(de),
            a,
            motivo,
            rendimiento,
        });
    }

    /// Cambia a batería o a corriente. Con batería se deja de probar, se
    /// deshace la prueba en curso y las palancas con tope bajan a él; con
    /// corriente vuelven a su valor de antes y se vuelve a medir.
    pub fn fijar_energia(&mut self, t: Duration, energia: EstadoEnergia) -> Vec<Cambio> {
        let mut cambios = Vec::new();
        let bateria = energia.ahorrar().then_some(energia.carga);
        match bateria {
            Some(carga) if !self.bateria => {
                self.bateria = true;
                cambios.extend(self.deshacer_prueba(t));
                for i in 0..self.palancas.len() {
                    let p = &self.palancas[i];
                    let Some(tope) = p.tope_bateria else { continue };
                    if p.valor <= tope {
                        continue;
                    }
                    let (id, de) = (p.cfg.id, p.valor);
                    self.palancas[i].antes_de_bateria = Some(de);
                    self.palancas[i].valor = tope;
                    self.anotar(t, id, de, tope, Motivo::Bateria { porcentaje: carga });
                    cambios.push(Cambio {
                        palanca: id,
                        valor: tope,
                    });
                }
            }
            None if self.bateria => {
                self.bateria = false;
                for i in 0..self.palancas.len() {
                    let p = &self.palancas[i];
                    let Some(antes) = p.antes_de_bateria else {
                        continue;
                    };
                    let (id, de) = (p.cfg.id, p.valor);
                    self.palancas[i].antes_de_bateria = None;
                    self.palancas[i].valor = antes;
                    self.anotar(t, id, de, antes, Motivo::Corriente);
                    cambios.push(Cambio {
                        palanca: id,
                        valor: antes,
                    });
                }
                self.fase = Fase::Base { desde: t };
                self.muestras.clear();
            }
            _ => {}
        }
        cambios
    }

    /// Con batería (no se prueba nada).
    pub fn en_bateria(&self) -> bool {
        self.bateria
    }

    fn deshacer_prueba(&mut self, t: Duration) -> Option<Cambio> {
        let Fase::Prueba {
            indice, anterior, ..
        } = self.fase
        else {
            return None;
        };
        self.fase = Fase::Base { desde: t };
        self.muestras.clear();
        let p = &mut self.palancas[indice];
        p.valor = anterior;
        Some(Cambio {
            palanca: p.cfg.id,
            valor: anterior,
        })
    }

    /// Una muestra del rendimiento (cada [`PERIODO`]) en el instante `t`
    /// desde el inicio de la copia. Devuelve los cambios que hay que
    /// aplicar (las decisiones quedan en el registro).
    pub fn muestra(&mut self, t: Duration, rendimiento: f64, entorno: Entorno<'_>) -> Vec<Cambio> {
        if entorno.cuello != self.cuello {
            self.cuello = entorno.cuello;
            // Otro cuello: las asentadas pueden volver a mejorar.
            for p in &mut self.palancas {
                if p.estado == EstadoPalanca::Asentada {
                    p.estado = EstadoPalanca::Activa;
                    p.fallos = 0;
                }
            }
        }
        if !entorno.medible || self.bateria || t < self.cfg.arranque {
            // Lo medido no vale; la medida en curso empieza de nuevo cuando
            // vuelva a valer (con el asentarse incluido).
            self.muestras.clear();
            match &mut self.fase {
                Fase::Base { desde } | Fase::Prueba { desde, .. } => *desde = t,
            }
            return Vec::new();
        }
        let desde = match self.fase {
            Fase::Base { desde } | Fase::Prueba { desde, .. } => desde,
        };
        let pasado = t.saturating_sub(desde);
        if pasado < self.cfg.asentar {
            return Vec::new();
        }
        self.muestras.push(rendimiento);
        self.ultimo = Some(rendimiento);
        if pasado < self.cfg.asentar + self.cfg.ventana && !self.cortar_prueba() {
            return Vec::new();
        }
        let Some(medida) = medir(&self.muestras) else {
            return Vec::new();
        };
        self.muestras.clear();
        self.ultimo = Some(medida.media);
        match self.fase {
            Fase::Base { .. } => self.probar(t, medida, entorno),
            Fase::Prueba {
                indice,
                anterior,
                base,
                ..
            } => self.juzgar(t, indice, anterior, base, medida, entorno),
        }
    }

    /// `true` si la prueba en curso va tan mal que no hace falta esperar al
    /// final de su ventana (ver [`MUESTRAS_CORTE`]).
    fn cortar_prueba(&self) -> bool {
        let Fase::Prueba { base, .. } = self.fase else {
            return false;
        };
        if self.muestras.len() < MUESTRAS_CORTE {
            return false;
        }
        medir(&self.muestras).is_some_and(|m| {
            let ruido = 2.0 * (base.error.powi(2) + m.error.powi(2)).sqrt();
            m.media < base.media * (1.0 - PERDIDA_CORTE) && base.media - m.media > ruido
        })
    }

    /// Elige la siguiente palanca y la prueba.
    fn probar(&mut self, t: Duration, base: Medida, entorno: Entorno<'_>) -> Vec<Cambio> {
        let n = self.palancas.len();
        for k in 0..n {
            let i = (self.turno + k) % n;
            let p = &self.palancas[i];
            if p.estado != EstadoPalanca::Activa
                || !(entorno.relevantes.is_empty() || entorno.relevantes.contains(&p.cfg.id))
            {
                continue;
            }
            // La dirección que toca; si no se puede, la otra.
            let (subir, nuevo) = match p.siguiente(p.subir) {
                Some(v) => (p.subir, v),
                None => match p.siguiente(!p.subir) {
                    Some(v) => (!p.subir, v),
                    None => continue,
                },
            };
            self.turno = i;
            let p = &mut self.palancas[i];
            let (id, anterior) = (p.cfg.id, p.valor);
            p.subir = subir;
            p.valor = nuevo;
            p.pruebas += 1;
            self.fase = Fase::Prueba {
                indice: i,
                anterior,
                desde: t,
                base,
            };
            self.ultimo = Some(base.media);
            self.anotar(
                t,
                id,
                anterior,
                nuevo,
                Motivo::Prueba {
                    cuello: entorno.cuello,
                },
            );
            return vec![Cambio {
                palanca: id,
                valor: nuevo,
            }];
        }
        // Nada que probar: se sigue midiendo (por si cambia el cuello).
        self.fase = Fase::Base { desde: t };
        Vec::new()
    }

    fn juzgar(
        &mut self,
        t: Duration,
        i: usize,
        anterior: u64,
        base: Medida,
        prueba: Medida,
        entorno: Entorno<'_>,
    ) -> Vec<Cambio> {
        let g = ganancia(base.media, prueba.media);
        let ruido = 2.0 * (base.error.powi(2) + prueba.error.powi(2)).sqrt();
        let mejora = prueba.media - base.media;
        let acepta = f64::from(g) >= self.cfg.umbral && mejora > ruido;
        let id = self.palancas[i].cfg.id;
        let probado = self.palancas[i].valor;
        if acepta {
            let p = &mut self.palancas[i];
            p.fallos = 0;
            p.mejoras += 1;
            self.anotar(t, id, anterior, probado, Motivo::Mejora { ganancia: g });
            // Seguir en la misma dirección desde la nueva base.
            self.fase = Fase::Base { desde: t };
            return self.probar(
                t,
                prueba,
                Entorno {
                    medible: true,
                    ..entorno
                },
            );
        }
        // Vuelta atrás.
        let max_fallos = self.cfg.max_fallos;
        let p = &mut self.palancas[i];
        p.valor = anterior;
        p.fallos += 1;
        p.subir = !p.subir;
        let (fallos, mejoras, pruebas) = (p.fallos, p.mejoras, p.pruebas);
        self.anotar(t, id, probado, anterior, Motivo::SinMejora { ganancia: g });
        if fallos >= max_fallos {
            let p = &mut self.palancas[i];
            if mejoras == 0 {
                p.estado = EstadoPalanca::Desactivada;
                let v = p.valor;
                self.anotar(t, id, v, v, Motivo::Desactivada { pruebas });
            } else {
                p.estado = EstadoPalanca::Asentada;
            }
        }
        // La siguiente palanca, desde una base medida de nuevo (la copia
        // pudo cambiar mientras se probaba).
        self.turno = i + 1;
        self.fase = Fase::Base { desde: t };
        vec![Cambio {
            palanca: id,
            valor: anterior,
        }]
    }
}

/// Muestras por ventana con la configuración por defecto (para quien
/// dimensiona colas de muestras).
pub fn muestras_por_ventana(cfg: &Config) -> usize {
    usize::try_from(cfg.ventana.as_millis() / PERIODO.as_millis().max(1)).unwrap_or(8)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hilos(inicial: u64, maximo: u64) -> ConfigPalanca {
        ConfigPalanca {
            id: IdPalanca::Hilos,
            inicial,
            minimo: 1,
            maximo,
            paso: Paso::Doble,
            subir_primero: false,
        }
    }

    fn bloque() -> ConfigPalanca {
        ConfigPalanca {
            id: IdPalanca::Bloque,
            inicial: 1 << 20,
            minimo: 256 << 10,
            maximo: 16 << 20,
            paso: Paso::Doble,
            subir_primero: true,
        }
    }

    /// Ruido determinista de ±`amplitud` (fracción).
    fn ruido(i: u64, amplitud: f64) -> f64 {
        let x = (i.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 40) as f64 / f64::from(1 << 24);
        1.0 + amplitud * (2.0 * x - 1.0)
    }

    /// Simula `segundos` con una planta `f(hilos, bloque)`; devuelve el
    /// controlador.
    fn simular(c: &mut Controlador, segundos: u64, amplitud: f64, f: impl Fn(u64, u64) -> f64) {
        let paso = PERIODO.as_millis() as u64;
        for k in 0..(segundos * 1000 / paso) {
            let t = Duration::from_millis(k * paso);
            let h = c.valor(IdPalanca::Hilos).unwrap_or(1);
            let b = c.valor(IdPalanca::Bloque).unwrap_or(1 << 20);
            let r = f(h, b) * ruido(k, amplitud);
            c.muestra(
                t,
                r,
                Entorno {
                    medible: true,
                    cuello: Some(Limitante::DiscoDestino),
                    relevantes: &[],
                },
            );
        }
    }

    #[test]
    fn una_palanca_que_no_mejora_se_desactiva_sola() {
        let mut c = Controlador::nuevo(Config::default(), &[hilos(8, 8), bloque()]);
        // La velocidad no depende de nada.
        simular(&mut c, 60, 0.03, |_, _| 500e6);
        assert_eq!(c.valor(IdPalanca::Hilos), Some(8));
        assert_eq!(c.valor(IdPalanca::Bloque), Some(1 << 20));
        assert_eq!(c.estado(IdPalanca::Hilos), Some(EstadoPalanca::Desactivada));
        assert_eq!(
            c.estado(IdPalanca::Bloque),
            Some(EstadoPalanca::Desactivada)
        );
        let d = &c.registro().decisiones;
        assert!(
            d.iter()
                .any(|d| matches!(d.motivo, Motivo::Desactivada { .. }))
        );
    }

    #[test]
    fn sube_el_bloque_si_mejora_y_se_asienta_en_el_mejor() {
        let mut c = Controlador::nuevo(Config::default(), &[bloque()]);
        // Mejor con 4 MiB; más allá empeora.
        simular(&mut c, 60, 0.02, |_, b| {
            let mib = (b >> 20).max(1) as f64;
            let x = mib.log2();
            300e6 * (1.0 + 0.4 * x - 0.1 * x * x).max(0.1)
        });
        assert_eq!(c.valor(IdPalanca::Bloque), Some(4 << 20));
        assert_eq!(c.estado(IdPalanca::Bloque), Some(EstadoPalanca::Asentada));
    }

    #[test]
    fn baja_los_hilos_en_un_disco_que_se_atasca() {
        let mut c = Controlador::nuevo(Config::default(), &[hilos(8, 8)]);
        // Un HDD: con más hilos, más búsquedas.
        simular(&mut c, 60, 0.02, |h, _| {
            150e6 / (1.0 + 0.15 * (h as f64 - 1.0))
        });
        assert_eq!(c.valor(IdPalanca::Hilos), Some(1));
    }

    #[test]
    fn una_prueba_que_hunde_la_velocidad_se_corta_antes() {
        let mut c = Controlador::nuevo(Config::default(), &[hilos(8, 8)]);
        // Con menos hilos, la mitad de velocidad (un SSD que quiere cola).
        simular(&mut c, 12, 0.02, |h, _| 100e6 * (h as f64 / 8.0));
        let d = &c.registro().decisiones;
        let prueba = d
            .iter()
            .find(|d| matches!(d.motivo, Motivo::Prueba { .. }))
            .map(|d| d.t_ms);
        let vuelta = d
            .iter()
            .find(|d| matches!(d.motivo, Motivo::SinMejora { .. }))
            .map(|d| d.t_ms);
        let (Some(p), Some(v)) = (prueba, vuelta) else {
            panic!("{d:?}");
        };
        // Asentarse (750 ms) y cuatro muestras, no la ventana entera (2 s).
        assert!(v - p <= 1750, "{p} → {v}");
        assert_eq!(c.valor(IdPalanca::Hilos), Some(8));
    }

    #[test]
    fn el_ruido_no_mueve_nada() {
        // ±20 % de ruido sin efecto de las palancas: nada se queda cambiado.
        let mut c = Controlador::nuevo(Config::default(), &[hilos(8, 8), bloque()]);
        simular(&mut c, 120, 0.2, |_, _| 100e6);
        assert_eq!(c.valor(IdPalanca::Hilos), Some(8));
        assert_eq!(c.valor(IdPalanca::Bloque), Some(1 << 20));
        assert!(
            !c.registro()
                .decisiones
                .iter()
                .any(|d| matches!(d.motivo, Motivo::Mejora { .. }))
        );
    }

    #[test]
    fn una_copia_corta_acaba_con_el_perfil() {
        let mut c = Controlador::nuevo(Config::default(), &[hilos(8, 8), bloque()]);
        simular(&mut c, 2, 0.0, |h, _| 1e6 * h as f64);
        assert_eq!(c.registro().decisiones.len(), 2, "solo las del perfil");
    }

    #[test]
    fn sin_medidas_validas_no_decide() {
        let mut c = Controlador::nuevo(Config::default(), &[hilos(8, 8)]);
        for k in 0..400u64 {
            let t = Duration::from_millis(k * 250);
            let cambios = c.muestra(
                t,
                1e6,
                Entorno {
                    medible: false,
                    cuello: Some(Limitante::Limite),
                    relevantes: &[],
                },
            );
            assert!(cambios.is_empty());
        }
        assert_eq!(c.registro().decisiones.len(), 1);
    }

    #[test]
    fn con_bateria_baja_al_tope_y_vuelve_con_corriente() {
        let mut c = Controlador::nuevo(Config::default(), &[hilos(8, 8), bloque()]);
        c.tope_con_bateria(IdPalanca::Hilos, 2);
        let t = Duration::from_secs;
        let cambios = c.fijar_energia(
            t(1),
            EstadoEnergia {
                en_bateria: true,
                carga: Some(40),
                ahorro: false,
            },
        );
        assert_eq!(
            cambios,
            vec![Cambio {
                palanca: IdPalanca::Hilos,
                valor: 2
            }]
        );
        assert!(c.en_bateria());
        // Con batería no se prueba nada.
        simular(&mut c, 30, 0.0, |h, _| 1e6 * h as f64);
        assert_eq!(c.valor(IdPalanca::Hilos), Some(2));
        assert!(
            c.registro()
                .decisiones
                .iter()
                .all(|d| !matches!(d.motivo, Motivo::Prueba { .. }))
        );
        let cambios = c.fijar_energia(t(40), EstadoEnergia::default());
        assert_eq!(
            cambios,
            vec![Cambio {
                palanca: IdPalanca::Hilos,
                valor: 8
            }]
        );
        let motivos: Vec<_> = c.registro().decisiones.iter().map(|d| d.motivo).collect();
        assert!(motivos.contains(&Motivo::Bateria {
            porcentaje: Some(40)
        }));
        assert!(motivos.contains(&Motivo::Corriente));
    }

    #[test]
    fn solo_prueba_las_relevantes() {
        let mut c = Controlador::nuevo(Config::default(), &[hilos(8, 8), bloque()]);
        for k in 0..240u64 {
            let t = Duration::from_millis(k * 250);
            c.muestra(
                t,
                1e8,
                Entorno {
                    medible: true,
                    cuello: Some(Limitante::PorFichero),
                    relevantes: &[IdPalanca::Hilos],
                },
            );
        }
        assert!(
            c.registro()
                .decisiones
                .iter()
                .all(|d| d.palanca == IdPalanca::Hilos || d.motivo == Motivo::Perfil)
        );
    }
}
