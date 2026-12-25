// SPDX-License-Identifier: GPL-3.0-or-later

//! La subida: recorre los orígenes, sube cada fichero (entero o por
//! partes), anota cada parte en el diario, verifica y reanuda.
//!
//! Por fichero:
//!
//! 1. Si el diario dice que ya se subió y el origen no ha cambiado (tamaño
//!    y fecha) y el objeto sigue ahí con ese tamaño, no se hace nada.
//! 2. Si hay una subida por partes a medias del mismo origen sin cambios,
//!    se pregunta al servidor qué partes tiene (`ListParts`), se suben las
//!    que faltan y se termina. Si caducó (`NoSuchUpload`), se empieza de
//!    nuevo.
//! 3. Si no, y el objeto ya existe, se salta (salvo con `reemplazar`).
//! 4. Hasta `tam_parte`, un `PUT` con su SHA-256; si no, por partes.
//! 5. Al acabar se compara la firma del origen (si cambió durante la
//!    subida, error y la subida por partes se cancela) y se verifica el
//!    objeto con `HEAD`.
//!
//! Una parte a la vez, en un solo hilo: la memoria es una parte
//! (`tam_parte`, 16 MiB por defecto) y la velocidad, la de una conexión.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Serialize;

use crate::cliente::{Cliente, Parte};
use crate::destino::DestinoS3;
use crate::diario::{DiarioNube, Estado, EstadoFichero};
use crate::{Error, firma};

/// Tamaño de parte por defecto: 16 MiB.
pub const TAM_PARTE: u64 = 16 << 20;
/// El mínimo de S3 (salvo la última parte).
pub const TAM_PARTE_MINIMO: u64 = 5 << 20;
/// Máximo de partes de una subida en S3.
pub const MAX_PARTES: u64 = 10_000;

/// Opciones.
#[derive(Debug, Clone)]
pub struct OpcionesSubida {
    /// Tamaño de cada parte (y umbral para subir por partes).
    pub tam_parte: u64,
    /// Sustituir los objetos que ya existen.
    pub reemplazar: bool,
    /// Ruta del diario de esta subida.
    pub diario: PathBuf,
}

/// Cómo se verificó un objeto.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificacionNube {
    /// El SHA-256 que guarda el servidor coincide con el del origen.
    Sha256,
    /// El servidor no da sumas: solo el tamaño (y la firma de cada
    /// petición, que incluye el SHA-256 del cuerpo).
    Tamano,
}

/// Lo que va pasando, para la salida.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "evento", rename_all = "snake_case")]
pub enum EventoNube {
    /// Lo que hay que subir.
    Inicio {
        /// Ficheros.
        ficheros: u64,
        /// Bytes.
        bytes: u64,
    },
    /// Empieza un fichero.
    Fichero {
        /// Origen.
        origen: String,
        /// Clave del objeto.
        clave: String,
        /// Tamaño.
        tamano: u64,
        /// Bytes que ya estaban de una subida anterior.
        reanudado: u64,
    },
    /// Progreso dentro de un fichero.
    Bytes {
        /// Clave.
        clave: String,
        /// Bytes subidos del fichero.
        hechos: u64,
        /// Tamaño.
        tamano: u64,
    },
    /// Subido y verificado.
    Subido {
        /// Clave.
        clave: String,
        /// Tamaño.
        tamano: u64,
        /// Cómo se verificó.
        verificacion: VerificacionNube,
    },
    /// Saltado.
    Saltado {
        /// Origen.
        origen: String,
        /// Clave.
        clave: String,
        /// Por qué.
        motivo: String,
    },
    /// Falló.
    Error {
        /// Origen.
        origen: String,
        /// Clave.
        clave: String,
        /// El error (sin credenciales).
        error: String,
    },
}

/// Resumen final.
#[derive(Debug, Clone, Default, Serialize)]
pub struct InformeNube {
    /// Objetos subidos (y verificados).
    pub subidos: u64,
    /// Sus bytes.
    pub bytes: u64,
    /// Bytes que no hizo falta volver a subir (partes de antes).
    pub bytes_reanudados: u64,
    /// Ya subidos en una ejecución anterior.
    pub ya_estaban: u64,
    /// Saltados (ya existían, enlaces…).
    pub saltados: u64,
    /// Subidos verificados solo por tamaño.
    pub sin_suma: u64,
    /// Errores: (origen, mensaje).
    pub errores: Vec<(String, String)>,
    /// Se canceló.
    pub cancelada: bool,
}

