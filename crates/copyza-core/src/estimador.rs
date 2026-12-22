// SPDX-License-Identifier: GPL-3.0-or-later

//! Estimador del tiempo restante (`docs/diseno/fase3.md`, §3.1). Es puro:
//! recibe el instante (desde el inicio de la tarea, sin reloj propio) y los
//! contadores de un `progreso`, así que se puede probar con trazas
//! sintéticas y reproducir con trazas grabadas con `copyza cp --json`
//! (`copyza-bench estimacion`).
//!
//! Tres piezas:
//!
//! 1. **Modelo**: todo lo que queda se mide en una sola unidad, el
//!    **trabajo** (MiB equivalentes):
//!
//!    ```text
//!    trabajo = bytes por copiar + bytes por volcar al disco
//!            + ρ · bytes por verificar + κ · ficheros por terminar
//!    ```
//!
//!    y tarda `c · trabajo`, con `c` (s por unidad) = tiempo activo / trabajo
//!    hecho, con olvido exponencial (vida media de 40 s). Cuenta lo de
//!    verdad hecho, no lo leído: con la caché de páginas la lectura va muy
//!    por delante del disco, y lo que falta escribir (`bytes_por_volcar`), lo
//!    que falta releer al verificar (`bytes_por_verificar`) y los ficheros
//!    copiados sin anotar (`ficheros_por_confirmar`) siguen siendo trabajo.
//!    Los bytes clonados, renombrados o saltados no cuestan por byte: la
//!    parte de lo que falta que será copia de verdad se supone igual a la de
//!    lo hecho. `ρ` y `κ` son fijos (un ajuste libre de coste por byte y por
//!    fichero no se puede hacer: en casi todas las copias los dos avanzan
//!    a la par). Si los tres últimos incrementos de 1 s se salen de `c` por
//!    el mismo lado (×1,3), se olvida casi todo lo anterior (un escalón de
//!    velocidad, la caché SLC agotada).
//! 2. **Estabilizado**: el valor publicado baja un segundo por segundo. Solo
//!    se corrige si la estimación del modelo se aleja más de un 10 % durante
//!    3 s seguidos (5 s si dice menos de la mitad), y entonces se acerca a
//!    ella un 30 % por segundo, sin multiplicarse ni dividirse por más de
//!    1,5 en un segundo (sobre el valor de antes de la cuenta atrás).
//! 3. **Honesto**: nada hasta tener 3 s de datos (o el 2 % hecho, con al
//!    menos un incremento) y un ajuste con coeficiente de variación ≤ 0,5.
//!    Si el modelo pasa a decir más del doble de lo publicado (y al menos
//!    10 s), lo publicado ya se sabe falso por corto: vuelve «calculando…»
//!    hasta que el modelo lleve 2 s dentro de un ±25 %, y entonces se
//!    publica lo que dice. Al revés solo si baja a menos de la cuarta parte
//!    (un clonado gigante a mitad): una racha rápida (la caché de páginas)
//!    hace optimista al modelo y suele pasar. Mientras la tarea no
//!    avanza (pausa, cola, sin espacio, esperando decisiones) no hay cuenta
//!    atrás: no se publica nada y ese tiempo no entra en el ajuste.

use std::collections::VecDeque;
use std::time::Duration;

