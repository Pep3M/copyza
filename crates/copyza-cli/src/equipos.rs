// SPDX-License-Identifier: GPL-3.0-or-later

//! Equipos emparejados (Fase 5, fase5 §12): `copyza equipos`, el agente que
//! escucha por QUIC (`copyza agent --escuchar`) y la conexión de
//! `copyza cp … copyza://equipo/ruta`.

use std::io::{BufRead, IsTerminal, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use clap::{Args, Subcommand};
use copyza_net::emparejar::{self, Propio, Propuesta};
use copyza_net::equipos::{
    self as red, Equipos, Huella, Identidad, PUERTO_AGENTE, PUERTO_EMPAREJAR, huella_corta,
    huella_hex,
};
use copyza_net::quic::{ALPN_COPIA, ALPN_EMPAREJAR, Admision, ConexionQuic, Escucha, Reactor};
use copyza_net::rutas::EnEquipo;
use copyza_net::{ErrorRed, Politica, descubrir};

use crate::{codigos, error_uso, salida};

/// Conexiones a la vez que atiende el agente.
const MAXIMO_CONEXIONES: usize = 8;

/// Cuánto se busca por mDNS.
const BUSQUEDA: Duration = Duration::from_millis(1500);

/// `copyza equipos`.
#[derive(Args, Debug)]
pub struct ArgsEquipos {
    #[command(subcommand)]
    accion: Option<Accion>,
}

#[derive(Subcommand, Debug)]
enum Accion {
    /// Este equipo y los emparejados (por defecto)
    Lista(ArgsLista),
    /// Empareja este equipo con otro comparando un código de 6 cifras
    Emparejar(ArgsEmparejar),
    /// Olvida un equipo emparejado: ya no podrá conectarse con este
    Olvidar {
        /// Nombre del equipo
        nombre: String,
    },
}

#[derive(Args, Debug, Default)]
struct ArgsLista {
    /// Una línea JSON por equipo (para la interfaz)
    #[arg(long)]
    json: bool,

    /// Busca en la red cuáles están encendidos (mDNS, 1,5 s)
    #[arg(long)]
    en_linea: bool,
}

#[derive(Args, Debug)]
struct ArgsEmparejar {
    /// El otro equipo: su dirección (ip o ip:puerto) o el nombre con el que
    /// se anuncia. Sin nada, el único que esté esperando en la red
    otro: Option<String>,

    /// Espera a que otro equipo inicie el emparejamiento
    #[arg(long)]
    esperar: bool,

    /// Puerto UDP en el que esperar (por defecto, 47018)
    #[arg(long, value_name = "PUERTO", requires = "esperar")]
    puerto: Option<u16>,

    /// Dirección en la que esperar (por defecto, todas)
    #[arg(long, value_name = "IP", requires = "esperar")]
    direccion: Option<IpAddr>,

    /// Habla en líneas JSON y lee la confirmación («s» o «n») de la entrada
    /// estándar (para la interfaz)
    #[arg(long)]
    maquina: bool,

    /// Sin anunciarse ni buscar por mDNS
    #[arg(long)]
    sin_mdns: bool,
}

fn carpeta() -> Result<PathBuf, ErrorRed> {
    red::carpeta_config().ok_or_else(|| {
        ErrorRed::Local("no se encuentra la carpeta de configuración (falta HOME)".into())
    })
}

fn identidad() -> Result<(PathBuf, Identidad), ErrorRed> {
    let c = carpeta()?;
    let id = Identidad::cargar_o_crear(&c)?;
    Ok((c, id))
}

fn mdns(sin: bool) -> bool {
    !sin && !descubrir::apagado()
}

fn fallo(e: &ErrorRed) -> u8 {
    salida::error_general(&e.to_string());
    codigos::FALLIDA
}

/// `copyza equipos …`.
pub fn ejecutar(a: ArgsEquipos) -> u8 {
    let r = match a.accion.unwrap_or(Accion::Lista(ArgsLista::default())) {
        Accion::Lista(l) => lista(&l),
        Accion::Emparejar(e) => return emparejar_orden(&e),
        Accion::Olvidar { nombre } => olvidar(&nombre),
    };
    match r {
        Ok(c) => c,
        Err(e) => fallo(&e),
    }
}

fn lista(a: &ArgsLista) -> Result<u8, ErrorRed> {
    // Sin crear la identidad: listar no deja nada escrito.
    let c = carpeta()?;
    let huella = Identidad::cargar(&c)?.map(|i| i.huella());
    let eq = Equipos::cargar(&c)?;
    let vistos = if a.en_linea && !descubrir::apagado() {
        Some(descubrir::buscar(BUSQUEDA).unwrap_or_default())
    } else {
        None
    };
    let en_linea = |h: &Huella| {
        vistos
            .as_ref()
            .map(|v| v.iter().any(|x| !x.emparejar && x.es(h)))
    };
    let mut out = std::io::stdout().lock();
    if a.json {
        let _ = writeln!(
            out,
            "{}",
            serde_json::json!({
                "este": true,
                "nombre": eq.nombre_propio(),
                "huella": huella.as_ref().map(huella_hex),
                "puerto": eq.puerto_propio(),
            })
        );
        for e in &eq.equipos {
            let _ = writeln!(
                out,
                "{}",
                serde_json::json!({
                    "nombre": e.nombre,
                    "huella": e.huella,
                    "direccion": e.direccion,
                    "en_linea": e.huella().and_then(|h| en_linea(&h)),
                })
            );
        }
        return Ok(codigos::EXITO);
    }
    let _ = writeln!(
        out,
        "Este equipo: {}{}",
        eq.nombre_propio(),
        huella
            .as_ref()
            .map(|h| format!(" ({})", huella_corta(h)))
            .unwrap_or_default()
    );
    if eq.equipos.is_empty() {
        let _ = writeln!(
            out,
            "Sin equipos emparejados. Empareja uno con «copyza equipos emparejar --esperar» \
             en un equipo y «copyza equipos emparejar» en el otro."
        );
    }
    for e in &eq.equipos {
        let estado = match e.huella().and_then(|h| en_linea(&h)) {
            Some(true) => " · en línea",
            Some(false) => " · no visto",
            None => "",
        };
        let corta = e.huella().map(|h| huella_corta(&h)).unwrap_or_default();
        let _ = writeln!(
            out,
            "  {} ({corta}){}{estado}",
            e.nombre,
            e.direccion
                .as_ref()
                .map(|d| format!(" · {d}"))
                .unwrap_or_default()
        );
    }
    Ok(codigos::EXITO)
}

fn olvidar(nombre: &str) -> Result<u8, ErrorRed> {
    let c = carpeta()?;
    let mut eq = Equipos::cargar(&c)?;
    if !eq.olvidar(nombre) {
        return Ok(error_uso(&format!(
            "no hay ningún equipo emparejado «{nombre}»"
        )));
    }
    eq.guardar(&c)?;
    let _ = writeln!(std::io::stdout(), "Olvidado «{nombre}».");
    Ok(codigos::EXITO)
}

/// Cómo se habla con la persona al emparejar.
struct Dialogo {
    maquina: bool,
}

impl Dialogo {
    fn evento(&self, v: &serde_json::Value, texto: &str) {
        let mut out = std::io::stdout().lock();
        if self.maquina {
            let _ = writeln!(out, "{v}");
        } else {
            let _ = writeln!(out, "{texto}");
        }
        let _ = out.flush();
    }

    fn confirmar(&self, p: &Propuesta) -> bool {
        self.evento(
            &serde_json::json!({
                "evento": "codigo",
                "codigo": p.codigo,
                "nombre": p.nombre,
                "huella": huella_hex(&p.huella),
            }),
            &format!(
                "\nEquipo «{}» ({}).\n\n    Código: {}\n\nComprueba que el otro equipo \
                 enseña el mismo código.",
                p.nombre,
                huella_corta(&p.huella),
                p.codigo
            ),
        );
        if !self.maquina {
            let mut out = std::io::stdout().lock();
            let _ = write!(out, "¿Es el mismo? [s/N] ");
            let _ = out.flush();
        }
        let mut linea = String::new();
        if std::io::stdin().lock().read_line(&mut linea).is_err() {
            return false;
        }
        matches!(
            linea.trim().to_lowercase().as_str(),
            "s" | "si" | "sí" | "y" | "yes"
        )
    }
}

fn emparejar_orden(a: &ArgsEmparejar) -> u8 {
    let d = Dialogo { maquina: a.maquina };
    if !a.maquina && !std::io::stdin().is_terminal() {
        return error_uso(
            "emparejar pide confirmar el código en la terminal (o usa --maquina y escribe «s» \
             por la entrada estándar)",
        );
    }
    match emparejar(a, &d) {
        Ok(nombre) => {
            d.evento(
                &serde_json::json!({"evento": "emparejado", "nombre": nombre}),
                &format!(
                    "Emparejado con «{nombre}». Ya puedes copiar con «copyza cp ORIGEN \
                     copyza://{nombre}/»."
                ),
            );
            codigos::EXITO
        }
        Err(e) => {
            if a.maquina {
                d.evento(
                    &serde_json::json!({"evento": "error", "mensaje": e.to_string()}),
                    "",
                );
                codigos::FALLIDA
            } else {
                fallo(&e)
            }
        }
    }
}

fn emparejar(a: &ArgsEmparejar, d: &Dialogo) -> Result<String, ErrorRed> {
    let (c, id) = identidad()?;
    let eq = Equipos::cargar(&c)?;
    let propio = Propio {
        nombre: eq.nombre_propio(),
        puerto: eq.puerto_propio(),
    };
    let reactor = Reactor::nuevo()?;
    let mut confirmar = |p: &Propuesta| d.confirmar(p);
    let propuesta = if a.esperar {
        let ip = a.direccion.unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
        let dir = SocketAddr::new(ip, a.puerto.unwrap_or(PUERTO_EMPAREJAR));
        let escucha = Escucha::nueva(&reactor, dir, &id, Admision::Emparejar, ALPN_EMPAREJAR)?;
        let dir = escucha.direccion()?;
        let _anuncio = if mdns(a.sin_mdns) {
            descubrir::Anuncio::nuevo(&propio.nombre, &id.huella(), dir.port(), true).ok()
        } else {
            None
        };
        d.evento(
            &serde_json::json!({
                "evento": "esperando",
                "direccion": dir.to_string(),
                "nombre": propio.nombre,
                "huella": huella_hex(&id.huella()),
            }),
            &format!(
                "Esperando a otro equipo en el puerto {} (UDP). En el otro, ejecuta «copyza \
                 equipos emparejar» (o «copyza equipos emparejar IP_DE_ESTE:{}»).",
                dir.port(),
                dir.port()
            ),
        );
        emparejar::esperar(&escucha, &id, &propio, &mut confirmar)?
    } else {
        let destino = buscar_pareja(a)?;
        emparejar::iniciar(&reactor, destino, &id, &propio, &mut confirmar)?
    };
    // Los dos dijeron que sí: se fija la huella.
    let mut eq = Equipos::cargar(&c)?;
    let nombre = eq.fijar(
        &propuesta.nombre,
        &propuesta.huella,
        Some(propuesta.direccion.to_string()),
    );
    eq.guardar(&c)?;
    Ok(nombre)
}

fn direccion_de(texto: &str, puerto: u16) -> Option<SocketAddr> {
    texto.parse::<SocketAddr>().ok().or_else(|| {
        texto
            .parse::<IpAddr>()
            .ok()
            .map(|ip| SocketAddr::new(ip, puerto))
    })
}

/// A quién se le inicia el emparejamiento.
fn buscar_pareja(a: &ArgsEmparejar) -> Result<SocketAddr, ErrorRed> {
    if let Some(t) = &a.otro
        && let Some(d) = direccion_de(t, PUERTO_EMPAREJAR)
    {
        return Ok(d);
    }
    if !mdns(a.sin_mdns) {
        return Err(ErrorRed::Local(
            "sin mDNS hay que dar la dirección del otro equipo: copyza equipos emparejar \
             IP[:PUERTO]"
                .into(),
        ));
    }
    let vistos: Vec<descubrir::Visto> = descubrir::buscar(Duration::from_secs(3))?
        .into_iter()
        .filter(|v| v.emparejar && !v.direcciones.is_empty())
        .filter(|v| {
            a.otro
                .as_ref()
                .is_none_or(|n| v.nombre.trim_end_matches(" (emparejar)") == n.as_str())
        })
        .collect();
    match vistos.as_slice() {
        [uno] => Ok(uno.direcciones[0]),
        [] => Err(ErrorRed::Local(
            "no hay ningún equipo esperando en la red: ejecuta «copyza equipos emparejar \
             --esperar» en el otro (o da su dirección)"
                .into(),
        )),
        varios => Err(ErrorRed::Local(format!(
            "hay varios equipos esperando ({}): di cuál con «copyza equipos emparejar NOMBRE»",
            varios
                .iter()
                .map(|v| v.nombre.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

/// Conecta con un equipo emparejado para `copyza cp … copyza://equipo/…`.
pub fn conectar(e: &EnEquipo) -> Result<ConexionQuic, ErrorRed> {
    let (c, id) = identidad()?;
    let mut eq = Equipos::cargar(&c)?;
    let Some(equipo) = eq.buscar(&e.nombre).cloned() else {
        return Err(ErrorRed::Local(format!(
            "«{}» no es un equipo emparejado (copyza equipos lista); empareja los dos con \
             «copyza equipos emparejar»",
            e.nombre
        )));
    };
    let huella = equipo
        .huella()
        .ok_or_else(|| ErrorRed::Local(format!("la huella de «{}» está dañada", e.nombre)))?;
    let direccion = if let Some(d) = &e.direccion {
        direccion_de(d, PUERTO_AGENTE)
            .ok_or_else(|| ErrorRed::Local(format!("dirección no válida «{d}»")))?
    } else {
        let vista = if descubrir::apagado() {
            None
        } else {
            descubrir::buscar(BUSQUEDA)
                .ok()
                .and_then(|v| v.into_iter().find(|v| !v.emparejar && v.es(&huella)))
                .and_then(|v| v.direcciones.first().copied())
        };
        match vista {
            Some(d) => {
                // Se recuerda para la próxima vez (sin mDNS, por ejemplo).
                if equipo.direccion.as_deref() != Some(&d.to_string()) {
                    eq.fijar(&equipo.nombre, &huella, Some(d.to_string()));
                    let _ = eq.guardar(&c);
                }
                d
            }
            None => equipo
                .direccion
                .as_deref()
                .and_then(|d| direccion_de(d, PUERTO_AGENTE))
                .ok_or_else(|| {
                    ErrorRed::Local(format!(
                        "no se encuentra «{}» en la red: ¿está encendido y con «copyza agent \
                         --escuchar»? (o da su dirección: copyza://{}@IP/…)",
                        e.nombre, e.nombre
                    ))
                })?,
        }
    };
    let reactor = Reactor::nuevo()?;
    ConexionQuic::conectar(
        &reactor,
        direccion,
        &id,
        Some(huella),
        ALPN_COPIA,
        format!("«{}» ({direccion})", e.nombre),
    )
}

/// Opciones de `copyza agent --escuchar`.
#[derive(Debug, Clone)]
pub struct Escuchar {
    pub puerto: Option<u16>,
    pub direccion: Option<IpAddr>,
    pub carpetas: Vec<PathBuf>,
    pub sin_mdns: bool,
    pub diarios: Option<PathBuf>,
}

/// `copyza agent --escuchar`: atiende copias de los equipos emparejados.
pub fn escuchar(a: Escuchar) -> u8 {
    match escuchar_sin_codigo(a) {
        Ok(()) => codigos::EXITO,
        Err(e) => fallo(&e),
    }
}

fn escuchar_sin_codigo(a: Escuchar) -> Result<(), ErrorRed> {
    let (c, id) = identidad()?;
    let eq = Equipos::cargar(&c)?;
    let raices = if a.carpetas.is_empty() {
        let r = eq.raices();
        // La carpeta por defecto (~/Copyza) se crea la primera vez.
        if eq.carpetas.is_empty()
            && let Some(p) = r.first()
        {
            let _ = std::fs::create_dir_all(&p.ruta);
        }
        r
    } else {
        let mut v = Vec::new();
        for p in &a.carpetas {
            let p = std::path::absolute(p).unwrap_or_else(|_| p.clone());
            if !p.is_dir() {
                return Err(ErrorRed::Local(format!(
                    "«{}» no es una carpeta",
                    p.display()
                )));
            }
            v.push(p);
        }
        red::raices_de(&v)
    };
    if raices.is_empty() {
        return Err(ErrorRed::Local(
            "no hay ninguna carpeta que compartir".into(),
        ));
    }
    let reactor = Reactor::nuevo()?;
    let carpeta_admision = c.clone();
    // Se relee equipos.json en cada saludo: olvidar o emparejar un equipo
    // vale para la siguiente conexión sin reiniciar el agente.
    let admision = Admision::Fijadas(Arc::new(move |h: &Huella| {
        Equipos::cargar(&carpeta_admision).is_ok_and(|e| e.por_huella(h).is_some())
    }));
    let ip = a.direccion.unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    let dir = SocketAddr::new(ip, a.puerto.unwrap_or_else(|| eq.puerto_propio()));
    let escucha = Escucha::nueva(&reactor, dir, &id, admision, ALPN_COPIA)?;
    let dir = escucha.direccion()?;
    let _anuncio = if mdns(a.sin_mdns) {
        match descubrir::Anuncio::nuevo(&eq.nombre_propio(), &id.huella(), dir.port(), false) {
            Ok(an) => Some(an),
            Err(e) => {
                salida::error_general(&format!("sin anuncio en la red: {e}"));
                None
            }
        }
    } else {
        None
    };
    {
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "copyza agent: escuchando en {dir}");
        for r in &raices {
            let _ = writeln!(out, "  comparte «{}»: {}", r.nombre, r.ruta.display());
        }
        let _ = out.flush();
    }
    let politica = Arc::new(Politica {
        carpeta_diario: a.diarios.clone(),
        raices: Some(raices),
    });
    let activas = Arc::new(AtomicUsize::new(0));
    while let Some(r) = escucha.aceptar() {
        let mut conexion = match r {
            Ok(c) => c,
            Err(e) => {
                salida::error_general(&e.to_string());
                continue;
            }
        };
        if activas.load(Ordering::Relaxed) >= MAXIMO_CONEXIONES {
            salida::error_general("demasiadas conexiones a la vez; se rechaza una");
            continue;
        }
        let quien = conexion
            .huella_del_otro()
            .and_then(|h| {
                Equipos::cargar(&c)
                    .ok()
                    .and_then(|e| e.por_huella(&h).map(|x| x.nombre.clone()))
            })
            .unwrap_or_else(|| "?".into());
        let desde = conexion.direccion_del_otro();
        let politica = Arc::clone(&politica);
        let activa = Arc::clone(&activas);
        activas.fetch_add(1, Ordering::Relaxed);
        let lanzado = std::thread::Builder::new()
            .name("agente-conexion".into())
            .spawn(move || {
                let r = copyza_net::servir_con(&mut conexion, &politica);
                let _ = copyza_net::transporte::Transporte::cerrar(&mut conexion);
                activa.fetch_sub(1, Ordering::Relaxed);
                let mut err = std::io::stderr().lock();
                let _ = match r {
                    Ok(i) => writeln!(
                        err,
                        "copyza agent: «{quien}» ({desde}): {} ficheros, {} bytes",
                        i.ficheros, i.bytes
                    ),
                    Err(e) => writeln!(err, "copyza agent: «{quien}» ({desde}): {e}"),
                };
            });
        if lanzado.is_err() {
            activas.fetch_sub(1, Ordering::Relaxed);
        }
    }
    Ok(())
}
