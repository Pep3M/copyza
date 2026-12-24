// SPDX-License-Identifier: GPL-3.0-or-later

//! La cola de una copia en la ventana (fase3-rediseno §3, paquete R4), sin
//! Slint.
//!
//! [`ModeloCola`] guarda la última instantánea `cola` del motor de la copia
//! elegida y, a partir de ella, las filas que enseña el panel:
//!
//! - fuera de la lista, el fichero grande en curso ([`ModeloCola::activos`])
//!   y la fila del grupo de pequeños ([`ModeloCola::cabecera`]);
//! - en la lista ([`ModeloCola::filas`]), los ficheros del grupo si está
//!   desplegado, los grandes pendientes en orden y los quitados de la copia.
//!
//! **Cambios optimistas.** Cada orden (los botones, arrastrar y soltar, Supr)
//! se aplica en el acto sobre la copia local de la cola y se devuelve como
//! [`OrdenMando`] para mandarla al motor ([`enviar`]). Durante
//! [`PLAZO_OPTIMISTA_MS`] cada instantánea nueva se toma con las órdenes
//! recientes aplicadas encima: así una instantánea que salió del motor antes
//! de la orden no deshace el cambio a la vista, y una que ya la trae no
//! cambia nada (todas las órdenes se pueden repetir sin efecto). Pasado el
//! plazo manda solo la instantánea, que corrige lo que la vista supuso mal.
//!
//! **Selección.** Va por [`IdFichero`]: sobrevive a las instantáneas y a los
//! cambios de orden. Se olvida de los ficheros que ya no están pendientes.
//!
//! Los índices que reciben los métodos son los de [`ModeloCola::filas`] tal
//! como se leyeron por última vez: la ventana vive en un solo hilo y vuelve a
//! leer las filas tras cada cambio.

use std::collections::BTreeSet;
use std::sync::Arc;

use copyza_core::{ErrorMotor, EstadoCola, FicheroCola, IdFichero, Mando, RutaEvento};

use crate::formato::{self, Idioma};
use crate::textos;

/// Cuánto tiempo se aplican las órdenes recientes encima de cada instantánea
/// nueva. Una instantánea tarda como mucho 250 ms en salir del motor y otro
/// tic del puente en llegar: pasado este plazo, las que lleguen ya traen la
/// orden.
pub const PLAZO_OPTIMISTA_MS: u64 = 1500;

/// Una orden de cola para el `Mando` de la copia.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrdenMando {
    /// `Mando::mover`.
    Mover {
        /// Los ficheros, en el orden en que quedan.
        ids: Vec<IdFichero>,
        /// Delante de cuál; `None`, al final.
        antes_de: Option<IdFichero>,
    },
    /// `Mando::al_grupo`.
    AlGrupo(Vec<IdFichero>),
    /// `Mando::fuera_del_grupo`.
    FueraDelGrupo(Vec<IdFichero>),
    /// `Mando::quitar`.
    Quitar(Vec<IdFichero>),
    /// `Mando::devolver` (el «Deshacer» de quitar).
    Devolver(Vec<IdFichero>),
    /// `Mando::orden_automatico`.
    OrdenAutomatico,
}

/// Quien recibe las órdenes de cola: el `Mando` de la tarea o, en los tests,
/// uno falso que las apunta.
pub trait MandoCola {
    /// Como `Mando::mover`.
    fn mover(&self, ids: &[IdFichero], antes_de: Option<IdFichero>) -> Result<(), ErrorMotor>;
    /// Como `Mando::al_grupo`.
    fn al_grupo(&self, ids: &[IdFichero]) -> Result<(), ErrorMotor>;
    /// Como `Mando::fuera_del_grupo`.
    fn fuera_del_grupo(&self, ids: &[IdFichero]) -> Result<(), ErrorMotor>;
    /// Como `Mando::quitar`.
    fn quitar(&self, ids: &[IdFichero]) -> Result<(), ErrorMotor>;
    /// Como `Mando::devolver`.
    fn devolver(&self, ids: &[IdFichero]) -> Result<(), ErrorMotor>;
    /// Como `Mando::orden_automatico`.
    fn orden_automatico(&self) -> Result<(), ErrorMotor>;
}

impl MandoCola for Mando {
    fn mover(&self, ids: &[IdFichero], antes_de: Option<IdFichero>) -> Result<(), ErrorMotor> {
        Mando::mover(self, ids, antes_de)
    }
    fn al_grupo(&self, ids: &[IdFichero]) -> Result<(), ErrorMotor> {
        Mando::al_grupo(self, ids)
    }
    fn fuera_del_grupo(&self, ids: &[IdFichero]) -> Result<(), ErrorMotor> {
        Mando::fuera_del_grupo(self, ids)
    }
    fn quitar(&self, ids: &[IdFichero]) -> Result<(), ErrorMotor> {
        Mando::quitar(self, ids)
    }
    fn devolver(&self, ids: &[IdFichero]) -> Result<(), ErrorMotor> {
        Mando::devolver(self, ids)
    }
    fn orden_automatico(&self) -> Result<(), ErrorMotor> {
        Mando::orden_automatico(self)
    }
}

/// Manda la orden al mando.
pub fn enviar(m: &dyn MandoCola, o: &OrdenMando) -> Result<(), ErrorMotor> {
    match o {
        OrdenMando::Mover { ids, antes_de } => m.mover(ids, *antes_de),
        OrdenMando::AlGrupo(ids) => m.al_grupo(ids),
        OrdenMando::FueraDelGrupo(ids) => m.fuera_del_grupo(ids),
        OrdenMando::Quitar(ids) => m.quitar(ids),
        OrdenMando::Devolver(ids) => m.devolver(ids),
        OrdenMando::OrdenAutomatico => m.orden_automatico(),
    }
}

/// Qué es una fila de la lista.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TipoFila {
    /// Un fichero grande pendiente: se marca y se arrastra.
    Grande,
    /// Un fichero del grupo de pequeños (desplegado): se marca y se arrastra.
    Hijo,
    /// Una línea de texto: «… y 4 500 más», «Nada más en el grupo».
    Nota,
    /// La cabecera de los quitados, que se despliega.
    Apartados,
    /// Un fichero quitado: se devuelve.
    Apartado,
}

impl TipoFila {
    /// Código para la interfaz: 0 grande, 1 hijo del grupo, 2 nota, 3
    /// cabecera de los quitados, 4 quitado.
    pub fn codigo(self) -> i32 {
        match self {
            Self::Grande => 0,
            Self::Hijo => 1,
            Self::Nota => 2,
            Self::Apartados => 3,
            Self::Apartado => 4,
        }
    }
}

