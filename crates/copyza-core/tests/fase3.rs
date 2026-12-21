// SPDX-License-Identifier: GPL-3.0-or-later

//! Lo que la Fase 3 añade al motor para la interfaz (`docs/diseno/fase3.md`,
//! §2.6 y paquete B): qué limita la copia, tiempo restante en vivo, vista
//! previa que cuadra con la copia real y «reemplazar si es más nuevo».
//!
//! Los casos de «qué limita» usan dobles que tardan mucho más de lo que
//! tarda la máquina en copiar (decenas de milisegundos por trozo o por
//! fichero): la clasificación no depende de lo rápida que sea.

mod comun;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use comun::*;
use copyza_core::pruebas::{
    BackendConLatencia, BackendStd, Efecto, OpFallo, Regla, SistemaConFallos, SistemaStd,
};
use copyza_core::{
    CuerpoEvento, Decision, Evento, Informe, Limitante, Motor, Opciones, PoliticaConflictos,
    Resolucion, ResumenVistaPrevia,
};
use copyza_io::{
    Backend, Capacidades, Control, ErrorIo, Hecho, IdTrabajo, InfoVolumen, InformeMetadatos,
    Lectura, Observador, PoolDeBuffers, Trabajo,
};

/// Valores de `limita` que salieron, en orden y sin repetir seguidos.
fn limitas(eventos: &[Evento]) -> Vec<Limitante> {
    let mut v: Vec<Limitante> = Vec::new();
    for e in eventos {
        if let CuerpoEvento::Progreso(p) = &e.cuerpo
            && let Some(l) = p.limita
            && v.last() != Some(&l)
        {
            v.push(l);
        }
    }
    v
}

/// Copia `origen` con el motor y las opciones dadas; devuelve los eventos.
fn copiar(motor: &Motor, origen: &Path, destino: &Path, op: Opciones) -> (Vec<Evento>, Informe) {
    let tarea = motor
        .iniciar(peticion(origen, destino, op))
        .expect("iniciar");
    let (ev, inf) = ejecutar(tarea);
    (ev, inf.expect("informe"))
}

// ---- qué limita la copia ----

/// Backend que simula discos lentos: `leer` antes de entregar cada trozo
/// (como si el origen tardara en darlo) y `escribir` tras cada escritura
/// (que además dice al observador, como el flujo propio).
struct BackendLento {
    interior: BackendStd,
    leer: Duration,
    escribir: Duration,
}

struct ObsLento<'a> {
    obs: &'a mut dyn Observador,
    leer: Duration,
    escribir: Duration,
}

impl Observador for ObsLento<'_> {
    fn trozo(&mut self, id: IdTrabajo, desplazamiento: u64, datos: &[u8]) -> Control {
        std::thread::sleep(self.leer);
        self.obs.trozo(id, desplazamiento, datos)
    }

    fn hueco(&mut self, id: IdTrabajo, desplazamiento: u64, longitud: u64) -> Control {
        self.obs.hueco(id, desplazamiento, longitud)
    }

    fn terminado(&mut self, id: IdTrabajo, resultado: Result<Hecho, ErrorIo>) {
        self.obs.terminado(id, resultado);
    }

    fn metadatos(&mut self, id: IdTrabajo, informe: InformeMetadatos) {
        self.obs.metadatos(id, informe);
    }

    fn escrito(&mut self, id: IdTrabajo, duracion: Duration) {
        // Lo que de verdad durmió: en las máquinas virtuales de la CI (macOS)
        // `sleep` puede pasarse mucho, y lo que sobrara contaría como
        // lectura.
        let antes = std::time::Instant::now();
        std::thread::sleep(self.escribir);
        self.obs.escrito(id, duracion + antes.elapsed());
    }
}

impl Backend for BackendLento {
    fn nombre(&self) -> &'static str {
        "lento"
    }

    fn capacidades(&self, origen: &InfoVolumen, destino: &InfoVolumen) -> Capacidades {
        self.interior.capacidades(origen, destino)
    }

    fn copiar_lote(&self, lote: &[Trabajo], buffers: &mut PoolDeBuffers, obs: &mut dyn Observador) {
        let mut o = ObsLento {
            obs,
            leer: self.leer,
            escribir: self.escribir,
        };
        self.interior.copiar_lote(lote, buffers, &mut o);
    }

    fn leer_lote(&self, lote: &[Lectura], buffers: &mut PoolDeBuffers, obs: &mut dyn Observador) {
        self.interior.leer_lote(lote, buffers, obs);
    }
}

