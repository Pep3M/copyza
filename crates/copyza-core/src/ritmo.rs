// SPDX-License-Identifier: GPL-3.0-or-later

//! Tamaño de bloque por clase y detector de caída de velocidad de escritura
//! (Fase 2, §3.6).
//!
//! - [`tamano_bloque`]: lo llama [`crate::cola_discos::BackendEnCola`] antes
//!   de cada lote de un ejecutor, con la clase más lenta de su grupo; si no
//!   coincide con el del `PoolDeBuffers` del ejecutor, lo sustituye.
//! - [`RitmoDestino`] (en el `Contexto`) recibe cada trozo copiado desde los
//!   ejecutores; [`Ritmo::muestrear`] (el coordinador, cada ~5 ms) emite el
//!   aviso y, en USB, baja a 1 el paralelismo de los discos de destino con
//!   `ctx.discos.fijar_paralelismo`. Los trozos se cuentan al copiarse y no
//!   al terminar cada lote (los `bytes_escritos` de las colas): un fichero de
//!   400 MB a 100 MB/s tarda 4 s en cerrar su lote, y con esa granularidad
//!   el detector vería huecos y ráfagas en lugar de la velocidad real.
//!
//! Los SSD QLC/TLC y las memorias USB escriben deprisa mientras les dura la
//! caché SLC y después caen a una fracción. El detector recibe los bytes que
//! se escriben en un disco de destino ([`DetectorRitmo::registrar`]) y, si
//! tras al menos 1 GiB la velocidad cae por debajo del 50 % de la mediana de
//! la ventana durante 5 s o más, devuelve **una vez** una [`CaidaVelocidad`]
//! (aviso `caida_velocidad`, nivel 2). En USB pide además bajar el
//! paralelismo de esa cola a 1; lo aplica el coordinador (paquete D).
//!
//! No mira el reloj por su cuenta: el instante llega con cada registro, así
//! que se prueba con un reloj simulado.
//!
//! Cómo se mide:
//! - La velocidad se muestrea en intervalos de 1 s (bytes del intervalo entre
//!   su duración). La ventana de referencia guarda las últimas 30 muestras.
//! - Las muestras lentas seguidas forman una **racha** que no entra en la
//!   ventana hasta que se rompe: así la referencia es la velocidad de antes de
//!   la caída y no se va contaminando con la lenta.
//! - Un hueco de más de 3 s sin escrituras (pausa, escaneo, ficheros
//!   pequeños, espera de un `syncfs`) no cuenta como tiempo lento: el
//!   intervalo en curso se descarta y se empieza otro. La espera de la
//!   escritura diferida del núcleo (`balance_dirty_pages`) son pausas de
//!   200 ms como mucho, así que una caída real sigue viéndose.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use copyza_io::{ClaseDisco, IdDisco, UMBRAL_DOBLE_BUFFER};

use crate::contexto::Contexto;
use crate::evento::TipoAviso;

/// Tamaño de los buffers de lectura y escritura para un grupo de esta clase
/// (1 MiB NVMe/SSD, 4 MiB HDD/USB, 8 MiB red; ver
/// [`copyza_io::tamano_bloque`]).
/// Es el perfil inicial de la Fase 6 ([`copyza_opt::perfil::bloque`]).
pub(crate) fn tamano_bloque(clase: ClaseDisco) -> usize {
    copyza_opt::perfil::bloque(clase)
}

/// Lado del coordinador del detector de una tarea: emite el aviso y aplica
/// la regla de USB.
pub(crate) struct Ritmo;

impl Ritmo {
    /// Al empezar a copiar (tras tomar los cerrojos de disco).
    pub(crate) fn nuevo(_ctx: &Contexto) -> Self {
        Self
    }

    /// En cada vuelta del coordinador.
    pub(crate) fn muestrear(&mut self, ctx: &Contexto) {
        let Some(caida) = ctx.ritmo.tomar_caida() else {
            return;
        };
        ctx.aviso_con_datos(
            TipoAviso::CaidaVelocidad,
            None,
            caida.texto(),
            Some(crate::DatosAviso {
                velocidad_antes: Some(caida.antes),
                velocidad_despues: Some(caida.despues),
                un_hilo: Some(caida.bajar_a_un_hilo),
                ..crate::DatosAviso::default()
            }),
        );
        if caida.bajar_a_un_hilo {
            for id in ctx.ritmo.destinos_usb() {
                ctx.discos.fijar_paralelismo(&id, 1);
            }
        }
    }
}

