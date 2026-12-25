// SPDX-License-Identifier: GPL-3.0-or-later

//! Linux y BSD: el `.desktop` de la aplicación y las acciones de Nautilus,
//! Dolphin y Nemo (fase4 §4). Thunar va aparte ([`crate::thunar`]) porque
//! sus acciones están en un fichero compartido con las del usuario.
//!
//! Las tres acciones, en todos:
//! - «Copiar con Copyza…» y «Mover con Copyza…» sobre lo seleccionado:
//!   `copyza-app --nueva [--mover] -- RUTAS…` abre «Nueva copia» con esos
//!   orígenes y pide el destino.
//! - «Copiar aquí con Copyza…» sobre una carpeta o el fondo de una:
//!   `copyza-app --pegar-en CARPETA` abre «Nueva copia» hacia esa carpeta.

use std::path::Path;

use crate::comillas::{exec_desktop, sh, valor_glib};
use crate::ficheros::Fichero;
use crate::{Entorno, Error, MARCA, Textos};

/// Icono del tema (estándar de freedesktop) hasta que Copyza tenga el suyo
/// (Fase 7).
const ICONO: &str = "edit-copy";

/// `applications/copyza.desktop`.
pub fn escritorio(e: &Entorno) -> Result<Vec<Fichero>, Error> {
    let app = exec_desktop(e.app_texto()?);
    let t = Textos::de(e.idioma);
    let contenido = format!(
        "[Desktop Entry]
Type=Application
Version=1.5
Name=Copyza
GenericName={generico}
Comment={comentario}
Exec={app} --nueva -- %F
Icon={ICONO}
Terminal=false
StartupNotify=true
Categories=Utility;FileTools;
MimeType=inode/directory;application/octet-stream;
Keywords=copy;move;verify;copiar;mover;verificar;
{MARCA}=true
",
        generico = t.generico,
        comentario = t.comentario,
    );
    Ok(vec![Fichero::nuevo(
        e.datos.join("applications/copyza.desktop"),
        contenido,
        false,
    )])
}

/// Si nautilus-python está instalado (su módulo para Nautilus 4 o 3).
pub fn hay_nautilus_python() -> bool {
    const BASES: [&str; 4] = [
        "/usr/lib",
        "/usr/lib64",
        "/usr/lib/x86_64-linux-gnu",
        "/usr/lib/aarch64-linux-gnu",
    ];
    BASES.iter().any(|b| {
        ["nautilus/extensions-4", "nautilus/extensions-3.0"]
            .iter()
            .any(|d| Path::new(b).join(d).join("libnautilus-python.so").is_file())
    })
}

