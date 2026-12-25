// SPDX-License-Identifier: GPL-3.0-or-later

//! Fase 7 (`docs/diseno/fase7.md`):
//!
//! - `copyza fallo`: los datos del sistema para un informe de fallo y la
//!   dirección del formulario de GitHub (se abre solo con `--abrir`).
//! - `copyza distribucion` (oculta): lo que necesitan los paquetes y la web,
//!   sacado del propio programa para que nunca se desfase: páginas man y
//!   referencia de la CLI en Markdown y HTML generadas desde clap, el
//!   `Info.plist` de `Copyza.app`, y la verificación de una firma de
//!   actualizaciones (para probar en la CI el JSON que firma el release).

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use clap::{Args, Subcommand, ValueEnum};
use copyza_version::sistema::{self, DatosSistema, Plantilla};

use crate::codigos;

// ---------------------------------------------------------------------------
// copyza fallo
// ---------------------------------------------------------------------------

#[derive(Args, Debug)]
#[command(next_help_heading = "Opciones")]
pub struct ArgsFallo {
    /// Qué se quiere contar
    #[arg(long, value_enum, default_value = "fallo", value_name = "TIPO")]
    tipo: TipoInforme,
    /// Abre el formulario en el navegador (si no, solo se escribe la dirección)
    #[arg(long)]
    abrir: bool,
}

#[derive(ValueEnum, Clone, Copy, Debug)]
enum TipoInforme {
    /// Algo no funciona como debería
    Fallo,
    /// Se perdieron o dañaron ficheros (prioridad máxima)
    PerdidaDeDatos,
    /// Va más lento de lo esperado
    Rendimiento,
    /// Una idea o petición
    Idea,
}

impl From<TipoInforme> for Plantilla {
    fn from(t: TipoInforme) -> Self {
        match t {
            TipoInforme::Fallo => Plantilla::Fallo,
            TipoInforme::PerdidaDeDatos => Plantilla::PerdidaDeDatos,
            TipoInforme::Rendimiento => Plantilla::Rendimiento,
            TipoInforme::Idea => Plantilla::Idea,
        }
    }
}

/// Enseña los datos que irán en el informe y la dirección; con `--abrir`,
/// abre el navegador. Nada se envía: el usuario revisa el formulario y lo
/// manda él.
pub fn fallo(a: &ArgsFallo) -> u8 {
    let datos = DatosSistema::recoger();
    let url = datos.url_informe(a.tipo.into());
    println!(
        "Estos datos irán en el informe (sin nada personal; puedes cambiarlos en el formulario):\n"
    );
    for l in datos.texto().lines() {
        println!("  {l}");
    }
    println!("\nFormulario:\n  {url}");
    if a.abrir {
        if let Err(e) = sistema::abrir_en_navegador(&url) {
            eprintln!("copyza: no se pudo abrir el navegador: {e}");
            return codigos::FALLIDA;
        }
    } else {
        println!("\n(Con --abrir se abre en el navegador.)");
    }
    codigos::EXITO
}

// ---------------------------------------------------------------------------
// copyza distribucion (oculta)
// ---------------------------------------------------------------------------

#[derive(Args, Debug)]
pub struct ArgsDistribucion {
    #[command(subcommand)]
    accion: AccionDistribucion,
}

#[derive(Subcommand, Debug)]
enum AccionDistribucion {
    /// Páginas man (copyza.1, copyza-cp.1…) en CARPETA
    Man { carpeta: PathBuf },
    /// Referencia de la CLI en Markdown
    Markdown { fichero: PathBuf },
    /// Referencia de la CLI en HTML (para la web), en CARPETA/index.html
    Html { carpeta: PathBuf },
    /// `Info.plist` de Copyza.app
    InfoPlist { version: String },
    /// Versión para Windows Installer (fase7 §2.1)
    VersionMsi { version: String },
    /// Verifica un JSON de actualizaciones con su firma y una clave pública
    VerificarFirma {
        /// Fichero `.pub` de minisign o la línea de la clave
        #[arg(long)]
        clave: String,
        json: PathBuf,
        firma: PathBuf,
    },
}

