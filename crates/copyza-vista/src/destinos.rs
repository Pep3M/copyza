// SPDX-License-Identifier: GPL-3.0-or-later

//! Destinos favoritos y recientes (fase3 §7.J).
//!
//! - **Favoritos**: una carpeta con nombre («Fotos en el USB»), guardada en
//!   `ajustes.json` con el disco en el que estaba al añadirla
//!   ([`DiscoGuardado`]). Antes de enseñarlos se mira si se pueden usar
//!   ([`disponibilidad`]): si la carpeta no está y su disco tampoco, el
//!   favorito sale atenuado y dice qué disco falta.
//! - **Recientes**: los 10 últimos destinos distintos del historial
//!   ([`recientes`]), sin los que ya son favoritos.
//!
//! Mirar el disco es E/S: se hace en el hilo de servicios a través de un
//! [`Sondeo`] (el real está en copyza-app; los tests usan uno inventado).

use std::path::{Path, PathBuf};

use copyza_core::{ClaseDisco, DiscoFisico, EntradaHistorial, RutaEvento};
use serde::{Deserialize, Serialize};

use crate::formato::Idioma;
use crate::perfiles::nombre_corto;

/// Cuántos destinos recientes se enseñan.
pub const MAX_RECIENTES: usize = 10;

/// El disco en el que estaba un favorito cuando se añadió.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoGuardado {
    /// Identificador del disco (el de [`DiscoFisico::id`]). Solo es estable
    /// mientras el disco sigue conectado (`8:16`, `disk4`, `PhysicalDrive2`):
    /// si se sabe el modelo, se compara por el modelo.
    pub id: String,
    /// Nombre para la interfaz: «Kingston DataTraveler (USB)».
    pub nombre: String,
    /// Modelo, si el sistema lo dio: identifica el disco aunque se vuelva a
    /// conectar con otro identificador.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modelo: Option<String>,
}

impl DiscoGuardado {
    /// `d` es este disco: mismo modelo o, si no se sabe el modelo, mismo
    /// identificador.
    pub fn es(&self, d: &DiscoFisico) -> bool {
        match (&self.modelo, d.modelo.as_deref().map(str::trim)) {
            (Some(m), Some(otro)) => m == otro,
            (Some(_), None) => false,
            (None, _) => d.id.0 == self.id,
        }
    }
}

/// Un destino favorito.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Favorito {
    /// Nombre que le dio el usuario.
    pub nombre: String,
    /// Carpeta.
    pub ruta: RutaEvento,
    /// Disco en el que estaba al añadirlo, si se supo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disco: Option<DiscoGuardado>,
}

impl Favorito {
    /// Favorito de `ruta` con el nombre de su carpeta y su disco (si se sabe).
    pub fn nuevo(ruta: PathBuf, sondeo: &dyn Sondeo) -> Self {
        let disco = disco_de(&ruta, sondeo);
        Self {
            nombre: nombre_corto(&ruta),
            ruta: RutaEvento(ruta),
            disco,
        }
    }
}

/// Lo que hace falta saber del sistema para decidir si un favorito se puede
/// usar. Hace E/S: nunca desde el hilo de la interfaz.
pub trait Sondeo {
    /// La ruta existe (sin seguir el último enlace no hace falta: basta con
    /// saber si hay algo).
    fn existe(&self, ruta: &Path) -> bool;
    /// Discos físicos de la ruta (de su carpeta existente más cercana).
    fn discos(&self, ruta: &Path) -> Vec<DiscoFisico>;
}

/// Si un favorito se puede usar ahora.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Disponibilidad {
    /// La carpeta existe.
    Lista,
    /// La carpeta no existe pero su disco está: se creará al copiar.
    SeCreara,
    /// Ni la carpeta ni su disco están: el disco no está conectado.
    DiscoDesconectado {
        /// Nombre del disco.
        disco: String,
    },
    /// La carpeta no está y no se sabe en qué disco estaba.
    NoEncontrada,
}

impl Disponibilidad {
    /// `true` si se puede copiar ahí ya.
    pub fn usable(&self) -> bool {
        matches!(self, Self::Lista | Self::SeCreara)
    }

    /// Explicación para la interfaz (vacía si está lista).
    pub fn explicacion(&self, idioma: Idioma) -> String {
        match (self, idioma) {
            (Self::Lista, _) => String::new(),
            (Self::SeCreara, Idioma::Es) => "La carpeta no existe: se creará al copiar".to_owned(),
            (Self::SeCreara, Idioma::En) => {
                "The folder does not exist: it will be created".to_owned()
            }
            (Self::DiscoDesconectado { disco }, Idioma::Es) => {
                format!("El disco «{disco}» no está conectado")
            }
            (Self::DiscoDesconectado { disco }, Idioma::En) => {
                format!("The disk “{disco}” is not connected")
            }
            (Self::NoEncontrada, Idioma::Es) => {
                "No se encuentra la carpeta: puede que su disco no esté conectado".to_owned()
            }
            (Self::NoEncontrada, Idioma::En) => {
                "The folder cannot be found: its disk may not be connected".to_owned()
            }
        }
    }
}

