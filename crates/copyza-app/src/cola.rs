// SPDX-License-Identifier: GPL-3.0-or-later

//! La cola de la copia elegida en la ventana (fase3-rediseno §3, paquete R4).
//!
//! - [`aplicar`], tras cada entrega del puente, lleva la instantánea `cola`
//!   de la copia elegida al [`ModeloCola`] de copyza-vista y de ahí a
//!   `ColaUi`. Solo trabaja con el panel de la cola abierto, la pestaña
//!   Copias delante y la ventana a la vista ([`pedida`]); si la instantánea
//!   es la misma que la anterior, no hace nada.
//! - Las filas van en un `VecModel` que se actualiza por diferencias: se
//!   reescriben solo las filas que cambian y se insertan o quitan las del
//!   tramo que no coincide (el prefijo y el sufijo comunes no se tocan). La
//!   `ListView` del panel solo crea las filas a la vista.
//! - Los callbacks de `ColaUi` cambian el modelo en el acto (cambio
//!   optimista), repintan y mandan la orden al `Mando` de la copia, que no
//!   bloquea.
//!
//! Todo corre en el hilo de la interfaz y no hace E/S.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use copyza_core::IdTarea;
use copyza_vista::cola::{Destino, MandoCola, ModeloCola, OrdenMando, enviar};
use copyza_vista::{Idioma, Instantanea};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::ventana;
use crate::{ActivoUi, ColaUi, FilaColaUi, VentanaPrincipal};

/// Da el mando de una tarea, si sigue viva.
pub type FabricaMando = Rc<dyn Fn(IdTarea) -> Option<Box<dyn MandoCola>>>;

/// Con más filas que cambiar que esto, se cambia la lista entera de una vez
/// (plegar un grupo de 200, por ejemplo) en vez de fila a fila.
const MAX_CAMBIOS_SUELTOS: usize = 400;

struct Estado {
    idioma: Idioma,
    mando: FabricaMando,
    inicio: Instant,
    /// La copia de la que es el modelo.
    tarea: Option<IdTarea>,
    modelo: ModeloCola,
    filas: Rc<VecModel<FilaColaUi>>,
    activos: Rc<VecModel<ActivoUi>>,
}

