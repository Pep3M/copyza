// SPDX-License-Identifier: GPL-3.0-or-later

//! Segunda mitad de la Fase 5, en memoria: delta por trozos definidos por el
//! contenido, varios flujos de datos y carpetas compartidas (el agente que
//! escucha por QUIC solo lee y escribe dentro de ellas).

#![allow(clippy::unwrap_used)] // Ayudantes de test fuera de `#[test]`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use copyza_net::emisor::ConfigEmisor;
use copyza_net::mensaje::{Abrir, OpcionesEmisor, OpcionesReceptor, Papel, SiExiste};
// Solo las pruebas con enlaces simbólicos (Unix) hablan el protocolo a mano.
#[cfg(unix)]
use copyza_net::mensaje::{ClaseEntrada, Entrada, Manifiesto, Necesita, Respuesta, tipo};
use copyza_net::receptor::ConfigReceptor;
#[cfg(unix)]
use copyza_net::sesion;
use copyza_net::transporte::{self, Transporte};
use copyza_net::{
    ErrorRed, Informe, LadoLocal, Politica, Progreso, Raiz, cdc, cliente, servir, servir_con,
};

fn ruido(n: usize, semilla: u64) -> Vec<u8> {
    let mut x = semilla | 1;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        })
        .collect()
}

fn escribir(ruta: &Path, datos: &[u8]) {
    fs::create_dir_all(ruta.parent().unwrap()).unwrap();
    fs::write(ruta, datos).unwrap();
}

fn temporales(raiz: &Path) -> usize {
    let mut n = 0;
    let mut pila = vec![raiz.to_path_buf()];
    while let Some(c) = pila.pop() {
        let Ok(it) = fs::read_dir(&c) else { continue };
        for e in it.flatten() {
            if e.file_type().unwrap().is_dir() {
                pila.push(e.path());
            } else if e.file_name().to_string_lossy().starts_with(".copyza-") {
                n += 1;
            }
        }
    }
    n
}

struct Prueba {
    _dir: tempfile::TempDir,
    origen: PathBuf,
    destino: PathBuf,
    diarios: PathBuf,
}

impl Prueba {
    fn nueva() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let origen = dir.path().join("origen");
        let destino = dir.path().join("destino");
        let diarios = dir.path().join("diarios");
        fs::create_dir_all(&origen).unwrap();
        Self {
            origen,
            destino,
            diarios,
            _dir: dir,
        }
    }

    fn abrir(&self, opciones: OpcionesReceptor, flujos: u8) -> Abrir {
        Abrir {
            id: 0xde17a,
            flujos,
            papel: Papel::Receptor {
                destino: self.destino.to_str().unwrap().as_bytes().to_vec(),
                origenes: 1,
                dentro: true,
                opciones,
            },
        }
    }

    /// Envía el origen al destino con el agente en otro hilo, por un
    /// transporte con varios flujos (`flujos` > 0) o por uno solo.
    fn enviar(&self, opciones: OpcionesReceptor, flujos: u8) -> Informe {
        let diarios = self.diarios.clone();
        let (mut a, mut b): (Box<dyn Transporte>, Box<dyn Transporte>) = if flujos > 0 {
            let (a, b) = transporte::par_multiple();
            (Box::new(a), Box::new(b))
        } else {
            let (a, b) = transporte::par();
            (Box::new(a), Box::new(b))
        };
        let h = std::thread::spawn(move || servir(b.as_mut(), Some(diarios)));
        let r = cliente(
            a.as_mut(),
            &self.abrir(opciones, flujos),
            LadoLocal::Emisor(ConfigEmisor {
                origenes: vec![self.origen.clone()],
                opciones: OpcionesEmisor::default(),
                optimizar: true,
            }),
            Arc::new(Progreso::default()),
        );
        drop(a);
        h.join().unwrap().unwrap();
        r.unwrap()
    }

    fn copia(&self, rel: &str) -> PathBuf {
        self.destino.join("origen").join(rel)
    }
}

fn reemplazar() -> OpcionesReceptor {
    OpcionesReceptor {
        si_existe: SiExiste::Reemplazar,
        ..OpcionesReceptor::default()
    }
}

/// Versión anterior en el destino y versión nueva en el origen: una
/// inserción al principio y un cambio en medio.
fn modificado(p: &Prueba) -> (Vec<u8>, Vec<u8>) {
    let viejo = ruido(8 << 20, 5);
    let mut nuevo = b"cabecera nueva de la version 2\n".to_vec();
    nuevo.extend_from_slice(&viejo[..4 << 20]);
    nuevo.extend_from_slice(&ruido(100_000, 77));
    nuevo.extend_from_slice(&viejo[(4 << 20) + 50_000..]);
    escribir(&p.copia("datos.bin"), &viejo);
    escribir(&p.origen.join("datos.bin"), &nuevo);
    (viejo, nuevo)
}

