// SPDX-License-Identifier: GPL-3.0-or-later

//! Registrar y quitar una copia programada en el programador del sistema.
//!
//! Siempre del usuario y sin administrador. Lo que se lanza es
//! `<copyza> programar ejecutar <id>`: el horario vive en el programador y
//! lo demás (qué copiar, con qué protecciones) en `programadas.json`, así
//! que cambiar una tarea es quitarla y volver a añadirla.
//!
//! | Sistema | Dónde | Cómo |
//! |---|---|---|
//! | Linux con systemd de usuario | `~/.config/systemd/user/copyza-programada-<id>.{service,timer}` | `systemctl --user daemon-reload` y `enable --now` del temporizador (`Persistent=true`: si el equipo estaba apagado, se ejecuta al volver) |
//! | Linux sin él (u otros Unix) | una línea del `crontab` del usuario con la marca `# copyza-programada:<id>` | `crontab -l` / `crontab -` |
//! | macOS | `~/Library/LaunchAgents/org.copyza.programada.<id>.plist` | `launchctl bootstrap gui/<uid>` (o `load -w` en los antiguos) |
//! | Windows | tarea `\Copyza\<id>` del Programador de tareas | `schtasks /Create /XML` con un XML en UTF-16 (inicio al volver si se perdió, sin límite de tiempo, no en paralelo consigo misma) |
//!
//! Todo pasa por [`Ordenes`]: los tests usan una falsa que anota las órdenes
//! y nunca tocan el programador real.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use crate::{Error, TareaProgramada};

/// En qué programador quedó registrada una tarea.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Registro {
    /// En ninguno (`COPYZA_PROGRAMADOR=ninguno`): solo guardada; se lanza a
    /// mano o desde un programador propio con `copyza programar ejecutar`.
    #[default]
    Ninguno,
    /// Temporizador de systemd del usuario.
    Systemd,
    /// `crontab` del usuario.
    Cron,
    /// LaunchAgent de launchd.
    Launchd,
    /// Programador de tareas de Windows.
    Windows,
}

impl Registro {
    /// Nombre para la lista.
    pub fn texto(self) -> &'static str {
        match self {
            Self::Ninguno => "sin registrar",
            Self::Systemd => "systemd",
            Self::Cron => "cron",
            Self::Launchd => "launchd",
            Self::Windows => "Programador de tareas",
        }
    }
}

/// Qué programador usar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plataforma {
    /// systemd de usuario o cron (Linux y otros Unix).
    Linux,
    /// launchd.
    MacOs,
    /// Programador de tareas.
    Windows,
    /// Ninguno: solo se guarda.
    Ninguna,
}

impl Plataforma {
    /// La del sistema en el que corre, salvo `COPYZA_PROGRAMADOR=ninguno`.
    pub fn actual() -> Self {
        if std::env::var_os("COPYZA_PROGRAMADOR").is_some_and(|v| v == "ninguno") {
            Self::Ninguna
        } else if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            Self::Linux
        }
    }
}

/// Resultado de una orden.
#[derive(Debug, Clone, Default)]
pub struct SalidaOrden {
    /// Si salió con 0.
    pub exito: bool,
    /// Su salida estándar.
    pub salida: String,
    /// Su salida de errores.
    pub error: String,
}

/// Lanza órdenes del sistema. La real es [`OrdenesReales`]; los tests ponen
/// una falsa.
pub trait Ordenes {
    /// Lanza `programa args…`, con `entrada` en su entrada estándar si la
    /// hay, y espera a que acabe. `Err` si no se pudo lanzar (no existe…).
    fn ejecutar(
        &self,
        programa: &str,
        args: &[String],
        entrada: Option<&[u8]>,
    ) -> io::Result<SalidaOrden>;
}

/// Las órdenes de verdad (`std::process::Command`).
#[derive(Debug, Default, Clone, Copy)]
pub struct OrdenesReales;

