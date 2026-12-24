// SPDX-License-Identifier: GPL-3.0-or-later

//! Cola viva del motor (`docs/diseno/fase3-rediseno.md`, §2.1-§2.4 y
//! §2.7), con el motor de verdad: orden por peso y por origen, las órdenes
//! del mando con la copia en marcha (también sobre ficheros ya empezados,
//! que se ignoran), deshacer con `devolver`, `fijar_limite`, el evento
//! `cola` y que cancelar con la cola llena siga siendo inmediato.
//!
//! El backend de estos tests ([`Registro`]) apunta en qué orden y en qué
//! lotes le llegan los ficheros, y puede retener el primer lote en una
//! puerta: así la cola se llena entera (con un solo ejecutor) antes de que
//! el test le dé órdenes, sin depender del ritmo de la máquina.

mod comun;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use comun::*;
use copyza_core::pruebas::{BackendConLatencia, BackendStd, SistemaStd};
use copyza_core::{
    CuerpoEvento, EstadoCola, EstadoTarea, EstrategiaPedida, Evento, IdFichero, Motor, OrdenCola,
    Resultado, Tarea,
};
use copyza_io::{Backend, Capacidades, InfoVolumen, Lectura, Observador, PoolDeBuffers, Trabajo};

/// Umbral de los tests: los ficheros de 4 KiB o más son «grandes».
const UMBRAL: u64 = 4096;

/// Backend que apunta los lotes que le llegan (rutas de origen) y retiene
/// el primero hasta abrir la puerta.
struct Registro {
    interior: BackendStd,
    lotes: Mutex<Vec<Vec<PathBuf>>>,
    /// `(lotes llegados, abierta)`.
    puerta: Mutex<(usize, bool)>,
    cambio: Condvar,
}

impl Registro {
    fn nuevo(abierta: bool) -> Arc<Self> {
        Arc::new(Self {
            interior: BackendStd::nuevo(),
            lotes: Mutex::default(),
            puerta: Mutex::new((0, abierta)),
            cambio: Condvar::new(),
        })
    }

    fn esperar_primero(&self) {
        let p = self.puerta.lock().expect("puerta");
        let (p, t) = self
            .cambio
            .wait_timeout_while(p, Duration::from_secs(30), |p| p.0 == 0)
            .expect("puerta");
        assert!(!t.timed_out() && p.0 > 0, "no llegó ningún lote");
    }

    fn abrir(&self) {
        self.puerta.lock().expect("puerta").1 = true;
        self.cambio.notify_all();
    }

    fn lotes(&self) -> Vec<Vec<PathBuf>> {
        self.lotes.lock().expect("lotes").clone()
    }

    /// Nombres de fichero en el orden en que se copiaron.
    fn orden(&self) -> Vec<String> {
        self.lotes()
            .into_iter()
            .flatten()
            .map(|p| nombre(&p))
            .collect()
    }
}

impl Backend for Registro {
    fn nombre(&self) -> &'static str {
        "registro"
    }

    fn capacidades(&self, origen: &InfoVolumen, destino: &InfoVolumen) -> Capacidades {
        self.interior.capacidades(origen, destino)
    }

    fn copiar_lote(&self, lote: &[Trabajo], buffers: &mut PoolDeBuffers, obs: &mut dyn Observador) {
        self.lotes
            .lock()
            .expect("lotes")
            .push(lote.iter().map(|t| t.origen.clone()).collect());
        let mut p = self.puerta.lock().expect("puerta");
        p.0 += 1;
        self.cambio.notify_all();
        // Como mucho 30 s: si el test falla antes de abrir, que no se cuelgue.
        let (p, _) = self
            .cambio
            .wait_timeout_while(p, Duration::from_secs(30), |p| !p.1)
            .expect("puerta");
        drop(p);
        self.interior.copiar_lote(lote, buffers, obs);
    }

    fn leer_lote(&self, lote: &[Lectura], buffers: &mut PoolDeBuffers, obs: &mut dyn Observador) {
        self.interior.leer_lote(lote, buffers, obs);
    }
}

