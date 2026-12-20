// SPDX-License-Identifier: GPL-3.0-or-later

//! Estrategia forzada (`Opciones::estrategia`, §3.2 de
//! `docs/diseno/fase2.md`): el planificador la respeta salvo al mover en el
//! mismo volumen, y si no es posible copia con flujo propio y lo dice en el
//! evento `estrategia`.

mod comun;

use std::sync::{Arc, Mutex};

use comun::*;
use copyza_core::pruebas::{BackendStd, SistemaStd};
use copyza_core::{
    Accion, CuerpoEvento, EstrategiaPedida, Evento, MotivoEstrategia, Motor, Opciones, Operacion,
    OrdenFisico, Resultado, Sincronizacion,
};
use copyza_io::{
    Backend, Capacidades, Estrategia, InfoVolumen, Lectura, Observador, PoolDeBuffers, Soporte,
    Trabajo,
};

/// Backend que anuncia unas capacidades, anota la estrategia que le piden en
/// cada trabajo y copia con [`BackendStd`] (que degrada todo a flujo).
struct BackendQueAnota {
    interior: BackendStd,
    pedidas: Mutex<Vec<Estrategia>>,
}

impl BackendQueAnota {
    fn nuevo(clonar: Soporte, en_nucleo: Soporte) -> Arc<Self> {
        Arc::new(Self {
            interior: BackendStd::nuevo().con_capacidades(Capacidades {
                clonar,
                en_nucleo,
                sin_cache: Soporte::No,
                huecos: Soporte::No,
            }),
            pedidas: Mutex::new(Vec::new()),
        })
    }

    fn pedidas(&self) -> Vec<Estrategia> {
        self.pedidas.lock().expect("mutex").clone()
    }
}

impl Backend for BackendQueAnota {
    fn nombre(&self) -> &'static str {
        "que-anota"
    }

    fn capacidades(&self, o: &InfoVolumen, d: &InfoVolumen) -> Capacidades {
        self.interior.capacidades(o, d)
    }

    fn copiar_lote(&self, lote: &[Trabajo], buffers: &mut PoolDeBuffers, obs: &mut dyn Observador) {
        self.pedidas
            .lock()
            .expect("mutex")
            .extend(lote.iter().map(|t| t.estrategia));
        self.interior.copiar_lote(lote, buffers, obs);
    }

    fn leer_lote(&self, lote: &[Lectura], buffers: &mut PoolDeBuffers, obs: &mut dyn Observador) {
        self.interior.leer_lote(lote, buffers, obs);
    }
}

fn estrategias(eventos: &[Evento]) -> Vec<(Accion, MotivoEstrategia)> {
    eventos
        .iter()
        .filter_map(|e| match &e.cuerpo {
            CuerpoEvento::Estrategia { accion, motivo, .. } => Some((*accion, *motivo)),
            _ => None,
        })
        .collect()
}

/// Copia el árbol de prueba con la estrategia pedida y devuelve lo que se
/// pidió al backend y los eventos `estrategia`.
fn copiar(
    b: &Arc<BackendQueAnota>,
    pedida: EstrategiaPedida,
) -> (Vec<Estrategia>, Vec<(Accion, MotivoEstrategia)>) {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
    arbol(&o);
    let antes = mapa(&o, false);
    let motor = Motor::con(b.clone(), Arc::new(SistemaStd::nuevo()));
    let mut op = opciones(&j);
    op.estrategia = pedida;
    let (ev, r) = ejecutar(motor.iniciar(peticion(&o, &d, op)).expect("inicia"));
    let inf = r.expect("informe");
    assert_eq!(inf.resultado, Resultado::Completada, "{:?}", inf.errores);
    assert_eq!(antes, mapa(&d.join("o"), false));
    (b.pedidas(), estrategias(&ev))
}

#[test]
fn flujo_forzado_nunca_pide_clonar_ni_nucleo() {
    let b = BackendQueAnota::nuevo(Soporte::Si, Soporte::Si);
    let (pedidas, ev) = copiar(&b, EstrategiaPedida::Flujo);
    assert!(!pedidas.is_empty());
    assert!(
        pedidas
            .iter()
            .all(|e| matches!(e, Estrategia::Flujo { .. })),
        "{pedidas:?}"
    );
    assert_eq!(ev, vec![(Accion::Flujo, MotivoEstrategia::Forzada)]);
}

#[test]
fn auto_clona_si_se_puede() {
    let b = BackendQueAnota::nuevo(Soporte::Si, Soporte::Si);
    let (pedidas, ev) = copiar(&b, EstrategiaPedida::Auto);
    assert!(pedidas.contains(&Estrategia::Clonar), "{pedidas:?}");
    assert_eq!(
        ev.first(),
        Some(&(Accion::Clonar, MotivoEstrategia::ClonadoDisponible))
    );
}

#[test]
fn nucleo_forzado_con_verificacion() {
    let b = BackendQueAnota::nuevo(Soporte::Si, Soporte::Si);
    let (pedidas, ev) = copiar(&b, EstrategiaPedida::EnNucleo);
    assert!(
        pedidas.iter().all(|e| *e == Estrategia::EnNucleo),
        "{pedidas:?}"
    );
    assert_eq!(ev, vec![(Accion::EnNucleo, MotivoEstrategia::Forzada)]);
}

