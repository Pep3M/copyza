// SPDX-License-Identifier: GPL-3.0-or-later

//! Ajustes de la interfaz: un JSON pequeño (`ajustes.json`) en la carpeta de
//! configuración de cada sistema. Se lee antes de crear la ventana (< 1 ms) y
//! se escribe con un temporal y un renombrado, para que un corte no lo deje a
//! medias.
//!
//! **Un fichero malo nunca impide arrancar.** Si `ajustes.json` no se puede
//! leer, no es JSON válido o es de una versión futura, se usan los de por
//! defecto y el malo se aparta con otro nombre (`ajustes.json.malo-<ms>`), para
//! que el usuario no lo pierda y no se vuelva a apartar en cada arranque.
//!
//! Los campos que faltan toman su valor por defecto y los desconocidos se
//! ignoran, así que un fichero de una versión anterior (o de esta versión con
//! un campo nuevo) se lee sin problemas. La versión solo sube cuando un campo
//! cambia de significado.
//!
//! El paquete J añade aquí la sección de perfiles y favoritos: se leen con
//! tolerancia (un perfil o un favorito que no se entiende se descarta sin
//! perder los demás ni el resto de los ajustes).

use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use copyza_core::Resolucion;
use serde::{Deserialize, Serialize};

use crate::formato::Idioma;
// --- J: perfiles y favoritos ---
use crate::destinos::Favorito;
use crate::perfiles::Perfil;

/// Versión del formato de `ajustes.json`.
pub const VERSION_AJUSTES: u32 = 1;

/// Nombre del fichero dentro de la carpeta de configuración.
pub const NOMBRE_FICHERO: &str = "ajustes.json";

/// Tema de color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tema {
    /// El del sistema.
    #[default]
    Sistema,
    /// Claro.
    Claro,
    /// Oscuro.
    Oscuro,
}

/// Nivel de información de la tarjeta de la primera ventana (0-3). Ya no se
/// usa: queda para leer los `ajustes.json` que lo guardaban y pasarlo a
/// [`Apertura`] (rediseño, fase3-rediseno §2.7).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Nivel {
    /// 0: barra, tiempo restante, pausa y cancelar.
    Minimo,
    /// 1: más velocidad, ficheros, fichero actual, verificación y avisos.
    #[default]
    Normal,
    /// 2: más gráfico, qué limita, estrategia, discos y cola.
    Detallado,
    /// 3: más colas internas, ejecutores y exportación de eventos.
    Motor,
}

impl Nivel {
    /// Número del nivel (0 a 3).
    pub fn numero(self) -> u8 {
        match self {
            Self::Minimo => 0,
            Self::Normal => 1,
            Self::Detallado => 2,
            Self::Motor => 3,
        }
    }

    /// Nivel por su número; los mayores de 3 dan el 3.
    pub fn de_numero(n: u8) -> Self {
        match n {
            0 => Self::Minimo,
            1 => Self::Normal,
            2 => Self::Detallado,
            _ => Self::Motor,
        }
    }
}

// --- R3: «Cada copia nueva se abre» (fase3-rediseno §2.7) ---
/// Cómo se abre el detalle de cada copia nueva. Cada copia se despliega o se
/// pliega luego por separado.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Apertura {
    /// Barras y cifras, sin gráfica ni cola.
    Simple,
    /// Con la gráfica de los últimos 60 s.
    #[default]
    ConGrafica,
    /// Con la gráfica y la cola.
    ConGraficaYCola,
}

impl Apertura {
    /// Código para la interfaz: 0 simple, 1 con gráfica, 2 con gráfica y cola.
    pub fn codigo(self) -> i32 {
        match self {
            Self::Simple => 0,
            Self::ConGrafica => 1,
            Self::ConGraficaYCola => 2,
        }
    }

    /// Desde el código de la interfaz; uno desconocido da el de por defecto.
    pub fn de_codigo(c: i32) -> Self {
        match c {
            0 => Self::Simple,
            2 => Self::ConGraficaYCola,
            _ => Self::ConGrafica,
        }
    }

    /// Lo que equivale al nivel viejo: el 0 y el 1 no tenían gráfica, el 2
    /// sí y el 3 lo enseñaba todo.
    pub fn desde_nivel(n: Nivel) -> Self {
        match n {
            Nivel::Minimo | Nivel::Normal => Self::Simple,
            Nivel::Detallado => Self::ConGrafica,
            Nivel::Motor => Self::ConGraficaYCola,
        }
    }

    /// Se abre con la gráfica desplegada.
    pub fn con_grafica(self) -> bool {
        self != Self::Simple
    }

