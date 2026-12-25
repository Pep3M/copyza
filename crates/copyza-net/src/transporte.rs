// SPDX-License-Identifier: GPL-3.0-or-later

//! Transportes: de dónde salen los bytes (fase5 §3).
//!
//! El protocolo no sabe si va por SSH, por un proceso hijo, por memoria o, en
//! la segunda mitad de la fase, por QUIC: solo pide un [`Flujo`] (una mitad de
//! lectura y otra de escritura, bloqueantes). El motor es de hilos
//! bloqueantes, así que el transporte también: sin `async` ni tokio.
//!
//! QUIC dará varios flujos por conexión ([`Transporte::abrir_flujo`]); el
//! primero siempre es el de control y, mientras no se negocie
//! [`crate::mensaje::capacidad::VARIOS_FLUJOS`], también el de datos.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};

use crate::ErrorRed;

/// Un flujo bidireccional de bytes partido en sus dos mitades, para leer y
/// escribir desde hilos distintos.
pub struct Flujo {
    /// Lo que llega del otro lado.
    pub lectura: Box<dyn Read + Send>,
    /// Lo que se envía al otro lado.
    pub escritura: Box<dyn Write + Send>,
}

impl std::fmt::Debug for Flujo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Flujo").finish_non_exhaustive()
    }
}

/// Corta la conexión (ver [`Transporte::cortador`]).
pub type Cortar = Arc<dyn Fn() + Send + Sync>;

/// Una conexión con el otro lado.
pub trait Transporte: Send {
    /// Para los mensajes: «ssh usuario@host», «agente local»…
    fn describir(&self) -> String;

    /// El flujo principal (control y datos). Se pide una vez.
    fn flujo_principal(&mut self) -> Result<Flujo, ErrorRed>;

    /// `true` si el transporte tiene varios flujos por conexión (QUIC): solo
    /// entonces se anuncia [`crate::mensaje::capacidad::VARIOS_FLUJOS`].
    fn varios_flujos(&self) -> bool {
        false
    }

    /// Un flujo más para datos, si el transporte los tiene (QUIC). Lo abre
    /// el cliente. Por defecto, no: todo va por el principal.
    fn abrir_flujo(&mut self) -> Result<Option<Flujo>, ErrorRed> {
        Ok(None)
    }

    /// El siguiente flujo que abrió el otro lado (el agente acepta los que
    /// abre el cliente).
    fn aceptar_flujo(&mut self) -> Result<Option<Flujo>, ErrorRed> {
        Ok(None)
    }

    /// Algo que corta la conexión entera desde cualquier hilo: con varios
    /// flujos, un error en uno tiene que desbloquear a los hilos que leen de
    /// los demás.
    fn cortador(&self) -> Option<Cortar> {
        None
    }

    /// Fin de la transferencia, antes de [`Self::cerrar`]. `ultimo`: este
    /// lado fue el último en enviar (el receptor con su resumen, o quien
    /// avisó de un error) y tiene que esperar a que el otro lo lea; si no,
    /// puede cerrar ya. Por defecto, nada (las tuberías entregan lo escrito
    /// aunque se cierren).
    fn despedirse(&mut self, _ultimo: bool) {}

    /// Cierra la conexión y espera a que acabe (un proceso hijo: a que
    /// salga). Devuelve un error si el otro lado acabó mal.
    fn cerrar(&mut self) -> Result<(), ErrorRed> {
        Ok(())
    }
}

/// Un proceso hijo con el que se habla por su entrada y su salida estándar:
/// `ssh usuario@host copyza agent --servir` o el propio `copyza agent
/// --servir` en local (pruebas y comparativas). Su salida de errores se
/// hereda: así se ven las preguntas y los errores de SSH.
#[derive(Debug)]
pub struct Proceso {
    hijo: Child,
    descripcion: String,
}

impl Proceso {
    /// Lanza `orden` con la entrada y la salida estándar en tuberías.
    pub fn lanzar(mut orden: Command, descripcion: impl Into<String>) -> Result<Self, ErrorRed> {
        let descripcion = descripcion.into();
        let hijo = orden
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| ErrorRed::Local(format!("no se pudo lanzar {descripcion}: {e}")))?;
        Ok(Self { hijo, descripcion })
    }
}

impl Transporte for Proceso {
    fn describir(&self) -> String {
        self.descripcion.clone()
    }

    fn flujo_principal(&mut self) -> Result<Flujo, ErrorRed> {
        let escritura = self.hijo.stdin.take();
        let lectura = self.hijo.stdout.take();
        match (lectura, escritura) {
            (Some(l), Some(e)) => Ok(Flujo {
                lectura: Box::new(l),
                escritura: Box::new(e),
            }),
            _ => Err(ErrorRed::Local("el flujo ya se pidió".to_owned())),
        }
    }

