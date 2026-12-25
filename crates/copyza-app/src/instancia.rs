// SPDX-License-Identifier: GPL-3.0-or-later

//! Una sola instancia por usuario (fase3 §2.1): el segundo `copyza-app` le
//! pasa sus rutas al que ya corre y sale.
//!
//! En una carpeta del usuario hay dos ficheros:
//!
//! - `instancia.cerrojo`: la primera instancia lo tiene cogido
//!   (`File::try_lock`) mientras vive. Lo suelta el sistema aunque el proceso
//!   muera, así que nunca queda un resto que haya que adivinar si vale.
//! - `instancia`: puerto de 127.0.0.1 y testigo aleatorio, con permisos 0600.
//!   Quien no puede leerlo (otro usuario del equipo) no puede mandar copias.
//!
//! Protocolo, por líneas: el cliente manda el testigo y espera `listo`; manda
//! `pedido ENCARGO MOVER` (qué hacer con las rutas, fase4 §6), cada ruta en
//! hexadecimal (los bytes tal cual, porque un nombre puede no ser UTF-8) y
//! `fin`; y espera `hecho`. Las rutas no salen hasta el `listo`: si la
//! primera no contesta, el que llegó puede copiar por su cuenta sin que la
//! copia se haga dos veces.
//!
//! La corrección no depende de esto (la dan los cerrojos por disco del motor):
//! si algo falla, el segundo proceso sigue como una instancia aparte.

use std::fs::{File, OpenOptions, TryLockError};
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::argumentos::{Encargo, Pedido};

const CERROJO: &str = "instancia.cerrojo";
const DATOS: &str = "instancia";

/// Cuánto espera el segundo proceso a que el primero conteste (puede estar
/// abriendo aún su ventana, o cerrándose).
pub const PLAZO: Duration = Duration::from_secs(10);

/// Espera entre intentos.
const PAUSA: Duration = Duration::from_millis(25);

/// Lo que se espera a un cliente que se conecta y no dice nada.
const PLAZO_CLIENTE: Duration = Duration::from_secs(1);

/// Tope de un mensaje entero: de sobra para miles de rutas.
const MAX_MENSAJE: u64 = 16 << 20;

/// Qué hacer con este proceso.
#[derive(Debug)]
pub enum Arranque {
    /// Es la primera instancia: seguir y [`Instancia::escuchar`].
    Primera(Instancia),
    /// Otra instancia ya se encargó de las rutas: salir.
    Entregada,
    /// No se pudo saber (el motivo): seguir como si no hubiera otra.
    Aparte(String),
}

/// La primera instancia. Al soltarla, la siguiente puede ocupar su lugar.
#[derive(Debug)]
pub struct Instancia {
    /// `None` cuando ya escucha en su hilo.
    oyente: Option<TcpListener>,
    direccion: SocketAddr,
    testigo: String,
    datos: PathBuf,
    parar: Arc<AtomicBool>,
    hilo: Option<JoinHandle<()>>,
    /// Se suelta el último, al cerrarse el fichero.
    _cerrojo: File,
}

/// Carpeta de los ficheros de la instancia: `$XDG_RUNTIME_DIR/copyza` o, si no
/// hay, la de los datos de Copyza (junto a los diarios).
pub fn carpeta_por_defecto() -> Option<PathBuf> {
    let de_sesion = if cfg!(any(windows, target_os = "macos")) {
        None
    } else {
        std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .map(|p| p.join("copyza"))
    };
    de_sesion.or_else(|| {
        copyza_core::carpeta_diarios_por_defecto().and_then(|d| d.parent().map(Path::to_path_buf))
    })
}

/// Ocupa el sitio de la primera instancia o le manda el pedido a la que ya
/// lo tiene. Sin otra instancia tarda menos de un milisegundo.
pub fn arrancar(carpeta: &Path, pedido: &Pedido, plazo: Duration) -> Arranque {
    // La primera tiene otra carpeta de trabajo: las rutas van absolutas.
    let absolutas: Result<Vec<PathBuf>, _> = pedido.rutas.iter().map(std::path::absolute).collect();
    let pedido = match absolutas {
        Ok(rutas) => Pedido {
            rutas,
            ..pedido.clone()
        },
        Err(e) => return Arranque::Aparte(e.to_string()),
    };
    let cerrojo = match abrir_cerrojo(carpeta) {
        Ok(f) => f,
        Err(e) => return Arranque::Aparte(e.to_string()),
    };
    let inicio = Instant::now();
    loop {
        match cerrojo.try_lock() {
            Ok(()) => {
                return match Instancia::ocupar(carpeta, cerrojo) {
                    Ok(i) => Arranque::Primera(i),
                    Err(e) => Arranque::Aparte(e.to_string()),
                };
            }
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(e)) => return Arranque::Aparte(e.to_string()),
        }
        let queda = plazo.saturating_sub(inicio.elapsed());
        // Puede fallar porque la primera aún no ha escrito sus datos o porque
        // se está cerrando: se vuelve a mirar el cerrojo.
        let motivo = match entregar(&carpeta.join(DATOS), &pedido, queda) {
            Ok(()) => return Arranque::Entregada,
            Err(e) => e.to_string(),
        };
        if inicio.elapsed() >= plazo {
            return Arranque::Aparte(format!("la otra instancia no contesta: {motivo}"));
        }
        std::thread::sleep(PAUSA);
    }
}

