// SPDX-License-Identifier: GPL-3.0-or-later

//! Estimador del tiempo restante (`docs/diseno/fase3.md`, §3.1). Es puro:
//! recibe el instante (desde el inicio de la tarea, sin reloj propio) y los
//! contadores de un `progreso`, así que se puede probar con trazas
//! sintéticas y reproducir con trazas grabadas con `copyza cp --json`
//! (`copyza-bench estimacion`).
//!
//! Tres piezas:
//!
//! 1. **Modelo**: lo que queda tarda `a · bytes_restantes + b ·
//!    ficheros_restantes`. Con ficheros grandes manda `a` (s/byte); con
//!    pequeños, `b` (s/fichero); los clonados y renombrados, que mueven
//!    bytes gratis, caen en `b`. `a` y `b` se ajustan por mínimos cuadrados
//!    no negativos sobre incrementos de 1 s de tiempo activo, con olvido
//!    exponencial (vida media de 20 s). Si los tres últimos incrementos se
//!    salen del modelo por el mismo lado (un escalón de velocidad, la caché
//!    SLC agotada), se olvida casi todo lo anterior: sin eso, con 20 s de
//!    vida media, un escalón tardaría más de medio minuto en verse.
//! 2. **Estabilizado**: el valor publicado baja un segundo por segundo. Solo
//!    se corrige si la estimación del modelo se aleja más de un 10 % durante
//!    3 s seguidos (5 s si es más del doble o menos de la mitad), y entonces
//!    se acerca a ella un 30 % por segundo, sin multiplicarse ni dividirse por
//!    más de 1,5 en un segundo.
//! 3. **Honesto**: nada hasta tener 3 s de datos (o el 2 % hecho, con al
//!    menos un incremento) y un ajuste con coeficiente de variación ≤ 0,5.
//!    Una vez mostrado no se esconde por una muestra mala. Mientras la tarea
//!    no avanza (pausa, cola, sin espacio, esperando decisiones) no hay
//!    cuenta atrás: no se publica nada y ese tiempo no entra en el ajuste.
//!
//! La verificación no tiene término propio: los ficheros solo cuentan como
//! hechos al confirmarse en el diario, ya verificados, así que el tramo final
//! en el que solo se verifica lo cubre `b`.

use std::time::Duration;

/// Vida media del olvido, en segundos de tiempo activo.
const VIDA_MEDIA_S: f64 = 20.0;
/// Duración de cada incremento del ajuste.
const INCREMENTO_S: f64 = 1.0;
/// Datos mínimos antes de publicar nada (salvo con el 2 % hecho).
const DATOS_MINIMOS_S: f64 = 3.0;
/// Fracción hecha que basta para publicar antes de los 3 s.
const FRACCION_MINIMA: f64 = 0.02;
/// Coeficiente de variación máximo del ajuste para publicar por primera vez.
const CV_MAXIMO: f64 = 0.5;
/// Desviación que se tolera sin corregir.
const TOLERANCIA: f64 = 0.10;
/// Una vez corrigiendo, se sigue hasta quedar a esta distancia.
const TOLERANCIA_FIN: f64 = 0.03;
/// Tiempo seguido fuera de la tolerancia antes de corregir.
const ESPERA_CORREGIR_S: f64 = 3.0;
/// Igual, para un cambio de más del doble.
const ESPERA_CORREGIR_GRANDE_S: f64 = 5.0;
/// Fracción de la diferencia que se corrige por segundo.
const CORRECCION_POR_S: f64 = 0.30;
/// Lo que más puede crecer o menguar el valor publicado en un segundo, aparte
/// de la cuenta atrás.
const MAX_FACTOR_POR_S: f64 = 1.5;
/// Razón observado/previsto a partir de la cual un incremento «se sale».
const SALIDA_ARRIBA: f64 = 1.3;
const SALIDA_ABAJO: f64 = 1.0 / 1.3;
/// Lo que queda del pasado tras detectar un cambio de régimen.
const OLVIDO_CAMBIO: f64 = 0.01;
/// Escala de los bytes en el ajuste (MiB), para que las sumas no pierdan
/// precisión.
const ESCALA_BYTES: f64 = 1024.0 * 1024.0;