/// Una fila de la lista, con sus textos.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fila {
    /// Qué es.
    pub tipo: TipoFila,
    /// El fichero (no en las notas ni en la cabecera de los quitados).
    pub id: Option<IdFichero>,
    /// Nombre del fichero o texto de la nota.
    pub nombre: String,
    /// «120 MB» (vacío en las notas).
    pub peso: String,
    /// «Siguiente», «En cola · 3.º», «En el grupo», «Quitado».
    pub estado: String,
    /// Marcada (solo grandes e hijos del grupo).
    pub marcada: bool,
    /// Va dentro del grupo de pequeños (hijos y su nota).
    pub en_grupo: bool,
    /// Desplegada (solo la cabecera de los quitados).
    pub abierta: bool,
    /// Lo que dice el lector de pantalla.
    pub accesible: String,
}

/// Un fichero grande que se está copiando.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Activo {
    /// Nombre del fichero.
    pub nombre: String,
    /// «1,2 GB / 4,0 GB».
    pub avance: String,
    /// Fracción hecha, en milésimas.
    pub permil: u32,
    /// «30 %».
    pub porcentaje: String,
    /// Lo que dice el lector de pantalla.
    pub accesible: String,
}

/// Lo que no va en la lista: la fila del grupo y la barra de acciones.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Cabecera {
    /// Hay instantánea de la cola.
    pub hay_datos: bool,
    /// Ficheros del grupo que esperan.
    pub grupo_pendientes: u64,
    /// «869 ficheros de menos de 1 MB · se copian a la vez que los grandes».
    pub grupo_sub: String,
    /// Bytes del grupo que esperan: «12 MB».
    pub grupo_peso: String,
    /// Fracción hecha del grupo, en milésimas.
    pub grupo_permil: u32,
    /// «35 %».
    pub grupo_porcentaje: String,
    /// Nombre accesible de la fila del grupo.
    pub grupo_accesible: String,
    /// Todos los del grupo a la vista están marcados (y hay alguno).
    pub grupo_marcado: bool,
    /// El grupo está desplegado.
    pub grupo_abierto: bool,
    /// Marcados.
    pub marcados: usize,
    /// «3 marcados».
    pub marcados_texto: String,
    /// Hay marcados en la cola de grandes («Meter en pequeños»).
    pub marcados_fuera: bool,
    /// Hay marcados en el grupo («Sacar de pequeños»).
    pub marcados_dentro: bool,
    /// Todo lo que se puede marcar está marcado (y hay algo).
    pub todos: bool,
    /// El orden lo cambió el usuario («Volver al orden automático»).
    pub manual: bool,
    /// «de más pesado a más ligero; …» u «orden tuyo, cambiado a mano».
    pub orden_texto: String,
    /// «3 quitados de la copia»; vacío si no hay nada que deshacer.
    pub deshacer_texto: String,
}

/// Dónde se suelta lo que se arrastra.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Destino {
    /// Delante de la fila `i` de la lista (con `i` igual al número de filas,
    /// al final). Sobre el grupo desplegado, dentro del grupo.
    Antes(usize),
    /// En el grupo de pequeños (su fila).
    Grupo,
    /// Al final de la cola (la zona «Suelta aquí…»).
    Final,
}

/// La cola de una copia tal como la enseña el panel.
#[derive(Debug)]
pub struct ModeloCola {
    idioma: Idioma,
    /// Última instantánea del motor (para no rehacer nada si no cambia).
    base: Option<Arc<EstadoCola>>,
    /// La instantánea con las órdenes recientes aplicadas.
    vista: EstadoCola,
    /// Órdenes recientes y cuándo se dieron (ms).
    recientes: Vec<(u64, OrdenMando)>,
    seleccion: BTreeSet<IdFichero>,
    grupo_abierto: bool,
    apartados_abiertos: bool,
    /// Lo último que se quitó, para «Deshacer».
    deshacer: Option<Vec<IdFichero>>,
    filas: Vec<Fila>,
}

impl ModeloCola {
    /// Sin instantánea todavía. El grupo sale desplegado, como en el boceto.
    pub fn nuevo(idioma: Idioma) -> Self {
        Self {
            idioma,
            base: None,
            vista: EstadoCola::default(),
            recientes: Vec::new(),
            seleccion: BTreeSet::new(),
            grupo_abierto: true,
            apartados_abiertos: false,
            deshacer: None,
            filas: Vec::new(),
        }
    }

    /// Toma una instantánea del motor en el instante `ahora_ms`. Devuelve
    /// `false` si es la misma que la anterior (no hay nada que repintar).
    pub fn aplicar(&mut self, cola: Arc<EstadoCola>, ahora_ms: u64) -> bool {
        if self
            .base
            .as_ref()
            .is_some_and(|b| Arc::ptr_eq(b, &cola) || **b == *cola)
        {
            return false;
        }
        self.recientes
            .retain(|(t, _)| ahora_ms.saturating_sub(*t) <= PLAZO_OPTIMISTA_MS);
        let mut v = (*cola).clone();
        for (_, o) in &self.recientes {
            // «Volver al orden automático» ya aplicado: no se reordena otra
            // vez (con `OrdenCola::Origen` el orden no es el de la vista).
            if *o == OrdenMando::OrdenAutomatico && !v.orden_manual {
                continue;
            }
            aplicar_orden(&mut v, o);
        }
        self.vista = v;
        self.base = Some(cola);
        self.podar();
        self.rehacer();
        true
    }

    /// `true` en cuanto hay una instantánea.
    pub fn hay_datos(&self) -> bool {
        self.base.is_some()
    }

    /// La cola tal como se ve ahora (con los cambios optimistas).
    pub fn vista(&self) -> &EstadoCola {
        &self.vista
    }

    /// Las filas de la lista.
    pub fn filas(&self) -> &[Fila] {
        &self.filas
    }

    /// Los ficheros grandes que se están copiando, del mayor al menor.
    pub fn activos(&self) -> Vec<Activo> {
        let i = self.idioma;
        let mut v: Vec<_> = self.vista.activos.iter().filter(|a| !a.en_grupo).collect();
        v.sort_by_key(|a| std::cmp::Reverse(a.tamano));
        v.into_iter()
            .map(|a| {
                let hechos = a.hechos.min(a.tamano);
                let nombre = nombre(&a.ruta);
                let avance = textos::bytes_fichero(hechos, a.tamano, i);
                let porcentaje = formato::porcentaje(hechos, a.tamano, i);
                Activo {
                    accesible: textos::cola_activo(&nombre, &avance, i),
                    nombre,
                    avance,
                    permil: formato::permil(hechos, a.tamano),
                    porcentaje,
                }
            })
            .collect()
    }

