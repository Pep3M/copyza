// SPDX-License-Identifier: GPL-3.0-or-later

//! Espejo con vista previa obligatoria de borrados (`copyza espejo`,
//! `docs/diseno/fase8.md` §5).
//!
//! [`planificar`] no escribe nada: calcula qué copiar, qué actualizar y qué
//! borrar en el destino. [`aplicar`] lo hace, pero solo con la confirmación
//! que pida el plan. Lo «borrado» se mueve a la cuarentena dentro del
//! destino (`.copyza-cuarentena/<fecha>/…`); nunca se borra nada de verdad.
//! Primero se mueven los borrados y después se copia (ver el diseño: así un
//! destino que no distingue mayúsculas no pierde lo recién copiado).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::Serialize;

use crate::{
    Destino, ErrorMotor, Informe, Opciones, Operacion, Peticion, PoliticaConflictos, Resolucion,
    RutaEvento, Tarea,
};

use super::{EntradaArbol, ErrorIntegridad, TipoArbol, recorrer, sin_enlaces_intermedios};

/// Carpeta de la cuarentena, en la raíz del destino. Nunca se copia ni se
/// borra, ni en el origen ni en el destino.
pub const CUARENTENA: &str = ".copyza-cuarentena";

/// Diferencia de fecha de modificación que no cuenta como cambio (FAT guarda
/// las fechas de 2 en 2 segundos).
pub const VENTANA_FECHAS: Duration = Duration::from_secs(2);

/// Proporción de las entradas del destino a partir de la cual el borrado es
/// masivo y exige una confirmación más.
pub const UMBRAL_MASIVO: f64 = 0.5;

/// Por qué se borra una entrada del destino.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MotivoBorrado {
    /// No está en el origen.
    NoEstaEnOrigen,
    /// En el origen es de otro tipo (fichero frente a carpeta…): se mueve y
    /// después se copia lo del origen.
    TipoDistinto,
}

/// Una entrada del plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EntradaEspejo {
    /// Ruta relativa.
    pub ruta: RutaEvento,
    /// Tipo (en el origen al copiar y actualizar; en el destino al borrar).
    pub tipo: TipoArbol,
    /// Ficheros que abarca (una carpeta cuenta lo de dentro).
    pub ficheros: u64,
    /// Bytes que abarca.
    pub bytes: u64,
    /// Entradas que abarca, ella incluida.
    pub entradas: u64,
    /// Solo en los borrados.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub motivo: Option<MotivoBorrado>,
}

impl EntradaEspejo {
    fn de(e: &EntradaArbol, motivo: Option<MotivoBorrado>) -> Self {
        Self {
            ruta: RutaEvento(e.rel.clone()),
            tipo: e.tipo,
            ficheros: u64::from(e.tipo == TipoArbol::Fichero),
            bytes: e.tamano,
            entradas: 1,
            motivo,
        }
    }

    fn sumar(&mut self, e: &EntradaArbol) {
        self.entradas += 1;
        if e.tipo == TipoArbol::Fichero {
            self.ficheros += 1;
            self.bytes += e.tamano;
        }
    }
}

/// Plan del espejo.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlanEspejo {
    /// Origen (canónico).
    pub origen: RutaEvento,
    /// Destino (canónico si existe).
    pub destino: RutaEvento,
    /// Lo que está en el origen y no en el destino.
    pub copiar: Vec<EntradaEspejo>,
    /// Lo que está en los dos y es distinto.
    pub actualizar: Vec<EntradaEspejo>,
    /// Lo que se movería a la cuarentena.
    pub borrar: Vec<EntradaEspejo>,
    /// Ficheros iguales en los dos lados.
    pub iguales: u64,
    /// Entradas del destino (sin la cuarentena).
    pub entradas_destino: u64,
    /// Entradas del destino que se borrarían.
    pub entradas_a_borrar: u64,
    /// Lo que no se toca y por qué (carpetas del origen ilegibles,
    /// especiales…).
    pub omitidos: Vec<(RutaEvento, String)>,
    /// Carpetas que no se pudieron listar.
    pub errores: Vec<(RutaEvento, String)>,
    /// Huella de la lista de borrados (para confirmar justo esa lista).
    pub huella_borrados: String,
}

impl PlanEspejo {
    /// Proporción del destino que se borraría (0 a 1).
    pub fn proporcion_borrado(&self) -> f64 {
        if self.entradas_destino == 0 {
            return 0.0;
        }
        self.entradas_a_borrar as f64 / self.entradas_destino as f64
    }

