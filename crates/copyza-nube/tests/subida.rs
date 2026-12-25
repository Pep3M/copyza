// SPDX-License-Identifier: GPL-3.0-or-later

//! La subida contra el S3 falso de `comun`: entera y por partes, con la
//! firma y las sumas comprobadas por el servidor, reanudación por parte
//! desde el diario, objetos que ya existen y credenciales que no salen.

mod comun;

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use comun::{S3Falso, SECRETO};
use copyza_nube::subida::VerificacionNube;
use copyza_nube::{Cliente, DestinoS3, EventoNube, InformeNube, OpcionesSubida, subir};

const PARTE: u64 = 64 << 10;

fn datos(n: usize, semilla: u8) -> Vec<u8> {
    (0..n)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(semilla))
        .collect()
}

struct Prueba {
    _dir: tempfile::TempDir,
    raiz: PathBuf,
    s3: S3Falso,
}

impl Prueba {
    fn nueva() -> Self {
        let dir = tempfile::tempdir().expect("temporal");
        let raiz = dir.path().to_path_buf();
        Self {
            _dir: dir,
            raiz,
            s3: S3Falso::nuevo(),
        }
    }

    fn escribir(&self, rel: &str, d: &[u8]) -> PathBuf {
        let p = self.raiz.join(rel);
        std::fs::create_dir_all(p.parent().expect("madre")).expect("carpeta");
        std::fs::write(&p, d).expect("escribir");
        p
    }

    fn cliente(&self) -> Cliente {
        let mut c = Cliente::nuevo(self.s3.configuracion()).expect("cliente");
        c.reintentos = 1;
        c.espera = std::time::Duration::from_millis(1);
        c
    }

    fn subir(
        &self,
        origenes: &[&Path],
        destino: &str,
        reemplazar: bool,
    ) -> (InformeNube, Vec<EventoNube>) {
        let mut eventos = Vec::new();
        let origenes: Vec<PathBuf> = origenes.iter().map(|p| p.to_path_buf()).collect();
        let i = subir(
            &self.cliente(),
            &origenes,
            &DestinoS3::leer(destino).expect("destino"),
            &OpcionesSubida {
                tam_parte: PARTE,
                reemplazar,
                diario: self.raiz.join("diarios/nube.redb"),
            },
            &mut |e| eventos.push(e.clone()),
            &AtomicBool::new(false),
        )
        .expect("subir");
        (i, eventos)
    }
}

#[test]
fn sube_una_carpeta_entera_y_por_partes() {
    let p = Prueba::nueva();
    let pequeno = datos(1000, 1);
    let grande = datos(PARTE as usize * 3 + 123, 2);
    p.escribir("Fotos/a.jpg", &pequeno);
    p.escribir("Fotos/sub dir/ñandú+grande.raw", &grande);
    p.escribir("Fotos/vacio", b"");
    let (i, ev) = p.subir(&[&p.raiz.join("Fotos")], "s3://cubo/copias/", false);
    assert!(i.errores.is_empty(), "{:?}", i.errores);
    assert_eq!(i.subidos, 3);
    assert_eq!(i.sin_suma, 0);
    assert_eq!(p.s3.objeto("cubo/copias/Fotos/a.jpg"), Some(pequeno));
    assert_eq!(
        p.s3.objeto("cubo/copias/Fotos/sub dir/ñandú+grande.raw"),
        Some(grande)
    );
    assert_eq!(p.s3.objeto("cubo/copias/Fotos/vacio"), Some(Vec::new()));
    assert_eq!(p.s3.con(|e| (e.partes_subidas, e.firmas_malas)), (4, 0));
    assert!(ev.iter().any(|e| matches!(
        e,
        EventoNube::Subido {
            verificacion: VerificacionNube::Sha256,
            ..
        }
    )));

    // Otra vez: nada cambió, nada se sube.
    let antes = p.s3.con(|e| (e.puts, e.partes_subidas));
    let (i, _) = p.subir(&[&p.raiz.join("Fotos")], "s3://cubo/copias/", false);
    assert_eq!((i.subidos, i.ya_estaban), (0, 3));
    assert_eq!(p.s3.con(|e| (e.puts, e.partes_subidas)), antes);
}

#[test]
fn un_fichero_como_objeto() {
    let p = Prueba::nueva();
    let f = p.escribir("informe.pdf", b"pdf");
    let (i, _) = p.subir(&[&f], "s3://cubo/2026/informe-final.pdf", false);
    assert_eq!(i.subidos, 1);
    assert_eq!(
        p.s3.objeto("cubo/2026/informe-final.pdf"),
        Some(b"pdf".to_vec())
    );
}

