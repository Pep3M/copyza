// SPDX-License-Identifier: GPL-3.0-or-later

//! Fase 8, primera parte (`docs/diseno/fase8.md`): manifiestos de una
//! carpeta, registros de recuperación, rescate de discos dañados y espejo.

mod comun;

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use copyza_core::integridad::espejo::{self, Confirmacion, OpcionesEspejo};
use copyza_core::integridad::manifiesto::{self, OpcionesManifiesto};
use copyza_core::integridad::recuperacion::{self, OpcionesReparar};
use copyza_core::integridad::rescate::{self, FuenteRescate, OpcionesRescate, ResultadoFichero};
use copyza_core::integridad::{ErrorIntegridad, TipoArbol};
use copyza_core::{Algoritmo, Motor};

fn escribir(p: &Path, datos: &[u8]) {
    fs::create_dir_all(p.parent().expect("madre")).expect("carpeta");
    fs::write(p, datos).expect("escribir");
}

/// Datos pseudoaleatorios reproducibles.
fn datos(n: usize, semilla: u64) -> Vec<u8> {
    let mut x = semilla.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        })
        .collect()
}

fn hex(alg: Algoritmo, d: &[u8]) -> String {
    copyza_hash::hash_bytes(alg, d).a_hex()
}

// ---------------------------------------------------------------- manifiestos

