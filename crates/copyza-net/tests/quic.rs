// SPDX-License-Identifier: GPL-3.0-or-later

//! QUIC por el bucle local (127.0.0.1): copias con varios flujos, equipos
//! emparejados y lo que se rechaza (fase5 §11-§12). Ningún puerto fuera de
//! 127.0.0.1, sin mDNS.

#![allow(clippy::unwrap_used)] // Ayudantes de test fuera de `#[test]`.

use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use copyza_net::emisor::ConfigEmisor;
use copyza_net::emparejar::{self, Propio, Propuesta};
use copyza_net::equipos::{Huella, Identidad};
use copyza_net::mensaje::{Abrir, OpcionesEmisor, OpcionesReceptor, Papel};
use copyza_net::quic::{ALPN_COPIA, ALPN_EMPAREJAR, Admision, ConexionQuic, Escucha, Reactor};
use copyza_net::trama::{EscritorTramas, LectorTramas};
use copyza_net::{ErrorRed, Informe, LadoLocal, Politica, Progreso, Raiz, cliente, servir_con};

const LOCAL: &str = "127.0.0.1:0";

fn local() -> SocketAddr {
    LOCAL.parse().unwrap()
}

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

/// Dos equipos: «a» (el agente que escucha, con una carpeta compartida) y
/// «b» (el que copia).
struct Dos {
    _dir: tempfile::TempDir,
    reactor: Arc<Reactor>,
    a: Identidad,
    b: Identidad,
    compartida: PathBuf,
    origen: PathBuf,
    diarios: PathBuf,
}

impl Dos {
    fn nuevos() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let compartida = dir.path().join("Compartida");
        let origen = dir.path().join("origen");
        fs::create_dir_all(&compartida).unwrap();
        fs::create_dir_all(&origen).unwrap();
        Self {
            reactor: Reactor::nuevo().unwrap(),
            a: Identidad::generar().unwrap(),
            b: Identidad::generar().unwrap(),
            compartida,
            origen,
            diarios: dir.path().join("diarios"),
            _dir: dir,
        }
    }

    /// El agente de «a», que solo admite las huellas de `admitidas`, sirve
    /// una conexión en otro hilo.
    fn agente(
        &self,
        admitidas: Vec<Huella>,
    ) -> (
        SocketAddr,
        std::thread::JoinHandle<Result<Informe, ErrorRed>>,
    ) {
        let admision = Admision::Fijadas(Arc::new(move |h| admitidas.contains(h)));
        let escucha =
            Escucha::nueva(&self.reactor, local(), &self.a, admision, ALPN_COPIA).unwrap();
        let direccion = escucha.direccion().unwrap();
        let politica = Politica {
            carpeta_diario: Some(self.diarios.clone()),
            raices: Some(vec![Raiz {
                nombre: "Compartida".into(),
                ruta: self.compartida.clone(),
            }]),
        };
        let h = std::thread::spawn(move || {
            let mut c = escucha.aceptar().ok_or(ErrorRed::Cerrada)??;
            servir_con(&mut c, &politica)
        });
        (direccion, h)
    }

    fn conectar(&self, direccion: SocketAddr, esperada: Huella) -> Result<ConexionQuic, ErrorRed> {
        ConexionQuic::conectar(
            &self.reactor,
            direccion,
            &self.b,
            Some(esperada),
            ALPN_COPIA,
            "a",
        )
    }

    fn enviar(
        &self,
        conexion: Result<ConexionQuic, ErrorRed>,
        destino: &[u8],
        flujos: u8,
    ) -> Result<Informe, ErrorRed> {
        let mut c = conexion?;
        let abrir = Abrir {
            id: 0x9c,
            flujos,
            papel: Papel::Receptor {
                destino: destino.to_vec(),
                origenes: 1,
                dentro: true,
                opciones: OpcionesReceptor::default(),
            },
        };
        cliente(
            &mut c,
            &abrir,
            LadoLocal::Emisor(ConfigEmisor {
                origenes: vec![self.origen.clone()],
                opciones: OpcionesEmisor::default(),
                optimizar: true,
            }),
            Arc::new(Progreso::default()),
        )
    }
}

