// SPDX-License-Identifier: GPL-3.0-or-later

//! Criterios de aceptación del motor (`docs/diseno/fase1.md`, §9.C) con los
//! dobles de prueba de `copyza_core::pruebas`.

mod comun;

use std::fs;
use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use comun::*;
use copyza_core::pruebas::{
    BackendConFallos, BackendStd, Efecto, OpFallo, Regla, SistemaConFallos, SistemaStd,
};
use copyza_core::{
    Accion, CuerpoEvento, Decision, Destino, Diario, ErrorMotor, EstadoTarea, Motor, Operacion,
    Peticion, PeticionVerificacion, Referencia, Resolucion, Resultado, TipoError, Verificacion,
    pendientes,
};
use copyza_io::{ReglasNombres, TipoSistemaFicheros};

#[test]
fn copia_un_arbol_identico_sin_temporales() {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
    arbol(&o);
    let (motor, _) = motor_std();
    let tarea = motor
        .iniciar(peticion(&o, &d, opciones(&j)))
        .expect("inicia");
    let (ev, r) = ejecutar(tarea);
    let inf = r.expect("informe");
    sobre_correcto(&ev);
    assert_eq!(inf.resultado, Resultado::Completada, "{:?}", inf.errores);
    assert_eq!(mapa(&o, true), mapa(&d.join("o"), true));
    assert!(temporales(&d).is_empty());
    // Terminada sin errores: el diario se borra.
    assert!(diarios(&j).is_empty());
    assert!(inf.acciones.flujo >= 24);
    assert!(inf.bytes_verificados >= 3 << 20);
    let t = tipos(&ev);
    assert!(t.contains(&"estrategia".to_owned()));
    assert!(t.contains(&"escaneo".to_owned()));
}

#[test]
fn lectura_unica_del_origen() {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
    arbol(&o);
    let total: u64 = mapa(&o, false)
        .values()
        .map(|n| match n {
            Nodo::Fichero(v, _) => v.len() as u64,
            _ => 0,
        })
        .sum();
    let (motor, b) = motor_std();
    let (_, r) = ejecutar(
        motor
            .iniciar(peticion(&o, &d, opciones(&j)))
            .expect("inicia"),
    );
    r.expect("informe");
    // Cada byte del origen se lee una vez; la verificación lee el destino.
    assert_eq!(b.bytes_leidos_bajo(&o), total);
    assert!(b.bytes_leidos_bajo(&d) >= total);
}

#[test]
fn verificacion_fallida_reintenta_y_no_deja_el_nombre_final() {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
    escribir(&o.join("bien.txt"), b"bien");
    escribir(&o.join("roto.txt"), b"se corrompe siempre");
    escribir(&o.join("una_vez.txt"), b"se corrompe una vez");
    let backend = BackendConFallos::nuevo(Arc::new(BackendStd::nuevo()))
        .con(Regla::nueva(OpFallo::Copiar, Efecto::Corromper).en_ruta("roto"))
        .con(
            Regla::nueva(OpFallo::Copiar, Efecto::Corromper)
                .en_ruta("una_vez")
                .veces(1),
        );
    let motor = Motor::con(Arc::new(backend), Arc::new(SistemaStd::nuevo()));
    let (ev, r) = ejecutar(
        motor
            .iniciar(peticion(&o, &d, opciones(&j)))
            .expect("inicia"),
    );
    let inf = r.expect("informe");
    assert_eq!(inf.resultado, Resultado::CompletadaConErrores);
    assert!(hay(
        &ev,
        |c| matches!(c, CuerpoEvento::Reintento { error, .. }
        if error.tipo == TipoError::VerificacionFallida)
    ));
    assert_eq!(inf.errores.len(), 1);
    assert_eq!(inf.errores[0].tipo, TipoError::VerificacionFallida);
    assert_eq!(inf.errores[0].intentos, 3);
    assert!(!d.join("o/roto.txt").exists());
    assert_eq!(
        fs::read(d.join("o/una_vez.txt")).expect("leer"),
        b"se corrompe una vez"
    );
    assert_eq!(fs::read(d.join("o/bien.txt")).expect("leer"), b"bien");
    assert!(temporales(&d).is_empty());
    // Con errores, el diario se conserva pero no se lista como pendiente.
    assert_eq!(diarios(&j).len(), 1);
    assert!(pendientes(Some(&j)).expect("pendientes").is_empty());
}