#[test]
fn manifiesto_de_una_carpeta_compatible_con_b3sum_y_sha256sum() {
    let t = tempfile::tempdir().expect("tmp");
    let c = t.path().join("c");
    escribir(&c.join("b.txt"), b"abc");
    escribir(&c.join("a/x.bin"), b"");
    escribir(&c.join("a-b"), b"hola");
    for (alg, nombre) in [
        (Algoritmo::Blake3, "m.blake3"),
        (Algoritmo::Sha256, "m.sha256"),
    ] {
        let m = t.path().join(nombre);
        let g = manifiesto::generar(
            &c,
            &m,
            OpcionesManifiesto {
                algoritmo: alg,
                recuperacion: None,
            },
        )
        .expect("generar");
        assert_eq!(g.ficheros, 3);
        assert_eq!(g.bytes, 7);
        let esperado = format!(
            "{}  a/x.bin\n{}  a-b\n{}  b.txt\n",
            hex(alg, b""),
            hex(alg, b"hola"),
            hex(alg, b"abc")
        );
        assert_eq!(fs::read_to_string(&m).expect("leer"), esperado);
    }
    // Vector conocido de SHA-256 («abc»).
    assert_eq!(
        hex(Algoritmo::Sha256, b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn manifiesto_dentro_de_la_carpeta_no_entra_en_si_mismo() {
    let t = tempfile::tempdir().expect("tmp");
    let c = t.path().join("c");
    escribir(&c.join("uno"), b"1");
    let m = c.join("sumas.blake3");
    // Uno anterior (y su registro) tampoco cuentan.
    escribir(&m, b"viejo");
    escribir(&recuperacion::ruta_registro(&m), b"viejo");
    let g = manifiesto::generar(
        &c,
        &m,
        OpcionesManifiesto {
            algoritmo: Algoritmo::Blake3,
            recuperacion: Some(10),
        },
    )
    .expect("generar");
    assert_eq!(g.ficheros, 1);
    let entradas = manifiesto::leer(&m, Algoritmo::Blake3).expect("leer");
    assert_eq!(entradas.len(), 1);
    assert!(manifiesto::sobrantes(&c, &m, &entradas).is_empty());
    // Sin temporales.
    let restos: Vec<_> = fs::read_dir(&c)
        .expect("listar")
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(restos.is_empty(), "{restos:?}");
}

#[cfg(unix)]
#[test]
fn los_enlaces_no_entran_en_el_manifiesto() {
    let t = tempfile::tempdir().expect("tmp");
    let c = t.path().join("c");
    escribir(&c.join("real"), b"x");
    std::os::unix::fs::symlink("real", c.join("enlace")).expect("enlace");
    let m = t.path().join("m.blake3");
    let g = manifiesto::generar(&c, &m, OpcionesManifiesto::default()).expect("generar");
    assert_eq!((g.ficheros, g.omitidos), (1, 1));
}

#[test]
fn sobrantes_y_rutas_peligrosas() {
    let t = tempfile::tempdir().expect("tmp");
    let c = t.path().join("c");
    escribir(&c.join("uno"), b"1");
    escribir(&c.join("sub/nuevo"), b"2");
    let m = t.path().join("m.blake3");
    fs::write(&m, format!("{}  uno\n", hex(Algoritmo::Blake3, b"1"))).expect("m");
    let entradas = manifiesto::leer(&m, Algoritmo::Blake3).expect("leer");
    assert_eq!(
        manifiesto::sobrantes(&c, &m, &entradas),
        vec![PathBuf::from("sub").join("nuevo")]
    );
    for mala in ["../fuera", "/etc/passwd", "a/../../b"] {
        fs::write(&m, format!("{}  {mala}\n", hex(Algoritmo::Blake3, b"1"))).expect("m");
        assert!(
            matches!(
                manifiesto::leer(&m, Algoritmo::Blake3),
                Err(ErrorIntegridad::RutaPeligrosa { .. })
            ),
            "{mala}"
        );
    }
}

#[test]
fn un_fallo_a_mitad_no_pisa_el_manifiesto_anterior() {
    let t = tempfile::tempdir().expect("tmp");
    let m = t.path().join("m.blake3");
    fs::write(&m, b"bueno\n").expect("m");
    let r = manifiesto::generar(
        &t.path().join("no-existe"),
        &m,
        OpcionesManifiesto::default(),
    );
    assert!(r.is_err());
    assert_eq!(fs::read(&m).expect("leer"), b"bueno\n");
}

// --------------------------------------------------- registros de recuperación

/// Carpeta con ficheros de varios tamaños (uno vacío, varios que cruzan
/// bloques) y su manifiesto con registro.
fn carpeta_con_registro(
    t: &Path,
    pct: u32,
) -> (PathBuf, PathBuf, PathBuf, Vec<(PathBuf, Vec<u8>)>) {
    let c = t.join("c");
    let ficheros = vec![
        (PathBuf::from("a.bin"), datos(300_000, 1)),
        (PathBuf::from("vacio"), Vec::new()),
        (PathBuf::from("sub/b.bin"), datos(123_457, 2)),
        (PathBuf::from("sub/c.txt"), b"pequeno".to_vec()),
        (PathBuf::from("z.bin"), datos(1_000_001, 3)),
    ];
    for (r, d) in &ficheros {
        escribir(&c.join(r), d);
    }
    let m = t.join("m.blake3");
    let g = manifiesto::generar(
        &c,
        &m,
        OpcionesManifiesto {
            algoritmo: Algoritmo::Blake3,
            recuperacion: Some(pct),
        },
    )
    .expect("generar");
    let (rec, resumen) = g.recuperacion.expect("registro");
    assert_eq!(resumen.tamano_bloque, 4096);
    assert!(resumen.bloques_paridad >= resumen.bloques_datos * u64::from(pct) / 100);
    (c, m, rec, ficheros)
}

fn corromper(p: &Path, pos: u64, n: usize) {
    let mut d = fs::read(p).expect("leer");
    for b in &mut d[usize::try_from(pos).expect("pos")..][..n] {
        *b ^= 0xA5;
    }
    fs::write(p, d).expect("escribir");
}

fn sin_temporales(c: &Path) {
    let arbol = copyza_core::integridad::recorrer(c, &|_| false);
    let restos: Vec<_> = arbol
        .entradas
        .iter()
        .filter(|e| e.rel.to_string_lossy().contains(".copyza-"))
        .collect();
    assert!(restos.is_empty(), "{restos:?}");
}

#[test]
fn repara_bloques_corrompidos_ficheros_borrados_y_tamanos_cambiados() {
    let t = tempfile::tempdir().expect("tmp");
    let (c, _m, rec, ficheros) = carpeta_con_registro(t.path(), 10);
    corromper(&c.join("a.bin"), 5_000, 9_000); // tres bloques
    corromper(&c.join("z.bin"), 999_990, 11); // el final
    fs::remove_file(c.join("sub/c.txt")).expect("borrar");
    let b = c.join("sub/b.bin");
    let mut d = fs::read(&b).expect("leer");
    d.truncate(50_000);
    fs::write(&b, &d).expect("acortar");
    fs::write(c.join("vacio"), b"basura").expect("alargar");

    let comprobado = recuperacion::reparar(
        &c,
        &rec,
        OpcionesReparar {
            solo_comprobar: true,
        },
    )
    .expect("ver");
    assert_eq!(comprobado.danados.len(), 5, "{comprobado:#?}");
    assert!(
        comprobado
            .danados
            .iter()
            .all(|d| d.reparable && !d.reparado)
    );
    // Comprobar no escribe nada.
    assert!(!c.join("sub/c.txt").exists());

    let informe = recuperacion::reparar(&c, &rec, OpcionesReparar::default()).expect("reparar");
    assert_eq!(informe.pendientes(), 0, "{informe:#?}");
    for (r, d) in &ficheros {
        assert_eq!(&fs::read(c.join(r)).expect("leer"), d, "{}", r.display());
    }
    sin_temporales(&c);
    // Una segunda pasada no encuentra nada.
    let otra = recuperacion::reparar(&c, &rec, OpcionesReparar::default()).expect("otra");
    assert!(otra.danados.is_empty());
}

#[test]
fn mas_dano_que_paridad_no_toca_el_fichero() {
    let t = tempfile::tempdir().expect("tmp");
    let (c, _m, rec, ficheros) = carpeta_con_registro(t.path(), 5);
    // Todo z.bin y a.bin estropeados: mucho más que un 5 %.
    corromper(&c.join("z.bin"), 0, 1_000_001);
    let antes = fs::read(c.join("z.bin")).expect("leer");
    let informe = recuperacion::reparar(&c, &rec, OpcionesReparar::default()).expect("reparar");
    let z = informe
        .danados
        .iter()
        .find(|d| d.ruta == "z.bin")
        .expect("z dañado");
    assert!(!z.reparable && !z.reparado, "{z:?}");
    assert!(z.motivo.is_some());
    // El fichero dañado queda exactamente como estaba, y el resto, bien.
    assert_eq!(fs::read(c.join("z.bin")).expect("leer"), antes);
    for (r, d) in ficheros.iter().filter(|(r, _)| r != Path::new("z.bin")) {
        assert_eq!(&fs::read(c.join(r)).expect("leer"), d);
    }
    sin_temporales(&c);
}

#[test]
fn repara_con_la_cabecera_y_parte_de_la_paridad_danadas() {
    let t = tempfile::tempdir().expect("tmp");
    let (c, _m, rec, ficheros) = carpeta_con_registro(t.path(), 20);
    corromper(&rec, 20, 64); // primera cabecera
    corromper(&c.join("a.bin"), 0, 100);
    let informe = recuperacion::reparar(&c, &rec, OpcionesReparar::default()).expect("reparar");
    assert_eq!(informe.pendientes(), 0, "{informe:#?}");
    assert_eq!(fs::read(c.join("a.bin")).expect("leer"), ficheros[0].1);

    // Con las dos cabeceras dañadas, el registro no sirve, y lo dice.
    let largo = fs::metadata(&rec).expect("meta").len();
    let cabecera = u64::from_le_bytes(
        fs::read(&rec).expect("leer")[usize::try_from(largo - 16).expect("u")..][..8]
            .try_into()
            .expect("8"),
    );
    corromper(&rec, largo - 16 - cabecera + 20, 8);
    assert!(matches!(
        recuperacion::reparar(&c, &rec, OpcionesReparar::default()),
        Err(ErrorIntegridad::Registro { .. })
    ));
}

#[test]
fn registro_de_una_carpeta_vacia_y_de_ficheros_vacios() {
    let t = tempfile::tempdir().expect("tmp");
    let c = t.path().join("c");
    fs::create_dir_all(&c).expect("c");
    escribir(&c.join("vacio"), b"");
    let m = t.path().join("m.sha256");
    let g = manifiesto::generar(
        &c,
        &m,
        OpcionesManifiesto {
            algoritmo: Algoritmo::Sha256,
            recuperacion: Some(10),
        },
    )
    .expect("generar");
    let (rec, r) = g.recuperacion.expect("registro");
    assert_eq!((r.bloques_datos, r.bloques_paridad), (0, 0));
    fs::remove_file(c.join("vacio")).expect("borrar");
    let informe = recuperacion::reparar(&c, &rec, OpcionesReparar::default()).expect("reparar");
    assert_eq!(informe.pendientes(), 0);
    assert!(c.join("vacio").exists());
}

#[cfg(unix)]
#[test]
fn reparar_no_escribe_a_traves_de_un_enlace() {
    let t = tempfile::tempdir().expect("tmp");
    let (c, _m, rec, _) = carpeta_con_registro(t.path(), 10);
    let fuera = t.path().join("fuera");
    fs::create_dir_all(&fuera).expect("fuera");
    fs::remove_dir_all(c.join("sub")).expect("borrar sub");
    std::os::unix::fs::symlink(&fuera, c.join("sub")).expect("enlace");
    let informe = recuperacion::reparar(&c, &rec, OpcionesReparar::default()).expect("reparar");
    assert!(informe.pendientes() >= 2);
    assert_eq!(fs::read_dir(&fuera).expect("listar").count(), 0);
}

// ------------------------------------------------------------------- rescate

/// Fuente que da EIO en rangos fijos y en rangos que fallan solo las primeras
/// `n` lecturas.
struct FuenteFalsa {
    datos: Vec<u8>,
    malos: Vec<(u64, u64)>,
    intermitentes: Vec<(u64, u64, u32)>,
    lecturas: u64,
}

fn eio() -> io::Error {
    #[cfg(unix)]
    return io::Error::from_raw_os_error(libc_eio());
    #[cfg(windows)]
    return io::Error::from_raw_os_error(23); // ERROR_CRC
}

#[cfg(unix)]
const fn libc_eio() -> i32 {
    5
}

impl FuenteRescate for FuenteFalsa {
    fn tamano(&self) -> u64 {
        self.datos.len() as u64
    }

    fn leer_en(&mut self, pos: u64, buf: &mut [u8]) -> io::Result<usize> {
        self.lecturas += 1;
        let fin = pos + buf.len() as u64;
        let toca = |p: u64, l: u64| p < fin && pos < p + l;
        if self.malos.iter().any(|&(p, l)| toca(p, l)) {
            return Err(eio());
        }
        for (p, l, n) in &mut self.intermitentes {
            if toca(*p, *l) && *n > 0 {
                *n -= 1;
                return Err(eio());
            }
        }
        let p = usize::try_from(pos).expect("pos").min(self.datos.len());
        let n = buf.len().min(self.datos.len() - p);
        buf[..n].copy_from_slice(&self.datos[p..p + n]);
        Ok(n)
    }
}

#[test]
fn rescate_baja_de_bloque_y_rellena_con_ceros_lo_ilegible() {
    let d = datos(3 << 20, 7);
    let mut f = FuenteFalsa {
        datos: d.clone(),
        malos: vec![(1_000_000, 100), (2_097_152, 5_000)],
        intermitentes: Vec::new(),
        lecturas: 0,
    };
    let mut destino = io::Cursor::new(Vec::new());
    let mapa = rescate::rescatar_flujo(&mut f, &mut destino, &OpcionesRescate::default())
        .expect("rescatar");
    // 1 000 000..1 000 100 cae en un solo bloque de 512; 2 MiB..+5 000, en
    // diez (5 120 bytes).
    assert_eq!(mapa.perdidos, vec![(999_936, 512), (2_097_152, 5_120)]);
    assert_eq!(mapa.bytes_perdidos(), 5_632);
    let escrito = destino.into_inner();
    assert_eq!(escrito.len(), d.len());
    for (i, (a, b)) in d.iter().zip(&escrito).enumerate() {
        let perdido = mapa
            .perdidos
            .iter()
            .any(|&(p, l)| (p..p + l).contains(&(i as u64)));
        if perdido {
            assert_eq!(*b, 0, "byte {i}");
        } else {
            assert_eq!(a, b, "byte {i}");
        }
    }
    assert!(mapa.lineas().iter().any(|l| l.ends_with('-')));
}

#[test]
fn rescate_reintenta_al_final() {
    let d = datos(200_000, 8);
    let fuente = |reintentos| {
        let mut f = FuenteFalsa {
            datos: d.clone(),
            malos: Vec::new(),
            // Falla las cuatro primeras lecturas que lo tocan: una por tamaño
            // de bloque en la primera pasada.
            intermitentes: vec![(100_000, 10, 4)],
            lecturas: 0,
        };
        let mut destino = io::Cursor::new(Vec::new());
        let mapa = rescate::rescatar_flujo(
            &mut f,
            &mut destino,
            &OpcionesRescate {
                reintentos,
                ..OpcionesRescate::default()
            },
        )
        .expect("rescatar");
        (mapa, destino.into_inner())
    };
    let (sin, _) = fuente(0);
    assert_eq!(sin.bytes_perdidos(), 512);
    let (con, escrito) = fuente(1);
    assert!(con.perdidos.is_empty());
    assert_eq!(escrito, d);
}

#[test]
fn rescate_de_una_carpeta_con_mapa_y_sin_sobrescribir() {
    let t = tempfile::tempdir().expect("tmp");
    let (o, dst) = (t.path().join("o"), t.path().join("d"));
    escribir(&o.join("bien.bin"), &datos(10_000, 1));
    escribir(&o.join("mal.bin"), &datos(70_000, 2));
    escribir(&o.join("muerto.bin"), &datos(4_000, 3));
    escribir(&o.join("sub/existe.txt"), b"origen");
    escribir(&dst.join("sub/existe.txt"), b"copia buena anterior");
    let malos: HashMap<PathBuf, Vec<(u64, u64)>> = [
        (o.join("mal.bin"), vec![(65_536, 1)]),
        (o.join("muerto.bin"), vec![(0, 4_000)]),
    ]
    .into_iter()
    .collect();
    let abrir = |p: &Path| -> io::Result<Box<dyn FuenteRescate>> {
        Ok(Box::new(FuenteFalsa {
            datos: fs::read(p)?,
            malos: malos.get(p).cloned().unwrap_or_default(),
            intermitentes: Vec::new(),
            lecturas: 0,
        }))
    };
    let mapa = dst.join("copyza-rescate.mapa");
    let inf = rescate::rescatar(&o, &dst, Some(&mapa), &OpcionesRescate::default(), &abrir)
        .expect("rescatar");
    let por_nombre = |n: &str| {
        inf.ficheros
            .iter()
            .find(|f| f.destino.ruta().ends_with(n))
            .expect(n)
            .resultado
            .clone()
    };
    assert_eq!(por_nombre("bien.bin"), ResultadoFichero::Completo);
    assert!(matches!(
        por_nombre("mal.bin"),
        ResultadoFichero::ConPerdidas { .. }
    ));
    assert!(matches!(
        por_nombre("muerto.bin"),
        ResultadoFichero::ConPerdidas { .. }
    ));
    assert_eq!(por_nombre("existe.txt"), ResultadoFichero::YaExiste);
    assert_eq!(
        fs::read(dst.join("sub/existe.txt")).expect("leer"),
        b"copia buena anterior"
    );
    assert_eq!(inf.bytes_perdidos(), 512 + 4_000);
    assert_eq!(
        fs::read(dst.join("muerto.bin")).expect("leer"),
        vec![0u8; 4_000]
    );
    let texto = fs::read_to_string(&mapa).expect("mapa");
    assert!(texto.contains("0x00010000  0x00000200  -"), "{texto}");
    sin_temporales(&dst);
}

#[test]
fn rescate_falla_el_fichero_ante_errores_que_no_son_de_lectura() {
    let t = tempfile::tempdir().expect("tmp");
    let o = t.path().join("o.bin");
    escribir(&o, b"x");
    let abrir = |_: &Path| -> io::Result<Box<dyn FuenteRescate>> {
        Err(io::Error::from(io::ErrorKind::PermissionDenied))
    };
    let d = t.path().join("d.bin");
    let inf = rescate::rescatar(&o, &d, None, &OpcionesRescate::default(), &abrir).expect("r");
    assert!(matches!(
        inf.ficheros[0].resultado,
        ResultadoFichero::Fallido { .. }
    ));
    assert!(!d.exists());
}

#[test]
fn rescate_rechaza_el_destino_dentro_del_origen() {
    let t = tempfile::tempdir().expect("tmp");
    let o = t.path().join("o");
    escribir(&o.join("a"), b"a");
    let r = rescate::rescatar(
        &o,
        &o.join("dentro"),
        None,
        &OpcionesRescate::default(),
        &rescate::abrir_fichero,
    );
    assert!(r.is_err());
}

// --------------------------------------------------------------------- espejo

fn motor_y_ejecutar(
    diarios: &Path,
) -> (
    Motor,
    copyza_core::Opciones,
    impl FnMut(copyza_core::Tarea) -> Result<copyza_core::Informe, copyza_core::ErrorMotor> + use<>,
) {
    let (motor, _) = comun::motor_std();
    (
        motor,
        comun::opciones(diarios),
        |tarea: copyza_core::Tarea| {
            for _ in tarea.eventos().iter() {}
            tarea.esperar()
        },
    )
}

fn rutas(v: &[espejo::EntradaEspejo]) -> Vec<String> {
    v.iter()
        .map(|e| e.ruta.ruta().to_string_lossy().replace('\\', "/"))
        .collect()
}

/// Contenido de un árbol: ruta → contenido (o «<carpeta>», «-> objetivo»).
fn foto(raiz: &Path) -> Vec<(String, Vec<u8>)> {
    copyza_core::integridad::recorrer(raiz, &|r| r.starts_with(espejo::CUARENTENA))
        .entradas
        .iter()
        .map(|e| {
            let p = raiz.join(&e.rel);
            let c = match e.tipo {
                TipoArbol::Fichero => fs::read(&p).expect("leer"),
                TipoArbol::Enlace => fs::read_link(&p)
                    .expect("enlace")
                    .to_string_lossy()
                    .into_owned()
                    .into_bytes(),
                _ => b"<carpeta>".to_vec(),
            };
            (e.rel.to_string_lossy().replace('\\', "/"), c)
        })
        .collect()
}

#[test]
fn espejo_basico_con_vista_previa_y_confirmacion() {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d) = (t.path().join("o"), t.path().join("d"));
    escribir(&o.join("a"), b"igual");
    escribir(&o.join("b/c"), b"nuevo contenido");
    escribir(&o.join("n/1"), b"uno");
    escribir(&o.join("n/2"), b"dos");
    escribir(&d.join("a"), b"igual");
    escribir(&d.join("b/c"), b"viejo");
    escribir(&d.join("e"), b"sobra");
    escribir(&d.join("f/g"), b"sobra dentro");
    // Misma fecha en «a» para que sea igual sin comparar.
    let fecha = fs::metadata(o.join("a")).expect("m").modified().expect("f");
    fs::File::options()
        .write(true)
        .open(d.join("a"))
        .expect("abrir")
        .set_modified(fecha)
        .expect("fecha");

    let plan = espejo::planificar(&o, &d, OpcionesEspejo::default()).expect("plan");
    assert_eq!(rutas(&plan.copiar), ["n"]);
    assert_eq!(plan.copiar[0].ficheros, 2);
    assert_eq!(rutas(&plan.actualizar), ["b/c"]);
    assert_eq!(rutas(&plan.borrar), ["e", "f"]);
    assert_eq!(plan.borrar[1].entradas, 2);
    assert_eq!(plan.iguales, 1);
    assert_eq!(plan.entradas_a_borrar, 3);
    let foto_antes = foto(&d);

    let (motor, op, mut ejecutar) = motor_y_ejecutar(&t.path().join("j"));
    // Sin confirmar: no se hace nada.
    let r = espejo::aplicar(&plan, Confirmacion::default(), &op, &motor, &mut ejecutar);
    assert!(matches!(r, Err(ErrorIntegridad::Rechazado(_))));
    assert_eq!(foto(&d), foto_antes);

    let inf = espejo::aplicar(
        &plan,
        Confirmacion {
            borrados: true,
            ..Confirmacion::default()
        },
        &op,
        &motor,
        &mut ejecutar,
    )
    .expect("aplicar");
    assert_eq!(inf.errores_copia(), 0);
    assert_eq!(inf.movidos.len(), 2);
    assert_eq!(foto(&d), foto(&o));
    // Lo «borrado» está en la cuarentena, intacto.
    let q = inf.cuarentena.expect("cuarentena");
    assert_eq!(fs::read(q.ruta().join("e")).expect("e"), b"sobra");
    assert_eq!(fs::read(q.ruta().join("f/g")).expect("g"), b"sobra dentro");
    // Otra pasada: nada que hacer (la cuarentena no cuenta).
    let otra = espejo::planificar(&o, &d, OpcionesEspejo::default()).expect("plan");
    assert!(otra.vacio(), "{otra:#?}");
}

#[test]
fn espejo_no_hace_nada_si_el_origen_no_existe_o_esta_vacio() {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d) = (t.path().join("o"), t.path().join("d"));
    escribir(&d.join("valioso"), b"datos");
    assert!(matches!(
        espejo::planificar(&o, &d, OpcionesEspejo::default()),
        Err(ErrorIntegridad::Rechazado(_))
    ));
    fs::create_dir_all(&o).expect("o");
    assert!(matches!(
        espejo::planificar(&o, &d, OpcionesEspejo::default()),
        Err(ErrorIntegridad::Rechazado(_))
    ));
    // Solo con la cuarentena dentro sigue contando como vacío.
    fs::create_dir_all(o.join(espejo::CUARENTENA)).expect("q");
    assert!(espejo::planificar(&o, &d, OpcionesEspejo::default()).is_err());
    assert_eq!(fs::read(d.join("valioso")).expect("leer"), b"datos");
}

#[test]
fn espejo_si_el_origen_desaparece_entre_el_plan_y_la_aplicacion() {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d) = (t.path().join("o"), t.path().join("d"));
    escribir(&o.join("uno"), b"1");
    escribir(&d.join("dos"), b"2");
    let plan = espejo::planificar(&o, &d, OpcionesEspejo::default()).expect("plan");
    fs::remove_dir_all(&o).expect("desmontar");
    let (motor, op, mut ejecutar) = motor_y_ejecutar(&t.path().join("j"));
    let r = espejo::aplicar(
        &plan,
        Confirmacion {
            borrados: true,
            masivo: true,
            sin_borrar: false,
        },
        &op,
        &motor,
        &mut ejecutar,
    );
    assert!(r.is_err());
    assert_eq!(fs::read(d.join("dos")).expect("leer"), b"2");
}

