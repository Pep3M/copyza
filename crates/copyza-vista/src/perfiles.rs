// SPDX-License-Identifier: GPL-3.0-or-later

//! Perfiles de copia (fase3 §7.J): «Backup de fotos → disco USB, verificar
//! completa, saltar idénticos, discreto, al terminar expulsar».
//!
//! Un [`Perfil`] guarda solo las opciones de [`Opciones`] que la interfaz
//! enseña; el resto sale de las opciones de base de la aplicación (carpeta de
//! los diarios, política de conflictos general…). [`Perfil::opciones`] es la
//! única forma de pasar de un perfil a `Opciones`, y [`Perfil::de_opciones`]
//! hace la vuelta: los tests comprueban que la ida y la vuelta dan
//! exactamente las mismas `Opciones`.
//!
//! Se guardan en `ajustes.json` ([`crate::ajustes`]) con los campos que
//! faltan a su valor por defecto, así que un perfil escrito por una versión
//! anterior (con menos campos) se sigue leyendo; un perfil que no se entiende
//! se descarta sin perder los demás ni el resto de los ajustes.

use std::path::Path;

use copyza_core::{Opciones, Resolucion, RutaEvento, Verificacion};
use serde::{Deserialize, Serialize};

use crate::ajustes::AlTerminar;
use crate::formato::{self, Idioma};

/// Un perfil de copia.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Perfil {
    /// Nombre, único entre los perfiles («Backup de fotos»).
    pub nombre: String,
    /// Carpeta de destino que propone al elegirlo en la nueva copia.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destino: Option<RutaEvento>,
    /// Qué verificar.
    pub verificacion: Verificacion,
    /// Saltar sin preguntar los ficheros idénticos del destino.
    pub saltar_identicos: bool,
    /// Qué hacer con los que difieren; `None`, la política general (la de
    /// los ajustes o la recordada con «recordar siempre»).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub si_difieren: Option<Resolucion>,
    /// Modo discreto.
    pub discreto: bool,
    /// Límite de velocidad en bytes por segundo; `None`, sin límite propio.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limite_bytes_s: Option<u64>,
    /// Generar manifiesto: huellas de todo lo copiado (eventos por fichero y
    /// huellas también de clonados y renombrados). El historial guarda el
    /// manifiesto `.blake3` (fase3 §3.4).
    pub manifiesto: bool,
    /// Qué hacer al terminar; `None`, lo de los ajustes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub al_terminar: Option<AlTerminar>,
}

impl Default for Perfil {
    fn default() -> Self {
        Self {
            nombre: String::new(),
            destino: None,
            verificacion: Verificacion::Normal,
            saltar_identicos: true,
            si_difieren: None,
            discreto: false,
            limite_bytes_s: None,
            manifiesto: false,
            al_terminar: None,
        }
    }
}

impl Perfil {
    /// Un perfil con este nombre y lo demás por defecto.
    pub fn nuevo(nombre: impl Into<String>) -> Self {
        Self {
            nombre: nombre.into(),
            ..Self::default()
        }
    }

    /// Las opciones de una copia con este perfil: las de `base` con lo que
    /// dice el perfil encima. Es pura: la misma entrada da siempre lo mismo.
    pub fn opciones(&self, base: &Opciones) -> Opciones {
        let mut o = base.clone();
        o.verificacion = self.verificacion;
        o.conflictos.saltar_identicos = self.saltar_identicos;
        if let Some(r) = self.si_difieren {
            o.conflictos.si_difieren = r;
        }
        o.discreto = self.discreto;
        if self.limite_bytes_s.is_some() {
            o.limite_bytes_s = self.limite_bytes_s;
        }
        o.eventos_por_fichero = self.manifiesto;
        o.calcular_huellas = self.manifiesto;
        o
    }

