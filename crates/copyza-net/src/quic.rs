// SPDX-License-Identifier: GPL-3.0-or-later

//! QUIC con varios flujos y TLS mutuo con huellas fijadas (fase5 §11-§12).
//!
//! quinn necesita tokio: va en un hilo propio con un runtime de un solo hilo
//! ([`Reactor`]) y cada flujo se presenta como un `Read`/`Write` bloqueante,
//! así que el resto del protocolo sigue sin async. Las lecturas y escrituras
//! se hacen con `Handle::block_on` desde el hilo que las pide; el hilo del
//! reactor mueve los sockets, los temporizadores y el cifrado.
//!
//! Seguridad:
//!
//! - **Cifrado siempre** (QUIC es TLS 1.3; no hay modo sin cifrar).
//! - **Sin autoridades de certificación**: cada equipo tiene un certificado
//!   autofirmado ([`crate::equipos::Identidad`]) y lo que vale es su huella.
//!   El servidor exige certificado al cliente y solo acepta las huellas de
//!   los equipos emparejados; el cliente solo acepta la huella que tiene
//!   fijada para ese equipo. Un desconocido no llega a abrir ningún flujo.
//! - **Emparejar** usa otro ALPN y otro puerto, que solo se abren a
//!   propósito; ahí se acepta cualquier certificado y la identidad se
//!   confirma con el código ([`crate::emparejar`]).
//! - Sin 0-RTT ni reanudación de sesiones: cada conexión pasa por la
//!   verificación completa.

use std::future::Future;
use std::io::{self, Read, Write};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::WebPkiSupportedAlgorithms;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{DigitallySignedStruct, DistinguishedName, SignatureScheme};

use crate::ErrorRed;
use crate::equipos::{Huella, Identidad, huella_de};
use crate::mensaje::MAXIMO_FLUJOS;
use crate::transporte::{Cortar, Flujo, Transporte};

/// ALPN de las copias.
pub const ALPN_COPIA: &[u8] = b"copyza/1";
/// ALPN del emparejamiento.
pub const ALPN_EMPAREJAR: &[u8] = b"copyza-emparejar/1";

/// Nombre de servidor en el saludo TLS (no se comprueba: vale la huella).
const NOMBRE_SERVIDOR: &str = "copyza";

/// Cuánto esperar a que el otro lado responda al conectar.
const ESPERA_CONEXION: Duration = Duration::from_secs(10);

/// El hilo con el runtime de tokio que mueve quinn.
pub struct Reactor {
    handle: tokio::runtime::Handle,
    parar: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    hilo: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl std::fmt::Debug for Reactor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Reactor").finish_non_exhaustive()
    }
}

impl Reactor {
    /// Arranca el hilo del reactor.
    pub fn nuevo() -> Result<Arc<Self>, ErrorRed> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| ErrorRed::Local(format!("no se pudo arrancar la red: {e}")))?;
        let handle = rt.handle().clone();
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let hilo = std::thread::Builder::new()
            .name("red-quic".into())
            .spawn(move || {
                rt.block_on(async {
                    let _ = rx.await;
                });
                // Lo que quede (tareas de quinn) se suelta aquí, fuera de
                // cualquier contexto asíncrono.
                rt.shutdown_timeout(Duration::from_millis(200));
            })
            .map_err(|e| ErrorRed::Local(format!("hilo: {e}")))?;
        Ok(Arc::new(Self {
            handle,
            parar: Mutex::new(Some(tx)),
            hilo: Mutex::new(Some(hilo)),
        }))
    }

    /// Ejecuta `f` hasta el final desde este hilo (que no es el del
    /// reactor).
    pub fn bloquear<F: Future>(&self, f: F) -> F::Output {
        self.handle.block_on(f)
    }

    /// Como [`Self::bloquear`], con un límite de tiempo.
    pub fn bloquear_hasta<F: Future>(&self, limite: Duration, f: F) -> Option<F::Output> {
        self.handle
            .block_on(async { tokio::time::timeout(limite, f).await.ok() })
    }

    fn entrar(&self) -> tokio::runtime::EnterGuard<'_> {
        self.handle.enter()
    }
}