#[test]
fn espejo_exige_confirmacion_extra_si_borra_mas_de_la_mitad() {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d) = (t.path().join("o"), t.path().join("d"));
    escribir(&o.join("f0"), b"0");
    for i in 0..10 {
        escribir(&d.join(format!("f{i}")), b"x");
    }
    let plan = espejo::planificar(&o, &d, OpcionesEspejo::default()).expect("plan");
    assert_eq!(plan.borrar.len(), 9);
    assert!(plan.masivo());
    let (motor, op, mut ejecutar) = motor_y_ejecutar(&t.path().join("j"));
    let solo_borrados = Confirmacion {
        borrados: true,
        ..Confirmacion::default()
    };
    assert!(espejo::aplicar(&plan, solo_borrados, &op, &motor, &mut ejecutar).is_err());
    assert_eq!(fs::read_dir(&d).expect("d").count(), 10);
    // Sin borrar sí se puede.
    let sin_borrar = Confirmacion {
        sin_borrar: true,
        ..Confirmacion::default()
    };
    let inf = espejo::aplicar(&plan, sin_borrar, &op, &motor, &mut ejecutar).expect("aplicar");
    assert!(inf.movidos.is_empty());
    assert_eq!(fs::read_dir(&d).expect("d").count(), 10);
    let todo = Confirmacion {
        borrados: true,
        masivo: true,
        sin_borrar: false,
    };
    let inf = espejo::aplicar(&plan, todo, &op, &motor, &mut ejecutar).expect("aplicar");
    assert_eq!(inf.movidos.len(), 9);
}