    /// La vuelta: el perfil que da `opciones` (con el destino y el «al
    /// terminar» aparte, porque no están en `Opciones`). La política de
    /// conflictos y el límite quedan fijados en el perfil.
    pub fn de_opciones(
        nombre: impl Into<String>,
        destino: Option<RutaEvento>,
        al_terminar: Option<AlTerminar>,
        opciones: &Opciones,
    ) -> Self {
        Self {
            nombre: nombre.into(),
            destino,
            verificacion: opciones.verificacion,
            saltar_identicos: opciones.conflictos.saltar_identicos,
            si_difieren: Some(opciones.conflictos.si_difieren),
            discreto: opciones.discreto,
            limite_bytes_s: opciones.limite_bytes_s,
            manifiesto: opciones.eventos_por_fichero && opciones.calcular_huellas,
            al_terminar,
        }
    }

    /// Qué hacer al terminar con este perfil (`base`, la de los ajustes).
    pub fn al_terminar(&self, base: AlTerminar) -> AlTerminar {
        self.al_terminar.unwrap_or(base)
    }

    /// Resumen en una línea: «Verificación completa · discreto · al terminar
    /// expulsar».
    pub fn resumen(&self, idioma: Idioma) -> String {
        let es = idioma == Idioma::Es;
        let mut partes: Vec<String> = Vec::new();
        if let Some(d) = &self.destino {
            partes.push(format!("→ {}", nombre_corto(d.ruta())));
        }
        partes.push(
            match (self.verificacion, es) {
                (Verificacion::Ninguna, true) => "sin verificar",
                (Verificacion::Ninguna, false) => "no verification",
                (Verificacion::Normal, true) => "verificación normal",
                (Verificacion::Normal, false) => "normal verification",
                (Verificacion::Completa, true) => "verificación completa",
                (Verificacion::Completa, false) => "full verification",
            }
            .to_owned(),
        );
        if !self.saltar_identicos {
            partes.push(
                if es {
                    "compara idénticos"
                } else {
                    "rewrites identical"
                }
                .to_owned(),
            );
        }
        if let Some(r) = self.si_difieren {
            partes.push(format!(
                "{}: {}",
                if es { "si difieren" } else { "if different" },
                resolucion(r, idioma)
            ));
        }
        if self.discreto {
            partes.push(if es { "discreto" } else { "low priority" }.to_owned());
        }
        if let Some(l) = self.limite_bytes_s {
            partes.push(format!(
                "{} {}",
                if es { "como mucho" } else { "at most" },
                formato::velocidad(l, idioma)
            ));
        }
        if self.manifiesto {
            partes.push(
                if es {
                    "con manifiesto"
                } else {
                    "with manifest"
                }
                .to_owned(),
            );
        }
        if let Some(a) = self.al_terminar {
            partes.push(format!(
                "{} {}",
                if es { "al terminar:" } else { "when done:" },
                al_terminar(a, idioma)
            ));
        }
        partes.join(" · ")
    }
}

/// Nombre de una política de conflictos para la interfaz.
pub fn resolucion(r: Resolucion, idioma: Idioma) -> &'static str {
    match (r, idioma) {
        (Resolucion::Preguntar, Idioma::Es) => "preguntar",
        (Resolucion::Preguntar, Idioma::En) => "ask",
        (Resolucion::Saltar, Idioma::Es) => "saltar",
        (Resolucion::Saltar, Idioma::En) => "skip",
        (Resolucion::Reemplazar, Idioma::Es) => "reemplazar",
        (Resolucion::Reemplazar, Idioma::En) => "replace",
        (Resolucion::ReemplazarSiMasNuevo, Idioma::Es) => "reemplazar si es más nuevo",
        (Resolucion::ReemplazarSiMasNuevo, Idioma::En) => "replace if newer",
        (Resolucion::ConservarAmbos, Idioma::Es) => "conservar ambos",
        (Resolucion::ConservarAmbos, Idioma::En) => "keep both",
    }
}