fn abrir_cerrojo(carpeta: &Path) -> io::Result<File> {
    std::fs::create_dir_all(carpeta)?;
    privado(OpenOptions::new().read(true).write(true).create(true))
        .truncate(false)
        .open(carpeta.join(CERROJO))
}

/// Permisos 0600 al crear. En Windows, la carpeta (`%LOCALAPPDATA%`) ya es
/// solo del usuario.
fn privado(o: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(o, 0o600);
    o
}

/// 128 bits que otro usuario no puede adivinar: las claves de `RandomState`
/// salen del generador del sistema.
fn testigo_nuevo() -> String {
    let estado = RandomState::new();
    let mitad = |n: u64| {
        let mut h = estado.build_hasher();
        h.write_u64(n);
        h.finish()
    };
    format!("{:016x}{:016x}", mitad(1), mitad(2))
}

impl Instancia {
    fn ocupar(carpeta: &Path, cerrojo: File) -> io::Result<Self> {
        let oyente = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let direccion = oyente.local_addr()?;
        let testigo = testigo_nuevo();
        let datos = carpeta.join(DATOS);
        // Con un temporal y un renombrado, quien los lea los ve enteros.
        let temporal = carpeta.join(".instancia.tmp");
        // De un cierre a medias: con otros permisos, `mode` no los cambiaría.
        let _ = std::fs::remove_file(&temporal);
        privado(OpenOptions::new().write(true).create_new(true))
            .open(&temporal)?
            .write_all(format!("{}\n{testigo}\n", direccion.port()).as_bytes())?;
        std::fs::rename(&temporal, &datos)?;
        Ok(Self {
            oyente: Some(oyente),
            direccion,
            testigo,
            datos,
            parar: Arc::default(),
            hilo: None,
            _cerrojo: cerrojo,
        })
    }

    /// Empieza a atender a las siguientes instancias en un hilo. `recibir` es
    /// llamado con el pedido de cada una (sin rutas: solo enseñar la ventana)
    /// y dice si se hace cargo. Las que llegaron antes estaban esperando.
    pub fn escuchar(
        &mut self,
        recibir: impl Fn(Pedido) -> bool + Send + 'static,
    ) -> io::Result<()> {
        let Some(oyente) = self.oyente.take() else {
            return Ok(());
        };
        let testigo = self.testigo.clone();
        let parar = Arc::clone(&self.parar);
        self.hilo = Some(
            std::thread::Builder::new()
                .name("copyza-instancia".to_owned())
                .spawn(move || {
                    for conexion in oyente.incoming() {
                        if parar.load(Ordering::SeqCst) {
                            break;
                        }
                        match conexion {
                            Ok(c) => {
                                // Un cliente que falla ya se entera él.
                                let _ = atender(&c, &testigo, &recibir);
                            }
                            // Sin descriptores, por ejemplo: sin esta pausa
                            // el bucle se comería un núcleo.
                            Err(_) => std::thread::sleep(PAUSA),
                        }
                    }
                })?,
        );
        Ok(())
    }
}

impl Drop for Instancia {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.datos);
        self.parar.store(true, Ordering::SeqCst);
        if let Some(h) = self.hilo.take() {
            // Una conexión propia despierta al hilo; si no se pudiera, se deja
            // solo en vez de esperarlo para siempre.
            if TcpStream::connect_timeout(&self.direccion, PLAZO_CLIENTE).is_ok() {
                let _ = h.join();
            }
        }
    }
}

fn atender(c: &TcpStream, testigo: &str, recibir: &impl Fn(Pedido) -> bool) -> io::Result<()> {
    c.set_read_timeout(Some(PLAZO_CLIENTE))?;
    c.set_write_timeout(Some(PLAZO_CLIENTE))?;
    let mut lector = BufReader::new(Read::take(c, MAX_MENSAJE));
    if linea(&mut lector)? != testigo {
        return Ok(());
    }
    let mut salida = c;
    salida.write_all(b"listo\n")?;
    let mut pedido = Pedido::directo(Vec::new());
    loop {
        let l = linea(&mut lector)?;
        if l == "fin" {
            break;
        }
        // Las rutas en hexadecimal nunca llevan espacios.
        if let Some(resto) = l.strip_prefix("pedido ") {
            let (encargo, mover) = resto.split_once(' ').ok_or(io::ErrorKind::InvalidData)?;
            pedido.encargo = Encargo::de_nombre(encargo).ok_or(io::ErrorKind::InvalidData)?;
            pedido.mover = mover == "1";
            continue;
        }
        pedido
            .rutas
            .push(ruta_de_hex(&l).ok_or(io::ErrorKind::InvalidData)?);
    }
    salida.write_all(if recibir(pedido) { b"hecho\n" } else { b"no\n" })
}