/// Mira si el favorito se puede usar.
///
/// Si la carpeta no existe, se busca la carpeta existente más cercana por
/// encima: si está en el mismo disco que se guardó, solo falta la carpeta
/// (y el motor la crea); si no, el disco no está conectado (en Linux, `/media/
/// usuario/USB` desaparece al desmontarlo y lo más cercano es `/media/
/// usuario`, en el disco del sistema; con un punto de montaje fijo como
/// `/mnt/usb`, la carpeta vacía que queda también es del disco del sistema).
/// Dos memorias del mismo modelo cuentan como el mismo disco. Sin disco
/// guardado no se puede
/// distinguir, y se dice que no se encuentra: crear la carpeta en el disco
/// del sistema donde antes estaba montado un USB sería peor que avisar.
pub fn disponibilidad(f: &Favorito, sondeo: &dyn Sondeo) -> Disponibilidad {
    let ruta = f.ruta.ruta();
    if sondeo.existe(ruta) {
        return Disponibilidad::Lista;
    }
    let Some(disco) = &f.disco else {
        return Disponibilidad::NoEncontrada;
    };
    let cercana = ruta
        .ancestors()
        .skip(1)
        .filter(|a| !a.as_os_str().is_empty())
        .find(|a| sondeo.existe(a));
    let esta = cercana.is_some_and(|a| sondeo.discos(a).iter().any(|d| disco.es(d)));
    if esta {
        Disponibilidad::SeCreara
    } else {
        Disponibilidad::DiscoDesconectado {
            disco: disco.nombre.clone(),
        }
    }
}

/// El disco de `ruta` para guardarlo con un favorito: el primero que se
/// conoce (no los `desconocido`). Su nombre es el modelo con la clase
/// («Kingston DataTraveler (USB)») o solo la clase («USB»).
pub fn disco_de(ruta: &Path, sondeo: &dyn Sondeo) -> Option<DiscoGuardado> {
    let d = sondeo.discos(ruta).into_iter().find(|d| {
        d.clase != ClaseDisco::Desconocido && !d.id.0.is_empty() && !d.id.0.ends_with('?')
    })?;
    let clase = d.clase.nombre();
    let modelo = d
        .modelo
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .map(str::to_owned);
    let nombre = match &modelo {
        Some(m) => format!("{m} ({clase})"),
        None => clase.to_owned(),
    };
    Some(DiscoGuardado {
        id: d.id.0,
        nombre,
        modelo,
    })
}