/// Ficheros de varios trozos con un solo ejecutor: así cada fichero pasa
/// por varios trozos seguidos y el reparto lee/escribe se mide.
/// La espera simulada (150 ms por trozo) es mucho mayor que leer o
/// escribir 1 MiB de verdad, también en las máquinas lentas de la CI.
/// Se mira el último valor: el primero sale de la primera ventana, en la
/// que el primer trozo de cada fichero aún no cuenta como lectura y en
/// macOS de la CI la primera escritura puede tardar.
fn copia_lenta(leer: Duration, escribir: Duration) -> Vec<Limitante> {
    let t = tempfile::tempdir().expect("tmp");
    let origen = t.path().join("o");
    for i in 0..4 {
        escribir_fichero(&origen.join(format!("f{i}.bin")), 4 << 20, i);
    }
    let motor = Motor::con(
        Arc::new(BackendLento {
            interior: BackendStd::nuevo(),
            leer,
            escribir,
        }),
        Arc::new(SistemaStd::nuevo()),
    );
    // Sin verificar: ni hash ni relectura, que en una máquina lenta (macOS
    // de la CI, compilación de depuración) pesan tanto como la espera
    // simulada.
    let op = Opciones {
        hilos: 1,
        verificacion: copyza_core::Verificacion::Ninguna,
        ..opciones(&t.path().join("diarios"))
    };
    let (ev, inf) = copiar(&motor, &origen, &t.path().join("d"), op);
    assert_eq!(inf.ficheros, 4);
    limitas(&ev)
}

fn escribir_fichero(p: &Path, n: usize, semilla: u64) {
    escribir(p, &datos(n, semilla));
}

#[test]
fn limita_el_disco_de_destino() {
    let l = copia_lenta(Duration::ZERO, Duration::from_millis(150));
    assert_eq!(l.last(), Some(&Limitante::DiscoDestino), "{l:?}");
}

#[test]
fn limita_el_disco_de_origen() {
    let l = copia_lenta(Duration::from_millis(150), Duration::ZERO);
    assert_eq!(l.last(), Some(&Limitante::DiscoOrigen), "{l:?}");
}

#[test]
fn limita_el_coste_por_fichero_con_ficheros_pequenos() {
    let t = tempfile::tempdir().expect("tmp");
    let origen = t.path().join("o");
    for i in 0..400u64 {
        escribir_fichero(&origen.join(format!("p{i:03}.txt")), 1000, i);
    }
    // 3 ms de más por fichero, fuera de la lectura y la escritura de sus
    // datos (como crear, sincronizar y renombrar en un sistema de ficheros
    // lento con los metadatos).
    let motor = Motor::con(
        Arc::new(BackendConLatencia::nuevo(
            Arc::new(BackendStd::nuevo()),
            Duration::from_millis(3),
        )),
        Arc::new(SistemaStd::nuevo()),
    );
    let op = Opciones {
        hilos: 1,
        ..opciones(&t.path().join("diarios"))
    };
    let (ev, inf) = copiar(&motor, &origen, &t.path().join("d"), op);
    assert_eq!(inf.ficheros, 400);
    let l = limitas(&ev);
    assert_eq!(l.last(), Some(&Limitante::PorFichero), "{l:?}");
}

#[test]
fn limita_el_limite_de_velocidad() {
    let t = tempfile::tempdir().expect("tmp");
    let origen = t.path().join("o");
    for i in 0..8 {
        escribir_fichero(&origen.join(format!("f{i}.bin")), 2 << 20, i);
    }
    let (motor, _) = motor_std();
    // 16 MiB a 4 MB/s: unos 4 s, frenada desde el principio. Con un solo
    // ejecutor: los bytes se cuentan al leer cada trozo, antes de pagarlo al
    // freno, y con ocho ejecutores la mitad se contaría de golpe al empezar.
    let op = Opciones {
        limite_bytes_s: Some(4_000_000),
        hilos: 1,
        ..opciones(&t.path().join("diarios"))
    };
    let (ev, inf) = copiar(&motor, &origen, &t.path().join("d"), op);
    assert_eq!(inf.ficheros, 8);
    let l = limitas(&ev);
    assert_eq!(l.first(), Some(&Limitante::Limite), "{l:?}");

    // El tiempo restante llega en vivo. Su exactitud se prueba con trazas
    // y reloj simulado (tests de `estimador.rs` y `copyza-bench
    // estimacion`): aquí dependería de lo puntual que sea el `sleep` del
    // freno en la máquina (en macOS de la CI no lo es).
    let vistos = ev
        .iter()
        .filter(|e| matches!(&e.cuerpo, CuerpoEvento::Progreso(p) if p.restante_s.is_some()))
        .count();
    assert!(vistos > 0, "ningún progreso con restante_s");

    // Y el trabajo pendiente de lo ya copiado, para el estimador.
    let mut progresos = 0;
    for e in &ev {
        if let CuerpoEvento::Progreso(p) = &e.cuerpo {
            progresos += 1;
            let m = &p.motor;
            let copiados = m.bytes_copiados.expect("bytes_copiados");
            assert!(copiados <= p.bytes_hechos, "{m:?}");
            assert!(
                m.bytes_por_verificar.expect("por verificar") <= copiados,
                "{m:?}"
            );
            assert!(
                m.ficheros_por_confirmar.expect("por confirmar") <= 8,
                "{m:?}"
            );
            if let Some(v) = m.bytes_por_volcar {
                assert!(v <= copiados, "{m:?}");
            }
        }
    }
    assert!(progresos > 0);
}

