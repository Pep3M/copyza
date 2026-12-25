// SPDX-License-Identifier: GPL-3.0-or-later

//! Fase 8, primera parte (`docs/diseno/fase8.md`): `copyza manifiesto`,
//! `copyza reparar`, `copyza espejo`, `copyza cp --rescate` y los ficheros
//! que sobran en `copyza verify --manifiesto`.

use std::io::Write;
use std::path::{Path, PathBuf};

use clap::{Args, ValueEnum};
use copyza_core::integridad::espejo::{self, Confirmacion, OpcionesEspejo, PlanEspejo};
use copyza_core::integridad::manifiesto::{self as man, OpcionesManifiesto};
use copyza_core::integridad::recuperacion::{self, OpcionesReparar};
use copyza_core::integridad::rescate::{self, OpcionesRescate, ResultadoFichero};
use copyza_core::integridad::{ErrorIntegridad, TipoArbol};
use copyza_core::{Algoritmo, Motor, Resultado, RutaEvento};

use crate::formato::{bytes, entero, plural};
use crate::{codigos, salida};

/// Máximo de entradas que se listan en la salida humana (el resto se cuenta).
const MAX_LISTA: usize = 50;

#[derive(ValueEnum, Clone, Copy, Debug)]
pub enum AlgoritmoManifiesto {
    /// BLAKE3 (por defecto; como b3sum)
    Blake3,
    /// SHA-256 (como sha256sum)
    Sha256,
}

// ------------------------------------------------------------- manifiesto

#[derive(Args, Debug)]
#[command(next_help_heading = "Opciones")]
pub struct ArgsManifiesto {
    /// Carpeta de la que se hace el manifiesto
    #[arg(value_name = "CARPETA", help_heading = "Argumentos")]
    carpeta: PathBuf,

    /// Fichero del manifiesto (.blake3 o .sha256)
    #[arg(short = 'o', long = "salida", value_name = "FICHERO")]
    salida: PathBuf,

    /// Hash: blake3 o sha256 (por defecto, según la extensión de -o: .sha256 o blake3)
    #[arg(
        long,
        value_enum,
        value_name = "ALGORITMO",
        hide_possible_values = true
    )]
    algoritmo: Option<AlgoritmoManifiesto>,

    /// Escribe también un registro de recuperación (FICHERO.copyza-rec) con este
    /// porcentaje de redundancia, de 1 a 100, para reparar bloques dañados con
    /// «copyza reparar»
    #[arg(long, value_name = "PCT", value_parser = clap::value_parser!(u32).range(1..=100))]
    recuperacion: Option<u32>,

    /// Resultado en JSON en stdout
    #[arg(long)]
    json: bool,
}

pub fn manifiesto(a: ArgsManifiesto) -> u8 {
    let algoritmo = match a.algoritmo {
        Some(AlgoritmoManifiesto::Blake3) => Algoritmo::Blake3,
        Some(AlgoritmoManifiesto::Sha256) => Algoritmo::Sha256,
        None => crate::manifiesto::algoritmo_por_nombre(&a.salida),
    };
    let g = match man::generar(
        &a.carpeta,
        &a.salida,
        OpcionesManifiesto {
            algoritmo,
            recuperacion: a.recuperacion,
        },
    ) {
        Ok(g) => g,
        Err(e) => return fallo(&e),
    };
    if a.json {
        let v = serde_json::json!({
            "v": copyza_core::VERSION_EVENTOS,
            "tipo": "manifiesto",
            "manifiesto": RutaEvento(a.salida.clone()),
            "algoritmo": algoritmo,
            "ficheros": g.ficheros,
            "bytes": g.bytes,
            "omitidos": g.omitidos,
            "recuperacion": g.recuperacion.as_ref().map(|(r, x)| serde_json::json!({
                "registro": RutaEvento(r.clone()),
                "tamano_bloque": x.tamano_bloque,
                "bloques_datos": x.bloques_datos,
                "bloques_paridad": x.bloques_paridad,
                "bytes": x.bytes,
            })),
        });
        println!("{v}");
        return codigos::EXITO;
    }
    let mut err = anstream::stderr().lock();
    let _ = writeln!(
        err,
        "Manifiesto {algoritmo}: {} ({} {}, {})",
        a.salida.display(),
        entero(g.ficheros),
        plural(g.ficheros, "fichero", "ficheros"),
        bytes(g.bytes)
    );
    if g.omitidos > 0 {
        let _ = writeln!(
            err,
            "  {} {} sin contenido propio (enlaces, especiales) no entran",
            entero(g.omitidos),
            plural(g.omitidos, "entrada", "entradas")
        );
    }
    if let Some((r, x)) = &g.recuperacion {
        let _ = writeln!(
            err,
            "Registro de recuperación: {} ({}, {} {} de paridad de {})",
            r.display(),
            bytes(x.bytes),
            entero(x.bloques_paridad),
            plural(x.bloques_paridad, "bloque", "bloques"),
            bytes(x.tamano_bloque)
        );
    }
    codigos::EXITO
}

