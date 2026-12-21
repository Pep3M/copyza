// SPDX-License-Identifier: GPL-3.0-or-later

//! Trampas en el destino que pueden hacer que el motor tome el origen por su
//! propia copia (§6 de `docs/diseno/fase1.md`): enlaces simbólicos en el
//! destino que apuntan al origen, enlaces duros y orígenes repetidos. Al
//! mover es donde duele: si el motor cree que el destino ya tiene el fichero
//! y borra el origen, el dato se pierde.
//!
//! Propiedad: tras la operación, el contenido de cada fichero del origen se
//! puede leer en el origen o en el destino (siguiendo enlaces).

#![cfg(unix)]

mod apoyo_integridad;

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use apoyo_integridad::*;
use copyza_core::{
    Destino, ErrorMotor, Etapa, Informe, Motor, Operacion, Resolucion, Resultado, TipoError,
    Verificacion, es_temporal,
};
use copyza_io::{
    EntradaCarpeta, ErrorIo, EstadoEntrada, IdentidadCarpeta, InfoVolumen, InformeMetadatos,
    OpcionesMetadatos, Reemplazo, SincronizacionVolumen, SistemaFicheros,
};

/// El contenido `contenido` se puede leer en `o/rel`, en `d/rel` o (por
/// «conservar ambos») en `d/<rel con «(n)»>`.
fn legible(o: &Path, d: &Path, rel: &str, contenido: &[u8]) -> bool {
    let en = |p: &Path| fs::read(p).is_ok_and(|c| c == contenido);
    let rel = Path::new(rel);
    let alternativos = (1..4).map(|n| {
        let nombre = copyza_core::nombre_alternativo(rel.file_name().unwrap_or_default(), n);
        d.join(rel.with_file_name(nombre))
    });
    en(&o.join(rel)) || en(&d.join(rel)) || alternativos.into_iter().any(|p| en(&p))
}

fn ejecutar_en(operacion: Operacion, o: &Path, d: &Path, j: &Path, si_difieren: Resolucion) {
    let mut op = opciones(j);
    op.conflictos.si_difieren = si_difieren;
    if let Ok(t) = Motor::nuevo().iniciar(peticion(operacion, o, d, op)) {
        let (_, r) = ejecutar(t);
        let _ = r;
    }
}

const RESOLUCIONES: [Resolucion; 4] = [
    Resolucion::Saltar,
    Resolucion::Reemplazar,
    Resolucion::ReemplazarSiMasNuevo,
    Resolucion::ConservarAmbos,
];

/// En el destino ya hay `d/o/f.txt` como enlace simbólico a `o/f.txt`.
#[test]
fn fichero_del_destino_es_un_enlace_al_origen() {
    for operacion in [Operacion::Copiar, Operacion::Mover] {
        for res in RESOLUCIONES {
            let t = tempfile::tempdir().expect("tmp");
            let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
            escribir(&o.join("f.txt"), b"unico ejemplar");
            escribir(&o.join("otro.txt"), b"otro");
            fs::create_dir_all(d.join("o")).expect("d/o");
            symlink(o.join("f.txt"), d.join("o/f.txt")).expect("enlace");
            ejecutar_en(operacion, &o, &d, &j, res);
            assert!(
                legible(&o, &d.join("o"), "f.txt", b"unico ejemplar"),
                "{operacion:?} {res:?}: PERDIDO f.txt (el destino era un enlace al origen)"
            );
            assert!(legible(&o, &d.join("o"), "otro.txt", b"otro"));
            assert!(temporales(&d).is_empty());
        }
    }
}

