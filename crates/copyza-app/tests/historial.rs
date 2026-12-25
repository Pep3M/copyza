// SPDX-License-Identifier: GPL-3.0-or-later

//! Pestaña Registro sin pantalla (fase3 §7.I y fase3-rediseno §1, paquete
//! R5): lista agrupada por días, búsqueda, filtros, detalle con el registro
//! completo, las pestañas Errores / Decisiones / Eventos, exportar con el
//! diálogo del escritorio falso, borrar, y Repetir, Reintentar y Seguir
//! donde se quedó. Los trabajos van «en línea» porque el backend de pruebas
//! no tiene bucle de eventos.

mod comun;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use copyza_app::escritorio::{Dialogo, EscritorioFalso, Llamada};
use copyza_app::historial::{
    Acciones, Trabajos, abrir, con_escritorio, conectar, conectar_ventana,
};
use copyza_app::{HistorialUi, VentanaHistorial};
use copyza_core::registro::{
    DecisionesConflicto, MuestraVelocidad, PicoVelocidad, PuntoLinea, QuienDecide,
    RepartoLimitante, Suceso, TipoDecision, TramoLimitante,
};
use copyza_core::{
    Destino, Diario, Entorno, EntradaHistorial, ErrorCopia, EstadoTarea, Etapa, Historial, IdTarea,
    Informe, InformeExportado, Limitante, Opciones, Operacion, Peticion, RegistroCopia, Resultado,
    ResumenAcciones, TipoError,
};
use copyza_vista::Idioma;
use copyza_vista::fecha::Zona;
use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use slint::{ComponentHandle, Model};

/// Una hora por delante de UTC, sea cual sea la zona de la máquina.
const ZONA: Zona = Zona::Reglas(|_| 3600);

fn peticion(origen: &str, destino: &str) -> Peticion {
    Peticion {
        operacion: Operacion::Copiar,
        origenes: vec![PathBuf::from(origen)],
        destino: Destino::Carpeta(PathBuf::from(destino)),
        opciones: Opciones::default(),
    }
}

fn entrada_con(
    n: u64,
    origen: &str,
    destino: &str,
    resultado: Resultado,
    errores: Vec<ErrorCopia>,
) -> EntradaHistorial {
    let i = Informe {
        id_tarea: format!("{n:016x}"),
        resultado,
        estado: EstadoTarea::Terminada,
        inicio_ms: 1_766_322_300_000 + i64::try_from(n).unwrap_or(0) * 60_000,
        duracion_ms: 80_000,
        ficheros: 1_234,
        bytes: 3_400_000_000,
        bytes_verificados: 3_400_000_000,
        velocidad_media: 42_500_000,
        acciones: ResumenAcciones::default(),
        avisos: 0,
        errores,
    };
    EntradaHistorial::nueva(&peticion(origen, destino), &i, Entorno::default())
}

fn entrada(n: u64, origen: &str, destino: &str, resultado: Resultado) -> EntradaHistorial {
    entrada_con(n, origen, destino, resultado, Vec::new())
}

fn error(ruta: &str) -> ErrorCopia {
    ErrorCopia::nuevo(
        Etapa::Copia,
        TipoError::SinPermiso,
        PathBuf::from(ruta),
        None,
        "EACCES",
        1,
    )
}

fn punto(t_ms: u64, suceso: Suceso) -> PuntoLinea {
    PuntoLinea {
        t_ms,
        hasta_ms: None,
        veces: 1,
        ruta: None,
        suceso,
    }
}