#[test]
fn un_error_no_detiene_la_copia() {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
    for i in 0..10 {
        escribir(&o.join(format!("f{i}")), &datos(100, i));
    }
    let backend = BackendConFallos::nuevo(Arc::new(BackendStd::nuevo())).con(
        Regla::nueva(
            OpFallo::Copiar,
            Efecto::Error(io::ErrorKind::PermissionDenied),
        )
        .en_ruta("f3"),
    );
    let motor = Motor::con(Arc::new(backend), Arc::new(SistemaStd::nuevo()));
    let (ev, r) = ejecutar(
        motor
            .iniciar(peticion(&o, &d, opciones(&j)))
            .expect("inicia"),
    );
    let inf = r.expect("informe");
    assert_eq!(inf.resultado, Resultado::CompletadaConErrores);
    assert_eq!(inf.errores.len(), 1);
    let e = &inf.errores[0];
    assert_eq!(e.tipo, TipoError::SinPermiso);
    assert!(!e.sugerencia.texto.is_empty());
    assert!(!e.reintentable);
    assert!(hay(&ev, |c| matches!(c, CuerpoEvento::Error { .. })));
    assert_eq!(inf.ficheros, 9);
    assert!(!d.join("o/f3").exists());
}

#[test]
fn reintento_tras_en_uso() {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
    escribir(&o.join("ocupado"), b"datos");
    let backend = BackendConFallos::nuevo(Arc::new(BackendStd::nuevo()))
        .con(Regla::nueva(OpFallo::Copiar, Efecto::Error(io::ErrorKind::ResourceBusy)).veces(1));
    let motor = Motor::con(Arc::new(backend), Arc::new(SistemaStd::nuevo()));
    let (ev, r) = ejecutar(
        motor
            .iniciar(peticion(&o, &d, opciones(&j)))
            .expect("inicia"),
    );
    let inf = r.expect("informe");
    assert_eq!(inf.resultado, Resultado::Completada);
    assert!(hay(
        &ev,
        |c| matches!(c, CuerpoEvento::Reintento { intento: 2, error, .. }
        if error.tipo == TipoError::EnUso)
    ));
    assert_eq!(fs::read(d.join("o/ocupado")).expect("leer"), b"datos");
}

