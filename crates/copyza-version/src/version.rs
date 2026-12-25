// SPDX-License-Identifier: GPL-3.0-or-later

//! Versiones `MAYOR.MENOR.PARCHE[-PREVIA]` con la precedencia de SemVer 2.0
//! (§11): una previa va antes que su versión final, y las partes de la previa
//! se comparan una a una (las numéricas como números y antes que las de
//! texto). Sin metadatos de compilación (`+…`): Copyza no los usa.

use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

/// Una versión de Copyza.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Version {
    pub mayor: u64,
    pub menor: u64,
    pub parche: u64,
    /// Partes de la previa (`beta.1` → `["beta", "1"]`); vacía, versión final.
    pub previa: Vec<String>,
}

/// La versión no tiene la forma `X.Y.Z[-previa]`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("versión no válida: «{0}»")]
pub struct VersionNoValida(pub String);

impl Version {
    /// `true` si es una previa (beta, rc…).
    pub fn es_previa(&self) -> bool {
        !self.previa.is_empty()
    }

    /// Número de la previa (`beta.3` → 3), si acaba en número.
    pub fn numero_previa(&self) -> Option<u64> {
        self.previa.last().and_then(|p| p.parse().ok())
    }

    /// Versión para Windows Installer, que solo entiende `X.Y.Z` con
    /// `Z ≤ 65535` (el cuarto campo lo ignora al comparar). Para que cada
    /// beta sea mayor que la anterior y menor que la final, el tercer campo
    /// es `parche × 1000 + n` en la previa `n` y `parche × 1000 + 999` en la
    /// final: `0.9.0-beta.1` → `0.9.1`, `0.9.0` → `0.9.999`,
    /// `1.0.0` → `1.0.999`. `None` si no cabe (parche > 64 o previa ≥ 999).
    pub fn para_msi(&self) -> Option<String> {
        let n = if self.es_previa() {
            let n = self.numero_previa()?;
            if n >= 999 {
                return None;
            }
            n
        } else {
            999
        };
        let tercero = self.parche.checked_mul(1000)?.checked_add(n)?;
        if self.mayor > 255 || self.menor > 255 || tercero > 65535 {
            return None;
        }
        Some(format!("{}.{}.{}", self.mayor, self.menor, tercero))
    }

    /// `X.Y.Z` sin la previa (macOS, `CFBundleShortVersionString`).
    pub fn numerica(&self) -> String {
        format!("{}.{}.{}", self.mayor, self.menor, self.parche)
    }
}

impl FromStr for Version {
    type Err = VersionNoValida;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let mal = || VersionNoValida(s.to_owned());
        let s = s.trim();
        let s = s.strip_prefix('v').unwrap_or(s);
        let (nucleo, previa) = match s.split_once('-') {
            Some((n, p)) => (n, Some(p)),
            None => (s, None),
        };
        let mut partes = nucleo.split('.');
        let mut numero = || -> Result<u64, VersionNoValida> {
            let p = partes.next().ok_or_else(mal)?;
            // SemVer no admite ceros a la izquierda.
            if p.is_empty() || (p.len() > 1 && p.starts_with('0')) {
                return Err(mal());
            }
            p.parse().map_err(|_| mal())
        };
        let (mayor, menor, parche) = (numero()?, numero()?, numero()?);
        if partes.next().is_some() {
            return Err(mal());
        }
        let previa = match previa {
            None => Vec::new(),
            Some(p) => {
                let v: Vec<String> = p.split('.').map(str::to_owned).collect();
                let valida = |x: &String| {
                    !x.is_empty() && x.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                };
                if !v.iter().all(valida) {
                    return Err(mal());
                }
                v
            }
        };
        Ok(Version {
            mayor,
            menor,
            parche,
            previa,
        })
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.mayor, self.menor, self.parche)?;
        if self.es_previa() {
            write!(f, "-{}", self.previa.join("."))?;
        }
        Ok(())
    }
}

