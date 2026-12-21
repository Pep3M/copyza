// SPDX-License-Identifier: GPL-3.0-or-later

//! Historial de copias (fase3 §3.4 y criterios de §7.I): lo anota el motor,
//! sobrevive a dos procesos a la vez con la base ocupada, busca rápido en
//! 5 000 entradas y el informe exportado se vuelve a leer igual.
//!
//! Los «procesos hijos» son este mismo binario de tests relanzado con
//! `--exact hijo_copia` y una variable de entorno: si algo falla, el hijo
//! entra en pánico y sale con código 101 (nunca `abort`, sin volcados).

mod comun;

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use copyza_core::historial::{Anotada, RETENCION_POR_DEFECTO, clave_de};
use copyza_core::{
    Destino, EnMemoria, Entorno, EntradaHistorial, Filtro, Historial, Informe, InformeExportado,
    Operacion, Peticion, Resultado, ResumenAcciones, Verificacion,
};

use comun::{ejecutar, escribir, motor_std, opciones, peticion};

/// Variable con «origen|destino|diarios» para el hijo.
const VAR_HIJO: &str = "COPYZA_PRUEBA_HISTORIAL_HIJO";

fn copiar(origen: &Path, destino: &Path, diarios: &Path) -> Informe {
    let (motor, _) = motor_std();
    let tarea = motor
        .iniciar(peticion(origen, destino, opciones(diarios)))
        .expect("iniciar");
    let (_, r) = ejecutar(tarea);
    r.expect("informe")
}

fn sembrar(origen: &Path, n: usize) {
    for i in 0..n {
        escribir(
            &origen.join(format!("sub/f{i}.txt")),
            format!("contenido {i}").as_bytes(),
        );
    }
}

#[test]
fn el_motor_anota_cada_copia_y_no_las_simulaciones() {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d, j) = (
        t.path().join("Fotos"),
        t.path().join("usb"),
        t.path().join("j"),
    );
    sembrar(&o, 3);
    let informe = copiar(&o, &d, &j);

    let mut op = opciones(&j);
    op.simular = true;
    let (motor, _) = motor_std();
    let (_, r) = ejecutar(
        motor
            .iniciar(peticion(&o, &t.path().join("otro"), op))
            .expect("simular"),
    );
    r.expect("simulación");

    let h = Historial::para_diarios(Some(&j)).expect("historial");
    assert_eq!(h.carpeta(), j.join("historial"));
    let todo = h.cargar().expect("cargar");
    assert_eq!(todo.len(), 1, "solo la copia, no la simulación");
    let e = &todo.entradas()[0];
    assert_eq!(e.informe, informe);
    assert_eq!(e.clave, clave_de(&informe));
    assert_eq!(e.peticion.operacion, Operacion::Copiar);
    assert_eq!(e.peticion.origenes[0].0, o);
    assert_eq!(e.peticion.destino.0, d);
    assert_eq!(e.resultado(), Resultado::Completada);
    assert_eq!(e.informe.ficheros, 3);
    assert_eq!(e.entorno.sistema, std::env::consts::OS);
    assert!(e.entorno.destino.is_some());
    assert!(e.fin_ms >= e.inicio_ms());
    assert!(h.pendientes().is_empty());
}

#[test]
fn la_base_ocupada_deja_la_entrada_pendiente_y_se_funde_despues() {
    let t = tempfile::tempdir().expect("tmp");
    let h = Historial::en(t.path().join("h")).con_espera(Duration::from_millis(100));
    let e = entrada_falsa(1, "/a", "/b", Resultado::Completada);
    let ocupada = h.ocupar().expect("ocupar");
    // En el mismo proceso también cuenta como ocupada (la GUI anota desde el
    // coordinador mientras el hilo de servicios puede tenerla abierta).
    let r = h.anotar(&e).expect("anotar");
    let Anotada::Pendiente(fichero) = r else {
        panic!("tenía que quedar pendiente: {r:?}");
    };
    assert!(fichero.is_file());
    assert_eq!(h.pendientes(), vec![fichero.clone()]);
    drop(ocupada);
    // Cualquiera que abra el historial la funde.
    let todo = h.cargar().expect("cargar");
    assert_eq!(todo.entradas(), std::slice::from_ref(&e));
    assert!(!fichero.exists());
    // Anotarla otra vez no la duplica (misma clave).
    assert_eq!(h.anotar(&e).expect("anotar"), Anotada::Guardada);
    assert_eq!(h.cargar().expect("cargar").len(), 1);
}