/// Detector compartido por los ejecutores que escriben en un mismo destino.
///
/// Solo cuenta los trozos de ficheros desde [`UMBRAL_DOBLE_BUFFER`] (8 MiB):
/// la caída que se busca es la de la escritura secuencial sostenida, y los
/// ficheros pequeños van al ritmo de las llamadas por fichero, no del disco
/// (en `mezcla` harían saltar el aviso en cada tramo de ficheros pequeños).
///
/// Mientras no esté el gancho del coordinador (paquete D), hay uno por
/// tarea, con la clase del disco de destino que da el evento `inicio`.
#[derive(Debug)]
pub(crate) struct RitmoDestino {
    detector: Mutex<DetectorRitmo>,
    /// Discos USB del destino (a los que se baja el paralelismo).
    usb: Mutex<Vec<IdDisco>>,
    /// Caída detectada que el coordinador aún no ha atendido.
    caida: Mutex<Option<CaidaVelocidad>>,
}

impl Default for RitmoDestino {
    fn default() -> Self {
        Self::nuevo(ClaseDisco::Desconocido)
    }
}

impl RitmoDestino {
    /// Detector para un disco de destino de `clase`.
    pub(crate) fn nuevo(clase: ClaseDisco) -> Self {
        Self {
            detector: Mutex::new(DetectorRitmo::nuevo(clase)),
            usb: Mutex::default(),
            caida: Mutex::default(),
        }
    }

    /// Fija la clase con los discos de destino: USB si alguno lo es (la
    /// regla de bajar a un hilo es para USB), si no la del primero.
    pub(crate) fn fijar_discos(&self, discos: &[copyza_io::DiscoFisico]) {
        let clase = if discos.iter().any(|d| d.clase == ClaseDisco::Usb) {
            ClaseDisco::Usb
        } else {
            discos.first().map_or(ClaseDisco::Desconocido, |d| d.clase)
        };
        self.fijar_clase(clase);
        if let Ok(mut u) = self.usb.lock() {
            *u = discos
                .iter()
                .filter(|d| d.clase == ClaseDisco::Usb)
                .map(|d| d.id.clone())
                .collect();
        }
    }

    /// Discos USB del destino.
    pub(crate) fn destinos_usb(&self) -> Vec<IdDisco> {
        self.usb.lock().map(|u| u.clone()).unwrap_or_default()
    }

    /// La caída detectada, una sola vez.
    pub(crate) fn tomar_caida(&self) -> Option<CaidaVelocidad> {
        self.caida.lock().ok()?.take()
    }

    /// Cambia la clase del disco (antes de empezar a escribir).
    pub(crate) fn fijar_clase(&self, clase: ClaseDisco) {
        if let Ok(mut d) = self.detector.lock() {
            d.clase = clase;
        }
    }

    /// Anota un trozo de `bytes` escrito de un fichero de `tamano_fichero`.
    /// Si con él se detecta la caída, queda para [`Self::tomar_caida`].
    pub(crate) fn registrar_trozo(&self, tamano_fichero: u64, bytes: u64, instante: Instant) {
        if tamano_fichero < UMBRAL_DOBLE_BUFFER {
            return;
        }
        let caida = match self.detector.lock() {
            Ok(mut d) => d.registrar(bytes, instante),
            Err(_) => None,
        };
        if let Some(c) = caida
            && let Ok(mut p) = self.caida.lock()
        {
            *p = Some(c);
        }
    }
}

/// Parámetros del detector. Los valores por defecto son los de §3.6.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ConfigRitmo {
    /// Duración de cada muestra de velocidad.
    pub muestra: Duration,
    /// Muestras en la ventana de referencia.
    pub ventana: usize,
    /// Muestras mínimas en la ventana para poder comparar.
    pub minimo_muestras: usize,
    /// Bytes escritos antes de empezar a vigilar.
    pub minimo_bytes: u64,
    /// Fracción de la mediana por debajo de la cual una muestra es lenta.
    pub umbral: f64,
    /// Tiempo seguido por debajo del umbral para avisar.
    pub duracion: Duration,
    /// Hueco sin escrituras a partir del cual no se cuenta el tiempo.
    pub hueco_max: Duration,
}

