// SPDX-License-Identifier: GPL-3.0-or-later

//! Windows: menú contextual del Explorador y sustitución opcional de Ctrl+V
//! (fase4 §3).
//!
//! - **Menú contextual**: verbos estáticos en `HKCU\Software\Classes`, sin
//!   administrador y sin ninguna DLL dentro del Explorador. Cada verbo lleva
//!   el valor [`MARCA`]: `quitar` solo borra los que lo tienen.
//! - **Pegado** ([`pegado`]): un proceso aparte (`copyza-app
//!   --pegado-explorador`) con un gancho de teclado de bajo nivel, que no se
//!   inyecta en el Explorador. Se enciende con `SustituirPegado` en
//!   `HKCU\Software\Copyza\Integracion` y arranca con la sesión desde `Run`.
//! - **Portapapeles** ([`portapapeles`]): los ficheros copiados o cortados en
//!   el Explorador (`CF_HDROP` y `Preferred DropEffect`).

pub mod pegado;
pub mod portapapeles;
pub mod registro;

use crate::{Entorno, Error, Estado, Informe, MARCA, Opciones, Textos};
use registro::Clave;

/// Claves que se tocan, relativas a `HKEY_CURRENT_USER`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Raices {
    /// Clases (`Software\Classes`).
    pub clases: String,
    /// Ajustes de Copyza (`Software\Copyza\Integracion`).
    pub copyza: String,
    /// Arranque con la sesión (`Software\Microsoft\Windows\CurrentVersion\Run`).
    pub inicio: String,
}

impl Default for Raices {
    fn default() -> Self {
        Self {
            clases: r"Software\Classes".to_owned(),
            copyza: r"Software\Copyza\Integracion".to_owned(),
            inicio: r"Software\Microsoft\Windows\CurrentVersion\Run".to_owned(),
        }
    }
}

impl Raices {
    /// Las mismas, debajo de `HKCU\Software\<prefijo>` (para los tests).
    pub fn de_pruebas(prefijo: &str) -> Self {
        let d = Self::default();
        let base = format!(r"Software\{prefijo}");
        Self {
            clases: format!(r"{base}\{}", d.clases),
            copyza: format!(r"{base}\{}", d.copyza),
            inicio: format!(r"{base}\{}", d.inicio),
        }
    }
}

/// Nombre del valor de `Run` y del de `Integracion`.
const VALOR_INICIO: &str = "CopyzaPegado";
const VALOR_SUSTITUIR: &str = "SustituirPegado";

/// Un verbo: clase, nombre de la clave, texto y argumentos.
struct Verbo {
    clase: &'static str,
    clave: &'static str,
    texto: &'static str,
    args: &'static str,
}

fn verbos(t: &Textos) -> [Verbo; 6] {
    [
        // Ficheros y carpetas seleccionados. Con varios, el Explorador lanza
        // un proceso por elemento (`MultiSelectModel` = `Player`, sin el
        // tope de 15) y la instancia única los junta en la misma «Nueva
        // copia».
        Verbo {
            clase: "AllFilesystemObjects",
            clave: "Copyza.Copiar",
            texto: t.copiar,
            args: r#"--nueva -- "%1""#,
        },
        Verbo {
            clase: "AllFilesystemObjects",
            clave: "Copyza.Mover",
            texto: t.mover,
            args: r#"--nueva --mover -- "%1""#,
        },
        // El fondo de una carpeta: pegar lo copiado o cortado.
        Verbo {
            clase: r"Directory\Background",
            clave: "Copyza.Pegar",
            texto: t.pegar,
            args: r#"--pegar-en "%V""#,
        },
        Verbo {
            clase: r"Directory\Background",
            clave: "Copyza.MoverAqui",
            texto: t.mover_aqui,
            args: r#"--mover --pegar-en "%V""#,
        },
        // Una carpeta o una unidad: pegar dentro.
        Verbo {
            clase: "Directory",
            clave: "Copyza.Pegar",
            texto: t.pegar,
            args: r#"--pegar-en "%1""#,
        },
        Verbo {
            clase: "Drive",
            clave: "Copyza.Pegar",
            texto: t.pegar,
            args: r#"--pegar-en "%1""#,
        },
    ]
}

