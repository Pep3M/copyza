// SPDX-License-Identifier: GPL-3.0-or-later

//! Instancia única (fase3 §7.G) con dos «procesos» en el mismo: cada llamada a
//! `arrancar` abre su propio cerrojo, y los cerrojos de fichero son de cada
//! apertura. Los puertos los da el sistema, así que nada choca.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;
use std::time::Duration;

use copyza_app::argumentos::{Encargo, Pedido};
use copyza_app::instancia::{Arranque, Instancia};

const PLAZO: Duration = Duration::from_secs(60);

/// Como `copyza-app ORIGEN... DESTINO`.
fn arrancar(carpeta: &Path, rutas: &[PathBuf], plazo: Duration) -> Arranque {
    copyza_app::instancia::arrancar(carpeta, &Pedido::directo(rutas.to_vec()), plazo)
}

fn primera(carpeta: &Path) -> Instancia {
    match arrancar(carpeta, &[], PLAZO) {
        Arranque::Primera(i) => i,
        otro => panic!("se esperaba la primera instancia: {otro:?}"),
    }
}

fn rutas(v: &[&str]) -> Vec<PathBuf> {
    v.iter()
        .map(|r| std::path::absolute(r).expect("ruta"))
        .collect()
}

#[test]
fn la_segunda_entrega_sus_rutas_y_sale() {
    let t = tempfile::tempdir().expect("tmp");
    let mut uno = primera(t.path());
    let (tx, rx) = channel();
    uno.escuchar(move |p| tx.send(p.rutas).is_ok())
        .expect("escuchar");

    let dos = arrancar(t.path(), &rutas(&["/a b/ñ", "/destino"]), PLAZO);
    assert!(matches!(dos, Arranque::Entregada), "{dos:?}");
    assert_eq!(rx.recv_timeout(PLAZO), Ok(rutas(&["/a b/ñ", "/destino"])));

    // Una ruta relativa llega absoluta: la primera tiene otra carpeta.
    let tres = arrancar(t.path(), &[PathBuf::from("x"), PathBuf::from("y")], PLAZO);
    assert!(matches!(tres, Arranque::Entregada), "{tres:?}");
    assert_eq!(rx.recv_timeout(PLAZO), Ok(rutas(&["x", "y"])));

    // Sin rutas, solo se pide enseñar la ventana.
    let cuatro = arrancar(t.path(), &[], PLAZO);
    assert!(matches!(cuatro, Arranque::Entregada), "{cuatro:?}");
    assert_eq!(rx.recv_timeout(PLAZO), Ok(Vec::new()));
}

#[test]
fn el_encargo_y_mover_llegan_con_las_rutas() {
    let t = tempfile::tempdir().expect("tmp");
    let mut uno = primera(t.path());
    let (tx, rx) = channel();
    uno.escuchar(move |p| tx.send(p).is_ok()).expect("escuchar");
    let pedido = Pedido {
        encargo: Encargo::Nueva,
        mover: true,
        rutas: rutas(&["/a", "/b c"]),
    };
    let dos = copyza_app::instancia::arrancar(t.path(), &pedido, PLAZO);
    assert!(matches!(dos, Arranque::Entregada), "{dos:?}");
    assert_eq!(rx.recv_timeout(PLAZO), Ok(pedido));
    let hacia = Pedido {
        encargo: Encargo::Hacia,
        mover: false,
        rutas: rutas(&["/destino"]),
    };
    let tres = copyza_app::instancia::arrancar(t.path(), &hacia, PLAZO);
    assert!(matches!(tres, Arranque::Entregada), "{tres:?}");
    assert_eq!(rx.recv_timeout(PLAZO), Ok(hacia));
}

#[test]
fn la_segunda_espera_a_que_la_primera_abra_su_ventana() {
    let t = tempfile::tempdir().expect("tmp");
    let mut uno = primera(t.path());
    let carpeta = t.path().to_owned();
    let dos = std::thread::spawn(move || arrancar(&carpeta, &rutas(&["/a", "/b"]), PLAZO));
    let (tx, rx) = channel();
    uno.escuchar(move |p| tx.send(p.rutas).is_ok())
        .expect("escuchar");
    assert!(matches!(dos.join(), Ok(Arranque::Entregada)));
    assert_eq!(rx.recv_timeout(PLAZO), Ok(rutas(&["/a", "/b"])));
}

#[test]
fn al_cerrarse_la_primera_la_siguiente_ocupa_su_lugar() {
    let t = tempfile::tempdir().expect("tmp");
    let mut uno = primera(t.path());
    // Se está cerrando: rechaza las rutas, y el que llega no las pierde.
    let (tx, rx) = channel();
    uno.escuchar(move |_| {
        let _ = tx.send(());
        false
    })
    .expect("escuchar");
    let carpeta = t.path().to_owned();
    let dos = std::thread::spawn(move || arrancar(&carpeta, &rutas(&["/a", "/b"]), PLAZO));
    assert_eq!(rx.recv_timeout(PLAZO), Ok(()));
    drop(uno);
    assert!(matches!(dos.join(), Ok(Arranque::Primera(_))));
}

#[test]
fn los_restos_de_un_proceso_muerto_no_estorban() {
    let t = tempfile::tempdir().expect("tmp");
    std::fs::write(t.path().join("instancia"), "1\ntestigo\n").expect("escribir");
    std::fs::write(t.path().join("instancia.cerrojo"), "").expect("escribir");
    std::fs::write(t.path().join(".instancia.tmp"), "medio").expect("escribir");
    drop(primera(t.path()));
    // Al salir bien no queda el testigo.
    assert!(!t.path().join("instancia").exists());
}

#[test]
fn si_la_primera_no_contesta_se_sigue_aparte() {
    let t = tempfile::tempdir().expect("tmp");
    let _uno = primera(t.path()); // nunca escucha
    let dos = arrancar(t.path(), &rutas(&["/a", "/b"]), Duration::from_millis(100));
    assert!(matches!(dos, Arranque::Aparte(_)), "{dos:?}");
}

#[test]
fn sin_el_testigo_no_se_acepta_nada() {
    let t = tempfile::tempdir().expect("tmp");
    let mut uno = primera(t.path());
    let (tx, rx) = channel();
    uno.escuchar(move |p| tx.send(p.rutas).is_ok())
        .expect("escuchar");
    let datos = std::fs::read_to_string(t.path().join("instancia")).expect("datos");
    let puerto: u16 = datos
        .lines()
        .next()
        .and_then(|p| p.parse().ok())
        .expect("puerto");
    let mut c = TcpStream::connect((Ipv4Addr::LOCALHOST, puerto)).expect("conectar");
    c.write_all(b"otro\nfin\n").expect("mandar");
    let mut respuesta = Vec::new();
    // Cerrada sin decir nada (o de golpe, si quedaba algo por leer).
    let _ = c.read_to_end(&mut respuesta);
    assert_eq!(respuesta, b"");
    drop(uno);
    assert!(rx.try_recv().is_err());
}

#[cfg(unix)]
#[test]
fn el_testigo_solo_lo_lee_el_usuario() {
    use std::os::unix::fs::PermissionsExt;
    let t = tempfile::tempdir().expect("tmp");
    let _uno = primera(t.path());
    let m = std::fs::metadata(t.path().join("instancia")).expect("datos");
    assert_eq!(m.permissions().mode() & 0o777, 0o600);
}