impl Drop for Reactor {
    fn drop(&mut self) {
        if let Ok(mut p) = self.parar.lock()
            && let Some(tx) = p.take()
        {
            let _ = tx.send(());
        }
        if let Ok(mut h) = self.hilo.lock()
            && let Some(h) = h.take()
            && h.thread().id() != std::thread::current().id()
        {
            let _ = h.join();
        }
    }
}

/// Error de un rechazo en el saludo TLS: el otro equipo no está emparejado,
/// o su identidad no es la fijada. Viaja dentro de un `io::Error` y se
/// convierte en [`ErrorRed::Seguridad`].
#[derive(Debug)]
pub struct Rechazo(pub String);

impl std::fmt::Display for Rechazo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Rechazo {}

fn es_rechazo_tls(e: &quinn::ConnectionError) -> bool {
    match e {
        quinn::ConnectionError::TransportError(t) => (0x100..0x200).contains(&u64::from(t.code)),
        quinn::ConnectionError::ConnectionClosed(c) => {
            (0x100..0x200).contains(&u64::from(c.error_code))
        }
        _ => false,
    }
}

const MENSAJE_RECHAZO: &str = "el otro equipo rechazó la conexión: no está emparejado con este \
                               (empareja los dos con «copyza equipos emparejar»)";

fn error_conexion(e: &quinn::ConnectionError) -> io::Error {
    match e {
        quinn::ConnectionError::ApplicationClosed(_) | quinn::ConnectionError::LocallyClosed => {
            io::Error::new(io::ErrorKind::UnexpectedEof, e.to_string())
        }
        _ if es_rechazo_tls(e) => io::Error::new(
            io::ErrorKind::PermissionDenied,
            Rechazo(MENSAJE_RECHAZO.into()),
        ),
        quinn::ConnectionError::TimedOut => {
            io::Error::new(io::ErrorKind::TimedOut, "el otro equipo dejó de responder")
        }
        _ => io::Error::new(io::ErrorKind::ConnectionReset, e.to_string()),
    }
}

// --- Verificación por huella ---

/// El proveedor criptográfico: *ring*. rustls lo marca obsoleto desde la
/// 0.23.48 porque no trae intercambio de claves poscuántico (eso solo está
/// en aws-lc-rs, que se compila con CMake y un compilador de C y pesa mucho
/// más). Para copias entre equipos de casa se acepta; ver fase5 §12.5.
#[allow(deprecated)]
pub(crate) fn proveedor() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}

fn algoritmos() -> WebPkiSupportedAlgorithms {
    proveedor().signature_verification_algorithms
}

/// El cliente comprueba que el servidor es el equipo fijado.
#[derive(Debug)]
struct VerificaServidor {
    esperada: Option<Huella>,
    distinta: Arc<AtomicBool>,
    algoritmos: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for VerificaServidor {
    fn verify_server_cert(
        &self,
        certificado: &CertificateDer<'_>,
        _intermedios: &[CertificateDer<'_>],
        _nombre: &ServerName<'_>,
        _ocsp: &[u8],
        _ahora: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        match self.esperada {
            None => Ok(ServerCertVerified::assertion()),
            Some(h) if huella_de(certificado) == h => Ok(ServerCertVerified::assertion()),
            Some(_) => {
                self.distinta.store(true, Ordering::Relaxed);
                Err(rustls::Error::InvalidCertificate(
                    rustls::CertificateError::ApplicationVerificationFailure,
                ))
            }
        }
    }

    fn verify_tls12_signature(
        &self,
        _mensaje: &[u8],
        _certificado: &CertificateDer<'_>,
        _firma: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("solo TLS 1.3".into()))
    }

    fn verify_tls13_signature(
        &self,
        mensaje: &[u8],
        certificado: &CertificateDer<'_>,
        firma: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(mensaje, certificado, firma, &self.algoritmos)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algoritmos.supported_schemes()
    }
}

/// Quién puede conectarse a un servidor.
#[derive(Clone)]
pub enum Admision {
    /// Solo los equipos cuya huella acepte la función (se consulta en cada
    /// saludo: olvidar un equipo vale para la siguiente conexión).
    Fijadas(Arc<dyn Fn(&Huella) -> bool + Send + Sync>),
    /// Cualquiera: solo para emparejar (la identidad la confirma el código).
    Emparejar,
}

impl std::fmt::Debug for Admision {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Fijadas(_) => "Fijadas",
            Self::Emparejar => "Emparejar",
        })
    }
}