#[cfg(unix)]
#[test]
fn espejo_no_sigue_enlaces_del_destino_que_apuntan_fuera() {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d, fuera) = (
        t.path().join("o"),
        t.path().join("d"),
        t.path().join("fuera"),
    );
    escribir(&fuera.join("ajeno"), b"no es del espejo");
    escribir(&o.join("a"), b"a");
    // Enlace que no está en el origen: se mueve el enlace, no lo de fuera.
    escribir(&d.join("a"), b"a");
    std::os::unix::fs::symlink(&fuera, d.join("enlace")).expect("enlace");
    // Enlace donde el origen tiene una carpeta: no se escribe a través de él.
    escribir(&o.join("sub/x"), b"x");
    std::os::unix::fs::symlink(&fuera, d.join("sub")).expect("enlace sub");

    let plan = espejo::planificar(&o, &d, OpcionesEspejo::default()).expect("plan");
    assert_eq!(rutas(&plan.borrar), ["enlace", "sub"]);
    assert_eq!(plan.borrar[0].tipo, TipoArbol::Enlace);
    assert_eq!(
        plan.borrar[1].motivo,
        Some(espejo::MotivoBorrado::TipoDistinto)
    );
    let (motor, op, mut ejecutar) = motor_y_ejecutar(&t.path().join("j"));
    let todo = Confirmacion {
        borrados: true,
        masivo: true,
        sin_borrar: false,
    };
    let inf = espejo::aplicar(&plan, todo, &op, &motor, &mut ejecutar).expect("aplicar");
    assert_eq!(inf.errores_copia(), 0, "{:?}", inf.informes);
    assert_eq!(
        fs::read_dir(&fuera)
            .expect("fuera")
            .map(|e| e.expect("e").file_name())
            .collect::<Vec<_>>(),
        ["ajeno"]
    );
    assert_eq!(
        fs::read(fuera.join("ajeno")).expect("leer"),
        b"no es del espejo"
    );
    assert!(fs::symlink_metadata(d.join("sub")).expect("sub").is_dir());
    assert_eq!(fs::read(d.join("sub/x")).expect("x"), b"x");
}