fn fallo(e: &ErrorIntegridad) -> u8 {
    salida::error_general(&e.to_string());
    match e {
        ErrorIntegridad::Peticion(_) | ErrorIntegridad::Rechazado(_) => codigos::USO,
        _ => codigos::FALLIDA,
    }
}

// ---------------------------------------------- verify --manifiesto: sobrantes

/// Tras `copyza verify --manifiesto M CARPETA`: lista los ficheros de la
/// carpeta que no están en el manifiesto. Son un aviso (código 5 si no había
/// nada peor).
pub fn avisar_sobrantes(
    carpeta: &Path,
    manifiesto: &Path,
    algoritmo: Algoritmo,
    json: bool,
    codigo: u8,
) -> u8 {
    let Ok(entradas) = man::leer(manifiesto, algoritmo) else {
        return codigo;
    };
    let sobran = man::sobrantes(carpeta, manifiesto, &entradas);
    if json {
        let v = serde_json::json!({
            "v": copyza_core::VERSION_EVENTOS,
            "tipo": "sobrantes",
            "ficheros": sobran.iter().cloned().map(RutaEvento).collect::<Vec<_>>(),
        });
        println!("{v}");
    } else if !sobran.is_empty() {
        let mut err = anstream::stderr().lock();
        let _ = writeln!(
            err,
            "Sobran {} {} que no están en el manifiesto:",
            entero(sobran.len() as u64),
            plural(sobran.len() as u64, "fichero", "ficheros")
        );
        for s in sobran.iter().take(MAX_LISTA) {
            let _ = writeln!(err, "  + {}", s.display());
        }
        if sobran.len() > MAX_LISTA {
            let _ = writeln!(err, "  … y {} más", sobran.len() - MAX_LISTA);
        }
    }
    if !sobran.is_empty() && codigo == codigos::EXITO {
        codigos::CON_AVISOS
    } else {
        codigo
    }
}

// ----------------------------------------------------------------- reparar

#[derive(Args, Debug)]
#[command(next_help_heading = "Opciones")]
pub struct ArgsReparar {
    /// Carpeta que se comprueba y repara
    #[arg(value_name = "CARPETA", help_heading = "Argumentos")]
    carpeta: PathBuf,

    /// Manifiesto cuyo registro (FICHERO.copyza-rec) se usa
    #[arg(long, value_name = "FICHERO", required_unless_present = "recuperacion")]
    manifiesto: Option<PathBuf>,

    /// Registro de recuperación (.copyza-rec), si no está junto al manifiesto
    #[arg(long, value_name = "FICHERO")]
    recuperacion: Option<PathBuf>,

    /// Solo comprueba: dice qué está dañado y si se puede reparar, sin escribir nada
    #[arg(long)]
    comprobar: bool,

    /// Informe en JSON en stdout
    #[arg(long)]
    json: bool,
}