/// El servidor exige certificado al cliente y comprueba su huella.
#[derive(Debug)]
struct VerificaCliente {
    admision: Admision,
    algoritmos: WebPkiSupportedAlgorithms,
}

impl ClientCertVerifier for VerificaCliente {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        certificado: &CertificateDer<'_>,
        _intermedios: &[CertificateDer<'_>],
        _ahora: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        let ok = match &self.admision {
            Admision::Emparejar => true,
            Admision::Fijadas(f) => f(&huella_de(certificado)),
        };
        if ok {
            Ok(ClientCertVerified::assertion())
        } else {
            Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure,
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        _mensaje: &[u8],
        _certificado: &CertificateDer<'_>,
        _firma: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("solo TLS 1.3".into()))
    }

    fn verify_tls13_signature(
        &self,
        mensaje: &[u8],
        certificado: &CertificateDer<'_>,
        firma: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(mensaje, certificado, firma, &self.algoritmos)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algoritmos.supported_schemes()
    }
}

fn error_tls(e: impl std::fmt::Display) -> ErrorRed {
    ErrorRed::Local(format!("TLS: {e}"))
}

fn transporte_quic() -> quinn::TransportConfig {
    let mut t = quinn::TransportConfig::default();
    t.max_concurrent_bidi_streams(quinn::VarInt::from_u32(u32::from(MAXIMO_FLUJOS) + 2));
    t.max_concurrent_uni_streams(quinn::VarInt::from_u32(0));
    t.max_idle_timeout(Some(quinn::VarInt::from_u32(30_000).into()));
    // Wifi que se queda callada: un latido cada 5 s mantiene viva la
    // conexión (y el estado de los NAT y cortafuegos).
    t.keep_alive_interval(Some(Duration::from_secs(5)));
    // Ventanas grandes para que un flujo no se pare esperando permiso en una
    // red rápida (10 GbE o el bucle local).
    t.stream_receive_window(quinn::VarInt::from_u32(16 << 20));
    t.receive_window(quinn::VarInt::from_u32(64 << 20));
    t.send_window(64 << 20);
    t
}

fn clave(id: &Identidad) -> PrivateKeyDer<'static> {
    PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(id.clave.clone()))
}

fn config_cliente(
    id: &Identidad,
    esperada: Option<Huella>,
    distinta: Arc<AtomicBool>,
    alpn: &[u8],
) -> Result<quinn::ClientConfig, ErrorRed> {
    let p = Arc::new(proveedor());
    let v = Arc::new(VerificaServidor {
        esperada,
        distinta,
        algoritmos: algoritmos(),
    });
    let mut c = rustls::ClientConfig::builder_with_provider(p)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(error_tls)?
        .dangerous()
        .with_custom_certificate_verifier(v)
        .with_client_auth_cert(
            vec![CertificateDer::from(id.certificado.clone())],
            clave(id),
        )
        .map_err(error_tls)?;
    c.alpn_protocols = vec![alpn.to_vec()];
    c.resumption = rustls::client::Resumption::disabled();
    let q = quinn::crypto::rustls::QuicClientConfig::try_from(c).map_err(error_tls)?;
    let mut cc = quinn::ClientConfig::new(Arc::new(q));
    cc.transport_config(Arc::new(transporte_quic()));
    Ok(cc)
}