/// Nombre de «al terminar» para la interfaz.
pub fn al_terminar(a: AlTerminar, idioma: Idioma) -> &'static str {
    match (a, idioma) {
        (AlTerminar::Nada, Idioma::Es) => "nada",
        (AlTerminar::Nada, Idioma::En) => "nothing",
        (AlTerminar::Notificar, Idioma::Es) => "notificar",
        (AlTerminar::Notificar, Idioma::En) => "notify",
        (AlTerminar::Expulsar, Idioma::Es) => "expulsar el disco",
        (AlTerminar::Expulsar, Idioma::En) => "eject the disk",
    }
}

/// Último componente de una ruta (o la ruta entera si no tiene: `/`, `C:\`).
pub fn nombre_corto(ruta: &Path) -> String {
    ruta.file_name().map_or_else(
        || ruta.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// Por qué no se puede guardar un perfil.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FalloPerfil {
    /// Sin nombre.
    SinNombre,
    /// Ya hay otro perfil con ese nombre.
    NombreRepetido,
    /// El límite de velocidad no es un número positivo.
    LimiteInvalido,
}

impl FalloPerfil {
    /// Texto para el aviso en línea del editor.
    pub fn texto(self, idioma: Idioma) -> &'static str {
        match (self, idioma) {
            (Self::SinNombre, Idioma::Es) => "Ponle un nombre al perfil.",
            (Self::SinNombre, Idioma::En) => "Give the profile a name.",
            (Self::NombreRepetido, Idioma::Es) => "Ya hay un perfil con ese nombre.",
            (Self::NombreRepetido, Idioma::En) => "There is already a profile with that name.",
            (Self::LimiteInvalido, Idioma::Es) => {
                "El límite tiene que ser un número de MB/s mayor que cero (o nada)."
            }
            (Self::LimiteInvalido, Idioma::En) => {
                "The limit has to be a number of MB/s above zero (or empty)."
            }
        }
    }
}

/// Lee el límite del editor, en MB/s (decimales con coma o punto). Vacío:
/// sin límite.
pub fn leer_limite_mb_s(texto: &str) -> Result<Option<u64>, FalloPerfil> {
    let t = texto.trim();
    if t.is_empty() {
        return Ok(None);
    }
    let n: f64 = t
        .replace(',', ".")
        .parse()
        .map_err(|_| FalloPerfil::LimiteInvalido)?;
    if !n.is_finite() || n <= 0.0 || n > 1.0e9 {
        return Err(FalloPerfil::LimiteInvalido);
    }
    // f64 → u64: acotado arriba, así que no se desborda.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let bytes = (n * 1_000_000.0).round() as u64;
    Ok(Some(bytes.max(1)))
}

/// El límite para el editor, en MB/s («10», «2,5»).
pub fn limite_mb_s(bytes_s: Option<u64>, idioma: Idioma) -> String {
    let Some(b) = bytes_s else {
        return String::new();
    };
    let mb = b as f64 / 1_000_000.0;
    let mut t = format!("{mb:.3}");
    while t.ends_with('0') {
        t.pop();
    }
    if t.ends_with('.') {
        t.pop();
    }
    if idioma == Idioma::Es {
        t = t.replace('.', ",");
    }
    t
}

/// Comprueba un perfil antes de guardarlo en `perfiles` (en la posición
/// `indice`, o al final si es `None`): nombre no vacío y no repetido.
pub fn validar(
    perfil: &Perfil,
    perfiles: &[Perfil],
    indice: Option<usize>,
) -> Result<(), FalloPerfil> {
    let nombre = perfil.nombre.trim();
    if nombre.is_empty() {
        return Err(FalloPerfil::SinNombre);
    }
    let repetido = perfiles
        .iter()
        .enumerate()
        .any(|(i, p)| Some(i) != indice && p.nombre.trim().eq_ignore_ascii_case(nombre));
    if repetido {
        return Err(FalloPerfil::NombreRepetido);
    }
    Ok(())
}