#[test]
fn al_principio_limita_el_escaneo() {
    let t = tempfile::tempdir().expect("tmp");
    let origen = t.path().join("o");
    for d in 0..30 {
        for f in 0..4u64 {
            escribir_fichero(&origen.join(format!("c{d:02}/f{f}.txt")), 100, f);
        }
    }
    // Listar cada carpeta tarda 40 ms: los ejecutores esperan trabajo.
    let sistema = SistemaConFallos::nuevo(Arc::new(SistemaStd::nuevo())).con(Regla::nueva(
        OpFallo::Listar,
        Efecto::Esperar(Duration::from_millis(40)),
    ));
    let motor = Motor::con(Arc::new(BackendStd::nuevo()), Arc::new(sistema));
    let (ev, inf) = copiar(
        &motor,
        &origen,
        &t.path().join("d"),
        opciones(&t.path().join("diarios")),
    );
    assert_eq!(inf.ficheros, 120);
    let l = limitas(&ev);
    assert_eq!(l.first(), Some(&Limitante::Escaneo), "{l:?}");
}

// ---- vista previa ----

/// Origen con ficheros nuevos, idénticos ya en el destino (con la misma
/// fecha), distintos con otro tamaño y distintos con el mismo tamaño y la
/// misma fecha (solo los distingue leerlos).
fn escenario_vista_previa(t: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let origen = t.join("o");
    let destino = t.join("d");
    for i in 0..10u64 {
        escribir_fichero(
            &origen.join(format!("nuevo/n{i}.bin")),
            1000 + i as usize,
            i,
        );
    }
    for i in 0..6u64 {
        let rel = format!("igual/i{i}.bin");
        let datos = datos(5000, 100 + i);
        escribir(&origen.join(&rel), &datos);
        escribir(&destino.join("o").join(&rel), &datos);
        fijar_fecha(&origen.join(&rel), 1_600_000_000);
        fijar_fecha(&destino.join("o").join(&rel), 1_600_000_000);
    }
    for i in 0..4u64 {
        let rel = format!("distinto/x{i}.bin");
        escribir_fichero(&origen.join(&rel), 3000, 200 + i);
        escribir_fichero(&destino.join("o").join(&rel), 10, 300 + i);
    }
    for i in 0..3u64 {
        // Mismo tamaño y fecha, otro contenido.
        let rel = format!("trampa/t{i}.bin");
        escribir_fichero(&origen.join(&rel), 2000, 400 + i);
        escribir_fichero(&destino.join("o").join(&rel), 2000, 500 + i);
        fijar_fecha(&origen.join(&rel), 1_600_000_000);
        fijar_fecha(&destino.join("o").join(&rel), 1_600_000_000);
    }
    (origen, destino)
}

fn vista_previa(eventos: &[Evento]) -> ResumenVistaPrevia {
    let i = eventos
        .iter()
        .position(|e| matches!(e.cuerpo, CuerpoEvento::VistaPrevia(_)))
        .expect("hay vista_previa");
    assert!(
        matches!(
            eventos.get(i + 1).map(|e| &e.cuerpo),
            Some(CuerpoEvento::Fin(_))
        ),
        "vista_previa justo antes de fin"
    );
    match &eventos[i].cuerpo {
        CuerpoEvento::VistaPrevia(r) => *r,
        _ => unreachable!(),
    }
}