fn entregar(datos: &Path, pedido: &Pedido, plazo: Duration) -> io::Result<()> {
    let texto = std::fs::read_to_string(datos)?;
    let mut lineas = texto.lines();
    let puerto: u16 = lineas
        .next()
        .and_then(|p| p.parse().ok())
        .ok_or(io::ErrorKind::InvalidData)?;
    let testigo = lineas.next().ok_or(io::ErrorKind::InvalidData)?;
    // Un plazo de cero es un error para los sockets.
    let plazo = plazo.max(PAUSA);
    let c = TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, puerto).into(), plazo)?;
    c.set_read_timeout(Some(plazo))?;
    c.set_write_timeout(Some(plazo))?;
    let mut lector = BufReader::new(&c);
    let mut salida = &c;
    salida.write_all(format!("{testigo}\n").as_bytes())?;
    if linea(&mut lector)? != "listo" {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let mut mensaje = format!(
        "pedido {} {}\n",
        pedido.encargo.nombre(),
        u8::from(pedido.mover)
    );
    for r in &pedido.rutas {
        mensaje.push_str(&hex_de_ruta(r));
        mensaje.push('\n');
    }
    mensaje.push_str("fin\n");
    salida.write_all(mensaje.as_bytes())?;
    if linea(&mut lector)? == "hecho" {
        Ok(())
    } else {
        Err(io::Error::other("se está cerrando"))
    }
}

/// Una línea entera, sin el salto. Cortada a medias es un error.
fn linea(lector: &mut impl BufRead) -> io::Result<String> {
    let mut l = String::new();
    lector.read_line(&mut l)?;
    match l.strip_suffix('\n') {
        Some(s) => Ok(s.to_owned()),
        None => Err(io::ErrorKind::UnexpectedEof.into()),
    }
}

fn hex_de_ruta(r: &Path) -> String {
    #[cfg(unix)]
    let bytes = std::os::unix::ffi::OsStrExt::as_bytes(r.as_os_str()).to_vec();
    #[cfg(windows)]
    let bytes: Vec<u8> = std::os::windows::ffi::OsStrExt::encode_wide(r.as_os_str())
        .flat_map(u16::to_le_bytes)
        .collect();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn ruta_de_hex(s: &str) -> Option<PathBuf> {
    if s.is_empty() || !s.len().is_multiple_of(2) || !s.is_ascii() {
        return None;
    }
    let bytes = (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect::<Option<Vec<u8>>>()?;
    #[cfg(unix)]
    let ruta: std::ffi::OsString = std::os::unix::ffi::OsStringExt::from_vec(bytes);
    #[cfg(windows)]
    let ruta: std::ffi::OsString = {
        let (pares, resto) = bytes.as_chunks::<2>();
        if !resto.is_empty() {
            return None;
        }
        let anchas: Vec<u16> = pares.iter().map(|p| u16::from_le_bytes(*p)).collect();
        std::os::windows::ffi::OsStringExt::from_wide(&anchas)
    };
    Some(ruta.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Un nombre que no es Unicode válido: bytes sueltos en Unix y medio
    /// par sustituto en Windows.
    fn rara() -> PathBuf {
        #[cfg(unix)]
        let r = <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b"/tmp/\xff\xfe")
            .to_owned();
        #[cfg(windows)]
        let r = <std::ffi::OsString as std::os::windows::ffi::OsStringExt>::from_wide(&[
            0x43, 0x3a, 0x5c, 0xd800,
        ]);
        PathBuf::from(r)
    }

    #[test]
    fn las_rutas_raras_van_y_vuelven() {
        let rutas = [
            PathBuf::from("/tmp/con espacios/ñandú 日本"),
            PathBuf::from("/a\nb"),
            rara(),
        ];
        for r in rutas {
            assert_eq!(ruta_de_hex(&hex_de_ruta(&r)), Some(r));
        }
        for mala in ["", "abc", "zz", "ñ"] {
            assert_eq!(ruta_de_hex(mala), None, "{mala:?}");
        }
    }

    #[test]
    fn cada_testigo_es_distinto() {
        let (a, b) = (testigo_nuevo(), testigo_nuevo());
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
    }
}