/// Un registro completo: pausa de 10 s, dos grupos de decisiones y la franja.
fn registro() -> RegistroCopia {
    RegistroCopia {
        decisiones: vec![
            DecisionesConflicto {
                tipo: TipoDecision::SaltarIdenticos,
                quien: QuienDecide::Automatico,
                cuantos: 214,
                primera_ms: 1_000,
                ultima_ms: 2_000,
            },
            DecisionesConflicto {
                tipo: TipoDecision::Reemplazar,
                quien: QuienDecide::Usuario,
                cuantos: 12,
                primera_ms: 30_000,
                ultima_ms: 31_000,
            },
        ],
        linea: vec![
            punto(0, Suceso::Inicio { reanudada: false }),
            punto(
                20_000,
                Suceso::Estado {
                    estado: EstadoTarea::Pausada,
                },
            ),
            punto(
                30_000,
                Suceso::Estado {
                    estado: EstadoTarea::EnCurso,
                },
            ),
            punto(
                80_000,
                Suceso::Fin {
                    resultado: Resultado::CompletadaConErrores,
                },
            ),
        ],
        linea_omitidos: 0,
        velocidad: (0..80u64)
            .map(|k| MuestraVelocidad {
                t_ms: k * 1000,
                bytes_s: if (20..30).contains(&k) { 0 } else { 48_000_000 },
            })
            .collect(),
        paso_ms: 1000,
        tramos: vec![TramoLimitante {
            limita: Some(Limitante::DiscoDestino),
            desde_ms: 0,
            hasta_ms: 80_000,
        }],
        tramos_recortados: false,
        reparto: vec![RepartoLimitante {
            limita: Limitante::DiscoDestino,
            ms: 70_000,
            porcentaje: 100.0,
        }],
        pico: Some(PicoVelocidad {
            bytes_s: 52_000_000,
            t_ms: 50_000,
        }),
        ajustes: Default::default(),
    }
}

fn ventana() -> VentanaHistorial {
    comun::iniciar();
    match VentanaHistorial::new() {
        Ok(v) => v,
        Err(e) => panic!("no se pudo crear la ventana del registro: {e}"),
    }
}

fn mostrar(v: &VentanaHistorial) {
    if let Err(e) = v.show() {
        panic!("no se pudo mostrar la ventana: {e}");
    }
}

fn buscar_todos(v: &VentanaHistorial, nombre: &str, rol: AccessibleRole) -> Vec<ElementHandle> {
    let mut vistos = Vec::new();
    let mut unicos = Vec::new();
    for e in ElementQuery::from_root(v)
        .match_descendants()
        .match_accessible_label(nombre)
        .match_accessible_role(rol)
        .find_all()
    {
        let p = e.absolute_position();
        let clave = (p.x.to_bits(), p.y.to_bits());
        if !vistos.contains(&clave) {
            vistos.push(clave);
            unicos.push(e);
        }
    }
    unicos
}

#[track_caller]
fn uno(v: &VentanaHistorial, nombre: &str, rol: AccessibleRole) -> ElementHandle {
    let mut todos = buscar_todos(v, nombre, rol);
    assert!(
        todos.len() == 1,
        "se esperaba un «{nombre}» con rol {rol:?} y hay {}",
        todos.len()
    );
    match todos.pop() {
        Some(e) => e,
        None => panic!("«{nombre}» desapareció"),
    }
}

fn existe(v: &VentanaHistorial, nombre: &str) -> bool {
    ElementHandle::find_by_accessible_label(v, nombre)
        .next()
        .is_some()
}

fn preparar(dir: &Path, entradas: &[EntradaHistorial]) -> Historial {
    let h = Historial::en(dir.join("historial"));
    if !entradas.is_empty() {
        h.anotar_varias(entradas).expect("anotar");
    }
    h
}

/// Acciones que apuntan lo que se lanzaría.
#[derive(Default, Clone)]
struct Lanzado {
    iniciadas: Rc<RefCell<Vec<Peticion>>>,
    reanudadas: Rc<RefCell<Vec<PathBuf>>>,
}

