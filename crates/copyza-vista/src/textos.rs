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
//! El paquete K revisa el inglés y añade el test de cobertura.

use copyza_core::{
    Accion, ClaseDisco, CodigoSugerencia, EstadoTarea, Etapa, Fase, MotivoEstrategia, Operacion,
    Resultado, TipoAviso, TipoError,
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

/// Aviso, compuesto desde su tipo. Si el tipo es de una versión futura del
/// motor, el texto en español del evento (en inglés, una frase genérica).
pub fn aviso(a: &AvisoVista, idioma: Idioma) -> String {
    let fijo = match a.tipo {
        TipoAviso::MetadatosParciales => t(
            idioma,
            "No se pudieron copiar algunos metadatos.",
            "Some metadata could not be copied.",
        ),
        TipoAviso::VerificacionConCache => t(
            idioma,
            "La verificación tuvo que leer con caché en este sistema de ficheros.",
            "Verification had to read through the cache on this file system.",
        ),
        TipoAviso::EspacioJusto => t(
            idioma,
            "Lo que hay que copiar supera el espacio libre del destino.",
            "The data to copy exceeds the free space on the destination.",
        ),
        TipoAviso::EntradaEspecialSaltada => t(
            idioma,
            "Se saltó una entrada especial (FIFO, socket o dispositivo).",
            "A special entry (FIFO, socket or device) was skipped.",
        ),
        TipoAviso::ReanudacionComparada => t(
            idioma,
            "Al reanudar se comparó un destino sin confirmar.",
            "An unconfirmed destination was compared on resume.",
        ),
        TipoAviso::DestinoModificado => t(
            idioma,
            "Alguien cambió un fichero ya copiado: se vuelve a copiar.",
            "Someone changed an already copied file: it is copied again.",
        ),
        TipoAviso::SincronizacionLenta => t(
            idioma,
            "El disco de destino tarda en guardar los datos (otro programa escribe mucho): se sincroniza fichero a fichero.",
            "The destination disk is slow to save data (another program writes a lot): syncing file by file.",
        ),
        TipoAviso::CaidaVelocidad => t(
            idioma,
            "La escritura en el destino se ha frenado (su caché rápida se llenó).",
            "Writing to the destination has slowed down (its fast cache filled up).",
        ),
        _ => {
            return match idioma {
                Idioma::Es => a.texto.clone(),
                Idioma::En => "Warning from the copy engine.".to_owned(),
            };
        }
    };
    fijo.to_owned()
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