#[test]
fn disco_lleno_pausa_y_reanudar_termina() {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
    for i in 0..5 {
        escribir(&o.join(format!("f{i}")), &datos(5000, i));
    }
    let backend = BackendConFallos::nuevo(Arc::new(BackendStd::nuevo())).con(
        Regla::nueva(OpFallo::Copiar, Efecto::Error(io::ErrorKind::StorageFull))
            .desde(3)
            .veces(1),
    );
    let motor = Motor::con(Arc::new(backend), Arc::new(SistemaStd::nuevo()));
    let mut op = opciones(&j);
    op.hilos = 1;
    let tarea = motor.iniciar(peticion(&o, &d, op)).expect("inicia");
    let mando = tarea.mando();
    let mut vistos = Vec::new();
    let mut espacio = false;
    for e in tarea.eventos().iter() {
        if let CuerpoEvento::EspacioInsuficiente { .. } = e.cuerpo {
            espacio = true;
        }
        if let CuerpoEvento::Estado {
            estado: EstadoTarea::SinEspacio,
            ..
        } = e.cuerpo
        {
            // Lo que se escribía se abandona y lo escrito se termina de
            // verificar: enseguida no queda ningún temporal.
            let limite = Instant::now() + Duration::from_secs(5);
            while !temporales(&d).is_empty() && Instant::now() < limite {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(temporales(&d).is_empty());
            mando.reanudar().expect("reanudar");
        }
        vistos.push(e);
    }
    let inf = tarea.esperar().expect("informe");
    assert!(espacio);
    assert!(hay(&vistos, |c| matches!(
        c,
        CuerpoEvento::Estado {
            estado: EstadoTarea::SinEspacio,
            ..
        }
    )));
    assert_eq!(inf.resultado, Resultado::Completada);
    assert_eq!(mapa(&o, false), mapa(&d.join("o"), false));
}

// ---- conflictos ----

fn conflicto(
    resolucion: Resolucion,
) -> (
    tempfile::TempDir,
    Vec<copyza_core::Evento>,
    copyza_core::Informe,
    Arc<BackendStd>,
) {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
    escribir(&o.join("igual.txt"), b"igual");
    escribir(&o.join("foto.jpg"), b"nueva");
    escribir(&o.join("viejo.txt"), b"origen viejo");
    escribir(&d.join("o/igual.txt"), b"igual");
    escribir(&d.join("o/foto.jpg"), b"la de antes");
    escribir(&d.join("o/viejo.txt"), b"destino nuevo");
    fijar_fecha(&o.join("foto.jpg"), 2_000_000_000);
    fijar_fecha(&d.join("o/foto.jpg"), 1_000_000_000);
    fijar_fecha(&o.join("viejo.txt"), 1_000_000_000);
    fijar_fecha(&d.join("o/viejo.txt"), 2_000_000_000);
    let b = Arc::new(BackendStd::nuevo());
    let motor = Motor::con(b.clone(), Arc::new(SistemaStd::nuevo()));
    let mut op = opciones(&j);
    op.conflictos.si_difieren = resolucion;
    let (ev, r) = ejecutar(motor.iniciar(peticion(&o, &d, op)).expect("inicia"));
    (t, ev, r.expect("informe"), b)
}

#[test]
fn conflicto_identicos_se_saltan_sin_escribir() {
    let (t, ev, inf, b) = conflicto(Resolucion::Saltar);
    assert_eq!(b.escrituras(), 0);
    assert_eq!(inf.acciones.saltados_identicos, 1);
    assert_eq!(inf.acciones.saltados_existentes, 2);
    assert!(hay(&ev, |c| matches!(
        c,
        CuerpoEvento::ConflictoResuelto {
            identicos: true,
            ..
        }
    )));
    assert_eq!(
        fs::read(t.path().join("d/o/foto.jpg")).expect("leer"),
        b"la de antes"
    );
    // Saltar por conflicto cuenta como «completada con errores» (informe.rs).
    assert_eq!(inf.resultado, Resultado::CompletadaConErrores);
}

#[test]
fn conflicto_reemplazar() {
    let (t, _, inf, b) = conflicto(Resolucion::Reemplazar);
    assert_eq!(b.escrituras(), 2);
    assert_eq!(inf.resultado, Resultado::Completada);
    assert_eq!(
        fs::read(t.path().join("d/o/foto.jpg")).expect("leer"),
        b"nueva"
    );
    assert_eq!(
        fs::read(t.path().join("d/o/viejo.txt")).expect("leer"),
        b"origen viejo"
    );
}

#[test]
fn conflicto_reemplazar_si_mas_nuevo() {
    let (t, _, inf, _) = conflicto(Resolucion::ReemplazarSiMasNuevo);
    assert_eq!(
        fs::read(t.path().join("d/o/foto.jpg")).expect("leer"),
        b"nueva"
    );
    assert_eq!(
        fs::read(t.path().join("d/o/viejo.txt")).expect("leer"),
        b"destino nuevo"
    );
    assert_eq!(inf.acciones.saltados_existentes, 1);
}

#[test]
fn conflicto_conservar_ambos() {
    let (t, _, inf, _) = conflicto(Resolucion::ConservarAmbos);
    let d = t.path().join("d/o");
    assert_eq!(fs::read(d.join("foto.jpg")).expect("leer"), b"la de antes");
    assert_eq!(fs::read(d.join("foto (1).jpg")).expect("leer"), b"nueva");
    assert_eq!(
        fs::read(d.join("viejo (1).txt")).expect("leer"),
        b"origen viejo"
    );
    assert!(!d.join("igual (1).txt").exists());
    assert_eq!(inf.resultado, Resultado::Completada);
}

#[test]
fn conflicto_preguntar_decidir_y_para_todos() {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
    for i in 0..4 {
        escribir(&o.join(format!("c{i}")), b"origen");
        escribir(&d.join(format!("o/c{i}")), b"destino distinto");
    }
    escribir(&o.join("libre"), b"sin conflicto");
    let (motor, _) = motor_std();
    let mut op = opciones(&j);
    op.conflictos.si_difieren = Resolucion::Preguntar;
    let tarea = motor.iniciar(peticion(&o, &d, op)).expect("inicia");
    let mando = tarea.mando();
    let mut ids = Vec::new();
    let mut ev = Vec::new();
    let mut esperando = false;
    let mut decididos = false;
    for e in tarea.eventos().iter() {
        if let CuerpoEvento::ConflictoPendiente { id, ruta, .. } = &e.cuerpo {
            ids.push((*id, ruta.0.clone()));
        }
        if let CuerpoEvento::Estado {
            estado: EstadoTarea::EsperandoDecisiones,
            ..
        } = e.cuerpo
        {
            esperando = true;
            if !decididos {
                decididos = true;
                assert_eq!(ids.len(), 4);
                // El primero se reemplaza; los demás, «saltar» para todos.
                mando
                    .decidir(ids[0].0, Decision::Reemplazar, false)
                    .expect("decidir");
                mando
                    .decidir(ids[1].0, Decision::Saltar, true)
                    .expect("decidir");
            }
        }
        ev.push(e);
    }
    let inf = tarea.esperar().expect("informe");
    assert!(esperando);
    // La copia siguió con lo demás mientras esperaba.
    assert_eq!(fs::read(d.join("o/libre")).expect("leer"), b"sin conflicto");
    let reemplazado = ids[0].1.file_name().expect("nombre").to_owned();
    assert_eq!(
        fs::read(d.join("o").join(&reemplazado)).expect("leer"),
        b"origen"
    );
    let decididos: Vec<_> = ev
        .iter()
        .filter(|e| matches!(e.cuerpo, CuerpoEvento::ConflictoDecidido { .. }))
        .collect();
    assert_eq!(decididos.len(), 2);
    assert_eq!(inf.acciones.saltados_existentes, 3);
    assert!(mando.pausar().is_err(), "tras el fin el mando ya no vale");
}

// ---- comprobaciones previas ----

#[test]
fn destino_dentro_del_origen() {
    let t = tempfile::tempdir().expect("tmp");
    let o = t.path().join("o");
    escribir(&o.join("a"), b"a");
    let (motor, _) = motor_std();
    let r = motor.iniciar(peticion(
        &o,
        &o.join("dentro"),
        opciones(&t.path().join("j")),
    ));
    assert!(matches!(r, Err(ErrorMotor::DestinoDentroDeOrigen { .. })));
    let r = motor.iniciar(peticion(
        &t.path().join("no"),
        &t.path().join("d"),
        opciones(t.path()),
    ));
    assert!(matches!(r, Err(ErrorMotor::OrigenNoExiste(_))));
}

fn volumen_simulado(tipo: TipoSistemaFicheros, id: u64) -> copyza_io::InfoVolumen {
    let mut v = SistemaStd::volumen_generico(id);
    v.reglas = ReglasNombres::para(&tipo);
    if tipo == TipoSistemaFicheros::Fat32 {
        v.max_fichero = Some((4 << 30) - 1);
    }
    v.tipo = tipo;
    v
}

#[test]
fn colision_de_mayusculas() {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
    escribir(&o.join("Foto.JPG"), b"1");
    escribir(&o.join("foto.jpg"), b"2");
    // En un origen que no distingue mayúsculas (NTFS, APFS por defecto) el
    // segundo nombre sobrescribe el primero: el caso no se puede montar.
    if fs::read_dir(&o).expect("listar").count() < 2 {
        eprintln!("el origen no distingue mayúsculas: prueba omitida");
        return;
    }
    fs::create_dir_all(&d).expect("d");
    let mut vol = SistemaStd::volumen_generico(77);
    vol.reglas.distingue_mayusculas = Some(false);
    let sistema = SistemaStd::nuevo().con_volumen(&d, vol);
    let motor = Motor::con(Arc::new(BackendStd::nuevo()), Arc::new(sistema));
    let (_, r) = ejecutar(
        motor
            .iniciar(peticion(&o, &d, opciones(&j)))
            .expect("inicia"),
    );
    let inf = r.expect("informe");
    assert_eq!(inf.errores.len(), 1);
    assert_eq!(inf.errores[0].tipo, TipoError::ColisionMayusculas);
    assert_eq!(inf.ficheros, 1);
}

#[test]
fn fichero_de_5_gib_hacia_fat32() {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
    fs::create_dir_all(&o).expect("o");
    let f = fs::File::create(o.join("enorme.iso")).expect("crear");
    f.set_len(5 << 30).expect("disperso");
    escribir(&o.join("pequeno.txt"), b"cabe");
    fs::create_dir_all(&d).expect("d");
    let sistema =
        SistemaStd::nuevo().con_volumen(&d, volumen_simulado(TipoSistemaFicheros::Fat32, 77));
    let b = Arc::new(BackendStd::nuevo());
    let motor = Motor::con(b.clone(), Arc::new(sistema));
    let (_, r) = ejecutar(
        motor
            .iniciar(peticion(&o, &d, opciones(&j)))
            .expect("inicia"),
    );
    let inf = r.expect("informe");
    assert_eq!(inf.errores.len(), 1);
    assert_eq!(inf.errores[0].tipo, TipoError::DemasiadoGrande);
    assert_eq!(b.escrituras(), 1);
    assert_eq!(b.bytes_leidos(&o.join("enorme.iso")), 0);
    assert!(!d.join("o/enorme.iso").exists());
}

// ---- pausa y cancelación ----

fn motor_lento(ms: u64) -> Motor {
    Motor::con(
        Arc::new(BackendLento {
            interior: Arc::new(BackendStd::nuevo()),
            espera: Duration::from_millis(ms),
        }),
        Arc::new(SistemaStd::nuevo()),
    )
}

fn muchos(o: &std::path::Path, n: u64) {
    for i in 0..n {
        escribir(&o.join(format!("f{i:03}")), &datos(2 << 20, i));
    }
}

#[test]
fn pausa_congela_y_reanudar_termina() {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
    muchos(&o, 30);
    let mut op = opciones(&j);
    op.hilos = 2;
    let tarea = motor_lento(30)
        .iniciar(peticion(&o, &d, op))
        .expect("inicia");
    let mando = tarea.mando();
    let mut pausada_en: Option<Instant> = None;
    let mut bytes_al_pausar = None;
    let mut reanudado = false;
    let mut ev = Vec::new();
    for e in tarea.eventos().iter() {
        match &e.cuerpo {
            CuerpoEvento::Progreso(p) if pausada_en.is_none() && p.bytes_hechos > 0 => {
                mando.pausar().expect("pausar");
                pausada_en = Some(Instant::now());
            }
            CuerpoEvento::Progreso(p) if !reanudado => {
                if let Some(t0) = pausada_en {
                    let tras = t0.elapsed();
                    // Cada ejecutor frena en su siguiente trozo (1 MiB), pero
                    // antes puede estar en la espera de 30 ms del backend
                    // lento, y en los ejecutores de macOS de la CI esas
                    // esperas se alargan mucho más. Tras 500 ms, los bytes no
                    // se mueven durante otros 500 ms.
                    if tras >= Duration::from_millis(500) {
                        let b0 = *bytes_al_pausar.get_or_insert(p.bytes_hechos);
                        assert_eq!(p.bytes_hechos, b0, "avanza en pausa");
                        if tras >= Duration::from_millis(1000) {
                            reanudado = true;
                            mando.reanudar().expect("reanudar");
                        }
                    }
                }
            }
            _ => {}
        }
        ev.push(e);
    }
    let inf = tarea.esperar().expect("informe");
    assert!(reanudado);
    assert!(hay(&ev, |c| matches!(
        c,
        CuerpoEvento::Estado {
            estado: EstadoTarea::Pausada,
            ..
        }
    )));
    assert_eq!(inf.resultado, Resultado::Completada);
    assert_eq!(mapa(&o, false), mapa(&d.join("o"), false));
}

#[test]
fn cancelar_a_mitad_y_reanudar_el_diario() {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
    // Con sincronización agrupada, `ficheros_hechos` va hasta ~0,75 s por
    // detrás de lo copiado (grupo + cobertura del diario): hacen falta
    // ficheros para más de eso.
    // El retraso por operación es alto a propósito: con 30 ms, en la CI de
    // windows-x86_64 la copia llegó a terminar antes de que el progreso
    // contara 3 ficheros y la cancelación llegase (salió Completada). Solo se
    // espera hasta cancelar, así que no alarga el test.
    muchos(&o, 60);
    let mut op = opciones(&j);
    op.hilos = 2;
    let tarea = motor_lento(120)
        .iniciar(peticion(&o, &d, op))
        .expect("inicia");
    let mando = tarea.mando();
    let mut cancelado = false;
    for e in tarea.eventos().iter() {
        if let CuerpoEvento::Progreso(p) = &e.cuerpo
            && p.ficheros_hechos >= 3
            && !cancelado
        {
            cancelado = true;
            mando.cancelar().expect("cancelar");
        }
    }
    let inf = tarea.esperar().expect("informe");
    assert_eq!(inf.resultado, Resultado::Cancelada);
    assert!(temporales(&d).is_empty());
    let p = pendientes(Some(&j)).expect("pendientes");
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].estado, EstadoTarea::Cancelada);
    assert!(p[0].ficheros_hechos >= 3);
    // Reanudar del diario completa la copia.
    let (motor, _) = motor_std();
    let (ev, r) = ejecutar(motor.reanudar(&p[0].ruta).expect("reanuda"));
    let inf = r.expect("informe");
    assert_eq!(inf.resultado, Resultado::Completada, "{:?}", inf.errores);
    assert!(hay(&ev, |c| matches!(
        c,
        CuerpoEvento::Inicio {
            reanudada: true,
            ..
        }
    )));
    assert_eq!(mapa(&o, false), mapa(&d.join("o"), false));
    assert!(temporales(&d).is_empty());
    assert!(diarios(&j).is_empty());
}

