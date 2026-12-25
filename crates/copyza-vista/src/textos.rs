// SPDX-License-Identifier: GPL-3.0-or-later

//! Catálogo de textos que salen de Rust (no de los `.slint`): estados,
//! estrategia, discos, errores, sugerencias y avisos, en español y en inglés.
//!
//! La interfaz **siempre** compone desde los códigos del motor (`TipoError`,
//! `CodigoSugerencia`, `MotivoEstrategia`, `TipoAviso`…), nunca desde el texto
//! en español que traen algunos eventos: ese texto solo se usa como respaldo
//! para un código que esta versión no conoce (los enums del motor son
//! `#[non_exhaustive]`).
//!
//! La cobertura del inglés la comprueba `tests/idiomas.rs`, con la lista de
//! control [`CONTROL_ESPANOL`].

use copyza_core::{
    Accion, ClaseDisco, CodigoSugerencia, Decision, DiscoFisico, EstadoTarea, Etapa, Fase,
    Limitante, MotivoEstrategia, Operacion, Resultado, ResumenVistaPrevia, TipoAviso, TipoError,
};

use crate::estado::{AvisoVista, EstrategiaVista};
use crate::formato::{self, Idioma};

/// Elige entre el texto en español y en inglés.
fn t(idioma: Idioma, es: &'static str, en: &'static str) -> &'static str {
    match idioma {
        Idioma::Es => es,
        Idioma::En => en,
    }
}

/// Estado de una tarea, para la tarjeta: «Copiando», «En pausa»…
pub fn estado(e: EstadoTarea, op: Option<Operacion>, idioma: Idioma) -> &'static str {
    match e {
        EstadoTarea::EnCurso => match op {
            Some(Operacion::Mover) => t(idioma, "Moviendo", "Moving"),
            Some(Operacion::Verificar) => t(idioma, "Verificando", "Verifying"),
            _ => t(idioma, "Copiando", "Copying"),
        },
        EstadoTarea::Pausada => t(idioma, "En pausa", "Paused"),
        EstadoTarea::SinEspacio => t(
            idioma,
            "En pausa: el destino está lleno",
            "Paused: the destination is full",
        ),
        EstadoTarea::EsperandoDecisiones => t(
            idioma,
            "Esperando tus decisiones",
            "Waiting for your decisions",
        ),
        EstadoTarea::Cancelando => t(idioma, "Cancelando…", "Cancelling…"),
        EstadoTarea::Cancelada => t(idioma, "Cancelada", "Cancelled"),
        EstadoTarea::Terminada => t(idioma, "Terminada", "Finished"),
        EstadoTarea::Fallida => t(idioma, "Fallida", "Failed"),
        EstadoTarea::EnCola => t(idioma, "En cola", "Queued"),
    }
}

/// Fase de la copia.
pub fn fase(f: Fase, idioma: Idioma) -> &'static str {
    match f {
        Fase::Preparando => t(idioma, "Preparando", "Preparing"),
        Fase::Copiando => t(idioma, "Copiando", "Copying"),
        Fase::Verificando => t(idioma, "Verificando", "Verifying"),
        Fase::Terminando => t(idioma, "Terminando", "Finishing"),
    }
}

/// Copiar, mover o verificar.
pub fn operacion(op: Operacion, idioma: Idioma) -> &'static str {
    match op {
        Operacion::Copiar => t(idioma, "Copiar", "Copy"),
        Operacion::Mover => t(idioma, "Mover", "Move"),
        Operacion::Verificar => t(idioma, "Verificar", "Verify"),
    }
}

/// Resultado final.
pub fn resultado(r: Resultado, idioma: Idioma) -> &'static str {
    match r {
        Resultado::Completada => t(idioma, "Completada", "Completed"),
        Resultado::CompletadaConErrores => {
            t(idioma, "Completada con errores", "Completed with errors")
        }
        Resultado::Cancelada => t(idioma, "Cancelada", "Cancelled"),
        Resultado::Fallida => t(idioma, "Fallida", "Failed"),
    }
}

/// Acción de un fichero.
pub fn accion(a: Accion, idioma: Idioma) -> &'static str {
    match a {
        Accion::Renombrar => t(idioma, "Renombrado", "Rename"),
        Accion::Clonar => t(idioma, "Clonado", "Clone"),
        Accion::EnNucleo => t(idioma, "Copia en el núcleo", "Kernel copy"),
        Accion::Flujo => t(idioma, "Lectura única con hash", "Single read with hash"),
        Accion::CrearCarpeta => t(idioma, "Crear carpeta", "Create folder"),
        Accion::CrearEnlace => t(idioma, "Crear enlace", "Create link"),
        Accion::Comparar => t(idioma, "Comparar", "Compare"),
        Accion::SaltarIdentico => t(idioma, "Saltado: idéntico", "Skipped: identical"),
        Accion::SaltarExistente => t(idioma, "Saltado: ya existe", "Skipped: already exists"),
        Accion::SaltarEspecial => t(
            idioma,
            "Saltado: entrada especial",
            "Skipped: special entry",
        ),
        _ => t(idioma, "Otra acción", "Other action"),
    }
}

/// Por qué se eligió una estrategia.
pub fn motivo_estrategia(m: MotivoEstrategia, idioma: Idioma) -> &'static str {
    match (m, idioma) {
        (_, Idioma::Es) => m.texto(),
        (MotivoEstrategia::MismoVolumen, _) => "Same volume: renamed instantly.",
        (MotivoEstrategia::ClonadoDisponible, _) => {
            "Instant clone: the file system shares the data."
        }
        (MotivoEstrategia::ClonadoNoSoportado, _) => {
            "The file system does not support cloning: the data is copied."
        }
        (MotivoEstrategia::SinVerificacion, _) => "No verification: the system kernel copies.",
        (MotivoEstrategia::HaceFaltaHash, _) => "Single read with a BLAKE3 hash to verify.",
        (MotivoEstrategia::VolumenesDistintos, _) => "Different volumes: the data is copied.",
        (MotivoEstrategia::Forzada, _) => "Strategy chosen by the user.",
        (MotivoEstrategia::ForzadaNoPosible, _) => {
            "The forced strategy is not possible here: the data is copied with our own stream."
        }
        (MotivoEstrategia::CopiaEnServidor, _) => {
            "Source and destination on the network: the server copies without sending the data over the network."
        }
        (_, Idioma::En) => "Strategy chosen by the engine.",
    }
}

/// Clase de disco: «NVMe», «USB», «red»…
pub fn clase_disco(c: ClaseDisco, idioma: Idioma) -> &'static str {
    match c {
        ClaseDisco::Nvme => "NVMe",
        ClaseDisco::Ssd => "SSD",
        ClaseDisco::Hdd => "HDD",
        ClaseDisco::Usb => "USB",
        ClaseDisco::Red => t(idioma, "red", "network"),
        ClaseDisco::Memoria => t(idioma, "memoria", "memory"),
        _ => t(idioma, "desconocido", "unknown"),
    }
}

/// Estrategia en una frase para el nivel 2: «Clonado instantáneo: el sistema
/// de ficheros comparte los datos. NVMe → USB, 8 hilos.»
pub fn estrategia(e: &EstrategiaVista, hilos: u32, idioma: Idioma) -> String {
    let mut s = motivo_estrategia(e.motivo, idioma).to_owned();
    let discos = match (e.clase_origen, e.clase_destino) {
        (Some(o), Some(d)) => Some(format!(
            "{} → {}",
            clase_disco(o, idioma),
            clase_disco(d, idioma)
        )),
        _ => None,
    };
    let hilos = (hilos > 0 && !matches!(e.accion, Accion::Renombrar | Accion::Clonar)).then(|| {
        match (hilos, idioma) {
            (1, Idioma::Es) => "1 hilo".to_owned(),
            (1, Idioma::En) => "1 thread".to_owned(),
            (n, Idioma::Es) => format!("{n} hilos"),
            (n, Idioma::En) => format!("{n} threads"),
        }
    });
    let detalle: Vec<String> = discos.into_iter().chain(hilos).collect();
    if !detalle.is_empty() {
        s.push(' ');
        s.push_str(&detalle.join(", "));
        s.push('.');
    }
    s
}

/// Etapa en la que falló un fichero.
pub fn etapa(e: Etapa, idioma: Idioma) -> &'static str {
    match e {
        Etapa::Escaneo => t(idioma, "al listar", "while listing"),
        Etapa::Plan => t(idioma, "al planificar", "while planning"),
        Etapa::Comparacion => t(idioma, "al comparar", "while comparing"),
        Etapa::Copia => t(idioma, "al copiar", "while copying"),
        Etapa::Verificacion => t(idioma, "al verificar", "while verifying"),
        Etapa::Metadatos => t(idioma, "al copiar los metadatos", "while copying metadata"),
        Etapa::Renombrado => t(idioma, "al renombrar", "while renaming"),
        Etapa::BorradoOrigen => t(idioma, "al borrar el origen", "while deleting the source"),
    }
}

/// Tipo de error, en pocas palabras.
pub fn tipo_error(e: TipoError, idioma: Idioma) -> &'static str {
    match e {
        TipoError::NoExiste => t(idioma, "Ya no existe", "No longer exists"),
        TipoError::SinPermiso => t(idioma, "Sin permiso", "Permission denied"),
        TipoError::SinEspacio => t(idioma, "Destino lleno", "Destination full"),
        TipoError::CuotaExcedida => t(idioma, "Cuota agotada", "Quota exceeded"),
        TipoError::EnUso => t(
            idioma,
            "En uso por otro programa",
            "In use by another program",
        ),
        TipoError::Dispositivo => t(idioma, "Error del disco", "Disk error"),
        TipoError::Red => t(idioma, "Error de red", "Network error"),
        TipoError::DemasiadoGrande => t(
            idioma,
            "Demasiado grande para el destino",
            "Too large for the destination",
        ),
        TipoError::NombreInvalido => t(
            idioma,
            "Nombre no válido en el destino",
            "Name not valid on the destination",
        ),
        TipoError::ColisionMayusculas => t(
            idioma,
            "Choca con otro nombre que solo cambia en mayúsculas",
            "Clashes with a name that differs only in case",
        ),
        TipoError::OrigenCambiado => t(
            idioma,
            "Cambió mientras se copiaba",
            "Changed while being copied",
        ),
        TipoError::VerificacionFallida => t(
            idioma,
            "La verificación no coincide",
            "Verification mismatch",
        ),
        TipoError::TipoNoSoportado => t(
            idioma,
            "Tipo de entrada que no se copia",
            "Entry type that is not copied",
        ),
        TipoError::NoSoportado => t(
            idioma,
            "El destino no lo admite",
            "Not supported by the destination",
        ),
        TipoError::YaExiste => t(
            idioma,
            "Ya hay algo de otro tipo con ese nombre",
            "Something of another type has that name",
        ),
        TipoError::Cancelado => t(idioma, "Cancelado", "Cancelled"),
        TipoError::NoImplementado => t(idioma, "Aún no se sabe hacer", "Not supported yet"),
        _ => t(idioma, "Error", "Error"),
    }
}

