// SPDX-License-Identifier: GPL-3.0-or-later

//! Lo que se anuncia al lector de pantalla sin que el usuario mueva el foco
//! (región viva, fase3 §7.K).
//!
//! Solo tres cosas, y **nunca el progreso** (a 10 Hz no dejaría oír nada
//! más):
//!
//! - el **fin** de cada tarea, con su resultado;
//! - los **errores nuevos**, agrupados: el primero se dice enseguida y los
//!   que llegan después se juntan y se dicen como mucho una vez cada
//!   [`AGRUPAR_MS`];
//! - los **conflictos pendientes**, igual de agrupados, y siempre que la
//!   tarea se queda esperando decisiones.
//!
//! [`Anunciador`] es puro: recibe cada instantánea con la hora y devuelve la
//! frase que hay que poner en la región viva, si hay alguna.

use std::collections::HashMap;

use copyza_core::{EstadoTarea, IdTarea, Operacion, Resultado};

use crate::estado::{Instantanea, InstantaneaTarea};
use crate::formato::{self, Idioma};
use crate::textos;

/// Como mucho un anuncio de errores (y otro de conflictos) cada 10 s.
pub const AGRUPAR_MS: u64 = 10_000;

#[derive(Debug, Default)]
struct Vista {
    terminada: bool,
    errores: u64,
    conflictos: u64,
    esperando: bool,
}

/// Decide qué se anuncia con cada instantánea.
#[derive(Debug)]
pub struct Anunciador {
    idioma: Idioma,
    tareas: HashMap<IdTarea, Vista>,
    ultimo_errores: Option<u64>,
    ultimo_conflictos: Option<u64>,
}

impl Anunciador {
    /// Sin nada anunciado todavía.
    pub fn nuevo(idioma: Idioma) -> Self {
        Self {
            idioma,
            tareas: HashMap::new(),
            ultimo_errores: None,
            ultimo_conflictos: None,
        }
    }

    /// La frase que hay que anunciar tras esta instantánea (`ahora_ms`, un
    /// reloj monótono cualquiera), o `None` si no hay nada nuevo que decir.
    pub fn observar(&mut self, inst: &Instantanea, ahora_ms: u64) -> Option<String> {
        self.tareas
            .retain(|id, _| inst.tareas.iter().any(|t| t.id == *id));
        let errores_libre = self
            .ultimo_errores
            .is_none_or(|u| ahora_ms.saturating_sub(u) >= AGRUPAR_MS);
        let conflictos_libre = self
            .ultimo_conflictos
            .is_none_or(|u| ahora_ms.saturating_sub(u) >= AGRUPAR_MS);
        let idioma = self.idioma;
        let mut frases = Vec::new();
        let (mut dijo_errores, mut dijo_conflictos) = (false, false);
        for t in &inst.tareas {
            // Una vista previa no copia nada: su resultado ya lo enseña el
            // panel que tiene el foco.
            if t.vista_previa.is_some() {
                continue;
            }
            let v = self.tareas.entry(t.id).or_default();
            if v.terminada {
                continue;
            }
            if let Some(informe) = &t.informe {
                v.terminada = true;
                v.errores = t.errores_total;
                v.conflictos = t.conflictos_pendientes;
                frases.push(fin(t, informe.resultado, t.errores_total, idioma));
                continue;
            }
            let esperando = t.estado == EstadoTarea::EsperandoDecisiones;
            if t.errores_total > v.errores && errores_libre {
                frases.push(errores_nuevos(t, t.errores_total - v.errores, idioma));
                v.errores = t.errores_total;
                dijo_errores = true;
            }
            let espera_nueva = esperando && !v.esperando;
            let mas = t.conflictos_pendientes > v.conflictos && conflictos_libre;
            if mas || (espera_nueva && t.conflictos_pendientes > 0) {
                frases.push(conflictos(t, t.conflictos_pendientes, esperando, idioma));
                dijo_conflictos = true;
            }
            // Si se van decidiendo, la cuenta baja sin anunciarse; si luego
            // sube, se anuncia desde ahí.
            if dijo_conflictos || t.conflictos_pendientes < v.conflictos {
                v.conflictos = t.conflictos_pendientes;
            }
            v.esperando = esperando;
        }
        if dijo_errores {
            self.ultimo_errores = Some(ahora_ms);
        }
        if dijo_conflictos {
            self.ultimo_conflictos = Some(ahora_ms);
        }
        (!frases.is_empty()).then(|| frases.join(" "))
    }
}