pub fn reparar(a: ArgsReparar) -> u8 {
    let registro = match (&a.recuperacion, &a.manifiesto) {
        (Some(r), _) => r.clone(),
        (None, Some(m)) => recuperacion::ruta_registro(m),
        (None, None) => return crate::error_uso("indica --manifiesto o --recuperacion"),
    };
    let informe = match recuperacion::reparar(
        &a.carpeta,
        &registro,
        OpcionesReparar {
            solo_comprobar: a.comprobar,
        },
    ) {
        Ok(i) => i,
        Err(e) => return fallo(&e),
    };
    let pendientes = informe.pendientes();
    if a.json {
        let mut v = serde_json::to_value(&informe).unwrap_or_default();
        v["v"] = copyza_core::VERSION_EVENTOS.into();
        v["tipo"] = "reparacion".into();
        println!("{v}");
    } else {
        let mut err = anstream::stderr().lock();
        let _ = writeln!(
            err,
            "{} {}: {} {}, {} con daños ({} {} de datos dañados{})",
            entero(informe.ficheros),
            plural(informe.ficheros, "fichero", "ficheros"),
            entero(informe.sanos),
            plural(informe.sanos, "sano", "sanos"),
            entero(informe.danados.len() as u64),
            entero(informe.bloques_danados),
            plural(informe.bloques_danados, "bloque", "bloques"),
            if informe.paridad_danada > 0 {
                format!(", {} de paridad", entero(informe.paridad_danada))
            } else {
                String::new()
            }
        );
        for d in informe.danados.iter().take(MAX_LISTA) {
            let estado = if d.reparado {
                "reparado".to_owned()
            } else if a.comprobar && d.reparable {
                "reparable".to_owned()
            } else {
                format!(
                    "SIN REPARAR: {}",
                    d.motivo.as_deref().unwrap_or("no se puede reparar")
                )
            };
            let _ = writeln!(err, "  {}  {estado}", d.ruta);
        }
        if informe.danados.len() > MAX_LISTA {
            let _ = writeln!(err, "  … y {} más", informe.danados.len() - MAX_LISTA);
        }
        if a.comprobar && pendientes > 0 {
            let _ = writeln!(err, "Para reparar: quita --comprobar.");
        }
    }
    if pendientes > 0 {
        codigos::CON_ERRORES
    } else {
        codigos::EXITO
    }
}

// ------------------------------------------------------------------ rescate

#[derive(Args, Debug)]
#[command(next_help_heading = "Disco dañado")]
pub struct ArgsRescate {
    /// Modo disco dañado: lee con bloques cada vez más pequeños ante errores de lectura,
    /// rellena con ceros lo ilegible, lo apunta en el informe y en un mapa (estilo
    /// ddrescue) y nunca sobrescribe lo que ya hay en el destino. Sin verificación
    #[arg(long)]
    pub rescate: bool,

    /// Con --rescate: fichero del mapa de lo perdido (por defecto,
    /// copyza-rescate.mapa en la carpeta de destino)
    #[arg(long, value_name = "FICHERO", requires = "rescate")]
    mapa: Option<PathBuf>,

    /// Con --rescate: pasadas de reintento sobre lo perdido, al final (por defecto 1)
    #[arg(long, value_name = "N", requires = "rescate", default_value_t = 1)]
    reintentos: u32,
}

