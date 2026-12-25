// SPDX-License-Identifier: GPL-3.0-or-later

//! Copias entre equipos (Fase 5): `copyza cp ORIGEN usuario@host:/ruta`,
//! `copyza cp usuario@host:/ruta DESTINO` y `copyza agent --servir`, el otro
//! lado, que lanza SSH; y con los equipos emparejados, por QUIC,
//! `copyza cp ORIGEN copyza://equipo/ruta` contra `copyza agent --escuchar`
//! (ver [`crate::equipos`]). Diseño en `docs/diseno/fase5.md`.

use std::io::{IsTerminal, Write};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use clap::Args;
use copyza_net::mensaje::{
    Abrir, OpcionesEmisor, OpcionesReceptor, Papel, SiExiste as SiExisteRed,
};
use copyza_net::rutas::{self, Remoto};
use copyza_net::transporte::{Estandar, Proceso, Transporte};
use copyza_net::{ErrorRed, Informe, LadoLocal, Progreso};

use crate::{ArgsCopia, NivelVerificacion, SiExiste, codigos, error_uso, formato, salida};

/// Opciones de las copias entre equipos.
#[derive(Args, Debug)]
#[command(next_help_heading = "Entre equipos (ORIGEN o DESTINO como usuario@host:ruta)")]
pub struct ArgsRed {
    /// Orden para conectar, como el -e de rsync: «ssh -p 2222», «ssh -i ~/.ssh/clave».
    /// Por defecto, ssh
    #[arg(
        long,
        value_name = "ORDEN",
        default_value = "ssh",
        hide_default_value = true
    )]
    ssh: String,

    /// Ruta de copyza en el otro equipo (por defecto, copyza en su PATH)
    #[arg(
        long,
        value_name = "RUTA",
        default_value = "copyza",
        hide_default_value = true
    )]
    copyza_remoto: String,

    /// Compresión zstd de lo que viaja: auto (por defecto; salta lo que ya va
    /// comprimido), no, o un nivel de 1 a 19
    #[arg(long, value_name = "NIVEL", value_parser = compresion_desde_texto)]
    compresion: Option<NivelCompresion>,

    /// Flujos de datos en paralelo con un equipo emparejado (copyza://), de 1 a 16.
    /// Por defecto, 4
    #[arg(long, value_name = "N", default_value_t = 4, hide_default_value = true,
          value_parser = clap::value_parser!(u8).range(1..=16))]
    flujos: u8,

    /// Pruebas y comparativas: habla con un `copyza agent --servir` lanzado aquí
    /// mismo por tuberías, sin SSH (el host de la ruta se ignora)
    #[arg(long, hide = true)]
    agente_local: bool,
}

/// Nivel de zstd pedido (`None`: sin compresión).
#[derive(Debug, Clone, Copy)]
pub struct NivelCompresion(Option<i32>);

fn compresion_desde_texto(texto: &str) -> Result<NivelCompresion, formato::ValorNoValido> {
    match texto {
        "auto" => Ok(NivelCompresion(Some(
            copyza_net::compresion::NIVEL_POR_DEFECTO,
        ))),
        "no" | "0" => Ok(NivelCompresion(None)),
        n => match n.parse::<i32>() {
            Ok(n) if (1..=19).contains(&n) => Ok(NivelCompresion(Some(n))),
            _ => Err(formato::ValorNoValido(
                "se espera auto, no o un nivel de 1 a 19".to_owned(),
            )),
        },
    }
}

/// `true` si alguna ruta es de otro equipo.
pub fn hay_remoto(rutas: &[PathBuf]) -> bool {
    rutas.iter().any(|r| extremo(r).is_some())
}

/// Prefijo con el que se distingue un equipo emparejado de un host de SSH
/// en [`Remoto::destino_ssh`].
const PREFIJO_EQUIPO: &str = copyza_net::rutas::PREFIJO_EQUIPO;