#[test]
fn la_vista_previa_cuadra_con_la_copia_real() {
    let t = tempfile::tempdir().expect("tmp");
    let (origen, destino) = escenario_vista_previa(t.path());
    let (motor, _) = motor_std();
    let base = opciones(&t.path().join("diarios"));

    // Sin leer: los de la trampa cuentan como idénticos probables.
    let (ev, _) = copiar(
        &motor,
        &origen,
        &destino,
        Opciones {
            simular: true,
            ..base.clone()
        },
    );
    let probable = vista_previa(&ev);
    assert_eq!(probable.identicos.ficheros, 9);
    assert!(!probable.identicos.confirmados);

    // Leyendo: cuadra con la copia real.
    let (ev, inf_sim) = copiar(
        &motor,
        &origen,
        &destino,
        Opciones {
            simular: true,
            comparar_en_vista_previa: true,
            ..base.clone()
        },
    );
    let r = vista_previa(&ev);
    assert!(r.identicos.confirmados);
    assert_eq!(r.identicos.ficheros, 6);
    assert_eq!(r.identicos.bytes, 6 * 5000);
    assert_eq!(r.conflictos.politica, Resolucion::Saltar);
    assert_eq!(r.conflictos.saltar.ficheros, 7);
    assert_eq!(r.problemas.total, 0);
    assert!(r.espacio.cabe);
    assert_eq!(r.espacio.necesario, r.copiar.total().bytes);
    assert!(comun::temporales(&destino).is_empty());

    let (_, inf) = copiar(&motor, &origen, &destino, base);
    let total = r.copiar.total();
    assert_eq!(total.ficheros, inf.ficheros, "ficheros");
    assert_eq!(total.bytes, inf.bytes, "bytes");
    assert_eq!(r.identicos.ficheros, inf.acciones.saltados_identicos);
    assert_eq!(
        r.conflictos.saltar.ficheros,
        inf.acciones.saltados_existentes
    );
    assert_eq!(r.copiar.carpetas, inf.acciones.carpetas);
    // El informe de la simulación dice lo mismo.
    assert_eq!(
        inf_sim.acciones.saltados_identicos,
        inf.acciones.saltados_identicos
    );
}

#[test]
fn vista_previa_con_reemplazar_y_espacio() {
    let t = tempfile::tempdir().expect("tmp");
    let (origen, destino) = escenario_vista_previa(t.path());
    let (motor, _) = motor_std();
    let op = Opciones {
        simular: true,
        comparar_en_vista_previa: true,
        conflictos: PoliticaConflictos {
            saltar_identicos: true,
            si_difieren: Resolucion::Reemplazar,
        },
        ..opciones(&t.path().join("diarios"))
    };
    let (ev, _) = copiar(&motor, &origen, &destino, op.clone());
    let r = vista_previa(&ev);
    assert_eq!(r.conflictos.reemplazar.ficheros, 7);
    assert_eq!(r.conflictos.reemplazar.bytes, 4 * 3000 + 3 * 2000);
    // Los reemplazados se copian.
    assert_eq!(r.copiar.total().ficheros, 10 + 7);
    let (_, inf) = copiar(
        &motor,
        &origen,
        &destino,
        Opciones {
            simular: false,
            ..op
        },
    );
    assert_eq!(r.copiar.total().ficheros, inf.ficheros);
    assert_eq!(r.copiar.total().bytes, inf.bytes);
}

// ---- decisiones ----

#[test]
fn decidir_reemplazar_si_mas_nuevo() {
    let t = tempfile::tempdir().expect("tmp");
    let origen = t.path().join("o");
    let destino = t.path().join("d");
    // `nuevo.txt`: el origen es más reciente; `viejo.txt`: el destino.
    escribir(&origen.join("nuevo.txt"), b"origen nuevo");
    escribir(&destino.join("o/nuevo.txt"), b"destino");
    fijar_fecha(&origen.join("nuevo.txt"), 1_700_000_000);
    fijar_fecha(&destino.join("o/nuevo.txt"), 1_600_000_000);
    escribir(&origen.join("viejo.txt"), b"origen viejo");
    escribir(&destino.join("o/viejo.txt"), b"destino reciente");
    fijar_fecha(&origen.join("viejo.txt"), 1_500_000_000);
    fijar_fecha(&destino.join("o/viejo.txt"), 1_600_000_000);
    let (motor, _) = motor_std();
    let op = Opciones {
        conflictos: PoliticaConflictos {
            saltar_identicos: true,
            si_difieren: Resolucion::Preguntar,
        },
        ..opciones(&t.path().join("diarios"))
    };
    let tarea = motor
        .iniciar(peticion(&origen, &destino, op))
        .expect("iniciar");
    let mut decididos = 0;
    let mut eventos = Vec::new();
    for e in tarea.eventos().iter() {
        if let CuerpoEvento::ConflictoPendiente { id, .. } = &e.cuerpo {
            tarea
                .mando()
                .decidir(*id, Decision::ReemplazarSiMasNuevo, false)
                .expect("decidir");
            decididos += 1;
        }
        eventos.push(e);
    }
    let inf = tarea.esperar().expect("informe");
    assert_eq!(decididos, 2);
    assert!(hay(&eventos, |c| matches!(
        c,
        CuerpoEvento::ConflictoDecidido {
            decision: Decision::ReemplazarSiMasNuevo,
            ..
        }
    )));
    assert_eq!(
        std::fs::read(destino.join("o/nuevo.txt")).expect("leer"),
        b"origen nuevo"
    );
    assert_eq!(
        std::fs::read(destino.join("o/viejo.txt")).expect("leer"),
        b"destino reciente"
    );
    assert_eq!(inf.acciones.saltados_existentes, 1);
}