impl Ordenes for OrdenesReales {
    fn ejecutar(
        &self,
        programa: &str,
        args: &[String],
        entrada: Option<&[u8]>,
    ) -> io::Result<SalidaOrden> {
        let mut c = Command::new(programa);
        c.args(args)
            .stdin(if entrada.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut hijo = c.spawn()?;
        if let Some(datos) = entrada
            && let Some(mut stdin) = hijo.stdin.take()
        {
            use std::io::Write;
            stdin.write_all(datos)?;
        }
        let s = hijo.wait_with_output()?;
        Ok(SalidaOrden {
            exito: s.status.success(),
            salida: String::from_utf8_lossy(&s.stdout).into_owned(),
            error: String::from_utf8_lossy(&s.stderr).into_owned(),
        })
    }
}

/// Las carpetas y el ejecutable que usa el registro.
#[derive(Debug, Clone)]
pub struct EntornoProgramador {
    /// Carpeta personal (`~`): ahí van los LaunchAgents en macOS.
    pub home: PathBuf,
    /// `$XDG_CONFIG_HOME` o `~/.config` (Linux): ahí van las unidades de
    /// systemd del usuario.
    pub config: PathBuf,
    /// Carpeta para ficheros de paso (el XML de Windows).
    pub temporal: PathBuf,
    /// El binario `copyza` que lanza el programador.
    pub ejecutable: PathBuf,
}

impl EntornoProgramador {
    /// El del usuario, con `ejecutable` como binario de la CLI.
    pub fn del_sistema(ejecutable: PathBuf) -> Option<Self> {
        let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .map(PathBuf::from)?;
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(".config"));
        Some(Self {
            home,
            config,
            temporal: std::env::temp_dir(),
            ejecutable,
        })
    }
}

/// Nombre de las unidades de systemd (sin extensión).
pub fn nombre_unidad(id: &str) -> String {
    format!("copyza-programada-{id}")
}

/// Etiqueta del LaunchAgent.
pub fn etiqueta_launchd(id: &str) -> String {
    format!("org.copyza.programada.{id}")
}

/// Nombre de la tarea de Windows (en la carpeta «Copyza»).
pub fn nombre_tarea_windows(id: &str) -> String {
    format!("\\Copyza\\{id}")
}

/// Marca de la línea de cron.
fn marca_cron(id: &str) -> String {
    format!("# copyza-programada:{id}")
}

fn s(v: &str) -> String {
    v.to_owned()
}

fn programador(orden: &str, detalle: impl Into<String>) -> Error {
    Error::Programador {
        orden: orden.to_owned(),
        detalle: detalle.into().trim().to_owned(),
    }
}

/// Lanza y exige éxito.
fn lanzar(
    o: &dyn Ordenes,
    programa: &str,
    args: &[String],
    entrada: Option<&[u8]>,
) -> Result<SalidaOrden, Error> {
    let orden = format!("{programa} {}", args.first().map_or("", String::as_str));
    match o.ejecutar(programa, args, entrada) {
        Ok(r) if r.exito => Ok(r),
        Ok(r) => Err(programador(
            &orden,
            if r.error.trim().is_empty() {
                r.salida
            } else {
                r.error
            },
        )),
        Err(e) => Err(programador(&orden, e.to_string())),
    }
}

/// Registra la tarea en el programador de `p`. Si falla a mitad, deshace lo
/// hecho.
pub fn registrar(
    p: Plataforma,
    t: &TareaProgramada,
    e: &EntornoProgramador,
    o: &dyn Ordenes,
) -> Result<Registro, Error> {
    t.horario.comprobar()?;
    if !t.id.chars().all(|c| c.is_ascii_hexdigit()) || t.id.is_empty() {
        return Err(Error::Valor(format!("identificador no válido «{}»", t.id)));
    }
    match p {
        Plataforma::Ninguna => Ok(Registro::Ninguno),
        Plataforma::Linux => {
            if hay_systemd_usuario(o) {
                registrar_systemd(t, e, o).map(|()| Registro::Systemd)
            } else {
                registrar_cron(t, e, o).map(|()| Registro::Cron)
            }
        }
        Plataforma::MacOs => registrar_launchd(t, e, o).map(|()| Registro::Launchd),
        Plataforma::Windows => registrar_windows(t, e, o).map(|()| Registro::Windows),
    }
}