    /// La fila del grupo y la barra de acciones.
    pub fn cabecera(&self) -> Cabecera {
        let i = self.idioma;
        let c = &self.vista;
        let metidos = c
            .pequenos
            .iter()
            .filter(|f| c.umbral_pequeno > 0 && f.tamano >= c.umbral_pequeno)
            .count();
        let total = c.pequenos_hechos + c.pequenos_en_curso + c.pequenos_total;
        let grupo_sub = textos::cola_grupo(c.pequenos_total, c.umbral_pequeno, metidos, i);
        let grupo_peso = formato::bytes(c.pequenos_bytes, i);
        let grupo_porcentaje = formato::porcentaje(c.pequenos_hechos, total, i);
        let fuera = c
            .grandes
            .iter()
            .filter(|f| self.seleccion.contains(&f.id))
            .count();
        let dentro = c
            .pequenos
            .iter()
            .filter(|f| self.seleccion.contains(&f.id))
            .count();
        let marcables = c.grandes.len() + c.pequenos.len();
        let marcados = self.seleccion.len();
        Cabecera {
            hay_datos: self.hay_datos(),
            grupo_pendientes: c.pequenos_total,
            grupo_accesible: textos::cola_grupo_accesible(
                &grupo_sub,
                &grupo_peso,
                &grupo_porcentaje,
                i,
            ),
            grupo_sub,
            grupo_peso,
            grupo_permil: formato::permil(c.pequenos_hechos, total),
            grupo_porcentaje,
            grupo_marcado: !c.pequenos.is_empty() && dentro == c.pequenos.len(),
            grupo_abierto: self.grupo_abierto,
            marcados,
            marcados_texto: if marcados > 0 {
                textos::cola_marcados(marcados, i)
            } else {
                String::new()
            },
            marcados_fuera: fuera > 0,
            marcados_dentro: dentro > 0,
            todos: marcados > 0 && marcados == marcables,
            manual: c.orden_manual,
            orden_texto: textos::cola_orden(c.orden_manual, c.umbral_pequeno, i),
            deshacer_texto: self
                .deshacer
                .as_ref()
                .map(|ids| textos::cola_quitados(ids.len(), i))
                .unwrap_or_default(),
        }
    }

    // --- Selección y lo desplegado (no van al motor) ---

    /// Marca o desmarca la fila `i` (un grande o un hijo del grupo).
    pub fn marcar(&mut self, i: usize, si: bool) {
        let Some(f) = self.filas.get(i) else { return };
        let (Some(id), TipoFila::Grande | TipoFila::Hijo) = (f.id, f.tipo) else {
            return;
        };
        if si {
            self.seleccion.insert(id);
        } else {
            self.seleccion.remove(&id);
        }
        self.rehacer();
    }

    /// Marca (o desmarca) todo: los grandes y el grupo a la vista.
    pub fn marcar_todo(&mut self, si: bool) {
        self.seleccion.clear();
        if si {
            let c = &self.vista;
            self.seleccion
                .extend(c.grandes.iter().chain(&c.pequenos).map(|f| f.id));
        }
        self.rehacer();
    }

    /// Marca (o desmarca) el grupo entero a la vista y lo despliega para que
    /// se vea qué se marcó.
    pub fn marcar_grupo(&mut self, si: bool) {
        for f in &self.vista.pequenos {
            if si {
                self.seleccion.insert(f.id);
            } else {
                self.seleccion.remove(&f.id);
            }
        }
        if si {
            self.grupo_abierto = true;
        }
        self.rehacer();
    }

    /// Desmarca todo.
    pub fn desmarcar(&mut self) {
        self.marcar_todo(false);
    }

    /// Despliega o pliega el grupo de pequeños.
    pub fn plegar_grupo(&mut self, abierto: bool) {
        if self.grupo_abierto != abierto {
            self.grupo_abierto = abierto;
            self.rehacer();
        }
    }

    /// Despliega o pliega los quitados.
    pub fn plegar_apartados(&mut self, abierto: bool) {
        if self.apartados_abiertos != abierto {
            self.apartados_abiertos = abierto;
            self.rehacer();
        }
    }

    // --- Órdenes (se aplican en el acto y se devuelven para el motor) ---

    /// «Al principio»: los marcados, delante de todo.
    pub fn al_principio(&mut self, ahora_ms: u64) -> Option<OrdenMando> {
        let ids = self.marcados_en_orden();
        if ids.is_empty() {
            return None;
        }
        let antes_de = self
            .vista
            .grandes
            .iter()
            .map(|f| f.id)
            .find(|id| !ids.contains(id));
        self.hacer(OrdenMando::Mover { ids, antes_de }, ahora_ms)
    }

    /// «Al final»: los marcados, al final de la cola de grandes.
    pub fn al_final(&mut self, ahora_ms: u64) -> Option<OrdenMando> {
        let ids = self.marcados_en_orden();
        if ids.is_empty() {
            return None;
        }
        self.hacer(
            OrdenMando::Mover {
                ids,
                antes_de: None,
            },
            ahora_ms,
        )
    }

    /// «Meter en pequeños»: los grandes marcados, al grupo.
    pub fn meter_en_grupo(&mut self, ahora_ms: u64) -> Option<OrdenMando> {
        let ids: Vec<_> = self
            .vista
            .grandes
            .iter()
            .map(|f| f.id)
            .filter(|id| self.seleccion.contains(id))
            .collect();
        if ids.is_empty() {
            return None;
        }
        self.hacer(OrdenMando::AlGrupo(ids), ahora_ms)
    }

    /// «Sacar de pequeños»: los marcados del grupo, al final de los grandes.
    pub fn sacar_del_grupo(&mut self, ahora_ms: u64) -> Option<OrdenMando> {
        let ids: Vec<_> = self
            .vista
            .pequenos
            .iter()
            .map(|f| f.id)
            .filter(|id| self.seleccion.contains(id))
            .collect();
        if ids.is_empty() {
            return None;
        }
        self.hacer(OrdenMando::FueraDelGrupo(ids), ahora_ms)
    }

    /// «Quitar de la copia»: los marcados, sin preguntar (queda «Deshacer»).
    pub fn quitar_marcados(&mut self, ahora_ms: u64) -> Option<OrdenMando> {
        let ids = self.marcados_en_orden();
        self.quitar(ids, ahora_ms)
    }

    /// Supr sobre una fila: los marcados si hay alguno; si no, esa fila.
    pub fn quitar_fila(&mut self, i: usize, ahora_ms: u64) -> Option<OrdenMando> {
        if !self.seleccion.is_empty() {
            return self.quitar_marcados(ahora_ms);
        }
        let f = self.filas.get(i)?;
        let (Some(id), TipoFila::Grande | TipoFila::Hijo) = (f.id, f.tipo) else {
            return None;
        };
        self.quitar(vec![id], ahora_ms)
    }

