// SPDX-License-Identifier: GPL-3.0-or-later

//! Sesión: saludo, petición y reparto de papeles (fase5 §4.3).
//!
//! ```text
//! cliente (copyza cp)                         agente (copyza agent --servir)
//!   preámbulo + SALUDO  ───────────────▶
//!                       ◀───────────────  preámbulo + SALUDO
//!   (los dos acuerdan versión y capacidades; si no hay versión común,
//!    ERROR y fuera)
//!   ABRIR {papel del agente} ─────────▶
//!                       ◀───────────────  LISTO (o ERROR)
//!   (con VARIOS_FLUJOS: el cliente abre N flujos de datos; cada uno empieza
//!    con el preámbulo y FLUJO {índice})
//!   … emisor y receptor (cada uno en un lado, según el papel) …
//! ```
//!
//! El agente sirve con una [`Politica`]: por SSH, cualquier ruta del usuario
//! con el que se entró (ya está autenticado como él mismo); por QUIC, solo
//! dentro de las carpetas compartidas ([`Raiz`]), sin seguir enlaces
//! simbólicos que salgan de ellas (fase5 §12.4).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::emisor::{self, ConfigEmisor};
use crate::informe::{Informe, Progreso};
use crate::mensaje::{Abrir, MAXIMO_FLUJOS, MensajeError, Papel, Saludo, capacidad, tipo};
use crate::receptor::{self, ConfigReceptor};
use crate::trama::{EscritorTramas, LectorTramas};
use crate::transporte::{Cortar, Flujo, Transporte};
use crate::{ErrorRed, codec, rutas};

/// Flujos de datos extra de una transferencia (QUIC) y cómo cortar la
/// conexión entera desde cualquier hilo.
#[derive(Default)]
pub struct FlujosDatos {
    /// Lectura y escritura de cada flujo extra, del 1 en adelante.
    pub flujos: Vec<(LectorTramas, EscritorTramas)>,
    /// Corta la conexión (un error en un flujo desbloquea a los demás).
    pub cortar: Option<Cortar>,
}

impl std::fmt::Debug for FlujosDatos {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FlujosDatos")
            .field("flujos", &self.flujos.len())
            .finish_non_exhaustive()
    }
}

/// Una carpeta compartida por el agente que escucha por QUIC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Raiz {
    /// Nombre con el que se pide: el primer componente de la ruta remota
    /// (`copyza://sobremesa/<nombre>/…`).
    pub nombre: String,
    /// Carpeta.
    pub ruta: PathBuf,
}

/// Qué puede pedir el otro lado al agente.
#[derive(Debug, Clone, Default)]
pub struct Politica {
    /// Carpeta de los diarios de la red (`None`, la de por defecto).
    pub carpeta_diario: Option<PathBuf>,
    /// `None`: cualquier ruta (SSH). `Some`: solo dentro de estas carpetas;
    /// la primera es la de por defecto (ruta remota vacía).
    pub raices: Option<Vec<Raiz>>,
}

/// Una conexión saludada.
#[derive(Debug)]
pub struct Sesion {
    /// Lo que llega.
    pub lector: LectorTramas,
    /// Lo que sale.
    pub escritor: EscritorTramas,
    /// Versión del protocolo acordada.
    pub version: u16,
    /// Capacidades acordadas.
    pub capacidades: u64,
    /// Programa del otro lado («copyza 0.1.0»).
    pub programa_remoto: String,
}

/// Saluda con el saludo de este programa.
pub fn saludar(flujo: Flujo) -> Result<Sesion, ErrorRed> {
    saludar_con(flujo, &Saludo::propio())
}

/// El cliente abre `n` flujos de datos y escribe en cada uno su cabecera.
fn abrir_flujos(t: &mut dyn Transporte, n: u8) -> Result<FlujosDatos, ErrorRed> {
    let mut flujos = Vec::with_capacity(n.into());
    for i in 1..=n {
        let f = t
            .abrir_flujo()?
            .ok_or_else(|| ErrorRed::Local("el transporte no tiene varios flujos".into()))?;
        let mut e = EscritorTramas::nuevo(f.escritura);
        e.escribir_preambulo()?;
        let mut c = codec::Escritor::nuevo();
        c.var(i.into());
        e.escribir(tipo::FLUJO, &c.terminar())?;
        e.vaciar()?;
        flujos.push((LectorTramas::nuevo(f.lectura), e));
    }
    Ok(FlujosDatos {
        flujos,
        cortar: t.cortador(),
    })
}

