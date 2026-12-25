// SPDX-License-Identifier: GPL-3.0-or-later

//! Registro en el programador del sistema con unas órdenes falsas y carpetas
//! temporales: nunca se toca el systemd, el launchd ni el Programador de
//! tareas del usuario. Solo en la CI de macOS y Windows (variable `CI`) se
//! registra y se quita una tarea de verdad, dentro del runner.

use std::cell::RefCell;
use std::io;
use std::path::PathBuf;

use copyza_programar::sistema::{
    linea_cron, nombre_unidad, plist_launchd, unidades_systemd, xml_windows,
};
use copyza_programar::{
    Almacen, Borrados, Dia, EntornoProgramador, Error, Horario, Ordenes, Plataforma, Registro,
    SalidaOrden, TareaProgramada, Trabajo, quitar, registrar,
};

/// Una orden anotada: programa, argumentos y lo que se le pasó por la entrada.
type Anotada = (String, Vec<String>, Option<String>);
/// Lo que responde cada orden.
type Responder = Box<dyn Fn(&str, &[String]) -> io::Result<SalidaOrden>>;

/// Anota cada orden y responde según `responder`.
struct Falsas {
    anotadas: RefCell<Vec<Anotada>>,
    responder: Responder,
}

impl Falsas {
    fn nuevas(f: impl Fn(&str, &[String]) -> io::Result<SalidaOrden> + 'static) -> Self {
        Self {
            anotadas: RefCell::default(),
            responder: Box::new(f),
        }
    }

    fn ordenes(&self) -> Vec<String> {
        self.anotadas
            .borrow()
            .iter()
            .map(|(p, a, _)| format!("{p} {}", a.join(" ")))
            .collect()
    }
}

impl Ordenes for Falsas {
    fn ejecutar(
        &self,
        programa: &str,
        args: &[String],
        entrada: Option<&[u8]>,
    ) -> io::Result<SalidaOrden> {
        self.anotadas.borrow_mut().push((
            programa.to_owned(),
            args.to_vec(),
            entrada.map(|e| String::from_utf8_lossy(e).into_owned()),
        ));
        (self.responder)(programa, args)
    }
}

fn bien(salida: &str) -> io::Result<SalidaOrden> {
    Ok(SalidaOrden {
        exito: true,
        salida: salida.to_owned(),
        error: String::new(),
    })
}

fn mal(error: &str) -> io::Result<SalidaOrden> {
    Ok(SalidaOrden {
        exito: false,
        salida: String::new(),
        error: error.to_owned(),
    })
}

fn entorno(dir: &std::path::Path) -> EntornoProgramador {
    EntornoProgramador {
        home: dir.join("casa"),
        config: dir.join("casa/.config"),
        temporal: dir.join("tmp"),
        ejecutable: PathBuf::from("/opt/Mis Programas/copyza%1"),
    }
}

fn tarea(horario: Horario) -> TareaProgramada {
    TareaProgramada {
        id: "0a1b2c3d".to_owned(),
        nombre: "Fotos → USB\n<raro> & \"más\"".to_owned(),
        horario,
        trabajo: Trabajo::Espejo {
            origen: "/home/u/Fotos".to_owned(),
            destino: "/media/usb/Fotos".to_owned(),
            comparar: false,
            borrados: Borrados::No,
        },
        creada_ms: 1,
        registro: Registro::Ninguno,
        destino_fuera_de_la_raiz: false,
        ultima: None,
    }
}

#[test]
fn systemd_de_usuario() {
    let dir = tempfile::tempdir().unwrap();
    let e = entorno(dir.path());
    let o = Falsas::nuevas(|_, _| bien(""));
    let t = tarea(Horario::Diaria { hora: 3, minuto: 0 });
    assert_eq!(
        registrar(Plataforma::Linux, &t, &e, &o).unwrap(),
        Registro::Systemd
    );
    let carpeta = dir.path().join("casa/.config/systemd/user");
    let servicio =
        std::fs::read_to_string(carpeta.join("copyza-programada-0a1b2c3d.service")).unwrap();
    let temporizador =
        std::fs::read_to_string(carpeta.join("copyza-programada-0a1b2c3d.timer")).unwrap();
    assert!(
        servicio.contains("ExecStart=\"/opt/Mis Programas/copyza%%1\" programar ejecutar 0a1b2c3d"),
        "{servicio}"
    );
    // El salto de línea del nombre no rompe la unidad.
    assert!(servicio.contains("Description=Copyza: Fotos → USB <raro>"));
    assert!(temporizador.contains("OnCalendar=*-*-* 03:00:00"));
    assert!(temporizador.contains("Persistent=true"));
    assert_eq!(
        o.ordenes(),
        [
            "systemctl --user show-environment",
            "systemctl --user daemon-reload",
            "systemctl --user enable --now copyza-programada-0a1b2c3d.timer",
        ]
    );

    let o = Falsas::nuevas(|_, _| bien(""));
    quitar(Registro::Systemd, &t.id, &e, &o).unwrap();
    assert!(!carpeta.join("copyza-programada-0a1b2c3d.service").exists());
    assert!(!carpeta.join("copyza-programada-0a1b2c3d.timer").exists());
    assert_eq!(
        o.ordenes(),
        [
            "systemctl --user disable --now copyza-programada-0a1b2c3d.timer",
            "systemctl --user daemon-reload",
        ]
    );
    // Quitar otra vez no es un error.
    quitar(Registro::Systemd, &t.id, &e, &o).unwrap();
}

