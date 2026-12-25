// SPDX-License-Identifier: GPL-3.0-or-later

//! Thunar: acciones propias en `~/.config/Thunar/uca.xml` (fase4 §4.3).
//!
//! Ese fichero es del usuario y Thunar lo reescribe entero cuando se editan
//! las acciones desde su ventana. Por eso:
//! - no hay comentarios de marca (Thunar los borraría): la marca va en el
//!   `unique-id` de cada `<action>` nuestra, que Thunar conserva;
//! - se edita como texto, quitando o metiendo solo bloques `<action>…</action>`
//!   enteros: lo demás queda byte a byte como estaba;
//! - si el usuario no tiene `uca.xml`, Thunar usa el del sistema
//!   (`/etc/xdg/Thunar/uca.xml`, con «Abrir terminal aquí»). Crear uno solo
//!   con lo nuestro le quitaría esas acciones, así que se parte de una copia
//!   del del sistema; al quitar, si lo que queda es esa copia tal cual, se
//!   borra y Thunar vuelve a usar el del sistema.

use std::io;
use std::path::PathBuf;

use crate::comillas::{sh, xml};
use crate::ficheros::{Carpetas, escribir, leer_si_existe};
use crate::{Entorno, Error, Estado, Informe, MARCA, Textos};

/// Lo que es `uca.xml` sin acciones.
const VACIO: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<actions>\n</actions>\n";

const IDS: [&str; 3] = ["copiar", "mover", "aqui"];

fn ruta(e: &Entorno) -> PathBuf {
    e.config.join("Thunar/uca.xml")
}

/// El `uca.xml` del sistema, el que Thunar usa si el usuario no tiene uno.
fn del_sistema(e: &Entorno) -> Option<String> {
    e.config_sistema
        .iter()
        .find_map(|d| std::fs::read_to_string(d.join("Thunar/uca.xml")).ok())
}

/// Nuestros bloques, en el formato en que los escribe Thunar.
fn acciones(e: &Entorno) -> Result<String, Error> {
    // Thunar sustituye %F por las rutas ya entre comillas, parte la línea
    // como una shell y convierte %% en %.
    let app = sh(e.app_texto()?).replace('%', "%%");
    let t = Textos::de(e.idioma);
    let accion = |id: &str, nombre: &str, args: &str, ficheros: bool| {
        let tipos = if ficheros {
            "\t<directories/>\n\t<audio-files/>\n\t<image-files/>\n\t<other-files/>\n\t<text-files/>\n\t<video-files/>\n"
        } else {
            "\t<directories/>\n"
        };
        format!(
            "<action>\n\t<icon>edit-copy</icon>\n\t<name>{}</name>\n\t<submenu></submenu>\n\
             \t<unique-id>{MARCA}-{id}</unique-id>\n\t<command>{}</command>\n\
             \t<description>{}</description>\n\t<range></range>\n\t<patterns>*</patterns>\n\
             {tipos}</action>\n",
            xml(nombre),
            xml(&format!("{app} {args}")),
            xml(t.comentario),
        )
    };
    Ok([
        accion(IDS[0], t.copiar, "--nueva -- %F", true),
        accion(IDS[1], t.mover, "--nueva --mover -- %F", true),
        // Solo carpetas: sale al pulsar en una carpeta y en el fondo.
        accion(IDS[2], t.aqui, "--pegar-en %f", false),
    ]
    .concat())
}

/// `texto` sin los bloques `<action>` que llevan la marca. Cada bloque se
/// quita con su línea si la ocupa entera; si comparte línea con otra cosa,
/// solo el bloque.
pub(crate) fn sin_las_nuestras(texto: &str) -> String {
    let mut fuera = String::with_capacity(texto.len());
    let mut desde = 0;
    while let Some(i) = texto[desde..].find("<action>").map(|i| desde + i) {
        let Some(fin) = texto[i..]
            .find("</action>")
            .map(|f| i + f + "</action>".len())
        else {
            break;
        };
        let bloque = &texto[i..fin];
        if !bloque.contains(MARCA) {
            fuera.push_str(&texto[desde..fin]);
            desde = fin;
            continue;
        }
        // La línea entera si antes y después del bloque solo hay espacio en
        // blanco (y lo de antes no es de un bloque ya copiado).
        let inicio_linea = texto[..i].rfind('\n').map_or(0, |n| n + 1);
        let resto = &texto[fin..];
        let hasta_salto = resto.find('\n').map_or(resto.len(), |n| n + 1);
        let linea_entera = inicio_linea >= desde
            && texto[inicio_linea..i].trim().is_empty()
            && resto[..hasta_salto].trim().is_empty();
        let (inicio, final_) = if linea_entera {
            (inicio_linea, fin + hasta_salto)
        } else {
            (i, fin)
        };
        fuera.push_str(&texto[desde..inicio]);
        desde = final_;
    }
    fuera.push_str(&texto[desde..]);
    fuera
}