// ---- diario ----

#[test]
fn diario_de_una_version_mayor_se_rechaza() {
    let t = tempfile::tempdir().expect("tmp");
    let ruta = t.path().join("x.redb");
    let p = peticion(t.path(), t.path(), opciones(t.path()));
    let d = Diario::crear(&ruta, copyza_core::IdTarea(7), &p).expect("crear");
    assert_eq!(d.peticion().expect("petición").origenes, p.origenes);
    drop(d);
    {
        let bd = redb::Database::open(&ruta).expect("abrir");
        let tx = bd.begin_write().expect("tx");
        {
            let def: redb::TableDefinition<'_, &str, &[u8]> = redb::TableDefinition::new("meta");
            let mut meta = tx.open_table(def).expect("tabla");
            meta.insert("version", 2u32.to_le_bytes().as_slice())
                .expect("insertar");
        }
        tx.commit().expect("commit");
    }
    assert!(matches!(
        Diario::abrir(&ruta),
        Err(ErrorMotor::DiarioIncompatible {
            encontrada: 2,
            soportada: 1
        })
    ));
}

// ---- mover ----

#[test]
fn mover_en_el_mismo_volumen_renombra() {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
    arbol(&o);
    let antes = mapa(&o, false);
    let (motor, b) = motor_std();
    let mut p = peticion(&o, &d, opciones(&j));
    p.operacion = Operacion::Mover;
    let (_, r) = ejecutar(motor.iniciar(p).expect("inicia"));
    let inf = r.expect("informe");
    assert_eq!(inf.resultado, Resultado::Completada, "{:?}", inf.errores);
    assert!(inf.acciones.renombrados >= 24);
    assert_eq!(b.escrituras(), 0);
    assert!(!o.exists(), "el origen vacío se borra");
    assert_eq!(antes, mapa(&d.join("o"), false));
}