/// `copyza cp --rescate ORIGEN... DESTINO`. `carpeta` dice si DESTINO es la
/// carpeta donde va cada origen (como en `cp`).
pub fn rescatar(
    a: &ArgsRescate,
    origenes: &[PathBuf],
    destino: &Path,
    carpeta: bool,
    json: bool,
) -> u8 {
    let opciones = OpcionesRescate {
        reintentos: a.reintentos,
        ..OpcionesRescate::default()
    };
    let mapa = a.mapa.clone().unwrap_or_else(|| {
        if carpeta {
            destino.join("copyza-rescate.mapa")
        } else {
            let mut s = destino.as_os_str().to_os_string();
            s.push(".mapa");
            PathBuf::from(s)
        }
    });
    if carpeta && let Err(e) = std::fs::create_dir_all(destino) {
        salida::error_general(&format!("no se pudo crear «{}»: {e}", destino.display()));
        return codigos::FALLIDA;
    }
    let mut total = rescate::InformeRescate::default();
    for o in origenes {
        let d = if carpeta {
            match o.file_name() {
                Some(n) => destino.join(n),
                None => {
                    salida::error_general(&format!("«{}» no tiene nombre", o.display()));
                    return codigos::USO;
                }
            }
        } else {
            destino.to_path_buf()
        };
        match rescate::rescatar(o, &d, None, &opciones, &rescate::abrir_fichero) {
            Ok(i) => {
                total.ficheros.extend(i.ficheros);
                total.carpetas_ilegibles.extend(i.carpetas_ilegibles);
                total.omitidos.extend(i.omitidos);
            }
            Err(e) => return fallo(&e),
        }
    }
    let temporal = {
        let mut s = mapa.as_os_str().to_os_string();
        s.push(".tmp");
        PathBuf::from(s)
    };
    match std::fs::write(&temporal, total.mapa_texto())
        .and_then(|()| std::fs::rename(&temporal, &mapa))
    {
        Ok(()) => total.mapa = Some(RutaEvento(mapa.clone())),
        Err(e) => {
            let _ = std::fs::remove_file(&temporal);
            salida::error_general(&format!(
                "no se pudo escribir el mapa «{}»: {e}",
                mapa.display()
            ));
        }
    }
    let perdidos = total.bytes_perdidos();
    let fallidos = total.no_rescatados() + total.carpetas_ilegibles.len();
    if json {
        let mut v = serde_json::to_value(&total).unwrap_or_default();
        v["v"] = copyza_core::VERSION_EVENTOS.into();
        v["tipo"] = "rescate".into();
        v["bytes_perdidos"] = perdidos.into();
        println!("{v}");
    } else {
        let mut err = anstream::stderr().lock();
        let completos = total.ficheros.len() - total.con_perdidas() - total.no_rescatados();
        let _ = writeln!(
            err,
            "Rescate: {} {} completos, {} con pérdidas ({} perdidos), {} sin rescatar",
            entero(completos as u64),
            plural(completos as u64, "fichero", "ficheros"),
            entero(total.con_perdidas() as u64),
            bytes(perdidos),
            entero(total.no_rescatados() as u64),
        );
        for f in &total.ficheros {
            match &f.resultado {
                ResultadoFichero::Completo => {}
                ResultadoFichero::ConPerdidas { mapa } => {
                    let _ = writeln!(
                        err,
                        "  {}  {} perdidos en {} {}",
                        f.origen,
                        bytes(mapa.bytes_perdidos()),
                        entero(mapa.perdidos.len() as u64),
                        plural(mapa.perdidos.len() as u64, "tramo", "tramos")
                    );
                }
                ResultadoFichero::YaExiste => {
                    let _ = writeln!(err, "  {}  saltado: el destino ya existe", f.origen);
                }
                ResultadoFichero::Fallido { causa } => {
                    let _ = writeln!(err, "  {}  no se pudo: {causa}", f.origen);
                }
            }
        }
        for (c, e) in &total.carpetas_ilegibles {
            let _ = writeln!(err, "  {c}  carpeta ilegible: {e}");
        }
        if let Some(m) = &total.mapa {
            let _ = writeln!(err, "Mapa: {m}");
        }
    }
    if fallidos > 0 || perdidos > 0 {
        codigos::CON_ERRORES
    } else {
        codigos::EXITO
    }
}

// ------------------------------------------------------------------ espejo

#[derive(Args, Debug)]
#[command(next_help_heading = "Opciones")]
pub struct ArgsEspejo {
    /// Carpeta de origen
    #[arg(value_name = "ORIGEN", help_heading = "Argumentos", display_order = 1)]
    origen: PathBuf,

    /// Carpeta que queda igual que el origen
    #[arg(value_name = "DESTINO", help_heading = "Argumentos", display_order = 2)]
    destino: PathBuf,

