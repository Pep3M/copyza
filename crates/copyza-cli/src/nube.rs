// SPDX-License-Identifier: GPL-3.0-or-later

//! `copyza cp ORIGEN… s3://cubo/prefijo`: subida a S3 y compatibles
//! (Cloudflare R2, MinIO, Backblaze B2…) con `copyza-nube` (fase8 §10).
//!
//! No pasa por el motor (el destino no es un sistema de ficheros): tiene su
//! propio diario por parte en `<diarios>/nube/<id>.redb`, y volver a lanzar
//! la misma orden reanuda. Las credenciales salen del entorno o de los
//! ficheros de AWS y no se escriben en ningún sitio.

use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use clap::Args;
use copyza_nube::credenciales::Pedido;
use copyza_nube::subida::{TAM_PARTE, TAM_PARTE_MINIMO};
use copyza_nube::{Cliente, Configuracion, DestinoS3, EventoNube, OpcionesSubida, firma};

use crate::{ArgsCopia, SiExiste, codigos, error_uso, formato, salida};

/// Opciones de la nube.
#[derive(Args, Debug)]
#[command(next_help_heading = "Nube (DESTINO como s3://cubo/prefijo)")]
pub struct ArgsNube {
    /// Servidor compatible con S3: https://<cuenta>.r2.cloudflarestorage.com,
    /// http://localhost:9000… Por defecto, AWS_ENDPOINT_URL o Amazon S3
    #[arg(long, value_name = "URL")]
    servidor: Option<String>,

    /// Región (por defecto, AWS_REGION, la del perfil o us-east-1; «auto» en R2)
    #[arg(long, value_name = "REGIÓN")]
    region: Option<String>,

    /// Perfil de ~/.aws/credentials y ~/.aws/config (por defecto, AWS_PROFILE o default)
    #[arg(long, value_name = "PERFIL")]
    perfil: Option<String>,

    /// Tamaño de cada parte de las subidas grandes (mínimo 5Mi; por defecto, 16Mi)
    #[arg(long, value_name = "TAMAÑO", value_parser = formato::tamano_desde_texto)]
    tam_parte: Option<u64>,
}

/// `true` si el destino es de la nube.
pub fn es_nube(rutas: &[PathBuf]) -> bool {
    rutas
        .last()
        .is_some_and(|d| copyza_nube::destino::es_s3(&d.to_string_lossy()))
}

