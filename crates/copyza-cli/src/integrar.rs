// SPDX-License-Identifier: GPL-3.0-or-later

//! `copyza integrar`: menús de los exploradores de ficheros (Fase 4,
//! `docs/diseno/fase4.md`). Todo es del usuario (su carpeta personal o
//! `HKEY_CURRENT_USER`), sin administrador, y `quitar` lo deja como estaba.

use std::path::PathBuf;

use clap::{Args, Subcommand, ValueEnum};
use copyza_shell::{Entorno, Estado, Gestor, Opciones};

use crate::{codigos, salida};

#[derive(Args, Debug)]
pub struct ArgsIntegrar {
    #[command(subcommand)]
    accion: Accion,
}

#[derive(Subcommand, Debug)]
enum Accion {
    /// Pone «Copiar con Copyza…» y las demás acciones en los menús
    #[command(
        override_usage = "copyza integrar instalar [OPCIONES]",
        help_template = crate::PLANTILLA,
        disable_help_flag = true
    )]
    Instalar(ArgsInstalar),
    /// Quita lo que puso «instalar» y deja lo demás como estaba
    #[command(
        override_usage = "copyza integrar quitar [OPCIONES]",
        help_template = crate::PLANTILLA,
        disable_help_flag = true
    )]
    Quitar(ArgsGestores),
    /// Dice qué está puesto
    #[command(
        override_usage = "copyza integrar estado [OPCIONES]",
        help_template = crate::PLANTILLA,
        disable_help_flag = true
    )]
    Estado(ArgsGestores),
}

#[derive(Args, Debug)]
#[command(next_help_heading = "Opciones")]
struct ArgsGestores {
    /// Solo este gestor (se puede repetir). Por defecto, al instalar, los de
    /// este sistema que estén en el equipo; al quitar y en el estado, todos
    /// los de este sistema
    #[arg(long = "gestor", value_enum, value_name = "GESTOR")]
    gestores: Vec<GestorCli>,
}

#[derive(Args, Debug)]
#[command(next_help_heading = "Opciones")]
struct ArgsInstalar {
    #[command(flatten)]
    gestores: ArgsGestores,

    /// Ruta de copyza-app (por defecto, la que está junto a copyza)
    #[arg(long, value_name = "RUTA")]
    app: Option<PathBuf>,

    /// Windows: que Ctrl+V en el Explorador pegue con Copyza cuando hay
    /// ficheros copiados (se quita con «quitar» o instalando sin la opción)
    #[arg(long)]
    sustituir_pegado: bool,
}

#[derive(ValueEnum, Clone, Copy, Debug)]
enum GestorCli {
    /// Linux: la aplicación en el menú, «Abrir con» y soltar sobre su icono
    Escritorio,
    /// GNOME Files
    Nautilus,
    /// KDE
    Dolphin,
    /// Xfce
    Thunar,
    /// Cinnamon
    Nemo,
    /// macOS: Servicios de Finder
    Finder,
    /// Windows: menú contextual y, con --sustituir-pegado, Ctrl+V
    Explorador,
}

impl From<GestorCli> for Gestor {
    fn from(g: GestorCli) -> Self {
        match g {
            GestorCli::Escritorio => Gestor::Escritorio,
            GestorCli::Nautilus => Gestor::Nautilus,
            GestorCli::Dolphin => Gestor::Dolphin,
            GestorCli::Thunar => Gestor::Thunar,
            GestorCli::Nemo => Gestor::Nemo,
            GestorCli::Finder => Gestor::Finder,
            GestorCli::Explorador => Gestor::Explorador,
        }
    }
}

/// `copyza-app` junto a este ejecutable.
fn app_por_defecto() -> PathBuf {
    let nombre = format!("copyza-app{}", std::env::consts::EXE_SUFFIX);
    std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join(&nombre)))
        .unwrap_or_else(|| PathBuf::from(nombre))
}

fn elegidos(pedidos: &[GestorCli], solo_detectados: bool) -> Vec<Gestor> {
    if pedidos.is_empty() {
        Gestor::de_este_sistema()
            .iter()
            .copied()
            .filter(|g| !solo_detectados || g.detectado())
            .collect()
    } else {
        let mut v: Vec<Gestor> = pedidos.iter().map(|&g| g.into()).collect();
        v.dedup();
        v
    }
}

pub fn ejecutar(a: ArgsIntegrar) -> u8 {
    match a.accion {
        Accion::Instalar(a) => instalar(a),
        Accion::Quitar(a) => quitar(&a),
        Accion::Estado(a) => estado(&a),
    }
}

fn entorno(app: PathBuf) -> Option<Entorno> {
    match Entorno::del_sistema(app) {
        Ok(e) => Some(e),
        Err(e) => {
            salida::error_general(&e.to_string());
            None
        }
    }
}

fn instalar(a: ArgsInstalar) -> u8 {
    let app = a
        .app
        .map(|p| std::path::absolute(&p).unwrap_or(p))
        .unwrap_or_else(app_por_defecto);
    if !app.is_file() {
        salida::error_general(&format!(
            "no está copyza-app en {} (indícalo con --app RUTA)",
            app.display()
        ));
        return codigos::USO;
    }
    let Some(e) = entorno(app) else {
        return codigos::FALLIDA;
    };
    let gestores = elegidos(&a.gestores.gestores, true);
    if gestores.is_empty() {
        salida::error_general(
            "no se encontró ningún gestor de ficheros conocido; elige uno con --gestor",
        );
        return codigos::USO;
    }
    let o = Opciones {
        sustituir_pegado: a.sustituir_pegado,
    };
    let mut codigo = codigos::EXITO;
    for g in gestores {
        match copyza_shell::instalar(&e, g, &o) {
            Ok(hechos) => {
                eprintln!("{g}: instalado");
                for h in hechos {
                    eprintln!("  {h}");
                }
            }
            Err(er) => {
                salida::error_general(&format!("{g}: {er}"));
                codigo = codigos::FALLIDA;
            }
        }
    }
    codigo
}

fn quitar(a: &ArgsGestores) -> u8 {
    let Some(e) = entorno(app_por_defecto()) else {
        return codigos::FALLIDA;
    };
    let mut codigo = codigos::EXITO;
    for g in elegidos(&a.gestores, false) {
        match copyza_shell::quitar(&e, g) {
            Ok(hechos) if hechos.is_empty() => eprintln!("{g}: no había nada"),
            Ok(hechos) => {
                eprintln!("{g}: quitado");
                for h in hechos {
                    eprintln!("  {h}");
                }
            }
            Err(er) => {
                salida::error_general(&format!("{g}: {er}"));
                codigo = codigos::FALLIDA;
            }
        }
    }
    codigo
}

fn estado(a: &ArgsGestores) -> u8 {
    let Some(e) = entorno(app_por_defecto()) else {
        return codigos::FALLIDA;
    };
    let mut codigo = codigos::EXITO;
    for g in elegidos(&a.gestores, false) {
        match copyza_shell::estado(&e, g) {
            Ok(i) => {
                let estado = match i.estado {
                    Estado::Si => "instalado",
                    Estado::Parcial => "a medias («copyza integrar instalar» lo completa)",
                    Estado::No => "no instalado",
                };
                let en_equipo = if g.detectado() {
                    ""
                } else {
                    " (no está en este equipo)"
                };
                println!("{g}: {estado}{en_equipo}");
                for d in i.detalle {
                    println!("  {d}");
                }
            }
            Err(er) => {
                salida::error_general(&format!("{g}: {er}"));
                codigo = codigos::FALLIDA;
            }
        }
    }
    codigo
}