fn ruta_verbo(r: &Raices, v: &Verbo) -> String {
    format!(r"{}\{}\shell\{}", r.clases, v.clase, v.clave)
}

fn io_clave(ruta: &str) -> impl FnOnce(std::io::Error) -> Error + '_ {
    move |e| Error::Io(format!(r"HKCU\{ruta}"), e)
}

/// La línea de órdenes de `copyza-app` con sus argumentos.
fn orden(app: &str, args: &str) -> String {
    format!(r#""{app}" {args}"#)
}

pub fn instalar(e: &Entorno, o: &Opciones) -> Result<Vec<String>, Error> {
    let app = e.app_texto()?;
    let t = Textos::de(e.idioma);
    let mut hechos = Vec::new();
    for v in verbos(&t) {
        let ruta = ruta_verbo(&e.registro, &v);
        // Uno del usuario con el mismo nombre (sin la marca) no se pisa.
        if let Some(c) = Clave::abrir(&ruta).map_err(io_clave(&ruta))?
            && c.texto(MARCA).map_err(io_clave(&ruta))?.is_none()
        {
            hechos.push(format!(
                r"HKCU\{ruta}: ya existe y no es de Copyza; se deja"
            ));
            continue;
        }
        let c = Clave::crear(&ruta).map_err(io_clave(&ruta))?;
        c.poner_texto("MUIVerb", v.texto).map_err(io_clave(&ruta))?;
        c.poner_texto("Icon", &format!("{app},0"))
            .map_err(io_clave(&ruta))?;
        c.poner_texto("MultiSelectModel", "Player")
            .map_err(io_clave(&ruta))?;
        c.poner_texto(MARCA, "1").map_err(io_clave(&ruta))?;
        let ruta_orden = format!(r"{ruta}\command");
        Clave::crear(&ruta_orden)
            .and_then(|c| c.poner_texto("", &orden(app, v.args)))
            .map_err(io_clave(&ruta_orden))?;
        hechos.push(format!(r"HKCU\{ruta}"));
    }
    if o.sustituir_pegado {
        let r = &e.registro;
        Clave::crear(&r.copyza)
            .and_then(|c| c.poner_dword(VALOR_SUSTITUIR, 1))
            .map_err(io_clave(&r.copyza))?;
        Clave::crear(&r.inicio)
            .and_then(|c| c.poner_texto(VALOR_INICIO, &orden(app, "--pegado-explorador")))
            .map_err(io_clave(&r.inicio))?;
        hechos.push(format!(r"HKCU\{}\{VALOR_SUSTITUIR}", r.copyza));
        hechos.push(format!(r"HKCU\{}\{VALOR_INICIO}", r.inicio));
        if e.refrescar {
            // Que valga ya, sin esperar a la próxima sesión.
            let _ = std::process::Command::new(&e.app)
                .arg("--pegado-explorador")
                .spawn();
        }
    } else {
        // Instalar sin la opción la apaga si estaba.
        quitar_pegado(e, &mut hechos)?;
    }
    Ok(hechos)
}

fn quitar_pegado(e: &Entorno, hechos: &mut Vec<String>) -> Result<(), Error> {
    let r = &e.registro;
    if let Some(c) = Clave::abrir(&r.copyza).map_err(io_clave(&r.copyza))?
        && c.dword(VALOR_SUSTITUIR)
            .map_err(io_clave(&r.copyza))?
            .is_some()
    {
        c.borrar_valor(VALOR_SUSTITUIR)
            .map_err(io_clave(&r.copyza))?;
        hechos.push(format!(r"HKCU\{}\{VALOR_SUSTITUIR}", r.copyza));
    }
    // `Integracion` y `Copyza`, si se quedaron vacías.
    registro::borrar_si_vacia(&r.copyza).map_err(io_clave(&r.copyza))?;
    if let Some((padre, _)) = r.copyza.rsplit_once('\\') {
        registro::borrar_si_vacia(padre).map_err(io_clave(padre))?;
    }
    // El valor de `Run`, solo si es el nuestro.
    if let Some(c) = Clave::abrir(&r.inicio).map_err(io_clave(&r.inicio))?
        && c.texto(VALOR_INICIO)
            .map_err(io_clave(&r.inicio))?
            .is_some_and(|v| v.contains("--pegado-explorador"))
    {
        c.borrar_valor(VALOR_INICIO).map_err(io_clave(&r.inicio))?;
        hechos.push(format!(r"HKCU\{}\{VALOR_INICIO}", r.inicio));
    }
    // El proceso del pegado lo ve en unos segundos y se cierra solo.
    Ok(())
}

pub fn quitar(e: &Entorno) -> Result<Vec<String>, Error> {
    let t = Textos::de(e.idioma);
    let mut hechos = Vec::new();
    for v in verbos(&t) {
        let ruta = ruta_verbo(&e.registro, &v);
        let Some(c) = Clave::abrir(&ruta).map_err(io_clave(&ruta))? else {
            continue;
        };
        if c.texto(MARCA).map_err(io_clave(&ruta))?.is_none() {
            hechos.push(format!(r"HKCU\{ruta}: no es de Copyza; se deja"));
            continue;
        }
        drop(c);
        registro::borrar_arbol(&ruta).map_err(io_clave(&ruta))?;
        hechos.push(format!(r"HKCU\{ruta}"));
        // `shell` y la clase, si se crearon para esto y quedaron vacías.
        let shell = format!(r"{}\{}\shell", e.registro.clases, v.clase);
        if registro::borrar_si_vacia(&shell).map_err(io_clave(&shell))? {
            let mut clase = format!(r"{}\{}", e.registro.clases, v.clase);
            loop {
                if !registro::borrar_si_vacia(&clase).map_err(io_clave(&clase))? {
                    break;
                }
                // `Directory\Background` → `Directory`, sin pasar de Classes.
                match clase.rsplit_once('\\') {
                    Some((padre, _)) if padre.len() > e.registro.clases.len() => {
                        clase = padre.to_owned();
                    }
                    _ => break,
                }
            }
        }
    }
    quitar_pegado(e, &mut hechos)?;
    Ok(hechos)
}

pub fn estado(e: &Entorno) -> Result<Informe, Error> {
    let t = Textos::de(e.idioma);
    let mut detalle = Vec::new();
    let mut puestos = 0;
    let todos = verbos(&t);
    for v in &todos {
        let ruta = ruta_verbo(&e.registro, v);
        let si = Clave::abrir(&ruta)
            .ok()
            .flatten()
            .is_some_and(|c| c.texto(MARCA).ok().flatten().is_some());
        puestos += usize::from(si);
        detalle.push(format!("{} HKCU\\{ruta}", if si { "sí" } else { "no" }));
    }
    let pegado = sustitucion_activa(&e.registro);
    detalle.push(format!(
        "sustitución de Ctrl+V: {}",
        if pegado { "activada" } else { "desactivada" }
    ));
    Ok(Informe {
        estado: match puestos {
            0 => Estado::No,
            n if n == todos.len() => Estado::Si,
            _ => Estado::Parcial,
        },
        detalle,
    })
}

/// Si está pedida la sustitución de Ctrl+V.
pub fn sustitucion_activa(r: &Raices) -> bool {
    Clave::abrir(&r.copyza)
        .ok()
        .flatten()
        .and_then(|c| c.dword(VALOR_SUSTITUIR).ok().flatten())
        .is_some_and(|v| v != 0)
}
