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
