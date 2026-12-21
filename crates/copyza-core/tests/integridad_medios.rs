// SPDX-License-Identifier: GPL-3.0-or-later

//! Disco lleno, errores de medio y origen cambiante (§9.E.4-6 de
//! `docs/diseno/fase1.md`).
//!
//! Sin root no hay tmpfs pequeño ni `dm-flakey`, así que los fallos se
//! inyectan con un doble que envuelve un backend real (el nativo de
//! copyza-io o `BackendStd`) y corta un fichero **a mitad**: el backend ya
//! entregó parte de los datos al observador (el hash va a medias) y escribió
//! parte del temporal cuando llega el `EIO` o el `ENOSPC` (con el `errno`
//! real, como lo devolvería el sistema). Se comprueba:
//!
//! - la copia sigue con lo demás;
//! - el error queda en el informe con su tipo, causa, código del sistema y
//!   sugerencia;
//! - ningún nombre final aparece con contenido distinto del origen y no
//!   quedan temporales;
//! - con un fallo pasajero, el reintento rehace el fichero entero (el hash
//!   del intento fallido no se mezcla con el siguiente);
//! - con `ENOSPC`, la tarea se pausa (`sin_espacio`) y termina al reanudar o
//!   se puede cancelar y reanudar desde el diario.

#![cfg(unix)]

mod apoyo_integridad;

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use apoyo_integridad::*;
use copyza_core::pruebas::{BackendStd, Efecto, OpFallo, Regla, SistemaConFallos, SistemaStd};
use copyza_core::{
    CuerpoEvento, EstadoTarea, Etapa, Evento, Informe, Motor, Operacion, Resultado, TipoAviso,
    TipoError,
};
use copyza_io::{
    Backend, Capacidades, ErrorIo, Hecho, IdTrabajo, InfoVolumen, Lectura, Observador,
    PoolDeBuffers, SistemaFicheros, Trabajo,
};

/// `errno` de Linux y macOS (iguales en los dos).
const EIO: i32 = 5;
const ENOSPC: i32 = 28;

/// Dónde cortar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Donde {
    /// Al escribir el temporal (`copiar_lote`; error de escritura).
    Escritura,
    /// Al leer el origen (`copiar_lote`; error de lectura).
    LecturaOrigen,
    /// Al releer el temporal para verificarlo (`leer_lote`).
    Verificacion,
}

/// Un fallo a mitad de fichero.
struct Fallo {
    donde: Donde,
    /// Nombre del fichero de origen (copiar) o tamaño del fichero
    /// (verificar: el temporal tiene un nombre opaco).
    nombre: Option<&'static str>,
    tamano: Option<u64>,
    /// Bytes que pasan antes del fallo.
    tras_bytes: u64,
    errno: i32,
    /// Como mucho tantas veces (None: siempre).
    veces: Option<u32>,
    disparos: AtomicU32,
}

impl Fallo {
    fn nuevo(donde: Donde, errno: i32) -> Self {
        Self {
            donde,
            nombre: None,
            tamano: None,
            tras_bytes: 0,
            errno,
            veces: None,
            disparos: AtomicU32::new(0),
        }
    }
    fn en(mut self, nombre: &'static str) -> Self {
        self.nombre = Some(nombre);
        self
    }
    fn de_tamano(mut self, t: u64) -> Self {
        self.tamano = Some(t);
        self
    }
    fn tras(mut self, bytes: u64) -> Self {
        self.tras_bytes = bytes;
        self
    }
    fn veces(mut self, n: u32) -> Self {
        self.veces = Some(n);
        self
    }

    fn casa(&self, donde: Donde, ruta: &Path, tamano: u64) -> bool {
        if donde != self.donde
            || self
                .nombre
                .is_some_and(|n| ruta.file_name() != Some(n.as_ref()))
            || self.tamano.is_some_and(|t| t != tamano)
        {
            return false;
        }
        let n = self.disparos.fetch_add(1, Ordering::SeqCst);
        if self.veces.is_some_and(|v| n >= v) {
            self.disparos.fetch_sub(1, Ordering::SeqCst);
            return false;
        }
        true
    }

    fn disparos(&self) -> u32 {
        self.disparos.load(Ordering::SeqCst)
    }
}