#[test]
fn espejo_rechaza_carpetas_anidadas() {
    let t = tempfile::tempdir().expect("tmp");
    let o = t.path().join("o");
    escribir(&o.join("a"), b"a");
    for d in [o.clone(), o.join("dentro"), t.path().to_path_buf()] {
        assert!(
            matches!(
                espejo::planificar(&o, &d, OpcionesEspejo::default()),
                Err(ErrorIntegridad::Rechazado(_))
            ),
            "{}",
            d.display()
        );
    }
}

#[test]
fn espejo_no_borra_lo_que_aparece_en_el_origen_tras_el_plan() {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d) = (t.path().join("o"), t.path().join("d"));
    escribir(&o.join("a"), b"a");
    escribir(&o.join("b"), b"b");
    escribir(&d.join("a"), b"a");
    escribir(&d.join("b"), b"b");
    escribir(&d.join("tarde"), b"importante");
    let plan = espejo::planificar(&o, &d, OpcionesEspejo::default()).expect("plan");
    assert_eq!(rutas(&plan.borrar), ["tarde"]);
    escribir(&o.join("tarde"), b"importante");
    let (motor, op, mut ejecutar) = motor_y_ejecutar(&t.path().join("j"));
    let c = Confirmacion {
        borrados: true,
        ..Confirmacion::default()
    };
    let inf = espejo::aplicar(&plan, c, &op, &motor, &mut ejecutar).expect("aplicar");
    assert!(inf.movidos.is_empty());
    assert_eq!(inf.no_movidos.len(), 1);
    assert_eq!(fs::read(d.join("tarde")).expect("leer"), b"importante");
}