fn config_servidor(
    id: &Identidad,
    admision: Admision,
    alpn: &[u8],
) -> Result<quinn::ServerConfig, ErrorRed> {
    let p = Arc::new(proveedor());
    let v = Arc::new(VerificaCliente {
        admision,
        algoritmos: algoritmos(),
    });
    let mut s = rustls::ServerConfig::builder_with_provider(p)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(error_tls)?
        .with_client_cert_verifier(v)
        .with_single_cert(
            vec![CertificateDer::from(id.certificado.clone())],
            clave(id),
        )
        .map_err(error_tls)?;
    s.alpn_protocols = vec![alpn.to_vec()];
    s.send_tls13_tickets = 0;
    let q = quinn::crypto::rustls::QuicServerConfig::try_from(s).map_err(error_tls)?;
    let mut sc = quinn::ServerConfig::with_crypto(Arc::new(q));
    sc.transport_config(Arc::new(transporte_quic()));
    // Como mucho unos pocos saludos a medias a la vez: nadie llena la
    // memoria abriendo conexiones que no terminan.
    sc.max_incoming(16);
    Ok(sc)
}

// --- Flujos como Read/Write bloqueantes ---

struct LecturaQuic {
    reactor: Arc<Reactor>,
    flujo: quinn::RecvStream,
}

impl Read for LecturaQuic {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        match self.reactor.bloquear(self.flujo.read(buf)) {
            Ok(Some(n)) => Ok(n),
            Ok(None) => Ok(0),
            Err(quinn::ReadError::ConnectionLost(e)) => Err(error_conexion(&e)),
            Err(e) => Err(io::Error::new(
                io::ErrorKind::ConnectionReset,
                e.to_string(),
            )),
        }
    }
}

struct EscrituraQuic {
    reactor: Arc<Reactor>,
    flujo: quinn::SendStream,
}

impl Write for EscrituraQuic {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self.reactor.bloquear(self.flujo.write(buf)) {
            Ok(n) => Ok(n),
            Err(quinn::WriteError::ConnectionLost(e)) => Err(error_conexion(&e)),
            Err(e) => Err(io::Error::new(io::ErrorKind::BrokenPipe, e.to_string())),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for EscrituraQuic {
    fn drop(&mut self) {
        // Fin limpio del flujo: el otro lado ve el final al terminar de leer.
        let _ = self.flujo.finish();
    }
}

/// Una conexión QUIC establecida y autenticada.
pub struct ConexionQuic {
    conexion: quinn::Connection,
    /// El del cliente (el servidor comparte el de su [`Escucha`]).
    endpoint: Option<quinn::Endpoint>,
    cliente: bool,
    principal_pedido: bool,
    descripcion: String,
    reactor: Arc<Reactor>,
}

impl std::fmt::Debug for ConexionQuic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConexionQuic")
            .field("descripcion", &self.descripcion)
            .finish_non_exhaustive()
    }
}