/// Un fichero que hay que subir.
struct Pendiente {
    origen: PathBuf,
    clave: String,
    tamano: u64,
}

enum Fin {
    Subido(VerificacionNube, u64),
    YaEstaba,
    Saltado(String),
}

fn modificado_ns(m: &std::fs::Metadata) -> i128 {
    m.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| i128::try_from(d.as_nanos()).unwrap_or(i128::MAX))
}

fn firma_de(ruta: &Path) -> Result<(u64, i128), Error> {
    let m = std::fs::metadata(ruta).map_err(|e| Error::io(ruta, e))?;
    Ok((m.len(), modificado_ns(&m)))
}

fn nombre(p: &Path) -> Result<String, Error> {
    p.file_name()
        .and_then(|n| n.to_str())
        .map(str::to_owned)
        .ok_or_else(|| {
            Error::Valor(format!(
                "«{}» no tiene un nombre en UTF-8 (las claves de S3 lo son)",
                p.display()
            ))
        })
}

/// Recorre `raiz` (sin seguir enlaces), en orden.
fn recorrer(
    raiz: &Path,
    base: &str,
    lista: &mut Vec<Pendiente>,
    saltados: &mut Vec<(String, String, String)>,
    errores: &mut Vec<(String, String)>,
) {
    let mut entradas: Vec<_> = match std::fs::read_dir(raiz) {
        Ok(l) => l.filter_map(Result::ok).collect(),
        Err(e) => {
            errores.push((raiz.display().to_string(), e.to_string()));
            return;
        }
    };
    entradas.sort_by_key(std::fs::DirEntry::file_name);
    for e in entradas {
        let ruta = e.path();
        let n = match nombre(&ruta) {
            Ok(n) => n,
            Err(err) => {
                errores.push((ruta.display().to_string(), err.to_string()));
                continue;
            }
        };
        let clave = format!("{base}/{n}");
        match e.file_type() {
            Ok(t) if t.is_dir() => recorrer(&ruta, &clave, lista, saltados, errores),
            Ok(t) if t.is_file() => match e.metadata() {
                Ok(m) => lista.push(Pendiente {
                    origen: ruta,
                    clave,
                    tamano: m.len(),
                }),
                Err(err) => errores.push((ruta.display().to_string(), err.to_string())),
            },
            Ok(t) if t.is_symlink() => saltados.push((
                ruta.display().to_string(),
                clave,
                "enlace simbólico: no se sube".to_owned(),
            )),
            Ok(_) => saltados.push((
                ruta.display().to_string(),
                clave,
                "entrada especial: no se sube".to_owned(),
            )),
            Err(err) => errores.push((ruta.display().to_string(), err.to_string())),
        }
    }
}

/// Sube `origenes` a `destino`.
pub fn subir(
    c: &Cliente,
    origenes: &[PathBuf],
    destino: &DestinoS3,
    o: &OpcionesSubida,
    ev: &mut dyn FnMut(&EventoNube),
    cancelar: &AtomicBool,
) -> Result<InformeNube, Error> {
    let carpeta = destino.es_carpeta(origenes.len());
    let mut lista = Vec::new();
    let mut saltados = Vec::new();
    let mut informe = InformeNube::default();
    for origen in origenes {
        let m = std::fs::symlink_metadata(origen).map_err(|e| Error::io(origen, e))?;
        let base = if carpeta {
            format!("{}{}", destino.prefijo, nombre(origen)?)
        } else {
            destino.prefijo.clone()
        };
        if m.is_dir() {
            recorrer(
                origen,
                &base,
                &mut lista,
                &mut saltados,
                &mut informe.errores,
            );
        } else if m.is_file() {
            lista.push(Pendiente {
                origen: origen.clone(),
                clave: base,
                tamano: m.len(),
            });
        } else {
            saltados.push((
                origen.display().to_string(),
                base,
                "no es un fichero ni una carpeta: no se sube".to_owned(),
            ));
        }
    }
    for (origen, clave, motivo) in saltados {
        informe.saltados += 1;
        ev(&EventoNube::Saltado {
            origen,
            clave,
            motivo,
        });
    }
    ev(&EventoNube::Inicio {
        ficheros: lista.len() as u64,
        bytes: lista.iter().map(|p| p.tamano).sum(),
    });
    let diario = DiarioNube::abrir(&o.diario)?;
    for p in &lista {
        if cancelar.load(Ordering::Relaxed) {
            informe.cancelada = true;
            break;
        }
        let origen = p.origen.display().to_string();
        match subir_fichero(c, &diario, destino, o, p, ev, cancelar, true) {
            Ok(Fin::Subido(v, reanudado)) => {
                informe.subidos += 1;
                informe.bytes += p.tamano;
                informe.bytes_reanudados += reanudado;
                if v == VerificacionNube::Tamano {
                    informe.sin_suma += 1;
                }
                ev(&EventoNube::Subido {
                    clave: p.clave.clone(),
                    tamano: p.tamano,
                    verificacion: v,
                });
            }
            Ok(Fin::YaEstaba) => {
                informe.ya_estaban += 1;
                ev(&EventoNube::Saltado {
                    origen,
                    clave: p.clave.clone(),
                    motivo: "ya subido (sin cambios desde la última vez)".to_owned(),
                });
            }
            Ok(Fin::Saltado(motivo)) => {
                informe.saltados += 1;
                ev(&EventoNube::Saltado {
                    origen,
                    clave: p.clave.clone(),
                    motivo,
                });
            }
            Err(Error::Cancelada) => {
                informe.cancelada = true;
                break;
            }
            Err(e) => {
                let texto = e.to_string();
                ev(&EventoNube::Error {
                    origen: origen.clone(),
                    clave: p.clave.clone(),
                    error: texto.clone(),
                });
                informe.errores.push((origen, texto));
            }
        }
    }
    Ok(informe)
}