/// Quita la tarea del programador en el que se registró. Lo que ya no está
/// no es un error.
pub fn quitar(
    registro: Registro,
    id: &str,
    e: &EntornoProgramador,
    o: &dyn Ordenes,
) -> Result<(), Error> {
    match registro {
        Registro::Ninguno => Ok(()),
        Registro::Systemd => quitar_systemd(id, e, o),
        Registro::Cron => quitar_cron(id, o),
        Registro::Launchd => quitar_launchd(id, e, o),
        Registro::Windows => quitar_windows(id, o),
    }
}

// ---- systemd ----

fn hay_systemd_usuario(o: &dyn Ordenes) -> bool {
    o.ejecutar("systemctl", &[s("--user"), s("show-environment")], None)
        .is_ok_and(|r| r.exito)
}

fn carpeta_systemd(e: &EntornoProgramador) -> PathBuf {
    e.config.join("systemd").join("user")
}

/// Un argumento de `ExecStart=` entre comillas: `\` y `"` escapados, `%`
/// (especificadores) y `$` (variables) duplicados.
fn comillas_systemd(a: &str) -> String {
    let mut r = String::from("\"");
    for c in a.chars() {
        match c {
            '\\' => r.push_str("\\\\"),
            '"' => r.push_str("\\\""),
            '%' => r.push_str("%%"),
            '$' => r.push_str("$$"),
            otro => r.push(otro),
        }
    }
    r.push('"');
    r
}

/// Texto de una línea de unidad sin saltos (el nombre de la tarea).
fn una_linea(t: &str) -> String {
    t.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .replace('%', "%%")
}

/// Las dos unidades: `(servicio, temporizador)`.
pub fn unidades_systemd(t: &TareaProgramada, e: &EntornoProgramador) -> (String, String) {
    let servicio = format!(
        "# Copia programada de Copyza (copyza programar). No la edites: se quita con\n\
         # «copyza programar quitar {id}».\n\
         [Unit]\n\
         Description=Copyza: {nombre}\n\
         \n\
         [Service]\n\
         Type=oneshot\n\
         ExecStart={exe} programar ejecutar {id}\n\
         Nice=10\n\
         IOSchedulingClass=idle\n",
        id = t.id,
        nombre = una_linea(&t.nombre),
        exe = comillas_systemd(&e.ejecutable.to_string_lossy()),
    );
    let temporizador = format!(
        "# Copia programada de Copyza ({horario}).\n\
         [Unit]\n\
         Description=Copyza: {nombre} ({horario})\n\
         \n\
         [Timer]\n\
         OnCalendar={calendario}\n\
         Persistent=true\n\
         Unit={unidad}.service\n\
         \n\
         [Install]\n\
         WantedBy=timers.target\n",
        horario = una_linea(&t.horario.texto()),
        nombre = una_linea(&t.nombre),
        calendario = t.horario.systemd(),
        unidad = nombre_unidad(&t.id),
    );
    (servicio, temporizador)
}

fn registrar_systemd(
    t: &TareaProgramada,
    e: &EntornoProgramador,
    o: &dyn Ordenes,
) -> Result<(), Error> {
    let carpeta = carpeta_systemd(e);
    fs::create_dir_all(&carpeta).map_err(|err| Error::io(&carpeta, err))?;
    let unidad = nombre_unidad(&t.id);
    let (servicio, temporizador) = unidades_systemd(t, e);
    let ruta_s = carpeta.join(format!("{unidad}.service"));
    let ruta_t = carpeta.join(format!("{unidad}.timer"));
    let r = (|| {
        escribir(&ruta_s, servicio.as_bytes())?;
        escribir(&ruta_t, temporizador.as_bytes())?;
        lanzar(o, "systemctl", &[s("--user"), s("daemon-reload")], None)?;
        lanzar(
            o,
            "systemctl",
            &[
                s("--user"),
                s("enable"),
                s("--now"),
                format!("{unidad}.timer"),
            ],
            None,
        )?;
        Ok(())
    })();
    if r.is_err() {
        let _ = fs::remove_file(&ruta_s);
        let _ = fs::remove_file(&ruta_t);
        let _ = o.ejecutar("systemctl", &[s("--user"), s("daemon-reload")], None);
    }
    r
}

