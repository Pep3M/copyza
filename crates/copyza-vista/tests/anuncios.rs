// SPDX-License-Identifier: GPL-3.0-or-later

//! Región viva (fase3 §7.K): se anuncian el fin, los errores nuevos
//! agrupados y los conflictos pendientes, y nunca el progreso.

mod comun;

use comun::{conflicto, error, estado, ev, fin, progreso, r};
use copyza_core::{CuerpoEvento, EstadoTarea, IdTarea, Operacion, Resultado};
use copyza_vista::anuncios::{AGRUPAR_MS, Anunciador};
use copyza_vista::{EstadoTareas, Idioma};

const ID: IdTarea = IdTarea(1);

struct Prueba {
    estado: EstadoTareas,
    anunciador: Anunciador,
    seq: u64,
    ahora: u64,
}

impl Prueba {
    fn nueva(idioma: Idioma) -> Self {
        let mut p = Self {
            estado: EstadoTareas::nuevo(),
            anunciador: Anunciador::nuevo(idioma),
            seq: 0,
            ahora: 0,
        };
        p.estado.anadir(ID);
        p.ev(CuerpoEvento::Inicio {
            id_tarea: "0000000000000001".to_owned(),
            operacion: Operacion::Copiar,
            origenes: vec![r("/home/ana/fotos")],
            destino: r("/media/USB"),
            reanudada: false,
            backend: "std".to_owned(),
            hilos: 4,
            diario: None,
            discos_origenes: Vec::new(),
            discos_destino: None,
        });
        p
    }

    /// Pliega un evento `ms` milisegundos después del anterior y devuelve
    /// lo que se anunciaría.
    fn tras(&mut self, ms: u64, cuerpo: CuerpoEvento) -> Option<String> {
        self.ahora += ms;
        self.ev(cuerpo)
    }

    fn ev(&mut self, cuerpo: CuerpoEvento) -> Option<String> {
        self.seq += 1;
        self.estado.plegar(ID, &ev(self.seq, self.ahora, cuerpo));
        self.anunciador
            .observar(&self.estado.instantanea(), self.ahora)
    }
}

#[test]
fn el_progreso_nunca_se_anuncia() {
    let mut p = Prueba::nueva(Idioma::Es);
    for i in 1..=50 {
        assert_eq!(p.tras(100, progreso(i * 10, 1000, 1000)), None);
    }
    assert_eq!(p.tras(100, estado(EstadoTarea::Pausada)), None);
    assert_eq!(p.tras(100, estado(EstadoTarea::EnCurso)), None);
}

#[test]
fn el_fin_se_anuncia_una_vez() {
    let mut p = Prueba::nueva(Idioma::Es);
    p.tras(100, progreso(500, 1000, 1000));
    assert_eq!(
        p.tras(100, fin()).as_deref(),
        Some("Copia a «USB»: completada.")
    );
    assert_eq!(p.tras(100, progreso(1000, 1000, 1000)), None);

    let mut p = Prueba::nueva(Idioma::En);
    assert_eq!(
        p.tras(100, fin()).as_deref(),
        Some("Copy to “USB”: completed.")
    );
}

#[test]
fn el_fin_con_errores_los_cuenta() {
    let mut p = Prueba::nueva(Idioma::En);
    p.tras(100, error(1));
    let mut f = fin();
    if let CuerpoEvento::Fin(i) = &mut f {
        i.resultado = Resultado::CompletadaConErrores;
    }
    assert_eq!(
        p.tras(100, f).as_deref(),
        Some("Copy to “USB”: completed with errors (1 error).")
    );
}

#[test]
fn los_errores_se_agrupan() {
    let mut p = Prueba::nueva(Idioma::Es);
    // El primero, enseguida.
    assert_eq!(
        p.tras(100, error(1)).as_deref(),
        Some("Copia a «USB»: 1 error nuevo.")
    );
    // Los siguientes, dentro de los 10 s, se juntan.
    for n in 2..=5 {
        assert_eq!(p.tras(500, error(n)), None);
    }
    // Pasado el plazo, la siguiente instantánea los dice juntos.
    assert_eq!(
        p.tras(AGRUPAR_MS, progreso(600, 1000, 1000)).as_deref(),
        Some("Copia a «USB»: 4 errores nuevos.")
    );
    assert_eq!(p.tras(100, progreso(700, 1000, 1000)), None);
}

#[test]
fn los_conflictos_se_anuncian_y_al_esperar_tambien() {
    let mut p = Prueba::nueva(Idioma::En);
    assert_eq!(
        p.tras(100, conflicto(1)).as_deref(),
        Some("Copy to “USB”: 1 conflict awaits your decision.")
    );
    assert_eq!(p.tras(100, conflicto(2)), None);
    assert_eq!(p.tras(100, conflicto(3)), None);
    // Al quedarse esperando decisiones se dice aunque no hayan pasado 10 s.
    assert_eq!(
        p.tras(100, estado(EstadoTarea::EsperandoDecisiones))
            .as_deref(),
        Some("Copy to “USB”: everything else is done; 3 conflicts await your decision.")
    );
    assert_eq!(p.tras(100, progreso(1000, 1000, 1000)), None);
}

#[test]
fn una_tarea_cerrada_se_olvida() {
    let mut p = Prueba::nueva(Idioma::Es);
    p.tras(100, fin());
    p.estado.quitar(ID);
    assert_eq!(
        p.anunciador.observar(&p.estado.instantanea(), p.ahora),
        None
    );
}