    /// Se abre con la cola desplegada.
    pub fn con_cola(self) -> bool {
        self == Self::ConGraficaYCola
    }
}
// --- fin R3 ---

/// Qué hacer al terminar cada tarea, por defecto (la ventana lo deja cambiar
/// por tarea; suspender o apagar «cuando terminen todas» no se guarda: es de
/// la sesión).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlTerminar {
    /// Nada.
    Nada,
    /// Notificación del sistema.
    #[default]
    Notificar,
    /// Notificar y expulsar el destino si es extraíble.
    Expulsar,
}

/// Ajustes de la interfaz.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Ajustes {
    /// [`VERSION_AJUSTES`] con la que se escribió.
    pub version: u32,
    /// Idioma; `None` = el del sistema.
    pub idioma: Option<Idioma>,
    /// Tema.
    pub tema: Tema,
    // --- R3: «Cada copia nueva se abre» ---
    /// Cómo se abre el detalle de cada copia nueva.
    pub apertura: Apertura,
    /// El «nivel por defecto» de antes: solo se lee, para pasarlo a
    /// [`Ajustes::apertura`] (ver [`Ajustes::migrar`]), y nunca se escribe.
    #[serde(rename = "nivel_por_defecto", skip_serializing)]
    pub nivel_viejo: Option<Nivel>,
    // --- fin R3 ---
    /// Qué hacer con los ficheros que existen y difieren. En la GUI,
    /// `preguntar` (§4.3).
    pub conflictos: Resolucion,
    /// Qué hacer al terminar cada tarea.
    pub al_terminar: AlTerminar,
    /// Sin animaciones, aunque el sistema no lo pida.
    pub reducir_movimiento: bool,
    // --- J: perfiles y favoritos ---
    /// Perfiles de copia ([`crate::perfiles`]).
    #[serde(deserialize_with = "lista_tolerante")]
    pub perfiles: Vec<Perfil>,
    /// Nombre del perfil con el que se abre la nueva copia y se lanzan las
    /// copias por argumentos; `None`, sin perfil.
    pub perfil_por_defecto: Option<String>,
    /// Destinos favoritos ([`crate::destinos`]).
    #[serde(deserialize_with = "lista_tolerante")]
    pub favoritos: Vec<Favorito>,
    // --- fin J ---
}

impl Default for Ajustes {
    fn default() -> Self {
        Self {
            version: VERSION_AJUSTES,
            idioma: None,
            tema: Tema::default(),
            // --- R3 ---
            apertura: Apertura::default(),
            nivel_viejo: None,
            conflictos: Resolucion::Preguntar,
            al_terminar: AlTerminar::default(),
            reducir_movimiento: false,
            // --- J: perfiles y favoritos ---
            perfiles: Vec::new(),
            perfil_por_defecto: None,
            favoritos: Vec::new(),
        }
    }
}

// --- J: perfiles y favoritos ---
/// Lee una lista quedándose con los elementos que se entienden: un perfil
/// escrito a mano con un valor raro no se lleva por delante los demás. Si no
/// es una lista, queda vacía.
fn lista_tolerante<'de, D, T>(d: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let valor = serde_json::Value::deserialize(d)?;
    Ok(match valor {
        serde_json::Value::Array(v) => v
            .into_iter()
            .filter_map(|x| serde_json::from_value(x).ok())
            .collect(),
        _ => Vec::new(),
    })
}

// --- R3: migración del nivel por defecto ---
impl Ajustes {
    /// Pasa el `nivel_por_defecto` de un fichero viejo a [`Apertura`]. Las
    /// versiones nuevas no lo escriben, así que si está es que el fichero es
    /// de antes (y no trae `apertura`).
    pub fn migrar(&mut self) {
        if let Some(n) = self.nivel_viejo.take() {
            self.apertura = Apertura::desde_nivel(n);
        }
    }
}
// --- fin R3 ---

impl Ajustes {
    /// Deja perfiles y favoritos coherentes tras leerlos: sin perfiles con
    /// nombre vacío o repetido y sin un perfil por defecto que no existe.
    pub fn normalizar(&mut self) {
        crate::perfiles::normalizar(&mut self.perfiles);
        if let Some(n) = &self.perfil_por_defecto
            && crate::perfiles::buscar(&self.perfiles, n).is_none()
        {
            self.perfil_por_defecto = None;
        }
    }

    /// El perfil por defecto, si hay.
    pub fn perfil_por_defecto(&self) -> Option<&Perfil> {
        let n = self.perfil_por_defecto.as_deref()?;
        self.perfiles.iter().find(|p| p.nombre == n)
    }
}
// --- fin J ---