#[test]
fn mover_entre_volumenes_copia_y_borra_el_origen() {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
    arbol(&o);
    let antes = mapa(&o, false);
    fs::create_dir_all(&d).expect("d");
    let sistema = SistemaStd::nuevo().con_volumen(&d, SistemaStd::volumen_generico(9_999));
    let b = Arc::new(BackendStd::nuevo());
    let motor = Motor::con(b.clone(), Arc::new(sistema));
    let mut p = peticion(&o, &d, opciones(&j));
    p.operacion = Operacion::Mover;
    let (_, r) = ejecutar(motor.iniciar(p).expect("inicia"));
    let inf = r.expect("informe");
    assert_eq!(inf.resultado, Resultado::Completada, "{:?}", inf.errores);
    assert!(inf.acciones.flujo >= 24);
    assert!(!o.exists());
    assert_eq!(antes, mapa(&d.join("o"), false));
}

// ---- simular y verificar ----

#[test]
fn simular_no_escribe_nada() {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
    arbol(&o);
    let mut op = opciones(&j);
    op.simular = true;
    let (motor, b) = motor_std();
    let (ev, r) = ejecutar(motor.iniciar(peticion(&o, &d, op)).expect("inicia"));
    let inf = r.expect("informe");
    sobre_correcto(&ev);
    assert!(!d.exists());
    assert!(!j.exists());
    assert_eq!(b.escrituras(), 0);
    let planes = ev
        .iter()
        .filter(|e| {
            matches!(
                e.cuerpo,
                CuerpoEvento::Plan {
                    accion: Accion::Flujo,
                    ..
                }
            )
        })
        .count();
    assert!(planes >= 24);
    assert!(inf.ficheros >= 24);
}