/// Vida media del olvido, en segundos de tiempo activo.
const VIDA_MEDIA_S: f64 = 40.0;
/// Coste de verificar un byte frente al de copiarlo (la relectura sin
/// caché va más deprisa que la escritura).
const RHO: f64 = 0.3;
/// Coste fijo de un fichero, en MiB equivalentes (crear, sincronizar,
/// renombrar y anotar).
const KAPPA: f64 = 0.02;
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
/// Igual, si el modelo dice menos de la mitad.
const ESPERA_CORREGIR_GRANDE_S: f64 = 5.0;
/// Un modelo que se aleja del valor publicado más de este factor lo invalida
/// («calculando…»).
const CAMBIO_GRANDE: f64 = 2.0;
/// Un modelo que baja más de este factor también lo invalida (un clonado
/// gigante a mitad: nada decía antes que esos bytes no se copiarían).
const CAMBIO_ENORME: f64 = 4.0;
/// Por debajo de esto (s) un cambio grande no invalida: se lee «unos
/// segundos» igual.
const UNOS_SEGUNDOS: f64 = 10.0;
/// Tiempo que el modelo tiene que estar estable para volver a publicar.
const ESTABLE_S: f64 = 2.0;
/// Razón máxima entre el mayor y el menor valor del modelo en ese tiempo.
const ESTABLE_RAZON: f64 = 1.25;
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
    /// Bytes de verdad copiados (sin clonados, renombrados ni saltados). Sin
    /// el dato, `bytes_hechos`.
    pub bytes_copiados: Option<u64>,
    /// Ficheros copiados que aún no cuentan en `ficheros_hechos`.
    pub ficheros_por_confirmar: Option<u64>,
    /// Bytes copiados por verificar.
    pub bytes_por_verificar: Option<u64>,
    /// Bytes copiados aún en la caché del sistema.
    pub bytes_por_volcar: Option<u64>,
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
            bytes_copiados: p.motor.bytes_copiados,
            ficheros_por_confirmar: p.motor.ficheros_por_confirmar,
            bytes_por_verificar: p.motor.bytes_por_verificar,
            bytes_por_volcar: p.motor.bytes_por_volcar,
        }
    }

    /// Trabajo hecho y por hacer (MiB equivalentes; ver el módulo).
    #[allow(clippy::cast_precision_loss, reason = "basta con aproximar")]
    fn trabajo(&self) -> (f64, f64) {
        let mib = |b: u64| b as f64 / ESCALA_BYTES;
        let hechos = self.bytes_hechos;
        let copiados = self.bytes_copiados.unwrap_or(hechos).min(hechos);
        let por_volcar = self.bytes_por_volcar.unwrap_or(0).min(copiados);
        // Sin el dato (eventos de antes de la Fase 3), sin término de
        // verificación.
        let por_verificar = self.bytes_por_verificar.unwrap_or(0).min(copiados);
        let ficheros = self.ficheros_hechos + self.ficheros_por_confirmar.unwrap_or(0);
        let verificados = copiados.saturating_sub(por_verificar);
        let hecho = mib(copiados - por_volcar) + RHO * mib(verificados) + KAPPA * ficheros as f64;
        // De lo que falta, la parte que será copia de verdad, como en lo hecho.
        let parte = if hechos == 0 {
            1.0
        } else {
            copiados as f64 / hechos as f64
        };
        let por_copiar = parte * mib(self.bytes_total.saturating_sub(hechos));
        let resto = por_copiar * (1.0 + RHO)
            + mib(por_volcar)
            + RHO * mib(por_verificar)
            + KAPPA * self.ficheros_total.saturating_sub(ficheros) as f64;
        (hecho, resto)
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

/// Sumas del ajuste `Δt = c · Δtrabajo` sobre incrementos de 1 s, con
/// olvido.
#[derive(Debug, Clone, Copy, Default)]
struct Sumas {
    /// Incrementos (con su peso).
    n: f64,
    /// Trabajo, tiempo y sus productos.
    w: f64,
    t: f64,
    ww: f64,
    wt: f64,
    tt: f64,
    /// Tiempo con datos (s), sin olvido.
    datos_s: f64,
}

impl Sumas {
    fn olvidar(&mut self, factor: f64) {
        self.n *= factor;
        self.w *= factor;
        self.t *= factor;
        self.ww *= factor;
        self.wt *= factor;
        self.tt *= factor;
    }

    fn sumar(&mut self, w: f64, t: f64) {
        self.n += 1.0;
        self.w += w;
        self.t += t;
        self.ww += w * w;
        self.wt += w * t;
        self.tt += t * t;
        self.datos_s += t;
    }

    /// Segundos por unidad de trabajo (tiempo total entre trabajo total: los
    /// incrementos sin avance cuentan) y coeficiente de variación de los
    /// incrementos frente a esa recta.
    fn ajustar(&self) -> Option<(f64, f64)> {
        if self.n <= 0.0 || self.t <= 0.0 || self.w <= 0.0 {
            return None;
        }
        let c = self.t / self.w;
        let sse = (self.tt - 2.0 * c * self.wt + c * c * self.ww).max(0.0);
        let media = self.t / self.n;
        let cv = (sse / self.n).sqrt() / media.max(1e-9);
        Some((c, cv))
    }
}

/// Estimador del tiempo restante de una tarea. Ver el módulo.
#[derive(Debug, Clone, Default)]
pub struct Estimador {
    /// Última muestra: instante (s) y contadores.
    ultima: Option<(f64, EntradaEstimador)>,
    /// Incremento en curso: trabajo y tiempo activo.
    pendiente: (f64, f64),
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
    /// El valor publicado se invalidó por un cambio grande: «calculando…»
    /// hasta que el modelo se estabilice.
    invalidado: bool,
    /// Estimaciones del modelo de los últimos [`ESTABLE_S`] de tiempo activo.
    recientes: VecDeque<(f64, f64)>,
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
        let (hecho, resto) = e.trabajo();
        if let Some((_, previa)) = self.ultima
            && dt > 0.0
        {
            self.pendiente.0 += (hecho - previa.trabajo().0).max(0.0);
            self.pendiente.1 += dt;
            if self.pendiente.1 >= INCREMENTO_S {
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
        let Some((c, cv)) = self.sumas.ajustar() else {
            return self.publicar();
        };
        let modelo = c * resto;
        self.modelo = Some(modelo);
        self.recientes.push_back((self.activo_s, modelo));
        while self
            .recientes
            .front()
            .is_some_and(|(t, _)| self.activo_s - t > ESTABLE_S)
        {
            self.recientes.pop_front();
        }
        match self.publicado {
            None if self.invalidado => {
                if self.estable() {
                    self.publicado = Some(modelo);
                    self.invalidado = false;
                }
            }
            None => {
                let datos = self.sumas.datos_s;
                let basta = datos >= DATOS_MINIMOS_S
                    || (datos >= INCREMENTO_S && e.fraccion() >= FRACCION_MINIMA);
                if basta && cv <= CV_MAXIMO {
                    self.publicado = Some(modelo);
                }
            }
            Some(p) => self.corregir(p, modelo, dt, e.total_definitivo),
        }
        self.publicar()
    }

    /// El modelo lleva [`ESTABLE_S`] (con margen de muestreo) dentro de
    /// [`ESTABLE_RAZON`].
    fn estable(&self) -> bool {
        let Some(&(t0, _)) = self.recientes.front() else {
            return false;
        };
        let (min, max) = self
            .recientes
            .iter()
            .fold((f64::INFINITY, 0.0f64), |(a, b), (_, m)| {
                (a.min(*m), b.max(*m))
            });
        self.recientes.len() >= 2
            && self.activo_s - t0 >= 0.8 * ESTABLE_S
            && max <= ESTABLE_RAZON * min.max(0.5)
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
    fn corregir(&mut self, p: f64, modelo: f64, dt: f64, definitivo: bool) {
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
        // Más del doble: lo publicado se queda corto y se sabe; se invalida.
        // Menos de la mitad no (salvo menos de la cuarta parte): una racha
        // rápida (la caché de páginas) hace al modelo optimista y suele
        // pasar; se corrige despacio. Mientras
        // se escanea lo publicado es una cota inferior que crece sola.
        let invalida = modelo > CAMBIO_GRANDE * base && modelo >= UNOS_SEGUNDOS
            || modelo < base / CAMBIO_ENORME && p >= UNOS_SEGUNDOS;
        if definitivo && invalida {
            self.publicado = None;
            self.invalidado = true;
            self.fuera_desde = None;
            self.corrigiendo = false;
            return;
        }
        if !self.corrigiendo {
            let desde = *self.fuera_desde.get_or_insert(self.activo_s);
            let espera = if modelo < base / CAMBIO_GRANDE {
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
        // El tope de subida, sobre el valor de antes de la cuenta atrás: si
        // no, con un valor pequeño (2 s) lo que deja subir ×1,5 por segundo
        // es menos de lo que quita la cuenta atrás y no subiría nunca.
        let nuevo = objetivo.clamp(p / tope, (p + dt).max(1.0) * tope);
        self.publicado = Some(nuevo.max(0.0));
    }

    /// Cierra el incremento pendiente y lo suma al ajuste.
    fn incremento(&mut self) {
        let (w, t) = std::mem::take(&mut self.pendiente);
        if let Some((c, _)) = self.sumas.ajustar() {
            let previsto = c * w;
            if t > 0.0 {
                // Sin avance, el incremento es infinitamente lento.
                let razon = if previsto > 0.0 {
                    t / previsto
                } else {
                    f64::INFINITY
                };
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
        self.sumas.sumar(w, t);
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
                    ..EntradaEstimador::default()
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
    fn el_tope_de_subida_cuenta_desde_antes_de_la_cuenta_atras() {
        // Publicado 1,5 s, pasa 1 s (cuenta atrás: 0,5) y el modelo dice
        // 9,5. El tope (×1,5 por segundo) se aplica a 1,5, no a 0,5: si no,
        // un valor pequeño sube menos de lo que baja y no sube nunca.
        let mut e = Estimador {
            publicado: Some(0.5),
            corrigiendo: true,
            ..Estimador::nuevo()
        };
        e.corregir(0.5, 9.5, 1.0, true);
        let p = e.publicado.expect("publicado");
        assert!((p - 2.25).abs() < 1e-9, "{p}");
    }

    #[test]
    fn un_cambio_de_mas_del_doble_vuelve_a_calculando() {
        // 20 s a 400 MB/s (8 GB) y el resto (32 GB) a 50 MB/s: el modelo
        // pasa a decir mucho más del doble. No se arrastra el valor viejo:
        // «calculando…» un rato y luego el nuevo, cerca del real.
        let mut s = Simulacion::nueva(40_000 * MB, 10 * MB);
        let mut v = s.avanzar(20.0, 400.0 * MB as f64, true);
        v.extend(s.avanzar(40.0, 50.0 * MB as f64, true));
        let seg = cada_segundo(&v);
        let real = |t: f64| (40_000.0 - 8000.0 - 50.0 * (t - 20.0)) / 50.0;
        let calculando: Vec<f64> = seg
            .iter()
            .filter(|(t, r)| *t > 20.5 && r.is_none())
            .map(|(t, _)| *t)
            .collect();
        assert!(
            !calculando.is_empty() && calculando.len() <= 15,
            "«calculando…» un rato tras el cambio: {calculando:?}"
        );
        // Del cambio a «calculando…» pasa poco (lo que tarda el modelo en
        // verlo), y lo que se publica después queda cerca del real.
        let primero = calculando[0];
        assert!(primero <= 30.0, "tarda en invalidar: {primero} s");
        let ultimo = calculando[calculando.len() - 1];
        for (t, r) in seg.iter().filter(|(t, _)| *t > ultimo) {
            let r = r.expect("vuelve a publicar") as f64;
            let real = real(*t);
            assert!(
                (r - real).abs() <= 0.3 * real,
                "en {t:.0} s, tras volver a publicar: {r} frente a {real:.0}"
            );
        }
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

    /// 100 000 ficheros de 1 KB a 5 000 ficheros/s (20 s) y, a los
    /// `t_clon` s, un fichero de 50 GB clonado de golpe (bytes gratis).
    fn pequenos_con_clonado(t_clon: f64) -> Option<u64> {
        let mut est = Estimador::nuevo();
        let mut ultimo = None;
        for i in 1..=150u64 {
            let t = i as f64 * 0.1;
            let ficheros = (5_000.0 * t) as u64;
            let extra = if t >= t_clon { 50_000 * MB } else { 0 };
            let e = EntradaEstimador {
                bytes_hechos: ficheros * 1000 + extra,
                bytes_total: 100_000 * 1000 + 50_000 * MB,
                ficheros_hechos: ficheros + u64::from(t >= t_clon),
                ficheros_total: 100_001,
                total_definitivo: true,
                activa: true,
                bytes_copiados: Some(ficheros * 1000),
                ..EntradaEstimador::default()
            };
            ultimo = est.muestra(Duration::from_secs_f64(t), &e).restante_s;
        }
        ultimo
    }

    #[test]
    fn ficheros_pequenos_mandan_por_fichero() {
        // Con el clonado al principio (antes de publicar nada), los 50 GB no
        // cuentan como trabajo: a los 15 s quedan ~5 s.
        let r = pequenos_con_clonado(0.5).expect("hay estimación");
        assert!((4..=7).contains(&r), "a los 15 s quedan ~5 s: {r}");
    }

    #[test]
    fn un_clonado_a_mitad_se_corrige_sin_saltos() {
        // Si el clonado llega a mitad, antes nada dice que esos 50 GB no se
        // copiarán: la estimación era muy alta y baja, sin saltos de más de
        // ×1,5 por segundo, hacia lo que de verdad queda.
        let r = pequenos_con_clonado(5.0).expect("hay estimación");
        assert!(r < 60, "a los 15 s ya ha bajado mucho: {r}");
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
                    ..EntradaEstimador::default()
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