#[test]
fn systemd_que_falla_no_deja_unidades() {
    let dir = tempfile::tempdir().unwrap();
    let e = entorno(dir.path());
    let o = Falsas::nuevas(|_, a| {
        if a.iter().any(|x| x == "enable") {
            mal("Failed to enable unit")
        } else {
            bien("")
        }
    });
    let t = tarea(Horario::CadaHoras { horas: 6 });
    let err = registrar(Plataforma::Linux, &t, &e, &o).unwrap_err();
    assert!(matches!(err, Error::Programador { .. }), "{err}");
    let carpeta = dir.path().join("casa/.config/systemd/user");
    assert_eq!(std::fs::read_dir(&carpeta).unwrap().count(), 0);
}

#[test]
fn cron_sin_systemd() {
    let dir = tempfile::tempdir().unwrap();
    let e = entorno(dir.path());
    let previo = "MAILTO=\"\"\n0 1 * * * /usr/bin/otra-cosa\n";
    let t = tarea(Horario::Semanal {
        dias: vec![Dia::Lunes, Dia::Viernes],
        hora: 22,
        minuto: 15,
    });
    let o = Falsas::nuevas(move |p, a| match (p, a.first().map(String::as_str)) {
        ("systemctl", _) => mal("Failed to connect to bus"),
        ("crontab", Some("-l")) => bien(previo),
        _ => bien(""),
    });
    assert_eq!(
        registrar(Plataforma::Linux, &t, &e, &o).unwrap(),
        Registro::Cron
    );
    let escrito = o.anotadas.borrow().last().unwrap().2.clone().unwrap();
    assert_eq!(
        escrito,
        format!("{previo}{}\n", linea_cron(&t, &e)),
        "lo demás del crontab queda igual"
    );
    assert_eq!(
        linea_cron(&t, &e),
        "15 22 * * 1,5 '/opt/Mis Programas/copyza\\%1' programar ejecutar 0a1b2c3d # copyza-programada:0a1b2c3d"
    );

    // Registrar otra vez no la duplica; quitar deja el resto.
    let con = escrito.clone();
    let o = Falsas::nuevas(move |_, a| {
        if a.first().is_some_and(|x| x == "-l") {
            bien(&con)
        } else {
            bien("")
        }
    });
    quitar(Registro::Cron, &t.id, &e, &o).unwrap();
    assert_eq!(
        o.anotadas.borrow().last().unwrap().2.as_deref(),
        Some(previo)
    );
}

#[test]
fn cron_vacio() {
    let dir = tempfile::tempdir().unwrap();
    let e = entorno(dir.path());
    let o = Falsas::nuevas(|p, a| match (p, a.first().map(String::as_str)) {
        ("systemctl", _) => Err(io::Error::new(io::ErrorKind::NotFound, "no existe")),
        ("crontab", Some("-l")) => mal("no crontab for pepe"),
        _ => bien(""),
    });
    let t = tarea(Horario::Diaria { hora: 4, minuto: 5 });
    assert_eq!(
        registrar(Plataforma::Linux, &t, &e, &o).unwrap(),
        Registro::Cron
    );
    let escrito = o.anotadas.borrow().last().unwrap().2.clone().unwrap();
    assert_eq!(escrito.lines().count(), 1);
}