/// En el destino ya hay `d/o/sub` como enlace simbólico a la carpeta
/// `o/sub`: escribir en `d/o/sub/x` es escribir en el origen.
#[test]
fn carpeta_del_destino_es_un_enlace_al_origen() {
    for operacion in [Operacion::Copiar, Operacion::Mover] {
        for res in RESOLUCIONES {
            let t = tempfile::tempdir().expect("tmp");
            let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
            escribir(&o.join("sub/a.txt"), b"aaa");
            escribir(&o.join("sub/b.bin"), &datos(300_000, 3));
            escribir(&o.join("raiz.txt"), b"raiz");
            fs::create_dir_all(d.join("o")).expect("d/o");
            symlink(o.join("sub"), d.join("o/sub")).expect("enlace");
            ejecutar_en(operacion, &o, &d, &j, res);
            let caso = format!("{operacion:?} {res:?}");
            assert!(
                legible(&o, &d.join("o"), "sub/a.txt", b"aaa"),
                "{caso}: PERDIDO sub/a.txt"
            );
            assert!(
                legible(&o, &d.join("o"), "sub/b.bin", &datos(300_000, 3)),
                "{caso}: PERDIDO sub/b.bin"
            );
            assert!(legible(&o, &d.join("o"), "raiz.txt", b"raiz"), "{caso}");
            // Y nada a medias en el origen a través del enlace.
            assert!(temporales(&o).is_empty(), "{caso}: temporales en el origen");
        }
    }
}

/// En el destino ya hay `d/o/sub` como enlace simbólico a una carpeta
/// ajena `x`: nada se puede escribir fuera del destino a través del enlace.
#[test]
fn carpeta_del_destino_es_un_enlace_a_otra_parte() {
    for operacion in [Operacion::Copiar, Operacion::Mover] {
        for res in RESOLUCIONES {
            let t = tempfile::tempdir().expect("tmp");
            let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
            let x = t.path().join("x");
            escribir(&o.join("sub/a.txt"), b"nuevo");
            escribir(&x.join("a.txt"), b"ajeno");
            fs::create_dir_all(d.join("o")).expect("d/o");
            symlink(&x, d.join("o/sub")).expect("enlace");
            ejecutar_en(operacion, &o, &d, &j, res);
            let caso = format!("{operacion:?} {res:?}");
            let ajena: Vec<_> = fs::read_dir(&x)
                .expect("x")
                .map(|e| e.expect("e").file_name())
                .collect();
            assert_eq!(ajena, ["a.txt"], "{caso}: se escribió en la carpeta ajena");
            assert_eq!(
                fs::read(x.join("a.txt")).expect("x/a.txt"),
                b"ajeno",
                "{caso}: se sobrescribió un fichero ajeno a través del enlace"
            );
            assert!(
                legible(&o, &d.join("o"), "sub/a.txt", b"nuevo"),
                "{caso}: PERDIDO"
            );
        }
    }
}

/// La carpeta de destino entera es un enlace simbólico al origen
/// (`d/o` → `o`): el motor lo tiene que rechazar o no tocar nada.
#[test]
fn raiz_del_destino_es_un_enlace_al_origen() {
    for operacion in [Operacion::Copiar, Operacion::Mover] {
        let t = tempfile::tempdir().expect("tmp");
        let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
        escribir(&o.join("f.txt"), b"unico");
        fs::create_dir_all(&d).expect("d");
        symlink(&o, d.join("o")).expect("enlace");
        ejecutar_en(operacion, &o, &d, &j, Resolucion::Reemplazar);
        assert_eq!(
            fs::read(o.join("f.txt")).ok().as_deref(),
            Some(&b"unico"[..]),
            "{operacion:?}"
        );
    }
}

/// Mover una carpeta a la carpeta que ya la contiene (`mv a/o a`): origen y
/// destino son lo mismo.
#[test]
fn mover_a_su_propia_carpeta() {
    let t = tempfile::tempdir().expect("tmp");
    let (o, j) = (t.path().join("o"), t.path().join("j"));
    escribir(&o.join("f.txt"), b"no me pierdas");
    for operacion in [Operacion::Copiar, Operacion::Mover] {
        ejecutar_en(operacion, &o, t.path(), &j, Resolucion::Reemplazar);
        assert_eq!(
            fs::read(o.join("f.txt")).ok().as_deref(),
            Some(&b"no me pierdas"[..]),
            "{operacion:?}"
        );
    }
}