/// Sugerencia para el usuario, por su código.
pub fn sugerencia(c: CodigoSugerencia, idioma: Idioma) -> &'static str {
    match c {
        CodigoSugerencia::LiberarEspacio => t(
            idioma,
            "Libera espacio en el destino y reanuda la copia.",
            "Free up space on the destination and resume the copy.",
        ),
        CodigoSugerencia::RevisarPermisos => t(
            idioma,
            "Revisa los permisos del origen y del destino.",
            "Check the permissions of the source and the destination.",
        ),
        CodigoSugerencia::CerrarPrograma => t(
            idioma,
            "Cierra el programa que usa el fichero y reintenta.",
            "Close the program using the file and try again.",
        ),
        CodigoSugerencia::ReintentarMasTarde => t(
            idioma,
            "Comprueba la causa y reintenta más tarde.",
            "Check the cause and try again later.",
        ),
        CodigoSugerencia::RevisarDisco => t(
            idioma,
            "Revisa el disco: cable, puerto y estado SMART.",
            "Check the disk: cable, port and SMART status.",
        ),
        CodigoSugerencia::UsarExfatONtfs => t(
            idioma,
            "El destino es FAT32 y no admite ficheros de 4 GiB o más: usa exFAT o NTFS.",
            "The destination is FAT32 and cannot hold files of 4 GiB or more: use exFAT or NTFS.",
        ),
        CodigoSugerencia::RenombrarOrigen => t(
            idioma,
            "Renombra el fichero en el origen con un nombre válido en el destino.",
            "Rename the source file with a name that is valid on the destination.",
        ),
        CodigoSugerencia::AcortarRuta => t(
            idioma,
            "Acorta la ruta o copia a una carpeta menos profunda.",
            "Shorten the path or copy to a shallower folder.",
        ),
        CodigoSugerencia::NoModificarOrigen => t(
            idioma,
            "El fichero cambió durante la copia: ciérralo y vuelve a copiarlo.",
            "The file changed during the copy: close it and copy it again.",
        ),
        CodigoSugerencia::ActivarEnlacesWindows => t(
            idioma,
            "El destino no admite esta operación (en Windows, los enlaces piden el modo de desarrollador o permisos de administrador).",
            "The destination does not support this operation (on Windows, links need developer mode or administrator rights).",
        ),
        CodigoSugerencia::RevisarDestino => t(
            idioma,
            "En el destino ya hay algo de otro tipo con ese nombre: muévelo o bórralo.",
            "The destination already has something of another type with that name: move or delete it.",
        ),
        CodigoSugerencia::Ninguna => "",
        _ => t(
            idioma,
            "Revisa la causa del error y reintenta.",
            "Check the cause of the error and try again.",
        ),
    }
}

/// Aviso, compuesto desde su tipo y, si las trae, sus cifras
/// ([`copyza_core::DatosAviso`]). Si el tipo es de una versión futura del
/// motor, el texto en español del evento (en inglés, una frase genérica).
pub fn aviso(a: &AvisoVista, idioma: Idioma) -> String {
    let d = a.datos.unwrap_or_default();
    let b = |n: u64| formato::bytes(n, idioma);
    let v = |n: u64| formato::velocidad(n, idioma);
    match a.tipo {
        TipoAviso::CaidaVelocidad => {
            let mut s = match (d.velocidad_antes, d.velocidad_despues, idioma) {
                (Some(x), Some(y), Idioma::Es) => format!(
                    "La escritura en el destino bajó de {} a {}: su caché rápida se llenó.",
                    v(x),
                    v(y)
                ),
                (Some(x), Some(y), Idioma::En) => format!(
                    "Writing to the destination dropped from {} to {}: its fast cache filled up.",
                    v(x),
                    v(y)
                ),
                _ => t(
                    idioma,
                    "La escritura en el destino se ha frenado: su caché rápida se llenó.",
                    "Writing to the destination has slowed down: its fast cache filled up.",
                )
                .to_owned(),
            };
            if d.un_hilo == Some(true) {
                s.push(' ');
                s.push_str(t(
                    idioma,
                    "A partir de ahora se copia un fichero cada vez.",
                    "From now on, one file is copied at a time.",
                ));
            }
            s
        }
        TipoAviso::EspacioJusto => match (d.necesario, d.libre, idioma) {
            (Some(n), Some(l), Idioma::Es) => format!(
                "Hay que escribir {} y en el destino quedan {} libres.",
                b(n),
                b(l)
            ),
            (Some(n), Some(l), Idioma::En) => format!(
                "{} must be written and the destination has {} free.",
                b(n),
                b(l)
            ),
            _ => t(
                idioma,
                "Lo que hay que copiar supera el espacio libre del destino.",
                "The data to copy exceeds the free space on the destination.",
            )
            .to_owned(),
        },
        TipoAviso::SincronizacionLenta => {
            let base = t(
                idioma,
                "El disco de destino tarda en guardar los datos (otro programa escribe mucho): se sincroniza fichero a fichero.",
                "The destination disk is slow to save data (another program writes a lot): syncing file by file.",
            );
            match d.duracion_ms {
                Some(ms) => {
                    let dur = formato::duracion_ms(ms, idioma);
                    match idioma {
                        Idioma::Es => format!("{base} Sincronizar tardó {dur}."),
                        Idioma::En => format!("{base} Syncing took {dur}."),
                    }
                }
                None => base.to_owned(),
            }
        }
        TipoAviso::MetadatosParciales => t(
            idioma,
            "No se pudieron copiar algunos metadatos.",
            "Some metadata could not be copied.",
        )
        .to_owned(),
        TipoAviso::VerificacionConCache => t(
            idioma,
            "La verificación tuvo que leer con caché en este sistema de ficheros.",
            "Verification had to read through the cache on this file system.",
        )
        .to_owned(),
        TipoAviso::EntradaEspecialSaltada => t(
            idioma,
            "Se saltó una entrada especial (FIFO, socket o dispositivo).",
            "A special entry (FIFO, socket or device) was skipped.",
        )
        .to_owned(),
        TipoAviso::ReanudacionComparada => t(
            idioma,
            "Al reanudar se comparó un destino sin confirmar.",
            "An unconfirmed destination was compared on resume.",
        )
        .to_owned(),
        TipoAviso::DestinoModificado => t(
            idioma,
            "Alguien cambió un fichero ya copiado: se vuelve a copiar.",
            "Someone changed an already copied file: it is copied again.",
        )
        .to_owned(),
        _ => match idioma {
            Idioma::Es => a.texto.clone(),
            Idioma::En => "Warning from the copy engine.".to_owned(),
        },
    }
}

/// Qué limita la copia (nivel 2, §3.2): «El disco de destino (USB)». Las
/// clases son las de los discos de origen y destino, si se saben.
pub fn limitante(
    l: Limitante,
    origen: Option<ClaseDisco>,
    destino: Option<ClaseDisco>,
    idioma: Idioma,
) -> String {
    let con_clase = |base: &str, c: Option<ClaseDisco>| match c {
        Some(c) => format!("{base} ({})", clase_disco(c, idioma)),
        None => base.to_owned(),
    };
    match l {
        Limitante::Escaneo => t(
            idioma,
            "Aún se están listando los ficheros",
            "Files are still being listed",
        )
        .to_owned(),
        Limitante::DiscoOrigen => {
            con_clase(t(idioma, "El disco de origen", "The source disk"), origen)
        }
        Limitante::DiscoDestino => con_clase(
            t(idioma, "El disco de destino", "The destination disk"),
            destino,
        ),
        Limitante::Cpu => t(
            idioma,
            "La CPU (cálculo del hash)",
            "The CPU (hash calculation)",
        )
        .to_owned(),
        Limitante::Verificacion => t(
            idioma,
            "La verificación del destino",
            "Verifying the destination",
        )
        .to_owned(),
        Limitante::PorFichero if cfg!(windows) => t(
            idioma,
            "Muchos ficheros pequeños: manda el sistema de ficheros o el antivirus",
            "Many small files: the file system or the antivirus sets the pace",
        )
        .to_owned(),
        Limitante::PorFichero => t(
            idioma,
            "Muchos ficheros pequeños: manda el sistema de ficheros",
            "Many small files: the file system sets the pace",
        )
        .to_owned(),
        Limitante::Limite => t(
            idioma,
            "El límite de velocidad que pusiste",
            "The speed limit you set",
        )
        .to_owned(),
        Limitante::Discreto => t(
            idioma,
            "Modo discreto: otro programa usa el disco",
            "Background mode: another program is using the disk",
        )
        .to_owned(),
        Limitante::EnCola => t(
            idioma,
            "Otra copia usa el mismo disco",
            "Another copy is using the same disk",
        )
        .to_owned(),
        _ => t(idioma, "No se sabe", "Unknown").to_owned(),
    }
}

/// Por qué espera una tarea `en_cola`: «Esperando al disco USB (Kingston
/// DataTraveler)», o «Otra copia usa el mismo disco» si no se sabe cuál.
pub fn en_cola(disco: Option<&DiscoFisico>, idioma: Idioma) -> String {
    let Some(d) = disco else {
        return t(
            idioma,
            "Otra copia usa el mismo disco",
            "Another copy is using the same disk",
        )
        .to_owned();
    };
    let clase = clase_disco(d.clase, idioma);
    let modelo = d
        .modelo
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .map(|m| format!(" ({m})"))
        .unwrap_or_default();
    match idioma {
        Idioma::Es => format!("Esperando al disco {clase}{modelo}"),
        Idioma::En => format!("Waiting for the {clase} disk{modelo}"),
    }
}

/// Botón de una decisión de conflicto.
pub fn decision(d: Decision, idioma: Idioma) -> &'static str {
    match d {
        Decision::Saltar => t(idioma, "Saltar", "Skip"),
        Decision::Reemplazar => t(idioma, "Reemplazar", "Replace"),
        Decision::ConservarAmbos => t(idioma, "Conservar ambos", "Keep both"),
        Decision::ReemplazarSiMasNuevo => {
            t(idioma, "Reemplazar si es más nuevo", "Replace if newer")
        }
    }
}

