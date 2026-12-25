// SPDX-License-Identifier: GPL-3.0-or-later

//! Mensajes del protocolo y su codificación (fase5 §4).
//!
//! Reglas de compatibilidad:
//!
//! - La **versión** se negocia en el saludo: cada lado dice el rango que
//!   entiende y se usa la mayor común. Sin ninguna en común, los dos cierran
//!   con [`ErrorRed::VersionIncompatible`].
//! - Las **capacidades** (bits de [`capacidad`]) se negocian también en el
//!   saludo: vale la intersección. Lo nuevo que un lado puede no entender
//!   (delta, varios flujos, diccionarios) va detrás de una capacidad.
//! - Un mensaje crece **añadiendo campos al final**: el lector ignora lo que
//!   sobra (ver [`crate::codec`]).
//! - Tipos de mensaje desconocidos: los de `0x80` en adelante son opcionales y
//!   se ignoran; uno desconocido por debajo de `0x80` es un error de
//!   protocolo.

use crate::ErrorRed;
use crate::codec::{Escritor, Lector};

/// Versión más antigua del protocolo que entiende este programa.
pub const VERSION_MIN: u16 = 1;
/// Versión más nueva del protocolo que entiende este programa.
pub const VERSION_MAX: u16 = 1;

/// Tipos de mensaje (byte de tipo de la trama).
pub mod tipo {
    /// [`super::Saludo`]: el primero de cada lado.
    pub const SALUDO: u8 = 0x01;
    /// [`super::Abrir`]: el cliente le dice al agente qué hacer.
    pub const ABRIR: u8 = 0x02;
    /// El agente acepta la petición (cuerpo vacío).
    pub const LISTO: u8 = 0x03;
    /// Primera trama de un flujo de datos extra (capacidad
    /// [`super::capacidad::VARIOS_FLUJOS`]): su índice (varint, desde 1).
    pub const FLUJO: u8 = 0x04;
    /// [`super::Manifiesto`]: una parte del manifiesto.
    pub const MANIFIESTO: u8 = 0x10;
    /// El emisor no tiene más entradas que anunciar (cuerpo vacío).
    pub const FIN_MANIFIESTO: u8 = 0x11;
    /// [`super::Respuesta`]: qué necesita el receptor de cada entrada.
    pub const RESPUESTA: u8 = 0x12;
    /// [`super::Firma`]: los trozos del origen de un fichero que el receptor
    /// tiene en una versión anterior (delta).
    pub const FIRMA: u8 = 0x13;
    /// [`super::Pide`]: qué partes de ese fichero necesita el receptor.
    pub const PIDE: u8 = 0x14;
    /// [`super::Datos`]: un paquete de ficheros pequeños o un trozo de uno
    /// grande.
    pub const DATOS: u8 = 0x20;
    /// El emisor no va a enviar más datos (cuerpo vacío).
    pub const FIN_DATOS: u8 = 0x21;
    /// El emisor no puede enviar (o terminar) una entrada que el receptor
    /// pidió: id (varint) y motivo (texto). Va en orden con los datos.
    pub const ABANDONO: u8 = 0x22;
    /// [`super::Confirmacion`]: ficheros terminados (o fallidos) en el destino.
    pub const CONFIRMACION: u8 = 0x30;
    /// [`super::Resumen`]: el receptor terminó; último mensaje.
    pub const RESUMEN: u8 = 0x31;
    /// [`super::MensajeError`]: error fatal; después se cierra.
    pub const ERROR: u8 = 0x7f;
    /// Desde aquí, mensajes opcionales: quien no los entienda los ignora.
    pub const PRIMERO_OPCIONAL: u8 = 0x80;
}

/// Capacidades que se negocian en el saludo (bits de un `u64`).
pub mod capacidad {
    /// Paquetes y trozos comprimidos con zstd.
    pub const ZSTD: u64 = 1 << 0;
    /// El receptor responde con lo que ya tiene (deduplicación por hash).
    pub const DEDUPLICACION: u64 = 1 << 1;
    /// El receptor guarda lo recibido y responde desde dónde seguir.
    pub const REANUDACION: u64 = 1 << 2;
    /// Ficheros pequeños empaquetados (varias piezas por mensaje de datos).
    pub const PAQUETES: u64 = 1 << 3;
    /// Delta por trozos definidos por el contenido para ficheros modificados
    /// (fase5 §10): `Necesita::Delta`, `FIRMA` y `PIDE`.
    pub const DELTA: u64 = 1 << 4;
    /// Varios flujos de datos además del de control (QUIC, fase5 §11). Solo
    /// la anuncia un lado cuyo transporte los tiene.
    pub const VARIOS_FLUJOS: u64 = 1 << 5;
    /// Reservada (Fase 6): diccionarios zstd entrenados por lote.
    pub const DICCIONARIOS: u64 = 1 << 6;

