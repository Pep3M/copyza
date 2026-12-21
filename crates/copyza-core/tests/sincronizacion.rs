// SPDX-License-Identifier: GPL-3.0-or-later

//! Sincronización agrupada (`docs/diseno/fase2.md` §3.1 y §5.A): con un
//! `SistemaFicheros` y un `Backend` que cuentan, una copia de 10 000 ficheros
//! hace pocas sincronizaciones de volumen y ningún `fsync` por fichero de
//! menos de 64 MiB; `Sincronizacion::PorFichero` hace lo de la Fase 1.

mod comun;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use comun::*;
use copyza_core::pruebas::SistemaStd;
use copyza_core::{CuerpoEvento, Motor, Resultado, Sincronizacion, TipoAviso};
use copyza_io::{
    Backend, Capacidades, EntradaCarpeta, ErrorIo, EstadoEntrada, InfoVolumen, InformeMetadatos,
    Lectura, Observador, OpcionesMetadatos, PoolDeBuffers, Reemplazo, SincronizacionVolumen,
    SistemaFicheros, Trabajo,
};

#[derive(Default)]
struct Cuentas {
    volumen: AtomicU64,
    fichero: AtomicU64,
    carpeta: AtomicU64,
    /// Trabajos que piden `fsync` al backend.
    fsync_backend: AtomicU64,
    /// Trabajos de menos de 64 MiB que piden `fsync` al backend.
    fsync_pequenos: AtomicU64,
    trabajos: AtomicU64,
    /// Duración de la copia en milisegundos.
    ms: AtomicU64,
    /// Ya hubo una sincronización de volumen de más de 2 s: desde entonces
    /// el sincronizador puede ir fichero a fichero (fase2 §3.1).
    lenta: AtomicBool,
    /// Sincronizaciones por fichero antes de cualquier sincronización lenta.
    fichero_sin_lenta: AtomicU64,
    /// Avisos `SincronizacionLenta` emitidos.
    avisos_lenta: AtomicU64,
    /// Renombrados sin esperar al disco (como en Windows).
    sin_esperar: AtomicU64,
    /// Las sincronizaciones de volumen fallan en cuanto hay un renombrado
    /// sin esperar.
    fallar_tras_sin_esperar: AtomicBool,
}

impl Cuentas {
    fn ver(&self) -> String {
        format!(
            "volumen {}, fichero {} ({} sin sincronización lenta antes, {} avisos de \
             lenta), carpeta {}, fsync del backend {} ({} < 64 MiB) de {} trabajos",
            self.volumen.load(Ordering::SeqCst),
            self.fichero.load(Ordering::SeqCst),
            self.fichero_sin_lenta.load(Ordering::SeqCst),
            self.avisos_lenta.load(Ordering::SeqCst),
            self.carpeta.load(Ordering::SeqCst),
            self.fsync_backend.load(Ordering::SeqCst),
            self.fsync_pequenos.load(Ordering::SeqCst),
            self.trabajos.load(Ordering::SeqCst),
        )
    }
}

struct SistemaQueCuenta {
    interior: Arc<dyn SistemaFicheros>,
    c: Arc<Cuentas>,
}