fn nombre(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Lee eventos hasta que `f` diga que basta (o 30 s).
fn esperar(tarea: &Tarea, eventos: &mut Vec<Evento>, mut f: impl FnMut(&CuerpoEvento) -> bool) {
    let limite = Instant::now() + Duration::from_secs(30);
    while Instant::now() < limite {
        if let Ok(e) = tarea.eventos().recv_timeout(Duration::from_millis(100)) {
            let basta = f(&e.cuerpo);
            eventos.push(e);
            if basta {
                return;
            }
        }
    }
    panic!("no llegó el evento esperado: {:?}", tipos(eventos));
}

/// La última instantánea de la cola de los eventos.
fn ultima_cola(eventos: &[Evento]) -> Option<&EstadoCola> {
    eventos.iter().rev().find_map(|e| match &e.cuerpo {
        CuerpoEvento::Cola(c) => Some(c),
        _ => None,
    })
}

/// Espera a que la cola tenga `pendientes` ficheros (grandes y pequeños) y
/// la devuelve.
fn esperar_cola(tarea: &Tarea, eventos: &mut Vec<Evento>, pendientes: u64) -> EstadoCola {
    esperar(
        tarea,
        eventos,
        |c| matches!(c, CuerpoEvento::Cola(e) if e.grandes_total + e.pequenos_total == pendientes),
    );
    ultima_cola(eventos).cloned().expect("cola")
}

struct Copia {
    _t: tempfile::TempDir,
    origen: PathBuf,
    destino: PathBuf,
    diarios: PathBuf,
}

/// Un origen con un fichero por `(nombre, tamaño)`.
fn copia(ficheros: &[(&str, usize)]) -> Copia {
    let t = tempfile::tempdir().expect("tmp");
    let origen = t.path().join("o");
    for (i, (n, tamano)) in ficheros.iter().enumerate() {
        escribir(&origen.join(n), &datos(*tamano, i as u64 + 1));
    }
    Copia {
        origen,
        destino: t.path().join("d"),
        diarios: t.path().join("diarios"),
        _t: t,
    }
}

fn iniciar(
    c: &Copia,
    backend: Arc<dyn Backend>,
    ajustar: impl FnOnce(&mut copyza_core::Opciones),
) -> Tarea {
    let mut op = opciones(&c.diarios);
    op.hilos = 1;
    op.umbral_pequeno = UMBRAL;
    op.eventos_cola = true;
    ajustar(&mut op);
    let motor = Motor::con(backend, Arc::new(SistemaStd::nuevo()));
    motor
        .iniciar(peticion(&c.origen, &c.destino, op))
        .expect("iniciar")
}

/// `n` ficheros «grandes» de tamaños distintos y desordenados.
fn grandes(n: usize) -> Vec<(String, usize)> {
    (0..n)
        .map(|i| (format!("g{i:02}"), 5000 + ((i * 7) % n) * 1000))
        .collect()
}

fn como_ref(v: &[(String, usize)]) -> Vec<(&str, usize)> {
    v.iter().map(|(n, t)| (n.as_str(), *t)).collect()
}

fn id_de(cola: &EstadoCola, n: &str) -> IdFichero {
    cola.grandes
        .iter()
        .chain(&cola.pequenos)
        .find(|f| nombre(&f.ruta.0) == n)
        .map(|f| f.id)
        .unwrap_or_else(|| panic!("{n} no está en la cola: {cola:?}"))
}

#[test]
fn los_grandes_salen_de_mayor_a_menor() {
    let ficheros = grandes(12);
    let c = copia(&como_ref(&ficheros));
    let reg = Registro::nuevo(false);
    let tarea = iniciar(&c, reg.clone(), |_| {});
    reg.esperar_primero();
    let mut eventos = Vec::new();
    // La cola se llena con todo lo demás mientras el primero espera.
    let primero = reg.lotes()[0].len() as u64;
    let cola = esperar_cola(&tarea, &mut eventos, 12 - primero);
    assert_eq!(cola.umbral_pequeno, UMBRAL);
    let tamanos: Vec<u64> = cola.grandes.iter().map(|f| f.tamano).collect();
    assert!(tamanos.windows(2).all(|w| w[0] >= w[1]), "{tamanos:?}");
    reg.abrir();
    let (resto, inf) = ejecutar(tarea);
    eventos.extend(resto);
    assert_eq!(inf.expect("informe").resultado, Resultado::Completada);
    assert_eq!(mapa(&c.origen, false), mapa(&c.destino.join("o"), false));
    let tamano = |n: &String| ficheros.iter().find(|(x, _)| x == n).map(|x| x.1);
    let orden: Vec<_> = reg
        .orden()
        .iter()
        .skip(primero as usize)
        .map(tamano)
        .collect();
    assert!(orden.windows(2).all(|w| w[0] >= w[1]), "{orden:?}");
    // Al terminar, una última instantánea con la cola vacía.
    let fin = ultima_cola(&eventos).expect("cola");
    assert_eq!(fin.grandes_total + fin.pequenos_total, 0);
    assert!(fin.activos.is_empty());
    sobre_correcto(&eventos);
}

#[test]
fn por_origen_salen_en_el_orden_del_escaneo() {
    let ficheros = grandes(10);
    let c = copia(&como_ref(&ficheros));
    let reg = Registro::nuevo(true);
    let tarea = iniciar(&c, reg.clone(), |op| {
        op.orden_cola = OrdenCola::Origen;
        op.eventos_por_fichero = true;
    });
    let (eventos, inf) = ejecutar(tarea);
    assert_eq!(inf.expect("informe").resultado, Resultado::Completada);
    let planes: Vec<String> = eventos
        .iter()
        .filter_map(|e| match &e.cuerpo {
            CuerpoEvento::Plan { ruta, .. } if ruta.0.is_file() => Some(nombre(&ruta.0)),
            _ => None,
        })
        .collect();
    assert_eq!(reg.orden(), planes);
}

/// Todas las órdenes con la copia en marcha (un ejecutor: primero vacía el
/// grupo de pequeños y luego los grandes por peso).
#[test]
fn ordenes_del_mando_con_la_copia_en_marcha() {
    let mut ficheros = grandes(10);
    // Más de un lote de pequeños: quedan en la cola aunque el primer lote
    // retenido sea de pequeños.
    for i in 0..40 {
        ficheros.push((format!("p{i:02}"), 100 + i * 10));
    }
    let c = copia(&como_ref(&ficheros));
    let reg = Registro::nuevo(false);
    let tarea = iniciar(&c, reg.clone(), |_| {});
    let mando = tarea.mando();
    reg.esperar_primero();
    let empezados: Vec<String> = reg.lotes()[0].iter().map(|p| nombre(p)).collect();
    let mut eventos = Vec::new();
    let cola = esperar_cola(&tarea, &mut eventos, 50 - empezados.len() as u64);
    // Los grandes pendientes, por peso; se eligen por su posición.
    let g: Vec<String> = cola.grandes.iter().map(|f| nombre(&f.ruta.0)).collect();
    assert!(g.len() >= 8, "{g:?}");
    let (quitado, deshecho, movido, al_grupo) = (&g[0], &g[1], &g[g.len() - 1], &g[2]);
    let fuera = cola
        .pequenos
        .first()
        .map(|f| nombre(&f.ruta.0))
        .expect("algún pequeño en la cola");
    mando.quitar(&[id_de(&cola, quitado)]).expect("quitar");
    mando.quitar(&[id_de(&cola, deshecho)]).expect("quitar");
    mando.devolver(&[id_de(&cola, deshecho)]).expect("devolver");
    // El último, delante del primero que queda.
    mando
        .mover(&[id_de(&cola, movido)], Some(id_de(&cola, &g[1])))
        .expect("mover");
    mando.al_grupo(&[id_de(&cola, al_grupo)]).expect("al grupo");
    mando
        .fuera_del_grupo(&[id_de(&cola, &fuera)])
        .expect("fuera del grupo");
    // Un id que no existe: nada.
    mando
        .quitar(&[IdFichero(u64::MAX)])
        .expect("un id que no existe no es un error");
    // La siguiente instantánea lo refleja.
    esperar(
        &tarea,
        &mut eventos,
        |c| matches!(c, CuerpoEvento::Cola(e) if e.apartados_total == 1 && e.orden_manual),
    );
    let cola2 = ultima_cola(&eventos).cloned().expect("cola");
    assert_eq!(nombre(&cola2.apartados[0].ruta.0), *quitado);
    assert_eq!(nombre(&cola2.grandes[0].ruta.0), *movido);
    assert_eq!(nombre(&cola2.grandes[1].ruta.0), g[1]);
    assert_eq!(
        cola2.grandes.last().map(|f| nombre(&f.ruta.0)),
        Some(fuera.clone())
    );
    assert!(
        cola2
            .pequenos
            .iter()
            .any(|f| nombre(&f.ruta.0) == *al_grupo)
    );
    reg.abrir();
    let (resto, inf) = ejecutar(tarea);
    eventos.extend(resto);
    let inf = inf.expect("informe");
    assert_eq!(inf.resultado, Resultado::Completada, "{inf:?}");
    assert_eq!(inf.acciones.saltados_por_usuario, 1);
    // Todo copiado menos el quitado.
    let mut esperado = mapa(&c.origen, false);
    esperado.remove(Path::new(quitado.as_str()));
    assert_eq!(esperado, mapa(&c.destino.join("o"), false));
    assert!(!c.destino.join("o").join(quitado).exists());
    // El orden: lo empezado, el grupo (con el que se metió en él), y los
    // grandes: el movido primero y el sacado del grupo al final.
    let lotes = reg.lotes();
    let despues: Vec<Vec<String>> = lotes[1..]
        .iter()
        .map(|l| l.iter().map(|p| nombre(p)).collect())
        .collect();
    let grupo = despues
        .iter()
        .find(|l| l.contains(al_grupo))
        .expect("el metido en el grupo");
    assert!(
        grupo.len() > 1,
        "va en un lote con los pequeños: {despues:?}"
    );
    let individuales: Vec<&String> = despues
        .iter()
        .filter(|l| l.len() == 1 && !l[0].starts_with('p') && !grupo.contains(&l[0]))
        .map(|l| &l[0])
        .collect();
    assert_eq!(individuales.first(), Some(&movido), "{despues:?}");
    assert_eq!(
        despues.last().and_then(|l| l.first()),
        Some(&fuera),
        "{despues:?}"
    );
    // El fichero reflejado como quitado sale en el informe del fin.
    assert!(hay(&eventos, |c| matches!(
        c,
        CuerpoEvento::Fin(i) if i.acciones.saltados_por_usuario == 1
    )));
}

/// Las órdenes sobre un fichero que ya empezó se ignoran.
#[test]
fn las_ordenes_sobre_un_fichero_empezado_se_ignoran() {
    let ficheros = grandes(4);
    let c = copia(&como_ref(&ficheros));
    let reg = Registro::nuevo(false);
    let tarea = iniciar(&c, reg.clone(), |_| {});
    let mando = tarea.mando();
    reg.esperar_primero();
    let primeros = reg.lotes()[0].clone();
    let mut eventos = Vec::new();
    let cola = esperar_cola(&tarea, &mut eventos, 4 - primeros.len() as u64);
    // Los ids que no están en la cola son los empezados.
    let en_cola: Vec<IdFichero> = cola.grandes.iter().map(|f| f.id).collect();
    let empezados: Vec<IdFichero> = (0..16)
        .map(IdFichero)
        .filter(|i| !en_cola.contains(i))
        .collect();
    mando.quitar(&empezados).expect("quitar");
    mando.mover(&empezados, None).expect("mover");
    mando.al_grupo(&empezados).expect("al grupo");
    reg.abrir();
    let (resto, inf) = ejecutar(tarea);
    eventos.extend(resto);
    let inf = inf.expect("informe");
    assert_eq!(inf.resultado, Resultado::Completada);
    assert_eq!(inf.acciones.saltados_por_usuario, 0);
    assert_eq!(mapa(&c.origen, false), mapa(&c.destino.join("o"), false));
    for p in primeros {
        assert!(c.destino.join("o").join(nombre(&p)).exists());
    }
}

/// `fijar_limite` en caliente: una copia frenada a 300 kB/s (10 s para
/// 3 MB) acaba enseguida al quitarle el límite.
#[test]
fn fijar_limite_con_la_copia_en_marcha() {
    let c = copia(&[("grande.bin", 3_000_000)]);
    let tarea = iniciar(&c, Arc::new(BackendStd::nuevo()), |op| {
        op.limite_bytes_s = Some(300_000);
        op.estrategia = EstrategiaPedida::Flujo;
    });
    let inicio = Instant::now();
    let mut eventos = Vec::new();
    esperar(
        &tarea,
        &mut eventos,
        |c| matches!(c, CuerpoEvento::Progreso(p) if p.bytes_hechos > 0),
    );
    tarea.mando().fijar_limite(None).expect("fijar_limite");
    let (_, inf) = ejecutar(tarea);
    assert_eq!(inf.expect("informe").resultado, Resultado::Completada);
    assert!(
        inicio.elapsed() < Duration::from_secs(6),
        "sin límite tenía que acabar antes: {:?}",
        inicio.elapsed()
    );
    // Y al revés: ponerlo frena.
    let c = copia(&[("grande.bin", 2_000_000)]);
    let tarea = iniciar(&c, Arc::new(BackendStd::nuevo()), |op| {
        op.estrategia = EstrategiaPedida::Flujo;
    });
    tarea
        .mando()
        .fijar_limite(Some(1_000_000))
        .expect("fijar_limite");
    let inicio = Instant::now();
    let (_, inf) = ejecutar(tarea);
    assert_eq!(inf.expect("informe").resultado, Resultado::Completada);
    assert!(
        inicio.elapsed() >= Duration::from_millis(1500),
        "con 1 MB/s, 2 MB tardan ~2 s: {:?}",
        inicio.elapsed()
    );
}

/// Cancelar con la cola llena (y ficheros apartados) sigue siendo
/// inmediato; lo apartado cuenta como saltado y al reanudar no se copia.
#[test]
fn cancelar_con_la_cola_llena_y_reanudar() {
    let ficheros: Vec<(String, usize)> = (0..300).map(|i| (format!("f{i:03}"), 5000)).collect();
    let c = copia(&como_ref(&ficheros));
    let backend = Arc::new(BackendConLatencia::nuevo(
        Arc::new(BackendStd::nuevo()),
        Duration::from_millis(20),
    ));
    let tarea = iniciar(&c, backend, |op| op.hilos = 2);
    let mando = tarea.mando();
    let mut eventos = Vec::new();
    esperar(
        &tarea,
        &mut eventos,
        |c| matches!(c, CuerpoEvento::Cola(e) if e.grandes_total > 100),
    );
    let cola = ultima_cola(&eventos).cloned().expect("cola");
    let quitado = cola.grandes.last().cloned().expect("alguno");
    mando.quitar(&[quitado.id]).expect("quitar");
    let diario = eventos
        .iter()
        .find_map(|e| match &e.cuerpo {
            CuerpoEvento::Inicio { diario, .. } => diario.clone(),
            _ => None,
        })
        .expect("diario");
    let cancelada = Instant::now();
    mando.cancelar().expect("cancelar");
    esperar(&tarea, &mut eventos, |c| {
        matches!(
            c,
            CuerpoEvento::Estado {
                estado: EstadoTarea::Cancelada,
                ..
            }
        )
    });
    let tardo = cancelada.elapsed();
    let limite = if cfg!(target_os = "linux") {
        Duration::from_secs(1)
    } else {
        // Runners de Windows y macOS cargados (ver `cancelar_decisiones.rs`).
        Duration::from_secs(5)
    };
    assert!(tardo <= limite, "la cancelación tardó {tardo:?}");
    let (resto, inf) = ejecutar(tarea);
    eventos.extend(resto);
    let inf = inf.expect("informe");
    assert_eq!(inf.resultado, Resultado::Cancelada);
    assert_eq!(inf.acciones.saltados_por_usuario, 1);
    sobre_correcto(&eventos);
    // Reanudar: todo menos el quitado.
    let motor = Motor::con(Arc::new(BackendStd::nuevo()), Arc::new(SistemaStd::nuevo()));
    let (_, inf) = ejecutar(motor.reanudar(&diario.0).expect("reanudar"));
    let inf = inf.expect("informe");
    assert_eq!(inf.resultado, Resultado::Completada, "{inf:?}");
    let mut esperado = mapa(&c.origen, false);
    esperado.remove(Path::new(&nombre(&quitado.ruta.0)));
    assert_eq!(esperado, mapa(&c.destino.join("o"), false));
}

/// Sin `eventos_cola` no sale ningún evento `cola`.
#[test]
fn sin_pedirlo_no_hay_evento_cola() {
    let c = copia(&como_ref(&grandes(3)));
    let tarea = iniciar(&c, Arc::new(BackendStd::nuevo()), |op| {
        op.eventos_cola = false;
    });
    let (eventos, inf) = ejecutar(tarea);
    assert_eq!(inf.expect("informe").resultado, Resultado::Completada);
    assert!(!hay(&eventos, |c| matches!(c, CuerpoEvento::Cola(_))));
}
