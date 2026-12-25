// SPDX-License-Identifier: GPL-3.0-or-later

//! Manifiesto de una carpeta (`copyza manifiesto`) y ficheros que sobran al
//! verificar contra un manifiesto (`docs/diseno/fase8.md` §2).

use std::collections::HashSet;
use std::fs::File;
use std::io::{BufWriter, Read};
use std::path::{Path, PathBuf};

use copyza_hash::manifiesto::{self as formato, EntradaManifiesto};
use copyza_hash::{Algoritmo, HashEnFlujo};

use super::recuperacion::{self, Codificador, ResumenRegistro};
use super::{ErrorIntegridad, TipoArbol, bytes_con_barras, recorrer, temporal_junto_a};

/// Opciones de [`generar`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpcionesManifiesto {
    /// BLAKE3 (`b3sum`) o SHA-256 (`sha256sum`).
    pub algoritmo: Algoritmo,
    /// Porcentaje de redundancia del registro de recuperación (1-100);
    /// `None`, sin registro.
    pub recuperacion: Option<u32>,
}

impl Default for OpcionesManifiesto {
    fn default() -> Self {
        Self {
            algoritmo: Algoritmo::Blake3,
            recuperacion: None,
        }
    }
}

/// Resultado de [`generar`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifiestoGenerado {
    /// Ficheros en el manifiesto.
    pub ficheros: u64,
    /// Bytes leídos.
    pub bytes: u64,
    /// Enlaces y entradas especiales que no entran.
    pub omitidos: u64,
    /// El registro de recuperación, si se pidió.
    pub recuperacion: Option<(PathBuf, ResumenRegistro)>,
}

/// `true` si `rel` (dentro de `carpeta`) es el manifiesto `salida`, su
/// registro o un temporal de Copyza de cualquiera de ellos.
fn es_propio(carpeta: &Path, rel: &Path, salida: &Path) -> bool {
    let ruta = carpeta.join(rel);
    let registro = recuperacion::ruta_registro(salida);
    if ruta == salida || ruta == registro {
        return true;
    }
    [salida, registro.as_path()].iter().any(|p| {
        [
            temporal_junto_a(p, "manifiesto"),
            temporal_junto_a(p, "rec"),
        ]
        .contains(&ruta)
    })
}