/// La subida.
pub fn copiar(a: ArgsCopia, mover: bool) -> u8 {
    if mover {
        return error_uso(
            "mover a la nube no está disponible: sube con «copyza cp» y borra después",
        );
    }
    let no_disponibles = [
        (a.simular, "--simular"),
        (a.manifiesto.is_some(), "--manifiesto"),
        (a.limite.is_some(), "--limite"),
        (a.rescate.rescate, "--rescate"),
        (
            matches!(a.si_existe, SiExiste::MasNuevo),
            "--si-existe mas-nuevo",
        ),
        (matches!(a.si_existe, SiExiste::Ambos), "--si-existe ambos"),
    ];
    if let Some((_, op)) = no_disponibles.iter().find(|(si, _)| *si) {
        return error_uso(&format!("{op} no está disponible al subir a la nube"));
    }
    let mut rutas = a.rutas.clone();
    let Some(destino) = rutas.pop() else {
        return error_uso("faltan el origen y el destino");
    };
    if rutas.is_empty() {
        return error_uso("falta el origen");
    }
    if rutas.iter().any(|r| {
        copyza_nube::destino::es_s3(&r.to_string_lossy())
            || crate::remoto::hay_remoto(std::slice::from_ref(r))
    }) {
        return error_uso(
            "a la nube solo se sube desde este equipo: los orígenes tienen que ser locales",
        );
    }
    let destino = match DestinoS3::leer(&destino.to_string_lossy()) {
        Ok(d) => d,
        Err(e) => return error_uso(&e.to_string()),
    };
    let tam_parte = a.nube.tam_parte.unwrap_or(TAM_PARTE);
    if tam_parte < TAM_PARTE_MINIMO {
        return error_uso("--tam-parte: S3 pide partes de al menos 5Mi");
    }
    let origenes: Vec<PathBuf> = match rutas.iter().map(std::path::absolute).collect() {
        Ok(o) => o,
        Err(e) => return error_uso(&format!("origen no válido: {e}")),
    };
    for o in &origenes {
        if std::fs::symlink_metadata(o).is_err() {
            return error_uso(&format!("el origen «{}» no existe", o.display()));
        }
    }
    let conf = match Configuracion::del_entorno(&Pedido {
        servidor: a.nube.servidor.clone(),
        region: a.nube.region.clone(),
        perfil: a.nube.perfil.clone(),
    }) {
        Ok(c) => c,
        Err(e) => {
            salida::error_general(&e.to_string());
            return codigos::FALLIDA;
        }
    };
    let cliente = match Cliente::nuevo(conf) {
        Ok(c) => c,
        Err(e) => {
            salida::error_general(&e.to_string());
            return codigos::FALLIDA;
        }
    };
    // Un diario por orden: los mismos orígenes al mismo destino reanudan.
    let mut id = String::new();
    for o in &origenes {
        id.push_str(&o.to_string_lossy());
        id.push('\0');
    }
    id.push_str(&destino.url());
    if let Some(s) = &cliente.configuracion().servidor {
        id.push('\0');
        id.push_str(s);
    }
    let id = &firma::hex(&firma::sha256(id.as_bytes()))[..16];
    let Some(diarios) = a
        .diarios
        .clone()
        .or_else(copyza_core::carpeta_diarios_por_defecto)
    else {
        salida::error_general("no se sabe dónde guardar el diario: usa --diarios CARPETA");
        return codigos::FALLIDA;
    };
    let opciones = OpcionesSubida {
        tam_parte,
        reemplazar: matches!(a.si_existe, SiExiste::Reemplazar),
        diario: diarios.join("nube").join(format!("{id}.redb")),
    };

    let json = a.salida.json;
    let detalle = a.detalle;
    let terminal = std::io::stderr().is_terminal();
    let mut total = 0u64;
    let mut hecho_antes = 0u64;
    let (cr, borrar) = if terminal { ("\r", "\x1b[K") } else { ("", "") };
    let mut ev = |e: &EventoNube| {
        if json {
            if let Ok(t) = serde_json::to_string(e) {
                let mut s = std::io::stdout().lock();
                let _ = writeln!(s, "{t}");
            }
            return;
        }
        let mut err = std::io::stderr().lock();
        match e {
            EventoNube::Inicio { ficheros, bytes } => {
                total = *bytes;
                let _ = writeln!(
                    err,
                    "Subiendo {ficheros} ficheros ({}) a {}",
                    formato::bytes(*bytes),
                    destino.url()
                );
            }
            EventoNube::Fichero { clave, tamano, .. } if detalle => {
                let _ = writeln!(err, "  {clave} ({})", formato::bytes(*tamano));
            }
            EventoNube::Bytes {
                clave,
                hechos,
                tamano,
            } if terminal => {
                let _ = write!(
                    err,
                    "\r  {clave}: {} de {}\x1b[K",
                    formato::bytes(*hechos),
                    formato::bytes(*tamano)
                );
            }
            EventoNube::Subido { tamano, .. } => {
                hecho_antes += tamano;
                if terminal {
                    let _ = write!(
                        err,
                        "\r  {} de {}\x1b[K",
                        formato::bytes(hecho_antes),
                        formato::bytes(total)
                    );
                }
            }
            EventoNube::Saltado { clave, motivo, .. } if detalle => {
                let _ = writeln!(err, "{cr}  saltado {clave}: {motivo}{borrar}");
            }
            EventoNube::Error { origen, error, .. } => {
                let _ = writeln!(err, "{cr}  error en {origen}: {error}{borrar}");
            }
            _ => {}
        }
    };
    let r = copyza_nube::subir(
        &cliente,
        &origenes,
        &destino,
        &opciones,
        &mut ev,
        &AtomicBool::new(false),
    );
    let inf = match r {
        Ok(i) => i,
        Err(e) => {
            salida::error_general(&e.to_string());
            return codigos::FALLIDA;
        }
    };
    if json {
        if let Ok(t) =
            serde_json::to_string(&serde_json::json!({ "evento": "fin", "informe": inf }))
        {
            let mut s = std::io::stdout().lock();
            let _ = writeln!(s, "{t}");
        }
    } else {
        let mut err = std::io::stderr().lock();
        if terminal {
            let _ = write!(err, "\r\x1b[K");
        }
        let _ = writeln!(
            err,
            "Subidos y verificados {} ficheros ({}){}{}{}{}",
            inf.subidos,
            formato::bytes(inf.bytes),
            if inf.bytes_reanudados > 0 {
                format!(
                    ", {} ya estaban de antes",
                    formato::bytes(inf.bytes_reanudados)
                )
            } else {
                String::new()
            },
            if inf.ya_estaban > 0 {
                format!("; {} sin cambios desde la última subida", inf.ya_estaban)
            } else {
                String::new()
            },
            if inf.saltados > 0 {
                format!(
                    "; {} saltados (ya existían o no son ficheros)",
                    inf.saltados
                )
            } else {
                String::new()
            },
            if inf.errores.is_empty() {
                String::new()
            } else {
                format!("; {} con error", inf.errores.len())
            }
        );
        if inf.sin_suma > 0 {
            let _ = writeln!(
                err,
                "Aviso: el servidor no guarda sumas SHA-256 de {} objetos; se comprobó el tamaño \
                 y cada petición iba firmada con el SHA-256 de su contenido.",
                inf.sin_suma
            );
        }
    }
    if inf.cancelada {
        codigos::CANCELADA
    } else if !inf.errores.is_empty() {
        codigos::CON_ERRORES
    } else if inf.saltados > 0 {
        codigos::CON_AVISOS
    } else {
        codigos::EXITO
    }
}