    /// Las que implementa esta versión.
    pub const PROPIAS: u64 = ZSTD | DEDUPLICACION | REANUDACION | PAQUETES | DELTA;
}

/// Longitud de una huella BLAKE3.
pub const LONGITUD_HUELLA: usize = 32;

/// Flujos de datos extra como mucho.
pub const MAXIMO_FLUJOS: u8 = 16;

/// Primer mensaje de cada lado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saludo {
    /// Versión más antigua que entiende.
    pub version_min: u16,
    /// Versión más nueva que entiende.
    pub version_max: u16,
    /// Capacidades ([`capacidad`]).
    pub capacidades: u64,
    /// Programa y versión, para los mensajes («copyza 0.1.0»).
    pub programa: String,
}

impl Saludo {
    /// El saludo de este programa.
    pub fn propio() -> Self {
        Self {
            version_min: VERSION_MIN,
            version_max: VERSION_MAX,
            capacidades: capacidad::PROPIAS,
            programa: format!("copyza {}", env!("CARGO_PKG_VERSION")),
        }
    }

    /// El saludo de este programa con un transporte que tiene (o no) varios
    /// flujos.
    pub fn propio_con_flujos(varios: bool) -> Self {
        let mut s = Self::propio();
        if varios {
            s.capacidades |= capacidad::VARIOS_FLUJOS;
        }
        s
    }

    /// Versión y capacidades acordadas con el saludo del otro lado.
    pub fn acordar(&self, otro: &Saludo) -> Result<(u16, u64), ErrorRed> {
        let version = self.version_max.min(otro.version_max);
        if version < self.version_min.max(otro.version_min) {
            return Err(ErrorRed::VersionIncompatible {
                local_min: self.version_min,
                local_max: self.version_max,
                remota_min: otro.version_min,
                remota_max: otro.version_max,
            });
        }
        Ok((version, self.capacidades & otro.capacidades))
    }

    /// Cuerpo codificado.
    pub fn codificar(&self) -> Vec<u8> {
        let mut e = Escritor::nuevo();
        e.var(self.version_min.into())
            .var(self.version_max.into())
            .var(self.capacidades)
            .texto(&self.programa);
        e.terminar()
    }

    /// Lee un cuerpo.
    pub fn decodificar(cuerpo: &[u8]) -> Result<Self, ErrorRed> {
        let mut l = Lector::nuevo(cuerpo);
        Ok(Self {
            version_min: l.var_hasta(u16::MAX.into())? as u16,
            version_max: l.var_hasta(u16::MAX.into())? as u16,
            capacidades: l.var()?,
            programa: l.texto()?.to_owned(),
        })
    }
}

/// Qué hacer si el destino existe y es distinto (como `--si-existe`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SiExiste {
    /// No tocarlo.
    #[default]
    Saltar,
    /// Sustituirlo.
    Reemplazar,
    /// Sustituirlo si el origen es más reciente.
    MasNuevo,
    /// Copiar con otro nombre: «foto (1).jpg».
    Ambos,
}

impl SiExiste {
    fn codigo(self) -> u8 {
        match self {
            Self::Saltar => 0,
            Self::Reemplazar => 1,
            Self::MasNuevo => 2,
            Self::Ambos => 3,
        }
    }

    fn desde(c: u8) -> Result<Self, ErrorRed> {
        Ok(match c {
            0 => Self::Saltar,
            1 => Self::Reemplazar,
            2 => Self::MasNuevo,
            3 => Self::Ambos,
            _ => return Err(ErrorRed::Protocolo(format!("política desconocida {c}"))),
        })
    }
}

/// Opciones del receptor: cómo escribir en el destino.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpcionesReceptor {
    /// Política de conflictos.
    pub si_existe: SiExiste,
    /// Saltar sin más los que ya están idénticos (mismo tamaño y hash).
    pub saltar_identicos: bool,
    /// Releer del disco cada fichero escrito y compararlo con el hash del
    /// origen (`true`, por defecto) o fiarse del hash de lo recibido.
    pub releer: bool,
    /// Aplicar fecha de modificación y permisos.
    pub metadatos: bool,
}

impl Default for OpcionesReceptor {
    fn default() -> Self {
        Self {
            si_existe: SiExiste::Saltar,
            saltar_identicos: true,
            releer: true,
            metadatos: true,
        }
    }
}

/// Opciones del emisor: cómo enviar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpcionesEmisor {
    /// Nivel de zstd: `None` sin compresión; `Some(n)` con el nivel `n`.
    pub compresion: Option<i32>,
    /// Seguir los enlaces simbólicos (copiar lo que apuntan).
    pub seguir_enlaces: bool,
}

