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

// ---- R2: registro completo (fase3-rediseno §2.6) ----

#[test]
fn el_registro_completo_va_con_la_entrada() {
    use copyza_core::EstadoTarea;
    use copyza_core::historial::VERSION_ENTRADA;
    use copyza_core::registro::{PASO_INICIAL_MS, QuienDecide, Suceso, TipoDecision};

    let t = tempfile::tempdir().expect("tmp");
    let (o, d, j) = (
        t.path().join("Fotos"),
        t.path().join("usb"),
        t.path().join("j"),
    );
    sembrar(&o, 20);
    // Un conflicto idéntico y uno distinto (la política por defecto salta).
    escribir(&d.join("Fotos/sub/f0.txt"), b"contenido 0");
    escribir(&d.join("Fotos/sub/f1.txt"), b"otra cosa");
    let (motor, _) = motor_std();
    let tarea = motor
        .iniciar(peticion(&o, &d, opciones(&j)))
        .expect("iniciar");
    let mando = tarea.mando();
    mando.pausar().expect("pausar");
    std::thread::sleep(Duration::from_millis(150));
    mando.reanudar().expect("reanudar");
    let (_, r) = ejecutar(tarea);
    let informe = r.expect("informe");

    let h = Historial::para_diarios(Some(&j)).expect("historial");
    // La lista va sin el registro (ligera).
    let todo = h.cargar().expect("cargar");
    let ligera = &todo.entradas()[0];
    assert_eq!(ligera.version_entrada, VERSION_ENTRADA);
    assert!(ligera.registro.is_none());
    // La entrada sola, con él.
    let e = h.entrada(&ligera.clave).expect("leer").expect("existe");
    let reg = e.registro.clone().expect("registro");
    assert_eq!(h.registro(&e.clave).expect("registro"), Some(reg.clone()));

    // Línea de tiempo: inicio, la pausa y su reanudación, y el fin.
    let sucesos: Vec<Suceso> = reg.linea.iter().map(|p| p.suceso).collect();
    assert_eq!(sucesos.first(), Some(&Suceso::Inicio { reanudada: false }));
    assert_eq!(
        sucesos.last(),
        Some(&Suceso::Fin {
            resultado: informe.resultado
        })
    );
    let pausa = sucesos
        .iter()
        .position(|s| {
            *s == Suceso::Estado {
                estado: EstadoTarea::Pausada,
            }
        })
        .expect("pausa en la línea");
    assert!(
        sucesos[pausa..].contains(&Suceso::Estado {
            estado: EstadoTarea::EnCurso
        }),
        "reanudación tras la pausa: {sucesos:?}"
    );
    assert!(reg.linea.windows(2).all(|w| w[0].t_ms <= w[1].t_ms));
    assert!(reg.linea_omitidos == 0);
    // Conflictos: el idéntico y el saltado, los dos automáticos.
    let decisiones: Vec<_> = reg
        .decisiones
        .iter()
        .map(|d| (d.tipo, d.quien, d.cuantos))
        .collect();
    assert!(
        decisiones.contains(&(TipoDecision::SaltarIdenticos, QuienDecide::Automatico, 1))
            && decisiones.contains(&(TipoDecision::Saltar, QuienDecide::Automatico, 1)),
        "{decisiones:?}"
    );
    // Velocidad y tramos.
    assert!(!reg.velocidad.is_empty());
    assert_eq!(reg.paso_ms, PASO_INICIAL_MS);
    assert!(!reg.tramos.is_empty());
    let fin = reg.linea.last().map(|p| p.t_ms).unwrap_or(0);
    assert_eq!(reg.tramos.last().map(|x| x.hasta_ms), Some(fin));

    // El informe exportado lo lleva, aunque se exporte la entrada ligera.
    let exportado = h
        .exportar(ligera, &t.path().join("informes"))
        .expect("exportar");
    let leido: InformeExportado =
        serde_json::from_slice(&std::fs::read(&exportado.json).expect("leer")).expect("serde");
    assert_eq!(leido.version, 2);
    assert_eq!(leido.registro, Some(reg));

    // Borrar la entrada borra su registro.
    assert!(h.borrar(&e.clave).expect("borrar"));
    assert_eq!(h.registro(&e.clave).expect("registro"), None);
}