/// El agente acepta los `n` flujos que abre el cliente y los ordena por su
/// índice.
fn aceptar_flujos(t: &mut dyn Transporte, n: u8) -> Result<FlujosDatos, ErrorRed> {
    let mut huecos: Vec<Option<(LectorTramas, EscritorTramas)>> = (0..n).map(|_| None).collect();
    for _ in 0..n {
        let f = t
            .aceptar_flujo()?
            .ok_or_else(|| ErrorRed::Local("el transporte no tiene varios flujos".into()))?;
        let mut l = LectorTramas::nuevo(f.lectura);
        l.leer_preambulo()?;
        let c = l.leer()?;
        if c.tipo != tipo::FLUJO {
            return Err(ErrorRed::Protocolo(format!(
                "un flujo de datos empieza con {:#04x}",
                c.tipo
            )));
        }
        let i = codec::Lector::nuevo(&c.cuerpo).var_hasta(n.into())? as usize;
        match huecos.get_mut(i.wrapping_sub(1)) {
            Some(h @ None) => *h = Some((l, EscritorTramas::nuevo(f.escritura))),
            _ => {
                return Err(ErrorRed::Protocolo(format!(
                    "índice de flujo imposible o repetido ({i})"
                )));
            }
        }
    }
    Ok(FlujosDatos {
        flujos: huecos.into_iter().flatten().collect(),
        cortar: t.cortador(),
    })
}

/// Saluda con un saludo dado (las pruebas simulan otras versiones).
pub fn saludar_con(flujo: Flujo, propio: &Saludo) -> Result<Sesion, ErrorRed> {
    let mut escritor = EscritorTramas::nuevo(flujo.escritura);
    let mut lector = LectorTramas::nuevo(flujo.lectura);
    escritor.escribir_preambulo()?;
    escritor.escribir(tipo::SALUDO, &propio.codificar())?;
    escritor.vaciar()?;
    lector.leer_preambulo()?;
    let t = lector.leer()?;
    match t.tipo {
        tipo::SALUDO => {}
        tipo::ERROR => {
            return Err(MensajeError::decodificar(&t.cuerpo)?.a_error());
        }
        otro => {
            return Err(ErrorRed::Protocolo(format!(
                "se esperaba el saludo y llegó {otro:#04x}"
            )));
        }
    }
    let otro = Saludo::decodificar(&t.cuerpo)?;
    match propio.acordar(&otro) {
        Ok((version, capacidades)) => Ok(Sesion {
            lector,
            escritor,
            version,
            capacidades,
            programa_remoto: otro.programa,
        }),
        Err(e) => {
            let _ = escritor.escribir(tipo::ERROR, &MensajeError::de(&e).codificar());
            let _ = escritor.vaciar();
            Err(e)
        }
    }
}

/// Lo que hace el lado local en una transferencia del cliente.
#[derive(Debug, Clone)]
pub enum LadoLocal {
    /// Enviar (el agente recibe).
    Emisor(ConfigEmisor),
    /// Recibir (el agente envía).
    Receptor(ConfigReceptor),
}

/// Lado del cliente: saluda, pide `abrir` al agente y hace su parte.
pub fn cliente(
    transporte: &mut dyn Transporte,
    abrir: &Abrir,
    local: LadoLocal,
    progreso: Arc<Progreso>,
) -> Result<Informe, ErrorRed> {
    let flujo = transporte.flujo_principal()?;
    #[cfg(feature = "pruebas")]
    let flujo = cortar_si_se_pide(flujo);
    let mut s = saludar_con(
        flujo,
        &Saludo::propio_con_flujos(transporte.varios_flujos()),
    )?;
    let mut abrir = abrir.clone();
    if s.capacidades & capacidad::VARIOS_FLUJOS == 0 {
        abrir.flujos = 0;
    }
    abrir.flujos = abrir.flujos.min(MAXIMO_FLUJOS);
    s.escritor.escribir(tipo::ABRIR, &abrir.codificar())?;
    s.escritor.vaciar()?;
    let t = s.lector.leer()?;
    match t.tipo {
        tipo::LISTO => {}
        tipo::ERROR => {
            return Err(MensajeError::decodificar(&t.cuerpo)?.a_error());
        }
        otro => {
            return Err(ErrorRed::Protocolo(format!(
                "se esperaba LISTO y llegó {otro:#04x}"
            )));
        }
    }
    let flujos = abrir_flujos(transporte, abrir.flujos)?;
    let receptor = matches!(local, LadoLocal::Receptor(_));
    let r = match local {
        LadoLocal::Emisor(c) => {
            emisor::enviar_con_flujos(s.lector, s.escritor, s.capacidades, c, progreso, flujos)
        }
        LadoLocal::Receptor(c) => {
            receptor::recibir_con_flujos(s.lector, s.escritor, s.capacidades, c, progreso, flujos)
        }
    };
    transporte.despedirse(receptor || r.is_err());
    r
}