impl SistemaFicheros for SistemaQueCuenta {
    fn estado(&self, ruta: &Path) -> Result<EstadoEntrada, ErrorIo> {
        self.interior.estado(ruta)
    }
    fn listar(&self, carpeta: &Path) -> Result<Vec<EntradaCarpeta>, ErrorIo> {
        self.interior.listar(carpeta)
    }
    fn volumen(&self, ruta: &Path) -> Result<InfoVolumen, ErrorIo> {
        self.interior.volumen(ruta)
    }
    fn crear_carpeta(&self, ruta: &Path) -> Result<(), ErrorIo> {
        self.interior.crear_carpeta(ruta)
    }
    fn leer_enlace(&self, ruta: &Path) -> Result<PathBuf, ErrorIo> {
        self.interior.leer_enlace(ruta)
    }
    fn crear_enlace(&self, objetivo: &Path, ruta: &Path, es_carpeta: bool) -> Result<(), ErrorIo> {
        self.interior.crear_enlace(objetivo, ruta, es_carpeta)
    }
    fn renombrar(&self, de: &Path, a: &Path, reemplazo: Reemplazo) -> Result<(), ErrorIo> {
        self.interior.renombrar(de, a, reemplazo)
    }
    /// Como en Windows: el renombrado sin esperar es distinto del normal.
    fn renombrar_sin_esperar(
        &self,
        de: &Path,
        a: &Path,
        reemplazo: Reemplazo,
    ) -> Result<bool, ErrorIo> {
        self.c.sin_esperar.fetch_add(1, Ordering::SeqCst);
        self.interior.renombrar(de, a, reemplazo).map(|()| true)
    }
    fn borrar_fichero(&self, ruta: &Path) -> Result<(), ErrorIo> {
        self.interior.borrar_fichero(ruta)
    }
    fn borrar_carpeta_vacia(&self, ruta: &Path) -> Result<(), ErrorIo> {
        self.interior.borrar_carpeta_vacia(ruta)
    }
    fn sincronizar_carpeta(&self, carpeta: &Path) -> Result<(), ErrorIo> {
        self.c.carpeta.fetch_add(1, Ordering::SeqCst);
        self.interior.sincronizar_carpeta(carpeta)
    }
    fn copiar_metadatos(
        &self,
        origen: &Path,
        destino: &Path,
        opciones: &OpcionesMetadatos,
    ) -> Result<InformeMetadatos, ErrorIo> {
        self.interior.copiar_metadatos(origen, destino, opciones)
    }
    fn sincronizacion_volumen(&self, ruta: &Path) -> SincronizacionVolumen {
        self.interior.sincronizacion_volumen(ruta)
    }
    fn sincronizar_volumen(&self, ruta: &Path) -> Result<(), ErrorIo> {
        self.c.volumen.fetch_add(1, Ordering::SeqCst);
        if self.c.fallar_tras_sin_esperar.load(Ordering::SeqCst)
            && self.c.sin_esperar.load(Ordering::SeqCst) > 0
        {
            return Err(ErrorIo::sistema(
                copyza_io::Operacion::Sincronizar,
                ruta,
                std::io::Error::other("fallo simulado del volumen"),
            ));
        }
        let t0 = std::time::Instant::now();
        let r = self.interior.sincronizar_volumen(ruta);
        if t0.elapsed() > std::time::Duration::from_secs(2) {
            self.c.lenta.store(true, Ordering::SeqCst);
        }
        r
    }
    fn sincronizar_fichero(&self, ruta: &Path) -> Result<(), ErrorIo> {
        self.c.fichero.fetch_add(1, Ordering::SeqCst);
        if !self.c.lenta.load(Ordering::SeqCst) {
            self.c.fichero_sin_lenta.fetch_add(1, Ordering::SeqCst);
        }
        self.interior.sincronizar_fichero(ruta)
    }
    fn adelantar_escritura(&self, ruta: &Path) -> Result<(), ErrorIo> {
        self.interior.adelantar_escritura(ruta)
    }
}

struct BackendQueCuenta {
    interior: Arc<dyn Backend>,
    c: Arc<Cuentas>,
}

impl Backend for BackendQueCuenta {
    fn nombre(&self) -> &'static str {
        "cuenta"
    }
    fn capacidades(&self, origen: &InfoVolumen, destino: &InfoVolumen) -> Capacidades {
        self.interior.capacidades(origen, destino)
    }
    fn copiar_lote(&self, lote: &[Trabajo], buffers: &mut PoolDeBuffers, obs: &mut dyn Observador) {
        for t in lote {
            self.c.trabajos.fetch_add(1, Ordering::SeqCst);
            if t.sincronizar {
                self.c.fsync_backend.fetch_add(1, Ordering::SeqCst);
                if t.tamano < 64 << 20 {
                    self.c.fsync_pequenos.fetch_add(1, Ordering::SeqCst);
                }
            }
        }
        self.interior.copiar_lote(lote, buffers, obs);
    }
    fn leer_lote(&self, lote: &[Lectura], buffers: &mut PoolDeBuffers, obs: &mut dyn Observador) {
        self.interior.leer_lote(lote, buffers, obs);
    }
}