pub fn distribucion(a: ArgsDistribucion) -> u8 {
    let r = match a.accion {
        AccionDistribucion::Man { carpeta } => man(&carpeta),
        AccionDistribucion::Markdown { fichero } => {
            fs::write(&fichero, markdown()).map_err(|e| format!("{}: {e}", fichero.display()))
        }
        AccionDistribucion::Html { carpeta } => html(&carpeta),
        AccionDistribucion::InfoPlist { version } => version
            .parse::<copyza_version::Version>()
            .map(|v| print!("{}", copyza_shell::info_plist_paquete(&v.numerica())))
            .map_err(|e| e.to_string()),
        AccionDistribucion::VersionMsi { version } => version
            .parse::<copyza_version::Version>()
            .map_err(|e| e.to_string())
            .and_then(|v| v.para_msi().ok_or_else(|| format!("{v} no cabe en MSI")))
            .map(|v| println!("{v}")),
        AccionDistribucion::VerificarFirma { clave, json, firma } => {
            verificar_firma(&clave, &json, &firma)
        }
    };
    match r {
        Ok(()) => codigos::EXITO,
        Err(e) => {
            eprintln!("copyza distribucion: {e}");
            codigos::FALLIDA
        }
    }
}

/// Las órdenes públicas: todas menos las ocultas.
fn ordenes(cmd: &clap::Command) -> Vec<&clap::Command> {
    cmd.get_subcommands().filter(|s| !s.is_hide_set()).collect()
}

fn man(carpeta: &Path) -> Result<(), String> {
    fs::create_dir_all(carpeta).map_err(|e| format!("{}: {e}", carpeta.display()))?;
    let cmd = crate::comando();
    let escribir = |nombre: &str, c: clap::Command| -> Result<(), String> {
        let ruta = carpeta.join(format!("{nombre}.1"));
        let mut f = fs::File::create(&ruta).map_err(|e| format!("{}: {e}", ruta.display()))?;
        clap_mangen::Man::new(c)
            .manual("Manual de Copyza")
            .source(format!("Copyza {}", copyza_version::VERSION))
            .render(&mut f)
            .map_err(|e| format!("{}: {e}", ruta.display()))
    };
    escribir("copyza", cmd.clone())?;
    for s in ordenes(&cmd) {
        let nombre = format!("copyza-{}", s.get_name());
        // Sin la feature `string` de clap: el nombre se cede (herramienta de
        // un solo uso).
        escribir(&nombre, s.clone().name(&*nombre.clone().leak()))?;
        for s2 in ordenes(s) {
            let nombre2 = format!("{nombre}-{}", s2.get_name());
            escribir(&nombre2, s2.clone().name(&*nombre2.clone().leak()))?;
        }
    }
    Ok(())
}

/// Ayuda larga de una orden (como `copyza ORDEN --help`), sin colores.
fn ayuda(cmd: &mut clap::Command, ruta: &[&str]) -> String {
    let mut c = cmd;
    for nombre in ruta {
        let Some(sub) = c.find_subcommand_mut(nombre) else {
            return String::new();
        };
        c = sub;
    }
    c.render_long_help().to_string()
}

/// Nombre de una orden y su descripción corta.
type NombreYAyuda = (String, String);

/// Las órdenes (y sus acciones) con su descripción corta y su ayuda.
fn secciones() -> Vec<(String, String, String)> {
    let mut cmd = crate::comando();
    cmd.build();
    let mut out = vec![(
        "copyza".to_owned(),
        cmd.get_about().map(ToString::to_string).unwrap_or_default(),
        ayuda(&mut cmd, &[]),
    )];
    let nombres: Vec<(String, String, Vec<NombreYAyuda>)> = ordenes(&cmd)
        .into_iter()
        .map(|s| {
            (
                s.get_name().to_owned(),
                s.get_about().map(ToString::to_string).unwrap_or_default(),
                ordenes(s)
                    .into_iter()
                    .map(|s2| {
                        (
                            s2.get_name().to_owned(),
                            s2.get_about().map(ToString::to_string).unwrap_or_default(),
                        )
                    })
                    .collect(),
            )
        })
        .collect();
    for (n, about, subs) in nombres {
        out.push((format!("copyza {n}"), about, ayuda(&mut cmd, &[&n])));
        for (n2, about2) in subs {
            out.push((
                format!("copyza {n} {n2}"),
                about2,
                ayuda(&mut cmd, &[&n, &n2]),
            ));
        }
    }
    out
}