#[test]
fn launchd() {
    let dir = tempfile::tempdir().unwrap();
    let e = entorno(dir.path());
    let o = Falsas::nuevas(|p, _| if p == "id" { bien("501\n") } else { bien("") });
    let t = tarea(Horario::Semanal {
        dias: vec![Dia::Domingo],
        hora: 9,
        minuto: 30,
    });
    assert_eq!(
        registrar(Plataforma::MacOs, &t, &e, &o).unwrap(),
        Registro::Launchd
    );
    // Unida como en el código: en Windows (que simula macOS aquí) el texto
    // de la orden lleva los separadores tal cual.
    let ruta = dir
        .path()
        .join("casa")
        .join("Library/LaunchAgents")
        .join("org.copyza.programada.0a1b2c3d.plist");
    let plist = std::fs::read_to_string(&ruta).unwrap();
    assert_eq!(plist, plist_launchd(&t, &e));
    assert!(plist.contains("<string>/opt/Mis Programas/copyza%1</string>"));
    assert!(plist.contains("&lt;raro&gt; &amp; &quot;más&quot;"));
    assert!(plist.contains("<key>Weekday</key>\n\t\t\t<integer>0</integer>"));
    assert_eq!(
        o.ordenes(),
        [
            "id -u".to_owned(),
            format!("launchctl bootstrap gui/501 {}", ruta.display()),
        ]
    );
    let o = Falsas::nuevas(|p, _| if p == "id" { bien("501") } else { bien("") });
    quitar(Registro::Launchd, &t.id, &e, &o).unwrap();
    assert!(!ruta.exists());
    assert!(
        o.ordenes()
            .contains(&"launchctl bootout gui/501/org.copyza.programada.0a1b2c3d".to_owned())
    );
}

#[test]
fn launchd_que_falla_no_deja_plist() {
    let dir = tempfile::tempdir().unwrap();
    let e = entorno(dir.path());
    let o = Falsas::nuevas(|p, _| if p == "id" { bien("501") } else { mal("no") });
    let t = tarea(Horario::Diaria {
        hora: 9,
        minuto: 30,
    });
    assert!(registrar(Plataforma::MacOs, &t, &e, &o).is_err());
    assert!(
        !dir.path()
            .join("casa/Library/LaunchAgents/org.copyza.programada.0a1b2c3d.plist")
            .exists()
    );
}

#[test]
fn programador_de_windows() {
    let dir = tempfile::tempdir().unwrap();
    let e = entorno(dir.path());
    let o = Falsas::nuevas(|_, _| bien(""));
    let t = tarea(Horario::CadaHoras { horas: 12 });
    assert_eq!(
        registrar(Plataforma::Windows, &t, &e, &o).unwrap(),
        Registro::Windows
    );
    let x = xml_windows(&t, &e);
    assert!(x.contains("<Interval>PT12H</Interval>"));
    assert!(x.contains("<Command>\"/opt/Mis Programas/copyza%1\"</Command>"));
    assert!(x.contains("<Arguments>programar ejecutar 0a1b2c3d</Arguments>"));
    assert!(x.contains("<LogonType>InteractiveToken</LogonType>"));
    assert!(x.contains("&lt;raro&gt;"));
    let ordenes = o.ordenes();
    assert_eq!(ordenes.len(), 1);
    assert!(ordenes[0].starts_with("schtasks /Create /TN \\Copyza\\0a1b2c3d /XML "));
    assert!(ordenes[0].ends_with(" /F"));
    // El XML de paso no se queda.
    assert_eq!(
        std::fs::read_dir(dir.path().join("tmp")).unwrap().count(),
        0
    );

    // Quitar una que ya no existe no es un error.
    let o = Falsas::nuevas(|_, _| mal("ERROR: The system cannot find the file specified."));
    quitar(Registro::Windows, &t.id, &e, &o).unwrap();
}

#[test]
fn ninguno_solo_guarda() {
    let dir = tempfile::tempdir().unwrap();
    let e = entorno(dir.path());
    let o = Falsas::nuevas(|_, _| panic!("no debe lanzar nada"));
    let t = tarea(Horario::Diaria { hora: 1, minuto: 0 });
    assert_eq!(
        registrar(Plataforma::Ninguna, &t, &e, &o).unwrap(),
        Registro::Ninguno
    );
    quitar(Registro::Ninguno, &t.id, &e, &o).unwrap();
}

#[test]
fn identificador_raro_se_rechaza() {
    let dir = tempfile::tempdir().unwrap();
    let e = entorno(dir.path());
    let o = Falsas::nuevas(|_, _| bien(""));
    let mut t = tarea(Horario::Diaria { hora: 1, minuto: 0 });
    t.id = "../x".to_owned();
    assert!(registrar(Plataforma::Linux, &t, &e, &o).is_err());
    assert!(o.ordenes().is_empty());
}

