// SPDX-License-Identifier: GPL-3.0-or-later

//! Orden físico de lectura en HDD (`docs/diseno/fase2.md`, §3.7, paquete F).
//!
//! Si el origen es un HDD (o se pide con `--orden-fisico si`), el
//! planificador retiene una ventana de ficheros (hasta [`VENTANA_FICHEROS`]
//! o [`VENTANA_BYTES`]) y la suelta ordenada por la posición física del
//! primer extent de cada uno ([`copyza_io::SistemaFicheros::posicion_fisica`]):
//! el cabezal recorre el disco en un sentido en lugar de saltar.
//!
//! Cómo lo usa el planificador (`planificador.rs`):
//!
//! ```text
//! entrada del escáner ─▶ orden.entrar(ctx, e, clase_origen)
//!                        while let Some(e) = orden.siguiente(false) { planificar(e) }
//! sin nada a la vista ─▶ while let Some(e) = orden.siguiente(true) { planificar(e) }
//!                        (escáner en espera o cerrado: hay que soltar toda la ventana)
//! al crear un grupo   ─▶ orden.ordenado(volumen): `true` da 2 ejecutores en un HDD
//! ```
//!
//! Reglas:
//!
//! - Solo se retienen **ficheros**. Carpetas, enlaces y especiales pasan
//!   enseguida, aunque haya ficheros anteriores en la ventana: el
//!   planificador cuenta con el preorden del escáner (una carpeta llega antes
//!   que su contenido), y adelantar una carpeta a ficheros de carpetas
//!   anteriores lo respeta; retrasar un fichero, también.
//! - Ficheros sin posición (vacíos, en línea con los metadatos, aún sin
//!   sitio en el disco): se quedan detrás del fichero que tenían delante
//!   (orden estable con la clave del anterior).
//! - Si un volumen no da ninguna posición en sus primeros
//!   [`FALLOS_PARA_RENDIRSE`] ficheros con datos, se deja de preguntar: en
//!   Unix se ordena por número de inodo (aproximación barata, §3.7) y si no,
//!   se quedan en el orden del escáner. Nada de esto es un error.
//! - El planificador vacía la ventana cada vez que no tiene nada a la vista,
//!   así que la ventana crece sola cuando los ejecutores son el cuello de
//!   botella (el escáner se adelanta) y no retrasa nada cuando no lo son.
//!
//! Las entradas reinyectadas (renombrado con `ya_existe`) no pasan por aquí.

use std::collections::{HashMap, VecDeque};

use copyza_io::{ClaseDisco, IdVolumen, TipoEntrada};

use crate::OrdenFisico;
use crate::contexto::{Contexto, Entrada};

/// Ficheros que retiene la ventana como mucho.
pub(crate) const VENTANA_FICHEROS: usize = 4096;
/// Bytes que retiene la ventana como mucho.
pub(crate) const VENTANA_BYTES: u64 = 256 << 20;
/// Ficheros con datos seguidos sin posición tras los que se deja de
/// preguntar en un volumen que aún no ha dado ninguna.
pub(crate) const FALLOS_PARA_RENDIRSE: u32 = 64;

/// Cómo se ordena un volumen de origen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Modo {
    /// Aún sin ninguna posición: se sigue preguntando.
    Probando { fallos: u32 },
    /// Ha dado posiciones: orden físico.
    Fisico,
    /// No da posiciones: por número de inodo.
    Inodo,
    /// No da posiciones ni hay inodos: sin orden.
    Sin,
}

/// Un fichero retenido con su clave de orden.
struct Retenido {
    volumen: IdVolumen,
    /// `None`: sin posición (hereda la del anterior al ordenar).
    clave: Option<u128>,
    entrada: Entrada,
}

/// Ventana de orden del planificador.
pub(crate) struct Orden {
    pedido: OrdenFisico,
    /// Listas para planificar, en orden.
    listas: VecDeque<Entrada>,
    ventana: Vec<Retenido>,
    bytes: u64,
    volumenes: HashMap<IdVolumen, Modo>,
}

impl Orden {
    /// Al crear el planificador.
    pub(crate) fn nuevo(ctx: &Contexto) -> Self {
        Self::con_pedido(ctx.peticion.opciones.orden_fisico)
    }