impl Default for OpcionesEmisor {
    fn default() -> Self {
        Self {
            compresion: Some(crate::compresion::NIVEL_POR_DEFECTO),
            seguir_enlaces: false,
        }
    }
}

/// Papel del agente en una transferencia.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Papel {
    /// El agente recibe y escribe en `destino` (`copyza cp local host:ruta`).
    Receptor {
        /// Ruta de destino en el equipo del agente, en bytes (`/` como
        /// separador también en Windows).
        destino: Vec<u8>,
        /// Cuántos orígenes hay.
        origenes: u32,
        /// Copiar dentro de `destino` aunque no exista como carpeta (la ruta
        /// acababa en separador).
        dentro: bool,
        /// Cómo escribir.
        opciones: OpcionesReceptor,
    },
    /// El agente lee y envía `origenes` (`copyza cp host:ruta local`).
    Emisor {
        /// Rutas de origen en el equipo del agente, en bytes.
        origenes: Vec<Vec<u8>>,
        /// Cómo enviar.
        opciones: OpcionesEmisor,
    },
}

/// Petición del cliente al agente, justo después del saludo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Abrir {
    /// Identificador estable de la transferencia (mismo origen y destino,
    /// mismo identificador): nombra el diario y los temporales del receptor
    /// para reanudar.
    pub id: u64,
    /// Qué hace el agente.
    pub papel: Papel,
    /// Flujos de datos extra que abrirá el cliente tras `LISTO` si se acordó
    /// [`capacidad::VARIOS_FLUJOS`] (0: todo por el principal). Campo añadido
    /// al final: un agente que no lo conoce lo ignora (y no anuncia la
    /// capacidad).
    pub flujos: u8,
}

impl Abrir {
    /// Cuerpo codificado.
    pub fn codificar(&self) -> Vec<u8> {
        let mut e = Escritor::nuevo();
        e.var(self.id);
        match &self.papel {
            Papel::Receptor {
                destino,
                origenes,
                dentro,
                opciones,
            } => {
                e.u8(0)
                    .bytes(destino)
                    .var((*origenes).into())
                    .u8((*dentro).into())
                    .u8(opciones.si_existe.codigo())
                    .u8(opciones.saltar_identicos.into())
                    .u8(opciones.releer.into())
                    .u8(opciones.metadatos.into());
            }
            Papel::Emisor { origenes, opciones } => {
                e.u8(1).var(origenes.len() as u64);
                for o in origenes {
                    e.bytes(o);
                }
                // 0: sin compresión; n + 1: nivel n (los niveles negativos de
                // zstd no se usan).
                e.var(opciones.compresion.map_or(0, |n| n.max(0) as u64 + 1))
                    .u8(opciones.seguir_enlaces.into());
            }
        }
        e.u8(self.flujos);
        e.terminar()
    }

    /// Lee un cuerpo.
    pub fn decodificar(cuerpo: &[u8]) -> Result<Self, ErrorRed> {
        let mut l = Lector::nuevo(cuerpo);
        let id = l.var()?;
        let papel = match l.u8()? {
            0 => Papel::Receptor {
                destino: l.bytes()?.to_vec(),
                origenes: l.var_hasta(u32::MAX.into())? as u32,
                dentro: l.u8()? != 0,
                opciones: OpcionesReceptor {
                    si_existe: SiExiste::desde(l.u8()?)?,
                    saltar_identicos: l.u8()? != 0,
                    releer: l.u8()? != 0,
                    metadatos: l.u8()? != 0,
                },
            },
            1 => {
                let n = l.var_hasta(1 << 16)?;
                let mut origenes = Vec::with_capacity(n as usize);
                for _ in 0..n {
                    origenes.push(l.bytes()?.to_vec());
                }
                let c = l.var_hasta(23)?;
                Papel::Emisor {
                    origenes,
                    opciones: OpcionesEmisor {
                        compresion: c.checked_sub(1).map(|n| n as i32),
                        seguir_enlaces: l.u8()? != 0,
                    },
                }
            }
            p => return Err(ErrorRed::Protocolo(format!("papel desconocido {p}"))),
        };
        let flujos = if l.queda() {
            (l.var_hasta(MAXIMO_FLUJOS.into())? as u8).min(MAXIMO_FLUJOS)
        } else {
            0
        };
        Ok(Self { id, papel, flujos })
    }
}

/// Clase de una entrada del manifiesto.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaseEntrada {
    /// Fichero normal, con su BLAKE3.
    Fichero {
        /// BLAKE3 del contenido.
        huella: [u8; LONGITUD_HUELLA],
    },
    /// Carpeta.
    Carpeta,
    /// Enlace simbólico, con su objetivo en bytes nativos.
    Enlace {
        /// Objetivo del enlace (sin reescribir).
        objetivo: Vec<u8>,
    },
}

