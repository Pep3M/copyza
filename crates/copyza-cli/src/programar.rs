// SPDX-License-Identifier: GPL-3.0-or-later

//! `copyza programar`: copias programadas (Fase 8, `docs/diseno/fase8.md`
//! §7). Las tareas y su registro en el programador del sistema están en
//! copyza-programar; aquí, las órdenes y la ejecución, que es la de
//! `copyza cp` o la de `copyza espejo --aplicar` con las protecciones de las
//! programadas.

use std::ffi::OsString;
use std::fs::{File, OpenOptions, TryLockError};
use std::io::Write;
use std::path::{Path, PathBuf};

use clap::{Args, FromArgMatches, Subcommand};
use copyza_core::integridad::espejo::{self, Confirmacion, OpcionesEspejo};
use copyza_core::{Motor, Operacion, Resultado};
use copyza_programar::{
    Almacen, Borrados, DecisionEspejo, Ejecucion, EntornoProgramador, Error, Horario,
    OrdenesReales, Plataforma, Registro, ResultadoProgramada, TareaProgramada, Trabajo,
};

use crate::formato::{entero, plural};
use crate::{codigos, salida};

#[derive(Args, Debug)]
pub struct ArgsProgramar {
    #[command(subcommand)]
    accion: Option<Accion>,
}

#[derive(Subcommand, Debug)]
enum Accion {
    /// Guarda una copia (o un espejo) y la registra en el programador del sistema
    #[command(
        name = "añadir",
        visible_aliases = ["anadir", "add"],
        override_usage = "copyza programar añadir (--hora HH:MM [--dias DÍAS] | --cada-horas N) [OPCIONES] cp [OPCIONES DE cp] ORIGEN... DESTINO\n       copyza programar añadir (--hora HH:MM [--dias DÍAS] | --cada-horas N) [--confirmar-borrados] espejo [--comparar] ORIGEN DESTINO",
        after_help = "Ejemplos:\n  copyza programar añadir --hora 03:00 cp --si-existe mas-nuevo ~/Fotos /media/usb/\n  copyza programar añadir --hora 22:30 --dias lun,jue espejo ~/Trabajo /media/copia/Trabajo\n  copyza programar añadir --cada-horas 6 --confirmar-borrados espejo ~/Notas /mnt/nas/Notas\n  copyza programar añadir --hora 02:00 cp ~/Documentos s3://mi-cubo/documentos/"
    )]
    Anadir(ArgsAnadir),
    /// Lista las copias programadas y cómo fue la última ejecución
    #[command(visible_alias = "list")]
    Lista {
        /// Una tarea por línea en JSON (JSON Lines)
        #[arg(long)]
        json: bool,
    },
    /// Quita una copia programada (del programador del sistema y de la lista)
    #[command(visible_alias = "remove")]
    Quitar {
        /// Identificador (o su principio)
        #[arg(value_name = "ID")]
        id: String,
    },
    /// Ejecuta ahora una copia programada (es lo que lanza el programador)
    #[command(visible_alias = "run")]
    Ejecutar {
        /// Identificador (o su principio)
        #[arg(value_name = "ID")]
        id: String,
    },
}

#[derive(Args, Debug)]
struct ArgsAnadir {
    /// Hora, HH:MM (cada día, o los días de --dias)
    #[arg(long, value_name = "HH:MM")]
    hora: Option<String>,

    /// Días de la semana, separados por comas: lun,mar,mie,jue,vie,sab,dom
    #[arg(long, value_name = "DÍAS", requires = "hora")]
    dias: Option<String>,

    /// Cada N horas (de 1 a 24), en punto
    #[arg(long, value_name = "N", conflicts_with_all = ["hora", "dias"])]
    cada_horas: Option<u8>,

    /// Nombre para la lista y las notificaciones
    #[arg(long, value_name = "NOMBRE")]
    nombre: Option<String>,