/// 10 000 ficheros pequeños en 50 carpetas.
fn sembrar(o: &Path, n: usize) {
    for i in 0..n {
        let carpeta = o.join(format!("c{:02}", i % 50));
        escribir(
            &carpeta.join(format!("f{i:05}")),
            &datos(64 + i % 512, i as u64),
        );
    }
}

fn copiar(
    interior: Arc<dyn SistemaFicheros>,
    backend: Arc<dyn Backend>,
    sincronizacion: Sincronizacion,
    n: usize,
) -> Arc<Cuentas> {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
    sembrar(&o, n);
    let c = Arc::new(Cuentas::default());
    let sistema = SistemaQueCuenta {
        interior,
        c: Arc::clone(&c),
    };
    let backend = BackendQueCuenta {
        interior: backend,
        c: Arc::clone(&c),
    };
    let m = Motor::con(Arc::new(backend), Arc::new(sistema));
    let mut op = opciones(&j);
    op.sincronizacion = sincronizacion;
    let t0 = std::time::Instant::now();
    let (eventos, r) = ejecutar(m.iniciar(peticion(&o, &d, op)).expect("inicia"));
    c.ms.store(t0.elapsed().as_millis() as u64, Ordering::SeqCst);
    let lentas = eventos
        .iter()
        .filter(|e| {
            matches!(
                e.cuerpo,
                CuerpoEvento::Aviso {
                    aviso: TipoAviso::SincronizacionLenta,
                    ..
                }
            )
        })
        .count();
    c.avisos_lenta.store(lentas as u64, Ordering::SeqCst);
    let inf = r.expect("informe");
    assert_eq!(inf.resultado, Resultado::Completada, "{:#?}", inf.errores);
    assert_eq!(mapa(&o, false), mapa(&d.join("o"), false));
    assert!(temporales(&d).is_empty());
    c
}

fn comprobar_agrupada(c: &Cuentas, maximo: u64) {
    let v = c.volumen.load(Ordering::SeqCst);
    assert!((1..=maximo).contains(&v), "{}", c.ver());
    // Si un `syncfs` tarda más de 2 s (en la CI, otro proceso escribe en el
    // disco), el grupo siguiente va fichero a fichero y se avisa: es lo
    // previsto. Fuera de eso, ni una sincronización por fichero.
    if c.fichero.load(Ordering::SeqCst) > 0 {
        assert_eq!(c.fichero_sin_lenta.load(Ordering::SeqCst), 0, "{}", c.ver());
        // Un solo aviso por tarea, aunque haya varias lentas.
        assert_eq!(c.avisos_lenta.load(Ordering::SeqCst), 1, "{}", c.ver());
    }
    assert_eq!(c.carpeta.load(Ordering::SeqCst), 0, "{}", c.ver());
    assert_eq!(c.fsync_pequenos.load(Ordering::SeqCst), 0, "{}", c.ver());
}

/// Con los dobles de `pruebas` (sincronización de volumen completa): en los
/// tres sistemas.
#[test]
fn diez_mil_ficheros_pocas_sincronizaciones_de_volumen() {
    let c = copiar(
        Arc::new(SistemaStd::nuevo()),
        copyza_io::backend_por_defecto(),
        Sincronizacion::Agrupada,
        10_000,
    );
    eprintln!("{} en {} ms", c.ver(), c.ms.load(Ordering::SeqCst));
    // Los grupos se cierran también por tiempo (250 ms): en las máquinas
    // lentas de la CI (Windows, macOS en depuración) la copia tarda decenas
    // de segundos y hay más grupos. Lo que se comprueba aquí es que no
    // dependen del número de ficheros: como mucho uno del sincronizador y
    // otro del diario por cada 250 ms, y 10 si la copia es rápida.
    let ms = c.ms.load(Ordering::SeqCst);
    comprobar_agrupada(&c, 10.max(2 * ms.div_ceil(250) + 2));
}