    /// Se borraría más del 50 % del destino.
    pub fn masivo(&self) -> bool {
        self.proporcion_borrado() > UMBRAL_MASIVO
    }

    /// No hay nada que hacer.
    pub fn vacio(&self) -> bool {
        self.copiar.is_empty() && self.actualizar.is_empty() && self.borrar.is_empty()
    }
}

/// Opciones de [`planificar`].
#[derive(Debug, Clone, Copy, Default)]
pub struct OpcionesEspejo {
    /// Comparar el contenido de los ficheros del mismo tamaño (lee los dos
    /// lados). Sin ella, tamaño y fecha de modificación.
    pub comparar: bool,
}

fn rechazo(m: impl Into<String>) -> ErrorIntegridad {
    ErrorIntegridad::Rechazado(m.into())
}

/// `true` si `rel` está en la raíz y es la cuarentena.
fn es_cuarentena(rel: &Path) -> bool {
    rel.as_os_str() == OsStr::new(CUARENTENA)
}

/// Origen y destino validados: el origen existe y es una carpeta con algo
/// dentro; ninguno está dentro del otro.
fn validar(origen: &Path, destino: &Path) -> Result<(PathBuf, PathBuf), ErrorIntegridad> {
    let o = match std::fs::metadata(origen).and_then(|_| super::canonica(origen)) {
        Ok(o) if o.is_dir() => o,
        Ok(_) => return Err(rechazo(format!("«{}» no es una carpeta", origen.display()))),
        Err(_) => {
            return Err(rechazo(format!(
                "el origen «{}» no existe (¿está desmontado?): no se hace nada",
                origen.display()
            )));
        }
    };
    let d = super::canonica(destino).map_err(|e| ErrorIntegridad::io(destino, e))?;
    if std::fs::symlink_metadata(&d).is_ok() && !d.is_dir() {
        return Err(rechazo(format!(
            "el destino «{}» no es una carpeta",
            destino.display()
        )));
    }
    if d == o || d.starts_with(&o) || o.starts_with(&d) {
        return Err(rechazo(
            "el origen y el destino son la misma carpeta o uno está dentro del otro",
        ));
    }
    Ok((o, d))
}

/// `true` si `rel` está dentro de alguna de `carpetas` (o es una de ellas).
fn dentro_de(rel: &Path, carpetas: &HashSet<PathBuf>) -> Option<PathBuf> {
    rel.ancestors()
        .filter(|a| !a.as_os_str().is_empty())
        .find(|a| carpetas.contains(*a))
        .map(Path::to_path_buf)
}

fn iguales(o: &EntradaArbol, d: &EntradaArbol, ro: &Path, rd: &Path, comparar: bool) -> bool {
    match o.tipo {
        TipoArbol::Fichero => {
            if o.tamano != d.tamano {
                return false;
            }
            if comparar {
                let h =
                    |p: &Path| copyza_hash::hash_fichero(copyza_hash::Algoritmo::Blake3, p).ok();
                return matches!((h(ro), h(rd)), (Some(a), Some(b)) if a == b);
            }
            match (o.modificado, d.modificado) {
                (Some(a), Some(b)) => {
                    let dif = a.duration_since(b).or_else(|_| b.duration_since(a));
                    dif.is_ok_and(|x| x <= VENTANA_FECHAS)
                }
                _ => false,
            }
        }
        TipoArbol::Enlace => {
            matches!((std::fs::read_link(ro), std::fs::read_link(rd)), (Ok(a), Ok(b)) if a == b)
        }
        TipoArbol::Carpeta | TipoArbol::Especial => true,
    }
}