/// Ruta remota dentro de las carpetas compartidas → ruta local. El primer
/// componente nombra la carpeta (vacía: la primera). Sin `..`, sin
/// componentes raros y sin salir de la carpeta por un enlace simbólico.
pub fn ruta_en_raices(bytes: &[u8], raices: &[Raiz]) -> Result<PathBuf, String> {
    let Some(defecto) = raices.first() else {
        return Err("este equipo no comparte ninguna carpeta".into());
    };
    let texto = String::from_utf8_lossy(bytes);
    let mut partes = Vec::new();
    for c in bytes.split(|b| *b == b'/') {
        if c.is_empty() {
            continue;
        }
        if c == b"." || c == b".." || c.contains(&0) || (cfg!(windows) && c.contains(&b'\\')) {
            return Err(format!("ruta no válida «{texto}»"));
        }
        partes.push(rutas::os_de(c).map_err(|e| e.to_string())?);
    }
    let (raiz, resto) = match partes.split_first() {
        None => (defecto, &[][..]),
        Some((primero, resto)) => match raices.iter().find(|r| *primero == *r.nombre) {
            Some(r) => (r, resto),
            None => {
                let nombres: Vec<&str> = raices.iter().map(|r| r.nombre.as_str()).collect();
                return Err(format!(
                    "este equipo no comparte ninguna carpeta «{}»; comparte: {}",
                    primero.to_string_lossy(),
                    nombres.join(", ")
                ));
            }
        },
    };
    let mut ruta = raiz.ruta.clone();
    for p in resto {
        ruta.push(p);
    }
    confinada(&raiz.ruta, &ruta)?;
    Ok(ruta)
}

/// Comprueba que `ruta` (o lo que exista de ella) está dentro de `raiz` una
/// vez resueltos los enlaces simbólicos.
fn confinada(raiz: &Path, ruta: &Path) -> Result<(), String> {
    let raiz_real = std::fs::canonicalize(raiz).map_err(|e| {
        format!(
            "la carpeta compartida «{}» no está disponible: {e}",
            raiz.display()
        )
    })?;
    let mut existente = ruta;
    while std::fs::symlink_metadata(existente).is_err() {
        match existente.parent() {
            Some(p) => existente = p,
            None => break,
        }
    }
    let real = std::fs::canonicalize(existente).map_err(|e| e.to_string())?;
    if real.starts_with(&raiz_real) {
        Ok(())
    } else {
        Err(format!(
            "«{}» sale de la carpeta compartida",
            ruta.display()
        ))
    }
}

/// Ruta que llega en una petición → ruta local. `~` y `~/…` se refieren a la
/// carpeta personal (SSH no expande nada: la ruta viaja en el protocolo).
fn ruta_pedida(bytes: &[u8]) -> Result<PathBuf, ErrorRed> {
    let os = rutas::os_de(bytes)?;
    let texto = os.to_string_lossy();
    if texto.is_empty() {
        return Ok(PathBuf::from("."));
    }
    if (texto == "~" || texto.starts_with("~/"))
        && let Some(casa) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))
    {
        let resto = texto.trim_start_matches('~').trim_start_matches('/');
        let mut p = PathBuf::from(casa);
        if !resto.is_empty() {
            p.push(resto);
        }
        return Ok(p);
    }
    Ok(PathBuf::from(os))
}

/// Lado del agente: atiende una petición por `transporte` y vuelve al
/// terminar. `carpeta_diario`: la de los diarios de la red (`None`, la de por
/// defecto). Cualquier ruta (SSH); ver [`servir_con`].
pub fn servir(
    transporte: &mut dyn Transporte,
    carpeta_diario: Option<PathBuf>,
) -> Result<Informe, ErrorRed> {
    servir_con(
        transporte,
        &Politica {
            carpeta_diario,
            raices: None,
        },
    )
}

/// Como [`servir`], con una política: por QUIC, solo dentro de las carpetas
/// compartidas.
pub fn servir_con(
    transporte: &mut dyn Transporte,
    politica: &Politica,
) -> Result<Informe, ErrorRed> {
    let r = servir_sin_despedirse(transporte, politica);
    let receptor = matches!(&r, Ok((true, _)));
    let r = r.map(|(_, i)| i);
    transporte.despedirse(receptor || r.is_err());
    r
}

