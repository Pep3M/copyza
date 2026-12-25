// SPDX-License-Identifier: GPL-3.0-or-later

//! Ajustes, perfiles y destinos favoritos (fase3 §7.J) sin pantalla: el
//! panel de ajustes, el editor de perfiles, la elección de perfil en la
//! nueva copia (con una copia de verdad que lleva sus `Opciones`) y los
//! favoritos con un sondeo de discos inventado. Los trabajos lentos van en
//! línea (`Trabajos::EnLinea`) y `ajustes.json` vive en un temporal.

mod comun;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use copyza_app::ajustes::{self as j, Cual};
use copyza_app::app::{App, Config};
use copyza_app::escritorio::EscritorioFalso;
use copyza_app::historial::Trabajos;
use copyza_app::{AjustesUi, DestinosUi, NuevaUi, PerfilesUi, VentanaPrincipal, entrada};
use copyza_core::pruebas::{BackendStd, SistemaStd};
use copyza_core::{
    ClaseDisco, DiscoFisico, Historial, Motor, Opciones, PoliticaConflictos, Resolucion,
    RutaEvento, Verificacion,
};
use copyza_vista::destinos::{DiscoGuardado, Sondeo};
use copyza_vista::{Ajustes, AlTerminar, Favorito, Idioma, Perfil, decisiones::Recordadas};
use i_slint_backend_testing::AccessibleRole;
use slint::platform::WindowEvent;
use slint::{ComponentHandle, Global, Model};

/// Un sistema inventado: el USB de `/media/yo/USB` está conectado o no según
/// `conectado`; lo demás está en el NVMe y existe.
struct SondeoFalso {
    conectado: AtomicBool,
}

const USB: &str = "/media/yo/USB";

impl Sondeo for SondeoFalso {
    fn existe(&self, ruta: &Path) -> bool {
        !ruta.starts_with(USB) || self.conectado.load(Ordering::SeqCst)
    }
    fn discos(&self, ruta: &Path) -> Vec<DiscoFisico> {
        if ruta.starts_with(USB) && self.conectado.load(Ordering::SeqCst) {
            let mut d = DiscoFisico::nuevo("usb-Kingston_1", ClaseDisco::Usb);
            d.modelo = Some("Kingston DataTraveler".to_owned());
            vec![d]
        } else {
            vec![DiscoFisico::nuevo("nvme-1", ClaseDisco::Nvme)]
        }
    }
}

fn ruta_ajustes(t: &Path) -> PathBuf {
    t.join("config").join("ajustes.json")
}

fn config(t: &Path, ajustes: Ajustes, sondeo: Arc<SondeoFalso>) -> Config {
    let mut c = Config::con_ajustes(ajustes);
    c.motor = Arc::new(|| Motor::con(Arc::new(BackendStd::nuevo()), Arc::new(SistemaStd::nuevo())));
    c.carpeta_diarios = Some(t.join("diarios"));
    c.carpeta_eventos = Some(t.join("eventos"));
    c.idioma = Idioma::Es;
    c.limite_bytes_s = None;
    c.recordadas = Recordadas::nueva(Some(ruta_ajustes(t)));
    let falso =
        Arc::new(EscritorioFalso::nuevo().con_respuesta_dialogo(Some(vec![t.join("elegida")])));
    c.elegir = Some(entrada::con_escritorio(falso));
    c.sondeo = Some(sondeo);
    c.trabajos_ajustes = Trabajos::EnLinea;
    c
}

fn ventana(t: &Path, ajustes: Ajustes, sondeo: Arc<SondeoFalso>) -> (VentanaPrincipal, App) {
    let v = comun::ventana();
    let app = match App::conectar(&v, config(t, ajustes, sondeo)) {
        Ok(a) => a,
        Err(e) => panic!("no se pudo conectar la aplicación: {e}"),
    };
    comun::mostrar(&v);
    // Alta para que el panel de ajustes quepa entero (la búsqueda no ve lo
    // que el desplazamiento deja fuera).
    v.window().set_size(slint::LogicalSize::new(520.0, 2400.0));
    (v, app)
}

fn sondeo(conectado: bool) -> Arc<SondeoFalso> {
    Arc::new(SondeoFalso {
        conectado: AtomicBool::new(conectado),
    })
}