/// Backend averiado: envuelve otro y corta los ficheros elegidos a mitad.
struct BackendAveriado {
    interior: Arc<dyn Backend>,
    fallos: Vec<Fallo>,
}

/// Deja pasar trozos hasta `limite` y entonces pide abandonar el fichero (el
/// backend de dentro borra su temporal); después sustituye el `Cancelado`
/// por el error de medio.
struct Cortador<'a> {
    obs: &'a mut dyn Observador,
    limite: Option<u64>,
    cortado: bool,
    error: Option<ErrorIo>,
}

impl Observador for Cortador<'_> {
    fn trozo(&mut self, id: IdTrabajo, desp: u64, datos: &[u8]) -> copyza_io::Control {
        if self.limite.is_some_and(|l| desp + datos.len() as u64 > l) {
            self.cortado = true;
            return copyza_io::Control::Cancelar;
        }
        self.obs.trozo(id, desp, datos)
    }

    fn hueco(&mut self, id: IdTrabajo, desp: u64, longitud: u64) -> copyza_io::Control {
        self.obs.hueco(id, desp, longitud)
    }

    fn terminado(&mut self, id: IdTrabajo, r: Result<Hecho, ErrorIo>) {
        let r = match (self.cortado, r) {
            (true, Err(ErrorIo::Cancelado)) => Err(self.error.take().expect("error preparado")),
            (_, r) => r,
        };
        self.obs.terminado(id, r);
    }
}

impl BackendAveriado {
    fn fallo(&self, donde: Donde, ruta: &Path, tamano: u64) -> Option<(u64, i32)> {
        self.fallos
            .iter()
            .find(|f| f.casa(donde, ruta, tamano))
            .map(|f| (f.tras_bytes, f.errno))
    }
}

impl Backend for BackendAveriado {
    fn nombre(&self) -> &'static str {
        "averiado"
    }

    fn capacidades(&self, o: &InfoVolumen, d: &InfoVolumen) -> Capacidades {
        // Siempre flujo: así los datos pasan por el observador.
        let mut c = self.interior.capacidades(o, d);
        c.clonar = copyza_io::Soporte::No;
        c.en_nucleo = copyza_io::Soporte::No;
        c
    }

    fn copiar_lote(&self, lote: &[Trabajo], buffers: &mut PoolDeBuffers, obs: &mut dyn Observador) {
        for t in lote {
            let f = self
                .fallo(Donde::Escritura, &t.origen, t.tamano)
                .map(|f| (f, copyza_io::Operacion::Escribir, t.destino.clone()))
                .or_else(|| {
                    self.fallo(Donde::LecturaOrigen, &t.origen, t.tamano)
                        .map(|f| (f, copyza_io::Operacion::Leer, t.origen.clone()))
                });
            let mut c = Cortador {
                obs: &mut *obs,
                limite: f.as_ref().map(|((l, _), _, _)| *l),
                cortado: false,
                error: f.map(|((_, errno), op, ruta)| {
                    ErrorIo::sistema(op, ruta, io::Error::from_raw_os_error(errno))
                }),
            };
            self.interior
                .copiar_lote(std::slice::from_ref(t), buffers, &mut c);
        }
    }

    fn leer_lote(&self, lote: &[Lectura], buffers: &mut PoolDeBuffers, obs: &mut dyn Observador) {
        for l in lote {
            let es_temporal = l.ruta.file_name().is_some_and(copyza_core::es_temporal);
            let f = es_temporal
                .then(|| self.fallo(Donde::Verificacion, &l.ruta, l.tamano))
                .flatten();
            let mut c = Cortador {
                obs: &mut *obs,
                limite: f.map(|(l, _)| l),
                cortado: false,
                error: f.map(|(_, errno)| {
                    ErrorIo::sistema(
                        copyza_io::Operacion::Leer,
                        &l.ruta,
                        io::Error::from_raw_os_error(errno),
                    )
                }),
            };
            self.interior
                .leer_lote(std::slice::from_ref(l), buffers, &mut c);
        }
    }
}

// ---- escenario ----

const GRANDE: u64 = (3 << 20) + 17;
const MEDIANO: u64 = 700_001;