/// Resumen de la vista previa en frases cortas, una por línea: qué se
/// copia, qué se salta, qué choca, si cabe y qué fallaría.
pub fn vista_previa(r: &ResumenVistaPrevia, idioma: Idioma) -> Vec<String> {
    let n = |x: u64| formato::entero(x, idioma);
    let b = |x: u64| formato::bytes(x, idioma);
    let total = r.copiar.total();
    let mut v = Vec::new();
    v.push(match idioma {
        Idioma::Es => format!(
            "Se copian {} ficheros ({}).",
            n(total.ficheros),
            b(total.bytes)
        ),
        Idioma::En => format!(
            "{} files will be copied ({}).",
            n(total.ficheros),
            b(total.bytes)
        ),
    });
    if r.identicos.ficheros > 0 {
        v.push(match (idioma, r.identicos.confirmados) {
            (Idioma::Es, true) => format!(
                "Se saltan {} ficheros idénticos ({}).",
                n(r.identicos.ficheros),
                b(r.identicos.bytes)
            ),
            (Idioma::Es, false) => format!(
                "Se saltarían {} ficheros que parecen idénticos ({}; mismo tamaño y fecha).",
                n(r.identicos.ficheros),
                b(r.identicos.bytes)
            ),
            (Idioma::En, true) => format!(
                "{} identical files will be skipped ({}).",
                n(r.identicos.ficheros),
                b(r.identicos.bytes)
            ),
            (Idioma::En, false) => format!(
                "{} files that look identical would be skipped ({}; same size and date).",
                n(r.identicos.ficheros),
                b(r.identicos.bytes)
            ),
        });
    }
    let choques = r.conflictos.total();
    if choques.ficheros > 0 {
        v.push(match idioma {
            Idioma::Es => format!(
                "{} ficheros ya existen y son distintos.",
                n(choques.ficheros)
            ),
            Idioma::En => format!(
                "{} files already exist and are different.",
                n(choques.ficheros)
            ),
        });
    }
    let e = r.espacio;
    v.push(match (idioma, e.cabe) {
        (Idioma::Es, true) => format!(
            "Cabe: hacen falta {} y hay {} libres.",
            b(e.necesario),
            b(e.libre)
        ),
        (Idioma::Es, false) => format!(
            "No cabe: hacen falta {} y solo hay {} libres.",
            b(e.necesario),
            b(e.libre)
        ),
        (Idioma::En, true) => format!("It fits: {} needed, {} free.", b(e.necesario), b(e.libre)),
        (Idioma::En, false) => format!(
            "It does not fit: {} needed, only {} free.",
            b(e.necesario),
            b(e.libre)
        ),
    });
    if r.problemas.total > 0 {
        v.push(match idioma {
            Idioma::Es => format!("{} ficheros fallarían en el destino.", n(r.problemas.total)),
            Idioma::En => format!(
                "{} files would fail on the destination.",
                n(r.problemas.total)
            ),
        });
    }
    v
}

/// «1 234 de 5 000 ficheros»; mientras el escaneo sigue, «1 234 de al menos
/// 5 000 ficheros».
pub fn ficheros(hechos: u64, total: u64, definitivo: bool, idioma: Idioma) -> String {
    let h = formato::entero(hechos, idioma);
    let tt = formato::entero(total, idioma);
    match (idioma, definitivo, total == 1) {
        (Idioma::Es, true, true) => format!("{h} de {tt} fichero"),
        (Idioma::Es, true, false) => format!("{h} de {tt} ficheros"),
        (Idioma::Es, false, _) => format!("{h} de al menos {tt} ficheros"),
        (Idioma::En, true, true) => format!("{h} of {tt} file"),
        (Idioma::En, true, false) => format!("{h} of {tt} files"),
        (Idioma::En, false, _) => format!("{h} of at least {tt} files"),
    }
}

/// Estado de la verificación (nivel 1): «Verificado 1,2 GB de 3,4 GB».
pub fn verificacion(verificados: u64, hechos: u64, idioma: Idioma) -> String {
    let v = formato::bytes(verificados, idioma);
    let h = formato::bytes(hechos, idioma);
    match idioma {
        Idioma::Es => format!("Verificado {v} de {h}"),
        Idioma::En => format!("Verified {v} of {h}"),
    }
}

// --- K: idiomas ---

/// Lista de control del español (fase3 §7.K): palabras y signos que no
/// pueden aparecer en la interfaz en inglés. La usan los tests de cobertura
/// del catálogo y el recorrido de la ventana en inglés.
pub const CONTROL_ESPANOL: &[&str] = &[
    "copia",
    "copias",
    "copiar",
    "copiando",
    "copiado",
    "fichero",
    "ficheros",
    "carpeta",
    "carpetas",
    "destino",
    "origen",
    "orígenes",
    "cancelar",
    "cancelada",
    "cancelado",
    "pausar",
    "pausa",
    "reanudar",
    "nivel",
    "errores",
    "conflicto",
    "conflictos",
    "decidir",
    "historial",
    "quedan",
    "terminada",
    "terminado",
    "completada",
    "verificación",
    "verificando",
    "velocidad",
    "estrategia",
    "cerrar",
    "abrir",
    "pegar",
    "mover",
    "moviendo",
    "movimiento",
    "saltar",
    "saltado",
    "reemplazar",
    "conservar",
    "ambos",
    "todas",
    "todos",
    "esperando",
    "disco",
    "discos",
    "cola",
    "lleno",
    "libres",
    "minutos",
    "segundos",
    "horas",
    "días",
    "unos",
    "el",
    "la",
    "los",
    "las",
    "del",
    "de",
    "para",
    "una",
    "que",
    "qué",
    "está",
    "más",
    "sin",
    "con",
    "por",
    "en",
    "y",
    "al",
    "se",
    "aún",
    "nada",
    "equipo",
    "salir",
    "volver",
    "buscar",
    "borrar",
    "elegir",
    "añadir",
    "quitar",
    "vista",
    "previa",
    "estado",
    "progreso",
    "detalles",
];

/// Letras y signos que solo usa el español.
pub const SIGNOS_ESPANOL: &[char] = &['á', 'é', 'í', 'ó', 'ú', 'ñ', '¿', '¡', '«', '»'];

/// La primera palabra o signo de [`CONTROL_ESPANOL`] o [`SIGNOS_ESPANOL`]
/// que aparece en `texto` (palabras enteras, sin distinguir mayúsculas), si
/// hay alguna.
pub fn parece_espanol(texto: &str) -> Option<String> {
    let minusculas = texto.to_lowercase();
    if let Some(c) = minusculas.chars().find(|c| SIGNOS_ESPANOL.contains(c)) {
        return Some(c.to_string());
    }
    minusculas
        .split(|c: char| !c.is_alphabetic())
        .find(|p| CONTROL_ESPANOL.contains(p))
        .map(str::to_owned)
}

// --- R3: ventana nueva (pestañas, columna y detalle de cada copia) ---

/// Nombre corto de lo que frenaba la copia, para la franja de la gráfica:
/// «Destino», «Muchos pequeños».
pub fn tramo(l: Limitante, idioma: Idioma) -> &'static str {
    match l {
        Limitante::Escaneo => t(idioma, "Listando", "Listing"),
        Limitante::DiscoOrigen => t(idioma, "Origen", "Source"),
        Limitante::DiscoDestino => t(idioma, "Destino", "Destination"),
        Limitante::Cpu => t(idioma, "CPU", "CPU"),
        Limitante::Verificacion => t(idioma, "Verificación", "Verifying"),
        Limitante::PorFichero => t(idioma, "Muchos pequeños", "Many small files"),
        Limitante::Limite => t(idioma, "Límite", "Speed limit"),
        Limitante::Discreto => t(idioma, "Discreto", "Background"),
        Limitante::EnCola => t(idioma, "En espera", "Waiting"),
        _ => "—",
    }
}

/// Casilla que se resalta en «Origen lee / Por fichero / Destino escribe»:
/// 0 ninguna, 1 el origen, 2 por fichero y 3 el destino.
pub fn casilla_cuello(l: Option<Limitante>) -> i32 {
    match l {
        Some(Limitante::DiscoOrigen) => 1,
        Some(Limitante::PorFichero) => 2,
        Some(Limitante::DiscoDestino) => 3,
        _ => 0,
    }
}

/// Coste de metadatos por fichero: «0,4 ms», «350 µs».
pub fn coste_por_fichero(us: u64, idioma: Idioma) -> String {
    let e = match idioma {
        Idioma::Es => formato::ESPACIO_FIJO,
        Idioma::En => ' ',
    };
    if us < 1000 {
        return format!("{us}{e}µs");
    }
    #[allow(clippy::cast_precision_loss)]
    let ms = us as f64 / 1000.0;
    let n = if ms >= 100.0 {
        format!("{ms:.0}")
    } else {
        format!("{ms:.1}")
    };
    let n = match idioma {
        Idioma::Es => n.replace('.', ","),
        Idioma::En => n,
    };
    format!("{n}{e}ms")
}