fn pulsar(v: &VentanaPrincipal, nombre: &str) {
    comun::uno(v, nombre, AccessibleRole::Button).invoke_accessible_default_action();
}

/// Pulsa una pestaña de la barra de arriba (Copias, Registro, Ajustes).
fn pestana(v: &VentanaPrincipal, nombre: &str) {
    comun::uno(v, nombre, AccessibleRole::Tab).invoke_accessible_default_action();
}

fn escribir(v: &VentanaPrincipal, campo: &str, texto: &str) {
    comun::uno(v, campo, AccessibleRole::TextInput).set_accessible_value(texto);
}

fn marcar(v: &VentanaPrincipal, casilla: &str, marcada: bool) {
    let c = comun::uno(v, casilla, AccessibleRole::Checkbox);
    if c.accessible_checked() != Some(marcada) {
        c.invoke_accessible_default_action();
    }
    assert_eq!(c.accessible_checked(), Some(marcada), "«{casilla}»");
}

// --- R7: secciones e interruptores de la pestaña Ajustes ---
/// Pulsa una sección de la columna de los ajustes.
fn seccion(v: &VentanaPrincipal, nombre: &str) {
    comun::uno(v, nombre, AccessibleRole::Tab).invoke_accessible_default_action();
}

fn interruptor(v: &VentanaPrincipal, nombre: &str, encendido: bool) {
    let c = comun::uno(v, nombre, AccessibleRole::Switch);
    if c.accessible_checked() != Some(encendido) {
        c.invoke_accessible_default_action();
    }
    assert_eq!(c.accessible_checked(), Some(encendido), "«{nombre}»");
}
// --- fin R7 ---

fn leer_guardados(t: &Path) -> Ajustes {
    let c = copyza_vista::ajustes::cargar(&ruta_ajustes(t));
    assert_eq!(c.problema, None);
    c.ajustes
}

fn ctrl(v: &VentanaPrincipal, tecla: char) {
    for t in ['\u{11}', tecla] {
        v.window()
            .dispatch_event(WindowEvent::KeyPressed { text: t.into() });
    }
    for t in [tecla, '\u{11}'] {
        v.window()
            .dispatch_event(WindowEvent::KeyReleased { text: t.into() });
    }
}

#[test]
fn ctrl_coma_abre_los_ajustes_y_esc_los_cierra() {
    let t = tempfile::tempdir().expect("tmp");
    let (v, app) = ventana(t.path(), Ajustes::default(), sondeo(true));
    assert!(!AjustesUi::get(&v).get_abierto());
    ctrl(&v, ',');
    assert!(AjustesUi::get(&v).get_abierto());
    comun::uno(&v, "Ajustes", AccessibleRole::Groupbox);
    v.window().dispatch_event(WindowEvent::KeyPressed {
        text: '\u{1b}'.into(),
    });
    v.window().dispatch_event(WindowEvent::KeyReleased {
        text: '\u{1b}'.into(),
    });
    assert!(!AjustesUi::get(&v).get_abierto());
    // También con la pestaña.
    pestana(&v, "Ajustes");
    assert!(AjustesUi::get(&v).get_abierto());
    pulsar(&v, "Cerrar los ajustes");
    assert!(!AjustesUi::get(&v).get_abierto());
    app.cerrar();
}

#[test]
fn los_ajustes_generales_se_aplican_y_se_guardan() {
    let t = tempfile::tempdir().expect("tmp");
    let (v, app) = ventana(t.path(), Ajustes::default(), sondeo(true));
    pestana(&v, "Ajustes");
    pulsar(&v, "Tema: oscuro");
    assert_eq!(
        copyza_app::Tema::get(&v).get_esquema(),
        copyza_app::Esquema::Oscuro
    );
    interruptor(&v, "Reducir el movimiento", true);
    assert!(copyza_app::Tema::get(&v).get_reducir_movimiento());
    pulsar(&v, "Se abre: con gráfica y cola");
    seccion(&v, "Copia");
    pulsar(&v, "Conflictos: conservar ambos");
    pulsar(&v, "Al terminar cada copia: nada");
    let g = leer_guardados(t.path());
    assert_eq!(g.tema, copyza_vista::Tema::Oscuro);
    assert!(g.reducir_movimiento);
    assert_eq!(g.apertura, copyza_vista::Apertura::ConGraficaYCola);
    assert_eq!(g.conflictos, Resolucion::ConservarAmbos);
    assert_eq!(g.al_terminar, AlTerminar::Nada);
    app.cerrar();
}