/// Suma compuesta de S3 de unas partes: SHA-256 de la concatenación de los
/// SHA-256 de cada parte, en base64, con `-N`.
pub fn suma_compuesta(partes: &[Parte]) -> Option<String> {
    let mut todo = Vec::with_capacity(partes.len() * 32);
    for p in partes {
        todo.extend(firma::desde_base64(&p.sha256)?);
    }
    Some(format!(
        "{}-{}",
        firma::base64(&firma::sha256(&todo)),
        partes.len()
    ))
}

/// Compara la suma del servidor con la esperada (`b64` o `b64-N`).
fn misma_suma(servidor: &str, esperada: &str) -> bool {
    let base = |s: &str| s.split('-').next().unwrap_or(s).to_owned();
    base(servidor) == base(esperada)
}

/// Verifica el objeto subido con `HEAD`.
fn verificar(
    c: &Cliente,
    d: &DestinoS3,
    clave: &str,
    tamano: u64,
    suma: &str,
    del_completar: Option<String>,
) -> Result<VerificacionNube, Error> {
    let mal = |detalle: String| Error::Verificacion {
        clave: clave.to_owned(),
        detalle,
    };
    let h = c
        .cabeza(&d.cubo, clave)?
        .ok_or_else(|| mal("el objeto no está tras subirlo".to_owned()))?;
    if h.tamano != tamano {
        return Err(mal(format!(
            "tiene {} bytes y el origen {tamano}",
            h.tamano
        )));
    }
    match h.sha256.or(del_completar) {
        Some(s) if misma_suma(&s, suma) => Ok(VerificacionNube::Sha256),
        Some(s) => Err(mal(format!(
            "el SHA-256 del servidor ({s}) no es el del origen ({suma})"
        ))),
        None => Ok(VerificacionNube::Tamano),
    }
}