    fn quitar(&mut self, ids: Vec<IdFichero>, ahora_ms: u64) -> Option<OrdenMando> {
        if ids.is_empty() {
            return None;
        }
        self.deshacer = Some(ids.clone());
        self.hacer(OrdenMando::Quitar(ids), ahora_ms)
    }

    /// «Deshacer»: devuelve lo último que se quitó.
    pub fn deshacer(&mut self, ahora_ms: u64) -> Option<OrdenMando> {
        let ids = self.deshacer.take()?;
        self.hacer(OrdenMando::Devolver(ids), ahora_ms)
    }

    /// «Devolver» en un quitado.
    pub fn devolver_fila(&mut self, i: usize, ahora_ms: u64) -> Option<OrdenMando> {
        let f = self.filas.get(i)?;
        let (Some(id), TipoFila::Apartado) = (f.id, f.tipo) else {
            return None;
        };
        self.hacer(OrdenMando::Devolver(vec![id]), ahora_ms)
    }

    /// «Devolver todos»: los quitados a la vista.
    pub fn devolver_todos(&mut self, ahora_ms: u64) -> Option<OrdenMando> {
        let ids: Vec<_> = self.vista.apartados.iter().map(|f| f.id).collect();
        if ids.is_empty() {
            return None;
        }
        self.hacer(OrdenMando::Devolver(ids), ahora_ms)
    }

    /// «Volver al orden automático».
    pub fn orden_automatico(&mut self, ahora_ms: u64) -> Option<OrdenMando> {
        if !self.vista.orden_manual {
            return None;
        }
        self.hacer(OrdenMando::OrdenAutomatico, ahora_ms)
    }

    /// Suelta lo que se arrastró desde la fila `origen`: esa fila o, si está
    /// marcada, todas las marcadas.
    pub fn soltar(&mut self, origen: usize, destino: Destino, ahora_ms: u64) -> Option<OrdenMando> {
        let f = self.filas.get(origen)?;
        let (Some(id), TipoFila::Grande | TipoFila::Hijo) = (f.id, f.tipo) else {
            return None;
        };
        let ids = if self.seleccion.contains(&id) {
            self.marcados_en_orden()
        } else {
            vec![id]
        };
        // Sobre el grupo desplegado (sus hijos y su nota), al grupo; sobre
        // lo que va detrás de los grandes, al final.
        let destino = match destino {
            Destino::Antes(i) => match self.filas.get(i) {
                Some(f) if f.en_grupo => Destino::Grupo,
                Some(f) if f.tipo == TipoFila::Grande => Destino::Antes(i),
                _ => Destino::Final,
            },
            d => d,
        };
        let orden = match destino {
            Destino::Grupo => {
                let ids: Vec<_> = ids
                    .into_iter()
                    .filter(|id| self.vista.grandes.iter().any(|f| f.id == *id))
                    .collect();
                if ids.is_empty() {
                    return None;
                }
                OrdenMando::AlGrupo(ids)
            }
            Destino::Antes(i) => {
                // El primer grande desde `i` que no se mueve.
                let antes_de = self.filas[i..]
                    .iter()
                    .filter(|f| f.tipo == TipoFila::Grande)
                    .filter_map(|f| f.id)
                    .find(|id| !ids.contains(id));
                OrdenMando::Mover { ids, antes_de }
            }
            Destino::Final => OrdenMando::Mover {
                ids,
                antes_de: None,
            },
        };
        self.hacer(orden, ahora_ms)
    }

    // --- Lo de dentro ---

    /// Aplica la orden a la vista; si no cambia nada (soltar un fichero
    /// donde ya estaba), no se manda.
    fn hacer(&mut self, o: OrdenMando, ahora_ms: u64) -> Option<OrdenMando> {
        let antes = self.vista.clone();
        aplicar_orden(&mut self.vista, &o);
        let cambia = match o {
            OrdenMando::Mover { .. } | OrdenMando::AlGrupo(_) | OrdenMando::FueraDelGrupo(_) => {
                ids(&antes.grandes) != ids(&self.vista.grandes)
                    || ids(&antes.pequenos) != ids(&self.vista.pequenos)
                    || antes.grandes_total != self.vista.grandes_total
            }
            _ => true,
        };
        if !cambia {
            self.vista = antes;
            return None;
        }
        if !matches!(o, OrdenMando::Quitar(_)) {
            self.deshacer = None;
        }
        self.recientes.push((ahora_ms, o.clone()));
        // Como en el boceto: tras cada cambio no queda nada marcado.
        self.seleccion.clear();
        self.podar();
        self.rehacer();
        Some(o)
    }

    /// Los marcados, en el orden en que se ven: los grandes y luego el grupo.
    fn marcados_en_orden(&self) -> Vec<IdFichero> {
        let c = &self.vista;
        c.grandes
            .iter()
            .chain(&c.pequenos)
            .map(|f| f.id)
            .filter(|id| self.seleccion.contains(id))
            .collect()
    }

    /// Olvida la selección de lo que ya no está pendiente y el «Deshacer» de
    /// lo que ya no está quitado.
    fn podar(&mut self) {
        let c = &self.vista;
        self.seleccion
            .retain(|id| c.grandes.iter().chain(&c.pequenos).any(|f| f.id == *id));
        if let Some(d) = &self.deshacer
            && !d.iter().any(|id| c.apartados.iter().any(|f| f.id == *id))
        {
            self.deshacer = None;
        }
    }

