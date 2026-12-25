// SPDX-License-Identifier: GPL-3.0-or-later

//! Transferencias completas por el transporte en memoria: el agente
//! (`servir`) en un hilo y el cliente en otro, como lo harían por SSH.
//! Cortes, tramas dañadas, versiones incompatibles, deduplicación,
//! compresión, conflictos y rutas maliciosas.

#![allow(clippy::unwrap_used)] // Ayudantes de test fuera de `#[test]`.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use copyza_net::emisor::ConfigEmisor;
use copyza_net::mensaje::{
    Abrir, ClaseEntrada, Entrada, Manifiesto, Necesita, OpcionesEmisor, OpcionesReceptor, Papel,
    Respuesta, Saludo, SiExiste, tipo,
};
use copyza_net::receptor::ConfigReceptor;
use copyza_net::transporte::{self, Corruptor, Cortador, Memoria, Transporte};
use copyza_net::{ErrorRed, Informe, LadoLocal, Progreso, cliente, servir, sesion};

/// Bytes pseudoaleatorios (no comprimen).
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

/// Texto que comprime bien.
fn texto(n: usize) -> Vec<u8> {
    b"fn copiar(origen: &Path, destino: &Path) -> io::Result<u64> { todo }\n"
        .iter()
        .copied()
        .cycle()
        .take(n)
        .collect()
}

fn escribir(ruta: &Path, datos: &[u8]) {
    fs::create_dir_all(ruta.parent().unwrap()).unwrap();
    fs::write(ruta, datos).unwrap();
}

/// Árbol de origen: pequeños, uno vacío, uno grande que comprime y otro que
/// no, carpetas anidadas y vacías.
fn arbol(raiz: &Path) {
    for i in 0..60 {
        let datos = if i % 2 == 0 {
            texto(100 + i * 37)
        } else {
            ruido(50 + i * 101, i as u64)
        };
        escribir(&raiz.join(format!("c{}/f{i}.txt", i % 4)), &datos);
    }
    escribir(&raiz.join("vacio.dat"), b"");
    escribir(&raiz.join("grande/texto.log"), &texto(5 << 20));
    escribir(&raiz.join("grande/ruido.bin"), &ruido(3 << 20, 99));
    fs::create_dir_all(raiz.join("sin_nada/dentro")).unwrap();
}

/// Contenido de un árbol: ruta relativa → bytes (`None` en carpetas).
fn contenido(raiz: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut m = BTreeMap::new();
    let mut pila = vec![raiz.to_path_buf()];
    while let Some(c) = pila.pop() {
        for e in fs::read_dir(&c).unwrap() {
            let e = e.unwrap();
            let p = e.path();
            let rel = p.strip_prefix(raiz).unwrap().to_path_buf();
            let t = e.file_type().unwrap();
            if t.is_dir() {
                m.insert(rel, None);
                pila.push(p);
            } else {
                m.insert(rel, Some(fs::read(&p).unwrap()));
            }
        }
    }
    m
}

fn temporales(raiz: &Path) -> Vec<PathBuf> {
    contenido(raiz)
        .into_keys()
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(".copyza-"))
        })
        .collect()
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

    fn abrir(&self, opciones: OpcionesReceptor) -> Abrir {
        Abrir {
            id: 0x5eed,
            flujos: 0,
            papel: Papel::Receptor {
                destino: self.destino.to_str().unwrap().as_bytes().to_vec(),
                origenes: 1,
                dentro: true,
                opciones,
            },
        }
    }

    /// Envía el origen al destino con el agente en otro hilo.
    fn enviar_con(
        &self,
        cliente_lado: Memoria,
        mut agente: Memoria,
        receptor: OpcionesReceptor,
        emisor: OpcionesEmisor,
    ) -> (Result<Informe, ErrorRed>, Result<Informe, ErrorRed>) {
        let diarios = self.diarios.clone();
        let h = std::thread::spawn(move || servir(&mut agente, Some(diarios)));
        let mut c = cliente_lado;
        let r = cliente(
            &mut c,
            &self.abrir(receptor),
            LadoLocal::Emisor(ConfigEmisor {
                origenes: vec![self.origen.clone()],
                opciones: emisor,
                optimizar: true,
            }),
            Arc::new(Progreso::default()),
        );
        drop(c);
        let ra = h.join().unwrap();
        (r, ra)
    }

    fn enviar(&self) -> Informe {
        let (a, b) = transporte::par();
        let (r, ra) = self.enviar_con(a, b, OpcionesReceptor::default(), OpcionesEmisor::default());
        ra.unwrap();
        r.unwrap()
    }

    fn copia(&self) -> PathBuf {
        self.destino.join("origen")
    }

    fn comprobar_identico(&self) {
        assert_eq!(contenido(&self.origen), contenido(&self.copia()));
        assert!(temporales(&self.destino).is_empty());
    }
}