/// La frase de debajo del título de la gráfica: qué frena ahora y, si el
/// motor da las capacidades, cuánto da cada lado. «Ahora frena el destino:
/// el disco USB escribe a 185 MB/s y el origen podría dar 410 MB/s.»
pub fn cuello(
    l: Option<Limitante>,
    lectura: Option<u64>,
    escritura: Option<u64>,
    coste_us: Option<u64>,
    clases: (Option<ClaseDisco>, Option<ClaseDisco>),
    idioma: Idioma,
) -> String {
    let v = |x: u64| formato::velocidad(x, idioma);
    let disco = |c: Option<ClaseDisco>| match (c, idioma) {
        (Some(c), Idioma::Es) => format!("el disco {}", clase_disco(c, idioma)),
        (Some(c), Idioma::En) => format!("the {} disk", clase_disco(c, idioma)),
        (None, Idioma::Es) => "el disco".to_owned(),
        (None, Idioma::En) => "the disk".to_owned(),
    };
    let (origen, destino) = clases;
    match (l, idioma) {
        (Some(Limitante::DiscoDestino), _) if escritura.is_some() => {
            let esc = v(escritura.unwrap_or(0));
            match (lectura, idioma) {
                (Some(lec), Idioma::Es) => format!(
                    "Ahora frena el destino: {} escribe a {esc} y el origen podría dar {}.",
                    disco(destino),
                    v(lec)
                ),
                (Some(lec), Idioma::En) => format!(
                    "The destination is holding it back: {} writes at {esc}, and the source could give {}.",
                    disco(destino),
                    v(lec)
                ),
                (None, Idioma::Es) => {
                    format!(
                        "Ahora frena el destino: {} escribe a {esc}.",
                        disco(destino)
                    )
                }
                (None, Idioma::En) => format!(
                    "The destination is holding it back: {} writes at {esc}.",
                    disco(destino)
                ),
            }
        }
        (Some(Limitante::DiscoOrigen), _) if lectura.is_some() => {
            let lec = v(lectura.unwrap_or(0));
            match (escritura, idioma) {
                (Some(esc), Idioma::Es) => format!(
                    "Ahora frena el origen: {} lee a {lec} y el destino podría escribir a {}.",
                    disco(origen),
                    v(esc)
                ),
                (Some(esc), Idioma::En) => format!(
                    "The source is holding it back: {} reads at {lec}, and the destination could write at {}.",
                    disco(origen),
                    v(esc)
                ),
                (None, Idioma::Es) => {
                    format!("Ahora frena el origen: {} lee a {lec}.", disco(origen))
                }
                (None, Idioma::En) => format!(
                    "The source is holding it back: {} reads at {lec}.",
                    disco(origen)
                ),
            }
        }
        (Some(Limitante::PorFichero), Idioma::Es) if coste_us.is_some() => format!(
            "Ahora frenan los ficheros pequeños: cada uno cuesta {} de crear y cerrar.",
            coste_por_fichero(coste_us.unwrap_or(0), idioma)
        ),
        (Some(Limitante::PorFichero), Idioma::En) if coste_us.is_some() => format!(
            "Small files are holding it back: each one takes {} to create and close.",
            coste_por_fichero(coste_us.unwrap_or(0), idioma)
        ),
        (Some(l), Idioma::Es) => format!(
            "Ahora frena: {}.",
            minuscula_inicial(&limitante(l, origen, destino, idioma))
        ),
        (Some(l), Idioma::En) => format!(
            "Holding it back now: {}.",
            minuscula_inicial(&limitante(l, origen, destino, idioma))
        ),
        (None, _) => t(
            idioma,
            "Aún no se sabe qué frena la copia.",
            "It is not known yet what is holding it back.",
        )
        .to_owned(),
    }
}

/// La primera letra en minúscula, salvo siglas («CPU»).
fn minuscula_inicial(s: &str) -> String {
    let mut c = s.chars();
    match (c.next(), c.clone().next()) {
        (Some(p), Some(q)) if !q.is_uppercase() => p.to_lowercase().chain(c).collect(),
        _ => s.to_owned(),
    }
}

/// Etiquetas del eje vertical de la gráfica: la unidad («MB/s» o «GB/s») y
/// el valor de cada línea, de arriba abajo («400», «300»… «0»).
pub fn eje_velocidad(e: &crate::grafico::Escala, idioma: Idioma) -> (String, Vec<String>) {
    let (unidad, div) = if e.tope >= 2_000_000_000 {
        ("GB/s", 1_000_000_000u64)
    } else {
        ("MB/s", 1_000_000u64)
    };
    let decimales = !e.paso.is_multiple_of(div);
    let valores = e
        .valores()
        .into_iter()
        .map(|v| {
            if decimales {
                #[allow(clippy::cast_precision_loss)]
                let x = v as f64 / div as f64;
                let s = format!("{x:.1}");
                match idioma {
                    Idioma::Es => s.replace('.', ","),
                    Idioma::En => s,
                }
            } else {
                formato::entero(v / div, idioma)
            }
        })
        .collect();
    (unidad.to_owned(), valores)
}

/// Bytes hechos de un total: «2,4 GB de 6,8 GB».
pub fn bytes_de(hechos: u64, total: u64, idioma: Idioma) -> String {
    let (h, tt) = (
        formato::bytes(hechos, idioma),
        formato::bytes(total, idioma),
    );
    match idioma {
        Idioma::Es => format!("{h} de {tt}"),
        Idioma::En => format!("{h} of {tt}"),
    }
}

/// Lo que lleva el fichero grande en curso: «2,4 GB / 4,1 GB».
pub fn bytes_fichero(hechos: u64, tamano: u64, idioma: Idioma) -> String {
    format!(
        "{} / {}",
        formato::bytes(hechos, idioma),
        formato::bytes(tamano, idioma)
    )
}

/// Ficheros del grupo de pequeños: «312 de 869».
pub fn grupo(hechos: u64, total: u64, idioma: Idioma) -> String {
    let (h, tt) = (
        formato::entero(hechos, idioma),
        formato::entero(total, idioma),
    );
    match idioma {
        Idioma::Es => format!("{h} de {tt}"),
        Idioma::En => format!("{h} of {tt}"),
    }
}

/// La velocidad de todas las copias juntas, en la barra de pestañas:
/// «520 MB/s en total».
pub fn velocidad_total(bytes_s: u64, idioma: Idioma) -> String {
    let v = formato::velocidad(bytes_s, idioma);
    match idioma {
        Idioma::Es => format!("{v} en total"),
        Idioma::En => format!("{v} overall"),
    }
}

/// De dónde a dónde va una copia: «~/Fotos → /media/USB/Fotos» o, con
/// varios orígenes, «3 orígenes → /media/USB».
pub fn ruta_copia(origenes: &[String], destino: &str, idioma: Idioma) -> String {
    match (origenes, idioma) {
        ([], _) => destino.to_owned(),
        ([uno], _) => format!("{uno} → {destino}"),
        (v, Idioma::Es) => format!("{} orígenes → {destino}", v.len()),
        (v, Idioma::En) => format!("{} sources → {destino}", v.len()),
    }
}

/// El recuadro de una copia en espera de su disco: el motivo y qué hacer.
pub fn en_espera(motivo: &str, idioma: Idioma) -> String {
    match idioma {
        Idioma::Es => format!(
            "{motivo}. Hacerlas a la vez sería más lento para las dos, así que empieza sola cuando el disco quede libre."
        ),
        Idioma::En => format!(
            "{motivo}. Running both at once would be slower for both, so it starts by itself when the disk is free."
        ),
    }
}

/// Lo que dice el lector de pantalla de la gráfica.
pub fn descripcion_grafica(actual: u64, maxima: u64, frase: &str, idioma: Idioma) -> String {
    let (a, m) = (
        formato::velocidad(actual, idioma),
        formato::velocidad(maxima, idioma),
    );
    match idioma {
        Idioma::Es => format!("Velocidad: {a}, máxima en el último minuto {m}. {frase}"),
        Idioma::En => format!("Speed: {a}, peak over the last minute {m}. {frase}"),
    }
}
// --- fin R3 ---

// --- R6: turnos entre copias (fase3-rediseno §2.5) ---

/// La línea de estado de una copia que espera su turno a otra de la
/// aplicación: «En espera: disco ocupado por «Copia a «USB»»» o «En espera
/// por prioridad». `por`, el título de la copia que va antes, si se sabe.
pub fn espera_turno(espera: copyza_core::EsperaTurno, por: Option<&str>, idioma: Idioma) -> String {
    match (espera, por, idioma) {
        (copyza_core::EsperaTurno::DiscoOcupado, Some(p), Idioma::Es) => {
            format!("En espera: disco ocupado por «{p}»")
        }
        (copyza_core::EsperaTurno::DiscoOcupado, Some(p), Idioma::En) => {
            format!("Waiting: disk in use by “{p}”")
        }
        (copyza_core::EsperaTurno::DiscoOcupado, None, _) => t(
            idioma,
            "En espera: disco ocupado por otra copia",
            "Waiting: disk in use by another copy",
        )
        .to_owned(),
        _ => t(idioma, "En espera por prioridad", "On hold by priority").to_owned(),
    }
}

/// El recuadro del detalle de una copia que espera su turno: el motivo y
/// qué puede hacer el usuario.
pub fn espera_turno_detalle(
    espera: copyza_core::EsperaTurno,
    por: Option<&str>,
    idioma: Idioma,
) -> String {
    let otra = match (por, idioma) {
        (Some(p), Idioma::Es) => format!("«{p}»"),
        (Some(p), Idioma::En) => format!("“{p}”"),
        (None, Idioma::Es) => "otra copia".to_owned(),
        (None, Idioma::En) => "another copy".to_owned(),
    };
    match (espera, idioma) {
        (copyza_core::EsperaTurno::DiscoOcupado, Idioma::Es) => format!(
            "En espera: usa el mismo disco que {otra}. Hacerlas a la vez sería más lento para las dos, así que empieza sola cuando termine. Para adelantarla, arrástrala por encima en la columna de copias o pulsa «Empezar ya»."
        ),
        (copyza_core::EsperaTurno::DiscoOcupado, Idioma::En) => format!(
            "Waiting: it uses the same disk as {otra}. Running both at once would be slower for both, so it starts by itself when that one ends. To move it ahead, drag it above in the list or press “Start now”."
        ),
        (_, Idioma::Es) => format!(
            "En espera por prioridad: pusiste delante {otra}, que usa el mismo disco, y esta se pausó al terminar el fichero que llevaba. Sigue sola, sin perder nada, cuando termine. Para que sigan a la vez, pulsa «Empezar ya»."
        ),
        (_, Idioma::En) => format!(
            "On hold by priority: you put {otra} first, which uses the same disk, so this one paused after the file it was on. It goes on by itself, losing nothing, when that one ends. To run both at once, press “Start now”."
        ),
    }
}

// --- fin R6 ---

// --- R5: pestaña Registro (lista, detalle, gráfica de toda la copia y sus pestañas) ---

const MESES_ES: [&str; 12] = [
    "ene", "feb", "mar", "abr", "may", "jun", "jul", "ago", "sep", "oct", "nov", "dic",
];
const MESES_EN: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// El día de una copia en el registro: «Hoy», «Ayer», «20 dic» o, si es de
/// otro año, «20 dic 2025».
pub fn dia_registro(dia: crate::fecha::Local, hoy: crate::fecha::Local, idioma: Idioma) -> String {
    if dia.dias == hoy.dias {
        return t(idioma, "Hoy", "Today").to_owned();
    }
    if dia.dias + 1 == hoy.dias {
        return t(idioma, "Ayer", "Yesterday").to_owned();
    }
    let i = usize::try_from(dia.mes - 1).unwrap_or(0).min(11);
    match (idioma, dia.ano == hoy.ano) {
        (Idioma::Es, true) => format!("{} {}", dia.dia, MESES_ES[i]),
        (Idioma::Es, false) => format!("{} {} {}", dia.dia, MESES_ES[i], dia.ano),
        (Idioma::En, true) => format!("{} {}", MESES_EN[i], dia.dia),
        (Idioma::En, false) => format!("{} {}, {}", MESES_EN[i], dia.dia, dia.ano),
    }
}