fn sembrar(o: &Path) {
    escribir(&o.join("grande.bin"), &datos(GRANDE as usize, 1));
    escribir(&o.join("sub/mediano.bin"), &datos(MEDIANO as usize, 2));
    for i in 0..12u64 {
        escribir(
            &o.join(format!("pequenos/p{i:02}.txt")),
            &datos(50 + i as usize * 13, 10 + i),
        );
    }
}

#[derive(Debug, Clone, Copy)]
enum Interior {
    Nativo,
    Std,
}

fn backend(interior: Interior, fallos: Vec<Fallo>) -> Arc<BackendAveriado> {
    let interior: Arc<dyn Backend> = match interior {
        Interior::Nativo => copyza_io::backend_por_defecto(),
        Interior::Std => Arc::new(BackendStd::nuevo()),
    };
    Arc::new(BackendAveriado { interior, fallos })
}

fn sistema(interior: Interior) -> Arc<dyn SistemaFicheros> {
    match interior {
        Interior::Nativo => copyza_io::sistema_por_defecto(),
        Interior::Std => Arc::new(SistemaStd::nuevo()),
    }
}

struct Escenario {
    _t: tempfile::TempDir,
    o: PathBuf,
    d: PathBuf,
    j: PathBuf,
    antes: BTreeMap<PathBuf, Nodo>,
}

impl Escenario {
    fn nuevo() -> Self {
        let t = tempfile::tempdir().expect("tmp");
        let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
        sembrar(&o);
        std::fs::create_dir_all(&d).expect("d");
        let antes = arbol(&o);
        Self {
            _t: t,
            o,
            d,
            j,
            antes,
        }
    }

    fn peticion(&self, operacion: Operacion) -> copyza_core::Peticion {
        peticion(operacion, &self.o, &self.d, opciones(&self.j))
    }

    /// Nada en el destino distinto del origen y sin temporales.
    fn destino_sin_corruptos(&self) {
        for (rel, nodo) in arbol(&self.d.join("o")) {
            assert!(
                !copyza_core::es_temporal(rel.file_name().unwrap_or_default()),
                "queda el temporal {}",
                rel.display()
            );
            assert_eq!(
                Some(&nodo),
                self.antes.get(&rel),
                "«{}» distinto del origen",
                rel.display()
            );
        }
    }
}

fn error_de<'a>(inf: &'a Informe, nombre: &str) -> &'a copyza_core::ErrorCopia {
    inf.errores
        .iter()
        .find(|e| e.ruta.ruta().file_name() == Some(nombre.as_ref()))
        .unwrap_or_else(|| panic!("sin error para {nombre}: {:#?}", inf.errores))
}

fn hay_reintento(ev: &[Evento], tipo: TipoError) -> bool {
    ev.iter()
        .any(|e| matches!(&e.cuerpo, CuerpoEvento::Reintento { error, .. } if error.tipo == tipo))
}

// ---- errores de medio (EIO) ----

/// EIO una sola vez a mitad de escribir el fichero grande: se reintenta y el
/// fichero queda entero (si el hash del intento roto se arrastrara, la
/// verificación fallaría).
#[test]
fn eio_pasajero_al_escribir_se_reintenta_entero() {
    for interior in [Interior::Nativo, Interior::Std] {
        let e = Escenario::nuevo();
        let b = backend(
            interior,
            vec![
                Fallo::nuevo(Donde::Escritura, EIO)
                    .en("grande.bin")
                    .tras(1 << 20)
                    .veces(1),
            ],
        );
        let m = Motor::con(b.clone(), sistema(interior));
        let (ev, r) = ejecutar(m.iniciar(e.peticion(Operacion::Copiar)).expect("inicia"));
        let inf = r.expect("informe");
        assert_eq!(
            b.fallos[0].disparos(),
            1,
            "{interior:?}: el fallo no ocurrió"
        );
        assert_eq!(
            inf.resultado,
            Resultado::Completada,
            "{interior:?}: {:#?}",
            inf.errores
        );
        assert!(hay_reintento(&ev, TipoError::Dispositivo), "{interior:?}");
        assert_eq!(arbol(&e.d.join("o")), e.antes, "{interior:?}");
        assert!(temporales(&e.d).is_empty());
    }
}