impl Lanzado {
    fn acciones(&self, carpeta_diarios: Option<PathBuf>) -> Acciones {
        let (i, r) = (self.iniciadas.clone(), self.reanudadas.clone());
        Acciones {
            iniciar: Rc::new(move |p| i.borrow_mut().push(p)),
            reanudar: Rc::new(move |d| r.borrow_mut().push(d)),
            carpeta_diarios,
        }
    }
}

/// Sin nada que lanzar, con los diarios en la carpeta del test: con
/// `carpeta_diarios: None`, abrir una copia cancelada busca su diario en la
/// carpeta de diarios del usuario (y redb reescribe la cabecera de cada uno
/// al abrirlo).
fn acciones_en(t: &Path) -> Acciones {
    Acciones {
        carpeta_diarios: Some(t.join("diarios")),
        ..Acciones::ninguna()
    }
}

fn conectar_en(v: &VentanaHistorial, h: Historial, escritorio: Arc<EscritorioFalso>, a: Acciones) {
    conectar(
        v,
        h,
        con_escritorio(escritorio),
        a,
        Idioma::Es,
        ZONA,
        Trabajos::EnLinea,
    );
}

/// Todo lo interactivo tiene nombre, y no hay dos con el mismo nombre y rol
/// en sitios distintos.
fn nombres_sin_repetir(v: &VentanaHistorial) {
    for rol in [
        AccessibleRole::Button,
        AccessibleRole::TextInput,
        AccessibleRole::Tab,
        AccessibleRole::ListItem,
        AccessibleRole::Image,
    ] {
        let mut vistos: Vec<String> = Vec::new();
        for e in ElementQuery::from_root(v)
            .match_descendants()
            .match_accessible_role(rol)
            .find_all()
        {
            let nombre = e.accessible_label().unwrap_or_default().to_string();
            assert!(!nombre.is_empty(), "un {rol:?} sin nombre accesible");
            let n = buscar_todos(v, &nombre, rol).len();
            assert!(
                n == 1 || vistos.contains(&nombre),
                "«{nombre}» ({rol:?}) sale {n} veces"
            );
            vistos.push(nombre);
        }
    }
}

#[test]
fn sin_copias_lo_dice() {
    let t = tempfile::tempdir().expect("tmp");
    let h = preparar(t.path(), &[]);
    let v = ventana();
    conectar_en(
        &v,
        h,
        Arc::new(EscritorioFalso::nuevo()),
        acciones_en(t.path()),
    );
    abrir(&v);
    mostrar(&v);
    assert!(existe(&v, "Aún no hay copias en el registro."));
    let g = v.global::<HistorialUi<'_>>();
    assert_eq!(g.get_cuenta(), "0 copias");
    assert_eq!(g.get_elegida(), "");
}