/// Por qué no se usó el fichero de ajustes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProblemaAjustes {
    /// No se pudo leer (permisos, error del disco).
    Ilegible {
        /// Mensaje del sistema.
        motivo: String,
    },
    /// No es JSON válido o un campo tiene un valor que no se entiende.
    Corrupto {
        /// Mensaje de serde.
        motivo: String,
        /// Dónde quedó el fichero malo, si se pudo apartar.
        copia: Option<PathBuf>,
    },
    /// Lo escribió una versión más nueva de Copyza.
    VersionFutura {
        /// Versión del fichero.
        version: u32,
        /// Dónde quedó el fichero, si se pudo apartar.
        copia: Option<PathBuf>,
    },
}

/// Resultado de [`cargar`]: siempre hay ajustes con los que arrancar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Carga {
    /// Los ajustes que hay que usar.
    pub ajustes: Ajustes,
    /// Si se usaron los de por defecto por un problema con el fichero.
    pub problema: Option<ProblemaAjustes>,
}

/// Carpeta de configuración de Copyza:
/// - Linux y otros Unix: `$XDG_CONFIG_HOME/copyza` o `~/.config/copyza`.
/// - macOS: `~/Library/Application Support/Copyza`.
/// - Windows: `%APPDATA%\Copyza`.
pub fn carpeta_configuracion() -> Option<PathBuf> {
    if cfg!(windows) {
        std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("Copyza"))
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join("Library/Application Support/Copyza"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|x| Path::new(x).is_absolute())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .map(|d| d.join("copyza"))
    }
}

/// Ruta de `ajustes.json` por defecto.
pub fn ruta_por_defecto() -> Option<PathBuf> {
    carpeta_configuracion().map(|c| c.join(NOMBRE_FICHERO))
}

/// Lee los ajustes de `ruta`. Nunca falla: si el fichero no existe, devuelve
/// los de por defecto sin problema; si está mal, los de por defecto, el
/// problema y el fichero malo apartado.
pub fn cargar(ruta: &Path) -> Carga {
    let texto = match fs::read(ruta) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Carga {
                ajustes: Ajustes::default(),
                problema: None,
            };
        }
        Err(e) => {
            return Carga {
                ajustes: Ajustes::default(),
                problema: Some(ProblemaAjustes::Ilegible {
                    motivo: e.to_string(),
                }),
            };
        }
    };
    let problema = match leer(&texto) {
        Ok(ajustes) => {
            return Carga {
                ajustes,
                problema: None,
            };
        }
        Err(Lectura::Futura(version)) => ProblemaAjustes::VersionFutura {
            version,
            copia: apartar(ruta),
        },
        Err(Lectura::Corrupta(motivo)) => ProblemaAjustes::Corrupto {
            motivo,
            copia: apartar(ruta),
        },
    };
    Carga {
        ajustes: Ajustes::default(),
        problema: Some(problema),
    }
}

/// Fallo al interpretar el contenido.
enum Lectura {
    Futura(u32),
    Corrupta(String),
}

/// Interpreta el contenido de `ajustes.json`.
fn leer(texto: &[u8]) -> Result<Ajustes, Lectura> {
    let valor: serde_json::Value =
        serde_json::from_slice(texto).map_err(|e| Lectura::Corrupta(e.to_string()))?;
    if !valor.is_object() {
        return Err(Lectura::Corrupta("no es un objeto JSON".to_owned()));
    }
    // La versión se mira antes que el resto: un fichero futuro puede tener
    // valores que esta versión no entiende, y eso no es estar corrupto.
    if let Some(v) = valor.get("version") {
        let v = v
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .ok_or_else(|| Lectura::Corrupta("«version» no es un número".to_owned()))?;
        if v > VERSION_AJUSTES {
            return Err(Lectura::Futura(v));
        }
    }
    let mut ajustes: Ajustes =
        serde_json::from_value(valor).map_err(|e| Lectura::Corrupta(e.to_string()))?;
    ajustes.version = VERSION_AJUSTES;
    // --- J: perfiles y favoritos ---
    ajustes.normalizar();
    // --- R3: el nivel viejo pasa a «Cada copia nueva se abre» ---
    ajustes.migrar();
    Ok(ajustes)
}