/// En el destino ya hay un enlace duro al mismo fichero del origen. Al
/// mover, el dato sigue (el destino es el mismo inodo); al copiar, nada se
/// trunca a cero por escribir sobre el propio origen.
#[test]
fn fichero_del_destino_es_un_enlace_duro_al_origen() {
    for operacion in [Operacion::Copiar, Operacion::Mover] {
        for res in RESOLUCIONES {
            let t = tempfile::tempdir().expect("tmp");
            let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
            let contenido = datos(200_000, 9);
            escribir(&o.join("f.bin"), &contenido);
            fs::create_dir_all(d.join("o")).expect("d/o");
            fs::hard_link(o.join("f.bin"), d.join("o/f.bin")).expect("enlace duro");
            ejecutar_en(operacion, &o, &d, &j, res);
            assert!(
                legible(&o, &d.join("o"), "f.bin", &contenido),
                "{operacion:?} {res:?}: PERDIDO f.bin"
            );
            assert!(temporales(&d).is_empty());
        }
    }
}

fn ejecutar_informe(
    operacion: Operacion,
    o: &Path,
    d: &Path,
    j: &Path,
    si_difieren: Resolucion,
) -> Informe {
    let mut op = opciones(j);
    op.conflictos.si_difieren = si_difieren;
    let t = Motor::nuevo()
        .iniciar(peticion(operacion, o, d, op))
        .expect("inicia");
    ejecutar(t).1.expect("informe")
}

/// `d/o/sub` es un enlace a una carpeta ajena `x` y se pide reemplazar: la
/// carpeta se omite con todo su contenido (también lo que hay más abajo), se
/// informa de cada cosa y, al mover, su origen se queda donde estaba. Lo de
/// fuera de esa carpeta se copia o se mueve con normalidad.
#[test]
fn enlace_a_carpeta_ajena_con_reemplazar_omite_su_contenido() {
    for operacion in [Operacion::Copiar, Operacion::Mover] {
        let t = tempfile::tempdir().expect("tmp");
        let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
        let x = t.path().join("x");
        escribir(&o.join("sub/a.txt"), b"nuevo");
        escribir(&o.join("sub/hondo/b.txt"), b"hondo");
        fs::create_dir_all(o.join("sub/vacia")).expect("vacia");
        escribir(&o.join("raiz.txt"), b"raiz");
        escribir(&x.join("a.txt"), b"ajeno");
        fs::create_dir_all(d.join("o")).expect("d/o");
        symlink(&x, d.join("o/sub")).expect("enlace");
        let inf = ejecutar_informe(operacion, &o, &d, &j, Resolucion::Reemplazar);
        let caso = format!("{operacion:?}");
        assert_eq!(inf.resultado, Resultado::CompletadaConErrores, "{caso}");
        // La carpeta ajena, intacta y sin nada nuevo (ni temporales).
        let ajena: Vec<_> = fs::read_dir(&x)
            .expect("x")
            .map(|e| e.expect("e").file_name())
            .collect();
        assert_eq!(ajena, ["a.txt"], "{caso}");
        assert_eq!(
            fs::read(x.join("a.txt")).expect("x/a.txt"),
            b"ajeno",
            "{caso}"
        );
        // El subárbol entero sigue en el origen (también al mover).
        assert_eq!(
            fs::read(o.join("sub/a.txt")).expect("a"),
            b"nuevo",
            "{caso}"
        );
        assert_eq!(
            fs::read(o.join("sub/hondo/b.txt")).expect("b"),
            b"hondo",
            "{caso}"
        );
        assert!(o.join("sub/vacia").is_dir(), "{caso}");
        // Lo de fuera, en el destino.
        assert_eq!(
            fs::read(d.join("o/raiz.txt")).expect("raiz"),
            b"raiz",
            "{caso}"
        );
        assert_eq!(
            o.join("raiz.txt").exists(),
            operacion == Operacion::Copiar,
            "{caso}"
        );
        // El enlace sigue siendo un enlace.
        assert!(
            fs::symlink_metadata(d.join("o/sub"))
                .expect("enlace")
                .file_type()
                .is_symlink(),
            "{caso}"
        );
        // Se informa de la carpeta y de cada fichero omitido.
        let con = |nombre: &str| {
            inf.errores.iter().any(|e| {
                e.ruta.0.ends_with(nombre)
                    && e.etapa == Etapa::Plan
                    && e.tipo == TipoError::YaExiste
            })
        };
        assert!(con("sub"), "{caso}: {:?}", inf.errores);
        assert!(con("sub/a.txt"), "{caso}: {:?}", inf.errores);
        assert!(con("sub/hondo/b.txt"), "{caso}: {:?}", inf.errores);
        assert!(temporales(&d).is_empty(), "{caso}");
        assert!(temporales(&x).is_empty(), "{caso}");
    }
}