#[test]
fn lista_busca_filtra_abre_exporta_y_borra() {
    let t = tempfile::tempdir().expect("tmp");
    let entradas = [
        entrada(1, "/home/ana/Fotos", "/media/usb", Resultado::Completada),
        entrada_con(
            2,
            "/home/ana/Música",
            "/mnt/nas",
            Resultado::CompletadaConErrores,
            vec![error("/home/ana/Música/a.flac")],
        ),
        entrada(
            3,
            "/home/ana/Documentos",
            "/media/usb",
            Resultado::Cancelada,
        ),
    ];
    let h = preparar(t.path(), &entradas);
    let informes = t.path().join("informes");
    let escritorio =
        Arc::new(EscritorioFalso::nuevo().con_respuesta_dialogo(Some(vec![informes.clone()])));
    let v = ventana();
    conectar_en(&v, h.clone(), escritorio.clone(), acciones_en(t.path()));
    abrir(&v);
    mostrar(&v);
    let g = v.global::<HistorialUi<'_>>();

    // La lista, de la más reciente a la más antigua, con la cabecera del día
    // solo en la primera (las tres son del mismo día).
    assert_eq!(g.get_cuenta(), "3 copias");
    let filas: Vec<(String, String, bool, String)> = g
        .get_filas()
        .iter()
        .map(|f| {
            (
                f.titulo.to_string(),
                f.resultado.to_string(),
                f.cabecera,
                f.fecha.to_string(),
            )
        })
        .collect();
    assert_eq!(filas[0].0, "Copiar Documentos → usb");
    assert_eq!(filas[1].1, "Terminada con 1 error");
    assert_eq!(filas[2].3, "14:06");
    assert_eq!(
        filas.iter().map(|f| f.2).collect::<Vec<_>>(),
        [true, false, false]
    );
    // Al cargar queda elegida la primera.
    assert_eq!(g.get_elegida(), entradas[2].clave.as_str());
    assert_eq!(g.get_detalle_resultado(), "Cancelada");
    // Sin diario, «Seguir donde se quedó» sale desactivado y dice por qué.
    assert_eq!(g.get_seguir(), 2);
    assert!(!g.get_seguir_motivo().is_empty());

    // Buscar escribiendo en el campo (acción de fijar valor accesible).
    let campo = uno(&v, "Buscar en el registro", AccessibleRole::TextInput);
    campo.set_accessible_value("usb");
    assert_eq!(g.get_cuenta(), "2 de 3 copias");
    campo.set_accessible_value("FOTOS");
    assert_eq!(g.get_cuenta(), "1 de 3 copias");
    campo.set_accessible_value("");

    // Los filtros.
    comun::avanzar(50);
    uno(&v, "Con errores", AccessibleRole::Button).invoke_accessible_default_action();
    assert_eq!(g.get_filtro(), 1);
    assert_eq!(g.get_cuenta(), "1 de 3 copias");
    uno(&v, "Canceladas", AccessibleRole::Button).invoke_accessible_default_action();
    assert_eq!(g.get_cuenta(), "1 de 3 copias");
    assert_eq!(g.get_filas().row_data(0).map(|f| f.estado), Some(2));
    uno(&v, "Todas", AccessibleRole::Button).invoke_accessible_default_action();
    assert_eq!(g.get_cuenta(), "3 copias");
    comun::avanzar(50);

    // Abrir la fila con la acción por defecto del lector de pantalla.
    let fila_fotos = copyza_vista::historial::fila(&entradas[0], Idioma::Es, ZONA);
    uno(&v, &fila_fotos.accesible, AccessibleRole::ListItem).invoke_accessible_default_action();
    assert_eq!(g.get_elegida(), entradas[0].clave.as_str());
    assert_eq!(g.get_detalle_titulo(), "Copiar Fotos → usb");
    assert_eq!(g.get_detalle_ruta(), "/home/ana/Fotos → /media/usb");
    assert_eq!(g.get_detalle_resultado(), "Terminada");
    assert_eq!(g.get_seguir(), 0);
    assert_eq!(g.get_cifras().row_count(), 5);
    // Entrada sin registro completo: ni gráfica ni eventos, y lo dice.
    assert!(!g.get_con_registro() && !g.get_hay_grafica());
    comun::avanzar(50);
    assert!(existe(&v, "Resultado: Terminada"));
    assert!(existe(
        &v,
        "Esta copia se hizo con una versión anterior de Copyza, que no guardaba la gráfica, las decisiones ni los eventos."
    ));

    // Exportar: el escritorio falso responde con la carpeta.
    uno(&v, "Exportar informe", AccessibleRole::Button).invoke_accessible_default_action();
    assert_eq!(
        escritorio.llamadas(),
        vec![Llamada::Elegir(Dialogo::Destino)]
    );
    let json = informes.join(format!("copyza-informe-{}.json", entradas[0].clave));
    let leido: InformeExportado =
        serde_json::from_slice(&std::fs::read(&json).expect("json exportado")).expect("serde");
    assert_eq!(leido.informe, entradas[0].informe);
    assert!(json.with_extension("txt").is_file());
    assert!(
        g.get_aviso().starts_with("Informe guardado en"),
        "{}",
        g.get_aviso()
    );
    assert!(!g.get_aviso_error());

    // Todo lo interactivo tiene nombre y no se repite.
    comun::avanzar(50);
    nombres_sin_repetir(&v);

    // Borrar: queda elegida otra.
    uno(&v, "Borrar del registro", AccessibleRole::Button).invoke_accessible_default_action();
    assert_eq!(g.get_cuenta(), "2 copias");
    assert_eq!(h.cargar().expect("cargar").len(), 2);
    assert_eq!(g.get_elegida(), entradas[2].clave.as_str());
    assert_eq!(g.get_aviso(), "Copia borrada del registro.");
}