#[allow(clippy::too_many_arguments, reason = "función interna")]
fn subir_fichero(
    c: &Cliente,
    diario: &DiarioNube,
    d: &DestinoS3,
    o: &OpcionesSubida,
    p: &Pendiente,
    ev: &mut dyn FnMut(&EventoNube),
    cancelar: &AtomicBool,
    puede_reintentar: bool,
) -> Result<Fin, Error> {
    let (tamano, modificado) = firma_de(&p.origen)?;
    let origen = p.origen.display().to_string();
    let anotado = diario.fichero(&p.clave)?;
    // Una subida a medias de otra versión del origen: se cancela en el
    // servidor (que borra sus partes) y se empieza de nuevo.
    if let Some(EstadoFichero {
        estado: Estado::Subiendo { id, .. },
        ..
    }) = anotado
        .as_ref()
        .filter(|a| !(a.origen == origen && a.tamano == tamano && a.modificado_ns == modificado))
    {
        let _ = c.abortar(&d.cubo, &p.clave, id);
        let _ = diario.olvidar_partes(id);
        diario.olvidar_fichero(&p.clave)?;
    }
    let anotado = anotado
        .filter(|a| a.origen == origen && a.tamano == tamano && a.modificado_ns == modificado);
    let mut reanudar = None;
    match anotado.as_ref().map(|a| &a.estado) {
        Some(Estado::Hecho { .. }) => {
            if c.cabeza(&d.cubo, &p.clave)?
                .is_some_and(|h| h.tamano == tamano)
            {
                return Ok(Fin::YaEstaba);
            }
        }
        Some(Estado::Subiendo { id, tam_parte }) => reanudar = Some((id.clone(), *tam_parte)),
        None => {}
    }
    if reanudar.is_none() && !o.reemplazar && c.cabeza(&d.cubo, &p.clave)?.is_some() {
        return Ok(Fin::Saltado(
            "ya existe en el destino (con --si-existe reemplazar se sustituye)".to_owned(),
        ));
    }
    ev(&EventoNube::Fichero {
        origen: origen.clone(),
        clave: p.clave.clone(),
        tamano,
        reanudado: 0,
    });
    if reanudar.is_none() && tamano <= o.tam_parte {
        return subir_entero(c, diario, d, o, p, tamano, modificado);
    }
    let id_anterior = reanudar.as_ref().map(|(id, _)| id.clone());
    let r = subir_por_partes(
        c,
        diario,
        d,
        o,
        p,
        (tamano, modificado),
        reanudar,
        ev,
        cancelar,
    );
    match r {
        // La subida a medias ya no está: o se completó justo antes de un
        // corte (el objeto está y su suma es la de las partes anotadas) o
        // caducó, y se empieza de nuevo desde cero.
        Err(e) if puede_reintentar && e.codigo_s3() == Some("NoSuchUpload") => {
            if let Some(id) = id_anterior {
                let partes = diario.partes(&id)?;
                if let Some(suma) = suma_compuesta(&partes)
                    && let Some(h) = c.cabeza(&d.cubo, &p.clave)?
                    && h.tamano == tamano
                    && h.sha256.as_deref().is_some_and(|s| misma_suma(s, &suma))
                {
                    diario.anotar_fichero(
                        &p.clave,
                        &EstadoFichero {
                            origen,
                            tamano,
                            modificado_ns: modificado,
                            estado: Estado::Hecho { sha256: suma },
                        },
                    )?;
                    let _ = diario.olvidar_partes(&id);
                    return Ok(Fin::Subido(VerificacionNube::Sha256, tamano));
                }
                let _ = diario.olvidar_partes(&id);
            }
            diario.olvidar_fichero(&p.clave)?;
            subir_fichero(c, diario, d, o, p, ev, cancelar, false)
        }
        r => r,
    }
}

fn subir_entero(
    c: &Cliente,
    diario: &DiarioNube,
    d: &DestinoS3,
    o: &OpcionesSubida,
    p: &Pendiente,
    tamano: u64,
    modificado: i128,
) -> Result<Fin, Error> {
    let mut datos = Vec::with_capacity(usize::try_from(tamano).unwrap_or(0));
    File::open(&p.origen)
        .and_then(|f| f.take(tamano + 1).read_to_end(&mut datos))
        .map_err(|e| Error::io(&p.origen, e))?;
    if datos.len() as u64 != tamano || firma_de(&p.origen)? != (tamano, modificado) {
        return Err(Error::OrigenCambiado(p.origen.display().to_string()));
    }
    let suma = firma::base64(&firma::sha256(&datos));
    if c.poner(&d.cubo, &p.clave, &datos, &suma, !o.reemplazar)?
        .is_none()
    {
        return Ok(Fin::Saltado(
            "apareció en el destino mientras se subía: no se sobrescribe".to_owned(),
        ));
    }
    let v = verificar(c, d, &p.clave, tamano, &suma, None)?;
    diario.anotar_fichero(
        &p.clave,
        &EstadoFichero {
            origen: p.origen.display().to_string(),
            tamano,
            modificado_ns: modificado,
            estado: Estado::Hecho { sha256: suma },
        },
    )?;
    Ok(Fin::Subido(v, 0))
}