/// EIO permanente a mitad de escribir o de leer el origen: el fichero acaba
/// en el informe como `dispositivo`, con `errno`, causa y sugerencia, tras
/// los reintentos; el resto se copia; no queda ni el nombre final ni el
/// temporal.
#[test]
fn eio_permanente_al_escribir_o_leer_el_origen() {
    for interior in [Interior::Nativo, Interior::Std] {
        for donde in [Donde::Escritura, Donde::LecturaOrigen] {
            let e = Escenario::nuevo();
            let b = backend(
                interior,
                vec![Fallo::nuevo(donde, EIO).en("grande.bin").tras(2 << 20)],
            );
            let m = Motor::con(b, sistema(interior));
            let (ev, r) = ejecutar(m.iniciar(e.peticion(Operacion::Copiar)).expect("inicia"));
            let inf = r.expect("informe");
            let caso = format!("{interior:?} {donde:?}");
            assert_eq!(inf.resultado, Resultado::CompletadaConErrores, "{caso}");
            assert_eq!(inf.errores.len(), 1, "{caso}: {:#?}", inf.errores);
            let err = error_de(&inf, "grande.bin");
            assert_eq!(err.tipo, TipoError::Dispositivo, "{caso}");
            assert_eq!(err.codigo_so, Some(EIO), "{caso}");
            assert!(
                !err.causa.is_empty() && !err.sugerencia.texto.is_empty(),
                "{caso}"
            );
            assert_eq!(err.intentos, 3, "{caso}");
            assert!(hay_reintento(&ev, TipoError::Dispositivo), "{caso}");
            assert!(!e.d.join("o/grande.bin").exists(), "{caso}");
            e.destino_sin_corruptos();
            let ficheros = e
                .antes
                .values()
                .filter(|n| matches!(n, Nodo::Fichero { .. }))
                .count();
            assert_eq!(inf.ficheros as usize, ficheros - 1, "{caso}");
            // Terminada con errores: no queda como pendiente.
            assert!(copyza_core::pendientes(Some(&e.j)).expect("p").is_empty());
        }
    }
}

/// EIO al releer el temporal para verificarlo: una vez → reintento y bien;
/// siempre → error y el nombre final no aparece.
#[test]
fn eio_al_verificar() {
    for interior in [Interior::Nativo, Interior::Std] {
        for veces in [Some(1), None] {
            let e = Escenario::nuevo();
            let mut f = Fallo::nuevo(Donde::Verificacion, EIO)
                .de_tamano(MEDIANO)
                .tras(300_000);
            if let Some(v) = veces {
                f = f.veces(v);
            }
            let b = backend(interior, vec![f]);
            let m = Motor::con(b.clone(), sistema(interior));
            let (_, r) = ejecutar(m.iniciar(e.peticion(Operacion::Copiar)).expect("inicia"));
            let inf = r.expect("informe");
            let caso = format!("{interior:?} {veces:?}");
            assert!(b.fallos[0].disparos() >= 1, "{caso}: no se verificó");
            e.destino_sin_corruptos();
            if veces.is_some() {
                assert_eq!(
                    inf.resultado,
                    Resultado::Completada,
                    "{caso}: {:#?}",
                    inf.errores
                );
                assert_eq!(arbol(&e.d.join("o")), e.antes, "{caso}");
            } else {
                assert_eq!(inf.errores.len(), 1, "{caso}: {:#?}", inf.errores);
                let err = error_de(&inf, "mediano.bin");
                assert_eq!(err.tipo, TipoError::Dispositivo, "{caso}");
                assert!(!err.sugerencia.texto.is_empty(), "{caso}");
                assert!(!e.d.join("o/sub/mediano.bin").exists(), "{caso}");
            }
        }
    }
}

/// Mover con EIO permanente en un fichero: ese fichero sigue entero en el
/// origen (nunca se borra un origen sin destino confirmado).
#[test]
fn mover_con_eio_no_pierde_el_origen() {
    let e = Escenario::nuevo();
    // Otro volumen simulado: mover = copiar + borrar el origen.
    let sistema = SistemaStd::nuevo().con_volumen(&e.d, SistemaStd::volumen_generico(31_337));
    let b = backend(
        Interior::Std,
        vec![
            Fallo::nuevo(Donde::Escritura, EIO)
                .en("grande.bin")
                .tras(1 << 20),
        ],
    );
    let m = Motor::con(b, Arc::new(sistema));
    let (_, r) = ejecutar(m.iniciar(e.peticion(Operacion::Mover)).expect("inicia"));
    let inf = r.expect("informe");
    assert_eq!(inf.resultado, Resultado::CompletadaConErrores);
    assert_eq!(
        arbol(&e.o).get(Path::new("grande.bin")),
        e.antes.get(Path::new("grande.bin")),
        "el origen del fichero fallido tiene que seguir entero"
    );
    assert!(!e.d.join("o/grande.bin").exists());
    e.destino_sin_corruptos();
    // Lo demás se movió.
    assert!(!e.o.join("sub/mediano.bin").exists());
}