#[test]
fn copia_completa_identica_y_sin_restos() {
    let p = Prueba::nueva();
    arbol(&p.origen);
    let inf = p.enviar();
    p.comprobar_identico();
    assert!(inf.sin_errores(), "{:?}", inf.fallidos);
    assert_eq!(inf.ficheros, 63);
    assert_eq!(inf.escritos, 63);
    // El texto grande comprime; el ruido no.
    assert!(inf.bytes_datos_en_red < inf.bytes_datos * 3 / 4, "{inf:?}");
    // Terminada sin errores: el diario se borra.
    let quedan = fs::read_dir(&p.diarios).map_or(0, |d| d.count());
    assert_eq!(quedan, 0);
}

#[test]
fn la_segunda_vez_no_se_envia_nada() {
    let p = Prueba::nueva();
    arbol(&p.origen);
    p.enviar();
    let inf = p.enviar();
    p.comprobar_identico();
    assert_eq!(inf.bytes_datos, 0, "{inf:?}");
    assert_eq!(inf.ya_estaban, 63);
}

#[test]
fn sin_compresion_y_extensiones_comprimidas() {
    let p = Prueba::nueva();
    escribir(&p.origen.join("parece.jpg"), &texto(2 << 20));
    escribir(&p.origen.join("texto.txt"), &texto(2 << 20));
    let (a, b) = transporte::par();
    let (r, ra) = p.enviar_con(
        a,
        b,
        OpcionesReceptor::default(),
        OpcionesEmisor {
            compresion: None,
            seguir_enlaces: false,
        },
    );
    ra.unwrap();
    let inf = r.unwrap();
    assert_eq!(inf.bytes_datos_en_red, inf.bytes_datos);
    p.comprobar_identico();

    // Con compresión: el .txt sí, el .jpg no (aunque comprimiría).
    let p = Prueba::nueva();
    escribir(&p.origen.join("parece.jpg"), &texto(2 << 20));
    let inf = p.enviar();
    assert_eq!(inf.bytes_datos_en_red, inf.bytes_datos);
    let p = Prueba::nueva();
    escribir(&p.origen.join("texto.txt"), &texto(2 << 20));
    let inf = p.enviar();
    assert!(inf.bytes_datos_en_red < inf.bytes_datos / 10, "{inf:?}");
}

#[test]
fn deduplicacion_en_la_transferencia_y_en_el_destino() {
    let p = Prueba::nueva();
    let a = ruido(300 * 1024, 1);
    let d = ruido(300 * 1024, 2);
    escribir(&p.origen.join("a.bin"), &a);
    escribir(&p.origen.join("sub/b.bin"), &a);
    escribir(&p.origen.join("sub/c.bin"), &a);
    escribir(&p.origen.join("d.bin"), &d);
    // `d` ya está en el destino, con otro nombre.
    escribir(&p.destino.join("previo/d-copia.bin"), &d);
    let inf = p.enviar();
    p.comprobar_identico_salvo_previo();
    assert_eq!(inf.bytes_datos, a.len() as u64, "{inf:?}");
    assert_eq!(inf.copiados_en_destino, 3, "{inf:?}");
    assert_eq!(inf.escritos, 1);
}

impl Prueba {
    fn comprobar_identico_salvo_previo(&self) {
        assert_eq!(contenido(&self.origen), contenido(&self.copia()));
        assert!(temporales(&self.destino).is_empty());
    }
}

#[test]
fn conflictos_saltar_y_reemplazar() {
    let p = Prueba::nueva();
    escribir(&p.origen.join("x.txt"), b"nuevo");
    escribir(&p.copia().join("x.txt"), b"viejo, distinto");
    let inf = p.enviar();
    assert_eq!(inf.saltados, 1);
    assert_eq!(
        fs::read(p.copia().join("x.txt")).unwrap(),
        b"viejo, distinto"
    );

    let (a, b) = transporte::par();
    let (r, ra) = p.enviar_con(
        a,
        b,
        OpcionesReceptor {
            si_existe: SiExiste::Reemplazar,
            ..OpcionesReceptor::default()
        },
        OpcionesEmisor::default(),
    );
    ra.unwrap();
    assert_eq!(r.unwrap().escritos, 1);
    p.comprobar_identico();

    let (a, b) = transporte::par();
    escribir(&p.copia().join("x.txt"), b"otra cosa");
    let (r, ra) = p.enviar_con(
        a,
        b,
        OpcionesReceptor {
            si_existe: SiExiste::Ambos,
            ..OpcionesReceptor::default()
        },
        OpcionesEmisor::default(),
    );
    ra.unwrap();
    assert_eq!(r.unwrap().escritos, 1);
    assert_eq!(fs::read(p.copia().join("x (1).txt")).unwrap(), b"nuevo");
    assert_eq!(fs::read(p.copia().join("x.txt")).unwrap(), b"otra cosa");
}