impl Default for ConfigRitmo {
    fn default() -> Self {
        Self {
            muestra: Duration::from_secs(1),
            ventana: 30,
            minimo_muestras: 5,
            minimo_bytes: 1 << 30,
            umbral: 0.5,
            duracion: Duration::from_secs(5),
            hueco_max: Duration::from_secs(3),
        }
    }
}

/// La escritura cayó: velocidades en bytes/s.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct CaidaVelocidad {
    /// Mediana de la ventana antes de la caída.
    pub antes: u64,
    /// Media durante la racha lenta.
    pub despues: u64,
    /// `true` si el disco es USB: el coordinador baja el paralelismo de su
    /// cola a 1 (§3.6).
    pub bajar_a_un_hilo: bool,
}

impl CaidaVelocidad {
    /// Texto del aviso, en español.
    pub(crate) fn texto(&self) -> String {
        let mb = |v: u64| v as f64 / 1_000_000.0;
        let mut t = format!(
            "La escritura en el destino cayó de {:.0} MB/s a {:.0} MB/s \
             (probablemente se agotó la caché rápida del disco).",
            mb(self.antes),
            mb(self.despues)
        );
        if self.bajar_a_un_hilo {
            t.push_str(" Se copia de un fichero en uno.");
        }
        t
    }
}

/// Una muestra de velocidad.
#[derive(Debug, Clone, Copy)]
struct Muestra {
    bytes: u64,
    duracion: Duration,
}

impl Muestra {
    fn velocidad(&self) -> f64 {
        self.bytes as f64 / self.duracion.as_secs_f64().max(1e-9)
    }
}

/// Detector de caída de velocidad de un disco de destino. Uno por disco (o
/// por cola); no es `Sync`: quien lo comparta entre hilos lo pone tras un
/// `Mutex` (un registro por trozo de 1 MiB, pocos miles por segundo).
#[derive(Debug)]
pub(crate) struct DetectorRitmo {
    config: ConfigRitmo,
    clase: ClaseDisco,
    total: u64,
    inicio_muestra: Option<Instant>,
    ultimo: Option<Instant>,
    bytes_muestra: u64,
    ventana: VecDeque<f64>,
    racha: Vec<Muestra>,
    avisado: bool,
}

impl DetectorRitmo {
    /// Detector con los valores de §3.6 para un disco de `clase`.
    pub(crate) fn nuevo(clase: ClaseDisco) -> Self {
        Self::con_config(clase, ConfigRitmo::default())
    }

    /// Detector con otros parámetros (pruebas).
    pub(crate) fn con_config(clase: ClaseDisco, config: ConfigRitmo) -> Self {
        Self {
            config,
            clase,
            total: 0,
            inicio_muestra: None,
            ultimo: None,
            bytes_muestra: 0,
            ventana: VecDeque::with_capacity(config.ventana + 1),
            racha: Vec::new(),
            avisado: false,
        }
    }

    /// Bytes escritos en total.
    #[cfg(test)]
    pub(crate) fn total(&self) -> u64 {
        self.total
    }

    /// Anota `bytes` escritos en `instante` (no decreciente). Devuelve la
    /// caída la primera vez que se detecta; después, siempre `None`.
    pub(crate) fn registrar(&mut self, bytes: u64, instante: Instant) -> Option<CaidaVelocidad> {
        self.total = self.total.saturating_add(bytes);
        let ultimo = self.ultimo.replace(instante);
        let inicio = match (self.inicio_muestra, ultimo) {
            (Some(inicio), Some(u))
                if instante.saturating_duration_since(u) <= self.config.hueco_max =>
            {
                inicio
            }
            _ => {
                // Primera escritura o tras un hueco: la muestra en curso se
                // descarta (no cuenta el tiempo parado) y empieza otra.
                self.inicio_muestra = Some(instante);
                self.bytes_muestra = bytes;
                return None;
            }
        };
        self.bytes_muestra += bytes;
        let duracion = instante.saturating_duration_since(inicio);
        if duracion < self.config.muestra {
            return None;
        }
        let muestra = Muestra {
            bytes: self.bytes_muestra,
            duracion,
        };
        self.inicio_muestra = Some(instante);
        self.bytes_muestra = 0;
        self.evaluar(muestra)
    }