/// Una entrada guardada por la versión anterior (generada con el código de
/// main antes del registro completo) se lee igual, sin registro.
#[test]
fn las_entradas_de_la_version_1_se_leen_sin_registro() {
    let json = include_str!("datos/historial-entrada-v1.json");
    let e: EntradaHistorial = serde_json::from_str(json).expect("entrada v1");
    assert_eq!(e.version_entrada, 1);
    assert!(e.registro.is_none());
    assert_eq!(e.clave, "1797861780000-3f2a9c0d1e2b4a5f");
    assert_eq!(e.errores_total, 1);
    assert_eq!(e.informe.errores.len(), 1);

    // Y desde una base: entra como pendiente y se funde.
    let t = tempfile::tempdir().expect("tmp");
    let h = Historial::en(t.path().join("h"));
    h.fijar_retencion_dias(None).expect("siempre");
    std::fs::write(
        h.carpeta()
            .join(format!("historial-pendiente-{}.json", e.clave)),
        json,
    )
    .expect("pendiente");
    let todo = h.cargar().expect("cargar");
    assert_eq!(todo.entradas(), std::slice::from_ref(&e));
    let leida = h.entrada("3f2a").expect("leer").expect("existe");
    assert_eq!(leida, e);
    assert_eq!(h.registro(&e.clave).expect("registro"), None);
    let x = h
        .exportar(&e, &t.path().join("informes"))
        .expect("exportar");
    let leido: InformeExportado =
        serde_json::from_slice(&std::fs::read(&x.json).expect("leer")).expect("serde");
    assert!(leido.registro.is_none());
    assert_eq!(leido.informe, e.informe);
}

#[test]
fn retencion_por_dias() {
    use copyza_core::RegistroCopia;
    use copyza_core::historial::{RETENCION_DIAS_POR_DEFECTO, RETENCIONES_DIAS};

    const DIA: i64 = 86_400_000;
    let ahora = i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("reloj")
            .as_millis(),
    )
    .expect("ms");
    let hace = |n: u64, dias: i64| {
        let mut e = entrada_falsa(n, "/o", "/d", Resultado::Completada);
        e.fin_ms = ahora - dias * DIA;
        e.informe.inicio_ms = e.fin_ms - 1_000;
        e.clave = clave_de(&e.informe);
        e.registro = Some(RegistroCopia {
            paso_ms: 250,
            linea_omitidos: n,
            ..RegistroCopia::default()
        });
        e
    };
    let t = tempfile::tempdir().expect("tmp");
    let h = Historial::en(t.path().join("h"));
    assert_eq!(RETENCION_DIAS_POR_DEFECTO, Some(90));
    assert_eq!(RETENCIONES_DIAS, [Some(30), Some(90), Some(365), None]);
    assert_eq!(h.retencion_dias().expect("días"), Some(90));
    let entradas = [hace(1, 100), hace(2, 40), hace(3, 10), hace(4, 0)];
    h.anotar_varias(&entradas).expect("anotar");
    let quedan = |h: &Historial| -> Vec<u64> {
        h.cargar()
            .expect("cargar")
            .entradas()
            .iter()
            .map(|e| e.informe.ficheros)
            .collect()
    };
    assert_eq!(quedan(&h), [4, 3, 2], "la de hace 100 días sobra");
    assert_eq!(h.registro(&entradas[0].clave).expect("registro"), None);
    assert!(h.registro(&entradas[1].clave).expect("registro").is_some());

    assert_eq!(h.fijar_retencion_dias(Some(30)).expect("30"), 1);
    assert_eq!(h.retencion_dias().expect("días"), Some(30));
    assert_eq!(quedan(&h), [4, 3]);
    assert_eq!(
        h.registro(&entradas[1].clave).expect("registro"),
        None,
        "la poda borra también el registro"
    );

    assert_eq!(h.fijar_retencion_dias(None).expect("siempre"), 0);
    assert_eq!(h.retencion_dias().expect("días"), None);
    h.anotar(&entradas[0]).expect("anotar");
    assert_eq!(quedan(&h), [4, 3, 1], "siempre: no se borra nada");
    // La retención por número sigue valiendo a la vez.
    assert_eq!(h.fijar_retencion(2).expect("2"), 1);
    assert_eq!(quedan(&h), [4, 3]);
    assert_eq!(h.fijar_retencion_dias(Some(365)).expect("365"), 0);
}