/// Criterio de §7.I: dos procesos que terminan copias a la vez no pierden
/// entradas, con la base ocupada adrede (las dos quedan pendientes y se
/// funden después) y sin ocupar (las dos entran, una espera a la otra).
#[test]
fn dos_procesos_a_la_vez_no_pierden_entradas() {
    let t = tempfile::tempdir().expect("tmp");
    let j = t.path().join("diarios");
    let h = Historial::para_diarios(Some(&j)).expect("historial");

    // 1. Con la base ocupada por este proceso durante las dos copias.
    let ocupada = h.ocupar().expect("ocupar");
    let hijos: Vec<Child> = (0..2)
        .map(|i| lanzar_hijo(t.path(), &format!("ocupada{i}"), &j))
        .collect();
    for hijo in hijos {
        esperar_hijo(hijo);
    }
    assert_eq!(
        h.pendientes().len(),
        2,
        "las dos entradas quedan pendientes"
    );
    drop(ocupada);
    let todo = h.cargar().expect("cargar");
    assert_eq!(todo.len(), 2);
    assert!(h.pendientes().is_empty(), "fundidas");

    // 2. Sin ocupar: las dos entran a la vez.
    let hijos: Vec<Child> = (0..2)
        .map(|i| lanzar_hijo(t.path(), &format!("libre{i}"), &j))
        .collect();
    for hijo in hijos {
        esperar_hijo(hijo);
    }
    let todo = h.cargar().expect("cargar");
    assert_eq!(todo.len(), 4, "ninguna perdida");
    for nombre in ["ocupada0", "ocupada1", "libre0", "libre1"] {
        let n = h
            .buscar(&Filtro::texto(format!("origen-{nombre}")))
            .expect("buscar")
            .len();
        assert_eq!(n, 1, "la copia {nombre} está una vez");
    }
}

fn lanzar_hijo(raiz: &Path, nombre: &str, diarios: &Path) -> Child {
    let origen = raiz.join(format!("origen-{nombre}"));
    sembrar(&origen, 4);
    let destino = raiz.join(format!("destino-{nombre}"));
    let exe = std::env::current_exe().expect("exe");
    Command::new(exe)
        .args(["--exact", "hijo_copia", "--nocapture", "--test-threads=1"])
        .env(
            VAR_HIJO,
            format!(
                "{}|{}|{}",
                origen.display(),
                destino.display(),
                diarios.display()
            ),
        )
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("lanzar hijo")
}