impl ConexionQuic {
    /// Conecta con `direccion`. `esperada`: la huella fijada del otro equipo
    /// (`None` solo para emparejar).
    pub fn conectar(
        reactor: &Arc<Reactor>,
        direccion: SocketAddr,
        identidad: &Identidad,
        esperada: Option<Huella>,
        alpn: &[u8],
        descripcion: impl Into<String>,
    ) -> Result<Self, ErrorRed> {
        let descripcion = descripcion.into();
        let distinta = Arc::new(AtomicBool::new(false));
        let config = config_cliente(identidad, esperada, Arc::clone(&distinta), alpn)?;
        let local: SocketAddr = if direccion.is_ipv4() {
            SocketAddr::from(([0, 0, 0, 0], 0))
        } else {
            SocketAddr::from(([0u16; 8], 0))
        };
        let endpoint = {
            let _g = reactor.entrar();
            quinn::Endpoint::client(local)
                .map_err(|e| ErrorRed::Local(format!("no se pudo abrir un socket UDP: {e}")))?
        };
        // `connect_with` arranca la tarea de la conexión: dentro del runtime.
        let conectando = {
            let _g = reactor.entrar();
            endpoint
                .connect_with(config, direccion, NOMBRE_SERVIDOR)
                .map_err(|e| {
                    ErrorRed::Local(format!("no se puede conectar con {direccion}: {e}"))
                })?
        };
        let r = reactor.bloquear_hasta(ESPERA_CONEXION, conectando);
        let conexion = match r {
            Some(Ok(c)) => c,
            Some(Err(e)) => {
                if distinta.load(Ordering::Relaxed) {
                    return Err(ErrorRed::Seguridad(format!(
                        "la identidad de {descripcion} cambió: no es el equipo que se \
                         emparejó. Si lo has reinstalado, olvídalo y vuelve a emparejarlo"
                    )));
                }
                if es_rechazo_tls(&e) {
                    return Err(ErrorRed::Seguridad(MENSAJE_RECHAZO.into()));
                }
                return Err(ErrorRed::Conexion(error_conexion(&e)));
            }
            None => {
                return Err(ErrorRed::Conexion(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!(
                        "{descripcion} ({direccion}) no responde: ¿está encendido y con \
                         «copyza agent --escuchar» en marcha?"
                    ),
                )));
            }
        };
        Ok(Self {
            conexion,
            endpoint: Some(endpoint),
            cliente: true,
            principal_pedido: false,
            descripcion,
            reactor: Arc::clone(reactor),
        })
    }

    /// Huella del certificado del otro lado.
    pub fn huella_del_otro(&self) -> Option<Huella> {
        let id = self.conexion.peer_identity()?;
        let certs = id.downcast::<Vec<CertificateDer<'static>>>().ok()?;
        certs.first().map(|c| huella_de(c))
    }

    /// Dirección del otro lado.
    pub fn direccion_del_otro(&self) -> SocketAddr {
        self.conexion.remote_address()
    }

    /// 32 bytes derivados de los secretos de esta sesión TLS (RFC 5705): los
    /// dos lados obtienen lo mismo solo si hablan entre sí sin nadie en
    /// medio.
    pub fn exportar(&self, etiqueta: &[u8]) -> Result<[u8; 32], ErrorRed> {
        let mut v = [0u8; 32];
        self.conexion
            .export_keying_material(&mut v, etiqueta, b"")
            .map_err(|_| ErrorRed::Local("no se pudo derivar la clave de la sesión".into()))?;
        Ok(v)
    }

    fn flujo(&self, s: quinn::SendStream, r: quinn::RecvStream) -> Flujo {
        Flujo {
            lectura: Box::new(LecturaQuic {
                reactor: Arc::clone(&self.reactor),
                flujo: r,
            }),
            escritura: Box::new(EscrituraQuic {
                reactor: Arc::clone(&self.reactor),
                flujo: s,
            }),
        }
    }

    /// Abre un flujo bidireccional.
    pub fn abrir(&self) -> Result<Flujo, ErrorRed> {
        let (s, r) = self
            .reactor
            .bloquear(self.conexion.open_bi())
            .map_err(|e| ErrorRed::from(error_conexion(&e)))?;
        Ok(self.flujo(s, r))
    }

    /// Espera el siguiente flujo que abra el otro lado.
    pub fn aceptar(&self) -> Result<Flujo, ErrorRed> {
        let (s, r) = self
            .reactor
            .bloquear(self.conexion.accept_bi())
            .map_err(|e| ErrorRed::from(error_conexion(&e)))?;
        Ok(self.flujo(s, r))
    }
}

impl Transporte for ConexionQuic {
    fn describir(&self) -> String {
        self.descripcion.clone()
    }

    fn flujo_principal(&mut self) -> Result<Flujo, ErrorRed> {
        if std::mem::replace(&mut self.principal_pedido, true) {
            return Err(ErrorRed::Local("el flujo ya se pidió".to_owned()));
        }
        if self.cliente {
            self.abrir()
        } else {
            self.aceptar()
        }
    }

    fn varios_flujos(&self) -> bool {
        true
    }

    fn abrir_flujo(&mut self) -> Result<Option<Flujo>, ErrorRed> {
        self.abrir().map(Some)
    }

    fn aceptar_flujo(&mut self) -> Result<Option<Flujo>, ErrorRed> {
        self.aceptar().map(Some)
    }