/// Crea un perfil con el editor del panel de ajustes.
fn crear_perfil(v: &VentanaPrincipal, nombre: &str, destino: &Path) {
    pulsar(v, "Nuevo perfil");
    escribir(v, "Nombre del perfil", nombre);
    escribir(v, "Destino del perfil", &destino.display().to_string());
    pulsar(v, "Verificación: completa");
    marcar(v, "Saltar los ficheros idénticos", true);
    pulsar(v, "Si difieren: reemplazar");
    marcar(v, "Discreto: sin molestar a otros programas", true);
    escribir(v, "Límite de velocidad en MB/s", "500");
    marcar(v, "Generar manifiesto con las huellas", true);
    pulsar(v, "Al terminar: expulsar el disco");
    marcar(v, "Perfil por defecto de las copias nuevas", true);
    pulsar(v, "Guardar el perfil");
    assert_eq!(PerfilesUi::get(v).get_aviso(), "", "el perfil no se guardó");
}

fn sembrar(carpeta: &Path) {
    std::fs::create_dir_all(carpeta).expect("crear");
    for i in 0..3 {
        std::fs::write(carpeta.join(format!("f{i}.txt")), vec![b'a' + i; 1000]).expect("escribir");
    }
}

/// Espera a que el historial tenga `n` entradas (la copia terminó).
fn esperar_historial(t: &Path, n: usize) -> Vec<copyza_core::EntradaHistorial> {
    let h = Historial::para_diarios(Some(&t.join("diarios"))).expect("historial");
    let limite = Instant::now() + Duration::from_secs(60);
    loop {
        if let Ok(todo) = h.cargar()
            && todo.len() >= n
        {
            return todo.entradas().to_vec();
        }
        assert!(Instant::now() < limite, "la copia no terminó en 60 s");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn un_perfil_creado_en_el_editor_llega_entero_a_la_copia() {
    let t = tempfile::tempdir().expect("tmp");
    let origen = t.path().join("Fotos");
    let destino = t.path().join("copia");
    sembrar(&origen);
    let (v, app) = ventana(t.path(), Ajustes::default(), sondeo(true));

    pestana(&v, "Ajustes");
    seccion(&v, "Perfiles");
    crear_perfil(&v, "Backup de fotos", &destino);
    let esperado = Perfil {
        nombre: "Backup de fotos".to_owned(),
        destino: Some(RutaEvento(destino.clone())),
        verificacion: Verificacion::Completa,
        saltar_identicos: true,
        si_difieren: Some(Resolucion::Reemplazar),
        discreto: true,
        limite_bytes_s: Some(500_000_000),
        manifiesto: true,
        al_terminar: Some(AlTerminar::Expulsar),
    };
    // En memoria y en `ajustes.json`, tal cual.
    let a = j::ajustes_actuales().expect("ajustes");
    assert_eq!(a.perfiles, std::slice::from_ref(&esperado));
    assert_eq!(a.perfil_por_defecto.as_deref(), Some("Backup de fotos"));
    let g = leer_guardados(t.path());
    assert_eq!(g.perfiles, std::slice::from_ref(&esperado));
    assert_eq!(g.perfil_por_defecto.as_deref(), Some("Backup de fotos"));
    pulsar(&v, "Cerrar los ajustes");

    // La nueva copia se abre con el perfil por defecto y su destino.
    NuevaUi::get(&v).invoke_abrir(false, -1);
    assert_eq!(j::perfil_elegido().as_deref(), Some("Backup de fotos"));
    assert_eq!(
        NuevaUi::get(&v).get_destino(),
        destino.display().to_string()
    );
    let elegido = comun::uno(&v, "Perfil: Backup de fotos", AccessibleRole::Button);
    assert_eq!(elegido.accessible_checked(), Some(true));
    entrada::soltar(vec![origen.clone()]);
    pulsar(&v, "Empezar a copiar");

    // La copia de verdad lleva exactamente las opciones del perfil.
    let entradas = esperar_historial(t.path(), 1);
    let base = Opciones {
        conflictos: PoliticaConflictos {
            saltar_identicos: true,
            si_difieren: Resolucion::Preguntar,
        },
        ..Opciones::default()
    };
    // (más `eventos_cola`, que la ventana pide siempre: R1).
    let mut con_cola = esperado.opciones(&base);
    con_cola.eventos_cola = true;
    assert_eq!(entradas[0].peticion.opciones, con_cola);
    assert_eq!(entradas[0].peticion.destino, RutaEvento(destino.clone()));
    assert!(destino.join("Fotos").join("f0.txt").is_file());

    // «Sin perfil» vuelve a las opciones de base.
    NuevaUi::get(&v).invoke_abrir(false, -1);
    pulsar(&v, "Perfil: sin perfil");
    assert_eq!(j::perfil_elegido(), None);
    let mut con_diarios = base.clone();
    con_diarios.carpeta_diarios = Some(t.path().join("diarios"));
    assert_eq!(j::opciones(con_diarios.clone(), Cual::Elegido), con_diarios);
    // El destino de la copia sale ahora entre los recientes.
    let recientes: Vec<String> = DestinosUi::get(&v)
        .get_recientes()
        .iter()
        .map(|d| d.ruta.to_string())
        .collect();
    assert_eq!(recientes, [destino.display().to_string()]);
    app.cerrar();
}

#[test]
fn el_editor_valida_y_borrar_quita_el_perfil_por_defecto() {
    let t = tempfile::tempdir().expect("tmp");
    let a = Ajustes {
        perfiles: vec![Perfil::nuevo("Fotos"), Perfil::nuevo("Música")],
        perfil_por_defecto: Some("Música".to_owned()),
        ..Ajustes::default()
    };
    let (v, app) = ventana(t.path(), a, sondeo(true));
    pestana(&v, "Ajustes");
    seccion(&v, "Perfiles");
    // Sin nombre, repetido o con un límite que no es un número: no se guarda.
    pulsar(&v, "Nuevo perfil");
    pulsar(&v, "Guardar el perfil");
    assert_eq!(
        PerfilesUi::get(&v).get_aviso(),
        "Ponle un nombre al perfil."
    );
    escribir(&v, "Nombre del perfil", "fotos");
    pulsar(&v, "Guardar el perfil");
    assert_eq!(
        PerfilesUi::get(&v).get_aviso(),
        "Ya hay un perfil con ese nombre."
    );
    escribir(&v, "Nombre del perfil", "Vídeos");
    escribir(&v, "Límite de velocidad en MB/s", "rápido");
    pulsar(&v, "Guardar el perfil");
    assert!(PerfilesUi::get(&v).get_aviso().contains("MB/s"));
    pulsar(&v, "Cancelar la edición del perfil");
    assert_eq!(j::ajustes_actuales().map(|a| a.perfiles.len()), Some(2));

    // Editar conserva el nombre y cambia lo demás; «Elegir…» pone el destino.
    pulsar(&v, "Editar el perfil Fotos");
    assert_eq!(PerfilesUi::get(&v).get_nombre(), "Fotos");
    pulsar(&v, "Elegir el destino del perfil");
    assert_eq!(
        PerfilesUi::get(&v).get_destino(),
        t.path().join("elegida").display().to_string()
    );
    pulsar(&v, "Verificación: ninguna");
    pulsar(&v, "Guardar el perfil");
    let a = j::ajustes_actuales().expect("ajustes");
    assert_eq!(a.perfiles[0].verificacion, Verificacion::Ninguna);
    assert_eq!(
        a.perfiles[0].destino,
        Some(RutaEvento(t.path().join("elegida")))
    );

    // Borrar el perfil por defecto deja las copias sin perfil.
    pulsar(&v, "Borrar el perfil Música");
    let g = leer_guardados(t.path());
    assert_eq!(g.perfiles.len(), 1);
    assert_eq!(g.perfil_por_defecto, None);
    assert_eq!(
        j::opciones(Opciones::default(), Cual::PorDefecto),
        Opciones::default()
    );
    app.cerrar();
}

fn favorito_usb() -> Favorito {
    Favorito {
        nombre: "Fotos en el USB".to_owned(),
        ruta: RutaEvento(PathBuf::from(USB).join("Fotos")),
        disco: Some(DiscoGuardado {
            id: "usb-Kingston_1".to_owned(),
            nombre: "Kingston DataTraveler (USB)".to_owned(),
            modelo: Some("Kingston DataTraveler".to_owned()),
        }),
    }
}

#[test]
fn un_favorito_con_el_disco_desconectado_sale_atenuado_y_dice_por_que() {
    let t = tempfile::tempdir().expect("tmp");
    let a = Ajustes {
        favoritos: vec![favorito_usb()],
        ..Ajustes::default()
    };
    let s = sondeo(false);
    let (v, app) = ventana(t.path(), a, s.clone());
    j::refrescar();

    let f = DestinosUi::get(&v)
        .get_favoritos()
        .row_data(0)
        .expect("favorito");
    assert!(!f.disponible);
    assert_eq!(
        f.explicacion,
        "El disco «Kingston DataTraveler (USB)» no está conectado"
    );
    // En la zona vacía: atenuado (no se puede usar) y con la explicación para
    // el lector de pantalla.
    let fila = comun::uno(&v, "Copiar a «Fotos en el USB»", AccessibleRole::Button);
    assert_eq!(fila.accessible_enabled(), Some(false));
    assert_eq!(
        fila.accessible_description().as_deref(),
        Some("El disco «Kingston DataTraveler (USB)» no está conectado")
    );
    fila.invoke_accessible_default_action();
    assert!(
        !NuevaUi::get(&v).get_abierta(),
        "un favorito atenuado no se usa"
    );
    // Y en la nueva copia, la ficha también.
    NuevaUi::get(&v).invoke_abrir(false, -1);
    let ficha = comun::uno(&v, "Favorito: Fotos en el USB", AccessibleRole::Button);
    assert_eq!(ficha.accessible_enabled(), Some(false));
    NuevaUi::get(&v).invoke_cerrar();

    // Se conecta el USB: al volver a mirar, se puede usar.
    s.conectado.store(true, Ordering::SeqCst);
    j::refrescar();
    let fila = comun::uno(&v, "Copiar a «Fotos en el USB»", AccessibleRole::Button);
    assert_eq!(fila.accessible_enabled(), Some(true));
    fila.invoke_accessible_default_action();
    assert!(NuevaUi::get(&v).get_abierta());
    assert_eq!(
        NuevaUi::get(&v).get_destino(),
        PathBuf::from(USB).join("Fotos").display().to_string()
    );
    app.cerrar();
}

#[test]
fn guardar_renombrar_y_quitar_favoritos() {
    let t = tempfile::tempdir().expect("tmp");
    let (v, app) = ventana(t.path(), Ajustes::default(), sondeo(true));
    NuevaUi::get(&v).invoke_abrir(false, -1);
    assert!(!comun::existe(&v, "Guardar el destino como favorito"));
    let d = PathBuf::from(USB).join("Fotos");
    escribir(&v, "Destino", &d.display().to_string());
    pulsar(&v, "Guardar el destino como favorito");
    let g = leer_guardados(t.path());
    assert_eq!(g.favoritos.len(), 1);
    assert_eq!(g.favoritos[0].nombre, "Fotos");
    assert_eq!(
        g.favoritos[0].disco.as_ref().map(|d| d.nombre.as_str()),
        Some("Kingston DataTraveler (USB)")
    );
    // Ya es favorito: el botón se va y la ficha sale elegida.
    assert!(!comun::existe(&v, "Guardar el destino como favorito"));
    let ficha = comun::uno(&v, "Favorito: Fotos", AccessibleRole::Button);
    assert_eq!(ficha.accessible_checked(), Some(true));
    NuevaUi::get(&v).invoke_cerrar();

    pestana(&v, "Ajustes");
    seccion(&v, "Destinos favoritos");
    escribir(
        &v,
        &format!("Nombre del favorito {}", d.display()),
        "Fotos USB",
    );
    assert_eq!(leer_guardados(t.path()).favoritos[0].nombre, "Fotos USB");
    pulsar(&v, "Quitar el favorito Fotos USB");
    assert!(leer_guardados(t.path()).favoritos.is_empty());
    assert_eq!(DestinosUi::get(&v).get_favoritos().row_count(), 0);
    app.cerrar();
}

#[test]
fn todo_lo_interactivo_de_los_ajustes_tiene_nombre() {
    let t = tempfile::tempdir().expect("tmp");
    let a = Ajustes {
        perfiles: vec![Perfil::nuevo("Fotos")],
        favoritos: vec![favorito_usb()],
        ..Ajustes::default()
    };
    let (v, app) = ventana(t.path(), a, sondeo(false));
    v.window().set_size(slint::LogicalSize::new(520.0, 2400.0));
    pestana(&v, "Ajustes");
    // --- R7: sección a sección, con nombre y sin nombres repetidos ---
    for s in [
        "General",
        "Copia",
        "Ficheros pequeños",
        "Perfiles",
        "Destinos favoritos",
        "Registro de copias",
        // --- Fase 5 ---
        "Equipos",
    ] {
        seccion(&v, s);
        if s == "Perfiles" {
            pulsar(&v, "Nuevo perfil");
        }
        comun::avanzar(16);
        let interactivos = comun::interactivos(&v);
        assert!(
            interactivos.len() > 8,
            "{s}: solo {} elementos",
            interactivos.len()
        );
        let mut vistos = std::collections::HashSet::new();
        for e in interactivos {
            let nombre = e.accessible_label().unwrap_or_default();
            assert!(
                !nombre.trim().is_empty(),
                "{s}: un elemento {:?} sin nombre",
                e.accessible_role()
            );
            assert!(
                vistos.insert(nombre.to_string()),
                "{s}: «{nombre}» está repetido"
            );
        }
    }
    app.cerrar();
}

#[test]
fn el_al_terminar_del_perfil_llega_al_panel_cuando_la_tarea_sale() {
    use copyza_core::IdTarea;
    use copyza_vista::EstadoTareas;
    use std::cell::RefCell;
    use std::rc::Rc;

    let t = tempfile::tempdir().expect("tmp");
    let (v, app) = ventana(t.path(), Ajustes::default(), sondeo(true));
    let apuntes: Rc<RefCell<Vec<(String, i32)>>> = Rc::default();
    let a = apuntes.clone();
    v.on_al_terminar_tarea(move |id, op| a.borrow_mut().push((id.to_string(), op)));
    let id = IdTarea(0x2a);
    let id_txt = format!("{:016x}", id.0);
    // En cuanto se sabe el identificador, se le dice al panel (por si ya la
    // conoce) …
    j::anotar_al_terminar(&v, id, AlTerminar::Expulsar);
    assert_eq!(apuntes.borrow().as_slice(), [(id_txt.clone(), 2)]);
    // … y otra vez cuando sale en una instantánea (el panel solo hace caso
    // a las tareas que ya ha visto); después ya no.
    let mut estado = EstadoTareas::nuevo();
    j::observar(&v, &estado.instantanea());
    assert_eq!(apuntes.borrow().len(), 1);
    estado.anadir(id);
    j::observar(&v, &estado.instantanea());
    j::observar(&v, &estado.instantanea());
    assert_eq!(
        apuntes.borrow().as_slice(),
        [(id_txt.clone(), 2), (id_txt, 2)]
    );
    app.cerrar();
}

// --- K: selector de idioma ---
#[test]
fn el_idioma_elegido_en_los_ajustes_se_guarda() {
    let t = tempfile::tempdir().expect("tmp");
    let (v, app) = ventana(t.path(), Ajustes::default(), sondeo(true));
    pestana(&v, "Ajustes");
    assert_eq!(AjustesUi::get(&v).get_idioma(), 0);
    pulsar(&v, "Idioma: inglés");
    assert_eq!(leer_guardados(t.path()).idioma, Some(Idioma::En));
    pulsar(&v, "Idioma: español");
    assert_eq!(leer_guardados(t.path()).idioma, Some(Idioma::Es));
    pulsar(&v, "Idioma: el del sistema");
    assert_eq!(leer_guardados(t.path()).idioma, None);
    // Lo demás no se toca al cambiar el idioma.
    assert_eq!(leer_guardados(t.path()).tema, copyza_vista::Tema::Sistema);
    app.cerrar();

    // Al abrir de nuevo, el panel enseña el guardado.
    let a = Ajustes {
        idioma: Some(Idioma::En),
        ..Ajustes::default()
    };
    let (v, app) = ventana(t.path(), a, sondeo(true));
    pestana(&v, "Ajustes");
    assert_eq!(AjustesUi::get(&v).get_idioma(), 2);
    app.cerrar();
}

// --- R7: opciones reales de la pestaña Ajustes ---
#[test]
fn las_opciones_de_copia_se_guardan_y_van_a_la_copia_siguiente() {
    use copyza_core::OrdenCola;
    use copyza_vista::AlTerminarTodas;
    let t = tempfile::tempdir().expect("tmp");
    let (v, app) = ventana(t.path(), Ajustes::default(), sondeo(true));
    pestana(&v, "Ajustes");
    seccion(&v, "Copia");
    pulsar(&v, "Verificación de las copias: completa");
    pulsar(&v, "Orden de la cola: como en el origen");
    escribir(&v, "Límite de velocidad de las copias, en MB/s", "rápido");
    assert_ne!(AjustesUi::get(&v).get_aviso_limite(), "");
    assert_eq!(leer_guardados(t.path()).limite_bytes_s, None);
    escribir(&v, "Límite de velocidad de las copias, en MB/s", "2,5");
    assert_eq!(AjustesUi::get(&v).get_aviso_limite(), "");
    pulsar(&v, "Cada tanda, cuando terminen todas: apagar el equipo");
    seccion(&v, "Ficheros pequeños");
    escribir(&v, "Tamaño de los ficheros pequeños, en MiB", "0,5");
    seccion(&v, "Registro de copias");
    interruptor(&v, "Generar un manifiesto con las huellas", true);

    let g = leer_guardados(t.path());
    assert_eq!(g.verificacion, Verificacion::Completa);
    assert_eq!(g.orden_cola, OrdenCola::Origen);
    assert_eq!(g.limite_bytes_s, Some(2_500_000));
    assert_eq!(g.umbral_pequeno, 1 << 19);
    assert!(g.manifiesto);
    assert_eq!(g.al_terminar_todas, AlTerminarTodas::Apagar);

    // La copia siguiente ya las lleva; un perfil manda sobre ellas.
    let o = j::opciones(Opciones::default(), Cual::PorDefecto);
    assert_eq!(o.verificacion, Verificacion::Completa);
    assert_eq!(o.orden_cola, OrdenCola::Origen);
    assert_eq!(o.limite_bytes_s, Some(2_500_000));
    assert_eq!(o.umbral_pequeno, 1 << 19);
    assert!(o.eventos_por_fichero && o.calcular_huellas);
    app.cerrar();

    // Al volver a abrir, la pestaña enseña lo guardado.
    let (v, app) = ventana(t.path(), g, sondeo(true));
    pestana(&v, "Ajustes");
    let a = AjustesUi::get(&v);
    assert_eq!(a.get_verificacion(), 2);
    assert_eq!(a.get_orden(), 1);
    assert_eq!(a.get_limite(), "2,5");
    assert_eq!(a.get_umbral(), "0,5");
    assert_eq!(a.get_al_terminar_todas(), 2);
    assert!(a.get_manifiesto());
    app.cerrar();
}

#[test]
fn la_retencion_del_registro_se_fija_en_el_historial() {
    let t = tempfile::tempdir().expect("tmp");
    let (v, app) = ventana(t.path(), Ajustes::default(), sondeo(true));
    pestana(&v, "Ajustes");
    seccion(&v, "Registro de copias");
    // Por defecto, 90 días.
    assert_eq!(AjustesUi::get(&v).get_retencion(), 1);
    pulsar(&v, "Guardar el registro: 30 días");
    let h = Historial::para_diarios(Some(&t.path().join("diarios"))).expect("historial");
    assert_eq!(h.retencion_dias().ok(), Some(Some(30)));
    pulsar(&v, "Guardar el registro: siempre");
    assert_eq!(h.retencion_dias().ok(), Some(None));
    assert_eq!(AjustesUi::get(&v).get_retencion(), 3);
    app.cerrar();
}
// --- fin R7 ---