    fn cerrar(&mut self) -> Result<(), ErrorRed> {
        // Cerrar su entrada (si sigue abierta) para que salga.
        drop(self.hijo.stdin.take());
        drop(self.hijo.stdout.take());
        let estado = self
            .hijo
            .wait()
            .map_err(|e| ErrorRed::Local(format!("esperando a {}: {e}", self.descripcion)))?;
        if estado.success() {
            Ok(())
        } else {
            Err(ErrorRed::Remoto(format!(
                "{} terminó con {estado}",
                self.descripcion
            )))
        }
    }
}

impl Drop for Proceso {
    fn drop(&mut self) {
        // Sin colgarse ni dejar zombis: si no se cerró, se mata y se recoge.
        if let Ok(None) = self.hijo.try_wait() {
            let _ = self.hijo.kill();
            let _ = self.hijo.wait();
        }
    }
}

/// La entrada y la salida estándar de este proceso: el lado del agente.
#[derive(Debug, Default)]
pub struct Estandar {
    usado: bool,
}

impl Estandar {
    /// Transporte sobre stdin y stdout.
    pub fn nuevo() -> Self {
        Self::default()
    }
}

impl Transporte for Estandar {
    fn describir(&self) -> String {
        "entrada y salida estándar".to_owned()
    }

    fn flujo_principal(&mut self) -> Result<Flujo, ErrorRed> {
        if std::mem::replace(&mut self.usado, true) {
            return Err(ErrorRed::Local("el flujo ya se pidió".to_owned()));
        }
        // Copias de los descriptores como `File`: sin el `LineWriter` de
        // `Stdout`, que buscaría saltos de línea en cada trozo de datos
        // binarios, ni el buffer de `Stdin` (las tramas ya llevan el suyo).
        match (crudo_entrada(), crudo_salida()) {
            (Ok(l), Ok(e)) => Ok(Flujo {
                lectura: Box::new(l),
                escritura: Box::new(e),
            }),
            _ => Ok(Flujo {
                lectura: Box::new(io::stdin()),
                escritura: Box::new(io::stdout()),
            }),
        }
    }
}

#[cfg(unix)]
fn crudo_entrada() -> io::Result<std::fs::File> {
    use std::os::fd::AsFd;
    Ok(io::stdin().as_fd().try_clone_to_owned()?.into())
}

#[cfg(unix)]
fn crudo_salida() -> io::Result<std::fs::File> {
    use std::os::fd::AsFd;
    Ok(io::stdout().as_fd().try_clone_to_owned()?.into())
}

#[cfg(windows)]
fn crudo_entrada() -> io::Result<std::fs::File> {
    use std::os::windows::io::AsHandle;
    Ok(io::stdin().as_handle().try_clone_to_owned()?.into())
}

#[cfg(windows)]
fn crudo_salida() -> io::Result<std::fs::File> {
    use std::os::windows::io::AsHandle;
    Ok(io::stdout().as_handle().try_clone_to_owned()?.into())
}

#[cfg(not(any(unix, windows)))]
fn crudo_entrada() -> io::Result<std::fs::File> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(not(any(unix, windows)))]
fn crudo_salida() -> io::Result<std::fs::File> {
    Err(io::ErrorKind::Unsupported.into())
}

// --- Memoria ---

#[derive(Debug)]
struct EstadoTubo {
    datos: VecDeque<u8>,
    escritor_vivo: bool,
    lector_vivo: bool,
}

#[derive(Debug)]
struct Tubo {
    estado: Mutex<EstadoTubo>,
    cambio: Condvar,
    capacidad: usize,
}

/// Mitad de escritura de un tubo en memoria.
#[derive(Debug)]
pub struct EscritorTubo(Arc<Tubo>);

/// Mitad de lectura de un tubo en memoria.
#[derive(Debug)]
pub struct LectorTubo(Arc<Tubo>);

fn envenenado() -> io::Error {
    io::Error::other("tubo en memoria envenenado")
}

/// Tubo en memoria de un sentido, acotado a `capacidad` bytes (el escritor
/// se bloquea si está lleno, como una tubería del sistema).
pub fn tubo(capacidad: usize) -> (EscritorTubo, LectorTubo) {
    let t = Arc::new(Tubo {
        estado: Mutex::new(EstadoTubo {
            datos: VecDeque::new(),
            escritor_vivo: true,
            lector_vivo: true,
        }),
        cambio: Condvar::new(),
        capacidad: capacidad.max(1),
    });
    (EscritorTubo(Arc::clone(&t)), LectorTubo(t))
}