    fn rehacer(&mut self) {
        let i = self.idioma;
        let c = &self.vista;
        let mut v = Vec::with_capacity(c.grandes.len() + c.pequenos.len() + 4);
        let fila = |f: &FicheroCola, tipo, estado: String, marcada: bool| {
            let nombre = nombre(&f.ruta);
            let peso = formato::bytes(f.tamano, i);
            Fila {
                tipo,
                id: Some(f.id),
                accesible: format!("{nombre}, {peso}, {estado}"),
                nombre,
                peso,
                estado,
                marcada,
                en_grupo: tipo == TipoFila::Hijo,
                abierta: false,
            }
        };
        let nota = |texto: String, en_grupo: bool| Fila {
            tipo: TipoFila::Nota,
            id: None,
            accesible: texto.clone(),
            nombre: texto,
            peso: String::new(),
            estado: String::new(),
            marcada: false,
            en_grupo,
            abierta: false,
        };
        if self.grupo_abierto {
            for f in &c.pequenos {
                v.push(fila(
                    f,
                    TipoFila::Hijo,
                    textos::cola_en_grupo(i).to_owned(),
                    self.seleccion.contains(&f.id),
                ));
            }
            let mas = c.pequenos_total.saturating_sub(c.pequenos.len() as u64);
            v.push(nota(
                textos::cola_grupo_pie(mas, c.pequenos.is_empty(), i),
                true,
            ));
        }
        for (n, f) in c.grandes.iter().enumerate() {
            v.push(fila(
                f,
                TipoFila::Grande,
                textos::cola_posicion(n, i),
                self.seleccion.contains(&f.id),
            ));
        }
        let mas = c.grandes_total.saturating_sub(c.grandes.len() as u64);
        if mas > 0 {
            v.push(nota(textos::cola_mas(mas, i), false));
        } else if c.grandes.is_empty() {
            v.push(nota(textos::cola_vacia(i).to_owned(), false));
        }
        if c.apartados_total > 0 {
            let texto = textos::cola_apartados(c.apartados_total, c.apartados_bytes, i);
            v.push(Fila {
                tipo: TipoFila::Apartados,
                id: None,
                accesible: texto.clone(),
                nombre: texto,
                peso: String::new(),
                estado: String::new(),
                marcada: false,
                en_grupo: false,
                abierta: self.apartados_abiertos,
            });
            if self.apartados_abiertos {
                for f in &c.apartados {
                    v.push(fila(
                        f,
                        TipoFila::Apartado,
                        textos::cola_quitado(i).to_owned(),
                        false,
                    ));
                }
                let mas = c.apartados_total.saturating_sub(c.apartados.len() as u64);
                if mas > 0 {
                    v.push(nota(textos::cola_mas(mas, i), false));
                }
            }
        }
        self.filas = v;
    }
}

fn ids(v: &[FicheroCola]) -> Vec<IdFichero> {
    v.iter().map(|f| f.id).collect()
}

/// Último componente de la ruta.
fn nombre(r: &RutaEvento) -> String {
    r.ruta()
        .file_name()
        .map_or_else(|| r.to_string(), |n| n.to_string_lossy().into_owned())
}

/// Saca de la cola los `ids` que estén pendientes (de los grandes si
/// `grandes`, del grupo si `grupo`), en el orden de `ids`, y descuenta los
/// totales.
fn sacar(c: &mut EstadoCola, ids: &[IdFichero], grandes: bool, grupo: bool) -> Vec<FicheroCola> {
    let mut v = Vec::new();
    for id in ids {
        if grandes && let Some(p) = c.grandes.iter().position(|f| f.id == *id) {
            let f = c.grandes.remove(p);
            c.grandes_total = c.grandes_total.saturating_sub(1);
            c.grandes_bytes = c.grandes_bytes.saturating_sub(f.tamano);
            v.push(f);
        } else if grupo && let Some(p) = c.pequenos.iter().position(|f| f.id == *id) {
            let f = c.pequenos.remove(p);
            c.pequenos_total = c.pequenos_total.saturating_sub(1);
            c.pequenos_bytes = c.pequenos_bytes.saturating_sub(f.tamano);
            v.push(f);
        }
    }
    v
}

/// Mete `f` en la cola de grandes en la posición `en` (al final con `None`).
/// Si la lista está recortada y va al final, queda fuera de la vista: solo
/// cuenta en los totales.
fn a_grandes(c: &mut EstadoCola, f: FicheroCola, en: Option<usize>) {
    let recortada = c.grandes_total > c.grandes.len() as u64;
    c.grandes_total += 1;
    c.grandes_bytes += f.tamano;
    match en {
        Some(p) => c.grandes.insert(p.min(c.grandes.len()), f),
        None if !recortada => c.grandes.push(f),
        None => {}
    }
}

/// Mete `f` en la lista del grupo, que va por peso. Si está recortada y `f`
/// es menor que el último a la vista, queda fuera: solo cuenta en los totales.
fn al_grupo(c: &mut EstadoCola, f: FicheroCola) {
    let recortada = c.pequenos_total > c.pequenos.len() as u64;
    c.pequenos_total += 1;
    c.pequenos_bytes += f.tamano;
    let p = c.pequenos.partition_point(|x| x.tamano >= f.tamano);
    if p < c.pequenos.len() || !recortada {
        c.pequenos.insert(p, f);
    }
}

