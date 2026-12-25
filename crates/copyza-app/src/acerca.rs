// SPDX-License-Identifier: GPL-3.0-or-later

//! Sección «Acerca de» de los ajustes (Fase 7, `docs/diseno/fase7.md` §5 y
//! §6): la versión, las actualizaciones opcionales y firmadas, e «Informar de
//! un fallo».
//!
//! - Las preferencias van en `actualizaciones.json`, junto a `ajustes.json`
//!   ([`Preferencias`]): buscar al abrir viene **desactivado**.
//! - Comprobar y descargar corren en un hilo aparte; el resultado vuelve al
//!   hilo de la interfaz con `invoke_from_event_loop`.
//! - «Informar de un fallo» abre el formulario de GitHub con los datos que la
//!   sección ya enseña: el usuario los ve antes y los puede cambiar.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use copyza_version::actualizar::{self, Aplicada, Curl, Instalacion, Novedad, Preferencias};
use copyza_version::sistema::{self, DatosSistema, Plantilla};
use copyza_vista::Idioma;
use slint::{ComponentHandle, Weak};

use crate::{AcercaUi, VentanaPrincipal};

/// Dónde están las preferencias y dónde se descarga.
#[derive(Debug, Clone)]
pub struct Rutas {
    /// `actualizaciones.json`; `None`, no se guardan.
    pub preferencias: Option<PathBuf>,
    /// Carpeta temporal de las descargas.
    pub descargas: PathBuf,
}

impl Rutas {
    /// Las del usuario: junto a `ajustes.json` y en la carpeta temporal.
    pub fn del_sistema() -> Self {
        Rutas {
            preferencias: copyza_vista::ajustes::carpeta_configuracion()
                .map(|c| c.join(actualizar::NOMBRE_PREFERENCIAS)),
            descargas: std::env::temp_dir().join("copyza-actualizacion"),
        }
    }
}

fn t(idioma: Idioma, es: &str, en: &str) -> String {
    match idioma {
        Idioma::Es => es.to_owned(),
        Idioma::En => en.to_owned(),
    }
}

/// Texto del estado tras comprobar.
pub fn texto_comprobado(r: &Result<Option<Novedad>, actualizar::Error>, idioma: Idioma) -> String {
    match r {
        Ok(None) => t(
            idioma,
            "Tienes la última versión.",
            "You have the latest version.",
        ),
        Ok(Some(n)) if n.artefacto.is_some() => match idioma {
            Idioma::Es => format!("Hay una versión nueva: {}.", n.version()),
            Idioma::En => format!("A new version is available: {}.", n.version()),
        },
        Ok(Some(n)) => match (Instalacion::detectar(), idioma) {
            (Instalacion::Gestionada(g), Idioma::Es) => {
                format!("Hay una versión nueva: {}. Actualiza con {g}.", n.version())
            }
            (Instalacion::Gestionada(g), Idioma::En) => {
                format!(
                    "A new version is available: {}. Update it with {g}.",
                    n.version()
                )
            }
            (_, Idioma::Es) => format!(
                "Hay una versión nueva: {}. Descárgala desde su página.",
                n.version()
            ),
            (_, Idioma::En) => format!(
                "A new version is available: {}. Download it from its page.",
                n.version()
            ),
        },
        Err(e) => match idioma {
            // El error viene en español de copyza-version.
            Idioma::Es => format!("No se pudo comprobar: {e}."),
            Idioma::En => "Could not check for updates. Try again later.".to_owned(),
        },
    }
}

/// Estado compartido con los hilos de fondo.
struct Estado {
    rutas: Rutas,
    idioma: Idioma,
    novedad: Mutex<Option<Novedad>>,
}