#[test]
fn reanuda_por_la_parte_que_falta() {
    let p = Prueba::nueva();
    let grande = datos(PARTE as usize * 4 + 7, 3);
    let f = p.escribir("disco.img", &grande);
    // La tercera parte falla siempre: la subida queda a medias.
    p.s3.con(|e| e.fallar_parte = Some(3));
    let (i, _) = p.subir(&[&f], "s3://cubo/", false);
    assert_eq!(i.subidos, 0);
    assert_eq!(i.errores.len(), 1, "{:?}", i.errores);
    assert_eq!(p.s3.objeto("cubo/disco.img"), None);
    assert_eq!(p.s3.con(|e| e.partes_subidas), 2);

    // Se arregla: solo se suben la 3, la 4 y la 5.
    p.s3.con(|e| e.fallar_parte = None);
    let (i, ev) = p.subir(&[&f], "s3://cubo/", false);
    assert!(i.errores.is_empty(), "{:?}", i.errores);
    assert_eq!(i.subidos, 1);
    assert_eq!(i.bytes_reanudados, PARTE * 2);
    assert_eq!(p.s3.con(|e| e.partes_subidas), 5);
    assert_eq!(p.s3.objeto("cubo/disco.img"), Some(grande));
    assert!(ev.iter().any(|e| matches!(
        e,
        EventoNube::Subido {
            verificacion: VerificacionNube::Sha256,
            ..
        }
    )));
}

#[test]
fn si_la_subida_caduco_empieza_de_nuevo() {
    let p = Prueba::nueva();
    let grande = datos(PARTE as usize * 2 + 1, 4);
    let f = p.escribir("g.bin", &grande);
    p.s3.con(|e| e.fallar_parte = Some(2));
    let (i, _) = p.subir(&[&f], "s3://cubo/", false);
    assert_eq!(i.errores.len(), 1);
    // El servidor la olvida (como la regla de ciclo de vida de S3).
    p.s3.con(|e| {
        e.subidas.clear();
        e.fallar_parte = None;
    });
    let (i, _) = p.subir(&[&f], "s3://cubo/", false);
    assert!(i.errores.is_empty(), "{:?}", i.errores);
    assert_eq!(p.s3.objeto("cubo/g.bin"), Some(grande));
}

#[test]
fn si_el_origen_cambia_se_vuelve_a_subir_entero() {
    let p = Prueba::nueva();
    let f = p.escribir("g.bin", &datos(PARTE as usize * 2 + 1, 5));
    p.s3.con(|e| e.fallar_parte = Some(2));
    let _ = p.subir(&[&f], "s3://cubo/", false);
    p.s3.con(|e| e.fallar_parte = None);
    let nuevo = datos(PARTE as usize * 2 + 9, 6);
    std::fs::write(&f, &nuevo).expect("escribir");
    let (i, _) = p.subir(&[&f], "s3://cubo/", false);
    assert!(i.errores.is_empty(), "{:?}", i.errores);
    assert_eq!(p.s3.objeto("cubo/g.bin"), Some(nuevo));
    // La subida a medias de la versión anterior se canceló en el servidor.
    assert!(p.s3.con(|e| e.subidas.is_empty()));
}

#[test]
fn lo_que_existe_no_se_sobrescribe() {
    let p = Prueba::nueva();
    let f = p.escribir("a.txt", b"nuevo");
    p.s3.con(|e| {
        e.objetos.insert(
            "cubo/a.txt".to_owned(),
            comun::Objeto {
                datos: b"de otro".to_vec(),
                sha256: String::new(),
            },
        );
    });
    let (i, ev) = p.subir(&[&f], "s3://cubo/", false);
    assert_eq!((i.subidos, i.saltados), (0, 1));
    assert!(ev.iter().any(|e| matches!(e, EventoNube::Saltado { .. })));
    assert_eq!(p.s3.objeto("cubo/a.txt"), Some(b"de otro".to_vec()));
    let (i, _) = p.subir(&[&f], "s3://cubo/", true);
    assert_eq!(i.subidos, 1);
    assert_eq!(p.s3.objeto("cubo/a.txt"), Some(b"nuevo".to_vec()));
}

#[test]
fn servidor_sin_sumas_verifica_por_tamano() {
    let p = Prueba::nueva();
    p.s3.con(|e| e.sin_sumas = true);
    let f = p.escribir("a", b"abc");
    let (i, _) = p.subir(&[&f], "s3://cubo/", false);
    assert_eq!((i.subidos, i.sin_suma), (1, 1));
}

#[test]
fn las_credenciales_no_salen_en_los_errores() {
    let p = Prueba::nueva();
    p.s3.con(|e| e.prohibido = true);
    let f = p.escribir("a", b"abc");
    let (i, ev) = p.subir(&[&f], "s3://cubo/", false);
    assert_eq!(i.errores.len(), 1);
    let todo = format!("{i:?} {ev:?} {:?}", p.cliente());
    assert!(todo.contains("403"), "{todo}");
    assert!(!todo.contains(SECRETO), "{todo}");
    // Ni en el diario.
    let diario = std::fs::read(p.raiz.join("diarios/nube.redb")).expect("diario");
    assert!(
        !diario
            .windows(SECRETO.len())
            .any(|w| w == SECRETO.as_bytes())
    );
}

#[test]
fn enlaces_no_se_suben() {
    let p = Prueba::nueva();
    p.escribir("o/a", b"a");
    #[cfg(unix)]
    std::os::unix::fs::symlink("/etc/passwd", p.raiz.join("o/enlace")).expect("enlace");
    let (i, _) = p.subir(&[&p.raiz.join("o")], "s3://cubo/x/", false);
    assert_eq!(i.subidos, 1);
    assert!(p.s3.objeto("cubo/x/o/enlace").is_none());
}