#[test]
fn copia_por_quic_con_varios_flujos() {
    let d = Dos::nuevos();
    let mut esperado = Vec::new();
    for i in 0..60u64 {
        let datos = ruido(1000 + (i as usize) * 997, i);
        let rel = format!("c{}/f{i}.bin", i % 4);
        escribir(&d.origen.join(&rel), &datos);
        esperado.push((rel, datos));
    }
    let grande = ruido(9 << 20, 99);
    escribir(&d.origen.join("grande.bin"), &grande);
    esperado.push(("grande.bin".into(), grande));
    let (dir, h) = d.agente(vec![d.b.huella()]);
    let r = d.enviar(d.conectar(dir, d.a.huella()), b"", 4);
    let informe = r.unwrap();
    h.join().unwrap().unwrap();
    assert_eq!(informe.ficheros, 61);
    // El optimizador del emisor (Fase 6) anota de dónde parte cada palanca:
    // el nivel de zstd, el paquete y los cuatro flujos.
    let perfil: Vec<_> = informe
        .ajustes
        .decisiones
        .iter()
        .filter(|d| matches!(d.motivo, copyza_opt::Motivo::Perfil))
        .map(|d| (d.palanca, d.a))
        .collect();
    assert!(
        perfil.contains(&(copyza_opt::IdPalanca::Flujos, 4)),
        "{perfil:?}"
    );
    assert!(
        perfil.contains(&(copyza_opt::IdPalanca::Paquete, 4 << 20)),
        "{perfil:?}"
    );
    assert!(
        perfil
            .iter()
            .any(|p| p.0 == copyza_opt::IdPalanca::NivelZstd),
        "{perfil:?}"
    );
    for (rel, datos) in esperado {
        assert_eq!(
            fs::read(d.compartida.join("origen").join(&rel)).unwrap(),
            datos
        );
    }
}

#[test]
fn un_equipo_no_emparejado_se_rechaza() {
    let d = Dos::nuevos();
    escribir(&d.origen.join("a.txt"), b"hola");
    // El agente no admite a «b».
    let (dir, h) = d.agente(vec![[7; 32]]);
    let r = d.enviar(d.conectar(dir, d.a.huella()), b"", 2);
    assert!(matches!(r, Err(ErrorRed::Seguridad(_))), "{r:?}");
    assert!(matches!(h.join().unwrap(), Err(ErrorRed::Seguridad(_))));
    assert_eq!(fs::read_dir(&d.compartida).unwrap().count(), 0);
}

#[test]
fn una_clave_cambiada_se_rechaza() {
    let d = Dos::nuevos();
    escribir(&d.origen.join("a.txt"), b"hola");
    // «b» tiene fijada otra huella para «a» (reinstalado, o un impostor).
    let (dir, h) = d.agente(vec![d.b.huella()]);
    let otra = Identidad::generar().unwrap().huella();
    let r = d.enviar(d.conectar(dir, otra), b"", 2);
    match r {
        Err(ErrorRed::Seguridad(m)) => assert!(m.contains("cambió"), "{m}"),
        r => panic!("{r:?}"),
    }
    assert!(h.join().unwrap().is_err());
    assert_eq!(fs::read_dir(&d.compartida).unwrap().count(), 0);
}

#[test]
fn una_ruta_fuera_de_la_carpeta_compartida_se_rechaza_por_quic() {
    let d = Dos::nuevos();
    escribir(&d.origen.join("a.txt"), b"hola");
    for mala in [&b"Compartida/../fuera"[..], b"Otra/x", b"/tmp"] {
        let (dir, h) = d.agente(vec![d.b.huella()]);
        let r = d.enviar(d.conectar(dir, d.a.huella()), mala, 2);
        assert!(matches!(r, Err(ErrorRed::Remoto(_))), "{r:?}");
        assert!(h.join().unwrap().is_err());
    }
    assert_eq!(fs::read_dir(&d.compartida).unwrap().count(), 0);
}