/// Conexión en memoria con la escritura del cliente cortada tras `limite`
/// bytes.
fn par_cortado(limite: u64) -> (Memoria, Memoria) {
    let (ae, bl, be, al) = transporte::par_de_tubos();
    (
        Memoria::con(Box::new(al), Box::new(Cortador::nuevo(ae, limite)), "a"),
        Memoria::con(Box::new(bl), Box::new(be), "b"),
    )
}

#[test]
fn corte_a_mitad_y_reanudacion_sin_reenviar_lo_confirmado() {
    let total_grande = 24u64 << 20;
    for corte in [40u64, 3_000, 200_000, 3 << 20, 13 << 20, 23 << 20] {
        let p = Prueba::nueva();
        for i in 0..40 {
            escribir(
                &p.origen.join(format!("p/{i}.txt")),
                &ruido(2000 + i * 50, i as u64),
            );
        }
        escribir(
            &p.origen.join("grande.bin"),
            &ruido(total_grande as usize, 7),
        );
        let total: u64 = contenido(&p.origen)
            .values()
            .flatten()
            .map(|v| v.len() as u64)
            .sum();

        let (a, b) = par_cortado(corte);
        let (r, ra) = p.enviar_con(
            a,
            b,
            OpcionesReceptor::default(),
            OpcionesEmisor {
                compresion: None,
                seguir_enlaces: false,
            },
        );
        assert!(r.is_err(), "corte en {corte}: el cliente tenía que fallar");
        assert!(ra.is_err(), "corte en {corte}: el agente tenía que fallar");
        // Ningún fichero con su nombre final está a medias.
        if p.copia().exists() {
            let origen = contenido(&p.origen);
            for (rel, datos) in contenido(&p.copia()) {
                if let Some(d) = datos
                    && !rel.to_string_lossy().contains(".copyza-")
                {
                    assert_eq!(
                        origen.get(&rel),
                        Some(&Some(d)),
                        "corte en {corte}: {rel:?}"
                    );
                }
            }
        }

        let inf = p.enviar();
        p.comprobar_identico();
        let reutilizado = inf.bytes_ya_estaban + inf.bytes_reanudados;
        assert_eq!(
            inf.bytes_datos + reutilizado,
            total,
            "corte en {corte}: {inf:?}"
        );
        if corte >= 13 << 20 {
            // Lo recibido del grande antes del corte no se vuelve a enviar.
            assert!(inf.bytes_reanudados >= 4 << 20, "corte en {corte}: {inf:?}");
        }
    }
}

#[test]
fn una_trama_danada_corta_sin_escribir_nada_malo() {
    for posicion in [30u64, 500, 70_000, 1 << 20, 3 << 20] {
        let p = Prueba::nueva();
        arbol(&p.origen);
        let (ae, bl, be, al) = transporte::par_de_tubos();
        let a = Memoria::con(Box::new(al), Box::new(Corruptor::nuevo(ae, posicion)), "a");
        let b = Memoria::con(Box::new(bl), Box::new(be), "b");
        let (r, ra) = p.enviar_con(a, b, OpcionesReceptor::default(), OpcionesEmisor::default());
        assert!(r.is_err(), "posición {posicion}");
        match ra {
            Err(ErrorRed::TramaDanada(_) | ErrorRed::NoEsCopyza(_)) => {}
            otro => panic!("posición {posicion}: {otro:?}"),
        }
        if p.copia().exists() {
            let origen = contenido(&p.origen);
            for (rel, datos) in contenido(&p.copia()) {
                if let Some(d) = datos
                    && !rel.to_string_lossy().contains(".copyza-")
                {
                    assert_eq!(origen.get(&rel), Some(&Some(d)), "posición {posicion}");
                }
            }
        }
        p.enviar();
        p.comprobar_identico();
    }
}

#[test]
fn version_incompatible() {
    let (mut a, mut b) = transporte::par();
    let h = std::thread::spawn(move || servir(&mut b, None));
    let futura = Saludo {
        version_min: 90,
        version_max: 99,
        ..Saludo::propio()
    };
    let r = sesion::saludar_con(a.flujo_principal().unwrap(), &futura);
    assert!(
        matches!(r, Err(ErrorRed::VersionIncompatible { .. })),
        "{r:?}"
    );
    drop(r);
    drop(a);
    let ra = h.join().unwrap();
    match ra {
        Err(e @ ErrorRed::VersionIncompatible { .. }) => {
            assert!(e.to_string().contains("actualiza copyza"), "{e}");
        }
        otro => panic!("{otro:?}"),
    }
}