/// Un extremo en otro equipo: por SSH (`usuario@host:ruta`) o emparejado
/// (`copyza://equipo/ruta`). Para el segundo, `destino_ssh` es
/// `copyza://equipo` (así se comparan y se identifican igual) y se guarda
/// cómo llegar.
fn extremo(r: &Path) -> Option<(Remoto, Option<rutas::EnEquipo>)> {
    if let Some(e) = rutas::en_equipo(r) {
        let remoto = Remoto {
            destino_ssh: format!("{PREFIJO_EQUIPO}{}", e.nombre),
            ruta: e.ruta.clone(),
        };
        return Some((remoto, Some(e)));
    }
    rutas::remoto(r).map(|x| (x, None))
}

/// Opciones del agente.
#[derive(Args, Debug)]
#[command(next_help_heading = "Opciones")]
pub struct ArgsAgente {
    /// Atiende una copia por la entrada y la salida estándar (lo lanza copyza por SSH)
    #[arg(long, conflicts_with = "escuchar")]
    servir: bool,

    /// Atiende por QUIC a los equipos emparejados (por defecto, puerto UDP 47017)
    #[arg(long, value_name = "PUERTO", num_args = 0..=1, default_missing_value = "")]
    escuchar: Option<String>,

    /// Con --escuchar: dirección en la que escuchar (por defecto, todas)
    #[arg(long, value_name = "IP", requires = "escuchar")]
    direccion: Option<IpAddr>,

    /// Con --escuchar: carpeta que se comparte (se puede repetir). Por defecto,
    /// las de equipos.json o ~/Copyza. Nada fuera de ellas se lee ni se escribe
    #[arg(long, value_name = "CARPETA", requires = "escuchar")]
    carpeta: Vec<PathBuf>,

    /// Con --escuchar: sin anunciarse en la red por mDNS
    #[arg(long, requires = "escuchar")]
    sin_mdns: bool,

    /// Carpeta de los diarios de la red (por defecto, junto a los del motor)
    #[arg(long, value_name = "CARPETA")]
    diarios: Option<PathBuf>,
}

/// `copyza agent`.
pub fn agente(a: ArgsAgente) -> u8 {
    if let Some(p) = &a.escuchar {
        let puerto = if p.is_empty() {
            None
        } else {
            match p.parse::<u16>() {
                Ok(n) => Some(n),
                Err(_) => return error_uso(&format!("puerto no válido «{p}»")),
            }
        };
        return crate::equipos::escuchar(crate::equipos::Escuchar {
            puerto,
            direccion: a.direccion,
            carpetas: a.carpeta,
            sin_mdns: a.sin_mdns,
            diarios: a.diarios,
        });
    }
    if !a.servir {
        return error_uso(
            "el agente lo lanza copyza por SSH en el otro equipo (copyza agent --servir) o \
             atiende a los equipos emparejados (copyza agent --escuchar)",
        );
    }
    if std::io::stdout().is_terminal() {
        return error_uso(
            "copyza agent --servir habla un protocolo binario por la salida estándar; \
             no se usa desde una terminal",
        );
    }
    // Ctrl+C en la terminal del cliente llega también a este proceso (mismo
    // grupo con el agente local). Se ignora: el agente sale cuando se cierra
    // su entrada, después de anotar lo recibido para reanudar.
    let _ = ctrlc::set_handler(|| {});
    let mut t = Estandar::nuevo();
    match copyza_net::servir(&mut t, a.diarios) {
        Ok(_) => codigos::EXITO,
        Err(e) => {
            let _ = writeln!(std::io::stderr(), "copyza agent: {e}");
            codigos::FALLIDA
        }
    }
}

fn opciones_receptor(a: &ArgsCopia) -> OpcionesReceptor {
    OpcionesReceptor {
        si_existe: match a.si_existe {
            SiExiste::Saltar => SiExisteRed::Saltar,
            SiExiste::Reemplazar => SiExisteRed::Reemplazar,
            SiExiste::MasNuevo => SiExisteRed::MasNuevo,
            SiExiste::Ambos => SiExisteRed::Ambos,
        },
        saltar_identicos: !a.no_saltar_identicos,
        releer: !matches!(a.verificar, NivelVerificacion::Ninguna),
        metadatos: !a.sin_metadatos,
    }
}