/// Calcula el plan sin escribir nada.
pub fn planificar(
    origen: &Path,
    destino: &Path,
    opciones: OpcionesEspejo,
) -> Result<PlanEspejo, ErrorIntegridad> {
    let (o, d) = validar(origen, destino)?;
    let excluir_o = |rel: &Path| es_cuarentena(rel);
    let arbol_o = recorrer(&o, &excluir_o);
    let arbol_d = if d.exists() {
        recorrer(&d, &|rel: &Path| {
            es_cuarentena(rel) || rel.file_name().is_some_and(crate::es_temporal)
        })
    } else {
        super::Arbol::default()
    };
    if arbol_o.entradas.is_empty() && arbol_o.errores.is_empty() && !arbol_d.entradas.is_empty() {
        return Err(rechazo(format!(
            "el origen «{}» está vacío (¿está desmontado?): no se hace nada",
            o.display()
        )));
    }
    if arbol_o.entradas.is_empty() && !arbol_o.errores.is_empty() {
        return Err(rechazo(format!(
            "no se puede leer el origen «{}»: no se hace nada",
            o.display()
        )));
    }

    // Carpetas del origen que no se pudieron listar: lo que hay debajo en
    // el destino no se borra (no se sabe si está en el origen).
    let ilegibles_o: HashSet<PathBuf> = arbol_o
        .errores
        .iter()
        .filter_map(|(r, _)| r.strip_prefix(&o).ok().map(Path::to_path_buf))
        .collect();
    let mut errores: Vec<(RutaEvento, String)> = arbol_o
        .errores
        .iter()
        .chain(&arbol_d.errores)
        .map(|(r, e)| (RutaEvento(r.clone()), e.to_string()))
        .collect();
    errores.sort_by(|a, b| a.0.cmp(&b.0));

    let mapa_o: HashMap<&Path, &EntradaArbol> = arbol_o
        .entradas
        .iter()
        .map(|e| (e.rel.as_path(), e))
        .collect();
    let mapa_d: HashMap<&Path, &EntradaArbol> = arbol_d
        .entradas
        .iter()
        .map(|e| (e.rel.as_path(), e))
        .collect();

    let mut copiar: Vec<EntradaEspejo> = Vec::new();
    let mut indice_copia: HashMap<PathBuf, usize> = HashMap::new();
    let mut nuevas: HashSet<PathBuf> = HashSet::new();
    let mut actualizar = Vec::new();
    let mut borrar: Vec<EntradaEspejo> = Vec::new();
    let mut indice_borrado: HashMap<PathBuf, usize> = HashMap::new();
    let mut borradas: HashSet<PathBuf> = HashSet::new();
    let mut omitidos = Vec::new();
    let mut n_iguales = 0u64;

    for e in &arbol_o.entradas {
        if let Some(a) = dentro_de(&e.rel, &nuevas) {
            if let Some(&i) = indice_copia.get(&a) {
                copiar[i].sumar(e);
            }
            continue;
        }
        if e.tipo == TipoArbol::Especial {
            omitidos.push((RutaEvento(e.rel.clone()), "entrada especial".to_owned()));
            continue;
        }
        match mapa_d.get(e.rel.as_path()) {
            None => {
                if e.tipo == TipoArbol::Carpeta {
                    nuevas.insert(e.rel.clone());
                }
                indice_copia.insert(e.rel.clone(), copiar.len());
                copiar.push(EntradaEspejo::de(e, None));
            }
            Some(x) if x.tipo == e.tipo => {
                if e.tipo == TipoArbol::Carpeta {
                    continue;
                }
                if iguales(e, x, &o.join(&e.rel), &d.join(&e.rel), opciones.comparar) {
                    n_iguales += 1;
                } else {
                    actualizar.push(EntradaEspejo::de(e, None));
                }
            }
            Some(x) => {
                // Tipo distinto: se mueve lo del destino y se copia lo del
                // origen.
                if x.tipo == TipoArbol::Carpeta {
                    borradas.insert(x.rel.clone());
                }
                indice_borrado.insert(x.rel.clone(), borrar.len());
                borrar.push(EntradaEspejo::de(x, Some(MotivoBorrado::TipoDistinto)));
                if e.tipo == TipoArbol::Carpeta {
                    nuevas.insert(e.rel.clone());
                }
                indice_copia.insert(e.rel.clone(), copiar.len());
                copiar.push(EntradaEspejo::de(e, None));
            }
        }
    }

    for e in &arbol_d.entradas {
        if let Some(a) = dentro_de(&e.rel, &borradas) {
            if a != e.rel
                && let Some(&i) = indice_borrado.get(&a)
            {
                borrar[i].sumar(e);
            }
            continue;
        }
        if mapa_o.contains_key(e.rel.as_path()) {
            continue;
        }
        if dentro_de(&e.rel, &ilegibles_o).is_some() {
            omitidos.push((
                RutaEvento(e.rel.clone()),
                "no se pudo leer esa carpeta del origen: no se borra".to_owned(),
            ));
            continue;
        }
        if e.tipo == TipoArbol::Carpeta {
            borradas.insert(e.rel.clone());
        }
        indice_borrado.insert(e.rel.clone(), borrar.len());
        borrar.push(EntradaEspejo::de(e, Some(MotivoBorrado::NoEstaEnOrigen)));
    }

    copiar.sort_by_cached_key(|e| super::clave_orden(e.ruta.ruta()));
    borrar.sort_by_cached_key(|e| super::clave_orden(e.ruta.ruta()));
    let entradas_a_borrar = borrar.iter().map(|b| b.entradas).sum();
    let mut lista = Vec::new();
    for b in &borrar {
        lista.extend_from_slice(&super::bytes_con_barras(b.ruta.ruta()));
        lista.push(0);
    }
    let huella_borrados = format!("{:016x}", xxhash_rust::xxh3::xxh3_64(&lista));
    Ok(PlanEspejo {
        origen: RutaEvento(o),
        destino: RutaEvento(d),
        copiar,
        actualizar,
        borrar,
        iguales: n_iguales,
        entradas_destino: arbol_d.entradas.len() as u64,
        entradas_a_borrar,
        omitidos,
        errores,
        huella_borrados,
    })
}