/// Empareja «a» (espera) y «b» (inicia) con lo que confirme cada uno.
fn emparejar_con(
    d: &Dos,
    si_a: bool,
    si_b: bool,
) -> (Result<Propuesta, ErrorRed>, Result<Propuesta, ErrorRed>) {
    let escucha = Escucha::nueva(
        &d.reactor,
        local(),
        &d.a,
        Admision::Emparejar,
        ALPN_EMPAREJAR,
    )
    .unwrap();
    let dir = escucha.direccion().unwrap();
    let a = d.a.clone();
    let h = std::thread::spawn(move || {
        let propio = Propio {
            nombre: "equipo-a".into(),
            puerto: 47017,
        };
        emparejar::esperar(&escucha, &a, &propio, &mut |_| si_a)
    });
    let propio = Propio {
        nombre: "equipo-b".into(),
        puerto: 47099,
    };
    let rb = emparejar::iniciar(&d.reactor, dir, &d.b, &propio, &mut |_| si_b);
    (h.join().unwrap(), rb)
}

#[test]
fn emparejar_da_el_mismo_codigo_y_las_huellas_de_verdad() {
    let d = Dos::nuevos();
    let (ra, rb) = emparejar_con(&d, true, true);
    let (pa, pb) = (ra.expect("a"), rb.expect("b"));
    assert_eq!(pa.codigo, pb.codigo);
    assert_eq!(pa.huella, d.b.huella());
    assert_eq!(pb.huella, d.a.huella());
    assert_eq!(pa.nombre, "equipo-b");
    assert_eq!(pb.nombre, "equipo-a");
    // Cada uno apunta al agente del otro.
    assert_eq!(pa.direccion.port(), 47099);
    assert_eq!(pb.direccion.port(), 47017);
    // Otra sesión, otro código (casi siempre: 1 entre un millón).
    let (ra2, _) = emparejar_con(&d, true, true);
    let _ = ra2.unwrap();
}

#[test]
fn un_codigo_que_no_coincide_no_empareja_a_nadie() {
    let d = Dos::nuevos();
    // La persona de «a» ve un código distinto del de «b» y dice que no.
    let (ra, rb) = emparejar_con(&d, false, true);
    assert!(matches!(ra, Err(ErrorRed::Seguridad(_))), "{ra:?}");
    assert!(matches!(rb, Err(ErrorRed::Seguridad(_))), "{rb:?}");
    // Y al revés.
    let (ra, rb) = emparejar_con(&d, true, false);
    assert!(ra.is_err());
    assert!(rb.is_err());
}

#[test]
fn una_trama_grande_antes_de_emparejar_se_rechaza() {
    let d = Dos::nuevos();
    let escucha = Escucha::nueva(
        &d.reactor,
        local(),
        &d.a,
        Admision::Emparejar,
        ALPN_EMPAREJAR,
    )
    .unwrap();
    let dir = escucha.direccion().unwrap();
    let a = d.a.clone();
    let h = std::thread::spawn(move || {
        let propio = Propio {
            nombre: "a".into(),
            puerto: 1,
        };
        emparejar::esperar(&escucha, &a, &propio, &mut |_| true)
    });
    let c = ConexionQuic::conectar(&d.reactor, dir, &d.b, None, ALPN_EMPAREJAR, "a").unwrap();
    let f = c.abrir().unwrap();
    let mut e = EscritorTramas::nuevo(f.escritura);
    let mut l = LectorTramas::nuevo(f.lectura);
    e.escribir_preambulo().unwrap();
    e.escribir(0x40, &vec![0u8; 64 * 1024]).unwrap();
    e.vaciar().unwrap();
    let _ = l.leer_preambulo();
    let r = h.join().unwrap();
    assert!(
        matches!(r, Err(ErrorRed::TramaDanada(_) | ErrorRed::Protocolo(_))),
        "{r:?}"
    );
}