fn opciones_emisor(a: &ArgsCopia) -> OpcionesEmisor {
    OpcionesEmisor {
        compresion: a
            .red
            .compresion
            .map_or(Some(copyza_net::compresion::NIVEL_POR_DEFECTO), |n| n.0),
        seguir_enlaces: a.seguir_enlaces,
    }
}

fn bytes_ruta(texto: &str) -> Vec<u8> {
    texto.as_bytes().to_vec()
}

fn absoluta_texto(p: &Path) -> String {
    std::path::absolute(p)
        .unwrap_or_else(|_| p.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

/// `copyza cp` con algún extremo en otro equipo.
pub fn copiar(a: ArgsCopia, mover: bool) -> u8 {
    if mover {
        return error_uso(
            "mover a otro equipo o desde él aún no está disponible: copia con «copyza cp» \
             y borra después",
        );
    }
    let no_disponibles = [
        (a.simular, "--simular"),
        (a.manifiesto.is_some(), "--manifiesto"),
        (a.salida.json, "--json"),
        (a.limite.is_some(), "--limite"),
    ];
    if let Some((_, op)) = no_disponibles.iter().find(|(si, _)| *si) {
        return error_uso(&format!(
            "{op} aún no está disponible en las copias entre equipos"
        ));
    }
    let mut rutas_cli = a.rutas.clone();
    let Some(destino) = rutas_cli.pop() else {
        return error_uso("faltan el origen y el destino");
    };
    let destino_remoto = extremo(&destino);
    let origenes_remotos: Vec<Option<(Remoto, Option<rutas::EnEquipo>)>> =
        rutas_cli.iter().map(|r| extremo(r)).collect();
    // Cómo llegar a un equipo emparejado (None: por SSH).
    let en_equipo: Option<rutas::EnEquipo>;

    let (mut abrir, local, host, descripcion) = match destino_remoto {
        Some((d, eq)) => {
            en_equipo = eq;
            if origenes_remotos.iter().any(Option::is_some) {
                return error_uso(
                    "de un equipo remoto a otro no se puede: uno de los dos extremos tiene que \
                     ser este equipo",
                );
            }
            let origenes: Vec<String> = rutas_cli.iter().map(|o| absoluta_texto(o)).collect();
            let id =
                copyza_net::id_transferencia(&origenes, &format!("{}:{}", d.destino_ssh, d.ruta));
            let dentro = rutas_cli.len() > 1
                || d.ruta.ends_with('/')
                || d.ruta.ends_with('\\')
                // copyza://equipo/ o copyza://equipo/Carpeta: dentro de la carpeta
                // compartida, nunca en su lugar.
                || (en_equipo.is_some() && !d.ruta.trim_end_matches('/').contains('/'));
            let abrir = Abrir {
                id,
                flujos: 0,
                papel: Papel::Receptor {
                    destino: bytes_ruta(&d.ruta),
                    origenes: rutas_cli.len() as u32,
                    dentro,
                    opciones: opciones_receptor(&a),
                },
            };
            let local = LadoLocal::Emisor(copyza_net::emisor::ConfigEmisor {
                origenes: rutas_cli.clone(),
                opciones: opciones_emisor(&a),
                optimizar: !a.avanzadas.sin_optimizar,
            });
            let desc = if en_equipo.is_some() {
                format!("{}/{}", d.destino_ssh, d.ruta)
            } else {
                format!("{}:{}", d.destino_ssh, d.ruta)
            };
            (abrir, local, d.destino_ssh, desc)
        }
        None => {
            let Some(Some((primero, eq))) = origenes_remotos.first().cloned() else {
                return error_uso("ningún extremo es de otro equipo");
            };
            en_equipo = eq;
            if origenes_remotos.iter().any(|o| {
                o.as_ref()
                    .is_none_or(|(o, _)| o.destino_ssh != primero.destino_ssh)
            }) {
                return error_uso(
                    "todos los orígenes tienen que ser del mismo equipo remoto (y ninguno de este)",
                );
            }
            let remotas: Vec<String> = origenes_remotos
                .iter()
                .flatten()
                .map(|(o, _)| o.ruta.clone())
                .collect();
            let claves: Vec<String> = remotas
                .iter()
                .map(|r| format!("{}:{r}", primero.destino_ssh))
                .collect();
            let id = copyza_net::id_transferencia(&claves, &absoluta_texto(&destino));
            let abrir = Abrir {
                id,
                flujos: 0,
                papel: Papel::Emisor {
                    origenes: remotas.iter().map(|r| bytes_ruta(r)).collect(),
                    opciones: opciones_emisor(&a),
                },
            };
            let dentro = remotas.len() > 1 || crate::acaba_en_separador(&destino);
            let local = LadoLocal::Receptor(copyza_net::receptor::ConfigReceptor {
                destino: destino.clone(),
                origenes: remotas.len() as u32,
                dentro,
                opciones: opciones_receptor(&a),
                id,
                carpeta_diario: a.diarios.as_ref().map(|d| d.join("red")),
                // El origen es otro equipo: no se escribe a través de enlaces.
                confinar: true,
            });
            let desc = primero.destino_ssh.clone();
            (abrir, local, primero.destino_ssh, desc)
        }
    };

    let mut transporte: Box<dyn Transporte> = if let Some(e) = &en_equipo {
        abrir.flujos = a.red.flujos;
        match crate::equipos::conectar(e) {
            Ok(c) => Box::new(c),
            Err(e) => {
                fallo(&e);
                return codigos::FALLIDA;
            }
        }
    } else if a.red.agente_local {
        let exe = match std::env::current_exe() {
            Ok(e) => e,
            Err(e) => {
                salida::error_general(&format!("no se encuentra el propio copyza: {e}"));
                return codigos::FALLIDA;
            }
        };
        let mut orden = Command::new(exe);
        orden.args(["agent", "--servir"]);
        match Proceso::lanzar(orden, "el agente local") {
            Ok(p) => Box::new(p),
            Err(e) => {
                salida::error_general(&e.to_string());
                return codigos::FALLIDA;
            }
        }
    } else {
        let mut partes = a.red.ssh.split_whitespace();
        let Some(programa) = partes.next() else {
            return error_uso("--ssh vacío");
        };
        let mut orden = Command::new(programa);
        orden
            .args(partes)
            .arg(&host)
            .arg(&a.red.copyza_remoto)
            .args(["agent", "--servir"]);
        match Proceso::lanzar(orden, format!("ssh {host}")) {
            Ok(p) => Box::new(p),
            Err(e) => {
                salida::error_general(&e.to_string());
                return codigos::FALLIDA;
            }
        }
    };

    let progreso = Arc::new(Progreso::default());
    let parar = Arc::new(AtomicBool::new(false));
    let dibujo = std::io::stderr().is_terminal().then(|| {
        let p = Arc::clone(&progreso);
        let parar = Arc::clone(&parar);
        std::thread::spawn(move || dibujar_progreso(&p, &parar))
    });
    let resultado = copyza_net::cliente(transporte.as_mut(), &abrir, local, progreso);
    parar.store(true, Ordering::Relaxed);
    if let Some(h) = dibujo {
        let _ = h.join();
    }
    let cierre = transporte.cerrar();
    match resultado {
        Ok(inf) => {
            if let Err(e) = cierre {
                salida::error_general(&format!("al cerrar la conexión: {e}"));
            }
            // Decisiones del optimizador del emisor (Fase 6): las de este
            // lado si es el que envía.
            if let Some(ruta) = &a.avanzadas.decisiones
                && let Err(err) = std::fs::write(ruta, inf.ajustes.a_json() + "\n")
            {
                salida::error_general(&format!(
                    "no se pudieron escribir las decisiones en «{}»: {err}",
                    ruta.display()
                ));
            }
            resumen(&inf, &descripcion)
        }
        Err(e) => {
            fallo(&e);
            codigos::FALLIDA
        }
    }
}

fn dibujar_progreso(p: &Progreso, parar: &AtomicBool) {
    let inicio = Instant::now();
    let mut err = std::io::stderr();
    while !parar.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(500));
        let s = inicio.elapsed().as_secs_f64().max(0.001);
        let hechos = Progreso::leer(&p.ficheros_hechos);
        let total = Progreso::leer(&p.ficheros_total);
        let bytes = Progreso::leer(&p.bytes_hechos);
        let bytes_total = Progreso::leer(&p.bytes_total);
        let red = Progreso::leer(&p.bytes_datos);
        let _ = write!(
            err,
            "\r\x1b[K{} de {} ficheros · {} de {} · red {}",
            formato::entero(hechos),
            formato::entero(total),
            formato::bytes(bytes),
            formato::bytes(bytes_total),
            formato::velocidad((red as f64 / s) as u64),
        );
        let _ = err.flush();
    }
    let _ = write!(err, "\r\x1b[K");
}