#[allow(clippy::too_many_arguments, reason = "función interna")]
fn subir_por_partes(
    c: &Cliente,
    diario: &DiarioNube,
    d: &DestinoS3,
    o: &OpcionesSubida,
    p: &Pendiente,
    (tamano, modificado): (u64, i128),
    reanudar: Option<(String, u64)>,
    ev: &mut dyn FnMut(&EventoNube),
    cancelar: &AtomicBool,
) -> Result<Fin, Error> {
    let origen = p.origen.display().to_string();
    let (id, tam_parte, mut hechas) = match reanudar {
        Some((id, tam_parte)) => {
            // Lo anotado que el servidor también tiene, con el mismo ETag.
            let en_servidor = c.partes(&d.cubo, &p.clave, &id)?.ok_or_else(|| Error::S3 {
                operacion: format!("ListParts {}", p.clave),
                estado: 404,
                codigo: Some("NoSuchUpload".to_owned()),
                mensaje: None,
            })?;
            let mut hechas = BTreeMap::new();
            for parte in diario.partes(&id)? {
                if en_servidor
                    .iter()
                    .any(|(n, e)| *n == parte.numero && *e == parte.etag)
                {
                    hechas.insert(parte.numero, parte);
                }
            }
            (id, tam_parte, hechas)
        }
        None => {
            // Partes de `tam_parte`, salvo que salgan más de 10 000: entonces,
            // las justas, redondeadas a MiB.
            let minimo = tamano.div_ceil(MAX_PARTES);
            let tam_parte = if minimo > o.tam_parte {
                minimo.div_ceil(1 << 20) << 20
            } else {
                o.tam_parte
            };
            let id = c.iniciar_partes(&d.cubo, &p.clave)?;
            diario.anotar_fichero(
                &p.clave,
                &EstadoFichero {
                    origen: origen.clone(),
                    tamano,
                    modificado_ns: modificado,
                    estado: Estado::Subiendo {
                        id: id.clone(),
                        tam_parte,
                    },
                },
            )?;
            (id, tam_parte, BTreeMap::new())
        }
    };
    let n_partes = u32::try_from(tamano.div_ceil(tam_parte).max(1)).unwrap_or(u32::MAX);
    let reanudado: u64 = hechas
        .keys()
        .map(|n| tam_parte.min(tamano - (u64::from(*n) - 1) * tam_parte))
        .sum();
    let mut f = File::open(&p.origen).map_err(|e| Error::io(&p.origen, e))?;
    let mut buffer = Vec::new();
    let mut hechos = reanudado;
    for n in 1..=n_partes {
        if hechas.contains_key(&n) {
            continue;
        }
        if cancelar.load(Ordering::Relaxed) {
            return Err(Error::Cancelada);
        }
        let desde = u64::from(n - 1) * tam_parte;
        let largo = tam_parte.min(tamano - desde);
        buffer.clear();
        f.seek(SeekFrom::Start(desde))
            .and_then(|_| (&mut f).take(largo).read_to_end(&mut buffer))
            .map_err(|e| Error::io(&p.origen, e))?;
        if buffer.len() as u64 != largo {
            let _ = c.abortar(&d.cubo, &p.clave, &id);
            return Err(Error::OrigenCambiado(origen));
        }
        let suma = firma::base64(&firma::sha256(&buffer));
        let etag = c.subir_parte(&d.cubo, &p.clave, &id, n, &buffer, &suma)?;
        let parte = Parte {
            numero: n,
            etag,
            sha256: suma,
        };
        diario.anotar_parte(&id, &parte)?;
        hechas.insert(n, parte);
        hechos += largo;
        ev(&EventoNube::Bytes {
            clave: p.clave.clone(),
            hechos,
            tamano,
        });
    }
    if firma_de(&p.origen)? != (tamano, modificado) {
        let _ = c.abortar(&d.cubo, &p.clave, &id);
        let _ = diario.olvidar_partes(&id);
        return Err(Error::OrigenCambiado(origen));
    }
    let partes: Vec<Parte> = hechas.into_values().collect();
    let suma = suma_compuesta(&partes)
        .ok_or_else(|| Error::Diario("suma de una parte no válida".to_owned()))?;
    let Some(del_completar) = c.completar(&d.cubo, &p.clave, &id, &partes, !o.reemplazar)? else {
        let _ = c.abortar(&d.cubo, &p.clave, &id);
        let _ = diario.olvidar_partes(&id);
        return Ok(Fin::Saltado(
            "apareció en el destino mientras se subía: no se sobrescribe".to_owned(),
        ));
    };
    let v = verificar(c, d, &p.clave, tamano, &suma, del_completar)?;
    diario.anotar_fichero(
        &p.clave,
        &EstadoFichero {
            origen,
            tamano,
            modificado_ns: modificado,
            estado: Estado::Hecho { sha256: suma },
        },
    )?;
    let _ = diario.olvidar_partes(&id);
    Ok(Fin::Subido(v, reanudado))
}