pub fn instalar(e: &Entorno) -> Result<Vec<String>, Error> {
    let ruta = ruta(e);
    let actual = match leer_si_existe(&ruta)? {
        Some(t) => t,
        None => del_sistema(e).unwrap_or_else(|| VACIO.to_owned()),
    };
    let limpio = sin_las_nuestras(&actual);
    let Some(pos) = limpio.rfind("</actions>") else {
        // No se entiende: mejor no tocarlo.
        return Err(Error::Io(
            ruta.display().to_string(),
            io::Error::new(
                io::ErrorKind::InvalidData,
                "no tiene </actions>; no se toca",
            ),
        ));
    };
    let mut nuevo = String::with_capacity(limpio.len() + 2048);
    nuevo.push_str(&limpio[..pos]);
    if !(nuevo.is_empty() || nuevo.ends_with('\n')) {
        nuevo.push('\n');
    }
    nuevo.push_str(&acciones(e)?);
    nuevo.push_str(&limpio[pos..]);
    let mut carpetas = Carpetas::leer(e);
    let r = (|| {
        if let Some(p) = ruta.parent() {
            carpetas.crear(p)?;
        }
        escribir(&ruta, nuevo.as_bytes(), false)
    })();
    carpetas.guardar(e)?;
    r.map(|()| vec![format!("{} (3 acciones)", ruta.display())])
}

pub fn quitar(e: &Entorno) -> Result<Vec<String>, Error> {
    let ruta = ruta(e);
    let mut hechos = Vec::new();
    if let Some(texto) = leer_si_existe(&ruta)?
        && texto.contains(MARCA)
    {
        let limpio = sin_las_nuestras(&texto);
        let copia_del_sistema = del_sistema(e).is_some_and(|s| s == limpio) || limpio == VACIO;
        if copia_del_sistema {
            std::fs::remove_file(&ruta).map_err(|er| Error::Io(ruta.display().to_string(), er))?;
            hechos.push(format!(
                "{} (era una copia del del sistema)",
                ruta.display()
            ));
        } else {
            escribir(&ruta, limpio.as_bytes(), false)?;
            hechos.push(format!("{} (3 acciones)", ruta.display()));
        }
    }
    let mut carpetas = Carpetas::leer(e);
    carpetas.recoger();
    carpetas.guardar(e)?;
    Ok(hechos)
}

pub fn estado(e: &Entorno) -> Result<Informe, Error> {
    let ruta = ruta(e);
    let texto = leer_si_existe(&ruta)?.unwrap_or_default();
    let puestas = IDS
        .iter()
        .filter(|id| texto.contains(&format!("<unique-id>{MARCA}-{id}</unique-id>")))
        .count();
    Ok(Informe {
        estado: match puestas {
            0 => Estado::No,
            3 => Estado::Si,
            _ => Estado::Parcial,
        },
        detalle: vec![format!("{puestas} de 3 acciones en {}", ruta.display())],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quita_solo_los_bloques_marcados() {
        let t = format!(
            "<actions>\n<action>\n\t<unique-id>1-1</unique-id>\n</action>\n\
             <action>\n\t<unique-id>{MARCA}-copiar</unique-id>\n</action>\n\
             <action><unique-id>2-2</unique-id></action><action><unique-id>{MARCA}-x</unique-id></action>\n\
             </actions>\n"
        );
        assert_eq!(
            sin_las_nuestras(&t),
            "<actions>\n<action>\n\t<unique-id>1-1</unique-id>\n</action>\n\
             <action><unique-id>2-2</unique-id></action>\n</actions>\n"
        );
    }

    #[test]
    fn sin_bloques_nuestros_no_cambia_nada() {
        let t = "<?xml?>\n<actions>\n<action>\n<x/>\n</action>\n</actions>";
        assert_eq!(sin_las_nuestras(t), t);
        assert_eq!(sin_las_nuestras("<actions><action>"), "<actions><action>");
    }
}