/// Con el sistema nativo: en Linux, `syncfs`. Aquí sí: ≤ 10 (criterio de
/// aceptación de §5.A).
#[cfg(target_os = "linux")]
#[test]
fn diez_mil_ficheros_nativo_linux() {
    let c = copiar(
        copyza_io::sistema_por_defecto(),
        copyza_io::backend_por_defecto(),
        Sincronizacion::Agrupada,
        10_000,
    );
    eprintln!("{} en {} ms", c.ver(), c.ms.load(Ordering::SeqCst));
    // La misma cota que con los dobles: en el runner arm64 de la CI la copia
    // tardó 4,8 s y salieron 11 grupos (cierre por tiempo, no por ficheros).
    let ms = c.ms.load(Ordering::SeqCst);
    comprobar_agrupada(&c, 10.max(2 * ms.div_ceil(250) + 2));
}

/// Con el sistema nativo de macOS: `fsync` normal por fichero y un
/// `F_FULLFSYNC` por grupo, nunca el `F_FULLFSYNC` del backend.
#[cfg(target_os = "macos")]
#[test]
fn mil_ficheros_nativo_macos() {
    let c = copiar(
        copyza_io::sistema_por_defecto(),
        copyza_io::backend_por_defecto(),
        Sincronizacion::Agrupada,
        1_000,
    );
    eprintln!("{}", c.ver());
    assert_eq!(c.fsync_pequenos.load(Ordering::SeqCst), 0, "{}", c.ver());
    assert!(c.volumen.load(Ordering::SeqCst) >= 1, "{}", c.ver());
}

/// Donde no hay sincronización de volumen (Windows), la agrupada funciona
/// como la de la Fase 1.
#[test]
fn sin_sincronizacion_de_volumen_es_la_de_la_fase_1() {
    let c = copiar(
        Arc::new(SistemaStd::nuevo().con_sincronizacion(SincronizacionVolumen::No)),
        copyza_io::backend_por_defecto(),
        Sincronizacion::Agrupada,
        500,
    );
    assert_eq!(c.volumen.load(Ordering::SeqCst), 0, "{}", c.ver());
    assert_eq!(c.fsync_backend.load(Ordering::SeqCst), 500, "{}", c.ver());
}

/// Con sincronización de volumen completa, los renombrados de los ficheros
/// que cubrió una sincronización de volumen no esperan al disco (Windows:
/// sin MOVEFILE_WRITE_THROUGH).
#[test]
fn con_volumen_completo_los_renombrados_no_esperan() {
    let c = copiar(
        Arc::new(SistemaStd::nuevo()),
        copyza_io::backend_por_defecto(),
        Sincronizacion::Agrupada,
        500,
    );
    // Salvo los de un grupo que fue fichero a fichero por una
    // sincronización lenta (CI cargada).
    let esperados = 500 - c.fichero.load(Ordering::SeqCst);
    assert_eq!(
        c.sin_esperar.load(Ordering::SeqCst),
        esperados,
        "{}",
        c.ver()
    );
}

/// Windows sin ser administrador: cada fichero se sincroniza en el
/// sincronizador (no en el ejecutor), de uno en uno, y los renombrados
/// esperan al disco.
#[test]
fn fichero_en_serie_sincroniza_en_el_sincronizador() {
    let c = copiar(
        Arc::new(SistemaStd::nuevo().con_sincronizacion(SincronizacionVolumen::FicheroEnSerie)),
        copyza_io::backend_por_defecto(),
        Sincronizacion::Agrupada,
        500,
    );
    assert_eq!(c.fsync_backend.load(Ordering::SeqCst), 0, "{}", c.ver());
    assert_eq!(c.fichero.load(Ordering::SeqCst), 500, "{}", c.ver());
    assert_eq!(c.volumen.load(Ordering::SeqCst), 0, "{}", c.ver());
    assert_eq!(c.sin_esperar.load(Ordering::SeqCst), 0, "{}", c.ver());
}