/// Con nautilus-python, una extensión que pone las acciones en el primer
/// nivel del menú; sin él, scripts (en el submenú «Scripts»). No las dos:
/// saldrían repetidas.
pub fn nautilus(e: &Entorno) -> Result<Vec<Fichero>, Error> {
    let app = e.app_texto()?;
    let t = Textos::de(e.idioma);
    if e.nautilus_python {
        // Un literal JSON de cadena es también un literal de Python válido.
        let literal = |s: &str| serde_json::Value::from(s).to_string();
        let contenido = format!(
            r#"# {MARCA}: lo puso «copyza integrar»; «copyza integrar quitar» lo quita.
import subprocess

from gi.repository import GObject, Nautilus

APP = {app}


def _lanzar(args):
    subprocess.Popen([APP] + args, start_new_session=True)


def _rutas(ficheros):
    rutas = [f.get_location().get_path() for f in ficheros]
    return rutas if rutas and None not in rutas else None


class CopyzaMenu(GObject.GObject, Nautilus.MenuProvider):
    # Nautilus 3 pasa (ventana, ficheros); Nautilus 4, (ficheros).
    def get_file_items(self, *args):
        rutas = _rutas(args[-1])
        if rutas is None:
            return []
        copiar = Nautilus.MenuItem(name="Copyza::copiar", label={copiar})
        copiar.connect("activate", lambda *_: _lanzar(["--nueva", "--"] + rutas))
        mover = Nautilus.MenuItem(name="Copyza::mover", label={mover})
        mover.connect("activate", lambda *_: _lanzar(["--nueva", "--mover", "--"] + rutas))
        return [copiar, mover]

    def get_background_items(self, *args):
        carpeta = args[-1].get_location().get_path()
        if carpeta is None:
            return []
        aqui = Nautilus.MenuItem(name="Copyza::aqui", label={aqui})
        aqui.connect("activate", lambda *_: _lanzar(["--pegar-en", carpeta]))
        return [aqui]
"#,
            app = literal(app),
            copiar = literal(t.copiar),
            mover = literal(t.mover),
            aqui = literal(t.aqui),
        );
        return Ok(vec![Fichero::nuevo(
            e.datos.join("nautilus-python/extensions/copyza.py"),
            contenido,
            false,
        )]);
    }
    let carpeta = e.datos.join("nautilus/scripts");
    let script = |args: &str| {
        format!(
            "#!/bin/sh\n# {MARCA}: lo puso «copyza integrar»; «copyza integrar quitar» lo quita.\n\
             exec {} {args}\n",
            sh(app)
        )
    };
    Ok(vec![
        Fichero::nuevo(carpeta.join(t.copiar), script(r#"--nueva -- "$@""#), true),
        Fichero::nuevo(
            carpeta.join(t.mover),
            script(r#"--nueva --mover -- "$@""#),
            true,
        ),
        // Nautilus ejecuta los scripts en la carpeta que se está viendo.
        Fichero::nuevo(carpeta.join(t.aqui), script(r#"--pegar-en "$PWD""#), true),
    ])
}

/// `kio/servicemenus/` (KDE 5.85 o posterior, también KDE 6). Tienen que ser
/// ejecutables: KDE 6 no enseña los locales que no lo son.
pub fn dolphin(e: &Entorno) -> Result<Vec<Fichero>, Error> {
    let app = exec_desktop(e.app_texto()?);
    let t = Textos::de(e.idioma);
    let carpeta = e.datos.join("kio/servicemenus");
    let todo = format!(
        "[Desktop Entry]
Type=Service
MimeType=all/all;
Actions=copyzaCopiar;copyzaMover;
X-KDE-Priority=TopLevel
{MARCA}=true

[Desktop Action copyzaCopiar]
Name={copiar}
Icon={ICONO}
Exec={app} --nueva -- %F

[Desktop Action copyzaMover]
Name={mover}
Icon={ICONO}
Exec={app} --nueva --mover -- %F
",
        copiar = t.copiar,
        mover = t.mover,
    );
    let carpetas = format!(
        "[Desktop Entry]
Type=Service
MimeType=inode/directory;
Actions=copyzaAqui;
X-KDE-Priority=TopLevel
X-KDE-RequiredNumberOfUrls=1
{MARCA}=true

[Desktop Action copyzaAqui]
Name={aqui}
Icon={ICONO}
Exec={app} --pegar-en %f
",
        aqui = t.aqui,
    );
    Ok(vec![
        Fichero::nuevo(carpeta.join("copyza.desktop"), todo, true),
        Fichero::nuevo(carpeta.join("copyza-carpeta.desktop"), carpetas, true),
    ])
}

/// `nemo/actions/*.nemo_action`. Nemo pasa la línea por el intérprete de
/// GLib, así que la ruta va entre comillas simples y `Quote=double` pone las
/// rutas de `%F` entre comillas dobles.
pub fn nemo(e: &Entorno) -> Result<Vec<Fichero>, Error> {
    let app = valor_glib(&sh(e.app_texto()?));
    let t = Textos::de(e.idioma);
    let carpeta = e.datos.join("nemo/actions");
    let accion = |nombre: &str, args: &str, seleccion: &str, extensiones: &str| {
        format!(
            "[Nemo Action]
Active=true
Name={nombre}
Comment={comentario}
Exec={app} {args}
Icon-Name={ICONO}
Selection={seleccion}
Extensions={extensiones}
Quote=double
{MARCA}=true
",
            comentario = t.comentario,
        )
    };
    Ok(vec![
        Fichero::nuevo(
            carpeta.join("copyza-copiar.nemo_action"),
            accion(t.copiar, "--nueva -- %F", "notnone", "any;"),
            false,
        ),
        Fichero::nuevo(
            carpeta.join("copyza-mover.nemo_action"),
            accion(t.mover, "--nueva --mover -- %F", "notnone", "any;"),
            false,
        ),
        // Sin selección: el fondo de la carpeta (%P es la carpeta actual).
        Fichero::nuevo(
            carpeta.join("copyza-aqui.nemo_action"),
            accion(t.aqui, "--pegar-en %P", "none", "any;"),
            false,
        ),
    ])
}
