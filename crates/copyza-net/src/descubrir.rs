// SPDX-License-Identifier: GPL-3.0-or-later

//! Descubrimiento en la red de casa con mDNS (fase5 §12.1).
//!
//! Cada agente que escucha anuncia `_copyza._udp.local.` con su nombre, el
//! puerto y el principio de su huella (TXT `id`); el que espera para
//! emparejar se anuncia aparte con `emp=1`. El anuncio no da acceso a nada:
//! solo dice dónde está cada equipo. Conectar exige la huella fijada (los
//! emparejados) o confirmar el código (emparejar).
//!
//! `COPYZA_SIN_MDNS=1` lo apaga (pruebas, redes donde molesta): entonces se
//! usa la última dirección conocida de cada equipo.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

use crate::ErrorRed;
use crate::equipos::{Huella, huella_hex};

/// Tipo de servicio.
pub const SERVICIO: &str = "_copyza._udp.local.";

/// Caracteres hexadecimales de la huella que van en el anuncio.
const ID_ANUNCIO: usize = 16;

/// `true` si `COPYZA_SIN_MDNS` está puesto.
pub fn apagado() -> bool {
    std::env::var_os("COPYZA_SIN_MDNS").is_some_and(|v| !v.is_empty() && v != "0")
}

/// Un equipo visto en la red.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Visto {
    /// Nombre anunciado.
    pub nombre: String,
    /// Principio de su huella en hexadecimal.
    pub id: String,
    /// Direcciones con el puerto anunciado.
    pub direcciones: Vec<SocketAddr>,
    /// Espera para emparejar (no es su agente).
    pub emparejar: bool,
}

impl Visto {
    /// `true` si es el equipo de esa huella.
    pub fn es(&self, h: &Huella) -> bool {
        !self.id.is_empty() && huella_hex(h).starts_with(&self.id)
    }
}

/// Lo que dice un anuncio → equipo visto. Separado de mdns-sd para probarlo
/// sin red (descubrimiento simulado).
pub fn interpretar(
    instancia: &str,
    puerto: u16,
    ips: &[IpAddr],
    id: Option<&str>,
    emp: Option<&str>,
) -> Option<Visto> {
    let id = id?.trim().to_ascii_lowercase();
    if id.len() != ID_ANUNCIO || !id.bytes().all(|b| b.is_ascii_hexdigit()) || puerto == 0 {
        return None;
    }
    let nombre = instancia
        .strip_suffix(SERVICIO)
        .map_or(instancia, |n| n.trim_end_matches('.'))
        .replace("\\.", ".")
        .replace("\\\\", "\\");
    let mut direcciones: Vec<SocketAddr> =
        ips.iter().map(|ip| SocketAddr::new(*ip, puerto)).collect();
    // Primero IPv4 (los enlaces locales IPv6 necesitan el ámbito).
    direcciones.sort_by_key(|d| (!d.is_ipv4(), *d));
    direcciones.dedup();
    Some(Visto {
        nombre: crate::equipos::limpiar_nombre(&nombre),
        id,
        direcciones,
        emparejar: emp == Some("1"),
    })
}

/// Anuncio en marcha; se retira al soltarlo.
pub struct Anuncio {
    demonio: mdns_sd::ServiceDaemon,
    nombre_completo: String,
}

impl std::fmt::Debug for Anuncio {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Anuncio")
            .field("nombre", &self.nombre_completo)
            .finish_non_exhaustive()
    }
}

fn error_mdns(e: impl std::fmt::Display) -> ErrorRed {
    ErrorRed::Local(format!("mDNS: {e}"))
}

impl Anuncio {
    /// Anuncia este equipo.
    pub fn nuevo(
        nombre: &str,
        huella: &Huella,
        puerto: u16,
        emparejar: bool,
    ) -> Result<Self, ErrorRed> {
        let demonio = mdns_sd::ServiceDaemon::new().map_err(error_mdns)?;
        let instancia = if emparejar {
            format!("{nombre} (emparejar)")
        } else {
            nombre.to_owned()
        };
        let host: String = nombre
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let id = huella_hex(huella)[..ID_ANUNCIO].to_owned();
        let mut txt = vec![("v", "1".to_owned()), ("id", id)];
        if emparejar {
            txt.push(("emp", "1".to_owned()));
        }
        let info = mdns_sd::ServiceInfo::new(
            SERVICIO,
            &instancia,
            &format!("{host}.local."),
            "",
            puerto,
            &txt[..],
        )
        .map_err(error_mdns)?
        .enable_addr_auto();
        let nombre_completo = info.get_fullname().to_owned();
        demonio.register(info).map_err(error_mdns)?;
        Ok(Self {
            demonio,
            nombre_completo,
        })
    }
}

impl Drop for Anuncio {
    fn drop(&mut self) {
        let _ = self.demonio.unregister(&self.nombre_completo);
        let _ = self.demonio.shutdown();
    }
}

/// Busca equipos durante `espera`.
pub fn buscar(espera: Duration) -> Result<Vec<Visto>, ErrorRed> {
    let demonio = mdns_sd::ServiceDaemon::new().map_err(error_mdns)?;
    let rx = demonio.browse(SERVICIO).map_err(error_mdns)?;
    let limite = Instant::now() + espera;
    let mut vistos: HashMap<String, Visto> = HashMap::new();
    while let Some(queda) = limite.checked_duration_since(Instant::now()) {
        match rx.recv_timeout(queda) {
            Ok(mdns_sd::ServiceEvent::ServiceResolved(info)) => {
                let ips: Vec<IpAddr> = info
                    .get_addresses()
                    .iter()
                    .map(mdns_sd::ScopedIp::to_ip_addr)
                    .collect();
                if let Some(v) = interpretar(
                    info.get_fullname(),
                    info.get_port(),
                    &ips,
                    info.get_property_val_str("id"),
                    info.get_property_val_str("emp"),
                ) {
                    vistos.insert(info.get_fullname().to_owned(), v);
                }
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    let _ = demonio.stop_browse(SERVICIO);
    let _ = demonio.shutdown();
    let mut v: Vec<Visto> = vistos.into_values().collect();
    v.sort_by(|a, b| a.nombre.cmp(&b.nombre));
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anuncios_simulados() {
        let ip4: IpAddr = [192, 168, 1, 7].into();
        let ip6: IpAddr = "fe80::1".parse().unwrap();
        let v = interpretar(
            "sobre\\.mesa._copyza._udp.local.",
            47017,
            &[ip6, ip4],
            Some("0123456789ABCDEF"),
            None,
        )
        .unwrap();
        assert_eq!(v.nombre, "sobre.mesa");
        assert_eq!(v.direcciones[0], SocketAddr::new(ip4, 47017));
        assert!(!v.emparejar);
        let mut h = [0u8; 32];
        h[..8].copy_from_slice(&[0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef]);
        assert!(v.es(&h));
        assert!(!v.es(&[0; 32]));
        // Sin id, con un id raro o sin puerto: no es de Copyza.
        assert!(interpretar("x._copyza._udp.local.", 1, &[ip4], None, None).is_none());
        assert!(interpretar("x._copyza._udp.local.", 1, &[ip4], Some("zz"), None).is_none());
        assert!(
            interpretar(
                "x._copyza._udp.local.",
                0,
                &[ip4],
                Some("0123456789abcdef"),
                None
            )
            .is_none()
        );
        let e = interpretar(
            "x (emparejar)._copyza._udp.local.",
            47018,
            &[ip4],
            Some("0123456789abcdef"),
            Some("1"),
        )
        .unwrap();
        assert!(e.emparejar);
    }
}