/// Una entrada del manifiesto.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entrada {
    /// Identificador dentro de la transferencia (lo asigna el emisor, en
    /// orden).
    pub id: u64,
    /// Ruta relativa a la raíz de la transferencia, con `/` entre
    /// componentes. El primer componente es el nombre del origen.
    pub ruta: Vec<u8>,
    /// Tamaño en bytes (0 en carpetas y enlaces).
    pub tamano: u64,
    /// Fecha de modificación: segundos desde 1970 (con signo).
    pub mtime_s: i64,
    /// Fecha de modificación: nanosegundos.
    pub mtime_ns: u32,
    /// Permisos Unix (`st_mode & 0o7777`); 0 si no se saben (Windows).
    pub modo: u32,
    /// Clase y lo propio de la clase.
    pub clase: ClaseEntrada,
}

/// Una parte del manifiesto.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Manifiesto {
    /// Entradas, en orden de identificador.
    pub entradas: Vec<Entrada>,
}

impl Manifiesto {
    /// Cuerpo codificado.
    pub fn codificar(&self) -> Vec<u8> {
        let mut e = Escritor::con_capacidad(self.entradas.len() * 80);
        e.var(self.entradas.len() as u64);
        for en in &self.entradas {
            e.var(en.id)
                .bytes(&en.ruta)
                .var(en.tamano)
                .var_signo(en.mtime_s)
                .var(en.mtime_ns.into())
                .var(en.modo.into());
            match &en.clase {
                ClaseEntrada::Fichero { huella } => {
                    e.u8(0).crudo(huella);
                }
                ClaseEntrada::Carpeta => {
                    e.u8(1);
                }
                ClaseEntrada::Enlace { objetivo } => {
                    e.u8(2).bytes(objetivo);
                }
            }
        }
        e.terminar()
    }

    /// Lee un cuerpo.
    pub fn decodificar(cuerpo: &[u8]) -> Result<Self, ErrorRed> {
        let mut l = Lector::nuevo(cuerpo);
        let n = l.var_hasta(1 << 20)?;
        let mut entradas = Vec::with_capacity(n as usize);
        for _ in 0..n {
            let id = l.var()?;
            let ruta = l.bytes()?.to_vec();
            let tamano = l.var()?;
            let mtime_s = l.var_signo()?;
            let mtime_ns = l.var_hasta(999_999_999)? as u32;
            let modo = l.var_hasta(u32::MAX.into())? as u32;
            let clase = match l.u8()? {
                0 => {
                    let mut huella = [0u8; LONGITUD_HUELLA];
                    huella.copy_from_slice(l.crudo(LONGITUD_HUELLA)?);
                    ClaseEntrada::Fichero { huella }
                }
                1 => ClaseEntrada::Carpeta,
                2 => ClaseEntrada::Enlace {
                    objetivo: l.bytes()?.to_vec(),
                },
                c => return Err(ErrorRed::Protocolo(format!("clase de entrada {c}"))),
            };
            entradas.push(Entrada {
                id,
                ruta,
                tamano,
                mtime_s,
                mtime_ns,
                modo,
                clase,
            });
        }
        Ok(Self { entradas })
    }
}

/// Por qué una entrada no necesita datos.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MotivoListo {
    /// El destino ya la tiene idéntica (mismo tamaño y hash).
    YaEsta,
    /// Carpeta o enlace creados.
    Creada,
    /// Existe y es distinta, y la política dice no tocarla.
    Saltada,
    /// Mismo contenido que otro fichero que ya estaba en el destino: copiado
    /// allí mismo, sin pasar por la red.
    CopiadaEnDestino,
}

/// Lo que el receptor necesita de una entrada.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Necesita {
    /// Los datos desde `desde` (0: todo; más: reanudación).
    Datos {
        /// Primer byte que falta.
        desde: u64,
    },
    /// Nada: ya está resuelta.
    Nada(MotivoListo),
    /// Nada por ahora: tiene el mismo contenido que la entrada `de` de esta
    /// misma transferencia, y la copiará en el destino cuando la tenga. El
    /// resultado llega en una confirmación.
    Duplicado {
        /// Entrada con el mismo contenido.
        de: u64,
    },
    /// No se puede escribir (ruta no válida en el destino…).
    Fallida {
        /// Motivo.
        mensaje: String,
    },
    /// El destino tiene una versión anterior distinta: «mándame la firma
    /// (los trozos) y te pido lo que me falte» (capacidad
    /// [`capacidad::DELTA`]).
    Delta,
}