    fn cortador(&self) -> Option<Cortar> {
        let c = self.conexion.clone();
        Some(Arc::new(move || {
            c.close(quinn::VarInt::from_u32(1), b"corte");
        }))
    }

    fn despedirse(&mut self, ultimo: bool) {
        if ultimo {
            // Lo último que se envió tiene que llegar: se espera a que el
            // otro lado, que ya lo leyó todo, cierre.
            let _ = self
                .reactor
                .bloquear_hasta(Duration::from_secs(5), self.conexion.closed());
        }
        self.conexion.close(quinn::VarInt::from_u32(0), b"fin");
    }

    fn cerrar(&mut self) -> Result<(), ErrorRed> {
        self.conexion.close(quinn::VarInt::from_u32(0), b"fin");
        if let Some(e) = &self.endpoint {
            let _ = self
                .reactor
                .bloquear_hasta(Duration::from_secs(1), e.wait_idle());
        }
        Ok(())
    }
}

impl Drop for ConexionQuic {
    fn drop(&mut self) {
        self.conexion.close(quinn::VarInt::from_u32(0), b"fin");
    }
}

/// Un servidor QUIC que acepta conexiones.
pub struct Escucha {
    endpoint: quinn::Endpoint,
    reactor: Arc<Reactor>,
}

impl std::fmt::Debug for Escucha {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Escucha").finish_non_exhaustive()
    }
}

impl Escucha {
    /// Escucha en `direccion` (puerto 0: uno libre).
    pub fn nueva(
        reactor: &Arc<Reactor>,
        direccion: SocketAddr,
        identidad: &Identidad,
        admision: Admision,
        alpn: &[u8],
    ) -> Result<Self, ErrorRed> {
        let config = config_servidor(identidad, admision, alpn)?;
        let endpoint = {
            let _g = reactor.entrar();
            quinn::Endpoint::server(config, direccion).map_err(|e| {
                ErrorRed::Local(format!("no se puede escuchar en {direccion} (UDP): {e}"))
            })?
        };
        Ok(Self {
            endpoint,
            reactor: Arc::clone(reactor),
        })
    }

    /// Dirección en la que escucha.
    pub fn direccion(&self) -> Result<SocketAddr, ErrorRed> {
        self.endpoint.local_addr().map_err(ErrorRed::Conexion)
    }

    /// Espera la siguiente conexión. `None` si se cerró la escucha;
    /// `Some(Err)` si alguien intentó conectarse y no pasó el saludo (un
    /// equipo no emparejado, por ejemplo): se puede seguir esperando.
    pub fn aceptar(&self) -> Option<Result<ConexionQuic, ErrorRed>> {
        let entrante = self.reactor.bloquear(self.endpoint.accept())?;
        let desde = entrante.remote_address();
        let aceptada = {
            let _g = self.reactor.entrar();
            entrante.accept()
        };
        let conectando = match aceptada {
            Ok(c) => c,
            Err(e) => return Some(Err(ErrorRed::Conexion(error_conexion(&e)))),
        };
        let r = self.reactor.bloquear(conectando);
        Some(match r {
            Ok(conexion) => Ok(ConexionQuic {
                conexion,
                endpoint: None,
                cliente: false,
                principal_pedido: false,
                descripcion: format!("{desde}"),
                reactor: Arc::clone(&self.reactor),
            }),
            Err(e) if es_rechazo_tls(&e) => Err(ErrorRed::Seguridad(format!(
                "rechazada una conexión de {desde}: no es un equipo emparejado"
            ))),
            Err(e) => Err(ErrorRed::Conexion(error_conexion(&e))),
        })
    }

    /// Deja de escuchar (desbloquea [`Self::aceptar`]).
    pub fn cerrar(&self) {
        self.endpoint.close(quinn::VarInt::from_u32(0), b"fin");
    }
}

impl Drop for Escucha {
    fn drop(&mut self) {
        self.endpoint.close(quinn::VarInt::from_u32(0), b"fin");
    }
}