#[test]
fn delta_envia_solo_lo_que_cambio() {
    for flujos in [0u8, 3] {
        let p = Prueba::nueva();
        let (_, nuevo) = modificado(&p);
        let inf = p.enviar(reemplazar(), flujos);
        assert!(inf.sin_errores(), "{:?}", inf.fallidos);
        assert_eq!(fs::read(p.copia("datos.bin")).unwrap(), nuevo);
        assert_eq!(temporales(&p.destino), 0);
        // Viajan los trozos que tocan los cambios (unos pocos de ~64 KiB),
        // no los 8 MiB.
        assert!(inf.bytes_datos < 1 << 20, "flujos {flujos}: {inf:?}");
        assert!(inf.bytes_delta > 7 << 20, "flujos {flujos}: {inf:?}");
        assert_eq!(inf.bytes_datos + inf.bytes_delta, nuevo.len() as u64);
    }
}

#[test]
fn delta_con_todo_cambiado_envia_el_fichero_entero() {
    let p = Prueba::nueva();
    escribir(&p.copia("datos.bin"), &ruido(3 << 20, 1));
    let nuevo = ruido(3 << 20, 2);
    escribir(&p.origen.join("datos.bin"), &nuevo);
    let inf = p.enviar(reemplazar(), 0);
    assert!(inf.sin_errores(), "{:?}", inf.fallidos);
    assert_eq!(fs::read(p.copia("datos.bin")).unwrap(), nuevo);
    assert_eq!(inf.bytes_delta, 0);
    assert_eq!(inf.bytes_datos, nuevo.len() as u64);
}

#[test]
fn delta_sin_nada_nuevo_se_monta_de_la_version_anterior() {
    // El nuevo es el viejo cortado justo en un corte natural: todos sus
    // trozos están en la versión anterior y no viaja ningún dato.
    let p = Prueba::nueva();
    let viejo = ruido(6 << 20, 3);
    let trozos = cdc::trocear(&viejo[..]).unwrap();
    let corte = trozos[40].inicio as usize;
    assert!(corte > 1 << 20);
    let nuevo = viejo[..corte].to_vec();
    escribir(&p.copia("datos.bin"), &viejo);
    escribir(&p.origen.join("datos.bin"), &nuevo);
    let inf = p.enviar(reemplazar(), 2);
    assert!(inf.sin_errores(), "{:?}", inf.fallidos);
    assert_eq!(fs::read(p.copia("datos.bin")).unwrap(), nuevo);
    assert_eq!(inf.bytes_datos, 0, "{inf:?}");
    assert_eq!(inf.bytes_delta, nuevo.len() as u64);
}

#[test]
fn delta_con_si_existe_ambos_parte_de_la_version_anterior() {
    let p = Prueba::nueva();
    let (viejo, nuevo) = modificado(&p);
    let inf = p.enviar(
        OpcionesReceptor {
            si_existe: SiExiste::Ambos,
            ..OpcionesReceptor::default()
        },
        0,
    );
    assert!(inf.sin_errores(), "{:?}", inf.fallidos);
    assert_eq!(fs::read(p.copia("datos.bin")).unwrap(), viejo);
    assert_eq!(fs::read(p.copia("datos (1).bin")).unwrap(), nuevo);
    assert!(inf.bytes_delta > 7 << 20, "{inf:?}");
}

#[test]
fn varios_flujos_copian_un_arbol_identico() {
    let p = Prueba::nueva();
    for i in 0..200 {
        escribir(
            &p.origen.join(format!("c{}/f{i}.bin", i % 7)),
            &ruido(100 + i * 397, i as u64),
        );
    }
    for i in 0..5 {
        escribir(
            &p.origen.join(format!("grandes/g{i}.bin")),
            &ruido((3 << 20) + i * 1000, 50 + i as u64),
        );
    }
    let inf = p.enviar(OpcionesReceptor::default(), 4);
    assert!(inf.sin_errores(), "{:?}", inf.fallidos);
    assert_eq!(inf.escritos, 205);
    for i in 0..200 {
        assert_eq!(
            fs::read(p.copia(&format!("c{}/f{i}.bin", i % 7))).unwrap(),
            ruido(100 + i * 397, i as u64)
        );
    }
    for i in 0..5 {
        assert_eq!(
            fs::read(p.copia(&format!("grandes/g{i}.bin"))).unwrap(),
            ruido((3 << 20) + i * 1000, 50 + i as u64)
        );
    }
    assert_eq!(temporales(&p.destino), 0);
    // La segunda vez no viaja nada, también con varios flujos.
    let inf = p.enviar(OpcionesReceptor::default(), 4);
    assert_eq!(inf.bytes_datos, 0);
    assert_eq!(inf.ya_estaban, 205);
}