/// Copiar o mover una carpeta dentro de sí misma (`cp a a/b`, `cp a a`) se
/// rechaza en las comprobaciones previas, sin crear nada.
#[test]
fn copiar_una_carpeta_dentro_de_si_misma() {
    for operacion in [Operacion::Copiar, Operacion::Mover] {
        for sufijo in ["b", "", "b/c"] {
            let t = tempfile::tempdir().expect("tmp");
            let (a, j) = (t.path().join("a"), t.path().join("j"));
            escribir(&a.join("f.txt"), b"f");
            let antes = arbol(&a);
            let destino = if sufijo.is_empty() {
                a.clone()
            } else {
                a.join(sufijo)
            };
            let r = Motor::nuevo().iniciar(peticion(operacion, &a, &destino, opciones(&j)));
            let caso = format!("{operacion:?} a → a/{sufijo}");
            assert!(
                matches!(
                    r,
                    Err(ErrorMotor::DestinoDentroDeOrigen { .. } | ErrorMotor::PeticionInvalida(_))
                ),
                "{caso}: {:?}",
                r.err()
            );
            assert_eq!(arbol(&a), antes, "{caso}: se tocó el origen");
        }
        // También a través de un enlace: `d` apunta a `a/sub`.
        let t = tempfile::tempdir().expect("tmp");
        let (a, j) = (t.path().join("a"), t.path().join("j"));
        escribir(&a.join("sub/f.txt"), b"f");
        let d = t.path().join("d");
        symlink(a.join("sub"), &d).expect("enlace");
        let antes = arbol(&a);
        let r = Motor::nuevo().iniciar(peticion(operacion, &a, &d, opciones(&j)));
        assert!(
            matches!(r, Err(ErrorMotor::DestinoDentroDeOrigen { .. })),
            "{operacion:?} por enlace: {:?}",
            r.err()
        );
        assert_eq!(arbol(&a), antes, "{operacion:?} por enlace");
    }
}

/// Al mover, si el destino resulta ser el mismo fichero que el origen (un
/// enlace duro), el origen no se borra: se informa y se queda.
#[test]
fn mover_no_borra_el_origen_si_el_destino_es_el_mismo_fichero() {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
    escribir(&o.join("f.bin"), &datos(50_000, 2));
    fs::create_dir_all(d.join("o")).expect("d/o");
    fs::hard_link(o.join("f.bin"), d.join("o/f.bin")).expect("enlace duro");
    let inf = ejecutar_informe(Operacion::Mover, &o, &d, &j, Resolucion::Saltar);
    assert_eq!(fs::read(o.join("f.bin")).expect("origen"), datos(50_000, 2));
    assert!(
        inf.errores
            .iter()
            .any(|e| e.etapa == Etapa::BorradoOrigen && e.causa.contains("mismo fichero")),
        "{:?}",
        inf.errores
    );
}

/// Un destino que es un enlace a la carpeta de origen con `Destino::Ruta`
/// tampoco hace nada.
#[test]
fn destino_ruta_que_es_un_enlace_al_origen() {
    for operacion in [Operacion::Copiar, Operacion::Mover] {
        let t = tempfile::tempdir().expect("tmp");
        let (o, j) = (t.path().join("o"), t.path().join("j"));
        escribir(&o.join("f.txt"), b"unico");
        let d = t.path().join("d");
        symlink(&o, &d).expect("enlace");
        let mut p = peticion(operacion, &o, &d, opciones(&j));
        p.destino = Destino::Ruta(d.clone());
        if let Ok(tarea) = Motor::nuevo().iniciar(p) {
            let _ = ejecutar(tarea);
        }
        assert_eq!(
            fs::read(o.join("f.txt")).ok().as_deref(),
            Some(&b"unico"[..]),
            "{operacion:?}"
        );
    }
}

/// Sistema nativo que, la primera vez que el verificador mira un temporal de
/// `hondo` o va a renombrarlo, cambia la carpeta intermedia `sub` (ya
/// comprobada y recordada) por un enlace a una carpeta ajena con otra
/// `hondo` dentro. No sabe renombrar por descriptor de carpeta (como
/// Windows): el verificador tiene que comprobar la ruta.
struct Cambiazo {
    interior: Arc<dyn SistemaFicheros>,
    sub: PathBuf,
    ajena: PathBuf,
    hecho: AtomicBool,
}