impl Ord for Version {
    fn cmp(&self, otra: &Self) -> Ordering {
        (self.mayor, self.menor, self.parche)
            .cmp(&(otra.mayor, otra.menor, otra.parche))
            .then_with(|| match (self.es_previa(), otra.es_previa()) {
                (false, false) => Ordering::Equal,
                (true, false) => Ordering::Less,
                (false, true) => Ordering::Greater,
                (true, true) => comparar_previas(&self.previa, &otra.previa),
            })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, otra: &Self) -> Option<Ordering> {
        Some(self.cmp(otra))
    }
}

fn comparar_previas(a: &[String], b: &[String]) -> Ordering {
    for (x, y) in a.iter().zip(b) {
        let o = match (x.parse::<u64>(), y.parse::<u64>()) {
            (Ok(m), Ok(n)) => m.cmp(&n),
            (Ok(_), Err(_)) => Ordering::Less,
            (Err(_), Ok(_)) => Ordering::Greater,
            (Err(_), Err(_)) => x.cmp(y),
        };
        if o != Ordering::Equal {
            return o;
        }
    }
    a.len().cmp(&b.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        s.parse().unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn orden_de_semver() {
        // El ejemplo de SemVer §11, más las de Copyza.
        let orden = [
            "0.9.0-beta.1",
            "0.9.0-beta.2",
            "0.9.0-beta.10",
            "0.9.0-rc.1",
            "0.9.0",
            "0.9.1",
            "1.0.0-alpha",
            "1.0.0-alpha.1",
            "1.0.0-alpha.beta",
            "1.0.0-beta",
            "1.0.0-beta.2",
            "1.0.0-beta.11",
            "1.0.0-rc.1",
            "1.0.0",
            "1.10.0",
        ];
        for par in orden.windows(2) {
            assert!(v(par[0]) < v(par[1]), "{} < {}", par[0], par[1]);
        }
    }

    #[test]
    fn ida_y_vuelta() {
        for s in ["0.9.0-beta.1", "1.0.0", "12.3.45-rc.2"] {
            assert_eq!(v(s).to_string(), s);
        }
        assert_eq!(v("v1.2.3"), v("1.2.3"));
    }

    #[test]
    fn rechaza_lo_que_no_es_version() {
        for s in [
            "",
            "1",
            "1.2",
            "1.2.3.4",
            "01.2.3",
            "1.2.x",
            "1.2.3-",
            "1.2.3-a..b",
            "1.2.3-ñ",
        ] {
            assert!(s.parse::<Version>().is_err(), "{s}");
        }
    }

    #[test]
    fn version_de_msi_crece_con_cada_beta() {
        assert_eq!(v("0.9.0-beta.1").para_msi().as_deref(), Some("0.9.1"));
        assert_eq!(v("0.9.0-beta.12").para_msi().as_deref(), Some("0.9.12"));
        assert_eq!(v("0.9.0").para_msi().as_deref(), Some("0.9.999"));
        assert_eq!(v("1.0.0").para_msi().as_deref(), Some("1.0.999"));
        assert_eq!(v("1.0.1-rc.2").para_msi().as_deref(), Some("1.0.1002"));
        assert_eq!(v("1.0.0-beta").para_msi(), None);
        assert_eq!(v("1.0.70").para_msi(), None);
        // Cada versión de MSI respeta el orden de las de Copyza.
        let orden = [
            "0.9.0-beta.1",
            "0.9.0-beta.2",
            "0.9.0",
            "1.0.0-rc.1",
            "1.0.0",
            "1.0.1",
        ];
        let msi: Vec<Version> = orden
            .iter()
            .filter_map(|s| v(s).para_msi())
            .map(|s| v(&s))
            .collect();
        assert_eq!(msi.len(), orden.len());
        assert!(msi.windows(2).all(|p| p[0] < p[1]), "{msi:?}");
    }

    #[test]
    fn la_del_workspace_es_valida() {
        assert!(crate::VERSION.parse::<Version>().is_ok());
    }
}