/// Qué ha confirmado el usuario.
#[derive(Debug, Clone, Copy, Default)]
pub struct Confirmacion {
    /// Mover a la cuarentena lo que no está en el origen.
    pub borrados: bool,
    /// Además, aunque sea más del 50 % del destino.
    pub masivo: bool,
    /// Copiar y actualizar sin borrar nada.
    pub sin_borrar: bool,
}

/// Informe de [`aplicar`].
#[derive(Debug, Clone, Default, Serialize)]
pub struct InformeEspejo {
    /// Carpeta de la cuarentena de esta ejecución, si se movió algo.
    pub cuarentena: Option<RutaEvento>,
    /// Entradas movidas a la cuarentena.
    pub movidos: Vec<RutaEvento>,
    /// Borrados que no se hicieron y por qué.
    pub no_movidos: Vec<(RutaEvento, String)>,
    /// Informes del motor, uno por carpeta con copias.
    pub informes: Vec<Informe>,
}

impl InformeEspejo {
    /// Errores de copia.
    pub fn errores_copia(&self) -> usize {
        self.informes.iter().map(|i| i.errores.len()).sum()
    }
}

/// Comprueba las confirmaciones que exige el plan.
pub fn comprobar_confirmacion(plan: &PlanEspejo, c: Confirmacion) -> Result<(), ErrorIntegridad> {
    if plan.borrar.is_empty() || c.sin_borrar {
        return Ok(());
    }
    if !c.borrados {
        return Err(rechazo(format!(
            "el plan mueve {} {} del destino a la cuarentena: confírmalo con --confirmar-borrados \
             (o copia sin borrar con --sin-borrar)",
            plan.entradas_a_borrar,
            if plan.entradas_a_borrar == 1 {
                "entrada"
            } else {
                "entradas"
            }
        )));
    }
    if plan.masivo() && !c.masivo {
        return Err(rechazo(format!(
            "se borraría el {:.0} % del destino (más del 50 %): si el origen no está desmontado \
             ni vacío por error, confírmalo además con --borrado-masivo",
            plan.proporcion_borrado() * 100.0
        )));
    }
    Ok(())
}

fn tipo_actual(ruta: &Path) -> Option<TipoArbol> {
    std::fs::symlink_metadata(ruta).ok().map(|m| {
        let ft = m.file_type();
        if ft.is_symlink() {
            TipoArbol::Enlace
        } else if ft.is_dir() {
            TipoArbol::Carpeta
        } else if ft.is_file() {
            TipoArbol::Fichero
        } else {
            TipoArbol::Especial
        }
    })
}

/// El origen sigue ahí y no está vacío (sin contar la cuarentena).
fn origen_presente(o: &Path) -> bool {
    std::fs::read_dir(o)
        .is_ok_and(|mut l| l.any(|h| h.is_ok_and(|h| h.file_name() != OsStr::new(CUARENTENA))))
}