/// Lo que el estimador necesita de un `progreso` (un subconjunto de
/// [`crate::Progreso`] más si la tarea avanza).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EntradaEstimador {
    /// Bytes hechos.
    pub bytes_hechos: u64,
    /// Bytes conocidos.
    pub bytes_total: u64,
    /// Ficheros hechos.
    pub ficheros_hechos: u64,
    /// Ficheros conocidos.
    pub ficheros_total: u64,
    /// `true` con el escaneo terminado.
    pub total_definitivo: bool,
    /// `false` si la tarea no avanza por algo ajeno a la copia: pausa, cola,
    /// sin espacio o esperando decisiones.
    pub activa: bool,
}

impl EntradaEstimador {
    /// Desde un evento `progreso` y el último `estado` visto.
    pub fn de_progreso(p: &crate::Progreso, estado: crate::EstadoTarea) -> Self {
        Self {
            bytes_hechos: p.bytes_hechos,
            bytes_total: p.bytes_total,
            ficheros_hechos: p.ficheros_hechos,
            ficheros_total: p.ficheros_total,
            total_definitivo: p.total_definitivo,
            activa: estado == crate::EstadoTarea::EnCurso,
        }
    }

    fn fraccion(&self) -> f64 {
        let fb = frac(self.bytes_hechos, self.bytes_total);
        let ff = frac(self.ficheros_hechos, self.ficheros_total);
        fb.max(ff)
    }
}

#[allow(clippy::cast_precision_loss, reason = "basta con aproximar")]
fn frac(hecho: u64, total: u64) -> f64 {
    if total == 0 {
        0.0
    } else {
        hecho as f64 / total as f64
    }
}

/// Lo que se publica en `progreso`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Estimacion {
    /// Segundos restantes, con el escaneo terminado.
    pub restante_s: Option<u64>,
    /// Cota inferior mientras el escaneo sigue.
    pub restante_minimo_s: Option<u64>,
}

/// Sumas del ajuste por mínimos cuadrados ponderados de
/// `Δt = a · Δbytes + b · Δficheros`.
#[derive(Debug, Clone, Copy, Default)]
struct Sumas {
    w: f64,
    bb: f64,
    bf: f64,
    ff: f64,
    bt: f64,
    ft: f64,
    tt: f64,
    t: f64,
    /// Tiempo con datos (s), sin olvido.
    datos_s: f64,
}

impl Sumas {
    fn olvidar(&mut self, factor: f64) {
        self.w *= factor;
        self.bb *= factor;
        self.bf *= factor;
        self.ff *= factor;
        self.bt *= factor;
        self.ft *= factor;
        self.tt *= factor;
        self.t *= factor;
    }

    fn sumar(&mut self, b: f64, f: f64, t: f64) {
        self.w += 1.0;
        self.bb += b * b;
        self.bf += b * f;
        self.ff += f * f;
        self.bt += b * t;
        self.ft += f * t;
        self.tt += t * t;
        self.t += t;
        self.datos_s += t;
    }

    /// Error cuadrático de `(a, b)`.
    fn sse(&self, a: f64, b: f64) -> f64 {
        (self.tt - 2.0 * (a * self.bt + b * self.ft)
            + a * a * self.bb
            + 2.0 * a * b * self.bf
            + b * b * self.ff)
            .max(0.0)
    }

    /// Mejor `(a, b)` con `a, b ≥ 0`, y su coeficiente de variación.
    fn ajustar(&self) -> Option<(f64, f64, f64)> {
        if self.w <= 0.0 || self.t <= 0.0 {
            return None;
        }
        let mut candidatos: Vec<(f64, f64)> = Vec::with_capacity(3);
        // Un poco de regularización: con ficheros de tamaño parecido, bytes
        // y ficheros son casi proporcionales y el sistema queda mal
        // condicionado (cualquier punto de la recta predice lo mismo).
        let r = 1e-9 * (self.bb + self.ff).max(1e-12);
        let det = (self.bb + r) * (self.ff + r) - self.bf * self.bf;
        if det > 0.0 {
            let a = (self.bt * (self.ff + r) - self.ft * self.bf) / det;
            let b = (self.ft * (self.bb + r) - self.bt * self.bf) / det;
            if a >= 0.0 && b >= 0.0 {
                candidatos.push((a, b));
            }
        }
        if self.bb > 0.0 {
            candidatos.push(((self.bt / self.bb).max(0.0), 0.0));
        }
        if self.ff > 0.0 {
            candidatos.push((0.0, (self.ft / self.ff).max(0.0)));
        }
        let (a, b) = candidatos
            .into_iter()
            .min_by(|x, y| self.sse(x.0, x.1).total_cmp(&self.sse(y.0, y.1)))?;
        let media = self.t / self.w;
        let cv = (self.sse(a, b) / self.w).sqrt() / media.max(1e-9);
        Some((a, b, cv))
    }
}