/// «11:42».
pub fn hora_minutos(l: crate::fecha::Local) -> String {
    format!("{:02}:{:02}", l.hora, l.minuto)
}

/// «11:42:03».
pub fn hora_segundos(l: crate::fecha::Local) -> String {
    format!("{:02}:{:02}:{:02}", l.hora, l.minuto, l.segundo)
}

/// El resultado en la lista y en la insignia del detalle: «Terminada»,
/// «Terminada con 3 errores», «Cancelada»…
pub fn resultado_registro(r: Resultado, errores: u64, idioma: Idioma) -> String {
    let n = formato::entero(errores, idioma);
    match (r, errores, idioma) {
        (Resultado::Completada, _, _) => t(idioma, "Terminada", "Finished").to_owned(),
        (Resultado::CompletadaConErrores, 0, _) => t(
            idioma,
            "Terminada con ficheros saltados",
            "Finished with skipped files",
        )
        .to_owned(),
        (Resultado::CompletadaConErrores, 1, _) => {
            t(idioma, "Terminada con 1 error", "Finished with 1 error").to_owned()
        }
        (Resultado::CompletadaConErrores, _, Idioma::Es) => format!("Terminada con {n} errores"),
        (Resultado::CompletadaConErrores, _, Idioma::En) => format!("Finished with {n} errors"),
        (Resultado::Cancelada, _, _) => t(idioma, "Cancelada", "Cancelled").to_owned(),
        (Resultado::Fallida, _, _) => t(idioma, "Falló", "Failed").to_owned(),
    }
}

/// Cuándo fue una copia: «Hoy, de 11:42 a 11:51 · 9 min 12 s».
pub fn cuando_registro(
    dia: &str,
    desde: &str,
    hasta: &str,
    duracion: &str,
    idioma: Idioma,
) -> String {
    match idioma {
        Idioma::Es => format!("{dia}, de {desde} a {hasta} · {duracion}"),
        Idioma::En => format!("{dia}, {desde} to {hasta} · {duracion}"),
    }
}

/// Nombre de la primera cifra: «Copiado» o «Movido».
pub fn cifra_llevado(op: Operacion, idioma: Idioma) -> &'static str {
    match op {
        Operacion::Mover => t(idioma, "Movido", "Moved"),
        Operacion::Verificar => t(idioma, "Verificado", "Verified"),
        _ => t(idioma, "Copiado", "Copied"),
    }
}

/// Los nombres de las otras cuatro cifras.
pub fn cifra_ficheros(idioma: Idioma) -> &'static str {
    t(idioma, "Ficheros", "Files")
}

/// Ver [`cifra_ficheros`].
pub fn cifra_media(idioma: Idioma) -> &'static str {
    t(idioma, "Velocidad media", "Average speed")
}

/// Ver [`cifra_ficheros`].
pub fn cifra_pico(idioma: Idioma) -> &'static str {
    t(idioma, "Pico", "Peak")
}

/// Ver [`cifra_ficheros`].
pub fn cifra_verificacion(idioma: Idioma) -> &'static str {
    t(idioma, "Verificación", "Verification")
}

/// Debajo de lo copiado: «214 saltados · 3 saltados por ti», o nada. Los
/// «por ti» son los que el usuario quitó de la cola (R1), aparte de los que
/// saltó Copyza (idénticos, conflictos, especiales).
pub fn saltados(n: u64, por_ti: u64, idioma: Idioma) -> String {
    let x = formato::entero(n, idioma);
    let auto = match (n, idioma) {
        (0, _) => String::new(),
        (1, _) => t(idioma, "1 saltado", "1 skipped").to_owned(),
        (_, Idioma::Es) => format!("{x} saltados"),
        (_, Idioma::En) => format!("{x} skipped"),
    };
    let y = formato::entero(por_ti, idioma);
    let tuyos = match (por_ti, idioma) {
        (0, _) => String::new(),
        (1, _) => t(idioma, "1 saltado por ti", "1 skipped by you").to_owned(),
        (_, Idioma::Es) => format!("{y} saltados por ti"),
        (_, Idioma::En) => format!("{y} skipped by you"),
    };
    match (auto.is_empty(), tuyos.is_empty()) {
        (_, true) => auto,
        (true, false) => tuyos,
        (false, false) => format!("{auto} · {tuyos}"),
    }
}

/// Debajo de los ficheros: «ninguno falló», «3 fallaron».
pub fn fallaron(n: u64, idioma: Idioma) -> String {
    let x = formato::entero(n, idioma);
    match (n, idioma) {
        (0, _) => t(idioma, "ninguno falló", "none failed").to_owned(),
        (1, _) => t(idioma, "1 falló", "1 failed").to_owned(),
        (_, Idioma::Es) => format!("{x} fallaron"),
        (_, Idioma::En) => format!("{x} failed"),
    }
}

/// Debajo de la velocidad media: «en 9 min 12 s».
pub fn en_tiempo(duracion: &str, idioma: Idioma) -> String {
    match idioma {
        Idioma::Es => format!("en {duracion}"),
        Idioma::En => format!("in {duracion}"),
    }
}

/// Debajo del pico: «a los 6:10».
pub fn a_los(reloj: &str, idioma: Idioma) -> String {
    match idioma {
        Idioma::Es => format!("a los {reloj}"),
        Idioma::En => format!("at {reloj}"),
    }
}

/// La cifra de la verificación y lo que va debajo.
pub fn verificacion_registro(
    v: copyza_core::Verificacion,
    verificados: u64,
    idioma: Idioma,
) -> (String, String) {
    match v {
        copyza_core::Verificacion::Ninguna => (
            t(idioma, "Ninguna", "None").to_owned(),
            t(
                idioma,
                "no se releyó el destino",
                "the destination was not reread",
            )
            .to_owned(),
        ),
        copyza_core::Verificacion::Completa => (
            formato::bytes(verificados, idioma),
            t(idioma, "verificación completa", "full verification").to_owned(),
        ),
        _ => (
            formato::bytes(verificados, idioma),
            t(idioma, "releídos y comparados", "reread and compared").to_owned(),
        ),
    }
}

/// La etiqueta de la línea de la media: «media 172 MB/s».
pub fn media_grafica(bytes_s: u64, idioma: Idioma) -> String {
    let v = formato::velocidad(bytes_s, idioma);
    match idioma {
        Idioma::Es => format!("media {v}"),
        Idioma::En => format!("average {v}"),
    }
}

/// La marca de una pausa en la gráfica: «En pausa 1 min 4 s» (en segundos
/// enteros).
pub fn marca_pausa(ms: u64, idioma: Idioma) -> String {
    let d = formato::duracion_s(ms.saturating_add(500) / 1000, idioma);
    match idioma {
        Idioma::Es => format!("En pausa {d}"),
        Idioma::En => format!("Paused {d}"),
    }
}

/// La marca de la cancelación en la gráfica.
pub fn marca_cancelada(idioma: Idioma) -> &'static str {
    t(idioma, "Cancelada", "Cancelled")
}

/// Un porcentaje del reparto de qué frenó: «78 %», o «<1 %».
pub fn porcentaje_reparto(p: f32, idioma: Idioma) -> String {
    let e = match idioma {
        Idioma::Es => formato::ESPACIO_FIJO.to_string(),
        Idioma::En => String::new(),
    };
    if p > 0.0 && p < 1.0 {
        return format!("<1{e}%");
    }
    format!("{:.0}{e}%", p.clamp(0.0, 100.0))
}

/// Lo que dice el lector de pantalla de la gráfica de toda la copia.
pub fn descripcion_registro(
    media: u64,
    pico: u64,
    principal: Option<(Limitante, f32)>,
    idioma: Idioma,
) -> String {
    let (m, p) = (
        formato::velocidad(media, idioma),
        formato::velocidad(pico, idioma),
    );
    let mut s = match idioma {
        Idioma::Es => format!("Velocidad durante toda la copia: media {m}, pico {p}."),
        Idioma::En => format!("Speed over the whole copy: average {m}, peak {p}."),
    };
    if let Some((l, pct)) = principal {
        let nombre = tramo(l, idioma);
        let pct = porcentaje_reparto(pct, idioma);
        match idioma {
            Idioma::Es => s.push_str(&format!(" Lo que más la frenó: {nombre} ({pct}).")),
            Idioma::En => s.push_str(&format!(" What held it back most: {nombre} ({pct}).")),
        }
    }
    s
}

/// Qué conflictos agrupa una fila de la pestaña Decisiones: «214 ficheros ya
/// estaban y eran idénticos».
pub fn decision_que(tipo: copyza_core::registro::TipoDecision, n: u64, idioma: Idioma) -> String {
    use copyza_core::registro::TipoDecision;
    let x = formato::entero(n, idioma);
    let identicos = tipo == TipoDecision::SaltarIdenticos;
    match (identicos, n, idioma) {
        (true, 1, _) => t(
            idioma,
            "1 fichero ya estaba y era idéntico",
            "1 file was already there and identical",
        )
        .to_owned(),
        (true, _, Idioma::Es) => format!("{x} ficheros ya estaban y eran idénticos"),
        (true, _, Idioma::En) => format!("{x} files were already there and identical"),
        (false, 1, _) => t(
            idioma,
            "1 fichero ya estaba en el destino",
            "1 file was already at the destination",
        )
        .to_owned(),
        (false, _, Idioma::Es) => format!("{x} ficheros ya estaban en el destino"),
        (false, _, Idioma::En) => format!("{x} files were already at the destination"),
    }
}

/// Qué se hizo con ellos: «Saltados», «Reemplazados»…
pub fn decision_hecha(tipo: copyza_core::registro::TipoDecision, idioma: Idioma) -> &'static str {
    use copyza_core::registro::TipoDecision;
    match tipo {
        TipoDecision::SaltarIdenticos | TipoDecision::Saltar => t(idioma, "Saltados", "Skipped"),
        TipoDecision::Reemplazar => t(idioma, "Reemplazados", "Replaced"),
        TipoDecision::ReemplazarSiMasNuevo => t(
            idioma,
            "Reemplazados si eran más nuevos",
            "Replaced if newer",
        ),
        TipoDecision::ConservarAmbos => t(
            idioma,
            "Copiados con otro nombre",
            "Copied under another name",
        ),
        _ => "—",
    }
}