fn esperar_hijo(mut hijo: Child) {
    let limite = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(estado) = hijo.try_wait().expect("esperar hijo") {
            assert!(estado.success(), "el hijo falló: {estado}");
            return;
        }
        if Instant::now() > limite {
            let _ = hijo.kill();
            let _ = hijo.wait();
            panic!("el hijo no terminó en 60 s");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// No es una prueba: es el cuerpo de los procesos hijos de la de arriba. Sin
/// la variable no hace nada.
#[test]
fn hijo_copia() {
    let Ok(v) = std::env::var(VAR_HIJO) else {
        return;
    };
    let partes: Vec<PathBuf> = v.split('|').map(PathBuf::from).collect();
    let [origen, destino, diarios] = partes.as_slice() else {
        panic!("variable mal formada: {v}");
    };
    let informe = copiar(origen, destino, diarios);
    assert_eq!(informe.resultado, Resultado::Completada);
}

fn entrada_falsa(n: u64, origen: &str, destino: &str, resultado: Resultado) -> EntradaHistorial {
    let p = Peticion {
        operacion: Operacion::Copiar,
        origenes: vec![PathBuf::from(origen)],
        destino: Destino::Carpeta(PathBuf::from(destino)),
        opciones: copyza_core::Opciones::default(),
    };
    let informe = Informe {
        id_tarea: format!("{n:016x}"),
        resultado,
        estado: copyza_core::EstadoTarea::Terminada,
        inicio_ms: 1_700_000_000_000 + i64::try_from(n).unwrap_or(0) * 60_000,
        duracion_ms: 1_000 + n,
        ficheros: n,
        bytes: n * 1_000,
        bytes_verificados: n * 1_000,
        velocidad_media: 1_000_000,
        acciones: ResumenAcciones::default(),
        avisos: 0,
        errores: Vec::new(),
    };
    EntradaHistorial::nueva(&p, &informe, Entorno::default())
}

/// 5 000 entradas con rutas variadas.
fn cinco_mil() -> Vec<EntradaHistorial> {
    let carpetas = ["Fotos", "Documentos", "Música", "Vídeos", "Proyectos"];
    let destinos = ["/media/usb", "/mnt/nas/copias", "/run/media/disco"];
    (0..RETENCION_POR_DEFECTO as u64)
        .map(|i| {
            let o = format!(
                "/home/usuario/{}/{}-{i}",
                carpetas[(i % 5) as usize],
                ["viaje", "trabajo", "casa"][(i % 3) as usize]
            );
            let resultado = if i % 7 == 0 {
                Resultado::CompletadaConErrores
            } else {
                Resultado::Completada
            };
            entrada_falsa(i, &o, destinos[(i % 3) as usize], resultado)
        })
        .collect()
}

fn mediana(mut v: Vec<Duration>) -> Duration {
    v.sort();
    v[v.len() / 2]
}

/// Criterio de §7.I: buscar en 5 000 entradas tarda ≤ 20 ms (en memoria,
/// que es como busca la GUI). Mide también la carga desde el disco, que va
/// en el hilo de servicios y no tiene meta.
#[test]
fn buscar_en_cinco_mil_entradas() {
    let t = tempfile::tempdir().expect("tmp");
    let h = Historial::en(t.path().join("h"));
    h.anotar_varias(&cinco_mil()).expect("anotar");

    let mut cargas = Vec::new();
    let mut todo = EnMemoria::default();
    for _ in 0..3 {
        let inicio = Instant::now();
        todo = h.cargar().expect("cargar");
        cargas.push(inicio.elapsed());
    }
    assert_eq!(todo.len(), RETENCION_POR_DEFECTO);

    let filtros = [
        Filtro::texto("música viaje"),
        Filtro::texto("NAS"),
        Filtro::texto("no-sale-en-ninguna"),
        Filtro {
            texto: "fotos".to_owned(),
            resultados: vec![Resultado::CompletadaConErrores],
            desde_ms: Some(1_700_000_000_000 + 1_000 * 60_000),
            ..Filtro::default()
        },
    ];
    // Lo mismo contado a lo bruto, sin el índice en minúsculas.
    let a_lo_bruto = |f: &Filtro| {
        todo.entradas()
            .iter()
            .filter(|e| {
                let rutas: Vec<String> = e
                    .peticion
                    .origenes
                    .iter()
                    .chain([&e.peticion.destino])
                    .map(|r| r.0.to_string_lossy().to_lowercase())
                    .collect();
                f.texto
                    .split_whitespace()
                    .all(|p| rutas.iter().any(|r| r.contains(&p.to_lowercase())))
                    && (f.resultados.is_empty() || f.resultados.contains(&e.resultado()))
                    && f.desde_ms.is_none_or(|d| e.inicio_ms() >= d)
            })
            .count()
    };
    let esperados: Vec<usize> = filtros.iter().map(a_lo_bruto).collect();
    assert_eq!(esperados[2], 0);
    assert!(esperados.iter().all(|n| *n < RETENCION_POR_DEFECTO));
    assert!(esperados[0] > 100 && esperados[1] > 1_000 && esperados[3] > 50);
    let mut tiempos = Vec::new();
    for _ in 0..5 {
        for (f, n) in filtros.iter().zip(esperados.iter().copied()) {
            let inicio = Instant::now();
            let r = todo.buscar(f);
            tiempos.push(inicio.elapsed());
            assert_eq!(r.len(), n, "{f:?}");
        }
    }
    let busqueda = mediana(tiempos.clone());
    let peor = tiempos.iter().max().copied().unwrap_or_default();
    eprintln!(
        "historial: 5 000 entradas; buscar en memoria: mediana {:.2} ms, peor {:.2} ms; \
         cargar del disco: mediana {:.1} ms",
        busqueda.as_secs_f64() * 1e3,
        peor.as_secs_f64() * 1e3,
        mediana(cargas).as_secs_f64() * 1e3
    );
    assert!(
        busqueda <= Duration::from_millis(20),
        "buscar tarda {busqueda:?}"
    );
}

#[test]
fn retencion_ajustable_borra_las_mas_antiguas() {
    let t = tempfile::tempdir().expect("tmp");
    let h = Historial::en(t.path().join("h"));
    assert_eq!(h.retencion().expect("retención"), RETENCION_POR_DEFECTO);
    for i in 0..5 {
        h.anotar(&entrada_falsa(i, "/o", "/d", Resultado::Completada))
            .expect("anotar");
    }
    assert_eq!(h.fijar_retencion(3).expect("fijar"), 2);
    assert_eq!(h.retencion().expect("retención"), 3);
    h.anotar(&entrada_falsa(9, "/o", "/d", Resultado::Completada))
        .expect("anotar");
    let ids: Vec<u64> = h
        .cargar()
        .expect("cargar")
        .entradas()
        .iter()
        .map(|e| e.informe.ficheros)
        .collect();
    assert_eq!(
        ids,
        [9, 4, 3],
        "las más recientes, de la última a la primera"
    );
    // Borrar una.
    let clave = h.cargar().expect("cargar").entradas()[1].clave.clone();
    assert!(h.borrar(&clave).expect("borrar"));
    assert!(!h.borrar(&clave).expect("borrar otra vez"));
    assert_eq!(h.cargar().expect("cargar").len(), 2);
}

/// Criterio de §7.I: el JSON exportado se vuelve a leer con serde y da el
/// mismo `Informe`. Con eventos por fichero y verificación, el historial
/// guarda el manifiesto y el informe exportado lo trae.
#[test]
fn informe_exportado_y_manifiesto() {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d, j) = (
        t.path().join("Fotos"),
        t.path().join("usb"),
        t.path().join("j"),
    );
    sembrar(&o, 5);
    escribir(&o.join("raíz con espacio.txt"), b"hola");
    let mut op = opciones(&j);
    op.eventos_por_fichero = true;
    op.verificacion = Verificacion::Normal;
    op.calcular_huellas = true;
    let (motor, _) = motor_std();
    let (_, r) = ejecutar(motor.iniciar(peticion(&o, &d, op)).expect("iniciar"));
    let informe = r.expect("informe");

    let h = Historial::para_diarios(Some(&j)).expect("historial");
    let e = h
        .entrada(&informe.id_tarea[..6])
        .expect("entrada")
        .expect("existe");
    assert_eq!(e.informe, informe);

    let salida = t.path().join("exportado");
    let x = h.exportar(&e, &salida).expect("exportar");
    let leido: InformeExportado =
        serde_json::from_slice(&std::fs::read(&x.json).expect("leer")).expect("serde");
    assert_eq!(leido.informe, informe, "el mismo Informe");
    assert_eq!(leido, InformeExportado::from(&e));
    assert_eq!(leido.formato, "copyza-informe");

    let m = x.manifiesto.expect("con manifiesto");
    assert_eq!(m.extension().and_then(|x| x.to_str()), Some("blake3"));
    let texto = std::fs::read_to_string(&m).expect("manifiesto");
    assert_eq!(texto.lines().count(), 6, "{texto}");
    assert!(texto.contains("  Fotos/sub/f0.txt"), "{texto}");
    assert!(texto.contains("  Fotos/raíz con espacio.txt"), "{texto}");
    // El manifiesto vale contra el destino.
    let lineas = copyza_hash::manifiesto::leer(
        &mut std::io::BufReader::new(std::fs::File::open(&m).expect("abrir")),
        copyza_core::Algoritmo::Blake3,
    )
    .expect("manifiesto legible");
    assert_eq!(lineas.len(), 6);
    for l in lineas {
        let ruta = d.join(String::from_utf8(l.ruta).expect("utf-8"));
        let (h2, _) =
            copyza_hash::hash_fichero(copyza_core::Algoritmo::Blake3, &ruta).expect("hash");
        assert_eq!(h2, l.huella, "{}", ruta.display());
    }

    // Borrar la entrada borra su manifiesto.
    let guardado = h.ruta_manifiesto(&e).expect("guardado");
    assert!(h.borrar(&e.clave).expect("borrar"));
    assert!(!guardado.exists());
}