#[test]
fn detalle_con_registro_completo() {
    let t = tempfile::tempdir().expect("tmp");
    let mut e = entrada_con(
        1,
        "/home/ana/Fotos",
        "/media/usb",
        Resultado::CompletadaConErrores,
        vec![
            error("/home/ana/Fotos/a.png"),
            error("/home/ana/Fotos/b.png"),
        ],
    );
    e.registro = Some(registro());
    let h = preparar(t.path(), std::slice::from_ref(&e));
    let v = ventana();
    conectar_en(
        &v,
        h,
        Arc::new(EscritorioFalso::nuevo()),
        acciones_en(t.path()),
    );
    abrir(&v);
    mostrar(&v);
    let g = v.global::<HistorialUi<'_>>();
    assert_eq!(g.get_elegida(), e.clave.as_str());
    // La lista no trae el registro: se leyó al elegir.
    assert!(g.get_con_registro() && g.get_hay_grafica() && !g.get_detalle_cargando());
    let cifras: Vec<(String, String)> = g
        .get_cifras()
        .iter()
        .map(|c| (c.nombre.to_string(), c.valor.to_string()))
        .collect();
    assert_eq!(cifras[3], ("Pico".to_owned(), "52,0\u{a0}MB/s".to_owned()));
    assert_eq!(g.get_marcas().row_count(), 1);
    assert_eq!(
        g.get_marcas().row_data(0).map(|m| m.texto.to_string()),
        Some("En pausa 10\u{a0}s".to_owned())
    );
    assert_eq!(g.get_tiempo().row_count(), 5);
    assert_eq!(g.get_tramos().row_count(), 1);
    assert_eq!(
        g.get_reparto()
            .row_data(0)
            .map(|r| r.porcentaje.to_string()),
        Some("100\u{a0}%".to_owned())
    );
    assert_eq!(g.get_reintentar_texto(), "Reintentar los 2 errores");
    comun::avanzar(50);
    assert!(existe(&v, "Gráfica de la velocidad de toda la copia"));

    // Pestaña Errores (la de entrada): cada error con su «Reintentar».
    assert!(existe(&v, "a.png (/home/ana/Fotos): Sin permiso al copiar"));
    uno(
        &v,
        "Reintentar /home/ana/Fotos/b.png",
        AccessibleRole::Button,
    );
    // Decisiones.
    uno(&v, "Decisiones (2)", AccessibleRole::Tab).invoke_accessible_default_action();
    assert_eq!(g.get_pestana(), 1);
    comun::avanzar(50);
    assert!(existe(
        &v,
        "12 ficheros ya estaban en el destino: Reemplazados. Tú, a las 14:06"
    ));
    // Eventos.
    uno(&v, "Eventos", AccessibleRole::Tab).invoke_accessible_default_action();
    assert_eq!(g.get_pestana(), 2);
    comun::avanzar(50);
    assert!(existe(&v, "14:06:00 Empieza la copia."));
    assert!(existe(&v, "14:07:20 Termina con errores."));
    nombres_sin_repetir(&v);
}