/// Aparta el fichero malo junto al original con el sufijo `.malo-<ms>`.
/// Devuelve dónde quedó, o `None` si no se pudo (entonces se deja donde está:
/// lo pisará el siguiente [`guardar`]).
fn apartar(ruta: &Path) -> Option<PathBuf> {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let mut nombre = ruta.file_name()?.to_os_string();
    nombre.push(format!(".malo-{ms}"));
    let copia = ruta.with_file_name(nombre);
    if fs::rename(ruta, &copia).is_ok() || fs::copy(ruta, &copia).is_ok() {
        Some(copia)
    } else {
        None
    }
}

/// Escribe los ajustes en `ruta` (creando la carpeta si falta) con un
/// temporal en la misma carpeta, `fsync` y un renombrado encima.
pub fn guardar(ruta: &Path, ajustes: &Ajustes) -> io::Result<()> {
    let carpeta = ruta
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(carpeta)?;
    let mut nombre = ruta
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "ruta sin nombre"))?
        .to_os_string();
    nombre.push(format!(".tmp-{}", std::process::id()));
    let temporal = ruta.with_file_name(nombre);
    let mut a_guardar = ajustes.clone();
    a_guardar.version = VERSION_AJUSTES;
    let mut texto = serde_json::to_vec_pretty(&a_guardar).map_err(io::Error::other)?;
    texto.push(b'\n');
    let escrito = (|| {
        let mut f = fs::File::create(&temporal)?;
        f.write_all(&texto)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&temporal, ruta)
    })();
    if escrito.is_err() {
        let _ = fs::remove_file(&temporal);
    }
    escrito?;
    // La entrada nueva de la carpeta, también a disco (mejor esfuerzo: en
    // Windows no se puede abrir una carpeta así).
    #[cfg(unix)]
    if let Ok(c) = fs::File::open(carpeta) {
        let _ = c.sync_all();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn por_defecto_en_la_gui_se_pregunta() {
        let a = Ajustes::default();
        assert_eq!(a.conflictos, Resolucion::Preguntar);
        assert_eq!(a.apertura, Apertura::ConGrafica);
        assert_eq!(a.version, VERSION_AJUSTES);
    }

    #[test]
    fn niveles() {
        for n in 0..4 {
            assert_eq!(Nivel::de_numero(n).numero(), n);
        }
        assert_eq!(Nivel::de_numero(9), Nivel::Motor);
        for c in 0..3 {
            assert_eq!(Apertura::de_codigo(c).codigo(), c);
        }
        assert_eq!(Apertura::de_codigo(9), Apertura::ConGrafica);
    }

    // --- R3: el nivel viejo se migra y no se vuelve a escribir ---
    #[test]
    fn el_nivel_viejo_pasa_a_la_apertura() {
        for (nivel, apertura) in [
            ("minimo", Apertura::Simple),
            ("normal", Apertura::Simple),
            ("detallado", Apertura::ConGrafica),
            ("motor", Apertura::ConGraficaYCola),
        ] {
            let texto = format!(r#"{{"version":1,"nivel_por_defecto":"{nivel}"}}"#);
            let a = leer(texto.as_bytes()).ok();
            assert_eq!(a.as_ref().map(|a| a.apertura), Some(apertura), "{nivel}");
            assert_eq!(a.as_ref().and_then(|a| a.nivel_viejo), None);
        }
        let a = leer(br#"{"apertura":"simple"}"#).ok();
        assert_eq!(a.map(|a| a.apertura), Some(Apertura::Simple));
        let escrito = serde_json::to_string(&Ajustes {
            nivel_viejo: Some(Nivel::Motor),
            ..Ajustes::default()
        })
        .unwrap_or_default();
        assert!(!escrito.contains("nivel_por_defecto"), "{escrito}");
        assert!(escrito.contains(r#""apertura":"con_grafica""#), "{escrito}");
    }

    #[test]
    fn faltan_campos_y_sobran_otros() {
        let a = leer(br#"{"tema":"oscuro","campo_nuevo":3}"#).ok();
        assert_eq!(
            a,
            Some(Ajustes {
                tema: Tema::Oscuro,
                ..Ajustes::default()
            })
        );
    }

    #[test]
    fn version_futura_aunque_traiga_valores_desconocidos() {
        assert!(matches!(
            leer(br#"{"version":7,"tema":"alto_contraste"}"#),
            Err(Lectura::Futura(7))
        ));
        assert!(matches!(
            leer(br#"{"version":1,"tema":"alto_contraste"}"#),
            Err(Lectura::Corrupta(_))
        ));
        assert!(matches!(leer(b"[1,2]"), Err(Lectura::Corrupta(_))));
        assert!(matches!(
            leer(br#"{"version":"uno"}"#),
            Err(Lectura::Corrupta(_))
        ));
    }
}