#[test]
fn clonar_forzado_sin_clonado_cae_a_flujo_y_lo_dice() {
    let b = BackendQueAnota::nuevo(Soporte::No, Soporte::Si);
    let (pedidas, ev) = copiar(&b, EstrategiaPedida::Clonar);
    assert!(
        pedidas
            .iter()
            .all(|e| matches!(e, Estrategia::Flujo { .. })),
        "{pedidas:?}"
    );
    assert_eq!(
        ev,
        vec![(Accion::Flujo, MotivoEstrategia::ForzadaNoPosible)]
    );
}

#[test]
fn nucleo_forzado_sin_nucleo_cae_a_flujo_y_lo_dice() {
    let b = BackendQueAnota::nuevo(Soporte::Si, Soporte::No);
    let (pedidas, ev) = copiar(&b, EstrategiaPedida::EnNucleo);
    assert!(
        pedidas
            .iter()
            .all(|e| matches!(e, Estrategia::Flujo { .. })),
        "{pedidas:?}"
    );
    assert_eq!(
        ev,
        vec![(Accion::Flujo, MotivoEstrategia::ForzadaNoPosible)]
    );
}

#[test]
fn clonar_forzado_que_el_backend_degrada_sigue_en_flujo() {
    // El backend anuncia «probar»: el primer clonado se degrada a flujo
    // (BackendStd no clona) y los siguientes van directos a flujo.
    let b = BackendQueAnota::nuevo(Soporte::Probar, Soporte::Si);
    let (pedidas, ev) = copiar(&b, EstrategiaPedida::Clonar);
    assert_eq!(pedidas.first(), Some(&Estrategia::Clonar));
    assert!(
        ev.contains(&(Accion::Flujo, MotivoEstrategia::ClonadoNoSoportado)),
        "{ev:?}"
    );
}

#[test]
fn clonar_forzado_entre_volumenes_cae_a_flujo() {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
    arbol(&o);
    std::fs::create_dir_all(&d).expect("d");
    let b = BackendQueAnota::nuevo(Soporte::Si, Soporte::Si);
    let sistema = SistemaStd::nuevo().con_volumen(&d, SistemaStd::volumen_generico(9_999));
    let motor = Motor::con(b.clone(), Arc::new(sistema));
    let mut op = opciones(&j);
    op.estrategia = EstrategiaPedida::Clonar;
    let (ev, r) = ejecutar(motor.iniciar(peticion(&o, &d, op)).expect("inicia"));
    let inf = r.expect("informe");
    assert_eq!(inf.resultado, Resultado::Completada, "{:?}", inf.errores);
    assert!(
        b.pedidas()
            .iter()
            .all(|e| matches!(e, Estrategia::Flujo { .. }))
    );
    assert_eq!(
        estrategias(&ev),
        vec![(Accion::Flujo, MotivoEstrategia::ForzadaNoPosible)]
    );
}

#[test]
fn mover_en_el_mismo_volumen_renombra_aunque_se_fuerce_flujo() {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
    arbol(&o);
    let antes = mapa(&o, false);
    let b = BackendQueAnota::nuevo(Soporte::Si, Soporte::Si);
    let motor = Motor::con(b.clone(), Arc::new(SistemaStd::nuevo()));
    let mut p = peticion(&o, &d, opciones(&j));
    p.operacion = Operacion::Mover;
    p.opciones.estrategia = EstrategiaPedida::Flujo;
    let (ev, r) = ejecutar(motor.iniciar(p).expect("inicia"));
    let inf = r.expect("informe");
    assert_eq!(inf.resultado, Resultado::Completada, "{:?}", inf.errores);
    assert!(inf.acciones.renombrados >= 24);
    assert!(b.pedidas().is_empty());
    assert_eq!(
        estrategias(&ev),
        vec![(Accion::Renombrar, MotivoEstrategia::MismoVolumen)]
    );
    assert_eq!(antes, mapa(&d.join("o"), false));
}

#[test]
fn opciones_nuevas_con_valores_por_defecto_y_en_json() {
    let o = Opciones::default();
    assert_eq!(o.estrategia, EstrategiaPedida::Auto);
    assert_eq!(o.orden_fisico, OrdenFisico::Auto);
    assert!(!o.discreto);
    assert_eq!(o.limite_bytes_s, None);
    // Un diario de antes de estas opciones se sigue leyendo (campos ausentes =
    // por defecto).
    let leidas: Opciones = serde_json::from_str("{}").expect("json");
    assert_eq!(leidas, o);
    let o = Opciones {
        estrategia: EstrategiaPedida::EnNucleo,
        orden_fisico: OrdenFisico::No,
        discreto: true,
        limite_bytes_s: Some(1 << 20),
        sincronizacion: Sincronizacion::Agrupada,
        ..Opciones::default()
    };
    let json = serde_json::to_value(&o).expect("json");
    assert_eq!(json["estrategia"], "en_nucleo");
    assert_eq!(json["orden_fisico"], "no");
    assert_eq!(json["discreto"], true);
    assert_eq!(json["limite_bytes_s"], 1 << 20);
    assert_eq!(serde_json::from_value::<Opciones>(json).expect("json"), o);
}