/// Estimador del tiempo restante de una tarea. Ver el módulo.
#[derive(Debug, Clone, Default)]
pub struct Estimador {
    /// Última muestra: instante (s) y contadores.
    ultima: Option<(f64, EntradaEstimador)>,
    /// Incremento en curso: bytes, ficheros y tiempo activo.
    pendiente: (f64, f64, f64),
    sumas: Sumas,
    /// Razones observado/previsto de los últimos incrementos.
    razones: [f64; 3],
    n_razones: usize,
    /// Valor publicado (s) y si ya se mostró alguna vez.
    publicado: Option<f64>,
    /// Desde cuándo (tiempo activo acumulado, s) la estimación se sale de
    /// la tolerancia, y si es un cambio grande.
    fuera_desde: Option<f64>,
    /// Corrigiendo hacia el modelo (hasta quedar a [`TOLERANCIA_FIN`]).
    corrigiendo: bool,
    /// Tiempo activo acumulado (s).
    activo_s: f64,
    /// Última estimación del modelo sin estabilizar (s).
    modelo: Option<f64>,
}

impl Estimador {
    /// Sin datos.
    pub fn nuevo() -> Self {
        Self::default()
    }

    /// Lo que dijo el modelo en la última muestra, sin estabilizar ni
    /// redondear (para medir el estimador).
    pub fn modelo_s(&self) -> Option<f64> {
        self.modelo
    }

    /// Añade la muestra del instante `t` (desde el inicio de la tarea) y
    /// devuelve lo que hay que publicar.
    pub fn muestra(&mut self, t: Duration, e: &EntradaEstimador) -> Estimacion {
        let t = t.as_secs_f64();
        let dt = match self.ultima {
            Some((t0, previa)) if previa.activa && e.activa && t > t0 => t - t0,
            _ => 0.0,
        };
        if let Some((_, previa)) = self.ultima
            && dt > 0.0
        {
            #[allow(clippy::cast_precision_loss, reason = "basta con aproximar")]
            {
                self.pendiente.0 +=
                    e.bytes_hechos.saturating_sub(previa.bytes_hechos) as f64 / ESCALA_BYTES;
                self.pendiente.1 += e.ficheros_hechos.saturating_sub(previa.ficheros_hechos) as f64;
            }
            self.pendiente.2 += dt;
            if self.pendiente.2 >= INCREMENTO_S {
                self.incremento();
            }
        }
        self.ultima = Some((t, *e));
        if !e.activa {
            // Sin cuenta atrás mientras no avanza; el valor se conserva.
            self.fuera_desde = None;
            self.corrigiendo = false;
            return Estimacion::default();
        }
        self.activo_s += dt;
        // Cuenta atrás solo con el total conocido: mientras se escanea, la
        // cota inferior crece con lo que aparece.
        if e.total_definitivo
            && let Some(p) = &mut self.publicado
        {
            *p = (*p - dt).max(0.0);
        }
        let Some((a, b, cv)) = self.sumas.ajustar() else {
            return self.publicar();
        };
        #[allow(clippy::cast_precision_loss, reason = "basta con aproximar")]
        let modelo = a * (e.bytes_total.saturating_sub(e.bytes_hechos) as f64 / ESCALA_BYTES)
            + b * e.ficheros_total.saturating_sub(e.ficheros_hechos) as f64;
        self.modelo = Some(modelo);
        match self.publicado {
            None => {
                let datos = self.sumas.datos_s;
                let basta = datos >= DATOS_MINIMOS_S
                    || (datos >= INCREMENTO_S && e.fraccion() >= FRACCION_MINIMA);
                if basta && cv <= CV_MAXIMO {
                    self.publicado = Some(modelo);
                }
            }
            Some(p) => self.corregir(p, modelo, dt),
        }
        self.publicar()
    }