#[test]
fn espejo_con_tipos_distintos_y_destino_nuevo() {
    let t = tempfile::tempdir().expect("tmp");
    let (o, d) = (t.path().join("o"), t.path().join("d"));
    escribir(&o.join("era_fichero/dentro"), b"1");
    escribir(&o.join("era_carpeta"), b"2");
    escribir(&o.join("igual"), b"3");
    escribir(&d.join("era_fichero"), b"viejo");
    escribir(&d.join("era_carpeta/viejo"), b"viejo");
    escribir(&d.join("igual"), b"3");
    let plan = espejo::planificar(&o, &d, OpcionesEspejo { comparar: true }).expect("plan");
    assert_eq!(rutas(&plan.borrar), ["era_carpeta", "era_fichero"]);
    assert_eq!(rutas(&plan.copiar), ["era_carpeta", "era_fichero"]);
    assert_eq!(plan.iguales, 1);
    let (motor, op, mut ejecutar) = motor_y_ejecutar(&t.path().join("j"));
    let c = Confirmacion {
        borrados: true,
        masivo: true,
        sin_borrar: false,
    };
    let inf = espejo::aplicar(&plan, c, &op, &motor, &mut ejecutar).expect("aplicar");
    assert_eq!(inf.errores_copia(), 0, "{:?}", inf.informes);
    assert_eq!(foto(&d), foto(&o));

    // Destino que no existe: se crea y se copia todo, sin borrados.
    let nuevo = t.path().join("nuevo");
    let plan = espejo::planificar(&o, &nuevo, OpcionesEspejo::default()).expect("plan");
    assert!(plan.borrar.is_empty());
    espejo::aplicar(&plan, Confirmacion::default(), &op, &motor, &mut ejecutar).expect("aplicar");
    assert_eq!(foto(&nuevo), foto(&o));
}