/// Lo que hará el motor con la orden, sobre la copia local de la cola. Se
/// puede repetir: lo que ya se hizo no cambia nada.
pub fn aplicar_orden(c: &mut EstadoCola, o: &OrdenMando) {
    match o {
        OrdenMando::Mover { ids, antes_de } => {
            let movidos = sacar(c, ids, true, true);
            if movidos.is_empty() {
                return;
            }
            // Si `antes_de` ya empezó (o no está), van al principio, como en
            // el motor.
            let mut en = match antes_de {
                None => None,
                Some(a) => Some(c.grandes.iter().position(|f| f.id == *a).unwrap_or(0)),
            };
            for f in movidos {
                a_grandes(c, f, en);
                en = en.map(|p| p + 1);
            }
            c.orden_manual = true;
        }
        OrdenMando::AlGrupo(ids) => {
            let movidos = sacar(c, ids, true, false);
            if movidos.is_empty() {
                return;
            }
            for f in movidos {
                al_grupo(c, f);
            }
            c.orden_manual = true;
        }
        OrdenMando::FueraDelGrupo(ids) => {
            let movidos = sacar(c, ids, false, true);
            if movidos.is_empty() {
                return;
            }
            for f in movidos {
                a_grandes(c, f, None);
            }
            c.orden_manual = true;
        }
        OrdenMando::Quitar(ids) => {
            let recortada = c.apartados_total > c.apartados.len() as u64;
            for f in sacar(c, ids, true, true) {
                c.apartados_total += 1;
                c.apartados_bytes += f.tamano;
                if !recortada {
                    c.apartados.push(f);
                }
            }
        }
        OrdenMando::Devolver(ids) => {
            for id in ids {
                let Some(p) = c.apartados.iter().position(|f| f.id == *id) else {
                    continue;
                };
                let f = c.apartados.remove(p);
                c.apartados_total = c.apartados_total.saturating_sub(1);
                c.apartados_bytes = c.apartados_bytes.saturating_sub(f.tamano);
                if c.umbral_pequeno > 0 && f.tamano < c.umbral_pequeno {
                    al_grupo(c, f);
                } else if c.orden_manual {
                    a_grandes(c, f, None);
                } else {
                    let p = c.grandes.partition_point(|x| x.tamano >= f.tamano);
                    let recortada = c.grandes_total > c.grandes.len() as u64;
                    if p < c.grandes.len() || !recortada {
                        a_grandes(c, f, Some(p));
                    } else {
                        a_grandes(c, f, None);
                    }
                }
            }
        }
        OrdenMando::OrdenAutomatico => {
            let umbral = c.umbral_pequeno;
            let pequeno = |f: &FicheroCola| umbral > 0 && f.tamano < umbral;
            let (mut grandes, mut pequenos) = (Vec::new(), Vec::new());
            // Lo que no se ve se queda donde estaba: los totales cambian solo
            // con lo que pasa de una lista a la otra.
            for f in c.grandes.drain(..) {
                if pequeno(&f) {
                    c.grandes_total = c.grandes_total.saturating_sub(1);
                    c.grandes_bytes = c.grandes_bytes.saturating_sub(f.tamano);
                    c.pequenos_total += 1;
                    c.pequenos_bytes += f.tamano;
                    pequenos.push(f);
                } else {
                    grandes.push(f);
                }
            }
            for f in c.pequenos.drain(..) {
                if pequeno(&f) {
                    pequenos.push(f);
                } else {
                    c.pequenos_total = c.pequenos_total.saturating_sub(1);
                    c.pequenos_bytes = c.pequenos_bytes.saturating_sub(f.tamano);
                    c.grandes_total += 1;
                    c.grandes_bytes += f.tamano;
                    grandes.push(f);
                }
            }
            grandes.sort_by_key(|f| std::cmp::Reverse(f.tamano));
            pequenos.sort_by_key(|f| std::cmp::Reverse(f.tamano));
            c.grandes = grandes;
            c.pequenos = pequenos;
            c.orden_manual = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::path::PathBuf;

    fn fc(id: u64, tamano: u64) -> FicheroCola {
        FicheroCola {
            id: IdFichero(id),
            ruta: RutaEvento(PathBuf::from(format!("/o/f{id}.bin"))),
            tamano,
        }
    }

    /// Cinco grandes (1..=5, de 50 a 10 MB) y tres pequeños (11..=13).
    fn cola() -> EstadoCola {
        let grandes: Vec<_> = (1..=5).map(|i| fc(i, (6 - i) * 10_000_000)).collect();
        let pequenos: Vec<_> = (11..=13).map(|i| fc(i, (20 - i) * 1000)).collect();
        EstadoCola {
            grandes_total: 5,
            grandes_bytes: grandes.iter().map(|f| f.tamano).sum(),
            grandes,
            pequenos_total: 3,
            pequenos_bytes: pequenos.iter().map(|f| f.tamano).sum(),
            pequenos,
            umbral_pequeno: 1_000_000,
            ..EstadoCola::default()
        }
    }

    fn modelo(c: EstadoCola) -> ModeloCola {
        let mut m = ModeloCola::nuevo(Idioma::Es);
        assert!(m.aplicar(Arc::new(c), 0));
        m
    }

    fn grandes(m: &ModeloCola) -> Vec<u64> {
        m.vista().grandes.iter().map(|f| f.id.0).collect()
    }

    fn pequenos(m: &ModeloCola) -> Vec<u64> {
        m.vista().pequenos.iter().map(|f| f.id.0).collect()
    }

    /// Índice de la fila del fichero `id`.
    fn fila(m: &ModeloCola, id: u64) -> usize {
        m.filas()
            .iter()
            .position(|f| f.id == Some(IdFichero(id)))
            .unwrap_or_else(|| panic!("no está la fila de {id}"))
    }

    fn idv(v: &[u64]) -> Vec<IdFichero> {
        v.iter().map(|i| IdFichero(*i)).collect()
    }

    #[test]
    fn la_instantanea_da_las_filas() {
        let m = modelo(cola());
        let tipos: Vec<_> = m.filas().iter().map(|f| f.tipo).collect();
        use TipoFila::*;
        assert_eq!(
            tipos,
            [
                Hijo, Hijo, Hijo, Nota, Grande, Grande, Grande, Grande, Grande
            ]
        );
        let f = &m.filas()[4];
        assert_eq!(f.nombre, "f1.bin");
        assert_eq!(f.peso, "50,0\u{a0}MB");
        assert_eq!(f.estado, "Siguiente");
        assert_eq!(m.filas()[5].estado, "En cola · 2.º");
        assert_eq!(m.filas()[3].nombre, "Nada más en el grupo");
        assert!(m.filas()[3].en_grupo);
        let c = m.cabecera();
        assert!(c.hay_datos && c.grupo_abierto && !c.manual);
        assert_eq!(c.grupo_pendientes, 3);
        assert!(c.grupo_sub.starts_with("3 ficheros de menos de 1,0"));
        assert_eq!(c.marcados, 0);
    }

    #[test]
    fn la_misma_instantanea_no_rehace_nada() {
        let mut m = ModeloCola::nuevo(Idioma::Es);
        let c = Arc::new(cola());
        assert!(m.aplicar(Arc::clone(&c), 0));
        assert!(!m.aplicar(Arc::clone(&c), 10));
        assert!(!m.aplicar(Arc::new(cola()), 20));
    }

    #[test]
    fn listas_recortadas_dicen_cuantos_mas_hay() {
        let mut c = cola();
        c.grandes_total = 4505;
        c.pequenos_total = 803;
        let m = modelo(c);
        let notas: Vec<_> = m
            .filas()
            .iter()
            .filter(|f| f.tipo == TipoFila::Nota)
            .map(|f| f.nombre.clone())
            .collect();
        assert_eq!(
            notas,
            [
                "… y 800 más, ordenados por peso".to_owned(),
                "… y 4\u{a0}500 más".to_owned()
            ]
        );
    }

    #[test]
    fn el_grupo_se_pliega() {
        let mut m = modelo(cola());
        m.plegar_grupo(false);
        assert_eq!(m.filas()[0].tipo, TipoFila::Grande);
        assert!(!m.cabecera().grupo_abierto);
        // Marcar el grupo entero lo despliega.
        m.marcar_grupo(true);
        assert!(m.cabecera().grupo_abierto && m.cabecera().grupo_marcado);
        assert_eq!(m.cabecera().marcados, 3);
    }

    #[test]
    fn la_seleccion_va_por_id_y_sobrevive_a_las_instantaneas() {
        let mut m = modelo(cola());
        m.marcar(fila(&m, 3), true);
        m.marcar(fila(&m, 12), true);
        assert_eq!(m.cabecera().marcados, 2);
        assert!(m.cabecera().marcados_fuera && m.cabecera().marcados_dentro);
        // Llega otra instantánea con otro orden: siguen marcados los mismos.
        let mut c = cola();
        c.grandes.reverse();
        c.orden_manual = true;
        m.aplicar(Arc::new(c), 2000);
        assert!(m.filas()[fila(&m, 3)].marcada);
        assert!(m.filas()[fila(&m, 12)].marcada);
        assert!(!m.filas()[fila(&m, 1)].marcada);
        assert_eq!(m.cabecera().marcados_texto, "2 marcados");
        // El 3 empieza a copiarse: deja de estar marcado.
        let mut c = cola();
        c.grandes.retain(|f| f.id != IdFichero(3));
        m.aplicar(Arc::new(c), 4000);
        assert_eq!(m.cabecera().marcados, 1);
        // Marcar todo y desmarcar.
        m.marcar_todo(true);
        assert!(m.cabecera().todos);
        assert_eq!(m.cabecera().marcados, 7);
        m.desmarcar();
        assert_eq!(m.cabecera().marcados, 0);
    }

    #[test]
    fn los_botones_dan_ordenes_y_se_aplican_en_el_acto() {
        let mut m = modelo(cola());
        m.marcar(fila(&m, 4), true);
        m.marcar(fila(&m, 2), true);
        assert_eq!(
            m.al_principio(10),
            Some(OrdenMando::Mover {
                ids: idv(&[2, 4]),
                antes_de: Some(IdFichero(1))
            })
        );
        assert_eq!(grandes(&m), [2, 4, 1, 3, 5]);
        assert!(m.cabecera().manual);
        assert_eq!(
            m.cabecera().marcados,
            0,
            "tras cada cambio no queda nada marcado"
        );

        m.marcar(fila(&m, 2), true);
        assert_eq!(
            m.al_final(20),
            Some(OrdenMando::Mover {
                ids: idv(&[2]),
                antes_de: None
            })
        );
        assert_eq!(grandes(&m), [4, 1, 3, 5, 2]);

        m.marcar(fila(&m, 3), true);
        assert_eq!(m.meter_en_grupo(30), Some(OrdenMando::AlGrupo(idv(&[3]))));
        assert_eq!(grandes(&m), [4, 1, 5, 2]);
        // El grupo va por peso: el 3 (30 MB) delante de los pequeños.
        assert_eq!(pequenos(&m), [3, 11, 12, 13]);
        assert!(m.cabecera().grupo_sub.contains("y 1 que metiste tú"));

        m.marcar(fila(&m, 3), true);
        m.marcar(fila(&m, 12), true);
        assert_eq!(
            m.sacar_del_grupo(40),
            Some(OrdenMando::FueraDelGrupo(idv(&[3, 12])))
        );
        assert_eq!(grandes(&m), [4, 1, 5, 2, 3, 12]);
        assert_eq!(pequenos(&m), [11, 13]);
        assert_eq!(m.vista().grandes_total, 6);
        assert_eq!(m.vista().pequenos_total, 2);

        assert_eq!(m.orden_automatico(50), Some(OrdenMando::OrdenAutomatico));
        assert_eq!(grandes(&m), [1, 2, 3, 4, 5]);
        assert_eq!(pequenos(&m), [11, 12, 13]);
        assert!(!m.cabecera().manual);
        assert_eq!(m.orden_automatico(60), None, "ya es automático");
        // Sin nada marcado, los botones no hacen nada.
        assert_eq!(m.al_principio(70), None);
        assert_eq!(m.quitar_marcados(70), None);
    }

    #[test]
    fn quitar_sin_preguntar_y_deshacer() {
        let mut m = modelo(cola());
        m.marcar(fila(&m, 2), true);
        m.marcar(fila(&m, 11), true);
        assert_eq!(
            m.quitar_marcados(10),
            Some(OrdenMando::Quitar(idv(&[2, 11])))
        );
        assert_eq!(grandes(&m), [1, 3, 4, 5]);
        assert_eq!(pequenos(&m), [12, 13]);
        assert_eq!(m.vista().apartados_total, 2);
        assert_eq!(m.cabecera().deshacer_texto, "2 quitados de la copia");
        // Los quitados se ven (plegados) y se pueden desplegar.
        let cab = m
            .filas()
            .iter()
            .position(|f| f.tipo == TipoFila::Apartados)
            .expect("cabecera de los quitados");
        assert!(m.filas()[cab].nombre.starts_with("Quitados de la copia: 2"));
        m.plegar_apartados(true);
        assert_eq!(
            m.filas()
                .iter()
                .filter(|f| f.tipo == TipoFila::Apartado)
                .count(),
            2
        );
        assert_eq!(m.deshacer(20), Some(OrdenMando::Devolver(idv(&[2, 11]))));
        assert_eq!(grandes(&m), [1, 2, 3, 4, 5]);
        assert_eq!(pequenos(&m), [11, 12, 13]);
        assert_eq!(m.cabecera().deshacer_texto, "");
        assert_eq!(m.deshacer(30), None);

        // Supr sobre una fila sin nada marcado: esa fila.
        let i = fila(&m, 5);
        assert_eq!(m.quitar_fila(i, 40), Some(OrdenMando::Quitar(idv(&[5]))));
        assert_eq!(m.cabecera().deshacer_texto, "1 quitado de la copia");
        // Devolver uno desde la lista de quitados.
        let i = fila(&m, 5);
        assert_eq!(m.filas()[i].tipo, TipoFila::Apartado);
        assert_eq!(
            m.devolver_fila(i, 50),
            Some(OrdenMando::Devolver(idv(&[5])))
        );
        assert_eq!(grandes(&m), [1, 2, 3, 4, 5]);
        // Ya no queda qué deshacer.
        assert_eq!(m.cabecera().deshacer_texto, "");
    }

    #[test]
    fn arrastrar_y_soltar() {
        let mut m = modelo(cola());
        // El 5 delante del 2.
        let (o, d) = (fila(&m, 5), fila(&m, 2));
        assert_eq!(
            m.soltar(o, Destino::Antes(d), 10),
            Some(OrdenMando::Mover {
                ids: idv(&[5]),
                antes_de: Some(IdFichero(2))
            })
        );
        assert_eq!(grandes(&m), [1, 5, 2, 3, 4]);
        // Soltarlo donde ya está no manda nada.
        let (o, d) = (fila(&m, 5), fila(&m, 2));
        assert_eq!(m.soltar(o, Destino::Antes(d), 20), None);
        let o = fila(&m, 5);
        assert_eq!(m.soltar(o, Destino::Antes(o), 20), None);
        // Con filas marcadas, se mueven todas las marcadas.
        m.marcar(fila(&m, 3), true);
        m.marcar(fila(&m, 4), true);
        let (o, d) = (fila(&m, 4), fila(&m, 1));
        assert_eq!(
            m.soltar(o, Destino::Antes(d), 30),
            Some(OrdenMando::Mover {
                ids: idv(&[3, 4]),
                antes_de: Some(IdFichero(1))
            })
        );
        assert_eq!(grandes(&m), [3, 4, 1, 5, 2]);
        // Sobre el grupo: dentro.
        let o = fila(&m, 1);
        assert_eq!(
            m.soltar(o, Destino::Grupo, 40),
            Some(OrdenMando::AlGrupo(idv(&[1])))
        );
        // Sobre un hijo del grupo desplegado: también dentro.
        let (o, d) = (fila(&m, 2), fila(&m, 12));
        assert_eq!(
            m.soltar(o, Destino::Antes(d), 50),
            Some(OrdenMando::AlGrupo(idv(&[2])))
        );
        assert_eq!(pequenos(&m), [1, 2, 11, 12, 13]);
        // Un hijo del grupo soltado en la cola normal sale del grupo.
        let (o, d) = (fila(&m, 12), fila(&m, 3));
        assert_eq!(
            m.soltar(o, Destino::Antes(d), 60),
            Some(OrdenMando::Mover {
                ids: idv(&[12]),
                antes_de: Some(IdFichero(3))
            })
        );
        assert_eq!(grandes(&m), [12, 3, 4, 5]);
        // La zona del final y el hueco tras el último.
        let o = fila(&m, 12);
        assert_eq!(
            m.soltar(o, Destino::Final, 70),
            Some(OrdenMando::Mover {
                ids: idv(&[12]),
                antes_de: None
            })
        );
        assert_eq!(grandes(&m), [3, 4, 5, 12]);
        let n = m.filas().len();
        let o = fila(&m, 3);
        assert_eq!(
            m.soltar(o, Destino::Antes(n), 80),
            Some(OrdenMando::Mover {
                ids: idv(&[3]),
                antes_de: None
            })
        );
        // Un hijo soltado sobre su propio grupo no hace nada.
        let o = fila(&m, 11);
        assert_eq!(m.soltar(o, Destino::Grupo, 90), None);
        // Las notas no se arrastran.
        let nota = m
            .filas()
            .iter()
            .position(|f| f.tipo == TipoFila::Nota)
            .expect("nota");
        assert_eq!(m.soltar(nota, Destino::Final, 90), None);
    }

    #[test]
    fn el_cambio_optimista_aguanta_una_instantanea_vieja_y_se_corrige_despues() {
        let mut m = modelo(cola());
        m.marcar(fila(&m, 5), true);
        m.al_principio(1000);
        assert_eq!(grandes(&m), [5, 1, 2, 3, 4]);
        // Llega una instantánea que salió del motor antes de la orden: la
        // vista no salta atrás.
        let mut vieja = cola();
        vieja.grandes_bytes += 1; // distinta de la anterior
        assert!(m.aplicar(Arc::new(vieja), 1200));
        assert_eq!(grandes(&m), [5, 1, 2, 3, 4]);
        // Llega la que ya trae la orden: no cambia nada.
        let mut nueva = cola();
        nueva.grandes.rotate_right(1);
        nueva.orden_manual = true;
        assert!(m.aplicar(Arc::new(nueva.clone()), 1400));
        assert_eq!(grandes(&m), [5, 1, 2, 3, 4]);
        // El motor no pudo (el 5 ya había empezado): pasado el plazo, la
        // instantánea corrige la vista.
        let mut corrige = cola();
        corrige.grandes.retain(|f| f.id != IdFichero(5));
        corrige.grandes_total = 4;
        assert!(m.aplicar(Arc::new(corrige), 1000 + PLAZO_OPTIMISTA_MS + 1));
        assert_eq!(grandes(&m), [1, 2, 3, 4]);
    }

    #[test]
    fn mover_al_final_de_una_cola_recortada_lo_saca_de_la_vista() {
        let mut c = cola();
        c.grandes_total = 900;
        let mut m = modelo(c);
        m.marcar(fila(&m, 1), true);
        m.al_final(10);
        assert_eq!(grandes(&m), [2, 3, 4, 5]);
        assert_eq!(m.vista().grandes_total, 900);
    }

    #[test]
    fn devolver_lo_repone_por_peso() {
        let mut m = modelo(cola());
        m.marcar(fila(&m, 3), true);
        m.marcar(fila(&m, 12), true);
        m.quitar_marcados(10);
        m.plegar_apartados(true);
        assert_eq!(
            m.devolver_todos(20),
            Some(OrdenMando::Devolver(idv(&[3, 12])))
        );
        assert_eq!(grandes(&m), [1, 2, 3, 4, 5]);
        assert_eq!(pequenos(&m), [11, 12, 13]);
    }

    #[derive(Default)]
    struct MandoFalso {
        apuntadas: RefCell<Vec<String>>,
    }

    impl MandoCola for MandoFalso {
        fn mover(&self, ids: &[IdFichero], antes_de: Option<IdFichero>) -> Result<(), ErrorMotor> {
            self.apuntadas
                .borrow_mut()
                .push(format!("mover {ids:?} {antes_de:?}"));
            Ok(())
        }
        fn al_grupo(&self, ids: &[IdFichero]) -> Result<(), ErrorMotor> {
            self.apuntadas
                .borrow_mut()
                .push(format!("al_grupo {ids:?}"));
            Ok(())
        }
        fn fuera_del_grupo(&self, ids: &[IdFichero]) -> Result<(), ErrorMotor> {
            self.apuntadas
                .borrow_mut()
                .push(format!("fuera_del_grupo {ids:?}"));
            Ok(())
        }
        fn quitar(&self, ids: &[IdFichero]) -> Result<(), ErrorMotor> {
            self.apuntadas.borrow_mut().push(format!("quitar {ids:?}"));
            Ok(())
        }
        fn devolver(&self, ids: &[IdFichero]) -> Result<(), ErrorMotor> {
            self.apuntadas
                .borrow_mut()
                .push(format!("devolver {ids:?}"));
            Ok(())
        }
        fn orden_automatico(&self) -> Result<(), ErrorMotor> {
            self.apuntadas
                .borrow_mut()
                .push("orden_automatico".to_owned());
            Ok(())
        }
    }

    #[test]
    fn cada_orden_va_a_su_metodo_del_mando() {
        let m = MandoFalso::default();
        for o in [
            OrdenMando::Mover {
                ids: idv(&[1]),
                antes_de: Some(IdFichero(2)),
            },
            OrdenMando::AlGrupo(idv(&[3])),
            OrdenMando::FueraDelGrupo(idv(&[4])),
            OrdenMando::Quitar(idv(&[5])),
            OrdenMando::Devolver(idv(&[5])),
            OrdenMando::OrdenAutomatico,
        ] {
            enviar(&m, &o).expect("enviar");
        }
        assert_eq!(
            *m.apuntadas.borrow(),
            [
                "mover [IdFichero(1)] Some(IdFichero(2))",
                "al_grupo [IdFichero(3)]",
                "fuera_del_grupo [IdFichero(4)]",
                "quitar [IdFichero(5)]",
                "devolver [IdFichero(5)]",
                "orden_automatico",
            ]
        );
    }
}