/// Los últimos `n` destinos distintos del historial, del más reciente al más
/// antiguo, sin los de `excluir` (los favoritos). Con `Destino::Ruta` (un
/// único origen copiado «como»), el destino es su carpeta.
pub fn recientes(entradas: &[EntradaHistorial], excluir: &[PathBuf], n: usize) -> Vec<PathBuf> {
    let mut orden: Vec<&EntradaHistorial> = entradas.iter().collect();
    orden.sort_by(|a, b| b.fin_ms.cmp(&a.fin_ms).then_with(|| b.clave.cmp(&a.clave)));
    let mut lista: Vec<PathBuf> = Vec::new();
    for e in orden {
        if lista.len() >= n {
            break;
        }
        let destino = e.peticion.destino.ruta();
        let carpeta = if e.peticion.dentro_de_destino {
            destino.to_path_buf()
        } else {
            match destino.parent() {
                Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
                _ => continue,
            }
        };
        if !lista.contains(&carpeta) && !excluir.contains(&carpeta) {
            lista.push(carpeta);
        }
    }
    lista
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// Un sistema inventado: rutas que existen y el disco de cada una.
    #[derive(Default)]
    struct Falso {
        existen: Vec<PathBuf>,
        discos: HashMap<PathBuf, DiscoFisico>,
    }

    impl Sondeo for Falso {
        fn existe(&self, ruta: &Path) -> bool {
            self.existen.iter().any(|e| e == ruta)
        }
        fn discos(&self, ruta: &Path) -> Vec<DiscoFisico> {
            ruta.ancestors()
                .find_map(|a| self.discos.get(a).cloned())
                .into_iter()
                .collect()
        }
    }

    fn usb() -> DiscoFisico {
        let mut d = DiscoFisico::nuevo("usb-Kingston_123", ClaseDisco::Usb);
        d.modelo = Some("Kingston DataTraveler".to_owned());
        d.extraible = true;
        d
    }

    fn nvme() -> DiscoFisico {
        DiscoFisico::nuevo("nvme-Samsung_1", ClaseDisco::Nvme)
    }

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    /// El USB montado en /media/yo/USB con la carpeta Fotos.
    fn conectado() -> Falso {
        let mut f = Falso::default();
        for r in [
            "/",
            "/media",
            "/media/yo",
            "/media/yo/USB",
            "/media/yo/USB/Fotos",
        ] {
            f.existen.push(p(r));
        }
        f.discos.insert(p("/"), nvme());
        f.discos.insert(p("/media/yo/USB"), usb());
        f
    }

    /// El mismo sistema con el USB desconectado.
    fn desconectado() -> Falso {
        let mut f = Falso::default();
        for r in ["/", "/media", "/media/yo"] {
            f.existen.push(p(r));
        }
        f.discos.insert(p("/"), nvme());
        f
    }

    #[test]
    fn el_favorito_guarda_su_disco() {
        let f = Favorito::nuevo(p("/media/yo/USB/Fotos"), &conectado());
        assert_eq!(f.nombre, "Fotos");
        assert_eq!(
            f.disco,
            Some(DiscoGuardado {
                id: "usb-Kingston_123".to_owned(),
                nombre: "Kingston DataTraveler (USB)".to_owned(),
                modelo: Some("Kingston DataTraveler".to_owned()),
            })
        );
        // Sin modelo, la clase y el identificador.
        let f = Favorito::nuevo(p("/home/yo/Copias"), &conectado());
        assert_eq!(f.disco.map(|d| d.nombre), Some("NVMe".to_owned()));
        // Un disco desconocido no se guarda.
        let mut s = Falso::default();
        s.discos
            .insert(p("/"), DiscoFisico::desconocido("volumen:?"));
        assert_eq!(Favorito::nuevo(p("/x"), &s).disco, None);
    }

    #[test]
    fn disco_desconectado_explica_cual() {
        let f = Favorito::nuevo(p("/media/yo/USB/Fotos"), &conectado());
        assert_eq!(disponibilidad(&f, &conectado()), Disponibilidad::Lista);
        let d = disponibilidad(&f, &desconectado());
        assert_eq!(
            d,
            Disponibilidad::DiscoDesconectado {
                disco: "Kingston DataTraveler (USB)".to_owned()
            }
        );
        assert!(!d.usable());
        assert_eq!(
            d.explicacion(Idioma::Es),
            "El disco «Kingston DataTraveler (USB)» no está conectado"
        );
        assert_eq!(
            d.explicacion(Idioma::En),
            "The disk “Kingston DataTraveler (USB)” is not connected"
        );
    }

    #[test]
    fn carpeta_que_falta_en_un_disco_conectado_se_creara() {
        let mut f = Favorito::nuevo(p("/media/yo/USB/Fotos"), &conectado());
        f.ruta = RutaEvento(p("/media/yo/USB/Fotos/2026"));
        let d = disponibilidad(&f, &conectado());
        assert_eq!(d, Disponibilidad::SeCreara);
        assert!(d.usable());
        assert!(!d.explicacion(Idioma::Es).is_empty());
    }

    #[test]
    fn el_disco_se_reconoce_por_su_modelo_aunque_cambie_su_identificador() {
        let f = Favorito::nuevo(p("/media/yo/USB/Fotos"), &conectado());
        // Vuelto a conectar con otro identificador y sin la carpeta.
        let mut s = conectado();
        s.existen.retain(|r| r != &p("/media/yo/USB/Fotos"));
        let mut otro = usb();
        otro.id = copyza_core::IdDisco("8:32".to_owned());
        s.discos.insert(p("/media/yo/USB"), otro);
        assert_eq!(disponibilidad(&f, &s), Disponibilidad::SeCreara);
        // Un punto de montaje fijo (`/mnt/usb`) sin el disco: la carpeta vacía
        // que queda es del disco del sistema, así que no se usa.
        let mut f = f;
        f.ruta = RutaEvento(p("/mnt/usb/Fotos"));
        let mut s = desconectado();
        s.existen.extend([p("/mnt"), p("/mnt/usb")]);
        assert!(matches!(
            disponibilidad(&f, &s),
            Disponibilidad::DiscoDesconectado { .. }
        ));
    }

    #[test]
    fn sin_disco_guardado_no_se_encuentra() {
        let f = Favorito {
            nombre: "Viejo".to_owned(),
            ruta: RutaEvento(p("/media/yo/USB/Fotos")),
            disco: None,
        };
        assert_eq!(disponibilidad(&f, &conectado()), Disponibilidad::Lista);
        let d = disponibilidad(&f, &desconectado());
        assert_eq!(d, Disponibilidad::NoEncontrada);
        assert!(!d.usable());
    }
}