/// [`servir_con`] sin el cierre: además del informe, si este lado fue el
/// receptor.
fn servir_sin_despedirse(
    transporte: &mut dyn Transporte,
    politica: &Politica,
) -> Result<(bool, Informe), ErrorRed> {
    let carpeta_diario = politica.carpeta_diario.clone();
    let resolver = |bytes: &[u8]| -> Result<PathBuf, String> {
        match &politica.raices {
            None => ruta_pedida(bytes).map_err(|e| e.to_string()),
            Some(r) => ruta_en_raices(bytes, r),
        }
    };
    let confinar = politica.raices.is_some();
    let varios = transporte.varios_flujos();
    let mut s = saludar_con(
        transporte.flujo_principal()?,
        &Saludo::propio_con_flujos(varios),
    )?;
    let t = s.lector.leer()?;
    if t.tipo != tipo::ABRIR {
        return Err(ErrorRed::Protocolo(format!(
            "se esperaba ABRIR y llegó {:#04x}",
            t.tipo
        )));
    }
    let abrir = Abrir::decodificar(&t.cuerpo)?;
    let n_flujos = if s.capacidades & capacidad::VARIOS_FLUJOS != 0 {
        abrir.flujos
    } else {
        0
    };
    let rechazar = |s: &mut Sesion, m: String| {
        let _ = s.escritor.escribir(
            tipo::ERROR,
            &MensajeError {
                mensaje: m.clone(),
                reanudable: false,
            }
            .codificar(),
        );
        let _ = s.escritor.vaciar();
        ErrorRed::Local(m)
    };
    let progreso = Arc::new(Progreso::default());
    match abrir.papel {
        Papel::Receptor {
            destino,
            origenes,
            dentro,
            opciones,
        } => {
            let destino = match resolver(&destino) {
                Ok(d) => d,
                Err(e) => return Err(rechazar(&mut s, e)),
            };
            s.escritor.escribir(tipo::LISTO, &[])?;
            s.escritor.vaciar()?;
            let flujos = aceptar_flujos(transporte, n_flujos)?;
            let config = ConfigReceptor {
                destino,
                origenes,
                dentro,
                opciones,
                id: abrir.id,
                carpeta_diario,
                confinar,
            };
            receptor::recibir_con_flujos(
                s.lector,
                s.escritor,
                s.capacidades,
                config,
                progreso,
                flujos,
            )
            .map(|i| (true, i))
        }
        Papel::Emisor {
            origenes,
            mut opciones,
        } => {
            let mut rutas = Vec::with_capacity(origenes.len());
            for o in &origenes {
                match resolver(o) {
                    Ok(r) if std::fs::symlink_metadata(&r).is_ok() => rutas.push(r),
                    Ok(r) => {
                        return Err(rechazar(
                            &mut s,
                            format!("el origen no existe: «{}»", r.display()),
                        ));
                    }
                    Err(e) => return Err(rechazar(&mut s, e)),
                }
            }
            if confinar {
                // Seguir un enlace podría leer fuera de la carpeta compartida.
                opciones.seguir_enlaces = false;
            }
            s.escritor.escribir(tipo::LISTO, &[])?;
            s.escritor.vaciar()?;
            let flujos = aceptar_flujos(transporte, n_flujos)?;
            let config = ConfigEmisor {
                origenes: rutas,
                opciones,
                // El agente que envía ajusta lo suyo (Fase 6): el protocolo no
                // lleva `--sin-optimizar`, y ajustar no cambia lo que llega.
                optimizar: true,
            };
            emisor::enviar_con_flujos(
                s.lector,
                s.escritor,
                s.capacidades,
                config,
                progreso,
                flujos,
            )
            .map(|i| (false, i))
        }
    }
}

/// Identificador estable de una transferencia: el mismo origen y destino dan
/// el mismo, así que relanzar la orden reanuda.
pub fn id_transferencia(origenes: &[String], destino: &str) -> u64 {
    let mut texto = String::new();
    for o in origenes {
        texto.push_str(o);
        texto.push('\0');
    }
    texto.push_str("->");
    texto.push_str(destino);
    xxhash_rust::xxh3::xxh3_64(texto.as_bytes())
}

/// Pruebas de la CLI: con `COPYZA_RED_CORTE=<bytes>`, el cliente corta su
/// escritura tras esos bytes, como una conexión que se cae. Solo existe con
/// la característica `pruebas` (no en el binario publicado).
#[cfg(feature = "pruebas")]
fn cortar_si_se_pide(flujo: Flujo) -> Flujo {
    match std::env::var("COPYZA_RED_CORTE")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
    {
        Some(n) => Flujo {
            lectura: flujo.lectura,
            escritura: Box::new(crate::transporte::Cortador::nuevo(flujo.escritura, n)),
        },
        None => flujo,
    }
}