impl Cambiazo {
    fn cambiar_si_toca(&self, temporal: &Path) {
        if temporal.parent() == Some(&self.sub.join("hondo"))
            && temporal.file_name().is_some_and(es_temporal)
            && !self.hecho.swap(true, Ordering::SeqCst)
        {
            let real = self.sub.with_file_name("sub-real");
            fs::rename(&self.sub, real).expect("apartar sub");
            symlink(&self.ajena, &self.sub).expect("enlace");
        }
    }
}

impl SistemaFicheros for Cambiazo {
    fn estado(&self, ruta: &Path) -> Result<EstadoEntrada, ErrorIo> {
        let r = self.interior.estado(ruta);
        self.cambiar_si_toca(ruta);
        r
    }
    fn renombrar_en_carpeta(
        &self,
        de: &Path,
        _a: &Path,
        _carpeta: IdentidadCarpeta,
        _r: Reemplazo,
    ) -> Result<bool, ErrorIo> {
        self.cambiar_si_toca(de);
        Ok(false)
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

/// Una carpeta intermedia del destino que ya se comprobó (y se recuerda)
/// pasa a ser un enlace a una carpeta ajena a mitad de la copia: nada se
/// renombra ni se escribe dentro de la ajena (§6.3; la carpeta recordada no
/// se da por buena sin mirarla). Solo al copiar: al mover en el mismo volumen
/// se renombra sin temporales.
#[test]
fn carpeta_intermedia_cambiada_por_un_enlace_a_mitad_de_copia() {
    {
        let operacion = Operacion::Copiar;
        let t = tempfile::tempdir().expect("tmp");
        let (o, d, j) = (t.path().join("o"), t.path().join("d"), t.path().join("j"));
        let ajena = t.path().join("x");
        let nombres: Vec<String> = (0..6).map(|i| format!("f{i}.txt")).collect();
        for n in &nombres {
            escribir(&o.join("sub/hondo").join(n), n.as_bytes());
        }
        escribir(&ajena.join("hondo/ajeno.txt"), b"ajeno");
        let sistema = Arc::new(Cambiazo {
            interior: copyza_io::sistema_por_defecto(),
            sub: d.join("o/sub"),
            ajena: ajena.clone(),
            hecho: AtomicBool::new(false),
        });
        let mut op = opciones(&j);
        // Sin releer: el verificador mira (o no, si el backend ya lo sabe)
        // el tamaño del temporal y después lo renombra; el cambio se hace en
        // lo primero que llegue.
        op.verificacion = Verificacion::Ninguna;
        let motor = Motor::con(copyza_io::backend_por_defecto(), sistema.clone());
        let t_ = motor
            .iniciar(peticion(operacion, &o, &d, op))
            .expect("inicia");
        let (_, inf) = ejecutar(t_);
        let inf = inf.expect("informe");
        let caso = format!("{operacion:?}");
        assert!(
            sistema.hecho.load(Ordering::SeqCst),
            "{caso}: no hubo cambio"
        );
        let en_ajena: Vec<_> = fs::read_dir(ajena.join("hondo"))
            .expect("x/hondo")
            .map(|e| e.expect("e").file_name())
            .collect();
        assert_eq!(en_ajena, ["ajeno.txt"], "{caso}: se escribió en la ajena");
        assert_eq!(
            fs::read(ajena.join("hondo/ajeno.txt")).expect("ajeno"),
            b"ajeno"
        );
        assert!(
            inf.errores
                .iter()
                .any(|e| e.causa.contains("no una carpeta")),
            "{caso}: {:?}",
            inf.errores
        );
        // Cada fichero sigue en el origen o en la carpeta de verdad.
        let real = d.join("o/sub-real/hondo");
        for n in &nombres {
            let en = |p: &Path| fs::read(p).is_ok_and(|c| c == n.as_bytes());
            assert!(
                en(&o.join("sub/hondo").join(n)) || en(&real.join(n)),
                "{caso}: PERDIDO {n}"
            );
        }
    }
}