/// Respuesta del receptor a una parte del manifiesto.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Respuesta {
    /// Una por entrada de la parte, en el mismo orden.
    pub items: Vec<(u64, Necesita)>,
}

impl Respuesta {
    /// Cuerpo codificado.
    pub fn codificar(&self) -> Vec<u8> {
        let mut e = Escritor::con_capacidad(self.items.len() * 4);
        e.var(self.items.len() as u64);
        for (id, n) in &self.items {
            e.var(*id);
            match n {
                Necesita::Datos { desde } => {
                    e.u8(0).var(*desde);
                }
                Necesita::Nada(m) => {
                    e.u8(1).u8(match m {
                        MotivoListo::YaEsta => 0,
                        MotivoListo::Creada => 1,
                        MotivoListo::Saltada => 2,
                        MotivoListo::CopiadaEnDestino => 3,
                    });
                }
                Necesita::Duplicado { de } => {
                    e.u8(2).var(*de);
                }
                Necesita::Fallida { mensaje } => {
                    e.u8(3).texto(mensaje);
                }
                Necesita::Delta => {
                    e.u8(4);
                }
            }
        }
        e.terminar()
    }

    /// Lee un cuerpo.
    pub fn decodificar(cuerpo: &[u8]) -> Result<Self, ErrorRed> {
        let mut l = Lector::nuevo(cuerpo);
        let n = l.var_hasta(1 << 20)?;
        let mut items = Vec::with_capacity(n as usize);
        for _ in 0..n {
            let id = l.var()?;
            let necesita = match l.u8()? {
                0 => Necesita::Datos { desde: l.var()? },
                1 => Necesita::Nada(match l.u8()? {
                    0 => MotivoListo::YaEsta,
                    1 => MotivoListo::Creada,
                    2 => MotivoListo::Saltada,
                    3 => MotivoListo::CopiadaEnDestino,
                    m => return Err(ErrorRed::Protocolo(format!("motivo desconocido {m}"))),
                }),
                2 => Necesita::Duplicado { de: l.var()? },
                3 => Necesita::Fallida {
                    mensaje: l.texto()?.to_owned(),
                },
                4 => Necesita::Delta,
                c => return Err(ErrorRed::Protocolo(format!("respuesta desconocida {c}"))),
            };
            items.push((id, necesita));
        }
        Ok(Self { items })
    }
}

/// Trozos de una firma por mensaje, como mucho (unos 2 MiB).
pub const TROZOS_POR_FIRMA: usize = 100_000;

/// Una parte de la firma de un fichero: sus trozos definidos por el contenido
/// ([`crate::cdc`]), en orden. Un fichero de 10 GiB tiene unos 160 000.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Firma {
    /// Entrada del manifiesto.
    pub id: u64,
    /// Longitud y huella truncada de cada trozo.
    pub trozos: Vec<(u32, [u8; crate::cdc::LONGITUD_HUELLA_TROZO])>,
    /// `true` en la última parte.
    pub ultima: bool,
}

impl Firma {
    /// Cuerpo codificado.
    pub fn codificar(&self) -> Vec<u8> {
        let mut e = Escritor::con_capacidad(16 + self.trozos.len() * 20);
        e.var(self.id)
            .u8(self.ultima.into())
            .var(self.trozos.len() as u64);
        for (n, h) in &self.trozos {
            e.var((*n).into()).crudo(h);
        }
        e.terminar()
    }

    /// Lee un cuerpo.
    pub fn decodificar(cuerpo: &[u8]) -> Result<Self, ErrorRed> {
        let mut l = Lector::nuevo(cuerpo);
        let id = l.var()?;
        let ultima = l.u8()? != 0;
        let n = l.var_hasta(TROZOS_POR_FIRMA as u64)?;
        let mut trozos = Vec::with_capacity(n as usize);
        for _ in 0..n {
            let longitud = l.var_hasta(crate::cdc::MAXIMO as u64)? as u32;
            if longitud == 0 {
                return Err(ErrorRed::Protocolo("trozo vacío en una firma".into()));
            }
            let mut h = [0u8; crate::cdc::LONGITUD_HUELLA_TROZO];
            h.copy_from_slice(l.crudo(crate::cdc::LONGITUD_HUELLA_TROZO)?);
            trozos.push((longitud, h));
        }
        Ok(Self { id, trozos, ultima })
    }
}

/// Lo que el receptor necesita de un fichero tras ver su firma.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pide {
    /// Entrada del manifiesto.
    pub id: u64,
    /// `true`: el fichero entero (cambió más de la mitad, o la versión
    /// anterior no se pudo leer). Entonces `rangos` va vacío.
    pub todo: bool,
    /// Rangos `(desplazamiento, longitud)` del origen, en orden y sin
    /// solaparse. Vacío y sin `todo`: nada (todo está en la versión anterior).
    pub rangos: Vec<(u64, u64)>,
}