/// `fsync` de una carpeta con EIO: sin él no se puede garantizar la
/// reanudación, así que la tarea falla (§3, paso 9) sin anotar nada como
/// hecho; al mover no se borra ningún origen. Reanudar con el disco sano
/// termina bien.
#[test]
fn eio_al_sincronizar_la_carpeta_falla_la_tarea_sin_perder_nada() {
    for operacion in [Operacion::Copiar, Operacion::Mover] {
        let e = Escenario::nuevo();
        let interior =
            Arc::new(SistemaStd::nuevo().con_volumen(&e.d, SistemaStd::volumen_generico(31_337)));
        // Con sincronización agrupada, las carpetas se hacen duraderas con la
        // sincronización del volumen; si falla, el diario cae a la de cada
        // carpeta, que también falla.
        let sistema = SistemaConFallos::nuevo(interior.clone())
            .con(Regla::nueva(
                OpFallo::SincronizarCarpeta,
                Efecto::Error(io::ErrorKind::Other),
            ))
            .con(Regla::nueva(
                OpFallo::SincronizarVolumen,
                Efecto::Error(io::ErrorKind::Other),
            ));
        let m = Motor::con(Arc::new(BackendStd::nuevo()), Arc::new(sistema));
        let (_, r) = ejecutar(m.iniciar(e.peticion(operacion)).expect("inicia"));
        assert!(
            r.is_err(),
            "{operacion:?}: la tarea tenía que fallar: {r:?}"
        );
        e.destino_sin_corruptos();
        assert_eq!(
            arbol(&e.o),
            e.antes,
            "{operacion:?}: no se borra ningún origen"
        );
        let pend = diarios(&e.j);
        assert_eq!(pend.len(), 1, "{operacion:?}");
        let m = Motor::con(Arc::new(BackendStd::nuevo()), interior);
        let (_, r) = ejecutar(m.reanudar(&pend[0]).expect("reanuda"));
        let inf = r.expect("informe");
        assert_eq!(inf.resultado, Resultado::Completada, "{:#?}", inf.errores);
        assert_eq!(arbol(&e.d.join("o")), e.antes);
        assert!(temporales(&e.d).is_empty());
        if operacion == Operacion::Mover {
            assert!(!e.o.exists());
        }
    }
}

/// EIO al aplicar metadatos: aviso `metadatos_parciales`, el fichero se
/// copia igual.
#[test]
fn eio_en_metadatos_es_un_aviso() {
    let e = Escenario::nuevo();
    let sistema = SistemaConFallos::nuevo(Arc::new(SistemaStd::nuevo()))
        .con(Regla::nueva(OpFallo::Metadatos, Efecto::Error(io::ErrorKind::Other)).en_ruta("sub"));
    let m = Motor::con(Arc::new(BackendStd::nuevo()), Arc::new(sistema));
    let (ev, r) = ejecutar(m.iniciar(e.peticion(Operacion::Copiar)).expect("inicia"));
    let inf = r.expect("informe");
    assert!(inf.avisos >= 1, "{inf:#?}");
    assert!(ev.iter().any(|x| matches!(
        &x.cuerpo,
        CuerpoEvento::Aviso {
            aviso: TipoAviso::MetadatosParciales,
            ..
        }
    )));
    assert_eq!(arbol(&e.d.join("o")), e.antes);
}

// ---- disco lleno (ENOSPC) ----