/// La decisión como orden, para la línea de tiempo: «Saltar», «Conservar
/// ambos»…
fn decision_orden(tipo: copyza_core::registro::TipoDecision, idioma: Idioma) -> &'static str {
    use copyza_core::registro::TipoDecision;
    match tipo {
        TipoDecision::SaltarIdenticos | TipoDecision::Saltar => t(idioma, "Saltar", "Skip"),
        TipoDecision::Reemplazar => t(idioma, "Reemplazar", "Replace"),
        TipoDecision::ReemplazarSiMasNuevo => {
            t(idioma, "Reemplazar si es más nuevo", "Replace if newer")
        }
        TipoDecision::ConservarAmbos => t(idioma, "Conservar ambos", "Keep both"),
        _ => "—",
    }
}

/// Quién lo decidió: «Automático» o «Tú, a las 11:43».
pub fn decision_quien(q: copyza_core::registro::QuienDecide, hora: &str, idioma: Idioma) -> String {
    match (q, idioma) {
        (copyza_core::registro::QuienDecide::Automatico, _) => {
            t(idioma, "Automático", "Automatic").to_owned()
        }
        (copyza_core::registro::QuienDecide::Usuario, Idioma::Es) => format!("Tú, a las {hora}"),
        (copyza_core::registro::QuienDecide::Usuario, Idioma::En) => format!("You, at {hora}"),
    }
}

/// Color de un suceso de la pestaña Eventos: 0 neutro, 1 informa, 2 aviso,
/// 3 error y 4 bien.
pub type TipoSuceso = i32;

/// Un punto de la línea de tiempo en una frase, y su color.
pub fn suceso(
    p: &copyza_core::registro::PuntoLinea,
    op: Operacion,
    idioma: Idioma,
) -> (String, TipoSuceso) {
    use copyza_core::registro::Suceso;
    let es = idioma == Idioma::Es;
    let n = p.veces.max(1);
    let x = formato::entero(n, idioma);
    let nombre = p.ruta.as_ref().map(|r| {
        r.ruta().file_name().map_or_else(
            || r.ruta().display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        )
    });
    let comillas = |s: &str| {
        if es {
            format!("«{s}»")
        } else {
            format!("“{s}”")
        }
    };
    match p.suceso {
        Suceso::Inicio { reanudada: true } => (
            t(
                idioma,
                "Sigue desde donde se quedó.",
                "Resumes from where it stopped.",
            )
            .to_owned(),
            1,
        ),
        Suceso::Inicio { .. } => (
            match op {
                Operacion::Mover => t(idioma, "Empieza el movimiento.", "The move starts."),
                _ => t(idioma, "Empieza la copia.", "The copy starts."),
            }
            .to_owned(),
            1,
        ),
        Suceso::Estado { estado: e } => match e {
            EstadoTarea::Pausada => (t(idioma, "En pausa.", "Paused.").to_owned(), 0),
            EstadoTarea::EnCurso => (t(idioma, "Sigue.", "Resumed.").to_owned(), 0),
            EstadoTarea::EnCola => (
                t(idioma, "En espera de su disco.", "Waiting for its disk.").to_owned(),
                0,
            ),
            EstadoTarea::EsperandoDecisiones => (
                t(
                    idioma,
                    "Espera a que decidas los conflictos.",
                    "Waiting for your decisions on the conflicts.",
                )
                .to_owned(),
                2,
            ),
            EstadoTarea::SinEspacio => (
                t(
                    idioma,
                    "En pausa: el destino está lleno.",
                    "Paused: the destination is full.",
                )
                .to_owned(),
                2,
            ),
            EstadoTarea::Cancelando => (estado(e, Some(op), idioma).to_owned(), 0),
            otro => (format!("{}.", estado(otro, Some(op), idioma)), 0),
        },
        Suceso::ConflictoPendiente => {
            let texto = match (n, nombre, idioma) {
                (1, Some(f), Idioma::Es) => {
                    format!("Conflicto: {} ya está en el destino.", comillas(&f))
                }
                (1, Some(f), Idioma::En) => {
                    format!("Conflict: {} is already at the destination.", comillas(&f))
                }
                (1, None, _) => t(
                    idioma,
                    "Un conflicto espera tu decisión.",
                    "A conflict is waiting for your decision.",
                )
                .to_owned(),
                (_, Some(f), Idioma::Es) => {
                    format!(
                        "{x} conflictos esperan tu decisión; el primero, {}.",
                        comillas(&f)
                    )
                }
                (_, Some(f), Idioma::En) => format!(
                    "{x} conflicts are waiting for your decision; the first, {}.",
                    comillas(&f)
                ),
                (_, None, Idioma::Es) => format!("{x} conflictos esperan tu decisión."),
                (_, None, Idioma::En) => format!("{x} conflicts are waiting for your decision."),
            };
            (texto, 2)
        }
        Suceso::ConflictoDecidido {
            decision,
            para_todos,
        } => {
            let d = comillas(decision_orden(decision, idioma));
            let texto = match (para_todos, n, idioma) {
                (true, _, Idioma::Es) => format!("Elegiste {d} para todos."),
                (true, _, Idioma::En) => format!("You chose {d} for all."),
                (false, 1, Idioma::Es) => format!("Elegiste {d}."),
                (false, 1, Idioma::En) => format!("You chose {d}."),
                (false, _, Idioma::Es) => format!("Elegiste {d} en {x} conflictos."),
                (false, _, Idioma::En) => format!("You chose {d} for {x} conflicts."),
            };
            (texto, 1)
        }
        Suceso::ConflictoResuelto { decision } => {
            let d = comillas(decision_orden(decision, idioma));
            let texto = match (n, idioma) {
                (1, Idioma::Es) => format!("Un conflicto resuelto sin preguntar: {d}."),
                (1, Idioma::En) => format!("A conflict resolved without asking: {d}."),
                (_, Idioma::Es) => format!("{x} conflictos resueltos sin preguntar: {d}."),
                (_, Idioma::En) => format!("{x} conflicts resolved without asking: {d}."),
            };
            (texto, 0)
        }
        Suceso::Error { error } => {
            let tipo = minuscula_inicial(tipo_error(error, idioma));
            let texto = match (n, nombre, idioma) {
                (1, Some(f), _) => format!("Error: {}, {tipo}.", comillas(&f)),
                (1, None, _) => format!("Error: {tipo}."),
                (_, Some(f), Idioma::Es) => {
                    format!("{x} errores; el primero, {}: {tipo}.", comillas(&f))
                }
                (_, Some(f), Idioma::En) => {
                    format!("{x} errors; the first, {}: {tipo}.", comillas(&f))
                }
                (_, None, Idioma::Es) => format!("{x} errores: {tipo}."),
                (_, None, Idioma::En) => format!("{x} errors: {tipo}."),
            };
            (texto, 3)
        }
        Suceso::Aviso { aviso: tipo } => {
            let a = AvisoVista {
                ms: p.t_ms,
                tipo,
                ruta: p.ruta.clone(),
                texto: String::new(),
                datos: None,
            };
            let mut texto = aviso(&a, idioma);
            if texto.is_empty() {
                texto = t(idioma, "Aviso.", "Warning.").to_owned();
            }
            if n > 1 {
                texto.push_str(&format!(" (×{x})"));
            }
            (texto, 2)
        }
        Suceso::EspacioInsuficiente { necesario, libre } => {
            let (a, b) = (
                formato::bytes(necesario, idioma),
                formato::bytes(libre, idioma),
            );
            let texto = match idioma {
                Idioma::Es => format!("El destino se llenó: hacían falta {a} y quedaban {b}."),
                Idioma::En => {
                    format!("The destination filled up: {a} were needed and {b} were free.")
                }
            };
            (texto, 2)
        }
        Suceso::Fin { resultado: r } => match r {
            Resultado::Completada => (
                t(idioma, "Termina sin errores.", "Finishes without errors.").to_owned(),
                4,
            ),
            Resultado::CompletadaConErrores => (
                t(idioma, "Termina con errores.", "Finishes with errors.").to_owned(),
                2,
            ),
            Resultado::Cancelada => (t(idioma, "Cancelada.", "Cancelled.").to_owned(), 0),
            Resultado::Fallida => (
                t(idioma, "Falló la copia entera.", "The whole copy failed.").to_owned(),
                3,
            ),
        },
        // R6: otra copia pasó delante en el mismo disco. La vuelta sale como
        // «Sigue.» (Estado { en_curso }).
        Suceso::CambioPrioridad => (
            t(
                idioma,
                "En pausa: otra copia del mismo disco pasó delante.",
                "Paused: another copy on the same disk went first.",
            )
            .to_owned(),
            0,
        ),
        _ => ("—".to_owned(), 0),
    }
}

/// La nota de debajo de los eventos si no cupieron todos.
pub fn sucesos_omitidos(n: u64, idioma: Idioma) -> String {
    let x = formato::entero(n, idioma);
    match (n, idioma) {
        (0, _) => String::new(),
        (1, _) => t(
            idioma,
            "Un suceso más no cupo en el registro.",
            "One more event did not fit in the log.",
        )
        .to_owned(),
        (_, Idioma::Es) => format!("{x} sucesos más no cupieron en el registro."),
        (_, Idioma::En) => format!("{x} more events did not fit in the log."),
    }
}

/// El botón de reintentar los errores: «Reintentar los 3 errores».
pub fn reintentar_errores(n: usize, idioma: Idioma) -> String {
    let x = formato::entero(n as u64, idioma);
    match (n, idioma) {
        (1, _) => t(idioma, "Reintentar el error", "Retry the error").to_owned(),
        (_, Idioma::Es) => format!("Reintentar los {x} errores"),
        (_, Idioma::En) => format!("Retry the {x} errors"),
    }
}

/// Cuando el registro no guarda todos los errores.
pub fn errores_guardados(guardados: u64, total: u64, idioma: Idioma) -> String {
    let (g, tt) = (
        formato::entero(guardados, idioma),
        formato::entero(total, idioma),
    );
    match idioma {
        Idioma::Es => format!("Se guardan los {g} primeros de {tt} errores."),
        Idioma::En => format!("The first {g} of {tt} errors are kept."),
    }
}

