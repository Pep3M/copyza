// SPDX-License-Identifier: GPL-3.0-or-later

//! Renombrado del temporal por descriptor de carpeta (§6.3 de
//! `docs/diseno/fase1.md`; «Renombrar por descriptor de carpeta» en
//! `docs/investigacion/07-camino-por-fichero.md`): la carpeta de destino se
//! cambia por un enlace a una carpeta ajena **entre** que el verificador la
//! abre y el renombrado. Nada llega a la ajena y cada fichero queda en la
//! carpeta de verdad.
//!
//! En un binario de test propio (y no en `integridad_trampas.rs`): la caché
//! de carpetas abiertas de copyza-io se vacía cuando cualquier hilo del
//! proceso renombra una carpeta, y los tests de mover de las trampas lo
//! hacen en paralelo. Aquí el verificador conserva la carpeta que abrió y el
//! resultado no depende del orden de los tests.

#![cfg(any(target_os = "linux", target_os = "macos"))]

mod apoyo_integridad;

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use apoyo_integridad::*;
use copyza_core::{Motor, Operacion, Verificacion, es_temporal};
use copyza_io::{
    EntradaCarpeta, ErrorIo, EstadoEntrada, IdentidadCarpeta, InfoVolumen, InformeMetadatos,
    OpcionesMetadatos, Reemplazo, SincronizacionVolumen, SistemaFicheros,
};

/// Sistema nativo que, al renombrar el último temporal de `hondo`, aparta
/// la carpeta y deja en su ruta un enlace a una carpeta ajena justo antes de
/// pasarle el renombrado al sistema nativo. Para entonces el verificador ya
/// tiene la carpeta abierta (la abrió con el primer renombrado).
struct CambiazoTrasAbrir {
    interior: Arc<dyn SistemaFicheros>,
    hondo: PathBuf,
    ajena: PathBuf,
    /// En cuál de los renombrados de `hondo` se hace el cambio.
    en: usize,
    vistos: AtomicUsize,
    hecho: AtomicBool,
    /// Lo que devolvió el sistema nativo después del cambio.
    tras_cambio: Mutex<Vec<(PathBuf, Result<bool, String>)>>,
}

impl SistemaFicheros for CambiazoTrasAbrir {
    fn renombrar_en_carpeta(
        &self,
        de: &Path,
        a: &Path,
        carpeta: IdentidadCarpeta,
        r: Reemplazo,
    ) -> Result<bool, ErrorIo> {
        let de_hondo = de.parent() == Some(&self.hondo) && de.file_name().is_some_and(es_temporal);
        if de_hondo && self.vistos.fetch_add(1, Ordering::SeqCst) + 1 == self.en {
            fs::rename(&self.hondo, self.hondo.with_file_name("hondo-real")).expect("apartar");
            symlink(&self.ajena, &self.hondo).expect("enlace");
            self.hecho.store(true, Ordering::SeqCst);
        }
        let resultado = self.interior.renombrar_en_carpeta(de, a, carpeta, r);
        if de_hondo && self.hecho.load(Ordering::SeqCst) {
            self.tras_cambio.lock().expect("cerrojo").push((
                a.to_path_buf(),
                resultado.as_ref().map(|h| *h).map_err(ToString::to_string),
            ));
        }
        resultado
    }
    fn estado(&self, ruta: &Path) -> Result<EstadoEntrada, ErrorIo> {
        self.interior.estado(ruta)
    }
    fn listar(&self, c: &Path) -> Result<Vec<EntradaCarpeta>, ErrorIo> {
        self.interior.listar(c)
    }
    fn volumen(&self, r: &Path) -> Result<InfoVolumen, ErrorIo> {
        self.interior.volumen(r)
    }
    fn crear_carpeta(&self, r: &Path) -> Result<(), ErrorIo> {
        self.interior.crear_carpeta(r)
    }
    fn leer_enlace(&self, r: &Path) -> Result<PathBuf, ErrorIo> {
        self.interior.leer_enlace(r)
    }
    fn crear_enlace(&self, o: &Path, r: &Path, c: bool) -> Result<(), ErrorIo> {
        self.interior.crear_enlace(o, r, c)
    }
    fn renombrar(&self, de: &Path, a: &Path, r: Reemplazo) -> Result<(), ErrorIo> {
        self.interior.renombrar(de, a, r)
    }
    fn borrar_fichero(&self, r: &Path) -> Result<(), ErrorIo> {
        self.interior.borrar_fichero(r)
    }
    fn borrar_carpeta_vacia(&self, r: &Path) -> Result<(), ErrorIo> {
        self.interior.borrar_carpeta_vacia(r)
    }
    fn sincronizar_carpeta(&self, c: &Path) -> Result<(), ErrorIo> {
        self.interior.sincronizar_carpeta(c)
    }
    fn copiar_metadatos(
        &self,
        o: &Path,
        d: &Path,
        op: &OpcionesMetadatos,
    ) -> Result<InformeMetadatos, ErrorIo> {
        self.interior.copiar_metadatos(o, d, op)
    }
    fn sincronizacion_volumen(&self, r: &Path) -> SincronizacionVolumen {
        self.interior.sincronizacion_volumen(r)
    }
    fn sincronizar_volumen(&self, r: &Path) -> Result<(), ErrorIo> {
        self.interior.sincronizar_volumen(r)
    }
    fn sincronizar_fichero(&self, r: &Path) -> Result<(), ErrorIo> {
        self.interior.sincronizar_fichero(r)
    }
}