impl Write for EscritorTubo {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let t = &self.0;
        let mut e = t.estado.lock().map_err(|_| envenenado())?;
        loop {
            if !e.lector_vivo {
                return Err(io::Error::from(io::ErrorKind::BrokenPipe));
            }
            let libre = t.capacidad.saturating_sub(e.datos.len());
            if libre > 0 {
                let n = libre.min(buf.len());
                e.datos.extend(&buf[..n]);
                t.cambio.notify_all();
                return Ok(n);
            }
            e = t.cambio.wait(e).map_err(|_| envenenado())?;
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for EscritorTubo {
    fn drop(&mut self) {
        if let Ok(mut e) = self.0.estado.lock() {
            e.escritor_vivo = false;
        }
        self.0.cambio.notify_all();
    }
}

impl Read for LectorTubo {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let t = &self.0;
        let mut e = t.estado.lock().map_err(|_| envenenado())?;
        loop {
            if !e.datos.is_empty() {
                let n = buf.len().min(e.datos.len());
                for (d, o) in buf.iter_mut().zip(e.datos.drain(..n)) {
                    *d = o;
                }
                t.cambio.notify_all();
                return Ok(n);
            }
            if !e.escritor_vivo {
                return Ok(0);
            }
            e = t.cambio.wait(e).map_err(|_| envenenado())?;
        }
    }
}

impl Drop for LectorTubo {
    fn drop(&mut self) {
        if let Ok(mut e) = self.0.estado.lock() {
            e.lector_vivo = false;
            e.datos.clear();
        }
        self.0.cambio.notify_all();
    }
}

/// Un extremo de una conexión en memoria (pruebas y medidas sin procesos).
pub struct Memoria {
    flujo: Option<Flujo>,
    nombre: &'static str,
}

impl std::fmt::Debug for Memoria {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Memoria")
            .field("nombre", &self.nombre)
            .finish_non_exhaustive()
    }
}

impl Memoria {
    /// Extremo con las mitades que se le den (para envolverlas en un
    /// [`Cortador`] o un [`Corruptor`]).
    pub fn con(
        lectura: Box<dyn Read + Send>,
        escritura: Box<dyn Write + Send>,
        nombre: &'static str,
    ) -> Self {
        Self {
            flujo: Some(Flujo { lectura, escritura }),
            nombre,
        }
    }
}

impl Transporte for Memoria {
    fn describir(&self) -> String {
        format!("memoria ({})", self.nombre)
    }

    fn flujo_principal(&mut self) -> Result<Flujo, ErrorRed> {
        self.flujo
            .take()
            .ok_or_else(|| ErrorRed::Local("el flujo ya se pidió".to_owned()))
    }
}

/// Las cuatro mitades de una conexión en memoria: `(a_escribe, b_lee,
/// b_escribe, a_lee)`. Capacidad de cada sentido: 1 MiB.
pub fn par_de_tubos() -> (EscritorTubo, LectorTubo, EscritorTubo, LectorTubo) {
    let (ae, bl) = tubo(1 << 20);
    let (be, al) = tubo(1 << 20);
    (ae, bl, be, al)
}

/// Conexión en memoria: dos extremos unidos.
pub fn par() -> (Memoria, Memoria) {
    let (ae, bl, be, al) = par_de_tubos();
    (
        Memoria::con(Box::new(al), Box::new(ae), "a"),
        Memoria::con(Box::new(bl), Box::new(be), "b"),
    )
}

/// Un extremo de una conexión en memoria con varios flujos, como QUIC: el
/// principal y los que abra el cliente ([`par_multiple`]).
pub struct MemoriaMultiple {
    principal: Option<Flujo>,
    abiertos: crossbeam_channel::Sender<Flujo>,
    aceptados: crossbeam_channel::Receiver<Flujo>,
    nombre: &'static str,
}

impl std::fmt::Debug for MemoriaMultiple {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoriaMultiple")
            .field("nombre", &self.nombre)
            .finish_non_exhaustive()
    }
}

impl Transporte for MemoriaMultiple {
    fn describir(&self) -> String {
        format!("memoria con varios flujos ({})", self.nombre)
    }

    fn flujo_principal(&mut self) -> Result<Flujo, ErrorRed> {
        self.principal
            .take()
            .ok_or_else(|| ErrorRed::Local("el flujo ya se pidió".to_owned()))
    }

    fn varios_flujos(&self) -> bool {
        true
    }

    fn abrir_flujo(&mut self) -> Result<Option<Flujo>, ErrorRed> {
        let (ae, bl, be, al) = par_de_tubos();
        self.abiertos
            .send(Flujo {
                lectura: Box::new(bl),
                escritura: Box::new(be),
            })
            .map_err(|_| ErrorRed::Cerrada)?;
        Ok(Some(Flujo {
            lectura: Box::new(al),
            escritura: Box::new(ae),
        }))
    }