fn resumen(inf: &Informe, destino: &str) -> u8 {
    let mut err = anstream::stderr().lock();
    let s = inf.duracion.as_secs_f64().max(0.001);
    let _ = writeln!(
        err,
        "{} {} ({}) con {destino} en {:.1} s",
        formato::entero(inf.ficheros),
        formato::plural(inf.ficheros, "fichero", "ficheros"),
        formato::bytes(inf.bytes),
        s
    );
    let _ = writeln!(
        err,
        "  enviados {} ({} por la red, {}), escritos {}",
        formato::bytes(inf.bytes_datos),
        formato::bytes(inf.bytes_datos_en_red),
        formato::velocidad((inf.bytes_datos as f64 / s) as u64),
        formato::entero(inf.escritos),
    );
    if inf.ya_estaban > 0 {
        let _ = writeln!(
            err,
            "  ya estaban: {} ({})",
            formato::entero(inf.ya_estaban),
            formato::bytes(inf.bytes_ya_estaban)
        );
    }
    if inf.copiados_en_destino > 0 {
        let _ = writeln!(
            err,
            "  mismo contenido copiado allí, sin enviarlo: {} ({})",
            formato::entero(inf.copiados_en_destino),
            formato::bytes(inf.bytes_copiados_en_destino)
        );
    }
    if inf.bytes_reanudados > 0 {
        let _ = writeln!(
            err,
            "  no reenviado (recibido antes del corte): {}",
            formato::bytes(inf.bytes_reanudados)
        );
    }
    if inf.bytes_delta > 0 {
        let _ = writeln!(
            err,
            "  no reenviado (ya estaba en la versión anterior): {}",
            formato::bytes(inf.bytes_delta)
        );
    }
    if inf.saltados > 0 {
        let _ = writeln!(
            err,
            "  saltados (existían distintos): {}",
            formato::entero(inf.saltados)
        );
    }
    drop(err);
    for f in &inf.fallidos {
        salida::error_general(&format!("{}: {}", f.ruta, f.mensaje));
    }
    if !inf.fallidos.is_empty() {
        codigos::CON_ERRORES
    } else if inf.saltados > 0 {
        codigos::CON_AVISOS
    } else {
        codigos::EXITO
    }
}

fn fallo(e: &ErrorRed) {
    salida::error_general(&e.to_string());
    if e.reanudable() {
        let mut err = anstream::stderr().lock();
        let _ = writeln!(
            err,
            "Lo recibido se queda en el destino: vuelve a lanzar la misma orden y seguirá \
             donde se quedó."
        );
    }
}