#[test]
fn unidades_con_dias() {
    let dir = tempfile::tempdir().unwrap();
    let e = entorno(dir.path());
    let t = tarea(Horario::Semanal {
        dias: vec![Dia::Martes, Dia::Sabado],
        hora: 7,
        minuto: 45,
    });
    let (_, temporizador) = unidades_systemd(&t, &e);
    assert!(temporizador.contains("OnCalendar=Tue,Sat *-*-* 07:45:00"));
    assert!(temporizador.contains(&format!("Unit={}.service", nombre_unidad(&t.id))));
}

#[test]
fn almacen_guarda_y_respeta_versiones_nuevas() {
    let dir = tempfile::tempdir().unwrap();
    let a = Almacen::en(dir.path().join("conf"));
    assert!(a.cargar().unwrap().is_empty());
    a.modificar(|v| {
        v.push(tarea(Horario::Diaria { hora: 1, minuto: 2 }));
        Ok(())
    })
    .unwrap();
    let v = a.cargar().unwrap();
    assert_eq!(v, vec![tarea(Horario::Diaria { hora: 1, minuto: 2 })]);
    // Un fallo dentro de modificar no escribe nada.
    let r: Result<(), Error> = a.modificar(|v| {
        v.clear();
        Err(Error::Valor("no".to_owned()))
    });
    assert!(r.is_err());
    assert_eq!(a.cargar().unwrap().len(), 1);
    // Uno de una versión más nueva no se toca.
    std::fs::write(a.ruta(), br#"{"version":99,"tareas":[{"otra":"cosa"}]}"#).unwrap();
    assert!(matches!(a.cargar(), Err(Error::Incompatible(99))));
    assert!(a.modificar(|_| Ok(())).is_err());
    assert_eq!(
        std::fs::read(a.ruta()).unwrap(),
        br#"{"version":99,"tareas":[{"otra":"cosa"}]}"#
    );
    // Y uno roto tampoco.
    std::fs::write(a.ruta(), b"{roto").unwrap();
    assert!(matches!(a.cargar(), Err(Error::Formato { .. })));
}

#[test]
fn buscar_por_principio() {
    let mut a = tarea(Horario::Diaria { hora: 1, minuto: 0 });
    let mut b = a.clone();
    a.id = "abc12345".to_owned();
    b.id = "abd00000".to_owned();
    let v = [a, b];
    assert_eq!(copyza_programar::buscar(&v, "ABC").unwrap().id, "abc12345");
    assert!(matches!(
        copyza_programar::buscar(&v, "ab"),
        Err(Error::Ambiguo(_))
    ));
    assert!(matches!(
        copyza_programar::buscar(&v, "ff"),
        Err(Error::NoExiste(_))
    ));
    assert!(matches!(
        copyza_programar::buscar(&v, ""),
        Err(Error::NoExiste(_))
    ));
    let id = copyza_programar::id_nuevo(&v);
    assert_eq!(id.len(), 8);
    assert!(id.chars().all(|c| c.is_ascii_hexdigit()));
}

/// De verdad, dentro del runner de la CI de macOS o Windows: registra una
/// tarea que no se ejecutará (03:17 de un día lejano no; cada día, pero se
/// quita al momento) y la quita.
#[test]
#[cfg(any(target_os = "macos", windows))]
fn de_verdad_en_la_ci() {
    if std::env::var_os("CI").is_none() || std::env::var_os("GITHUB_ACTIONS").is_none() {
        eprintln!("solo en la CI (GITHUB_ACTIONS): no se toca el programador del usuario");
        return;
    }
    use copyza_programar::OrdenesReales;
    let dir = tempfile::tempdir().unwrap();
    let mut e = EntornoProgramador::del_sistema(std::env::current_exe().unwrap()).unwrap();
    e.temporal = dir.path().to_path_buf();
    let mut t = tarea(Horario::Diaria {
        hora: 3,
        minuto: 17,
    });
    t.id = copyza_programar::id_nuevo(&[]);
    let o = OrdenesReales;
    let registro = registrar(Plataforma::actual(), &t, &e, &o).unwrap();
    let consulta = |o: &OrdenesReales| {
        if cfg!(windows) {
            o.ejecutar(
                "schtasks",
                &[
                    "/Query".to_owned(),
                    "/TN".to_owned(),
                    copyza_programar::sistema::nombre_tarea_windows(&t.id),
                ],
                None,
            )
        } else {
            o.ejecutar(
                "launchctl",
                &[
                    "list".to_owned(),
                    copyza_programar::sistema::etiqueta_launchd(&t.id),
                ],
                None,
            )
        }
        .unwrap()
    };
    let r = consulta(&o);
    assert!(r.exito, "registrada: {} {}", r.salida, r.error);
    quitar(registro, &t.id, &e, &o).unwrap();
    let r = consulta(&o);
    assert!(!r.exito, "quitada: {}", r.salida);
}