/// Deja una lista de perfiles leída de disco en un estado coherente: sin
/// nombres vacíos ni repetidos (se queda el primero). Devuelve cuántos quitó.
pub fn normalizar(perfiles: &mut Vec<Perfil>) -> usize {
    let antes = perfiles.len();
    let mut vistos: Vec<String> = Vec::new();
    perfiles.retain_mut(|p| {
        p.nombre = p.nombre.trim().to_owned();
        let clave = p.nombre.to_lowercase();
        if p.nombre.is_empty() || vistos.contains(&clave) {
            return false;
        }
        vistos.push(clave);
        true
    });
    antes - perfiles.len()
}

/// Índice del perfil llamado `nombre`.
pub fn buscar(perfiles: &[Perfil], nombre: &str) -> Option<usize> {
    perfiles.iter().position(|p| p.nombre == nombre)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limite_en_mb_s() {
        assert_eq!(leer_limite_mb_s(""), Ok(None));
        assert_eq!(leer_limite_mb_s(" 10 "), Ok(Some(10_000_000)));
        assert_eq!(leer_limite_mb_s("2,5"), Ok(Some(2_500_000)));
        assert_eq!(leer_limite_mb_s("0.5"), Ok(Some(500_000)));
        assert_eq!(leer_limite_mb_s("0"), Err(FalloPerfil::LimiteInvalido));
        assert_eq!(leer_limite_mb_s("-3"), Err(FalloPerfil::LimiteInvalido));
        assert_eq!(leer_limite_mb_s("diez"), Err(FalloPerfil::LimiteInvalido));
        assert_eq!(leer_limite_mb_s("inf"), Err(FalloPerfil::LimiteInvalido));
        assert_eq!(limite_mb_s(Some(2_500_000), Idioma::Es), "2,5");
        assert_eq!(limite_mb_s(Some(10_000_000), Idioma::En), "10");
        assert_eq!(limite_mb_s(None, Idioma::Es), "");
        for t in ["1", "2,5", "0,125", "750"] {
            let b = leer_limite_mb_s(t).ok().flatten();
            assert_eq!(limite_mb_s(b, Idioma::Es), t);
        }
    }

    #[test]
    fn nombres_unicos_y_no_vacios() {
        let lista = vec![Perfil::nuevo("Fotos"), Perfil::nuevo("Música")];
        assert_eq!(
            validar(&Perfil::nuevo("  "), &lista, None),
            Err(FalloPerfil::SinNombre)
        );
        assert_eq!(
            validar(&Perfil::nuevo("fotos"), &lista, None),
            Err(FalloPerfil::NombreRepetido)
        );
        // Guardar el mismo perfil con su nombre no es repetirlo.
        assert_eq!(validar(&Perfil::nuevo("Fotos"), &lista, Some(0)), Ok(()));
        assert_eq!(validar(&Perfil::nuevo("Vídeos"), &lista, None), Ok(()));

        let mut leidos = vec![
            Perfil::nuevo(" Fotos "),
            Perfil::nuevo(""),
            Perfil::nuevo("FOTOS"),
            Perfil::nuevo("Música"),
        ];
        assert_eq!(normalizar(&mut leidos), 2);
        let nombres: Vec<&str> = leidos.iter().map(|p| p.nombre.as_str()).collect();
        assert_eq!(nombres, ["Fotos", "Música"]);
        assert_eq!(buscar(&leidos, "Música"), Some(1));
    }

    #[test]
    fn resumen_en_una_linea() {
        let p = Perfil {
            nombre: "Backup de fotos".to_owned(),
            destino: Some(RutaEvento::from(Path::new("/media/usb/Fotos"))),
            verificacion: Verificacion::Completa,
            discreto: true,
            al_terminar: Some(AlTerminar::Expulsar),
            ..Perfil::default()
        };
        assert_eq!(
            p.resumen(Idioma::Es),
            "→ Fotos · verificación completa · discreto · al terminar: expulsar el disco"
        );
        assert_eq!(
            p.resumen(Idioma::En),
            "→ Fotos · full verification · low priority · when done: eject the disk"
        );
    }
}