fn quitar_systemd(id: &str, e: &EntornoProgramador, o: &dyn Ordenes) -> Result<(), Error> {
    let unidad = nombre_unidad(id);
    // Si ya no estaba, falla y da igual.
    let _ = o.ejecutar(
        "systemctl",
        &[
            s("--user"),
            s("disable"),
            s("--now"),
            format!("{unidad}.timer"),
        ],
        None,
    );
    let carpeta = carpeta_systemd(e);
    for ext in ["timer", "service"] {
        let ruta = carpeta.join(format!("{unidad}.{ext}"));
        match fs::remove_file(&ruta) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => {
                return Err(Error::io(&ruta, err));
            }
            _ => {}
        }
    }
    let _ = o.ejecutar("systemctl", &[s("--user"), s("daemon-reload")], None);
    Ok(())
}

// ---- cron ----

/// Comillas simples de sh, con `%` escapado para cron (que lo cambia por un
/// salto de línea).
fn comillas_cron(a: &str) -> String {
    format!("'{}'", a.replace('\'', "'\\''").replace('%', "\\%"))
}

/// La línea del `crontab`.
pub fn linea_cron(t: &TareaProgramada, e: &EntornoProgramador) -> String {
    format!(
        "{} {} programar ejecutar {} {}",
        t.horario.cron(),
        comillas_cron(&e.ejecutable.to_string_lossy()),
        t.id,
        marca_cron(&t.id)
    )
}

fn leer_crontab(o: &dyn Ordenes) -> Result<String, Error> {
    match o.ejecutar("crontab", &[s("-l")], None) {
        Ok(r) if r.exito => Ok(r.salida),
        // «no crontab for usuario»: vacío.
        Ok(r) if r.error.to_lowercase().contains("no crontab") => Ok(String::new()),
        Ok(r) => Err(programador("crontab -l", r.error)),
        Err(err) => Err(programador(
            "crontab -l",
            format!("no hay systemd de usuario ni cron: {err}"),
        )),
    }
}

/// El crontab sin las líneas de la tarea `id`.
fn sin_tarea(crontab: &str, id: &str) -> (String, bool) {
    let marca = marca_cron(id);
    let mut quitada = false;
    let mut r = String::new();
    for l in crontab.lines() {
        if l.trim_end().ends_with(&marca) {
            quitada = true;
        } else {
            r.push_str(l);
            r.push('\n');
        }
    }
    (r, quitada)
}

fn registrar_cron(
    t: &TareaProgramada,
    e: &EntornoProgramador,
    o: &dyn Ordenes,
) -> Result<(), Error> {
    let (mut nuevo, _) = sin_tarea(&leer_crontab(o)?, &t.id);
    nuevo.push_str(&linea_cron(t, e));
    nuevo.push('\n');
    lanzar(o, "crontab", &[s("-")], Some(nuevo.as_bytes())).map(|_| ())
}

fn quitar_cron(id: &str, o: &dyn Ordenes) -> Result<(), Error> {
    let (nuevo, quitada) = sin_tarea(&leer_crontab(o)?, id);
    if quitada {
        lanzar(o, "crontab", &[s("-")], Some(nuevo.as_bytes()))?;
    }
    Ok(())
}

// ---- launchd ----