#[cfg(unix)]
#[test]
fn espejo_no_borra_bajo_una_carpeta_del_origen_ilegible() {
    use std::os::unix::fs::PermissionsExt;
    let t = tempfile::tempdir().expect("tmp");
    let (o, d) = (t.path().join("o"), t.path().join("d"));
    escribir(&o.join("a"), b"a");
    escribir(&o.join("cerrada/x"), b"x");
    escribir(&d.join("cerrada/x"), b"x");
    escribir(&d.join("cerrada/y"), b"y");
    fs::set_permissions(o.join("cerrada"), fs::Permissions::from_mode(0o000)).expect("chmod");
    if fs::read_dir(o.join("cerrada")).is_ok() {
        // Con permisos de administrador se lee igual: no hay nada que probar.
        fs::set_permissions(o.join("cerrada"), fs::Permissions::from_mode(0o755)).expect("chmod");
        return;
    }
    let plan = espejo::planificar(&o, &d, OpcionesEspejo::default());
    fs::set_permissions(o.join("cerrada"), fs::Permissions::from_mode(0o755)).expect("chmod");
    let plan = plan.expect("plan");
    assert!(plan.borrar.is_empty(), "{:?}", plan.borrar);
    assert_eq!(plan.omitidos.len(), 2);
    assert!(!plan.errores.is_empty());
}