impl Pide {
    /// Rangos por mensaje, como mucho.
    pub const MAXIMO_RANGOS: u64 = 1 << 20;

    /// Cuerpo codificado.
    pub fn codificar(&self) -> Vec<u8> {
        let mut e = Escritor::con_capacidad(16 + self.rangos.len() * 8);
        e.var(self.id)
            .u8(self.todo.into())
            .var(self.rangos.len() as u64);
        for (d, n) in &self.rangos {
            e.var(*d).var(*n);
        }
        e.terminar()
    }

    /// Lee un cuerpo.
    pub fn decodificar(cuerpo: &[u8]) -> Result<Self, ErrorRed> {
        let mut l = Lector::nuevo(cuerpo);
        let id = l.var()?;
        let todo = l.u8()? != 0;
        let n = l.var_hasta(Self::MAXIMO_RANGOS)?;
        let mut rangos = Vec::with_capacity(n as usize);
        for _ in 0..n {
            rangos.push((l.var()?, l.var()?));
        }
        Ok(Self { id, todo, rangos })
    }
}

/// Compresión del cuerpo de un mensaje de datos.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compresion {
    /// Tal cual.
    Ninguna,
    /// zstd (un marco completo).
    Zstd,
}

/// Un trozo de un fichero dentro de un mensaje de datos.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pieza {
    /// Entrada del manifiesto.
    pub id: u64,
    /// Desplazamiento dentro del fichero.
    pub desplazamiento: u64,
    /// Bytes de la pieza (pueden ser 0: fichero vacío).
    pub longitud: u64,
}

/// Mensaje de datos: varias piezas seguidas en un cuerpo (paquete de
/// ficheros pequeños) o una sola (trozo de un fichero grande).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Datos {
    /// Piezas, en el orden en que van en el cuerpo.
    pub piezas: Vec<Pieza>,
    /// Compresión del cuerpo.
    pub compresion: Compresion,
    /// Longitud del cuerpo sin comprimir (suma de las piezas).
    pub longitud_original: u64,
    /// Cuerpo, comprimido o no.
    pub cuerpo: Vec<u8>,
}

impl Datos {
    /// Cuerpo codificado.
    pub fn codificar(&self) -> Vec<u8> {
        let mut e = Escritor::con_capacidad(self.cuerpo.len() + 16 + self.piezas.len() * 8);
        e.var(self.piezas.len() as u64);
        for p in &self.piezas {
            e.var(p.id).var(p.desplazamiento).var(p.longitud);
        }
        e.u8(match self.compresion {
            Compresion::Ninguna => 0,
            Compresion::Zstd => 1,
        })
        .var(self.longitud_original)
        .bytes(&self.cuerpo);
        e.terminar()
    }

    /// Lee un cuerpo.
    pub fn decodificar(cuerpo: &[u8]) -> Result<Self, ErrorRed> {
        let mut l = Lector::nuevo(cuerpo);
        let n = l.var_hasta(1 << 20)?;
        let mut piezas = Vec::with_capacity(n as usize);
        let mut suma: u64 = 0;
        for _ in 0..n {
            let p = Pieza {
                id: l.var()?,
                desplazamiento: l.var()?,
                longitud: l.var_hasta(crate::trama::TRAMA_MAXIMA as u64)?,
            };
            suma += p.longitud;
            piezas.push(p);
        }
        let compresion = match l.u8()? {
            0 => Compresion::Ninguna,
            1 => Compresion::Zstd,
            c => return Err(ErrorRed::Protocolo(format!("compresión desconocida {c}"))),
        };
        let longitud_original = l.var_hasta(crate::trama::TRAMA_MAXIMA as u64)?;
        if longitud_original != suma {
            return Err(ErrorRed::TramaDanada(
                "las piezas no suman la longitud del paquete".to_owned(),
            ));
        }
        let datos = l.bytes()?.to_vec();
        if compresion == Compresion::Ninguna && datos.len() as u64 != longitud_original {
            return Err(ErrorRed::TramaDanada(
                "el paquete no mide lo que dicen sus piezas".to_owned(),
            ));
        }
        Ok(Self {
            piezas,
            compresion,
            longitud_original,
            cuerpo: datos,
        })
    }
}

/// Resultado de un fichero en el destino.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resultado {
    /// Escrito, verificado y con su nombre final.
    Hecho,
    /// No se pudo.
    Fallido {
        /// Volver a enviarlo puede arreglarlo (verificación fallida, error de
        /// disco pasajero).
        reintentable: bool,
        /// Motivo, para el usuario.
        mensaje: String,
    },
}

