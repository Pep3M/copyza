// SPDX-License-Identifier: GPL-3.0-or-later

//! Copia en el servidor (fase8 §8): si el backend dice que origen y destino
//! están en un sistema de ficheros de red que copia por su cuenta (NFS 4.2,
//! SMB 2/3), el planificador pide la copia en el núcleo aunque haya que
//! verificar, la verifica igual, y si el backend degrada a flujo no lo
//! vuelve a pedir para esa pareja de volúmenes.

mod comun;

use std::sync::{Arc, Mutex};

use comun::*;
use copyza_core::pruebas::{BackendStd, SistemaStd};
use copyza_core::{Accion, CuerpoEvento, Evento, MotivoEstrategia, Motor, Resultado, Verificacion};
use copyza_io::{
    Backend, Capacidades, Estrategia, InfoVolumen, Lectura, Observador, PoolDeBuffers, Soporte,
    Trabajo,
};

/// Backend que dice si el servidor copia, anota lo que le piden y copia con
/// [`BackendStd`] (que degrada clonar y núcleo a flujo, como un servidor
/// sin copia propia).
struct BackendDeRed {
    interior: BackendStd,
    servidor: Soporte,
    pedidas: Mutex<Vec<Estrategia>>,
}

impl BackendDeRed {
    fn nuevo(clonar: Soporte, servidor: Soporte) -> Arc<Self> {
        Arc::new(Self {
            interior: BackendStd::nuevo().con_capacidades(Capacidades {
                clonar,
                en_nucleo: Soporte::Si,
                sin_cache: Soporte::No,
                huecos: Soporte::No,
            }),
            servidor,
            pedidas: Mutex::new(Vec::new()),
        })
    }
}

impl Backend for BackendDeRed {
    fn nombre(&self) -> &'static str {
        "de-red"
    }

    fn capacidades(&self, o: &InfoVolumen, d: &InfoVolumen) -> Capacidades {
        self.interior.capacidades(o, d)
    }

    fn copia_en_servidor(&self, _o: &InfoVolumen, _d: &InfoVolumen) -> Soporte {
        self.servidor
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

fn copiar(b: &Arc<BackendDeRed>) -> (Vec<Estrategia>, Vec<(Accion, MotivoEstrategia)>) {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
    arbol(&o);
    let antes = mapa(&o, false);
    let motor = Motor::con(b.clone(), Arc::new(SistemaStd::nuevo()));
    let op = opciones(&j);
    assert_ne!(op.verificacion, Verificacion::Ninguna);
    // Un hilo: el orden de las peticiones es el de los ficheros.
    let mut op = op;
    op.hilos = 1;
    let (ev, r) = ejecutar(motor.iniciar(peticion(&o, &d, op)).expect("inicia"));
    let inf = r.expect("informe");
    assert_eq!(inf.resultado, Resultado::Completada, "{:?}", inf.errores);
    assert_eq!(antes, mapa(&d.join("o"), false));
    let pedidas = b.pedidas.lock().expect("mutex").clone();
    (pedidas, estrategias(&ev))
}

#[test]
fn en_red_pide_la_copia_en_el_servidor_y_recuerda_si_no_la_hay() {
    let b = BackendDeRed::nuevo(Soporte::No, Soporte::Probar);
    let (pedidas, ev) = copiar(&b);
    assert_eq!(pedidas.first(), Some(&Estrategia::EnNucleo), "{pedidas:?}");
    // BackendStd degradó a flujo: lo que se planifica después ya no lo
    // pide (el planificador va por delante, así que pueden ser varios).
    assert!(pedidas.contains(&Estrategia::EnNucleo), "{pedidas:?}");
    assert_eq!(
        ev.first(),
        Some(&(Accion::EnNucleo, MotivoEstrategia::CopiaEnServidor))
    );
    assert!(
        ev.iter().skip(1).all(|(a, _)| *a == Accion::Flujo),
        "{ev:?}"
    );
}

#[test]
fn la_copia_en_el_servidor_va_antes_que_clonar() {
    // En un recurso de red el clonado casi nunca funciona (Samba sobre ext4,
    // un NAS sin reflink) y, si el servidor puede, la copia en el servidor
    // ya clona por su cuenta: se pide directamente.
    let b = BackendDeRed::nuevo(Soporte::Probar, Soporte::Probar);
    let (pedidas, ev) = copiar(&b);
    assert!(!pedidas.contains(&Estrategia::Clonar), "{pedidas:?}");
    assert_eq!(
        ev.first(),
        Some(&(Accion::EnNucleo, MotivoEstrategia::CopiaEnServidor))
    );
}

#[test]
fn sin_copia_en_el_servidor_se_verifica_con_flujo_propio() {
    let b = BackendDeRed::nuevo(Soporte::No, Soporte::No);
    let (pedidas, ev) = copiar(&b);
    assert!(
        pedidas
            .iter()
            .all(|e| matches!(e, Estrategia::Flujo { .. })),
        "{pedidas:?}"
    );
    assert!(
        !ev.iter()
            .any(|(_, m)| *m == MotivoEstrategia::CopiaEnServidor)
    );
}