    /// Solo para espejo: tras ver la lista de lo que sobra hoy en el destino, permite que
    /// cada ejecución lo mueva a la cuarentena. Sin esto, el espejo programado nunca borra.
    /// Aun así, nunca hace nada si el origen está vacío o si se borraría más del 50 %
    #[arg(long)]
    confirmar_borrados: bool,

    /// cp u espejo, con sus opciones y rutas
    #[arg(
        value_name = "ORDEN",
        required = true,
        num_args = 1..,
        trailing_var_arg = true,
        allow_hyphen_values = true,
        help_heading = "Argumentos"
    )]
    orden: Vec<OsString>,
}

pub fn ejecutar(a: ArgsProgramar) -> u8 {
    match a.accion {
        None => lista(false),
        Some(Accion::Lista { json }) => lista(json),
        Some(Accion::Anadir(a)) => anadir(a),
        Some(Accion::Quitar { id }) => quitar(&id),
        Some(Accion::Ejecutar { id }) => ejecutar_tarea(&id),
    }
}

fn almacen() -> Result<Almacen, u8> {
    Almacen::por_defecto().ok_or_else(|| {
        salida::error_general("no se encuentra la carpeta de configuración (¿falta HOME?)");
        codigos::FALLIDA
    })
}

fn entorno() -> Result<EntornoProgramador, u8> {
    let exe = std::env::current_exe().map_err(|e| {
        salida::error_general(&format!("no se sabe dónde está copyza: {e}"));
        codigos::FALLIDA
    })?;
    EntornoProgramador::del_sistema(exe).ok_or_else(|| {
        salida::error_general("no se encuentra la carpeta personal (¿falta HOME?)");
        codigos::FALLIDA
    })
}

fn error(e: &Error) -> u8 {
    salida::error_general(&e.to_string());
    match e {
        Error::NoExiste(_) | Error::Ambiguo(_) | Error::Valor(_) => codigos::USO,
        _ => codigos::FALLIDA,
    }
}

fn texto(o: &OsString) -> Result<String, u8> {
    o.to_str().map(str::to_owned).ok_or_else(|| {
        crate::error_uso(&format!(
            "«{}» no es texto válido: las copias programadas solo admiten rutas en UTF-8",
            o.to_string_lossy()
        ))
    })
}

/// Una ruta local (no `s3://`, ni `usuario@host:`, ni `copyza://`).
fn es_local(r: &str) -> bool {
    !r.starts_with("s3://") && !crate::remoto::hay_remoto(&[PathBuf::from(r)])
}

fn absoluta(r: &str) -> String {
    if es_local(r) {
        std::path::absolute(r).map_or_else(|_| r.to_owned(), |p| p.to_string_lossy().into_owned())
    } else {
        r.to_owned()
    }
}

/// La carpeta existente más cercana a `p` (ella misma, o el primer padre
/// que exista).
#[cfg(unix)]
fn existente(p: &Path) -> Option<&Path> {
    p.ancestors()
        .find(|a| !a.as_os_str().is_empty() && a.exists())
}

/// Si la ruta (o lo más cercano que exista) está en otro volumen que `/`.
fn fuera_de_la_raiz(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let dev = |q: &Path| std::fs::metadata(q).map(|m| m.dev()).ok();
        match (existente(p).and_then(dev), dev(Path::new("/"))) {
            (Some(a), Some(b)) => a != b,
            _ => false,
        }
    }
    #[cfg(not(unix))]
    {
        let _ = p;
        false
    }
}