/// Escribe el manifiesto de `carpeta` en `salida` (y, si se pide, su
/// registro de recuperación en `salida.copyza-rec`), leyendo cada fichero
/// una sola vez. Rutas relativas a `carpeta` con `/`, en orden. Los enlaces
/// simbólicos no entran (no tienen contenido propio). Si `salida` está dentro
/// de `carpeta`, no entra en sí mismo.
///
/// Todo se escribe en temporales que se renombran al final: un fallo a
/// mitad (fichero ilegible, que cambia mientras se lee, disco lleno) no deja
/// un manifiesto a medias ni pisa uno anterior.
pub fn generar(
    carpeta: &Path,
    salida: &Path,
    opciones: OpcionesManifiesto,
) -> Result<ManifiestoGenerado, ErrorIntegridad> {
    if opciones.algoritmo == Algoritmo::Xxh3_128 {
        return Err(ErrorIntegridad::Peticion(
            "el manifiesto es BLAKE3 o SHA-256".to_owned(),
        ));
    }
    let carpeta = std::path::absolute(carpeta).map_err(|e| ErrorIntegridad::io(carpeta, e))?;
    let salida = std::path::absolute(salida).map_err(|e| ErrorIntegridad::io(salida, e))?;
    if !std::fs::metadata(&carpeta).is_ok_and(|m| m.is_dir()) {
        return Err(ErrorIntegridad::Peticion(format!(
            "«{}» no es una carpeta",
            carpeta.display()
        )));
    }
    let arbol = recorrer(&carpeta, &|rel| es_propio(&carpeta, rel, &salida));
    if let Some((ruta, e)) = arbol.errores.into_iter().next() {
        return Err(ErrorIntegridad::io(&ruta, e));
    }
    let omitidos = arbol
        .entradas
        .iter()
        .filter(|e| matches!(e.tipo, TipoArbol::Enlace | TipoArbol::Especial))
        .count() as u64;
    let ficheros: Vec<_> = arbol
        .entradas
        .into_iter()
        .filter(|e| e.tipo == TipoArbol::Fichero)
        .collect();

    let ruta_rec = recuperacion::ruta_registro(&salida);
    let mut codificador = match opciones.recuperacion {
        Some(pct) => Some(Codificador::nuevo(
            &ruta_rec,
            ficheros
                .iter()
                .map(|f| (bytes_con_barras(&f.rel), f.tamano))
                .collect(),
            pct,
        )?),
        None => None,
    };

    let mut entradas = Vec::with_capacity(ficheros.len());
    let mut buf = vec![0u8; 1 << 20];
    let mut bytes = 0u64;
    let mut leer_todo = |codificador: &mut Option<Codificador>| -> Result<(), ErrorIntegridad> {
        for (i, f) in ficheros.iter().enumerate() {
            let ruta = carpeta.join(&f.rel);
            let mut fichero = File::open(&ruta).map_err(|e| ErrorIntegridad::io(&ruta, e))?;
            let mut hash = HashEnFlujo::para_fichero(opciones.algoritmo, f.tamano);
            let mut b3 = (codificador.is_some() && opciones.algoritmo != Algoritmo::Blake3)
                .then(|| HashEnFlujo::para_fichero(Algoritmo::Blake3, f.tamano));
            let mut leidos = 0u64;
            loop {
                let n = match fichero.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(ErrorIntegridad::io(&ruta, e)),
                };
                leidos += n as u64;
                if leidos > f.tamano {
                    break;
                }
                hash.actualizar(&buf[..n]);
                if let Some(h) = &mut b3 {
                    h.actualizar(&buf[..n]);
                }
                if let Some(c) = codificador.as_mut() {
                    c.alimentar(&buf[..n])?;
                }
            }
            if leidos != f.tamano {
                return Err(ErrorIntegridad::io(
                    &ruta,
                    std::io::Error::other("cambió de tamaño mientras se leía"),
                ));
            }
            bytes += leidos;
            let huella = hash.finalizar();
            if let Some(c) = codificador.as_mut() {
                let h = b3.map_or(huella, HashEnFlujo::finalizar);
                let mut b = [0u8; 32];
                b.copy_from_slice(h.como_bytes());
                c.huella_fichero(i, b);
            }
            entradas.push(EntradaManifiesto {
                ruta: bytes_con_barras(&f.rel),
                huella,
            });
        }
        Ok(())
    };
    if let Err(e) = leer_todo(&mut codificador) {
        if let Some(c) = codificador {
            c.descartar();
        }
        return Err(e);
    }

    // Manifiesto a un temporal; después el registro y, al final, el
    // manifiesto en su sitio.
    let temporal = temporal_junto_a(&salida, "manifiesto");
    let escribir = || -> Result<(), ErrorIntegridad> {
        let f = File::create(&temporal).map_err(|e| ErrorIntegridad::io(&temporal, e))?;
        let mut w = BufWriter::new(f);
        formato::escribir(&mut w, &entradas)?;
        w.into_inner()
            .map_err(|e| ErrorIntegridad::io(&temporal, e.into_error()))?
            .sync_all()
            .map_err(|e| ErrorIntegridad::io(&temporal, e))
    };
    if let Err(e) = escribir() {
        let _ = std::fs::remove_file(&temporal);
        if let Some(c) = codificador {
            c.descartar();
        }
        return Err(e);
    }
    let recuperacion = match codificador {
        Some(c) => match c.terminar() {
            Ok(r) => Some((ruta_rec, r)),
            Err(e) => {
                let _ = std::fs::remove_file(&temporal);
                return Err(e);
            }
        },
        None => None,
    };
    if let Err(e) = std::fs::rename(&temporal, &salida) {
        let _ = std::fs::remove_file(&temporal);
        return Err(ErrorIntegridad::io(&salida, e));
    }
    super::sincronizar_carpeta_de(&salida);
    Ok(ManifiestoGenerado {
        ficheros: entradas.len() as u64,
        bytes,
        omitidos,
        recuperacion,
    })
}

/// Lee un manifiesto entero y comprueba que todas sus rutas son seguras.
pub fn leer(
    manifiesto: &Path,
    algoritmo: Algoritmo,
) -> Result<Vec<EntradaManifiesto>, ErrorIntegridad> {
    let f = File::open(manifiesto).map_err(|e| ErrorIntegridad::io(manifiesto, e))?;
    let entradas = formato::leer(&mut std::io::BufReader::new(f), algoritmo)?;
    for e in &entradas {
        super::ruta_segura(&e.ruta, manifiesto)?;
    }
    Ok(entradas)
}

/// Ficheros de `carpeta` que no están en el manifiesto (ni son el propio
/// manifiesto o su registro). Rutas relativas, en orden. Los enlaces no
/// cuentan (el manifiesto no los recoge).
pub fn sobrantes(
    carpeta: &Path,
    manifiesto: &Path,
    entradas: &[EntradaManifiesto],
) -> Vec<PathBuf> {
    let carpeta = std::path::absolute(carpeta).unwrap_or_else(|_| carpeta.to_path_buf());
    let manifiesto = std::path::absolute(manifiesto).unwrap_or_else(|_| manifiesto.to_path_buf());
    let conocidas: HashSet<&[u8]> = entradas.iter().map(|e| e.ruta.as_slice()).collect();
    recorrer(&carpeta, &|rel| es_propio(&carpeta, rel, &manifiesto))
        .entradas
        .into_iter()
        .filter(|e| {
            e.tipo == TipoArbol::Fichero && !conocidas.contains(bytes_con_barras(&e.rel).as_slice())
        })
        .map(|e| e.rel)
        .collect()
}