    fn evaluar(&mut self, m: Muestra) -> Option<CaidaVelocidad> {
        if self.avisado {
            return None;
        }
        let vigilar = self.total >= self.config.minimo_bytes
            && self.ventana.len() >= self.config.minimo_muestras;
        let referencia = mediana(&self.ventana);
        if vigilar && m.velocidad() < self.config.umbral * referencia {
            self.racha.push(m);
            let (bytes, duracion) = self.racha.iter().fold((0u64, Duration::ZERO), |(b, d), x| {
                (b + x.bytes, d + x.duracion)
            });
            if duracion >= self.config.duracion {
                self.avisado = true;
                return Some(CaidaVelocidad {
                    antes: referencia as u64,
                    despues: (bytes as f64 / duracion.as_secs_f64()) as u64,
                    bajar_a_un_hilo: self.clase == ClaseDisco::Usb,
                });
            }
            return None;
        }
        // La racha (si la había) se rompe: sus muestras pasan a la ventana.
        for r in std::mem::take(&mut self.racha) {
            self.meter(r.velocidad());
        }
        self.meter(m.velocidad());
        None
    }

    fn meter(&mut self, v: f64) {
        self.ventana.push_back(v);
        while self.ventana.len() > self.config.ventana {
            self.ventana.pop_front();
        }
    }
}