    fn con_pedido(pedido: OrdenFisico) -> Self {
        Self {
            pedido,
            listas: VecDeque::new(),
            ventana: Vec::new(),
            bytes: 0,
            volumenes: HashMap::new(),
        }
    }

    /// `true` si se ordenan los ficheros de un origen de esta clase.
    fn activo(&self, clase_origen: ClaseDisco) -> bool {
        match self.pedido {
            OrdenFisico::Si => true,
            OrdenFisico::No => false,
            _ => clase_origen == ClaseDisco::Hdd,
        }
    }

    /// Una entrada del escáner. `clase_origen`: la más lenta de los discos
    /// de su volumen de origen (efectiva: la de las colas).
    pub(crate) fn entrar(&mut self, ctx: &Contexto, e: Entrada, clase_origen: ClaseDisco) {
        let activo = self.activo(clase_origen);
        self.entrar_con(e, activo, |e| ctx.sistema.posicion_fisica(&e.origen));
    }

    /// [`Self::entrar`] con la consulta de la posición aparte (tests).
    fn entrar_con(
        &mut self,
        e: Entrada,
        activo: bool,
        posicion: impl FnOnce(&Entrada) -> Option<u64>,
    ) {
        if !activo || e.estado.tipo != TipoEntrada::Fichero {
            self.listas.push_back(e);
            return;
        }
        let volumen = e.estado.volumen;
        let modo = self
            .volumenes
            .entry(volumen)
            .or_insert(Modo::Probando { fallos: 0 });
        let clave = match *modo {
            // Sin preguntar, pero por la ventana: así no adelanta a los
            // ficheros de este volumen que ya estaban retenidos.
            Modo::Sin => None,
            Modo::Inodo => Some(e.estado.id_fichero),
            // Un fichero vacío no tiene datos: ni se pregunta ni cuenta.
            _ if e.estado.tamano == 0 => None,
            Modo::Fisico => posicion(&e).map(u128::from),
            Modo::Probando { fallos } => match posicion(&e) {
                Some(p) => {
                    *modo = Modo::Fisico;
                    Some(u128::from(p))
                }
                None if fallos + 1 >= FALLOS_PARA_RENDIRSE => {
                    *modo = if cfg!(unix) && e.estado.id_fichero != 0 {
                        Modo::Inodo
                    } else {
                        Modo::Sin
                    };
                    None
                }
                None => {
                    *modo = Modo::Probando { fallos: fallos + 1 };
                    None
                }
            },
        };
        self.bytes = self.bytes.saturating_add(e.estado.tamano);
        self.ventana.push(Retenido {
            volumen,
            clave,
            entrada: e,
        });
        if self.ventana.len() >= VENTANA_FICHEROS || self.bytes >= VENTANA_BYTES {
            self.volcar();
        }
    }

    /// Ordena la ventana y la pasa a la cola de listas.
    fn volcar(&mut self) {
        let mut ventana = std::mem::take(&mut self.ventana);
        self.bytes = 0;
        // Sin posición: la clave del anterior del mismo volumen (o 0).
        // Ordenar de forma estable por (volumen, clave) los deja justo
        // detrás de él.
        let mut ultima: HashMap<IdVolumen, u128> = HashMap::new();
        for r in &mut ventana {
            match r.clave {
                Some(c) => {
                    ultima.insert(r.volumen, c);
                }
                None => r.clave = Some(ultima.get(&r.volumen).copied().unwrap_or(0)),
            }
        }
        ventana.sort_by_key(|r| (r.volumen, r.clave));
        self.listas.extend(ventana.into_iter().map(|r| r.entrada));
    }

    /// Siguiente entrada lista para planificar. Con `vaciar`, todo lo que
    /// quede en la ventana.
    pub(crate) fn siguiente(&mut self, vaciar: bool) -> Option<Entrada> {
        if vaciar && self.listas.is_empty() && !self.ventana.is_empty() {
            self.volcar();
        }
        self.listas.pop_front()
    }