#[test]
fn repetir_reintentar_y_seguir_lanzan_tareas() {
    let t = tempfile::tempdir().expect("tmp");
    let diarios = t.path().join("diarios");
    std::fs::create_dir_all(&diarios).expect("diarios");
    let cancelada = entrada_con(
        7,
        "/home/ana/Fotos",
        "/media/usb",
        Resultado::Cancelada,
        vec![error("/home/ana/Fotos/a.png")],
    );
    // El diario de la copia cancelada, que sigue en su carpeta.
    let ruta_diario = diarios.join("tarea-7.redb");
    drop(
        Diario::crear(
            &ruta_diario,
            IdTarea(7),
            &peticion("/home/ana/Fotos", "/media/usb"),
        )
        .expect("diario"),
    );
    let h = preparar(t.path(), std::slice::from_ref(&cancelada));
    let lanzado = Lanzado::default();
    let v = ventana();
    conectar_en(
        &v,
        h,
        Arc::new(EscritorioFalso::nuevo()),
        lanzado.acciones(Some(diarios.clone())),
    );
    let veces = Rc::new(RefCell::new(0));
    let w = veces.clone();
    v.on_lanzada(move || *w.borrow_mut() += 1);
    abrir(&v);
    mostrar(&v);
    let g = v.global::<HistorialUi<'_>>();
    assert_eq!(g.get_seguir(), 1);
    comun::avanzar(50);

    uno(&v, "Repetir la copia", AccessibleRole::Button).invoke_accessible_default_action();
    {
        let i = lanzado.iniciadas.borrow();
        assert_eq!(i.len(), 1);
        assert_eq!(i[0].origenes, [PathBuf::from("/home/ana/Fotos")]);
        assert_eq!(i[0].destino, Destino::Carpeta(PathBuf::from("/media/usb")));
        // Con la carpeta de diarios de la aplicación, nunca la de por defecto.
        assert_eq!(
            i[0].opciones.carpeta_diarios.as_deref(),
            Some(diarios.as_path())
        );
    }
    uno(&v, "Reintentar el error", AccessibleRole::Button).invoke_accessible_default_action();
    {
        let i = lanzado.iniciadas.borrow();
        assert_eq!(i.len(), 2);
        assert_eq!(i[1].origenes, [PathBuf::from("/home/ana/Fotos/a.png")]);
        assert_eq!(
            i[1].destino,
            Destino::Carpeta(PathBuf::from("/media/usb/Fotos"))
        );
    }
    uno(
        &v,
        "Reintentar /home/ana/Fotos/a.png",
        AccessibleRole::Button,
    )
    .invoke_accessible_default_action();
    assert_eq!(lanzado.iniciadas.borrow().len(), 3);
    uno(&v, "Seguir donde se quedó", AccessibleRole::Button).invoke_accessible_default_action();
    assert_eq!(*lanzado.reanudadas.borrow(), [ruta_diario]);
    // Una vez: el diario ya es de la tarea reanudada.
    assert_eq!(g.get_seguir(), 2);
    // Cada orden lleva a la pestaña Copias.
    assert_eq!(*veces.borrow(), 4);
}

/// Lo que anota una copia se ve al volver a abrir la pestaña (recargar).
#[test]
fn recargar_ve_las_copias_nuevas() {
    let t = tempfile::tempdir().expect("tmp");
    let h = preparar(
        t.path(),
        &[entrada(1, "/a/Fotos", "/b", Resultado::Completada)],
    );
    let v = ventana();
    conectar_en(
        &v,
        h.clone(),
        Arc::new(EscritorioFalso::nuevo()),
        acciones_en(t.path()),
    );
    abrir(&v);
    let g = v.global::<HistorialUi<'_>>();
    assert_eq!(g.get_cuenta(), "1 copia");
    h.anotar(&entrada(2, "/a/Vídeos", "/b", Resultado::Fallida))
        .expect("anotar");
    abrir(&v);
    assert_eq!(g.get_cuenta(), "2 copias");
    assert_eq!(g.get_filas().row_data(0).map(|f| f.estado), Some(3));
}