fn mediana(v: &VecDeque<f64>) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    let mut o: Vec<f64> = v.iter().copied().collect();
    o.sort_by(f64::total_cmp);
    let n = o.len();
    if n % 2 == 1 {
        o[n / 2]
    } else {
        (o[n / 2 - 1] + o[n / 2]) / 2.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1_000_000;

    /// Simula una escritura a velocidades por tramos: `(segundos, MB/s)`,
    /// con un registro de 1 MiB cada vez (o menos al final de cada segundo).
    /// Devuelve los avisos con el segundo en que salieron.
    fn simular(
        d: &mut DetectorRitmo,
        reloj: &mut Instant,
        tramos: &[(u64, u64)],
    ) -> Vec<(f64, CaidaVelocidad)> {
        let paso = Duration::from_millis(10);
        let mut avisos = Vec::new();
        let base = *reloj;
        for &(segundos, mbs) in tramos {
            // 100 registros por segundo.
            for _ in 0..segundos * 100 {
                *reloj += paso;
                if mbs == 0 {
                    continue;
                }
                if let Some(a) = d.registrar(mbs * MB / 100, *reloj) {
                    avisos.push((reloj.duration_since(base).as_secs_f64(), a));
                }
            }
        }
        avisos
    }

    #[test]
    fn avisa_una_vez_cuando_cae_la_escritura() {
        let mut d = DetectorRitmo::nuevo(ClaseDisco::Nvme);
        let mut reloj = Instant::now();
        // 20 s a 1 500 MB/s (30 GB) y luego 60 s a 150 MB/s.
        let avisos = simular(&mut d, &mut reloj, &[(20, 1500), (60, 150)]);
        assert_eq!(avisos.len(), 1, "{avisos:?}");
        let (t, a) = avisos[0];
        // Sale tras ≥ 5 s de caída, y no mucho después.
        assert!((25.0..=27.5).contains(&t), "salió en {t}");
        assert!((1400 * MB..=1600 * MB).contains(&a.antes), "{a:?}");
        assert!((140 * MB..=160 * MB).contains(&a.despues), "{a:?}");
        assert!(!a.bajar_a_un_hilo);
        assert!(a.texto().contains("1500 MB/s a 150 MB/s"), "{}", a.texto());
    }

    #[test]
    fn en_usb_pide_bajar_a_un_hilo() {
        let mut d = DetectorRitmo::nuevo(ClaseDisco::Usb);
        let mut reloj = Instant::now();
        let avisos = simular(&mut d, &mut reloj, &[(30, 80), (20, 15)]);
        assert_eq!(avisos.len(), 1);
        assert!(avisos[0].1.bajar_a_un_hilo);
        assert!(avisos[0].1.texto().contains("un fichero en uno"));
    }

    #[test]
    fn no_avisa_antes_de_1_gib() {
        let mut d = DetectorRitmo::nuevo(ClaseDisco::Nvme);
        let mut reloj = Instant::now();
        // 0,9 GB a buena velocidad y una caída mientras no se llega a 1 GiB.
        let avisos = simular(&mut d, &mut reloj, &[(9, 100), (20, 5)]);
        assert!(avisos.is_empty(), "{avisos:?}");
        assert!(d.total() < 1 << 30);
    }

    #[test]
    fn una_bajada_corta_no_avisa() {
        let mut d = DetectorRitmo::nuevo(ClaseDisco::Nvme);
        let mut reloj = Instant::now();
        // Bajadas de 4 s (menos de 5) repetidas: nunca avisa.
        let avisos = simular(
            &mut d,
            &mut reloj,
            &[
                (10, 1000),
                (4, 100),
                (6, 1000),
                (4, 100),
                (6, 1000),
                (4, 300),
                (10, 1000),
            ],
        );
        assert!(avisos.is_empty(), "{avisos:?}");
    }

    #[test]
    fn una_bajada_suave_no_avisa() {
        let mut d = DetectorRitmo::nuevo(ClaseDisco::Nvme);
        let mut reloj = Instant::now();
        // Del 100 % al 60 %: por encima del umbral del 50 %.
        let avisos = simular(&mut d, &mut reloj, &[(10, 1000), (60, 600)]);
        assert!(avisos.is_empty(), "{avisos:?}");
    }

    #[test]
    fn los_huecos_sin_escrituras_no_cuentan_como_lentos() {
        let mut d = DetectorRitmo::nuevo(ClaseDisco::Nvme);
        let mut reloj = Instant::now();
        // Pausas de 10 s sin escribir (pausa del usuario, escaneo, syncfs)
        // entre tramos rápidos.
        let avisos = simular(
            &mut d,
            &mut reloj,
            &[(10, 1000), (10, 0), (5, 1000), (30, 0), (10, 1000)],
        );
        assert!(avisos.is_empty(), "{avisos:?}");
    }

    #[test]
    fn la_referencia_es_la_velocidad_de_antes() {
        let mut d = DetectorRitmo::nuevo(ClaseDisco::Nvme);
        let mut reloj = Instant::now();
        // Una racha lenta de 4 s no rebaja la referencia de la siguiente.
        let avisos = simular(
            &mut d,
            &mut reloj,
            &[(10, 1000), (4, 200), (1, 1000), (8, 200)],
        );
        assert_eq!(avisos.len(), 1, "{avisos:?}");
        assert!(avisos[0].1.antes >= 900 * MB, "{:?}", avisos[0]);
    }

    #[test]
    fn el_compartido_ignora_los_ficheros_pequenos() {
        let r = RitmoDestino::default();
        let mut usb = copyza_io::DiscoFisico::desconocido("8:16");
        usb.clase = ClaseDisco::Usb;
        r.fijar_discos(&[usb]);
        assert_eq!(r.destinos_usb(), vec![IdDisco("8:16".into())]);
        let mut reloj = Instant::now();
        let mut avisos = 0;
        // 30 s a 100 MB/s en ficheros grandes y después 30 s a 5 MB/s, pero
        // solo con ficheros pequeños: no cuenta.
        for i in 0..6000u64 {
            reloj += Duration::from_millis(10);
            let (tamano, bytes) = if i < 3000 {
                (64 << 20, MB)
            } else {
                (100_000, 50_000)
            };
            r.registrar_trozo(tamano, bytes, reloj);
            avisos += usize::from(r.tomar_caida().is_some());
        }
        assert_eq!(avisos, 0);
        // La misma caída en ficheros grandes sí avisa, y pide un hilo (USB).
        let mut caida = None;
        for _ in 0..1000 {
            reloj += Duration::from_millis(10);
            r.registrar_trozo(64 << 20, 50_000, reloj);
            caida = caida.or(r.tomar_caida());
        }
        assert!(caida.is_some_and(|c| c.bajar_a_un_hilo));
        // Una sola vez.
        r.registrar_trozo(64 << 20, 50_000, reloj + Duration::from_secs(1));
        assert!(r.tomar_caida().is_none());
    }

    #[test]
    fn la_mediana_de_la_ventana() {
        let v: VecDeque<f64> = [3.0, 1.0, 2.0].into();
        assert_eq!(mediana(&v), 2.0);
        let v: VecDeque<f64> = [4.0, 1.0, 2.0, 3.0].into();
        assert_eq!(mediana(&v), 2.5);
        assert_eq!(mediana(&VecDeque::new()), 0.0);
    }
}