    fn publicar(&self) -> Estimacion {
        let Some(p) = self.publicado else {
            return Estimacion::default();
        };
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "≥ 0"
        )]
        let s = Some(p.ceil() as u64);
        match self.ultima {
            Some((_, e)) if e.total_definitivo => Estimacion {
                restante_s: s,
                restante_minimo_s: None,
            },
            _ => Estimacion {
                restante_s: None,
                restante_minimo_s: s,
            },
        }
    }

    /// Acerca el valor publicado `p` al del modelo si lleva tiempo lejos.
    fn corregir(&mut self, p: f64, modelo: f64, dt: f64) {
        let base = p.max(1.0);
        let desviacion = (modelo - p).abs() / base;
        let tolerancia = if self.corrigiendo {
            TOLERANCIA_FIN
        } else {
            TOLERANCIA
        };
        if desviacion <= tolerancia {
            self.fuera_desde = None;
            self.corrigiendo = false;
            return;
        }
        if !self.corrigiendo {
            let desde = *self.fuera_desde.get_or_insert(self.activo_s);
            let grande = modelo > 2.0 * base || modelo < base / 2.0;
            let espera = if grande {
                ESPERA_CORREGIR_GRANDE_S
            } else {
                ESPERA_CORREGIR_S
            };
            if self.activo_s - desde < espera {
                return;
            }
            self.corrigiendo = true;
        }
        if dt <= 0.0 {
            return;
        }
        let paso = 1.0 - (1.0 - CORRECCION_POR_S).powf(dt);
        let objetivo = p + (modelo - p) * paso;
        let tope = MAX_FACTOR_POR_S.powf(dt);
        let nuevo = objetivo.clamp(p / tope, base * tope);
        self.publicado = Some(nuevo.max(0.0));
    }

    /// Cierra el incremento pendiente y lo suma al ajuste.
    fn incremento(&mut self) {
        let (b, f, t) = std::mem::take(&mut self.pendiente);
        if let Some((a, k, _)) = self.sumas.ajustar() {
            let previsto = a * b + k * f;
            if previsto > 0.0 {
                let razon = t / previsto;
                self.razones.rotate_left(1);
                self.razones[2] = razon;
                self.n_razones = (self.n_razones + 1).min(3);
                if self.n_razones == 3
                    && (self.razones.iter().all(|r| *r > SALIDA_ARRIBA)
                        || self.razones.iter().all(|r| *r < SALIDA_ABAJO))
                {
                    self.sumas.olvidar(OLVIDO_CAMBIO);
                    self.n_razones = 0;
                }
            }
        }
        self.sumas.olvidar(0.5f64.powf(t / VIDA_MEDIA_S));
        self.sumas.sumar(b, f, t);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1_000_000;

    /// Copia simulada: `velocidad(t)` en bytes/s y ficheros de `tamano`,
    /// muestreada cada 100 ms. Devuelve `(t, restante publicado, restante
    /// real)` cada segundo entero.
    struct Simulacion {
        total: u64,
        tamano: u64,
        hechos: f64,
        t: f64,
        est: Estimador,
    }

    impl Simulacion {
        fn nueva(total: u64, tamano: u64) -> Self {
            Self {
                total,
                tamano,
                hechos: 0.0,
                t: 0.0,
                est: Estimador::nuevo(),
            }
        }

        /// Avanza `segundos` a `velocidad` bytes/s (0 = pausa).
        fn avanzar(
            &mut self,
            segundos: f64,
            velocidad: f64,
            activa: bool,
        ) -> Vec<(f64, Estimacion)> {
            let mut v = Vec::new();
            let pasos = (segundos * 10.0).round() as u64;
            for _ in 0..pasos {
                self.t += 0.1;
                if activa {
                    self.hechos = (self.hechos + velocidad * 0.1).min(self.total as f64);
                }
                let b = self.hechos as u64;
                let e = EntradaEstimador {
                    bytes_hechos: b,
                    bytes_total: self.total,
                    ficheros_hechos: b / self.tamano,
                    ficheros_total: self.total / self.tamano,
                    total_definitivo: true,
                    activa,
                };
                let r = self.est.muestra(Duration::from_secs_f64(self.t), &e);
                v.push((self.t, r));
            }
            v
        }
    }

    fn cada_segundo(v: &[(f64, Estimacion)]) -> Vec<(f64, Option<u64>)> {
        v.iter()
            .skip(9)
            .step_by(10)
            .map(|(t, e)| (*t, e.restante_s))
            .collect()
    }

    #[test]
    fn a_velocidad_constante_baja_un_segundo_por_segundo() {
        // 10 GB a 100 MB/s en ficheros de 10 MB: 100 s.
        let mut s = Simulacion::nueva(10_000 * MB, 10 * MB);
        let v = s.avanzar(95.0, 100.0 * MB as f64, true);
        let seg = cada_segundo(&v);
        // Nada en el primer segundo (en el segundo ya va el 2 %).
        assert!(seg[0].1.is_none(), "{seg:?}");
        let mostrados: Vec<(f64, u64)> =
            seg.iter().filter_map(|(t, r)| r.map(|r| (*t, r))).collect();
        assert!(mostrados.len() > 80);
        for w in mostrados.windows(2) {
            let (_, a) = w[0];
            let (_, b) = w[1];
            assert!(b <= a, "nunca sube: {a} → {b}");
            assert!(a - b <= 2, "baja 1 s por segundo (± 1): {a} → {b}");
        }
        for (t, r) in &mostrados {
            let real = 100.0 - t;
            assert!(
                (*r as f64 - real).abs() <= 1.5,
                "en {t:.0} s: {r} frente a {real:.0}"
            );
        }
    }

    /// Tras el cambio de velocidad en `t_cambio`, el publicado queda dentro
    /// del ±10 % del real en ≤ 15 s y nunca salta más del doble.
    fn comprobar_convergencia(
        seg: &[(f64, Option<u64>)],
        real: impl Fn(f64) -> f64,
        t_cambio: f64,
    ) {
        let mut previo: Option<u64> = None;
        for (t, r) in seg {
            if let (Some(a), Some(b)) = (previo, *r) {
                assert!(
                    b <= 2 * a.max(1) && a <= 2 * b.max(1),
                    "salto de más del doble en {t:.0} s: {a} → {b}"
                );
            }
            previo = *r;
            let real = real(*t);
            if *t >= t_cambio + 15.0 && real > 10.0 {
                let r = r.expect("hay estimación") as f64;
                assert!(
                    (r - real).abs() <= 0.10 * real,
                    "en {t:.0} s (cambio en {t_cambio} s): {r} frente a {real:.1}"
                );
            }
        }
    }

    #[test]
    fn tras_un_escalon_a_la_mitad_converge_en_15_s() {
        // 12 GB: 30 s a 200 MB/s (6 GB) y el resto a 100 MB/s (60 s más).
        let mut s = Simulacion::nueva(12_000 * MB, 10 * MB);
        let mut v = s.avanzar(30.0, 200.0 * MB as f64, true);
        v.extend(s.avanzar(55.0, 100.0 * MB as f64, true));
        let real = |t: f64| {
            if t < 30.0 {
                (6000.0 - 200.0 * t) / 100.0 + 60.0
            } else {
                90.0 - t
            }
        };
        comprobar_convergencia(&cada_segundo(&v), real, 30.0);
    }

    #[test]
    fn caida_de_la_cache_slc() {
        // Como la copia de 30,4 GiB del paquete G de la Fase 2
        // (`docs/diseno/fase2.md`, §6): 877 MB/s los primeros 5 s, 280 MB/s
        // hasta el segundo 25 y 130 MB/s después.
        let total = 30_400 * MB;
        let mut s = Simulacion::nueva(total, 100 * MB);
        let mut v = s.avanzar(5.0, 877.0 * MB as f64, true);
        v.extend(s.avanzar(20.0, 280.0 * MB as f64, true));
        let hechos_25 = (877.0 * 5.0 + 280.0 * 20.0) * MB as f64;
        let fin = 25.0 + (total as f64 - hechos_25) / (130.0 * MB as f64);
        v.extend(s.avanzar(fin - 25.0 - 5.0, 130.0 * MB as f64, true));
        let seg = cada_segundo(&v);
        // Solo se exige la convergencia tras la última caída (la primera
        // llega antes de que haya nada publicado o estable).
        comprobar_convergencia(&seg, |t| if t < 25.0 { f64::NAN } else { fin - t }, 25.0);
    }

    #[test]
    fn en_pausa_no_cuenta() {
        let mut s = Simulacion::nueva(10_000 * MB, 10 * MB);
        let v = s.avanzar(20.0, 100.0 * MB as f64, true);
        let antes = v
            .last()
            .and_then(|x| x.1.restante_s)
            .expect("hay estimación");
        let pausa = s.avanzar(30.0, 0.0, false);
        assert!(
            pausa.iter().all(|(_, e)| e.restante_s.is_none()),
            "en pausa no hay cuenta atrás"
        );
        let despues = s.avanzar(1.0, 100.0 * MB as f64, true);
        let ahora = despues.last().and_then(|x| x.1.restante_s).expect("vuelve");
        assert!(
            ahora + 2 >= antes && ahora <= antes,
            "{antes} → {ahora}: la pausa no se descuenta"
        );
    }

    #[test]
    fn ficheros_pequenos_mandan_por_fichero() {
        // 100 000 ficheros de 1 KB a 5 000 ficheros/s: 20 s, aunque los bytes
        // (100 MB a 5 MB/s) dirían lo mismo; se comprueba que con un
        // clonado gigante en medio (bytes gratis) no se desploma.
        let mut est = Estimador::nuevo();
        let mut ultimo = None;
        for i in 1..=150u64 {
            let t = i as f64 * 0.1;
            let ficheros = (5_000.0 * t) as u64;
            // A los 5 s se clona de golpe un fichero de 50 GB.
            let extra = if t >= 5.0 { 50_000 * MB } else { 0 };
            let e = EntradaEstimador {
                bytes_hechos: ficheros * 1000 + extra,
                bytes_total: 100_000 * 1000 + 50_000 * MB,
                ficheros_hechos: ficheros + u64::from(t >= 5.0),
                ficheros_total: 100_001,
                total_definitivo: true,
                activa: true,
            };
            ultimo = est.muestra(Duration::from_secs_f64(t), &e).restante_s;
        }
        let r = ultimo.expect("hay estimación");
        assert!((4..=7).contains(&r), "a los 15 s quedan ~5 s: {r}");
    }

    #[test]
    fn mientras_escanea_da_la_cota_inferior() {
        let mut est = Estimador::nuevo();
        let mut r = Estimacion::default();
        for i in 1..=50u64 {
            let t = i as f64 * 0.1;
            let b = 100 * MB * i / 10;
            r = est.muestra(
                Duration::from_secs_f64(t),
                &EntradaEstimador {
                    bytes_hechos: b,
                    bytes_total: b + 1000 * MB,
                    ficheros_hechos: b / MB,
                    ficheros_total: (b + 1000 * MB) / MB,
                    total_definitivo: false,
                    activa: true,
                },
            );
        }
        assert_eq!(r.restante_s, None);
        let m = r.restante_minimo_s.expect("cota");
        assert!((8..=12).contains(&m), "{m}");
    }

    #[test]
    fn sin_datos_no_hay_nada() {
        let mut est = Estimador::nuevo();
        let e = EntradaEstimador {
            bytes_total: 10,
            ficheros_total: 1,
            total_definitivo: true,
            activa: true,
            ..EntradaEstimador::default()
        };
        for i in 0..100 {
            let r = est.muestra(Duration::from_millis(i * 100), &e);
            assert_eq!(r, Estimacion::default(), "sin avance no hay estimación");
        }
    }

    #[test]
    fn velocidad_muy_variable_no_se_publica_hasta_estabilizarse() {
        // Alterna 1 s a 200 MB/s y 1 s parado (CV alto) durante 10 s.
        let mut s = Simulacion::nueva(100_000 * MB, 10 * MB);
        let mut todas = Vec::new();
        for _ in 0..5 {
            todas.extend(s.avanzar(1.0, 200.0 * MB as f64, true));
            todas.extend(s.avanzar(1.0, 0.0, true));
        }
        assert!(
            todas.iter().all(|(_, e)| e.restante_s.is_none()),
            "con un ajuste muy disperso no hay estimación honesta"
        );
    }
}
