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
//!   … emisor y receptor (cada uno en un lado, según el papel) …
//! ```

use std::path::PathBuf;
use std::sync::Arc;

use crate::emisor::{self, ConfigEmisor};
use crate::informe::{Informe, Progreso};
use crate::mensaje::{Abrir, MensajeError, Papel, Saludo, tipo};
use crate::receptor::{self, ConfigReceptor};
use crate::trama::{EscritorTramas, LectorTramas};
use crate::transporte::{Flujo, Transporte};
use crate::{ErrorRed, rutas};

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
            return Err(ErrorRed::Remoto(
                MensajeError::decodificar(&t.cuerpo)?.mensaje,
            ));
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
            let _ = escritor.escribir(
                tipo::ERROR,
                &MensajeError {
                    mensaje: e.to_string(),
                }
                .codificar(),
            );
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
    let mut s = saludar(flujo)?;
    s.escritor.escribir(tipo::ABRIR, &abrir.codificar())?;
    s.escritor.vaciar()?;
    let t = s.lector.leer()?;
    match t.tipo {
        tipo::LISTO => {}
        tipo::ERROR => {
            return Err(ErrorRed::Remoto(
                MensajeError::decodificar(&t.cuerpo)?.mensaje,
            ));
        }
        otro => {
            return Err(ErrorRed::Protocolo(format!(
                "se esperaba LISTO y llegó {otro:#04x}"
            )));
        }
    }
    match local {
        LadoLocal::Emisor(c) => emisor::enviar(s.lector, s.escritor, s.capacidades, c, progreso),
        LadoLocal::Receptor(c) => {
            receptor::recibir(s.lector, s.escritor, s.capacidades, c, progreso)
        }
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
/// defecto).
pub fn servir(
    transporte: &mut dyn Transporte,
    carpeta_diario: Option<PathBuf>,
) -> Result<Informe, ErrorRed> {
    let mut s = saludar(transporte.flujo_principal()?)?;
    let t = s.lector.leer()?;
    if t.tipo != tipo::ABRIR {
        return Err(ErrorRed::Protocolo(format!(
            "se esperaba ABRIR y llegó {:#04x}",
            t.tipo
        )));
    }
    let abrir = Abrir::decodificar(&t.cuerpo)?;
    let rechazar = |s: &mut Sesion, m: String| {
        let _ = s.escritor.escribir(
            tipo::ERROR,
            &MensajeError { mensaje: m.clone() }.codificar(),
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
            let destino = match ruta_pedida(&destino) {
                Ok(d) => d,
                Err(e) => return Err(rechazar(&mut s, e.to_string())),
            };
            s.escritor.escribir(tipo::LISTO, &[])?;
            s.escritor.vaciar()?;
            let config = ConfigReceptor {
                destino,
                origenes,
                dentro,
                opciones,
                id: abrir.id,
                carpeta_diario,
            };
            receptor::recibir(s.lector, s.escritor, s.capacidades, config, progreso)
        }
        Papel::Emisor { origenes, opciones } => {
            let mut rutas = Vec::with_capacity(origenes.len());
            for o in &origenes {
                match ruta_pedida(o) {
                    Ok(r) if std::fs::symlink_metadata(&r).is_ok() => rutas.push(r),
                    Ok(r) => {
                        return Err(rechazar(
                            &mut s,
                            format!("el origen no existe: «{}»", r.display()),
                        ));
                    }
                    Err(e) => return Err(rechazar(&mut s, e.to_string())),
                }
            }
            s.escritor.escribir(tipo::LISTO, &[])?;
            s.escritor.vaciar()?;
            let config = ConfigEmisor {
                origenes: rutas,
                opciones,
            };
            emisor::enviar(s.lector, s.escritor, s.capacidades, config, progreso)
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