#[test]
fn verificar_contra_carpeta_y_manifiesto() {
    let t = tempfile::tempdir().expect("tmp");
    let (a, b) = (t.path().join("a"), t.path().join("b"));
    escribir(&a.join("uno.txt"), b"uno");
    escribir(&a.join("sub/dos.txt"), b"dos");
    escribir(&b.join("uno.txt"), b"uno");
    escribir(&b.join("sub/dos.txt"), b"DOS");
    let (motor, _) = motor_std();
    let pv = |r: Referencia| PeticionVerificacion {
        referencia: r,
        objetivo: b.clone(),
        algoritmo: copyza_core::Algoritmo::Blake3,
        hilos: 2,
    };
    let (ev, r) = ejecutar(
        motor
            .verificar(pv(Referencia::Ruta(a.clone())))
            .expect("inicia"),
    );
    sobre_correcto(&ev);
    let inf = r.expect("informe");
    assert_eq!(inf.resultado, Resultado::CompletadaConErrores);
    assert_eq!(inf.errores.len(), 1);
    assert_eq!(inf.errores[0].tipo, TipoError::VerificacionFallida);
    assert_eq!(inf.ficheros, 1);

    let h = |d: &[u8]| copyza_hash::hash_bytes(copyza_core::Algoritmo::Blake3, d).a_hex();
    let m = t.path().join("m.b3");
    fs::write(
        &m,
        format!(
            "{}  uno.txt\n{}  sub/dos.txt\n{}  falta.txt\n",
            h(b"uno"),
            h(b"DOS"),
            h(b"x")
        ),
    )
    .expect("manifiesto");
    let (_, r) = ejecutar(
        motor
            .verificar(pv(Referencia::Manifiesto(m)))
            .expect("inicia"),
    );
    let inf = r.expect("informe");
    assert_eq!(inf.ficheros, 2);
    assert_eq!(inf.errores.len(), 1);
    assert_eq!(inf.errores[0].tipo, TipoError::NoExiste);
}