    /// Hace el plan: copia y actualiza (sin esto, solo se muestra la vista previa)
    #[arg(long)]
    aplicar: bool,

    /// Con --aplicar: mueve a DESTINO/.copyza-cuarentena lo que no está en el origen
    #[arg(long, requires = "aplicar")]
    confirmar_borrados: bool,

    /// Con --confirmar-borrados: aunque se borre más del 50 % del destino
    #[arg(long, requires = "confirmar_borrados")]
    borrado_masivo: bool,

    /// Con --aplicar: copia y actualiza sin borrar nada
    #[arg(long, requires = "aplicar", conflicts_with = "confirmar_borrados")]
    sin_borrar: bool,

    /// Compara el contenido de los ficheros del mismo tamaño (lee los dos lados; sin
    /// esto, tamaño y fecha de modificación)
    #[arg(long)]
    comparar: bool,

    /// Carpeta de los diarios de reanudación de las copias
    #[arg(long, value_name = "CARPETA")]
    diarios: Option<PathBuf>,

    /// Plan e informe en JSON en stdout (y, al aplicar, los eventos del motor)
    #[arg(long)]
    json: bool,
}

pub(crate) fn mostrar_plan(plan: &PlanEspejo, err: &mut dyn Write) {
    let suma = |v: &[espejo::EntradaEspejo]| -> (u64, u64) {
        v.iter()
            .fold((0, 0), |(f, b), e| (f + e.ficheros, b + e.bytes))
    };
    let (fc, bc) = suma(&plan.copiar);
    let (fa, ba) = suma(&plan.actualizar);
    let (fb, bb) = suma(&plan.borrar);
    let _ = writeln!(err, "Espejo de {} en {}", plan.origen, plan.destino);
    let _ = writeln!(
        err,
        "  copiar      {} {} ({})",
        entero(fc),
        plural(fc, "fichero", "ficheros"),
        bytes(bc)
    );
    let _ = writeln!(
        err,
        "  actualizar  {} {} ({})",
        entero(fa),
        plural(fa, "fichero", "ficheros"),
        bytes(ba)
    );
    let _ = writeln!(
        err,
        "  BORRAR      {} {} ({} {}, {}) → a la cuarentena",
        entero(plan.entradas_a_borrar),
        plural(plan.entradas_a_borrar, "entrada", "entradas"),
        entero(fb),
        plural(fb, "fichero", "ficheros"),
        bytes(bb)
    );
    let _ = writeln!(err, "  iguales     {}", entero(plan.iguales));
    if !plan.borrar.is_empty() {
        let _ = writeln!(err, "Se borraría del destino:");
        for b in plan.borrar.iter().take(MAX_LISTA) {
            let que = match b.tipo {
                TipoArbol::Carpeta => format!(
                    "  (carpeta: {} {})",
                    entero(b.ficheros),
                    plural(b.ficheros, "fichero", "ficheros")
                ),
                TipoArbol::Enlace => "  (enlace)".to_owned(),
                _ => String::new(),
            };
            let tipo = if b.motivo == Some(espejo::MotivoBorrado::TipoDistinto) {
                "  (en el origen es de otro tipo)"
            } else {
                ""
            };
            let _ = writeln!(err, "  - {}{que}{tipo}", b.ruta);
        }
        if plan.borrar.len() > MAX_LISTA {
            let _ = writeln!(err, "  … y {} más", plan.borrar.len() - MAX_LISTA);
        }
        if plan.masivo() {
            let _ = writeln!(
                err,
                "ATENCIÓN: es el {:.0} % del destino. ¿Está bien montado el origen?",
                plan.proporcion_borrado() * 100.0
            );
        }
    }
    for (r, m) in plan.omitidos.iter().take(MAX_LISTA) {
        let _ = writeln!(err, "  no se toca {r}: {m}");
    }
    for (r, m) in &plan.errores {
        let _ = writeln!(err, "  ilegible {r}: {m}");
    }
}