fn ancla(titulo: &str) -> String {
    titulo.replace(' ', "-")
}

fn markdown() -> String {
    let mut s = format!(
        "# Referencia de la CLI de Copyza {}\n\n\
         Generada desde el programa (`copyza distribucion markdown`): es la misma \
         ayuda que `copyza ORDEN --help`.\n\n",
        copyza_version::VERSION
    );
    let secciones = secciones();
    for (t, about, _) in &secciones {
        let _ = writeln!(s, "- [`{t}`](#{}): {about}", ancla(t));
    }
    for (t, _, ayuda) in &secciones {
        let _ = write!(s, "\n## {t}\n\n```text\n{}\n```\n", ayuda.trim_end());
    }
    s
}

fn escapar_html(t: &str) -> String {
    t.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn html(carpeta: &Path) -> Result<(), String> {
    fs::create_dir_all(carpeta).map_err(|e| format!("{}: {e}", carpeta.display()))?;
    let secciones = secciones();
    let mut indice = String::new();
    let mut cuerpo = String::new();
    for (t, about, ayuda) in &secciones {
        let _ = writeln!(
            indice,
            "        <li><a href=\"#{a}\"><code>{t}</code></a> {about}</li>",
            a = ancla(t),
            t = escapar_html(t),
            about = escapar_html(about)
        );
        let _ = writeln!(
            cuerpo,
            "      <section id=\"{a}\">\n        <h2><code>{t}</code></h2>\n        <pre>{ayuda}</pre>\n      </section>",
            a = ancla(t),
            t = escapar_html(t),
            ayuda = escapar_html(ayuda.trim_end())
        );
    }
    let pagina = format!(
        r#"<!DOCTYPE html>
<html lang="es">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>CLI de Copyza {version}: referencia</title>
  <meta name="description" content="Referencia de la línea de órdenes de Copyza, generada desde el propio programa.">
  <link rel="icon" href="../icono.svg" type="image/svg+xml">
  <link rel="stylesheet" href="../estilo.css">
</head>
<body>
  <header class="cabecera">
    <a class="marca" href="../"><img src="../icono.svg" alt="" width="28" height="28"> Copyza</a>
    <nav><a href="../#descargar">Descargar</a> <a href="../en/" hreflang="en">English</a></nav>
  </header>
  <main class="documento">
    <h1>Referencia de la CLI <small>{version}</small></h1>
    <p>Generada desde el programa: es la misma ayuda que <code>copyza ORDEN --help</code>. También en <code>man copyza</code> con los paquetes de Linux.</p>
    <ul class="indice">
{indice}    </ul>
{cuerpo}  </main>
</body>
</html>
"#,
        version = escapar_html(copyza_version::VERSION),
    );
    let ruta = carpeta.join("index.html");
    fs::write(&ruta, pagina).map_err(|e| format!("{}: {e}", ruta.display()))
}

fn verificar_firma(clave: &str, json: &Path, firma: &Path) -> Result<(), String> {
    let texto_clave = if Path::new(clave).is_file() {
        fs::read_to_string(clave).map_err(|e| format!("{clave}: {e}"))?
    } else {
        clave.to_owned()
    };
    let clave = copyza_version::actualizar::leer_clave(&texto_clave)
        .ok_or_else(|| "la clave pública no es válida".to_owned())?;
    let datos = fs::read(json).map_err(|e| format!("{}: {e}", json.display()))?;
    let firma = fs::read_to_string(firma).map_err(|e| format!("{}: {e}", firma.display()))?;
    let m = copyza_version::actualizar::verificar_manifiesto(&datos, &firma, &clave)
        .map_err(|e| e.to_string())?;
    println!(
        "Firma válida: Copyza {} con {} artefactos",
        m.version,
        m.artefactos.len()
    );
    Ok(())
}