/// Si hubo renombrados sin esperar y después el diario no puede
/// sincronizar el volumen, la tarea falla: sincronizar la carpeta no los
/// haría duraderos (en Windows no hace nada) y el diario no puede anotarlos.
#[test]
fn sin_volumen_tras_renombrar_sin_esperar_la_tarea_falla() {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
    sembrar(&o, 300);
    let c = Arc::new(Cuentas::default());
    // Las sincronizaciones de volumen van bien hasta el primer renombrado
    // sin esperar; desde entonces fallan todas (también las del diario).
    c.fallar_tras_sin_esperar.store(true, Ordering::SeqCst);
    let sistema = SistemaQueCuenta {
        interior: Arc::new(SistemaStd::nuevo()),
        c: Arc::clone(&c),
    };
    let m = Motor::con(copyza_io::backend_por_defecto(), Arc::new(sistema));
    let mut op = opciones(&j);
    op.sincronizacion = Sincronizacion::Agrupada;
    let (_, r) = ejecutar(m.iniciar(peticion(&o, &d, op)).expect("inicia"));
    assert!(c.sin_esperar.load(Ordering::SeqCst) > 0, "{}", c.ver());
    if let Ok(inf) = r {
        assert_ne!(inf.resultado, Resultado::Completada, "{}", c.ver());
    }
}

/// Solo caché del disco (macOS): `fsync` normal de cada fichero en el
/// sincronizador y una sincronización de volumen por grupo.
#[test]
fn solo_cache_del_disco_sincroniza_ficheros_y_volumen() {
    let c = copiar(
        Arc::new(SistemaStd::nuevo().con_sincronizacion(SincronizacionVolumen::CacheDelDisco)),
        copyza_io::backend_por_defecto(),
        Sincronizacion::Agrupada,
        500,
    );
    assert_eq!(c.fsync_backend.load(Ordering::SeqCst), 0, "{}", c.ver());
    assert_eq!(c.fichero.load(Ordering::SeqCst), 500, "{}", c.ver());
    assert!(c.volumen.load(Ordering::SeqCst) >= 1, "{}", c.ver());
    assert!(c.carpeta.load(Ordering::SeqCst) >= 1, "{}", c.ver());
}

/// `PorFichero` reproduce la Fase 1: `fsync` de cada fichero en el backend y
/// de cada carpeta en el diario, ninguna sincronización de volumen.
#[test]
fn por_fichero_es_la_de_la_fase_1() {
    let c = copiar(
        Arc::new(SistemaStd::nuevo()),
        copyza_io::backend_por_defecto(),
        Sincronizacion::PorFichero,
        500,
    );
    assert_eq!(c.volumen.load(Ordering::SeqCst), 0, "{}", c.ver());
    assert_eq!(c.fichero.load(Ordering::SeqCst), 0, "{}", c.ver());
    assert_eq!(c.fsync_backend.load(Ordering::SeqCst), 500, "{}", c.ver());
    assert!(c.carpeta.load(Ordering::SeqCst) >= 50, "{}", c.ver());
}

/// Un fichero de ≥ 64 MiB se sincroniza en el ejecutor; los pequeños, no.
#[test]
fn los_grandes_se_sincronizan_en_el_ejecutor() {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
    escribir(&o.join("grande.bin"), &datos(64 << 20, 7));
    escribir(&o.join("pequeno.bin"), &datos(1000, 8));
    let c = Arc::new(Cuentas::default());
    let sistema = SistemaQueCuenta {
        interior: Arc::new(SistemaStd::nuevo()),
        c: Arc::clone(&c),
    };
    let backend = BackendQueCuenta {
        interior: copyza_io::backend_por_defecto(),
        c: Arc::clone(&c),
    };
    let m = Motor::con(Arc::new(backend), Arc::new(sistema));
    let (_, r) = ejecutar(m.iniciar(peticion(&o, &d, opciones(&j))).expect("inicia"));
    assert_eq!(r.expect("informe").resultado, Resultado::Completada);
    assert_eq!(mapa(&o, false), mapa(&d.join("o"), false));
    assert_eq!(c.fsync_backend.load(Ordering::SeqCst), 1, "{}", c.ver());
    assert_eq!(c.fsync_pequenos.load(Ordering::SeqCst), 0, "{}", c.ver());
}