pub fn espejo(mut a: ArgsEspejo) -> u8 {
    a.diarios = crate::absoluta(a.diarios.take());
    let plan = match espejo::planificar(
        &a.origen,
        &a.destino,
        OpcionesEspejo {
            comparar: a.comparar,
        },
    ) {
        Ok(p) => p,
        Err(e) => return fallo(&e),
    };
    let mut err = anstream::stderr();
    if a.json {
        let mut v = serde_json::to_value(&plan).unwrap_or_default();
        v["v"] = copyza_core::VERSION_EVENTOS.into();
        v["tipo"] = "plan_espejo".into();
        v["masivo"] = plan.masivo().into();
        println!("{v}");
    } else {
        mostrar_plan(&plan, &mut err);
    }
    if !a.aplicar {
        if !a.json && !plan.vacio() {
            let _ = writeln!(
                err,
                "Vista previa: no se ha cambiado nada. Para hacerlo: --aplicar{}",
                if plan.borrar.is_empty() {
                    ""
                } else if plan.masivo() {
                    " --confirmar-borrados --borrado-masivo (o --sin-borrar)"
                } else {
                    " --confirmar-borrados (o --sin-borrar)"
                }
            );
        }
        return codigos::EXITO;
    }
    if plan.vacio() {
        if !a.json {
            let _ = writeln!(err, "Nada que hacer: el destino ya es igual que el origen.");
        }
        return codigos::EXITO;
    }
    let confirmacion = Confirmacion {
        borrados: a.confirmar_borrados,
        masivo: a.borrado_masivo,
        sin_borrar: a.sin_borrar,
    };
    if let Err(e) = espejo::comprobar_confirmacion(&plan, confirmacion) {
        return fallo(&e);
    }
    let opciones = copyza_core::Opciones {
        carpeta_diarios: a.diarios.clone(),
        ..copyza_core::Opciones::default()
    };
    let json = a.json;
    let mut ejecutar = |tarea: copyza_core::Tarea| {
        crate::senal::vigilar(tarea.mando());
        let mut stdout = std::io::stdout().lock();
        for ev in tarea.eventos().iter() {
            if json && let Ok(l) = ev.a_json() {
                let _ = writeln!(stdout, "{l}");
            }
        }
        tarea.esperar()
    };
    let informe = match espejo::aplicar(
        &plan,
        confirmacion,
        &opciones,
        &Motor::nuevo(),
        &mut ejecutar,
    ) {
        Ok(i) => i,
        Err(e) => return fallo(&e),
    };
    let errores = informe.errores_copia();
    let cancelada = informe
        .informes
        .iter()
        .any(|i| i.resultado == Resultado::Cancelada);
    if json {
        let mut v = serde_json::to_value(&informe).unwrap_or_default();
        v["v"] = copyza_core::VERSION_EVENTOS.into();
        v["tipo"] = "informe_espejo".into();
        println!("{v}");
    } else {
        let ficheros: u64 = informe.informes.iter().map(|i| i.ficheros).sum();
        let b: u64 = informe.informes.iter().map(|i| i.bytes).sum();
        let _ = writeln!(
            err,
            "Hecho: {} {} copiados ({}), {} {} a la cuarentena",
            entero(ficheros),
            plural(ficheros, "fichero", "ficheros"),
            bytes(b),
            entero(informe.movidos.len() as u64),
            plural(
                informe.movidos.len() as u64,
                "entrada movida",
                "entradas movidas"
            ),
        );
        if let Some(q) = &informe.cuarentena {
            let _ = writeln!(
                err,
                "Cuarentena: {q} (para deshacer, mueve de vuelta; para vaciarla, bórrala)"
            );
        }
        for (r, m) in &informe.no_movidos {
            let _ = writeln!(err, "  no se movió {r}: {m}");
        }
        for e in informe.informes.iter().flat_map(|i| &i.errores) {
            let _ = writeln!(err, "  error en {}: {}", e.ruta, e.causa);
        }
    }
    if cancelada {
        codigos::CANCELADA
    } else if errores > 0 || !informe.no_movidos.is_empty() {
        codigos::CON_ERRORES
    } else {
        codigos::EXITO
    }
}