#[test]
fn una_ruta_de_destino_con_varios_origenes_no_vale() {
    let t = tempfile::tempdir().expect("tmp");
    escribir(&t.path().join("a"), b"a");
    escribir(&t.path().join("b"), b"b");
    let (motor, _) = motor_std();
    let r = motor.iniciar(Peticion {
        operacion: Operacion::Copiar,
        origenes: vec![t.path().join("a"), t.path().join("b")],
        destino: Destino::Ruta(t.path().join("c")),
        opciones: opciones(t.path()),
    });
    assert!(matches!(r, Err(ErrorMotor::PeticionInvalida(_))));
}

#[test]
fn copiar_un_fichero_como_otra_ruta_sin_verificar() {
    let t = tempfile::tempdir().expect("tmp");
    escribir(&t.path().join("a"), b"contenido");
    let (motor, _) = motor_std();
    let mut op = opciones(&t.path().join("j"));
    op.verificacion = Verificacion::Ninguna;
    let (_, r) = ejecutar(
        motor
            .iniciar(Peticion {
                operacion: Operacion::Copiar,
                origenes: vec![t.path().join("a")],
                destino: Destino::Ruta(t.path().join("x/y/b")),
                opciones: op,
            })
            .expect("inicia"),
    );
    let inf = r.expect("informe");
    assert_eq!(inf.resultado, Resultado::Completada);
    assert_eq!(inf.bytes_verificados, 0);
    assert_eq!(
        fs::read(t.path().join("x/y/b")).expect("leer"),
        b"contenido"
    );
}

#[test]
fn fallo_al_listar_no_detiene_el_resto() {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
    escribir(&o.join("bien/a"), b"a");
    escribir(&o.join("mal/b"), b"b");
    let sistema = SistemaConFallos::nuevo(Arc::new(SistemaStd::nuevo())).con(
        Regla::nueva(
            OpFallo::Listar,
            Efecto::Error(io::ErrorKind::PermissionDenied),
        )
        .en_ruta("mal"),
    );
    let motor = Motor::con(Arc::new(BackendStd::nuevo()), Arc::new(sistema));
    let (_, r) = ejecutar(
        motor
            .iniciar(peticion(&o, &d, opciones(&j)))
            .expect("inicia"),
    );
    let inf = r.expect("informe");
    assert_eq!(inf.errores.len(), 1);
    assert_eq!(fs::read(d.join("o/bien/a")).expect("leer"), b"a");
}

// ---- con el backend y el sistema nativos (paquete B) ----

#[test]
fn nativo_copia_y_mueve_un_arbol() {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
    arbol(&o);
    let antes = mapa(&o, true);
    let (ev, r) = ejecutar(
        Motor::nuevo()
            .iniciar(peticion(&o, &d, opciones(&j)))
            .expect("inicia"),
    );
    sobre_correcto(&ev);
    let inf = r.expect("informe");
    assert_eq!(inf.resultado, Resultado::Completada, "{:?}", inf.errores);
    assert_eq!(antes, mapa(&d.join("o"), true));
    assert!(temporales(&d).is_empty());

    let m = t.path().join("m");
    let mut p = peticion(&d.join("o"), &m, opciones(&j));
    p.operacion = Operacion::Mover;
    let (_, r) = ejecutar(Motor::nuevo().iniciar(p).expect("inicia"));
    let inf = r.expect("informe");
    assert_eq!(inf.resultado, Resultado::Completada, "{:?}", inf.errores);
    assert!(!d.join("o").exists());
    assert_eq!(mapa(&o, false), mapa(&m.join("o"), false));
    assert!(diarios(&j).is_empty());
}

// ---- huellas de lo que acaba en el destino (§6.1, §7) ----

fn blake3(datos: &[u8]) -> copyza_core::Huella {
    copyza_hash::hash_bytes(copyza_core::Algoritmo::Blake3, datos)
}

/// Huellas de los `fichero_terminado`, por nombre del destino.
fn huellas_terminados(
    ev: &[copyza_core::Evento],
) -> std::collections::BTreeMap<String, (Accion, Option<copyza_core::Huella>)> {
    ev.iter()
        .filter_map(|e| match &e.cuerpo {
            CuerpoEvento::FicheroTerminado {
                destino,
                accion,
                huella,
                ..
            } => Some((
                destino
                    .ruta()
                    .file_name()
                    .expect("nombre")
                    .to_string_lossy()
                    .into_owned(),
                (*accion, *huella),
            )),
            _ => None,
        })
        .collect()
}