/// El motivo de un error en su fila: «Sin permiso al copiar».
pub fn error_motivo(tipo: TipoError, e: Etapa, idioma: Idioma) -> String {
    format!("{} {}", tipo_error(tipo, idioma), etapa(e, idioma))
}

/// Por qué no se puede seguir una copia cancelada.
pub fn seguir_sin_diario(idioma: Idioma) -> &'static str {
    t(
        idioma,
        "No se puede seguir donde se quedó: ya no está su diario (se descartó o se reanudó).",
        "It cannot be resumed: its journal is gone (it was discarded or already resumed).",
    )
}
// --- fin R5 ---

// --- R4: la cola de la copia (fase3-rediseno §3) ---

/// Posición de un fichero grande en la cola (`i` desde 0): «Siguiente»,
/// «En cola · 3.º».
pub fn cola_posicion(i: usize, idioma: Idioma) -> String {
    if i == 0 {
        return t(idioma, "Siguiente", "Next").to_owned();
    }
    let n = i + 1;
    match idioma {
        Idioma::Es => format!("En cola · {n}.º"),
        Idioma::En => {
            let sufijo = match (n % 10, n % 100) {
                (_, 11..=13) => "th",
                (1, _) => "st",
                (2, _) => "nd",
                (3, _) => "rd",
                _ => "th",
            };
            format!("Queued · {n}{sufijo}")
        }
    }
}

/// Estado de un fichero del grupo de pequeños.
pub fn cola_en_grupo(idioma: Idioma) -> &'static str {
    t(idioma, "En el grupo", "In the group")
}

/// Estado de un fichero quitado de la copia.
pub fn cola_quitado(idioma: Idioma) -> &'static str {
    t(idioma, "Quitado", "Removed")
}

/// «3 marcados».
pub fn cola_marcados(n: usize, idioma: Idioma) -> String {
    let c = formato::entero(n as u64, idioma);
    match (idioma, n) {
        (Idioma::Es, 1) => "1 marcado".to_owned(),
        (Idioma::Es, _) => format!("{c} marcados"),
        (Idioma::En, _) => format!("{c} selected"),
    }
}

/// El aviso de «Deshacer»: «3 quitados de la copia».
pub fn cola_quitados(n: usize, idioma: Idioma) -> String {
    let c = formato::entero(n as u64, idioma);
    match (idioma, n) {
        (Idioma::Es, 1) => "1 quitado de la copia".to_owned(),
        (Idioma::Es, _) => format!("{c} quitados de la copia"),
        (Idioma::En, 1) => "1 removed from the copy".to_owned(),
        (Idioma::En, _) => format!("{c} removed from the copy"),
    }
}

/// Cómo va ordenada la cola, junto al título «Cola».
pub fn cola_orden(manual: bool, umbral: u64, idioma: Idioma) -> String {
    if manual {
        return t(
            idioma,
            "orden tuyo, cambiado a mano",
            "your own order, changed by hand",
        )
        .to_owned();
    }
    if umbral == 0 {
        return t(idioma, "de más pesado a más ligero", "heaviest first").to_owned();
    }
    let u = formato::bytes(umbral, idioma);
    match idioma {
        Idioma::Es => format!("de más pesado a más ligero; los de menos de {u}, en su grupo"),
        Idioma::En => format!("heaviest first; files under {u} in their group"),
    }
}

/// Lo que dice la fila del grupo de pequeños debajo de su nombre: cuántos
/// esperan y, si el usuario metió alguno mayor que el umbral, cuántos.
pub fn cola_grupo(pendientes: u64, umbral: u64, metidos: usize, idioma: Idioma) -> String {
    if pendientes == 0 {
        return t(
            idioma,
            "Vacío · arrastra aquí ficheros para copiarlos en paralelo",
            "Empty · drag files here to copy them in parallel",
        )
        .to_owned();
    }
    let n = formato::entero(pendientes, idioma);
    let u = formato::bytes(umbral, idioma);
    let mut s = match (idioma, pendientes) {
        (Idioma::Es, 1) => format!("1 fichero de menos de {u}"),
        (Idioma::Es, _) => format!("{n} ficheros de menos de {u}"),
        (Idioma::En, 1) => format!("1 file under {u}"),
        (Idioma::En, _) => format!("{n} files under {u}"),
    };
    if metidos > 0 {
        let m = formato::entero(metidos as u64, idioma);
        s.push_str(&match idioma {
            Idioma::Es => format!(" y {m} que metiste tú"),
            Idioma::En => format!(" and {m} you put in"),
        });
    }
    s.push_str(t(
        idioma,
        " · se copian a la vez que los grandes",
        " · copied alongside the large ones",
    ));
    s
}

/// Nombre accesible de la fila del grupo: «Ficheros pequeños, en paralelo:
/// 869 ficheros de menos de 1 MB…, 12 MB, 35 %».
pub fn cola_grupo_accesible(sub: &str, peso: &str, porcentaje: &str, idioma: Idioma) -> String {
    match idioma {
        Idioma::Es => format!("Ficheros pequeños, en paralelo: {sub}, {peso}, {porcentaje}"),
        Idioma::En => format!("Small files, in parallel: {sub}, {peso}, {porcentaje}"),
    }
}

/// La última fila del grupo desplegado: cuántos más hay (la lista enseña los
/// mayores), o que no hay más.
pub fn cola_grupo_pie(mas: u64, vacio: bool, idioma: Idioma) -> String {
    if mas > 0 {
        let n = formato::entero(mas, idioma);
        return match idioma {
            Idioma::Es => format!("… y {n} más, ordenados por peso"),
            Idioma::En => format!("… and {n} more, by size"),
        };
    }
    if vacio {
        t(
            idioma,
            "Suelta aquí ficheros para meterlos en el grupo",
            "Drop files here to put them in the group",
        )
        .to_owned()
    } else {
        t(idioma, "Nada más en el grupo", "Nothing else in the group").to_owned()
    }
}

/// Lo que queda de una lista recortada: «… y 4 500 más».
pub fn cola_mas(mas: u64, idioma: Idioma) -> String {
    let n = formato::entero(mas, idioma);
    match idioma {
        Idioma::Es => format!("… y {n} más"),
        Idioma::En => format!("… and {n} more"),
    }
}

/// La cola de grandes vacía.
pub fn cola_vacia(idioma: Idioma) -> &'static str {
    t(
        idioma,
        "No queda ningún fichero grande por empezar",
        "No large files left to start",
    )
}

/// Cabecera de los quitados: «Quitados de la copia: 3 · 12 MB».
pub fn cola_apartados(n: u64, bytes: u64, idioma: Idioma) -> String {
    let (c, b) = (formato::entero(n, idioma), formato::bytes(bytes, idioma));
    match idioma {
        Idioma::Es => format!("Quitados de la copia: {c} · {b}"),
        Idioma::En => format!("Removed from the copy: {c} · {b}"),
    }
}

/// Nombre accesible de la fila del fichero en curso.
pub fn cola_activo(nombre: &str, avance: &str, idioma: Idioma) -> String {
    match idioma {
        Idioma::Es => format!("Copiando ahora: {nombre}, {avance}"),
        Idioma::En => format!("Copying now: {nombre}, {avance}"),
    }
}
// --- fin R4 ---

// --- R7: pestaña Ajustes (fase3-rediseno §1 y §2.7) ---

/// El umbral de ficheros pequeños escrito no se entiende.
pub fn umbral_invalido(idioma: Idioma) -> &'static str {
    t(
        idioma,
        "El tamaño tiene que ser un número de MiB entre 0 y 1024.",
        "The size has to be a number of MiB between 0 and 1024.",
    )
}

/// Tras cambiar cuánto se guarda el registro: cuántas copias viejas se
/// borraron. Vacío si ninguna.
pub fn retencion_podadas(n: usize, idioma: Idioma) -> String {
    let cifra = crate::formato::entero(n as u64, idioma);
    match (n, idioma) {
        (0, _) => String::new(),
        (1, Idioma::Es) => "Se borró del registro 1 copia antigua.".to_owned(),
        (1, Idioma::En) => "1 old copy was removed from the log.".to_owned(),
        (_, Idioma::Es) => format!("Se borraron del registro {cifra} copias antiguas."),
        (_, Idioma::En) => format!("{cifra} old copies were removed from the log."),
    }
}

/// No se pudo leer o cambiar cuánto se guarda el registro.
pub fn retencion_fallo(motivo: &str, idioma: Idioma) -> String {
    match idioma {
        Idioma::Es => format!("No se pudo cambiar cuánto se guarda el registro: {motivo}"),
        Idioma::En => format!("Could not change how long the log is kept: {motivo}"),
    }
}

/// No se pudieron guardar los ajustes.
pub fn ajustes_sin_guardar(motivo: &str, idioma: Idioma) -> String {
    match idioma {
        Idioma::Es => format!("No se pudieron guardar los ajustes: {motivo}"),
        Idioma::En => format!("The settings could not be saved: {motivo}"),
    }
}