/// Ejecuta la tarea; cada vez que llega `espacio_insuficiente` (la tarea
/// está en `sin_espacio`) comprueba que no quedan temporales ni nombres
/// finales a medias y llama a `al_llenarse`. Devuelve eventos, informe y
/// cuántas veces se llenó.
///
/// Reacciona a `espacio_insuficiente` y no al evento `estado`: ver
/// `cada_pausa_por_espacio_emite_su_estado`.
fn con_disco_lleno(
    e: &Escenario,
    m: &Motor,
    operacion: Operacion,
    mut al_llenarse: impl FnMut(u32, &copyza_core::Mando),
) -> (Vec<Evento>, Result<Informe, copyza_core::ErrorMotor>, u32) {
    let tarea = m.iniciar(e.peticion(operacion)).expect("inicia");
    let mando = tarea.mando();
    let mut ev = Vec::new();
    let mut llenos = 0;
    for x in tarea.eventos().iter() {
        if let CuerpoEvento::EspacioInsuficiente { .. } = x.cuerpo {
            llenos += 1;
            // Lo ya escrito se termina (fsync, que en macOS es F_FULLFSYNC y en
            // los runners lentos tarda segundos, verificación y renombrado): se
            // le da margen. Un temporal abandonado y no borrado sigue fallando.
            let limite = Instant::now() + Duration::from_secs(30);
            while !temporales(&e.d).is_empty() && Instant::now() < limite {
                std::thread::sleep(Duration::from_millis(5));
            }
            let t = temporales(&e.d);
            assert!(t.is_empty(), "temporales en sin_espacio: {t:?}");
            e.destino_sin_corruptos();
            al_llenarse(llenos, &mando);
        }
        ev.push(x);
    }
    (ev, tarea.esperar(), llenos)
}

/// Cada vez que la tarea se pausa por falta de espacio tiene que llegar un
/// evento `estado: sin_espacio` (§7.2: `estado` = cambio de `EstadoTarea`), y
/// al reanudar uno `en_curso`. Una interfaz que espere el `estado` para
/// mostrar «sin espacio» y el botón de reanudar se queda colgada si no llega.
#[test]
fn cada_pausa_por_espacio_emite_su_estado() {
    let e = Escenario::nuevo();
    let b = backend(
        Interior::Std,
        vec![
            Fallo::nuevo(Donde::Escritura, ENOSPC)
                .en("grande.bin")
                .tras(1 << 20)
                .veces(2),
        ],
    );
    let m = Motor::con(b, sistema(Interior::Std));
    let tarea = m.iniciar(e.peticion(Operacion::Copiar)).expect("inicia");
    let mando = tarea.mando();
    // Vigilante: si en 10 s no termina, se cancela para que el test falle
    // en vez de colgarse.
    let vigilante = {
        let mando = mando.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(10));
            let _ = mando.cancelar();
        })
    };
    let mut insuficientes = 0;
    let mut pausas = 0;
    for x in tarea.eventos().iter() {
        match x.cuerpo {
            CuerpoEvento::EspacioInsuficiente { .. } => insuficientes += 1,
            CuerpoEvento::Estado {
                estado: EstadoTarea::SinEspacio,
                ..
            } => {
                pausas += 1;
                mando.reanudar().expect("reanudar");
            }
            _ => {}
        }
    }
    let inf = tarea.esperar().expect("informe");
    drop(vigilante);
    assert_eq!(
        inf.resultado,
        Resultado::Completada,
        "se colgó en sin_espacio sin evento de estado ({insuficientes} espacio_insuficiente, \
         {pausas} estado sin_espacio)"
    );
    assert_eq!(insuficientes, pausas);
}

/// ENOSPC a mitad del fichero grande (2 veces): la tarea se pausa, se
/// reanuda con el mando y termina con todo idéntico.
#[test]
fn enospc_a_mitad_pausa_y_reanudar_termina() {
    for interior in [Interior::Nativo, Interior::Std] {
        for donde in [Donde::Escritura, Donde::LecturaOrigen] {
            let e = Escenario::nuevo();
            let b = backend(
                interior,
                vec![
                    Fallo::nuevo(donde, ENOSPC)
                        .en("grande.bin")
                        .tras(1 << 20)
                        .veces(2),
                ],
            );
            let m = Motor::con(b, sistema(interior));
            let (ev, r, llenos) = con_disco_lleno(&e, &m, Operacion::Copiar, |_, mando| {
                mando.reanudar().expect("reanudar");
            });
            let caso = format!("{interior:?} {donde:?}");
            let inf = r.expect("informe");
            assert!(llenos >= 1, "{caso}: no pasó a sin_espacio");
            assert!(
                ev.iter()
                    .any(|x| matches!(x.cuerpo, CuerpoEvento::EspacioInsuficiente { .. })),
                "{caso}"
            );
            assert_eq!(
                inf.resultado,
                Resultado::Completada,
                "{caso}: {:#?}",
                inf.errores
            );
            assert_eq!(arbol(&e.d.join("o")), e.antes, "{caso}");
            assert!(temporales(&e.d).is_empty(), "{caso}");
        }
    }
}