/// Comprueba que el destino local de una tarea está disponible: que existe
/// (o su carpeta, si se copia como un nombre nuevo) y que, si al crearla
/// estaba en otro volumen que la raíz, lo sigue estando.
fn destino_disponible(t: &TareaProgramada) -> Result<(), String> {
    let d = t.trabajo.destino();
    if !es_local(d) {
        return Ok(());
    }
    let p = Path::new(d);
    let hay = p.exists() || p.parent().is_some_and(Path::is_dir);
    if !hay {
        return Err(format!(
            "el destino «{d}» no está disponible (¿disco desconectado?): no se ha hecho nada"
        ));
    }
    if t.destino_fuera_de_la_raiz && !fuera_de_la_raiz(p) {
        return Err(format!(
            "el destino «{d}» está ahora en el disco del sistema, no en el suyo (¿disco sin \
             montar?): no se ha hecho nada"
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------- añadir

fn anadir(a: ArgsAnadir) -> u8 {
    let horario = match Horario::desde_opciones(a.hora.as_deref(), a.dias.as_deref(), a.cada_horas)
    {
        Ok(h) => h,
        Err(e) => return error(&e),
    };
    let mut args = Vec::with_capacity(a.orden.len());
    for o in &a.orden {
        match texto(o) {
            Ok(t) => args.push(t),
            Err(c) => return c,
        }
    }
    let (trabajo, nombre_defecto) = match args.first().map(String::as_str) {
        Some("cp") => match trabajo_copia(&args[1..], a.confirmar_borrados) {
            Ok(t) => t,
            Err(c) => return c,
        },
        Some("espejo") => match trabajo_espejo(&args[1..], a.confirmar_borrados) {
            Ok(t) => t,
            Err(c) => return c,
        },
        Some("mv") => {
            return crate::error_uso(
                "no se programan movimientos: borran el origen sin que nadie lo vea. Programa una \
                 copia (cp) o un espejo",
            );
        }
        _ => return crate::error_uso("después de las opciones va «cp …» o «espejo …»"),
    };
    let destino = trabajo.destino().to_owned();
    if es_local(&destino) {
        let p = Path::new(&destino);
        if !(p.exists() || p.parent().is_some_and(Path::is_dir)) {
            return crate::error_uso(&format!(
                "el destino «{destino}» no existe: conéctalo o créalo antes de programar la copia"
            ));
        }
    }
    let Ok(almacen) = almacen() else {
        return codigos::FALLIDA;
    };
    let Ok(entorno) = entorno() else {
        return codigos::FALLIDA;
    };
    let ordenes = OrdenesReales;
    let resultado = almacen.modificar(|tareas| {
        let mut t = TareaProgramada {
            id: copyza_programar::id_nuevo(tareas),
            nombre: a.nombre.clone().unwrap_or_else(|| nombre_defecto.clone()),
            horario: horario.clone(),
            trabajo: trabajo.clone(),
            creada_ms: copyza_programar::ahora_ms(),
            registro: Registro::Ninguno,
            destino_fuera_de_la_raiz: es_local(&destino) && fuera_de_la_raiz(Path::new(&destino)),
            ultima: None,
        };
        t.registro = copyza_programar::registrar(Plataforma::actual(), &t, &entorno, &ordenes)?;
        tareas.push(t.clone());
        Ok(t)
    });
    match resultado {
        Ok(t) => {
            let mut err = anstream::stderr();
            let _ = writeln!(
                err,
                "Programada {}: {} ({}), {}.",
                t.id,
                t.nombre,
                t.trabajo.texto(),
                t.horario.texto()
            );
            let _ = match t.registro {
                Registro::Ninguno => writeln!(
                    err,
                    "No se ha registrado en el programador del sistema (COPYZA_PROGRAMADOR=ninguno): \
                     lánzala con «copyza programar ejecutar {}».",
                    t.id
                ),
                Registro::Systemd => writeln!(
                    err,
                    "Registrada en systemd (temporizador {}.timer). Solo corre con la sesión \
                     iniciada, salvo con «loginctl enable-linger».",
                    copyza_programar::sistema::nombre_unidad(&t.id)
                ),
                r => writeln!(err, "Registrada en {}.", r.texto()),
            };
            codigos::EXITO
        }
        Err(e) => error(&e),
    }
}

fn nombre_de(r: &str) -> String {
    Path::new(r.trim_end_matches(['/', '\\']))
        .file_name()
        .map_or_else(|| r.to_owned(), |n| n.to_string_lossy().into_owned())
}

/// Comprueba las opciones de `cp` con el mismo analizador que `copyza cp` y
/// separa las rutas (que se guardan absolutas) del resto.
fn trabajo_copia(args: &[String], confirmar: bool) -> Result<(Trabajo, String), u8> {
    if confirmar {
        return Err(crate::error_uso(
            "--confirmar-borrados es para los espejos: una copia no borra nada",
        ));
    }
    let mut argv = vec!["copyza".to_owned(), "cp".to_owned()];
    argv.extend(args.iter().cloned());
    let m = match crate::comando().try_get_matches_from(&argv) {
        Ok(m) => m,
        Err(e) => return Err(crate::error_de_uso(&e)),
    };
    let Some(cp) = m.subcommand_matches("cp") else {
        return Err(crate::error_uso("falta «cp»"));
    };
    for (id, opcion) in [
        ("simular", "--simular"),
        ("json", "--json"),
        ("rescate", "--rescate"),
    ] {
        if cp.try_get_one::<bool>(id).ok().flatten().copied() == Some(true) {
            return Err(crate::error_uso(&format!(
                "{opcion} no tiene sentido en una copia programada"
            )));
        }
    }
    // Los índices de clap no cuentan el nombre del programa: el de
    // `argv[i]` es `i - 1`.
    let indices: Vec<usize> = cp
        .indices_of("rutas")
        .map(Iterator::collect)
        .unwrap_or_default();
    let mut rutas = Vec::new();
    let mut opciones = Vec::new();
    for (i, a) in argv.iter().enumerate().skip(2) {
        if indices.contains(&(i - 1)) {
            rutas.push(absoluta(a));
        } else if a != "--" {
            opciones.push(a.clone());
        }
    }
    let Some(destino) = rutas.pop() else {
        return Err(crate::error_uso("faltan el origen y el destino"));
    };
    if rutas.is_empty() {
        return Err(crate::error_uso("falta el destino"));
    }
    for o in rutas.iter().filter(|o| es_local(o)) {
        if !Path::new(o).exists() {
            return Err(crate::error_uso(&format!("el origen «{o}» no existe")));
        }
    }
    let nombre = match rutas.as_slice() {
        [uno] => format!("{} → {}", nombre_de(uno), destino),
        v => format!("{} orígenes → {}", v.len(), destino),
    };
    Ok((
        Trabajo::Copia {
            origenes: rutas,
            destino,
            opciones,
        },
        nombre,
    ))
}

fn trabajo_espejo(args: &[String], confirmar: bool) -> Result<(Trabajo, String), u8> {
    let mut comparar = false;
    let mut rutas = Vec::new();
    let mut solo_rutas = false;
    for a in args {
        match a.as_str() {
            "--" if !solo_rutas => solo_rutas = true,
            "--comparar" if !solo_rutas => comparar = true,
            "--aplicar"
            | "--confirmar-borrados"
            | "--borrado-masivo"
            | "--sin-borrar"
            | "--json"
                if !solo_rutas =>
            {
                return Err(crate::error_uso(&format!(
                    "{a} no va en un espejo programado: los borrados se confirman con \
                     «copyza programar añadir --confirmar-borrados», y nunca son masivos"
                )));
            }
            o if o.starts_with('-') && !solo_rutas => {
                return Err(crate::error_uso(&format!(
                    "opción desconocida «{o}» para un espejo programado (solo --comparar)"
                )));
            }
            r => rutas.push(absoluta(r)),
        }
    }
    let [origen, destino] = <[String; 2]>::try_from(rutas)
        .map_err(|_| crate::error_uso("un espejo programado lleva ORIGEN y DESTINO"))?;
    if !es_local(&origen) || !es_local(&destino) {
        return Err(crate::error_uso(
            "el espejo programado es entre carpetas de este equipo",
        ));
    }
    // La vista previa obligatoria: el plan de hoy.
    let plan = match espejo::planificar(
        Path::new(&origen),
        Path::new(&destino),
        OpcionesEspejo { comparar },
    ) {
        Ok(p) => p,
        Err(e) => {
            salida::error_general(&e.to_string());
            return Err(codigos::FALLIDA);
        }
    };
    let mut err = anstream::stderr();
    crate::integridad::mostrar_plan(&plan, &mut err);
    let borrados = if confirmar {
        if plan.masivo() {
            return Err(crate::error_uso(
                "hoy se borraría más del 50 % del destino: un espejo programado nunca hace \
                 borrados masivos. Revisa el origen o hazlo a mano con «copyza espejo»",
            ));
        }
        let _ = writeln!(
            err,
            "Confirmado: cada ejecución moverá a la cuarentena lo que sobre en el destino \
             (hoy, {} {}), salvo si el origen está vacío o si es más del 50 %.",
            entero(plan.entradas_a_borrar),
            plural(plan.entradas_a_borrar, "entrada", "entradas")
        );
        Borrados::Confirmados {
            confirmados_ms: copyza_programar::ahora_ms(),
            vistos: plan.entradas_a_borrar,
            huella: plan.huella_borrados.clone(),
        }
    } else {
        if plan.entradas_a_borrar > 0 {
            let _ = writeln!(
                err,
                "Esta tarea no borrará nada: lo que sobra en el destino se queda. Para que lo mueva \
                 a la cuarentena, créala con --confirmar-borrados."
            );
        }
        Borrados::No
    };
    let nombre = format!("Espejo de {} → {}", nombre_de(&origen), destino);
    Ok((
        Trabajo::Espejo {
            origen,
            destino,
            comparar,
            borrados,
        },
        nombre,
    ))
}

// ------------------------------------------------------------ lista, quitar

fn lista(json: bool) -> u8 {
    let Ok(almacen) = almacen() else {
        return codigos::FALLIDA;
    };
    let tareas = match almacen.cargar() {
        Ok(t) => t,
        Err(e) => return error(&e),
    };
    let mut out = std::io::stdout().lock();
    if json {
        for t in &tareas {
            if let Ok(l) = serde_json::to_string(t) {
                let _ = writeln!(out, "{l}");
            }
        }
        return codigos::EXITO;
    }
    if tareas.is_empty() {
        let _ = writeln!(
            out,
            "No hay copias programadas. Para añadir una: copyza programar añadir --help"
        );
        return codigos::EXITO;
    }
    for t in &tareas {
        let _ = writeln!(out, "{}  {}", t.id, t.nombre);
        let _ = writeln!(
            out,
            "          {}, {}",
            t.horario.texto(),
            t.registro.texto()
        );
        let _ = writeln!(out, "          {}", t.trabajo.texto());
        if let Some(u) = &t.ultima {
            let _ = writeln!(out, "          última: {}", u.resumen);
        }
    }
    codigos::EXITO
}

fn quitar(id: &str) -> u8 {
    let Ok(almacen) = almacen() else {
        return codigos::FALLIDA;
    };
    let Ok(entorno) = entorno() else {
        return codigos::FALLIDA;
    };
    let r = almacen.modificar(|tareas| {
        let t = copyza_programar::buscar(tareas, id)?.clone();
        copyza_programar::quitar(t.registro, &t.id, &entorno, &OrdenesReales)?;
        tareas.retain(|x| x.id != t.id);
        Ok(t)
    });
    match r {
        Ok(t) => {
            let _ = writeln!(anstream::stderr(), "Quitada {}: {}.", t.id, t.nombre);
            codigos::EXITO
        }
        Err(e) => error(&e),
    }
}

// ---------------------------------------------------------------- ejecutar

/// Cerrojo de una tarea: dos ejecuciones de la misma a la vez (una lenta y
/// la siguiente) no se pisan.
fn cerrojo(almacen: &Almacen, id: &str) -> Result<Option<File>, String> {
    let ruta = almacen
        .ruta()
        .with_file_name(format!("programada-{id}.cerrojo"));
    let f = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&ruta)
        .map_err(|e| format!("{}: {e}", ruta.display()))?;
    match f.try_lock() {
        Ok(()) => Ok(Some(f)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(format!("{}: {e}", ruta.display())),
    }
}

fn ejecutar_tarea(id: &str) -> u8 {
    let Ok(almacen) = almacen() else {
        return codigos::FALLIDA;
    };
    let t = match almacen
        .cargar()
        .and_then(|v| copyza_programar::buscar(&v, id).cloned())
    {
        Ok(t) => t,
        Err(e) => return error(&e),
    };
    let _cerrojo = match cerrojo(&almacen, &t.id) {
        Ok(Some(c)) => c,
        Ok(None) => {
            salida::error_general(&format!(
                "la copia programada {} ya se está ejecutando",
                t.id
            ));
            return codigos::EXITO;
        }
        Err(m) => {
            salida::error_general(&m);
            return codigos::FALLIDA;
        }
    };
    let inicio_ms = copyza_programar::ahora_ms();
    let _ = writeln!(
        anstream::stderr(),
        "Copia programada {}: {} ({})",
        t.id,
        t.nombre,
        t.trabajo.texto()
    );
    let (resultado, codigo, resumen) = match destino_disponible(&t) {
        Err(m) => (ResultadoProgramada::NoEjecutada, codigos::FALLIDA, m),
        Ok(()) => match &t.trabajo {
            Trabajo::Copia {
                origenes,
                destino,
                opciones,
            } => copia(origenes, destino, opciones),
            Trabajo::Espejo {
                origen,
                destino,
                comparar,
                borrados,
            } => espejo_programado(origen, destino, *comparar, borrados),
        },
    };
    let ejecucion = Ejecucion {
        inicio_ms,
        fin_ms: copyza_programar::ahora_ms(),
        resultado,
        codigo,
        resumen: resumen.clone(),
    };
    let _ = writeln!(anstream::stderr(), "{resumen}");
    if let Err(e) = almacen.modificar(|v| {
        if let Some(x) = v.iter_mut().find(|x| x.id == t.id) {
            x.ultima = Some(ejecucion.clone());
        }
        Ok(())
    }) {
        salida::error_general(&format!("no se pudo anotar el resultado: {e}"));
    }
    crate::notificar::notificar(&t.nombre, &resumen, resultado);
    codigo
}

fn resultado_de_codigo(codigo: u8) -> ResultadoProgramada {
    match codigo {
        codigos::EXITO => ResultadoProgramada::Completada,
        codigos::CON_AVISOS => ResultadoProgramada::ConAvisos,
        codigos::CON_ERRORES => ResultadoProgramada::ConErrores,
        codigos::CANCELADA | codigos::INTERRUMPIDA => ResultadoProgramada::Cancelada,
        _ => ResultadoProgramada::Fallida,
    }
}

fn resumen_de(r: ResultadoProgramada) -> &'static str {
    match r {
        ResultadoProgramada::Completada => "Completada",
        ResultadoProgramada::ConAvisos => "Completada con avisos",
        ResultadoProgramada::ConErrores => "Completada con errores",
        ResultadoProgramada::NoEjecutada => "No ejecutada",
        ResultadoProgramada::Fallida => "Fallida",
        ResultadoProgramada::Cancelada => "Cancelada",
    }
}

fn copia(
    origenes: &[String],
    destino: &str,
    opciones: &[String],
) -> (ResultadoProgramada, u8, String) {
    let mut argv = vec!["copyza".to_owned(), "cp".to_owned()];
    argv.extend(opciones.iter().cloned());
    argv.push("--".to_owned());
    argv.extend(origenes.iter().cloned());
    argv.push(destino.to_owned());
    let cli = match crate::comando()
        .try_get_matches_from(&argv)
        .and_then(|m| crate::Cli::from_arg_matches(&m))
    {
        Ok(c) => c,
        Err(e) => {
            return (
                ResultadoProgramada::Fallida,
                codigos::USO,
                format!("las opciones guardadas ya no son válidas: {}", e.kind()),
            );
        }
    };
    let codigo = match cli.orden {
        crate::OrdenCli::Cp(a) => crate::copiar(a, Operacion::Copiar),
        _ => codigos::USO,
    };
    let r = resultado_de_codigo(codigo);
    (
        r,
        codigo,
        format!("{} (detalles en «copyza historial»).", resumen_de(r)),
    )
}

fn espejo_programado(
    origen: &str,
    destino: &str,
    comparar: bool,
    borrados: &Borrados,
) -> (ResultadoProgramada, u8, String) {
    let plan = match espejo::planificar(
        Path::new(origen),
        Path::new(destino),
        OpcionesEspejo { comparar },
    ) {
        Ok(p) => p,
        // Origen vacío o inexistente, rutas solapadas…: no se hace nada.
        Err(e) => {
            return (
                ResultadoProgramada::NoEjecutada,
                codigos::FALLIDA,
                format!("No se ha hecho nada: {e}"),
            );
        }
    };
    if plan.vacio() {
        return (
            ResultadoProgramada::Completada,
            codigos::EXITO,
            "Nada que hacer: el destino ya es igual que el origen.".to_owned(),
        );
    }
    let (borrar, aviso) =
        match copyza_programar::decidir_espejo(borrados, plan.entradas_a_borrar, plan.masivo()) {
            DecisionEspejo::NoEjecutar(m) => {
                return (ResultadoProgramada::NoEjecutada, codigos::FALLIDA, m);
            }
            DecisionEspejo::Aplicar { borrar, aviso } => (borrar, aviso),
        };
    let confirmacion = Confirmacion {
        borrados: borrar,
        masivo: false,
        sin_borrar: !borrar,
    };
    let mut ejecutar = |tarea: copyza_core::Tarea| {
        crate::senal::vigilar(tarea.mando());
        for _ in tarea.eventos().iter() {}
        tarea.esperar()
    };
    let informe = match espejo::aplicar(
        &plan,
        confirmacion,
        &copyza_core::Opciones::default(),
        &Motor::nuevo(),
        &mut ejecutar,
    ) {
        Ok(i) => i,
        Err(e) => {
            return (
                ResultadoProgramada::Fallida,
                codigos::FALLIDA,
                format!("No se pudo aplicar: {e}"),
            );
        }
    };
    let ficheros: u64 = informe.informes.iter().map(|i| i.ficheros).sum();
    let mut resumen = format!(
        "{} {} copiados o actualizados, {} {} a la cuarentena",
        entero(ficheros),
        plural(ficheros, "fichero", "ficheros"),
        entero(informe.movidos.len() as u64),
        plural(
            informe.movidos.len() as u64,
            "entrada movida",
            "entradas movidas"
        ),
    );
    let errores = informe.errores_copia() + informe.no_movidos.len();
    let cancelada = informe
        .informes
        .iter()
        .any(|i| i.resultado == Resultado::Cancelada);
    let (r, codigo) = if cancelada {
        (ResultadoProgramada::Cancelada, codigos::CANCELADA)
    } else if errores > 0 {
        resumen += &format!(
            "; {} {}",
            entero(errores as u64),
            plural(errores as u64, "error", "errores")
        );
        (ResultadoProgramada::ConErrores, codigos::CON_ERRORES)
    } else if let Some(a) = &aviso {
        resumen += &format!("; {a}");
        (ResultadoProgramada::ConAvisos, codigos::CON_AVISOS)
    } else {
        (ResultadoProgramada::Completada, codigos::EXITO)
    };
    (r, codigo, format!("{}: {resumen}.", resumen_de(r)))
}