/// Ficheros terminados en el destino.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Confirmacion {
    /// Entrada y resultado.
    pub items: Vec<(u64, Resultado)>,
}

impl Confirmacion {
    /// Cuerpo codificado.
    pub fn codificar(&self) -> Vec<u8> {
        let mut e = Escritor::con_capacidad(self.items.len() * 3);
        e.var(self.items.len() as u64);
        for (id, r) in &self.items {
            e.var(*id);
            match r {
                Resultado::Hecho => {
                    e.u8(0);
                }
                Resultado::Fallido {
                    reintentable,
                    mensaje,
                } => {
                    e.u8(1).u8((*reintentable).into()).texto(mensaje);
                }
            }
        }
        e.terminar()
    }

    /// Lee un cuerpo.
    pub fn decodificar(cuerpo: &[u8]) -> Result<Self, ErrorRed> {
        let mut l = Lector::nuevo(cuerpo);
        let n = l.var_hasta(1 << 20)?;
        let mut items = Vec::with_capacity(n as usize);
        for _ in 0..n {
            let id = l.var()?;
            let r = match l.u8()? {
                0 => Resultado::Hecho,
                1 => Resultado::Fallido {
                    reintentable: l.u8()? != 0,
                    mensaje: l.texto()?.to_owned(),
                },
                c => return Err(ErrorRed::Protocolo(format!("resultado desconocido {c}"))),
            };
            items.push((id, r));
        }
        Ok(Self { items })
    }
}

/// Último mensaje del receptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Resumen {
    /// Ficheros escritos en el destino (por la red o copiados allí).
    pub ficheros_escritos: u64,
    /// Bytes escritos en el destino.
    pub bytes_escritos: u64,
    /// Ficheros que fallaron.
    pub fallidos: u64,
}

impl Resumen {
    /// Cuerpo codificado.
    pub fn codificar(&self) -> Vec<u8> {
        let mut e = Escritor::nuevo();
        e.var(self.ficheros_escritos)
            .var(self.bytes_escritos)
            .var(self.fallidos);
        e.terminar()
    }

    /// Lee un cuerpo.
    pub fn decodificar(cuerpo: &[u8]) -> Result<Self, ErrorRed> {
        let mut l = Lector::nuevo(cuerpo);
        Ok(Self {
            ficheros_escritos: l.var()?,
            bytes_escritos: l.var()?,
            fallidos: l.var()?,
        })
    }
}

/// Error fatal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MensajeError {
    /// Para el usuario.
    pub mensaje: String,
    /// Volver a lanzar la misma orden puede terminar la transferencia (la
    /// conexión se cortó), frente a errores que se repetirían.
    pub reanudable: bool,
}

impl MensajeError {
    /// Mensaje para un error de este lado.
    pub fn de(e: &ErrorRed) -> Self {
        Self {
            mensaje: e.to_string(),
            reanudable: e.reanudable(),
        }
    }

    /// Cuerpo codificado.
    pub fn codificar(&self) -> Vec<u8> {
        let mut e = Escritor::nuevo();
        e.texto(&self.mensaje).u8(self.reanudable.into());
        e.terminar()
    }

    /// Lee un cuerpo.
    pub fn decodificar(cuerpo: &[u8]) -> Result<Self, ErrorRed> {
        let mut l = Lector::nuevo(cuerpo);
        let mensaje = l.texto()?.to_owned();
        // Campo añadido al final: opcional.
        let reanudable = l.queda() && l.u8()? != 0;
        Ok(Self {
            mensaje,
            reanudable,
        })
    }