/// ENOSPC que no se arregla: se cancela desde `sin_espacio`; queda un diario
/// reanudable y, con espacio, `Motor::reanudar` termina la copia (también al
/// mover entre volúmenes, sin perder nada por el camino).
#[test]
fn enospc_persistente_cancelar_y_reanudar_del_diario() {
    for operacion in [Operacion::Copiar, Operacion::Mover] {
        let e = Escenario::nuevo();
        let interior =
            Arc::new(SistemaStd::nuevo().con_volumen(&e.d, SistemaStd::volumen_generico(31_337)));
        let b = backend(
            Interior::Std,
            vec![
                Fallo::nuevo(Donde::Escritura, ENOSPC)
                    .en("mediano.bin")
                    .tras(4096),
            ],
        );
        let m = Motor::con(b, interior.clone());
        let (_, r, llenos) = con_disco_lleno(&e, &m, operacion, |n, mando| {
            if n >= 2 {
                mando.cancelar().expect("cancelar");
            } else {
                mando.reanudar().expect("reanudar");
            }
        });
        assert!(llenos >= 2, "{operacion:?}");
        let inf = r.expect("informe");
        assert_eq!(inf.resultado, Resultado::Cancelada, "{operacion:?}");
        e.destino_sin_corruptos();
        assert!(temporales(&e.d).is_empty());
        if operacion == Operacion::Mover {
            assert_eq!(
                arbol(&e.o).get(Path::new("sub/mediano.bin")),
                e.antes.get(Path::new("sub/mediano.bin")),
                "el origen del fichero que no cabía sigue entero"
            );
        }
        let pend = copyza_core::pendientes(Some(&e.j)).expect("p");
        assert_eq!(pend.len(), 1, "{operacion:?}: reanudable");
        let m = Motor::con(Arc::new(BackendStd::nuevo()), interior);
        let (_, r) = ejecutar(m.reanudar(&pend[0].ruta).expect("reanuda"));
        let inf = r.expect("informe");
        assert_eq!(inf.resultado, Resultado::Completada, "{:#?}", inf.errores);
        assert_eq!(arbol(&e.d.join("o")), e.antes, "{operacion:?}");
        assert!(temporales(&e.d).is_empty());
        if operacion == Operacion::Mover {
            assert!(!e.o.exists());
        }
    }
}

/// ENOSPC y EIO al renombrar el temporal al nombre final (una vez cada uno):
/// nunca queda el nombre final a medias ni un temporal; al final, todo
/// copiado.
#[test]
fn fallo_al_renombrar_una_vez() {
    for kind in [io::ErrorKind::StorageFull, io::ErrorKind::Other] {
        let e = Escenario::nuevo();
        let sistema = SistemaConFallos::nuevo(Arc::new(SistemaStd::nuevo())).con(
            Regla::nueva(OpFallo::Renombrar, Efecto::Error(kind))
                .en_ruta("p03")
                .veces(1),
        );
        let m = Motor::con(Arc::new(BackendStd::nuevo()), Arc::new(sistema));
        let (_, r, _) = con_disco_lleno(&e, &m, Operacion::Copiar, |_, mando| {
            mando.reanudar().expect("reanudar");
        });
        let inf = r.expect("informe");
        e.destino_sin_corruptos();
        let falta = !e.d.join("o/pequenos/p03.txt").exists();
        if falta {
            let err = error_de(&inf, "p03.txt");
            assert!(!err.causa.is_empty(), "{err:?}");
            // Todos traen sugerencia, también `Otro` (sin errno conocido).
            assert!(!err.sugerencia.texto.is_empty(), "{err:?}");
            assert!(
                matches!(
                    err.etapa,
                    Etapa::Renombrado | Etapa::Verificacion | Etapa::Copia
                ),
                "{kind:?}: {err:?}"
            );
        } else {
            assert_eq!(arbol(&e.d.join("o")), e.antes, "{kind:?}");
        }
    }
}