fn xml(t: &str) -> String {
    t.chars()
        .filter(|c| !c.is_control() || *c == '\t')
        .collect::<String>()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn ruta_plist(id: &str, e: &EntornoProgramador) -> PathBuf {
    e.home
        .join("Library/LaunchAgents")
        .join(format!("{}.plist", etiqueta_launchd(id)))
}

/// El plist del LaunchAgent.
pub fn plist_launchd(t: &TareaProgramada, e: &EntornoProgramador) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <!-- Copia programada de Copyza: {nombre}. Se quita con «copyza programar quitar {id}». -->\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
         \t<key>Label</key>\n\
         \t<string>{etiqueta}</string>\n\
         \t<key>ProgramArguments</key>\n\
         \t<array>\n\
         \t\t<string>{exe}</string>\n\
         \t\t<string>programar</string>\n\
         \t\t<string>ejecutar</string>\n\
         \t\t<string>{id}</string>\n\
         \t</array>\n\
         {horario}\
         \t<key>ProcessType</key>\n\
         \t<string>Background</string>\n\
         \t<key>LowPriorityIO</key>\n\
         \t<true/>\n\
         \t<key>Nice</key>\n\
         \t<integer>10</integer>\n\
         </dict>\n\
         </plist>\n",
        nombre = xml(&t.nombre).replace("--", "- -"),
        id = t.id,
        etiqueta = etiqueta_launchd(&t.id),
        exe = xml(&e.ejecutable.to_string_lossy()),
        horario = t.horario.launchd(),
    )
}

fn uid(o: &dyn Ordenes) -> Result<String, Error> {
    let r = lanzar(o, "id", &[s("-u")], None)?;
    let u = r.salida.trim().to_owned();
    if u.is_empty() || !u.chars().all(|c| c.is_ascii_digit()) {
        return Err(programador("id -u", format!("respuesta inesperada «{u}»")));
    }
    Ok(u)
}

fn registrar_launchd(
    t: &TareaProgramada,
    e: &EntornoProgramador,
    o: &dyn Ordenes,
) -> Result<(), Error> {
    let uid = uid(o)?;
    let ruta = ruta_plist(&t.id, e);
    if let Some(c) = ruta.parent() {
        fs::create_dir_all(c).map_err(|err| Error::io(c, err))?;
    }
    escribir(&ruta, plist_launchd(t, e).as_bytes())?;
    let dominio = format!("gui/{uid}");
    let plist = ruta.to_string_lossy().into_owned();
    let bootstrap = |o: &dyn Ordenes| {
        lanzar(
            o,
            "launchctl",
            &[s("bootstrap"), dominio.clone(), plist.clone()],
            None,
        )
    };
    let r = bootstrap(o)
        .or_else(|_| {
            // Ya cargado (de un registro anterior a medias): fuera y otra vez.
            let _ = o.ejecutar(
                "launchctl",
                &[
                    s("bootout"),
                    format!("{dominio}/{}", etiqueta_launchd(&t.id)),
                ],
                None,
            );
            bootstrap(o)
        })
        // macOS antiguos o sin sesión gráfica: la orden clásica.
        .or_else(|_| lanzar(o, "launchctl", &[s("load"), s("-w"), plist.clone()], None));
    if let Err(err) = r {
        let _ = fs::remove_file(&ruta);
        return Err(err);
    }
    Ok(())
}

fn quitar_launchd(id: &str, e: &EntornoProgramador, o: &dyn Ordenes) -> Result<(), Error> {
    let ruta = ruta_plist(id, e);
    let fuera = uid(o).ok().is_some_and(|uid| {
        o.ejecutar(
            "launchctl",
            &[s("bootout"), format!("gui/{uid}/{}", etiqueta_launchd(id))],
            None,
        )
        .is_ok_and(|r| r.exito)
    });
    if !fuera && ruta.exists() {
        let _ = o.ejecutar(
            "launchctl",
            &[s("unload"), s("-w"), ruta.to_string_lossy().into_owned()],
            None,
        );
    }
    match fs::remove_file(&ruta) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => Err(Error::io(&ruta, err)),
        _ => Ok(()),
    }
}

// ---- Windows ----