#[test]
fn varios_flujos_con_el_origen_en_el_agente() {
    let p = Prueba::nueva();
    for i in 0..30 {
        escribir(
            &p.origen.join(format!("f{i}")),
            &ruido(5000 + i * 7, i as u64),
        );
    }
    escribir(&p.origen.join("g.bin"), &ruido(5 << 20, 9));
    let (mut a, mut b) = transporte::par_multiple();
    let h = std::thread::spawn(move || servir(&mut b, None));
    let abrir = Abrir {
        id: 10,
        flujos: 3,
        papel: Papel::Emisor {
            origenes: vec![p.origen.to_str().unwrap().as_bytes().to_vec()],
            opciones: OpcionesEmisor::default(),
        },
    };
    let inf = cliente(
        &mut a,
        &abrir,
        LadoLocal::Receptor(ConfigReceptor {
            destino: p.destino.clone(),
            origenes: 1,
            dentro: true,
            opciones: OpcionesReceptor::default(),
            id: 10,
            carpeta_diario: Some(p.diarios.clone()),
            confinar: true,
        }),
        Arc::new(Progreso::default()),
    )
    .unwrap();
    drop(a);
    h.join().unwrap().unwrap();
    assert!(inf.sin_errores(), "{:?}", inf.fallidos);
    assert_eq!(inf.escritos, 31);
    assert_eq!(
        fs::read(p.copia("g.bin")).unwrap(),
        ruido(5 << 20, 9),
        "el grande"
    );
}

// --- Carpetas compartidas ---

struct Compartida {
    _dir: tempfile::TempDir,
    raiz: PathBuf,
    fuera: PathBuf,
    origen: PathBuf,
}

impl Compartida {
    fn nueva() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let raiz = dir.path().join("Compartida");
        let fuera = dir.path().join("fuera");
        let origen = dir.path().join("origen");
        fs::create_dir_all(&raiz).unwrap();
        fs::create_dir_all(&fuera).unwrap();
        fs::create_dir_all(&origen).unwrap();
        escribir(&origen.join("a.txt"), b"hola");
        Self {
            raiz,
            fuera,
            origen,
            _dir: dir,
        }
    }

    fn politica(&self) -> Politica {
        Politica {
            carpeta_diario: None,
            raices: Some(vec![Raiz {
                nombre: "Compartida".into(),
                ruta: self.raiz.clone(),
            }]),
        }
    }

    /// Envía `origen` a la ruta remota `destino` de un agente con carpetas
    /// compartidas.
    fn enviar_a(&self, destino: &[u8]) -> (Result<Informe, ErrorRed>, Result<Informe, ErrorRed>) {
        let politica = self.politica();
        let (mut a, mut b) = transporte::par();
        let h = std::thread::spawn(move || servir_con(&mut b, &politica));
        let abrir = Abrir {
            id: 3,
            flujos: 0,
            papel: Papel::Receptor {
                destino: destino.to_vec(),
                origenes: 1,
                dentro: true,
                opciones: OpcionesReceptor::default(),
            },
        };
        let r = cliente(
            &mut a,
            &abrir,
            LadoLocal::Emisor(ConfigEmisor {
                origenes: vec![self.origen.clone()],
                opciones: OpcionesEmisor::default(),
                optimizar: true,
            }),
            Arc::new(Progreso::default()),
        );
        drop(a);
        (r, h.join().unwrap())
    }

    #[cfg(unix)]
    fn pedir(&self, origen: &[u8]) -> Result<Informe, ErrorRed> {
        let politica = self.politica();
        let (mut a, mut b) = transporte::par();
        let h = std::thread::spawn(move || servir_con(&mut b, &politica));
        let abrir = Abrir {
            id: 4,
            flujos: 0,
            papel: Papel::Emisor {
                origenes: vec![origen.to_vec()],
                opciones: OpcionesEmisor {
                    seguir_enlaces: true,
                    ..OpcionesEmisor::default()
                },
            },
        };
        let destino = self.fuera.join("pedido");
        let r = cliente(
            &mut a,
            &abrir,
            LadoLocal::Receptor(ConfigReceptor {
                destino,
                origenes: 1,
                dentro: true,
                opciones: OpcionesReceptor::default(),
                id: 4,
                carpeta_diario: None,
                confinar: true,
            }),
            Arc::new(Progreso::default()),
        );
        drop(a);
        let _ = h.join().unwrap();
        r
    }
}