/// Aplica el plan. `ejecutar` recibe cada tarea del motor, consume sus
/// eventos y devuelve su informe (la CLI muestra el progreso y vigila Ctrl+C).
/// `opciones` son las de las copias: se fuerza «reemplazar» sin saltar
/// idénticos, porque el plan ya decidió qué es distinto.
pub fn aplicar(
    plan: &PlanEspejo,
    confirmacion: Confirmacion,
    opciones: &Opciones,
    motor: &crate::Motor,
    ejecutar: &mut dyn FnMut(Tarea) -> Result<Informe, ErrorMotor>,
) -> Result<InformeEspejo, ErrorIntegridad> {
    comprobar_confirmacion(plan, confirmacion)?;
    let (o, d) = (plan.origen.ruta(), plan.destino.ruta());
    if !origen_presente(o) {
        return Err(rechazo(format!(
            "el origen «{}» ya no está o está vacío: no se hace nada",
            o.display()
        )));
    }
    let mut informe = InformeEspejo::default();

    if !confirmacion.sin_borrar && !plan.borrar.is_empty() {
        let base = d.join(CUARENTENA);
        let mut cuarentena = base.join(super::fecha_utc(SystemTime::now()));
        let mut n = 2;
        while cuarentena.exists() {
            cuarentena = base.join(format!("{}-{n}", super::fecha_utc(SystemTime::now())));
            n += 1;
        }
        for b in &plan.borrar {
            if !origen_presente(o) {
                return Err(rechazo(format!(
                    "el origen «{}» desapareció a mitad: se para (lo movido está en «{}»)",
                    o.display(),
                    cuarentena.display()
                )));
            }
            let rel = b.ruta.ruta();
            match mover_a_cuarentena(o, d, &cuarentena, rel, b) {
                Ok(()) => {
                    informe.cuarentena = Some(RutaEvento(cuarentena.clone()));
                    informe.movidos.push(b.ruta.clone());
                }
                Err(m) => informe.no_movidos.push((b.ruta.clone(), m)),
            }
        }
    }

    // Copias: una tarea por carpeta de destino.
    let mut por_carpeta: BTreeMap<PathBuf, Vec<PathBuf>> = BTreeMap::new();
    for e in plan.copiar.iter().chain(&plan.actualizar) {
        let rel = e.ruta.ruta();
        let madre = rel.parent().map(Path::to_path_buf).unwrap_or_default();
        por_carpeta.entry(madre).or_default().push(o.join(rel));
    }
    let mut op = opciones.clone();
    op.conflictos = PoliticaConflictos {
        saltar_identicos: false,
        si_difieren: Resolucion::Reemplazar,
    };
    op.simular = false;
    for (madre, origenes) in por_carpeta {
        if sin_enlaces_intermedios(d, &madre.join("x")).is_err() {
            for or in origenes {
                informe.no_movidos.push((
                    RutaEvento(or),
                    "una carpeta del destino es un enlace: no se copia a través de él".to_owned(),
                ));
            }
            continue;
        }
        let tarea = motor.iniciar(Peticion {
            operacion: Operacion::Copiar,
            origenes,
            destino: Destino::Carpeta(if madre.as_os_str().is_empty() {
                d.to_path_buf()
            } else {
                d.join(&madre)
            }),
            opciones: op.clone(),
        })?;
        let inf = ejecutar(tarea)?;
        let cancelada = inf.resultado == crate::Resultado::Cancelada;
        informe.informes.push(inf);
        if cancelada {
            break;
        }
    }
    Ok(informe)
}

/// Mueve `d/rel` a `cuarentena/rel` tras comprobar que sigue siendo lo
/// planificado.
fn mover_a_cuarentena(
    o: &Path,
    d: &Path,
    cuarentena: &Path,
    rel: &Path,
    b: &EntradaEspejo,
) -> Result<(), String> {
    if rel.as_os_str().is_empty()
        || !rel
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
    {
        return Err("ruta no válida".to_owned());
    }
    sin_enlaces_intermedios(d, rel).map_err(|e| e.to_string())?;
    let ruta = d.join(rel);
    if tipo_actual(&ruta) != Some(b.tipo) {
        return Err("cambió desde el plan: no se toca".to_owned());
    }
    let en_origen = tipo_actual(&o.join(rel));
    match b.motivo {
        Some(MotivoBorrado::NoEstaEnOrigen) if en_origen.is_some() => {
            return Err("ahora está en el origen: no se toca".to_owned());
        }
        Some(MotivoBorrado::TipoDistinto) if en_origen.is_none_or(|t| t == b.tipo) => {
            return Err("cambió en el origen desde el plan: no se toca".to_owned());
        }
        _ => {}
    }
    let destino = cuarentena.join(rel);
    if let Some(madre) = destino.parent() {
        std::fs::create_dir_all(madre).map_err(|e| e.to_string())?;
    }
    if std::fs::symlink_metadata(&destino).is_ok() {
        return Err("ya hay algo con ese nombre en la cuarentena".to_owned());
    }
    std::fs::rename(&ruta, &destino).map_err(|e| {
        if e.kind() == std::io::ErrorKind::CrossesDevices {
            "está en otro volumen: no se mueve (habría que copiarlo)".to_owned()
        } else {
            e.to_string()
        }
    })?;
    super::sincronizar_carpeta_de(&ruta);
    Ok(())
}