/// El XML de la tarea (esquema 1.2: Windows 7 y posteriores). Sin `UserId`
/// ni contraseña: corre como el usuario que la crea, solo con la sesión
/// iniciada (`InteractiveToken`), sin privilegios elevados.
pub fn xml_windows(t: &TareaProgramada, e: &EntornoProgramador) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n\
         <Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\r\n\
         \x20 <RegistrationInfo>\r\n\
         \x20   <Description>Copia programada de Copyza: {nombre} ({horario}). Se quita con «copyza programar quitar {id}».</Description>\r\n\
         \x20 </RegistrationInfo>\r\n\
         \x20 <Triggers>\r\n\
         {disparadores}\
         \x20 </Triggers>\r\n\
         \x20 <Principals>\r\n\
         \x20   <Principal id=\"Autor\">\r\n\
         \x20     <LogonType>InteractiveToken</LogonType>\r\n\
         \x20     <RunLevel>LeastPrivilege</RunLevel>\r\n\
         \x20   </Principal>\r\n\
         \x20 </Principals>\r\n\
         \x20 <Settings>\r\n\
         \x20   <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>\r\n\
         \x20   <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\r\n\
         \x20   <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>\r\n\
         \x20   <StartWhenAvailable>true</StartWhenAvailable>\r\n\
         \x20   <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>\r\n\
         \x20   <Priority>7</Priority>\r\n\
         \x20 </Settings>\r\n\
         \x20 <Actions Context=\"Autor\">\r\n\
         \x20   <Exec>\r\n\
         \x20     <Command>\"{exe}\"</Command>\r\n\
         \x20     <Arguments>programar ejecutar {id}</Arguments>\r\n\
         \x20   </Exec>\r\n\
         \x20 </Actions>\r\n\
         </Task>\r\n",
        nombre = xml(&t.nombre),
        horario = xml(&t.horario.texto()),
        id = t.id,
        disparadores = t.horario.windows().replace('\n', "\r\n"),
        exe = xml(&e.ejecutable.to_string_lossy()),
    )
}

/// UTF-16 LE con BOM: lo que `schtasks /XML` lee sin problemas.
fn utf16(t: &str) -> Vec<u8> {
    let mut v = vec![0xFF, 0xFE];
    for u in t.encode_utf16() {
        v.extend_from_slice(&u.to_le_bytes());
    }
    v
}

fn registrar_windows(
    t: &TareaProgramada,
    e: &EntornoProgramador,
    o: &dyn Ordenes,
) -> Result<(), Error> {
    fs::create_dir_all(&e.temporal).map_err(|err| Error::io(&e.temporal, err))?;
    let ruta = e.temporal.join(format!(
        "copyza-programada-{}-{}.xml",
        t.id,
        std::process::id()
    ));
    escribir(&ruta, &utf16(&xml_windows(t, e)))?;
    let r = lanzar(
        o,
        "schtasks",
        &[
            s("/Create"),
            s("/TN"),
            nombre_tarea_windows(&t.id),
            s("/XML"),
            ruta.to_string_lossy().into_owned(),
            s("/F"),
        ],
        None,
    );
    let _ = fs::remove_file(&ruta);
    r.map(|_| ())
}

fn quitar_windows(id: &str, o: &dyn Ordenes) -> Result<(), Error> {
    let nombre = nombre_tarea_windows(id);
    match lanzar(
        o,
        "schtasks",
        &[s("/Delete"), s("/TN"), nombre.clone(), s("/F")],
        None,
    ) {
        Ok(_) => Ok(()),
        Err(err) => {
            // Si ya no existe, bien.
            let existe = o
                .ejecutar("schtasks", &[s("/Query"), s("/TN"), nombre], None)
                .is_ok_and(|r| r.exito);
            if existe { Err(err) } else { Ok(()) }
        }
    }
}

/// Escribe un fichero pequeño con temporal y renombrado.
fn escribir(ruta: &Path, datos: &[u8]) -> Result<(), Error> {
    let temporal = ruta.with_extension("copyza-tmp");
    fs::write(&temporal, datos).map_err(|err| Error::io(&temporal, err))?;
    fs::rename(&temporal, ruta).map_err(|err| {
        let _ = fs::remove_file(&temporal);
        Error::io(ruta, err)
    })
}