#[test]
fn origen_remoto() {
    let p = Prueba::nueva();
    arbol(&p.origen);
    let (mut a, mut b) = transporte::par();
    let h = std::thread::spawn(move || servir(&mut b, None));
    let abrir = Abrir {
        id: 9,
        flujos: 0,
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
            id: 9,
            carpeta_diario: Some(p.diarios.clone()),
            confinar: true,
        }),
        Arc::new(Progreso::default()),
    )
    .unwrap();
    drop(a);
    h.join().unwrap().unwrap();
    p.comprobar_identico();
    assert_eq!(inf.escritos, 63);
}

#[test]
fn origen_remoto_que_no_existe() {
    let p = Prueba::nueva();
    let (mut a, mut b) = transporte::par();
    let h = std::thread::spawn(move || servir(&mut b, None));
    let abrir = Abrir {
        id: 9,
        flujos: 0,
        papel: Papel::Emisor {
            origenes: vec![b"/no/existe/nada".to_vec()],
            opciones: OpcionesEmisor::default(),
        },
    };
    let r = cliente(
        &mut a,
        &abrir,
        LadoLocal::Receptor(ConfigReceptor {
            destino: p.destino.clone(),
            origenes: 1,
            dentro: true,
            opciones: OpcionesReceptor::default(),
            id: 9,
            carpeta_diario: Some(p.diarios.clone()),
            confinar: true,
        }),
        Arc::new(Progreso::default()),
    );
    match r {
        Err(ErrorRed::Remoto(m)) => assert!(m.contains("no existe"), "{m}"),
        otro => panic!("{otro:?}"),
    }
    drop(a);
    assert!(h.join().unwrap().is_err());
}

#[test]
fn una_ruta_maliciosa_no_sale_del_destino() {
    let p = Prueba::nueva();
    let (mut a, mut b) = transporte::par();
    let diarios = p.diarios.clone();
    let h = std::thread::spawn(move || servir(&mut b, Some(diarios)));
    let mut s = sesion::saludar(a.flujo_principal().unwrap()).unwrap();
    s.escritor
        .escribir(
            tipo::ABRIR,
            &p.abrir(OpcionesReceptor::default()).codificar(),
        )
        .unwrap();
    s.escritor.vaciar().unwrap();
    assert_eq!(s.lector.leer().unwrap().tipo, tipo::LISTO);
    let malas: [&[u8]; 4] = [
        b"../fuera.txt",
        b"/etc/fuera.txt",
        b"a/../../fuera.txt",
        b"a//b",
    ];
    let m = Manifiesto {
        entradas: malas
            .iter()
            .enumerate()
            .map(|(i, r)| Entrada {
                id: i as u64,
                ruta: r.to_vec(),
                tamano: 3,
                mtime_s: 0,
                mtime_ns: 0,
                modo: 0,
                clase: ClaseEntrada::Fichero { huella: [0; 32] },
            })
            .collect(),
    };
    s.escritor
        .escribir(tipo::MANIFIESTO, &m.codificar())
        .unwrap();
    s.escritor.vaciar().unwrap();
    let t = s.lector.leer().unwrap();
    assert_eq!(t.tipo, tipo::RESPUESTA);
    let r = Respuesta::decodificar(&t.cuerpo).unwrap();
    assert_eq!(r.items.len(), 4);
    for (_, n) in r.items {
        assert!(matches!(n, Necesita::Fallida { .. }), "{n:?}");
    }
    drop(s);
    drop(a);
    let _ = h.join().unwrap();
    assert!(!p.destino.parent().unwrap().join("fuera.txt").exists());
}

#[test]
fn proceso_que_no_habla_copyza() {
    // Un «agente» que escribe texto: el error lo dice claro.
    let (ae, mut bl, mut be, al) = transporte::par_de_tubos();
    let h = std::thread::spawn(move || {
        let mut v = [0u8; 16];
        let _ = bl.read(&mut v);
        let _ = be.write_all(b"bash: copyza: command not found\n");
    });
    let a = Memoria::con(Box::new(al), Box::new(ae), "a");
    let mut a = a;
    let r = sesion::saludar(a.flujo_principal().unwrap());
    match r {
        Err(ErrorRed::NoEsCopyza(t)) => assert!(t.contains("command not found"), "{t}"),
        otro => panic!("{otro:?}"),
    }
    h.join().unwrap();
}