/// Conecta la sección. `rutas` dice dónde guardar (en los tests, carpetas
/// temporales).
pub fn conectar(ui: &VentanaPrincipal, idioma: Idioma, rutas: Rutas) {
    let g = ui.global::<AcercaUi<'_>>();
    let sin_clave = actualizar::clave_publica().is_none();
    let prefs = rutas
        .preferencias
        .as_deref()
        .map(Preferencias::cargar)
        .unwrap_or_default();
    g.set_version(copyza_version::VERSION.into());
    g.set_sin_clave(sin_clave);
    g.set_buscar(prefs.buscar && !sin_clave);
    g.set_estado(
        if sin_clave {
            t(
                idioma,
                "Sin comprobar: esta compilación no puede verificar actualizaciones.",
                "Not checked: this build cannot verify updates.",
            )
        } else {
            t(idioma, "Sin comprobar todavía.", "Not checked yet.")
        }
        .into(),
    );
    // Leer el sistema lanza una orden en macOS y Windows: fuera del hilo de
    // la interfaz.
    {
        let ui = ui.as_weak();
        std::thread::spawn(move || {
            let texto = DatosSistema::recoger().texto();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = ui.upgrade() {
                    ui.global::<AcercaUi<'_>>().set_datos_sistema(texto.into());
                }
            });
        });
    }

    let estado = Arc::new(Estado {
        rutas,
        idioma,
        novedad: Mutex::new(None),
    });

    {
        let estado = Arc::clone(&estado);
        let ui = ui.as_weak();
        g.on_cambiar_buscar(move |v| {
            let v = v && !sin_clave;
            if let Some(ui) = ui.upgrade() {
                ui.global::<AcercaUi<'_>>().set_buscar(v);
            }
            if let Some(ruta) = &estado.rutas.preferencias {
                let mut p = Preferencias::cargar(ruta);
                p.buscar = v;
                if let Err(e) = p.guardar(ruta) {
                    eprintln!("copyza-app: no se pudo guardar {}: {e}", ruta.display());
                }
            }
        });
    }
    {
        let estado = Arc::clone(&estado);
        let ui = ui.as_weak();
        g.on_buscar_ahora(move || comprobar(&ui, &estado));
    }
    {
        let estado = Arc::clone(&estado);
        let ui = ui.as_weak();
        g.on_instalar(move || instalar(&ui, &estado));
    }
    {
        let estado = Arc::clone(&estado);
        g.on_ver_notas(move || {
            let notas = estado
                .novedad
                .lock()
                .ok()
                .and_then(|n| n.as_ref().map(|n| n.manifiesto.notas.clone()))
                .filter(|n| n.starts_with("https://"))
                .unwrap_or_else(|| format!("{}/releases", copyza_version::REPOSITORIO));
            abrir(&notas);
        });
    }
    g.on_informar(|tipo| {
        let plantilla = match tipo {
            1 => Plantilla::PerdidaDeDatos,
            2 => Plantilla::Rendimiento,
            3 => Plantilla::Idea,
            _ => Plantilla::Fallo,
        };
        std::thread::spawn(move || abrir(&DatosSistema::recoger().url_informe(plantilla)));
    });

    // Al abrir, si está activado y toca (una vez al día como mucho).
    if !sin_clave && prefs.toca(SystemTime::now()) {
        comprobar(&ui.as_weak(), &estado);
    }
    // Los `.old` de una actualización anterior en Windows.
    std::thread::spawn(actualizar::limpiar_restos);
}

fn abrir(url: &str) {
    if let Err(e) = sistema::abrir_en_navegador(url) {
        eprintln!("copyza-app: no se pudo abrir el navegador: {e}");
    }
}

fn ocupado(ui: &Weak<VentanaPrincipal>, si: bool, estado: Option<String>) {
    let ui = ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui.upgrade() {
            let g = ui.global::<AcercaUi<'_>>();
            g.set_ocupado(si);
            if let Some(e) = estado {
                g.set_estado(e.into());
            }
        }
    });
}

fn comprobar(ui: &Weak<VentanaPrincipal>, estado: &Arc<Estado>) {
    let Some(clave) = actualizar::clave_publica() else {
        return;
    };
    ocupado(
        ui,
        true,
        Some(t(estado.idioma, "Comprobando…", "Checking…")),
    );
    let (ui, estado) = (ui.clone(), Arc::clone(estado));
    std::thread::spawn(move || {
        let inst = Instalacion::detectar();
        let r = actualizar::comprobar(
            &Curl,
            &clave,
            &actualizar::url_manifiesto(),
            copyza_version::VERSION,
            &inst,
            &estado.rutas.descargas,
        );
        if let Some(ruta) = &estado.rutas.preferencias {
            let mut p = Preferencias::cargar(ruta);
            p.apuntar(SystemTime::now());
            let _ = p.guardar(ruta);
        }
        let texto = texto_comprobado(&r, estado.idioma);
        let (hay, instalable) = match &r {
            Ok(Some(n)) => (true, n.artefacto.is_some()),
            _ => (false, false),
        };
        if let Ok(mut n) = estado.novedad.lock() {
            *n = r.ok().flatten();
        }
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui.upgrade() {
                let g = ui.global::<AcercaUi<'_>>();
                g.set_ocupado(false);
                g.set_estado(texto.into());
                g.set_hay_novedad(hay);
                g.set_puede_instalar(instalable);
            }
        });
    });
}

fn instalar(ui: &Weak<VentanaPrincipal>, estado: &Arc<Estado>) {
    let Some(artefacto) = estado
        .novedad
        .lock()
        .ok()
        .and_then(|n| n.as_ref().and_then(|n| n.artefacto.clone()))
    else {
        return;
    };
    ocupado(
        ui,
        true,
        Some(t(
            estado.idioma,
            "Descargando y verificando…",
            "Downloading and verifying…",
        )),
    );
    let (ui, estado) = (ui.clone(), Arc::clone(estado));
    std::thread::spawn(move || {
        let inst = Instalacion::detectar();
        let r = actualizar::descargar(&Curl, &artefacto, &estado.rutas.descargas)
            .and_then(|f| actualizar::aplicar(&inst, &f));
        let texto = match (r, estado.idioma) {
            (Ok(Aplicada::InstaladorAbierto), Idioma::Es) => {
                "Se ha abierto el instalador: sigue en él.".to_owned()
            }
            (Ok(Aplicada::InstaladorAbierto), Idioma::En) => {
                "The installer is open: continue there.".to_owned()
            }
            (Ok(Aplicada::Sustituida), Idioma::Es) => {
                "Actualizada: la versión nueva se usa al volver a abrir Copyza.".to_owned()
            }
            (Ok(Aplicada::Sustituida), Idioma::En) => {
                "Updated: the new version starts the next time you open Copyza.".to_owned()
            }
            (Err(e), Idioma::Es) => format!("No se pudo actualizar: {e}."),
            (Err(_), Idioma::En) => "Could not update. Try again later.".to_owned(),
        };
        ocupado(&ui, false, Some(texto));
    });
}