#[test]
fn identicos_saltados_llevan_su_huella() {
    let (_t, ev, _, _) = conflicto(Resolucion::Saltar);
    let huellas: Vec<_> = ev
        .iter()
        .filter_map(|e| match &e.cuerpo {
            CuerpoEvento::ConflictoResuelto {
                identicos: true,
                huella,
                nombre_final,
                ..
            } => Some((*huella, nombre_final.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(huellas, vec![(Some(blake3(b"igual")), None)]);
    // Los no idénticos no llevan huella.
    assert!(!hay(&ev, |c| matches!(
        c,
        CuerpoEvento::ConflictoResuelto {
            identicos: false,
            huella: Some(_),
            ..
        }
    )));
}

#[test]
fn conservar_ambos_con_alternativo_identico_lo_nombra_con_su_huella() {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
    escribir(&o.join("foto.jpg"), b"nueva");
    escribir(&d.join("o/foto.jpg"), b"la de antes");
    // Resto de un corte: el alternativo ya existe e idéntico al origen.
    escribir(&d.join("o/foto (1).jpg"), b"nueva");
    let (motor, b) = motor_std();
    let mut op = opciones(&j);
    op.conflictos.si_difieren = Resolucion::ConservarAmbos;
    let (ev, r) = ejecutar(motor.iniciar(peticion(&o, &d, op)).expect("inicia"));
    let inf = r.expect("informe");
    assert_eq!(inf.resultado, Resultado::Completada, "{:?}", inf.errores);
    assert_eq!(b.escrituras(), 0);
    assert!(!d.join("o/foto (2).jpg").exists());
    assert!(hay(&ev, |c| matches!(
        c,
        CuerpoEvento::ConflictoResuelto {
            resolucion: Resolucion::ConservarAmbos,
            identicos: true,
            huella: Some(h),
            nombre_final: Some(n),
            ..
        } if *h == blake3(b"nueva") && n.ruta() == d.join("o/foto (1).jpg")
    )));
}

#[test]
fn renombrados_sin_huella_salvo_que_se_pida() {
    for calcular in [false, true] {
        let t = tempfile::tempdir().expect("tmp");
        let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
        escribir(&o.join("a.txt"), b"contenido de a");
        let (motor, b) = motor_std();
        let mut op = opciones(&j);
        op.eventos_por_fichero = true;
        op.calcular_huellas = calcular;
        let mut p = peticion(&o, &d, op);
        p.operacion = Operacion::Mover;
        let (ev, r) = ejecutar(motor.iniciar(p).expect("inicia"));
        let inf = r.expect("informe");
        assert_eq!(inf.resultado, Resultado::Completada, "{:?}", inf.errores);
        let esperada = calcular.then(|| blake3(b"contenido de a"));
        assert_eq!(
            huellas_terminados(&ev).get("a.txt"),
            Some(&(Accion::Renombrar, esperada))
        );
        // Sin pedirla, un renombrado no lee ningún dato.
        assert_eq!(b.bytes_leidos_bajo(t.path()) > 0, calcular);
    }
}

#[test]
fn clonados_con_huella_solo_si_la_verificacion_o_la_opcion_la_exigen() {
    for (verificacion, calcular, con_huella) in [
        (Verificacion::Normal, false, false),
        (Verificacion::Normal, true, true),
        (Verificacion::Completa, false, true),
    ] {
        let t = tempfile::tempdir().expect("tmp");
        let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
        escribir(&o.join("a.txt"), b"clonado");
        let motor = Motor::con(
            Arc::new(BackendClonador {
                interior: Arc::new(BackendStd::nuevo()),
            }),
            Arc::new(SistemaStd::nuevo()),
        );
        let mut op = opciones(&j);
        op.eventos_por_fichero = true;
        op.verificacion = verificacion;
        op.calcular_huellas = calcular;
        let (ev, r) = ejecutar(motor.iniciar(peticion(&o, &d, op)).expect("inicia"));
        let inf = r.expect("informe");
        assert_eq!(inf.resultado, Resultado::Completada, "{:?}", inf.errores);
        assert_eq!(inf.acciones.clonados, 1);
        assert_eq!(
            huellas_terminados(&ev).get("a.txt"),
            Some(&(Accion::Clonar, con_huella.then(|| blake3(b"clonado")))),
            "{verificacion:?}, calcular_huellas = {calcular}"
        );
    }
}