/// 5 000 copias: la lista se carga, busca y filtra sin crear 5 000 filas
/// (es un `ListView`) y el registro solo se lee al elegir.
#[test]
fn cinco_mil_copias() {
    let t = tempfile::tempdir().expect("tmp");
    let entradas: Vec<EntradaHistorial> = (0..5_000u64)
        .map(|n| {
            entrada(
                n,
                &format!("/home/ana/carpeta{n}"),
                "/media/usb",
                if n % 10 == 0 {
                    Resultado::Cancelada
                } else {
                    Resultado::Completada
                },
            )
        })
        .collect();
    let h = preparar(t.path(), &entradas);
    let v = ventana();
    conectar_en(
        &v,
        h,
        Arc::new(EscritorioFalso::nuevo()),
        acciones_en(t.path()),
    );
    abrir(&v);
    mostrar(&v);
    let g = v.global::<HistorialUi<'_>>();
    assert_eq!(g.get_filas().row_count(), 5_000);
    comun::avanzar(50);
    // Sin repetir: la consulta devuelve cada elemento varias veces.
    let mut posiciones: Vec<(u32, u32)> = ElementQuery::from_root(&v)
        .match_descendants()
        .match_accessible_role(AccessibleRole::ListItem)
        .find_all()
        .iter()
        .map(|e| {
            let p = e.absolute_position();
            (p.x.to_bits(), p.y.to_bits())
        })
        .collect();
    posiciones.sort_unstable();
    posiciones.dedup();
    let filas_creadas = posiciones.len();
    assert!(
        filas_creadas > 0 && filas_creadas < 40,
        "se crearon {filas_creadas} filas"
    );
    let inicio = std::time::Instant::now();
    uno(&v, "Canceladas", AccessibleRole::Button).invoke_accessible_default_action();
    uno(&v, "Buscar en el registro", AccessibleRole::TextInput).set_accessible_value("carpeta49");
    assert_eq!(g.get_cuenta(), "11 de 5\u{a0}000 copias");
    // Holgado: en debug y en una máquina de la CI.
    assert!(inicio.elapsed() < std::time::Duration::from_secs(2));
}

/// En la ventana principal: la pestaña Registro abre el panel ya cargado,
/// Esc vuelve a Copias y Repetir lleva a Copias.
#[test]
fn la_ventana_principal_abre_y_cierra_el_registro() {
    let t = tempfile::tempdir().expect("tmp");
    let e = entrada(1, "/home/ana/Fotos", "/media/usb", Resultado::Completada);
    let h = preparar(t.path(), std::slice::from_ref(&e));
    let lanzado = Lanzado::default();
    let v = comun::ventana();
    conectar_ventana(
        &v,
        h,
        con_escritorio(Arc::new(EscritorioFalso::nuevo())),
        lanzado.acciones(Some(t.path().join("diarios"))),
        Idioma::Es,
        ZONA,
        Trabajos::EnLinea,
    );
    comun::mostrar(&v);
    assert!(!comun::existe(&v, "Buscar en el registro"));
    comun::uno(&v, "Registro", AccessibleRole::Tab).invoke_accessible_default_action();
    comun::avanzar(50);
    assert!(v.get_historial_abierto());
    assert_eq!(v.get_pestana(), 1);
    assert_eq!(v.global::<HistorialUi<'_>>().get_cuenta(), "1 copia");
    let fila = copyza_vista::historial::fila(&e, Idioma::Es, ZONA);
    comun::uno(&v, &fila.accesible, AccessibleRole::ListItem);
    comun::uno(&v, "Repetir la copia", AccessibleRole::Button).invoke_accessible_default_action();
    comun::avanzar(50);
    assert_eq!(lanzado.iniciadas.borrow().len(), 1);
    assert_eq!(v.get_pestana(), 0);
    assert!(!comun::existe(&v, "Buscar en el registro"));
}