    fn aceptar_flujo(&mut self) -> Result<Option<Flujo>, ErrorRed> {
        // El otro extremo, al soltarse, desconecta el canal.
        self.aceptados
            .recv()
            .map(Some)
            .map_err(|_| ErrorRed::Cerrada)
    }
}

/// Conexión en memoria con varios flujos: dos extremos unidos. El que llama
/// a [`Transporte::abrir_flujo`] en uno lo recibe el otro con
/// [`Transporte::aceptar_flujo`].
pub fn par_multiple() -> (MemoriaMultiple, MemoriaMultiple) {
    let (ae, bl, be, al) = par_de_tubos();
    let (a_tx, b_rx) = crossbeam_channel::unbounded();
    let (b_tx, a_rx) = crossbeam_channel::unbounded();
    (
        MemoriaMultiple {
            principal: Some(Flujo {
                lectura: Box::new(al),
                escritura: Box::new(ae),
            }),
            abiertos: a_tx,
            aceptados: a_rx,
            nombre: "a",
        },
        MemoriaMultiple {
            principal: Some(Flujo {
                lectura: Box::new(bl),
                escritura: Box::new(be),
            }),
            abiertos: b_tx,
            aceptados: b_rx,
            nombre: "b",
        },
    )
}

/// Envuelve una escritura y la corta tras `limite` bytes: a partir de ahí,
/// `BrokenPipe`, como una conexión que se cae. Para las pruebas de
/// reanudación.
#[derive(Debug)]
pub struct Cortador<W> {
    interno: Option<W>,
    restante: u64,
}

impl<W: Write> Cortador<W> {
    /// Corta tras `limite` bytes.
    pub fn nuevo(interno: W, limite: u64) -> Self {
        Self {
            interno: Some(interno),
            restante: limite,
        }
    }
}

impl<W: Write> Write for Cortador<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let Some(w) = self.interno.as_mut() else {
            return Err(io::Error::from(io::ErrorKind::BrokenPipe));
        };
        if self.restante == 0 {
            // Se suelta el tubo: el otro lado ve el final del flujo.
            self.interno = None;
            return Err(io::Error::from(io::ErrorKind::BrokenPipe));
        }
        let n = buf
            .len()
            .min(usize::try_from(self.restante).unwrap_or(usize::MAX));
        let n = w.write(&buf[..n])?;
        self.restante -= n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        match self.interno.as_mut() {
            Some(w) => w.flush(),
            None => Err(io::Error::from(io::ErrorKind::BrokenPipe)),
        }
    }
}

/// Envuelve una escritura y cambia un bit del byte número `posicion`. Para
/// las pruebas de tramas dañadas.
#[derive(Debug)]
pub struct Corruptor<W> {
    interno: W,
    posicion: u64,
    escritos: u64,
}

impl<W: Write> Corruptor<W> {
    /// Daña el byte `posicion` (contado desde el principio del flujo).
    pub fn nuevo(interno: W, posicion: u64) -> Self {
        Self {
            interno,
            posicion,
            escritos: 0,
        }
    }
}

impl<W: Write> Write for Corruptor<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let inicio = self.escritos;
        let fin = inicio + buf.len() as u64;
        let n = if (inicio..fin).contains(&self.posicion) {
            let mut copia = buf.to_vec();
            copia[(self.posicion - inicio) as usize] ^= 0x10;
            // Todo de una vez para que el byte dañado no se repita.
            self.interno.write_all(&copia)?;
            buf.len()
        } else {
            self.interno.write(buf)?
        };
        self.escritos += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.interno.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tubo_lleva_bytes_y_cierra() {
        let (mut e, mut l) = tubo(4);
        let h = std::thread::spawn(move || {
            e.write_all(b"hola, mundo").unwrap();
        });
        let mut v = Vec::new();
        l.read_to_end(&mut v).unwrap();
        h.join().unwrap();
        assert_eq!(v, b"hola, mundo");
    }

    #[test]
    fn escribir_sin_lector_es_tuberia_rota() {
        let (mut e, l) = tubo(4);
        drop(l);
        assert_eq!(
            e.write(b"x").map_err(|e| e.kind()).err(),
            Some(io::ErrorKind::BrokenPipe)
        );
    }

    #[test]
    fn cortador() {
        let (e, mut l) = tubo(64);
        let mut c = Cortador::nuevo(e, 5);
        assert_eq!(c.write(b"0123456789").unwrap(), 5);
        assert!(c.write(b"x").is_err());
        let mut v = Vec::new();
        l.read_to_end(&mut v).unwrap();
        assert_eq!(v, b"01234");
    }
}