    /// `true` si las entradas de este volumen de origen salen en orden
    /// físico (un HDD admite entonces 2 ejecutores, §3.5).
    pub(crate) fn ordenado(&self, volumen: IdVolumen) -> bool {
        self.volumenes.get(&volumen) == Some(&Modo::Fisico)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use copyza_io::EstadoEntrada;

    use super::*;

    fn entrada(nombre: &str, tipo: TipoEntrada, tamano: u64, volumen: u64, ino: u128) -> Entrada {
        Entrada {
            indice: 0,
            relativa: PathBuf::from(nombre),
            origen: PathBuf::from("/o").join(nombre),
            estado: EstadoEntrada {
                tipo,
                tamano,
                modificado: None,
                volumen: IdVolumen(volumen),
                id_fichero: ino,
                disperso_probable: false,
                solo_lectura: false,
            },
            profundidad: 1,
            replanificada: 0,
            sabido_distinto: false,
            id: crate::IdFichero(0),
        }
    }

    fn fichero(nombre: &str) -> Entrada {
        entrada(nombre, TipoEntrada::Fichero, 100, 1, 0)
    }

    /// Posiciones simuladas: el número tras «@» en el nombre («a@30»).
    fn pos(e: &Entrada) -> Option<u64> {
        e.relativa.to_str()?.split_once('@')?.1.parse().ok()
    }

    fn todo(o: &mut Orden) -> Vec<String> {
        std::iter::from_fn(|| o.siguiente(true))
            .map(|e| e.relativa.to_string_lossy().into_owned())
            .collect()
    }

    fn listas(o: &mut Orden) -> Vec<String> {
        std::iter::from_fn(|| o.siguiente(false))
            .map(|e| e.relativa.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn inactivo_deja_pasar_en_el_mismo_orden() {
        let mut o = Orden::con_pedido(OrdenFisico::Auto);
        for n in ["c@3", "a@1", "b@2"] {
            o.entrar_con(fichero(n), o.activo(ClaseDisco::Nvme), |_| {
                panic!("sin orden no se pregunta la posición")
            });
            assert_eq!(listas(&mut o), [n]);
        }
        assert!(!o.ordenado(IdVolumen(1)));
        // `No` manda aunque sea un HDD; `Si` aunque no lo sea.
        assert!(!Orden::con_pedido(OrdenFisico::No).activo(ClaseDisco::Hdd));
        assert!(Orden::con_pedido(OrdenFisico::Si).activo(ClaseDisco::Nvme));
        assert!(Orden::con_pedido(OrdenFisico::Auto).activo(ClaseDisco::Hdd));
        assert!(!Orden::con_pedido(OrdenFisico::Auto).activo(ClaseDisco::Usb));
    }

    #[test]
    fn ordena_la_ventana_por_posicion_al_vaciar() {
        let mut o = Orden::con_pedido(OrdenFisico::Auto);
        for n in ["c@30", "a@10", "d@40", "b@20"] {
            o.entrar_con(fichero(n), true, pos);
        }
        // Retenidos hasta que se vacía.
        assert!(listas(&mut o).is_empty());
        assert_eq!(todo(&mut o), ["a@10", "b@20", "c@30", "d@40"]);
        assert!(o.ordenado(IdVolumen(1)));
    }

    #[test]
    fn las_carpetas_pasan_enseguida_y_preceden_a_su_contenido() {
        let mut o = Orden::con_pedido(OrdenFisico::Si);
        o.entrar_con(fichero("x@50"), true, pos);
        o.entrar_con(entrada("d", TipoEntrada::Carpeta, 0, 1, 0), true, pos);
        o.entrar_con(fichero("d/y@10"), true, pos);
        o.entrar_con(entrada("d/e", TipoEntrada::Enlace, 0, 1, 0), true, pos);
        // La carpeta y el enlace salen ya; los ficheros esperan.
        assert_eq!(listas(&mut o), ["d", "d/e"]);
        assert_eq!(todo(&mut o), ["d/y@10", "x@50"]);
    }

    #[test]
    fn sin_posicion_se_quedan_detras_del_anterior() {
        let mut o = Orden::con_pedido(OrdenFisico::Si);
        for n in ["s1", "c@30", "s2", "s3", "a@10", "s4"] {
            o.entrar_con(fichero(n), true, pos);
        }
        // Un vacío no pregunta.
        o.entrar_con(entrada("v", TipoEntrada::Fichero, 0, 1, 0), true, |_| {
            panic!("un vacío no tiene posición")
        });
        assert_eq!(todo(&mut o), ["s1", "a@10", "s4", "v", "c@30", "s2", "s3"]);
    }

    #[test]
    fn la_ventana_se_suelta_sola_al_llenarse() {
        let mut o = Orden::con_pedido(OrdenFisico::Si);
        for i in (0..VENTANA_FICHEROS as u64).rev() {
            o.entrar_con(fichero(&format!("f@{i}")), true, pos);
        }
        let salida = listas(&mut o);
        assert_eq!(salida.len(), VENTANA_FICHEROS);
        assert_eq!(salida[0], "f@0");
        assert_eq!(
            salida[VENTANA_FICHEROS - 1],
            format!("f@{}", VENTANA_FICHEROS - 1)
        );
        // Por bytes: dos ficheros de 128 MiB llenan la ventana.
        let grande = |n: &str| entrada(n, TipoEntrada::Fichero, VENTANA_BYTES / 2, 1, 0);
        o.entrar_con(grande("g@9"), true, pos);
        assert!(listas(&mut o).is_empty());
        o.entrar_con(grande("g@1"), true, pos);
        assert_eq!(listas(&mut o), ["g@1", "g@9"]);
    }

    #[test]
    fn sin_posiciones_se_rinde_y_ordena_por_inodo() {
        let mut o = Orden::con_pedido(OrdenFisico::Si);
        let mut preguntas = 0;
        for i in 0..u128::from(FALLOS_PARA_RENDIRSE) + 10 {
            let ino = 1000 - i;
            o.entrar_con(
                entrada(&format!("f{i}"), TipoEntrada::Fichero, 10, 7, ino),
                true,
                |_| {
                    preguntas += 1;
                    None
                },
            );
        }
        assert_eq!(preguntas, FALLOS_PARA_RENDIRSE);
        assert!(!o.ordenado(IdVolumen(7)), "por inodo no cuenta como físico");
        let salida = todo(&mut o);
        let n = FALLOS_PARA_RENDIRSE as usize;
        if cfg!(unix) {
            // Los de después de rendirse, por inodo (decreciente al entrar);
            // los de antes, sin clave, delante y en su orden.
            let mut esperado: Vec<String> = (0..n).map(|i| format!("f{i}")).collect();
            esperado.extend((n..n + 10).rev().map(|i| format!("f{i}")));
            assert_eq!(salida, esperado);
        } else {
            let esperado: Vec<String> = (0..n + 10).map(|i| format!("f{i}")).collect();
            assert_eq!(salida, esperado);
        }
    }

    #[test]
    fn cada_volumen_por_su_cuenta() {
        let mut o = Orden::con_pedido(OrdenFisico::Si);
        o.entrar_con(entrada("b@5", TipoEntrada::Fichero, 1, 2, 0), true, pos);
        o.entrar_con(entrada("a@9", TipoEntrada::Fichero, 1, 1, 0), true, pos);
        o.entrar_con(entrada("c@1", TipoEntrada::Fichero, 1, 2, 0), true, pos);
        o.entrar_con(entrada("s", TipoEntrada::Fichero, 1, 3, 0), true, pos);
        assert_eq!(todo(&mut o), ["a@9", "c@1", "b@5", "s"]);
        assert!(o.ordenado(IdVolumen(1)) && o.ordenado(IdVolumen(2)));
        assert!(!o.ordenado(IdVolumen(3)));
    }

    #[test]
    fn vaciar_suelta_primero_lo_que_ya_estaba_listo() {
        let mut o = Orden::con_pedido(OrdenFisico::Si);
        o.entrar_con(fichero("b@2"), true, pos);
        o.entrar_con(entrada("d", TipoEntrada::Carpeta, 0, 1, 0), true, pos);
        assert_eq!(
            o.siguiente(true).map(|e| e.relativa),
            Some(PathBuf::from("d"))
        );
        assert_eq!(todo(&mut o), ["b@2"]);
        assert!(o.siguiente(true).is_none());
    }
}