#[test]
fn las_rutas_van_dentro_de_la_carpeta_compartida() {
    let c = Compartida::nueva();
    // Vacía: la carpeta por defecto.
    let (r, ra) = c.enviar_a(b"");
    r.unwrap();
    ra.unwrap();
    assert_eq!(fs::read(c.raiz.join("origen/a.txt")).unwrap(), b"hola");
    // Por su nombre, y una subcarpeta.
    let (r, _) = c.enviar_a(b"Compartida/sub/");
    r.unwrap();
    assert_eq!(fs::read(c.raiz.join("sub/origen/a.txt")).unwrap(), b"hola");
}

#[test]
fn una_ruta_fuera_de_la_carpeta_compartida_se_rechaza() {
    let c = Compartida::nueva();
    let fuera = c.fuera.to_str().unwrap().as_bytes().to_vec();
    for mala in [
        b"Compartida/../fuera".to_vec(),
        b"../fuera".to_vec(),
        b"Otra/cosa".to_vec(),
        fuera,
    ] {
        let (r, ra) = c.enviar_a(&mala);
        assert!(
            matches!(r, Err(ErrorRed::Remoto(_))),
            "{}: {r:?}",
            String::from_utf8_lossy(&mala)
        );
        assert!(ra.is_err());
    }
    assert_eq!(fs::read_dir(&c.fuera).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn un_enlace_dentro_de_la_carpeta_compartida_no_saca_de_ella() {
    let c = Compartida::nueva();
    std::os::unix::fs::symlink(&c.fuera, c.raiz.join("escape")).unwrap();
    // Escribir a través del enlace: rechazado al abrir.
    let (r, _) = c.enviar_a(b"Compartida/escape/");
    assert!(matches!(r, Err(ErrorRed::Remoto(_))), "{r:?}");
    assert_eq!(fs::read_dir(&c.fuera).unwrap().count(), 0);
    // Leer a través del enlace (aunque se pida seguir enlaces): rechazado.
    escribir(&c.fuera.join("secreto.txt"), b"no");
    let r = c.pedir(b"Compartida/escape");
    assert!(matches!(r, Err(ErrorRed::Remoto(_))), "{r:?}");
    assert!(!c.fuera.join("pedido").exists());
}

#[cfg(unix)]
#[test]
fn un_emisor_malicioso_no_escribe_a_traves_de_un_enlace_que_crea() {
    // «e → fuera» seguido de «e/x.txt»: con el destino confinado, el fichero
    // falla y fuera no aparece nada.
    let c = Compartida::nueva();
    let politica = c.politica();
    let (mut a, mut b) = transporte::par();
    let h = std::thread::spawn(move || servir_con(&mut b, &politica));
    let mut s = sesion::saludar(a.flujo_principal().unwrap()).unwrap();
    let abrir = Abrir {
        id: 5,
        flujos: 0,
        papel: Papel::Receptor {
            destino: Vec::new(),
            origenes: 1,
            dentro: true,
            opciones: OpcionesReceptor::default(),
        },
    };
    s.escritor
        .escribir(tipo::ABRIR, &abrir.codificar())
        .unwrap();
    s.escritor.vaciar().unwrap();
    assert_eq!(s.lector.leer().unwrap().tipo, tipo::LISTO);
    let objetivo = c.fuera.to_str().unwrap().as_bytes().to_vec();
    let m = Manifiesto {
        entradas: vec![
            Entrada {
                id: 0,
                ruta: b"e".to_vec(),
                tamano: 0,
                mtime_s: 0,
                mtime_ns: 0,
                modo: 0,
                clase: ClaseEntrada::Enlace { objetivo },
            },
            Entrada {
                id: 1,
                ruta: b"e/x.txt".to_vec(),
                tamano: 3,
                mtime_s: 0,
                mtime_ns: 0,
                modo: 0,
                clase: ClaseEntrada::Fichero { huella: [0; 32] },
            },
        ],
    };
    s.escritor
        .escribir(tipo::MANIFIESTO, &m.codificar())
        .unwrap();
    s.escritor.vaciar().unwrap();
    let t = s.lector.leer().unwrap();
    assert_eq!(t.tipo, tipo::RESPUESTA);
    let r = Respuesta::decodificar(&t.cuerpo).unwrap();
    assert!(
        matches!(r.items[1].1, Necesita::Fallida { .. }),
        "{:?}",
        r.items
    );
    drop(s);
    drop(a);
    let _ = h.join().unwrap();
    assert_eq!(fs::read_dir(&c.fuera).unwrap().count(), 0);
}