impl Estado {
    fn ahora(&self) -> u64 {
        u64::try_from(self.inicio.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

thread_local! {
    static ESTADO: RefCell<Option<Estado>> = const { RefCell::new(None) };
}

/// Suelta el estado del panel (el mando y los modelos) al cerrar la
/// ventana, antes de que acabe el hilo: soltarlo en la destrucción de su
/// `thread_local!` aborta el proceso en Windows.
pub fn soltar() {
    let viejo = ESTADO.try_with(|e| e.borrow_mut().take()).ok().flatten();
    drop(viejo);
}

/// Conecta el panel de la cola: lo deja disponible y atiende sus callbacks.
pub fn conectar(ui: &VentanaPrincipal, mando: FabricaMando, idioma: Idioma) {
    let filas = Rc::new(VecModel::<FilaColaUi>::default());
    let activos = Rc::new(VecModel::<ActivoUi>::default());
    let g = ui.global::<ColaUi<'_>>();
    g.set_filas(ModelRc::from(filas.clone()));
    g.set_activos(ModelRc::from(activos.clone()));
    g.set_disponible(true);
    ESTADO.with(|e| {
        *e.borrow_mut() = Some(Estado {
            idioma,
            mando,
            inicio: Instant::now(),
            tarea: None,
            modelo: ModeloCola::nuevo(idioma),
            filas,
            activos,
        });
    });

    // Selección y lo desplegado: solo la vista.
    let debil = ui.as_weak();
    g.on_desmarcar(move || {
        if let Some(ui) = debil.upgrade() {
            con_estado(&ui, |e| {
                e.modelo.desmarcar();
                None
            });
        }
    });
    let debil = ui.as_weak();
    g.on_marcar(move |i, si| {
        if let Some(ui) = debil.upgrade() {
            con_estado(&ui, |e| {
                e.modelo.marcar(indice(i), si);
                None
            });
        }
    });
    let debil = ui.as_weak();
    g.on_marcar_todo(move |si| {
        if let Some(ui) = debil.upgrade() {
            con_estado(&ui, |e| {
                e.modelo.marcar_todo(si);
                None
            });
        }
    });
    let debil = ui.as_weak();
    g.on_marcar_grupo(move |si| {
        if let Some(ui) = debil.upgrade() {
            con_estado(&ui, |e| {
                e.modelo.marcar_grupo(si);
                None
            });
        }
    });
    let debil = ui.as_weak();
    g.on_plegar_grupo(move |si| {
        if let Some(ui) = debil.upgrade() {
            con_estado(&ui, |e| {
                e.modelo.plegar_grupo(si);
                None
            });
        }
    });
    let debil = ui.as_weak();
    g.on_plegar_apartados(move |si| {
        if let Some(ui) = debil.upgrade() {
            con_estado(&ui, |e| {
                e.modelo.plegar_apartados(si);
                None
            });
        }
    });

    // Órdenes: en el acto en la vista y al mando.
    let orden = |ui: &VentanaPrincipal, f: fn(&mut ModeloCola, u64) -> Option<OrdenMando>| {
        let debil = ui.as_weak();
        move || {
            if let Some(ui) = debil.upgrade() {
                con_estado(&ui, |e| {
                    let ahora = e.ahora();
                    f(&mut e.modelo, ahora)
                });
            }
        }
    };
    g.on_al_principio(orden(ui, ModeloCola::al_principio));
    g.on_al_final(orden(ui, ModeloCola::al_final));
    g.on_meter_en_grupo(orden(ui, ModeloCola::meter_en_grupo));
    g.on_sacar_del_grupo(orden(ui, ModeloCola::sacar_del_grupo));
    g.on_quitar(orden(ui, ModeloCola::quitar_marcados));
    g.on_deshacer(orden(ui, ModeloCola::deshacer));
    g.on_orden_automatico(orden(ui, ModeloCola::orden_automatico));
    g.on_devolver_todos(orden(ui, ModeloCola::devolver_todos));
    let debil = ui.as_weak();
    g.on_quitar_fila(move |i| {
        if let Some(ui) = debil.upgrade() {
            con_estado(&ui, |e| {
                let ahora = e.ahora();
                e.modelo.quitar_fila(indice(i), ahora)
            });
        }
    });
    let debil = ui.as_weak();
    g.on_devolver(move |i| {
        if let Some(ui) = debil.upgrade() {
            con_estado(&ui, |e| {
                let ahora = e.ahora();
                e.modelo.devolver_fila(indice(i), ahora)
            });
        }
    });
    let debil = ui.as_weak();
    g.on_soltar(move |origen, destino, fila| {
        let destino = match destino {
            0 => Destino::Antes(indice(fila)),
            1 => Destino::Grupo,
            _ => Destino::Final,
        };
        if let Some(ui) = debil.upgrade() {
            con_estado(&ui, |e| {
                let ahora = e.ahora();
                e.modelo.soltar(indice(origen), destino, ahora)
            });
        }
    });
}

fn indice(i: i32) -> usize {
    usize::try_from(i).unwrap_or(usize::MAX)
}

/// Cambia el modelo con `f`, repinta y manda al mando la orden que devuelva.
fn con_estado(ui: &VentanaPrincipal, f: impl FnOnce(&mut Estado) -> Option<OrdenMando>) {
    ESTADO.with(|e| {
        let mut e = e.borrow_mut();
        let Some(e) = e.as_mut() else { return };
        let Some(tarea) = e.tarea else { return };
        let orden = f(e);
        pintar(ui, e);
        if let Some(o) = orden {
            match (e.mando)(tarea) {
                // Con la copia terminada da error: la instantánea siguiente
                // (o el fin) deja la vista como está de verdad.
                Some(m) => {
                    if let Err(err) = enviar(m.as_ref(), &o) {
                        eprintln!("copyza-app: cola: {err}");
                    }
                }
                None => eprintln!("copyza-app: cola: la copia ya no tiene mando"),
            }
        }
    });
}

/// La copia cuya cola hace falta: la elegida, con su panel de la cola
/// abierto, en la pestaña Copias y con la ventana a la vista.
pub fn pedida(ui: &VentanaPrincipal) -> Option<IdTarea> {
    if !ui.global::<ColaUi<'_>>().get_disponible()
        || !ui.window().is_visible()
        || ui.window().is_minimized()
        || ui.get_pestana() != 0
    {
        return None;
    }
    ventana::fila(ui, &ui.get_elegida())
        .filter(|f| f.cola_abierta && !f.terminada)
        .and_then(|f| ventana::id_de_texto(&f.id))
}

/// Lleva la instantánea de la cola de la copia pedida al panel. Sin copia
/// pedida no hace nada (se queda lo último, para cuando se vuelva a ver).
pub fn aplicar(ui: &VentanaPrincipal, inst: &Instantanea) {
    let Some(id) = pedida(ui) else { return };
    ESTADO.with(|e| {
        let mut e = e.borrow_mut();
        let Some(e) = e.as_mut() else { return };
        let mut cambia = false;
        if e.tarea != Some(id) {
            // Otra copia: su cola, sin nada marcado.
            e.tarea = Some(id);
            e.modelo = ModeloCola::nuevo(e.idioma);
            cambia = true;
        }
        if let Some(c) = inst.tarea(id).and_then(|t| t.cola.clone()) {
            let ahora = e.ahora();
            cambia |= e.modelo.aplicar(c, ahora);
        }
        if cambia {
            pintar(ui, e);
        }
    });
}

/// Escribe en `ColaUi` lo que enseña el modelo, tocando solo lo que cambió.
fn pintar(ui: &VentanaPrincipal, e: &Estado) {
    let g = ui.global::<ColaUi<'_>>();
    let tarea: SharedString = e.tarea.map(ventana::id_texto).unwrap_or_default();
    if g.get_tarea() != tarea {
        g.set_tarea(tarea);
    }
    let m = &e.modelo;
    let c = m.cabecera();
    macro_rules! poner {
        ($get:ident, $set:ident, $v:expr) => {{
            let v = $v;
            if g.$get() != v {
                g.$set(v);
            }
        }};
    }
    poner!(get_hay_datos, set_hay_datos, c.hay_datos);
    poner!(
        get_grupo_sub,
        set_grupo_sub,
        SharedString::from(c.grupo_sub.as_str())
    );
    poner!(
        get_grupo_peso,
        set_grupo_peso,
        SharedString::from(c.grupo_peso.as_str())
    );
    poner!(
        get_grupo_fraccion,
        set_grupo_fraccion,
        c.grupo_permil as f32 / 1000.0
    );
    poner!(
        get_grupo_porcentaje,
        set_grupo_porcentaje,
        SharedString::from(c.grupo_porcentaje.as_str())
    );
    poner!(
        get_grupo_accesible,
        set_grupo_accesible,
        SharedString::from(c.grupo_accesible.as_str())
    );
    poner!(get_grupo_marcado, set_grupo_marcado, c.grupo_marcado);
    poner!(get_grupo_abierto, set_grupo_abierto, c.grupo_abierto);
    poner!(
        get_grupo_con_ficheros,
        set_grupo_con_ficheros,
        !m.vista().pequenos.is_empty()
    );
    poner!(
        get_marcados,
        set_marcados,
        i32::try_from(c.marcados).unwrap_or(i32::MAX)
    );
    poner!(
        get_marcados_texto,
        set_marcados_texto,
        SharedString::from(c.marcados_texto.as_str())
    );
    poner!(get_marcados_fuera, set_marcados_fuera, c.marcados_fuera);
    poner!(get_marcados_dentro, set_marcados_dentro, c.marcados_dentro);
    poner!(get_todos, set_todos, c.todos);
    poner!(get_manual, set_manual, c.manual);
    poner!(
        get_orden_texto,
        set_orden_texto,
        SharedString::from(c.orden_texto.as_str())
    );
    poner!(
        get_deshacer_texto,
        set_deshacer_texto,
        SharedString::from(c.deshacer_texto.as_str())
    );

    let activos: Vec<ActivoUi> = m
        .activos()
        .into_iter()
        .map(|a| ActivoUi {
            nombre: a.nombre.into(),
            avance: a.avance.into(),
            fraccion: a.permil as f32 / 1000.0,
            porcentaje: a.porcentaje.into(),
            accesible: a.accesible.into(),
        })
        .collect();
    actualizar(&e.activos, activos);

    let filas: Vec<FilaColaUi> = m
        .filas()
        .iter()
        .map(|f| FilaColaUi {
            tipo: f.tipo.codigo(),
            nombre: f.nombre.as_str().into(),
            peso: f.peso.as_str().into(),
            estado: f.estado.as_str().into(),
            marcada: f.marcada,
            en_grupo: f.en_grupo,
            abierta: f.abierta,
            accesible: f.accesible.as_str().into(),
        })
        .collect();
    actualizar(&e.filas, filas);
}

/// Deja `modelo` igual que `nuevas` tocando lo mínimo: el prefijo y el
/// sufijo comunes se quedan; del tramo de en medio se reescriben las filas
/// distintas y se insertan o quitan las que sobran o faltan.
pub fn actualizar<T: Clone + PartialEq + 'static>(modelo: &VecModel<T>, nuevas: Vec<T>) {
    let (viejo, nuevo) = (modelo.row_count(), nuevas.len());
    let igual = |i: usize, j: usize| modelo.row_data(i).as_ref() == nuevas.get(j);
    let mut p = 0;
    while p < viejo.min(nuevo) && igual(p, p) {
        p += 1;
    }
    let mut s = 0;
    while s < (viejo - p).min(nuevo - p) && igual(viejo - 1 - s, nuevo - 1 - s) {
        s += 1;
    }
    let (vm, nm) = (viejo - p - s, nuevo - p - s);
    if vm == 0 && nm == 0 {
        return;
    }
    if vm.max(nm) > MAX_CAMBIOS_SUELTOS {
        modelo.set_vec(nuevas);
        return;
    }
    let comun = vm.min(nm);
    for k in 0..comun {
        if !igual(p + k, p + k) {
            modelo.set_row_data(p + k, nuevas[p + k].clone());
        }
    }
    if nm > vm {
        for k in comun..nm {
            modelo.insert(p + k, nuevas[p + k].clone());
        }
    } else {
        for _ in comun..vm {
            modelo.remove(p + comun);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn comprobar(viejas: &[u32], nuevas: &[u32]) {
        let m = VecModel::from(viejas.to_vec());
        actualizar(&m, nuevas.to_vec());
        let v: Vec<u32> = m.iter().collect();
        assert_eq!(v, nuevas, "{viejas:?} → {nuevas:?}");
    }

    #[test]
    fn actualizar_por_diferencias_deja_la_lista_nueva() {
        comprobar(&[], &[1, 2, 3]);
        comprobar(&[1, 2, 3], &[]);
        comprobar(&[1, 2, 3], &[1, 2, 3]);
        comprobar(&[1, 2, 3], &[3, 1, 2]);
        comprobar(&[1, 2, 3, 4], &[1, 4]);
        comprobar(&[1, 4], &[1, 2, 3, 4]);
        comprobar(&[1, 2, 3], &[1, 9, 3]);
        comprobar(&[1, 1, 1], &[1, 1]);
        let mucho: Vec<u32> = (0..1000).collect();
        comprobar(&mucho, &[5]);
        comprobar(&[5], &mucho);
    }
}