// --- fin R7 ---

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estrategia_en_una_frase() {
        let e = EstrategiaVista {
            accion: Accion::Flujo,
            motivo: MotivoEstrategia::VolumenesDistintos,
            clase_origen: Some(ClaseDisco::Nvme),
            clase_destino: Some(ClaseDisco::Usb),
        };
        assert_eq!(
            estrategia(&e, 8, Idioma::Es),
            "Volúmenes distintos: se copian los datos. NVMe → USB, 8 hilos."
        );
        assert_eq!(
            estrategia(&e, 1, Idioma::En),
            "Different volumes: the data is copied. NVMe → USB, 1 thread."
        );
        let c = EstrategiaVista {
            accion: Accion::Clonar,
            motivo: MotivoEstrategia::ClonadoDisponible,
            clase_origen: None,
            clase_destino: None,
        };
        assert_eq!(
            estrategia(&c, 8, Idioma::Es),
            "Clonado instantáneo: el sistema de ficheros comparte los datos."
        );
    }

    #[test]
    fn limitante_y_cola() {
        assert_eq!(
            limitante(
                Limitante::DiscoDestino,
                None,
                Some(ClaseDisco::Usb),
                Idioma::Es
            ),
            "El disco de destino (USB)"
        );
        assert_eq!(
            limitante(Limitante::Cpu, None, None, Idioma::En),
            "The CPU (hash calculation)"
        );
        let mut d = DiscoFisico::nuevo("usb-1", ClaseDisco::Usb);
        assert_eq!(en_cola(Some(&d), Idioma::Es), "Esperando al disco USB");
        d.modelo = Some("Kingston DataTraveler".to_owned());
        assert_eq!(
            en_cola(Some(&d), Idioma::Es),
            "Esperando al disco USB (Kingston DataTraveler)"
        );
        assert_eq!(
            en_cola(None, Idioma::En),
            "Another copy is using the same disk"
        );
    }

    #[test]
    fn avisos_con_cifras_en_cada_idioma() {
        let a = AvisoVista {
            ms: 0,
            tipo: TipoAviso::CaidaVelocidad,
            ruta: None,
            texto: "texto del motor".to_owned(),
            datos: Some(copyza_core::DatosAviso {
                velocidad_antes: Some(300_000_000),
                velocidad_despues: Some(40_000_000),
                un_hilo: Some(true),
                ..Default::default()
            }),
        };
        assert_eq!(
            aviso(&a, Idioma::En),
            "Writing to the destination dropped from 300 MB/s to 40.0 MB/s: its fast cache filled up. From now on, one file is copied at a time."
        );
        let sin = AvisoVista { datos: None, ..a };
        assert!(aviso(&sin, Idioma::Es).starts_with("La escritura en el destino se ha frenado"));
    }

    #[test]
    fn ficheros_y_verificacion() {
        let es = |s: String| s.replace(formato::ESPACIO_FIJO, " ");
        assert_eq!(
            es(ficheros(1234, 5000, true, Idioma::Es)),
            "1 234 de 5 000 ficheros"
        );
        assert_eq!(
            es(ficheros(0, 5000, false, Idioma::Es)),
            "0 de al menos 5 000 ficheros"
        );
        assert_eq!(ficheros(1, 1, true, Idioma::En), "1 of 1 file");
        assert_eq!(
            verificacion(1_200_000_000, 3_400_000_000, Idioma::En),
            "Verified 1.2 GB of 3.4 GB"
        );
    }

    // --- R3 ---
    #[test]
    fn textos_de_la_ventana_nueva() {
        use crate::grafico::escala_ejes;
        assert_eq!(coste_por_fichero(350, Idioma::Es), "350\u{a0}µs");
        assert_eq!(coste_por_fichero(2_100, Idioma::Es), "2,1\u{a0}ms");
        assert_eq!(coste_por_fichero(2_100, Idioma::En), "2.1 ms");
        let (u, v) = eje_velocidad(&escala_ejes(410_000_000), Idioma::Es);
        assert_eq!(u, "MB/s");
        assert_eq!(v, ["500", "400", "300", "200", "100", "0"]);
        let (u, v) = eje_velocidad(&escala_ejes(0), Idioma::Es);
        assert_eq!(u, "MB/s");
        assert_eq!(v, ["1,0", "0,8", "0,6", "0,4", "0,2", "0,0"]);
        let (u, v) = eje_velocidad(&escala_ejes(2_500_000_000), Idioma::En);
        assert_eq!(u, "GB/s");
        assert_eq!(v, ["2.5", "2.0", "1.5", "1.0", "0.5", "0.0"]);
        let (_, v) = eje_velocidad(&escala_ejes(1_500_000_000), Idioma::Es);
        assert_eq!(v.first().map(String::as_str), Some("1\u{a0}500"));
        assert_eq!(
            cuello(
                Some(Limitante::DiscoDestino),
                Some(410_000_000),
                Some(185_000_000),
                None,
                (Some(ClaseDisco::Nvme), Some(ClaseDisco::Usb)),
                Idioma::Es
            ),
            "Ahora frena el destino: el disco USB escribe a 185\u{a0}MB/s y el origen podría dar 410\u{a0}MB/s."
        );
        // Sin capacidades, la frase de siempre.
        assert_eq!(
            cuello(
                Some(Limitante::DiscoDestino),
                None,
                None,
                None,
                (None, Some(ClaseDisco::Usb)),
                Idioma::Es
            ),
            "Ahora frena: el disco de destino (USB)."
        );
        assert_eq!(
            cuello(
                Some(Limitante::Cpu),
                None,
                None,
                None,
                (None, None),
                Idioma::En
            ),
            "Holding it back now: the CPU (hash calculation)."
        );
        assert_eq!(casilla_cuello(Some(Limitante::PorFichero)), 2);
        assert_eq!(casilla_cuello(Some(Limitante::Cpu)), 0);
        assert_eq!(
            ruta_copia(&["~/Fotos".to_owned()], "/media/USB", Idioma::Es),
            "~/Fotos → /media/USB"
        );
        assert_eq!(
            ruta_copia(&["a".to_owned(), "b".to_owned()], "/x", Idioma::En),
            "2 sources → /x"
        );
        assert_eq!(
            velocidad_total(520_000_000, Idioma::Es),
            "520\u{a0}MB/s en total"
        );
        for idioma in [Idioma::Es, Idioma::En] {
            for frase in [
                cuello(
                    Some(Limitante::DiscoOrigen),
                    Some(1),
                    Some(2),
                    None,
                    (None, None),
                    idioma,
                ),
                cuello(
                    Some(Limitante::DiscoOrigen),
                    Some(1),
                    None,
                    None,
                    (None, None),
                    idioma,
                ),
                cuello(
                    Some(Limitante::DiscoDestino),
                    None,
                    Some(1),
                    None,
                    (None, None),
                    idioma,
                ),
                cuello(
                    Some(Limitante::PorFichero),
                    None,
                    None,
                    Some(400),
                    (None, None),
                    idioma,
                ),
                cuello(None, None, None, None, (None, None), idioma),
                en_espera(&en_cola(None, idioma), idioma),
                descripcion_grafica(1, 2, "", idioma),
                bytes_de(1, 2, idioma),
                grupo(1, 2, idioma),
                velocidad_total(1, idioma),
            ] {
                let espanol = parece_espanol(&frase);
                assert_eq!(
                    espanol.is_some(),
                    idioma == Idioma::Es,
                    "«{frase}»: {espanol:?}"
                );
            }
        }
    }
    // --- fin R3 ---

    // --- R6 ---
    #[test]
    fn textos_de_los_turnos() {
        use copyza_core::EsperaTurno;
        assert_eq!(
            espera_turno(EsperaTurno::DiscoOcupado, Some("Copia a «USB»"), Idioma::Es),
            "En espera: disco ocupado por «Copia a «USB»»"
        );
        assert_eq!(
            espera_turno(EsperaTurno::Prioridad, Some("x"), Idioma::Es),
            "En espera por prioridad"
        );
        for idioma in [Idioma::Es, Idioma::En] {
            for espera in [EsperaTurno::DiscoOcupado, EsperaTurno::Prioridad] {
                for por in [Some("Photos"), None] {
                    for frase in [
                        espera_turno(espera, por, idioma),
                        espera_turno_detalle(espera, por, idioma),
                    ] {
                        let espanol = parece_espanol(&frase);
                        assert_eq!(
                            espanol.is_some(),
                            idioma == Idioma::Es,
                            "«{frase}»: {espanol:?}"
                        );
                    }
                }
            }
        }
    }
    // --- fin R6 ---

    // --- R4 ---
    #[test]
    fn textos_de_la_cola() {
        assert_eq!(cola_posicion(0, Idioma::Es), "Siguiente");
        assert_eq!(cola_posicion(2, Idioma::Es), "En cola · 3.º");
        assert_eq!(cola_posicion(0, Idioma::En), "Next");
        assert_eq!(cola_posicion(1, Idioma::En), "Queued · 2nd");
        assert_eq!(cola_posicion(10, Idioma::En), "Queued · 11th");
        assert_eq!(cola_posicion(20, Idioma::En), "Queued · 21st");
        assert_eq!(cola_marcados(1, Idioma::Es), "1 marcado");
        assert_eq!(cola_marcados(3, Idioma::En), "3 selected");
        assert_eq!(cola_quitados(2, Idioma::Es), "2 quitados de la copia");
        assert_eq!(
            cola_grupo(869, 1_000_000, 2, Idioma::Es),
            "869 ficheros de menos de 1,0\u{a0}MB y 2 que metiste tú · se copian a la vez que los grandes"
        );
        assert_eq!(
            cola_grupo_pie(4500, false, Idioma::Es),
            "… y 4\u{a0}500 más, ordenados por peso"
        );
        // Nada del inglés suena a español.
        let ingles = [
            cola_posicion(0, Idioma::En),
            cola_posicion(4, Idioma::En),
            cola_en_grupo(Idioma::En).to_owned(),
            cola_quitado(Idioma::En).to_owned(),
            cola_marcados(5, Idioma::En),
            cola_quitados(1, Idioma::En),
            cola_quitados(5, Idioma::En),
            cola_orden(true, 0, Idioma::En),
            cola_orden(false, 0, Idioma::En),
            cola_orden(false, 1_000_000, Idioma::En),
            cola_grupo(0, 1_000_000, 0, Idioma::En),
            cola_grupo(1, 1_000_000, 0, Idioma::En),
            cola_grupo(9, 1_000_000, 3, Idioma::En),
            cola_grupo_accesible("a", "1 MB", "5%", Idioma::En),
            cola_grupo_pie(3, false, Idioma::En),
            cola_grupo_pie(0, true, Idioma::En),
            cola_grupo_pie(0, false, Idioma::En),
            cola_mas(7, Idioma::En),
            cola_vacia(Idioma::En).to_owned(),
            cola_apartados(2, 2000, Idioma::En),
            cola_activo("a.bin", "1 MB / 2 MB", Idioma::En),
        ];
        for s in ingles {
            assert_eq!(parece_espanol(&s), None, "«{s}»");
        }
    }
    // --- fin R4 ---

    #[test]
    fn todo_tiene_texto_en_los_dos_idiomas() {
        use copyza_core::Sugerencia;
        for tipo in [
            TipoError::NoExiste,
            TipoError::SinPermiso,
            TipoError::EnUso,
            TipoError::Otro,
            TipoError::VerificacionFallida,
        ] {
            for idioma in [Idioma::Es, Idioma::En] {
                assert!(!tipo_error(tipo, idioma).is_empty());
            }
            let codigo = Sugerencia::para(tipo).codigo;
            if codigo != CodigoSugerencia::Ninguna {
                assert_ne!(
                    sugerencia(codigo, Idioma::Es),
                    sugerencia(codigo, Idioma::En)
                );
            }
        }
        for e in [
            EstadoTarea::EnCurso,
            EstadoTarea::EnCola,
            EstadoTarea::EsperandoDecisiones,
        ] {
            assert_ne!(estado(e, None, Idioma::Es), estado(e, None, Idioma::En));
        }
    }
}