// ---- origen cambiante ----

/// Observador que, en el primer trozo del fichero elegido, sobrescribe el
/// origen con otro contenido del mismo tamaño (la fecha cambia).
struct Saboteador<'a> {
    obs: &'a mut dyn Observador,
    origen: Option<PathBuf>,
    nuevo: &'a [u8],
}

impl Observador for Saboteador<'_> {
    fn trozo(&mut self, id: IdTrabajo, desp: u64, datos: &[u8]) -> copyza_io::Control {
        if let Some(p) = self.origen.take() {
            std::thread::sleep(Duration::from_millis(5));
            std::fs::write(&p, self.nuevo).expect("sabotear");
        }
        self.obs.trozo(id, desp, datos)
    }
    fn hueco(&mut self, id: IdTrabajo, desp: u64, l: u64) -> copyza_io::Control {
        self.obs.hueco(id, desp, l)
    }
    fn terminado(&mut self, id: IdTrabajo, r: Result<Hecho, ErrorIo>) {
        self.obs.terminado(id, r);
    }
}

struct BackendSaboteado {
    interior: Arc<dyn Backend>,
    nuevo: Vec<u8>,
    hecho: Mutex<bool>,
}

impl Backend for BackendSaboteado {
    fn nombre(&self) -> &'static str {
        "saboteado"
    }
    fn capacidades(&self, o: &InfoVolumen, d: &InfoVolumen) -> Capacidades {
        let mut c = self.interior.capacidades(o, d);
        c.clonar = copyza_io::Soporte::No;
        c.en_nucleo = copyza_io::Soporte::No;
        c
    }
    fn copiar_lote(&self, lote: &[Trabajo], buffers: &mut PoolDeBuffers, obs: &mut dyn Observador) {
        for t in lote {
            let mut hecho = self.hecho.lock().expect("cerrojo");
            let origen = (!*hecho && t.origen.ends_with("grande.bin")).then(|| t.origen.clone());
            *hecho |= origen.is_some();
            drop(hecho);
            let mut s = Saboteador {
                obs: &mut *obs,
                origen,
                nuevo: &self.nuevo,
            };
            self.interior
                .copiar_lote(std::slice::from_ref(t), buffers, &mut s);
        }
    }
    fn leer_lote(&self, lote: &[Lectura], buffers: &mut PoolDeBuffers, obs: &mut dyn Observador) {
        self.interior.leer_lote(lote, buffers, obs);
    }
}

/// El origen cambia mientras se copia: `origen_cambiado` y reintento, y el
/// destino acaba con la versión nueva entera, nunca con una mezcla.
#[test]
fn origen_que_cambia_durante_la_copia() {
    for interior in [Interior::Nativo, Interior::Std] {
        let e = Escenario::nuevo();
        let nuevo = datos(GRANDE as usize, 777);
        let b: Arc<dyn Backend> = Arc::new(BackendSaboteado {
            interior: match interior {
                Interior::Nativo => copyza_io::backend_por_defecto(),
                Interior::Std => Arc::new(BackendStd::nuevo()),
            },
            nuevo: nuevo.clone(),
            hecho: Mutex::new(false),
        });
        let m = Motor::con(b, sistema(interior));
        let (ev, r) = ejecutar(m.iniciar(e.peticion(Operacion::Copiar)).expect("inicia"));
        let inf = r.expect("informe");
        let copia = std::fs::read(e.d.join("o/grande.bin")).ok();
        let viejo = datos(GRANDE as usize, 1);
        match copia {
            Some(c) => assert!(
                c == nuevo || c == viejo,
                "{interior:?}: el destino es una MEZCLA de dos versiones del origen"
            ),
            None => {
                let err = error_de(&inf, "grande.bin");
                assert_eq!(err.tipo, TipoError::OrigenCambiado, "{interior:?}");
            }
        }
        assert!(
            hay_reintento(&ev, TipoError::OrigenCambiado),
            "{interior:?}: no se detectó"
        );
        assert!(temporales(&e.d).is_empty());
    }
}