/// La carpeta de destino `hondo` (ya comprobada y abierta por el
/// verificador) pasa a ser un enlace a una carpeta ajena justo antes de
/// renombrar su último fichero: ese fichero se renombra en la carpeta de
/// verdad, nada se escribe ni se renombra en la ajena y no se pierde nada.
#[test]
fn carpeta_cambiada_por_un_enlace_entre_abrirla_y_renombrar() {
    for verificacion in [Verificacion::Ninguna, Verificacion::Normal] {
        let caso = format!("{verificacion:?}");
        let t = tempfile::tempdir().expect("tmp");
        let base = fs::canonicalize(t.path()).expect("canónica");
        let (o, d, j) = (base.join("o"), base.join("d"), base.join("j"));
        let ajena = base.join("x");
        let nombres: Vec<String> = (0..6).map(|i| format!("f{i}.txt")).collect();
        for n in &nombres {
            escribir(&o.join("sub/hondo").join(n), n.as_bytes());
        }
        escribir(&ajena.join("ajeno.txt"), b"ajeno");
        let hondo = d.join("o/sub/hondo");
        let sistema = Arc::new(CambiazoTrasAbrir {
            interior: copyza_io::sistema_por_defecto(),
            hondo: hondo.clone(),
            ajena: ajena.clone(),
            en: nombres.len(),
            vistos: AtomicUsize::new(0),
            hecho: AtomicBool::new(false),
            tras_cambio: Mutex::new(Vec::new()),
        });
        let mut op = opciones(&j);
        op.verificacion = verificacion;
        // Un solo verificador: el que abrió la carpeta es el que renombra.
        op.hilos_verificacion = 1;
        let motor = Motor::con(copyza_io::backend_por_defecto(), sistema.clone());
        let tarea = motor
            .iniciar(peticion(Operacion::Copiar, &o, &d, op))
            .expect("inicia");
        let (_, inf) = ejecutar(tarea);
        let inf = inf.expect("informe");
        assert!(
            sistema.hecho.load(Ordering::SeqCst),
            "{caso}: no hubo cambio"
        );
        let tras = sistema.tras_cambio.lock().expect("cerrojo").clone();
        assert_eq!(tras.len(), 1, "{caso}: {tras:?}");
        assert_eq!(
            tras[0].1,
            Ok(true),
            "{caso}: el último se renombra sobre la carpeta abierta"
        );
        let en_ajena: Vec<_> = fs::read_dir(&ajena)
            .expect("x")
            .map(|e| e.expect("e").file_name())
            .collect();
        assert_eq!(en_ajena, ["ajeno.txt"], "{caso}: se escribió en la ajena");
        assert_eq!(fs::read(ajena.join("ajeno.txt")).expect("ajeno"), b"ajeno");
        let real = hondo.with_file_name("hondo-real");
        for n in &nombres {
            assert_eq!(
                fs::read(real.join(n)).ok().as_deref(),
                Some(n.as_bytes()),
                "{caso}: {n} no está en la carpeta de verdad ({:?})",
                inf.errores
            );
        }
        assert!(temporales(&real).is_empty(), "{caso}: quedan temporales");
    }
}