/// «Copia a «USB»», como el título de la tarjeta.
fn titulo(t: &InstantaneaTarea, idioma: Idioma) -> String {
    let nombre = t.destino.as_ref().map(|d| {
        d.ruta()
            .file_name()
            .map_or_else(|| d.to_string(), |n| n.to_string_lossy().into_owned())
    });
    match (t.operacion, nombre, idioma) {
        (_, None, Idioma::Es) => "La copia".to_owned(),
        (_, None, Idioma::En) => "The copy".to_owned(),
        (Some(Operacion::Mover), Some(n), Idioma::Es) => format!("Movimiento a «{n}»"),
        (Some(Operacion::Mover), Some(n), Idioma::En) => format!("Move to “{n}”"),
        (Some(Operacion::Verificar), Some(n), Idioma::Es) => format!("Verificación de «{n}»"),
        (Some(Operacion::Verificar), Some(n), Idioma::En) => format!("Verification of “{n}”"),
        (_, Some(n), Idioma::Es) => format!("Copia a «{n}»"),
        (_, Some(n), Idioma::En) => format!("Copy to “{n}”"),
    }
}

fn minuscula_inicial(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|p| p.to_lowercase().chain(c).collect())
        .unwrap_or_default()
}

fn fin(t: &InstantaneaTarea, r: Resultado, errores: u64, idioma: Idioma) -> String {
    let titulo = titulo(t, idioma);
    let res = minuscula_inicial(textos::resultado(r, idioma));
    if r == Resultado::CompletadaConErrores && errores > 0 {
        let n = formato::entero(errores, idioma);
        return match (idioma, errores) {
            (Idioma::Es, 1) => format!("{titulo}: {res} (1 error)."),
            (Idioma::Es, _) => format!("{titulo}: {res} ({n} errores)."),
            (Idioma::En, 1) => format!("{titulo}: {res} (1 error)."),
            (Idioma::En, _) => format!("{titulo}: {res} ({n} errors)."),
        };
    }
    format!("{titulo}: {res}.")
}

fn errores_nuevos(t: &InstantaneaTarea, nuevos: u64, idioma: Idioma) -> String {
    let titulo = titulo(t, idioma);
    let n = formato::entero(nuevos, idioma);
    match (idioma, nuevos) {
        (Idioma::Es, 1) => format!("{titulo}: 1 error nuevo."),
        (Idioma::Es, _) => format!("{titulo}: {n} errores nuevos."),
        (Idioma::En, 1) => format!("{titulo}: 1 new error."),
        (Idioma::En, _) => format!("{titulo}: {n} new errors."),
    }
}

fn conflictos(t: &InstantaneaTarea, pendientes: u64, esperando: bool, idioma: Idioma) -> String {
    let titulo = titulo(t, idioma);
    let n = formato::entero(pendientes, idioma);
    let frase = match (idioma, pendientes) {
        (Idioma::Es, 1) => "1 conflicto espera tu decisión".to_owned(),
        (Idioma::Es, _) => format!("{n} conflictos esperan tu decisión"),
        (Idioma::En, 1) => "1 conflict awaits your decision".to_owned(),
        (Idioma::En, _) => format!("{n} conflicts await your decision"),
    };
    match (esperando, idioma) {
        (true, Idioma::Es) => format!("{titulo}: lo demás está hecho; {frase}."),
        (true, Idioma::En) => format!("{titulo}: everything else is done; {frase}."),
        (false, _) => format!("{titulo}: {frase}."),
    }
}