    /// El error que representa en este lado.
    pub fn a_error(self) -> ErrorRed {
        if self.reanudable {
            ErrorRed::RemotoReanudable(self.mensaje)
        } else {
            ErrorRed::Remoto(self.mensaje)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negociacion_de_version() {
        let a = Saludo::propio();
        let mut b = Saludo::propio();
        assert_eq!(a.acordar(&b).ok().map(|v| v.0), Some(VERSION_MAX));
        b.version_min = VERSION_MAX + 1;
        b.version_max = VERSION_MAX + 3;
        assert!(matches!(
            a.acordar(&b),
            Err(ErrorRed::VersionIncompatible { .. })
        ));
        // Un lado más nuevo que aún entiende la nuestra: se usa la nuestra.
        b.version_min = VERSION_MIN;
        assert_eq!(a.acordar(&b).ok().map(|v| v.0), Some(VERSION_MAX));
    }

    #[test]
    fn capacidades_en_comun() {
        let a = Saludo::propio();
        let mut b = Saludo::propio();
        b.capacidades = capacidad::ZSTD | capacidad::DICCIONARIOS;
        assert_eq!(a.acordar(&b).ok().map(|v| v.1), Some(capacidad::ZSTD));
    }

    #[test]
    fn mensajes_de_ida_y_vuelta() {
        let abrir = Abrir {
            id: 0xdead_beef,
            flujos: 4,
            papel: Papel::Receptor {
                destino: b"/srv/copias".to_vec(),
                origenes: 2,
                dentro: true,
                opciones: OpcionesReceptor {
                    si_existe: SiExiste::MasNuevo,
                    ..OpcionesReceptor::default()
                },
            },
        };
        assert_eq!(Abrir::decodificar(&abrir.codificar()).ok(), Some(abrir));
        let abrir = Abrir {
            id: 1,
            flujos: 0,
            papel: Papel::Emisor {
                origenes: vec![b"a".to_vec(), b"b/c".to_vec()],
                opciones: OpcionesEmisor {
                    compresion: None,
                    seguir_enlaces: true,
                },
            },
        };
        assert_eq!(Abrir::decodificar(&abrir.codificar()).ok(), Some(abrir));

        let m = Manifiesto {
            entradas: vec![
                Entrada {
                    id: 0,
                    ruta: b"Fotos".to_vec(),
                    tamano: 0,
                    mtime_s: -5,
                    mtime_ns: 999_999_999,
                    modo: 0o755,
                    clase: ClaseEntrada::Carpeta,
                },
                Entrada {
                    id: 1,
                    ruta: b"Fotos/a.jpg".to_vec(),
                    tamano: 1 << 40,
                    mtime_s: 1_700_000_000,
                    mtime_ns: 1,
                    modo: 0o644,
                    clase: ClaseEntrada::Fichero { huella: [7; 32] },
                },
                Entrada {
                    id: 2,
                    ruta: b"Fotos/l".to_vec(),
                    tamano: 0,
                    mtime_s: 0,
                    mtime_ns: 0,
                    modo: 0,
                    clase: ClaseEntrada::Enlace {
                        objetivo: b"a.jpg".to_vec(),
                    },
                },
            ],
        };
        assert_eq!(Manifiesto::decodificar(&m.codificar()).ok(), Some(m));

        let r = Respuesta {
            items: vec![
                (0, Necesita::Nada(MotivoListo::Creada)),
                (1, Necesita::Datos { desde: 4096 }),
                (2, Necesita::Duplicado { de: 1 }),
                (4, Necesita::Delta),
                (
                    3,
                    Necesita::Fallida {
                        mensaje: "nombre no válido".into(),
                    },
                ),
            ],
        };
        assert_eq!(Respuesta::decodificar(&r.codificar()).ok(), Some(r));

        let d = Datos {
            piezas: vec![
                Pieza {
                    id: 1,
                    desplazamiento: 0,
                    longitud: 3,
                },
                Pieza {
                    id: 2,
                    desplazamiento: 0,
                    longitud: 0,
                },
            ],
            compresion: Compresion::Ninguna,
            longitud_original: 3,
            cuerpo: b"abc".to_vec(),
        };
        assert_eq!(Datos::decodificar(&d.codificar()).ok(), Some(d));

        let f = Firma {
            id: 9,
            trozos: vec![(65_536, [3; 16]), (17, [4; 16])],
            ultima: true,
        };
        assert_eq!(Firma::decodificar(&f.codificar()).ok(), Some(f));
        let pide = Pide {
            id: 9,
            todo: false,
            rangos: vec![(0, 10), (65_536, 17)],
        };
        assert_eq!(Pide::decodificar(&pide.codificar()).ok(), Some(pide));

        let c = Confirmacion {
            items: vec![
                (1, Resultado::Hecho),
                (
                    2,
                    Resultado::Fallido {
                        reintentable: true,
                        mensaje: "x".into(),
                    },
                ),
            ],
        };
        assert_eq!(Confirmacion::decodificar(&c.codificar()).ok(), Some(c));
    }

    #[test]
    fn un_campo_nuevo_al_final_se_ignora() {
        let s = Saludo::propio();
        let mut cuerpo = s.codificar();
        cuerpo.extend_from_slice(&[0x05, 0x01, 0x02]);
        assert_eq!(Saludo::decodificar(&cuerpo).ok(), Some(s));
    }

    #[test]
    fn piezas_que_no_suman_son_un_error() {
        let d = Datos {
            piezas: vec![Pieza {
                id: 1,
                desplazamiento: 0,
                longitud: 10,
            }],
            compresion: Compresion::Ninguna,
            longitud_original: 3,
            cuerpo: b"abc".to_vec(),
        };
        assert!(Datos::decodificar(&d.codificar()).is_err());
    }
}
