// SPDX-License-Identifier: GPL-3.0-or-later

//! Binario `copyza`: copiar, mover y verificar desde la terminal.
//!
//! Diseño en `docs/diseno/fase1.md` §9.D. La salida humana va a stderr; con
//! `--json`, stdout lleva solo los eventos del motor, uno por línea (JSON
//! Lines, `copyza_core::VERSION_EVENTOS`).

mod equipos;
// --- F7 ---
mod distribucion;
// --- fin F7 ---
mod formato;
mod historial;
mod integrar;
// --- F8A ---
mod integridad;
// --- fin F8A ---
mod manifiesto;
// --- F8B: copias programadas ---
mod notificar;
mod nube;
mod programar;
// --- fin F8B ---
mod remoto;
mod salida;
mod senal;

use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::error::{ContextKind, ContextValue, ErrorKind};
use clap::{ArgAction, Args, CommandFactory, FromArgMatches, Parser, Subcommand, ValueEnum};
use copyza_core::{
    Algoritmo, Destino, Enlaces, EstrategiaPedida, Motor, OpcionesMetadatos, Operacion,
    OrdenFisico, Peticion, PeticionVerificacion, PoliticaConflictos, Referencia, Resolucion,
    ResumenDiario, RutaEvento, Sincronizacion, Verificacion,
};
use serde::Serialize;

use crate::manifiesto::Recolector;
use crate::salida::{Ejecucion, Orden};

/// Códigos de salida. Estables: los scripts dependen de ellos.
pub mod codigos {
    /// Completada: todo copiado (y verificado, si se pidió).
    pub const EXITO: u8 = 0;
    /// Completada con errores: algún fichero falló (el resto se copió) o, en
    /// `verify`, algún fichero es distinto o falta.
    pub const CON_ERRORES: u8 = 1;
    /// Uso incorrecto: opciones o argumentos no válidos, tarea inexistente.
    pub const USO: u8 = 2;
    /// Cancelada (Ctrl+C). Reanudable con `copyza resume`.
    pub const CANCELADA: u8 = 3;
    /// Fallida: la tarea no pudo empezar o seguir (origen inexistente, destino
    /// dentro del origen, diario ilegible…).
    pub const FALLIDA: u8 = 4;
    /// Completada sin errores, pero con avisos: ficheros que ya existían y se
    /// saltaron por ser distintos, metadatos que no se pudieron copiar o
    /// entradas especiales saltadas.
    pub const CON_AVISOS: u8 = 5;
    /// Segundo Ctrl+C: salida inmediata (128 + SIGINT, como las shells).
    pub const INTERRUMPIDA: u8 = 130;
}

const ACERCA: &str = "Copia, mueve y verifica ficheros con integridad garantizada.";

const DESPUES: &str = "\
Códigos de salida:
  0    completada
  1    completada con errores (algún fichero falló o, en verify, es distinto)
  2    uso incorrecto
  3    cancelada (Ctrl+C); se reanuda con «copyza resume»
  4    fallida (la tarea no pudo empezar o seguir)
  5    completada con avisos (ficheros existentes saltados, metadatos parciales…)
  130  interrumpida con un segundo Ctrl+C

Variables de entorno:
  NO_COLOR   sin colores (tampoco los hay si la salida no es una terminal)

Más ayuda: copyza <orden> --help";

const PLANTILLA: &str = "\
{before-help}{about-with-newline}
Uso: {usage}

{all-args}{after-help}";

#[derive(Parser, Debug)]
#[command(
    name = "copyza",
    about = ACERCA,
    help_template = PLANTILLA,
    after_help = DESPUES,
    subcommand_help_heading = "Órdenes",
    subcommand_value_name = "ORDEN",
    override_usage = "copyza <ORDEN> [OPCIONES]",
    disable_help_flag = true,
    disable_version_flag = true,
    disable_help_subcommand = true,
    arg_required_else_help = true,
    next_help_heading = "Opciones",
)]
struct Cli {
    #[command(subcommand)]
    orden: OrdenCli,

    /// Muestra esta ayuda
    #[arg(
        short = 'h',
        long = "help",
        action = ArgAction::Help,
        global = true,
        display_order = 900
    )]
    ayuda: Option<bool>,

    /// Muestra la versión
    #[arg(short = 'V', long = "version", action = ArgAction::Version, display_order = 901)]
    version: Option<bool>,
}

#[derive(Subcommand, Debug)]
enum OrdenCli {
    /// Copia ficheros y carpetas
    #[command(
        help_template = PLANTILLA,
        override_usage = "copyza cp [OPCIONES] ORIGEN... DESTINO",
        long_about = "Copia ficheros y carpetas, verificando cada fichero contra el hash \
                      calculado al leer el origen.\n\n\
                      Si DESTINO es una carpeta que existe, hay varios orígenes o DESTINO \
                      acaba en el separador (/), cada origen se copia DENTRO de DESTINO con \
                      su nombre. Si no, el único origen se copia COMO DESTINO.",
        after_help = "Ejemplos:\n  copyza cp Fotos /media/usb/\n  copyza cp --si-existe mas-nuevo --manifiesto fotos.blake3 Fotos /media/usb\n  copyza cp --simular Documentos /media/usb\n  copyza cp Fotos pepe@nas:/srv/copias/      (a otro equipo, por SSH)\n  copyza cp pepe@nas:/srv/copias/Fotos .     (desde otro equipo)"
    )]
    Cp(ArgsCopia),
    /// Mueve ficheros y carpetas (renombra si es el mismo volumen)
    #[command(
        help_template = PLANTILLA,
        override_usage = "copyza mv [OPCIONES] ORIGEN... DESTINO",
        long_about = "Mueve ficheros y carpetas. En el mismo volumen se renombran al \
                      instante; entre volúmenes se copian, se verifican y el origen se borra \
                      solo cuando el destino está confirmado en el diario.\n\n\
                      DESTINO se interpreta igual que en «copyza cp»."
    )]
    Mv(ArgsCopia),
    /// Verifica una copia contra el origen o contra un manifiesto
    #[command(
        visible_alias = "verificar",
        help_template = PLANTILLA,
        override_usage = "copyza verify [OPCIONES] ORIGEN DESTINO\n       copyza verify [OPCIONES] --manifiesto FICHERO CARPETA",
        long_about = "Verifica sin copiar nada, releyendo los ficheros sin caché.\n\n\
                      copyza verify ORIGEN DESTINO          compara los hashes de los dos lados\n\
                      copyza verify --manifiesto M CARPETA  compara CARPETA con el manifiesto M\n\n\
                      Cada fichero distinto o ausente es un error y el código de salida es 1. \
                      Con --manifiesto, los ficheros de CARPETA que no están en él se \
                      listan como sobrantes (aviso, código 5)."
    )]
    Verify(ArgsVerificar),
    /// Reanuda una tarea cancelada o interrumpida
    #[command(
        help_template = PLANTILLA,
        override_usage = "copyza resume [OPCIONES] [TAREA]",
        long_about = "Reanuda una tarea a partir de su diario: vuelve a escanear el origen, \
                      salta lo ya confirmado y termina lo demás con las opciones originales.\n\n\
                      Sin argumento, reanuda la tarea pendiente más reciente. TAREA puede ser \
                      el identificador (o su principio) que muestra «copyza list» o la ruta \
                      de un diario (.redb)."
    )]
    Resume(ArgsReanudar),
    /// Lista las tareas pendientes de reanudar
    #[command(help_template = PLANTILLA, override_usage = "copyza list [OPCIONES]")]
    List(ArgsListar),
    /// Copias terminadas (también las de la ventana) y sus informes
    #[command(
        help_template = PLANTILLA,
        override_usage = "copyza historial [OPCIONES] [TEXTO]...",
        after_help = "Ejemplos:\n  copyza historial fotos usb\n  copyza historial --resultado con-errores --desde 2026-12-01\n  copyza historial --exportar 3f2a ~/informes"
    )]
    Historial(historial::ArgsHistorial),
    /// Menús de los exploradores: «Copiar con Copyza…» y demás
    #[command(
        help_template = PLANTILLA,
        override_usage = "copyza integrar <instalar|quitar|estado> [OPCIONES]",
        subcommand_help_heading = "Acciones",
        subcommand_value_name = "ACCIÓN",
        long_about = "Pone (o quita) las acciones de Copyza en el menú contextual del \
                      explorador de ficheros: Nautilus, Dolphin, Thunar y Nemo en Linux \
                      (y el .desktop de la aplicación), Servicios de Finder en macOS y el \
                      menú del Explorador en Windows. Todo es del usuario, sin \
                      administrador; «quitar» deja lo demás como estaba.",
        after_help = "Ejemplos:\n  copyza integrar instalar\n  copyza integrar instalar --gestor dolphin --gestor thunar\n  copyza integrar instalar --sustituir-pegado   (Windows)\n  copyza integrar estado\n  copyza integrar quitar"
    )]
    Integrar(integrar::ArgsIntegrar),
    /// Agente para las copias entre equipos (lo lanza copyza por SSH)
    #[command(
        help_template = PLANTILLA,
        override_usage = "copyza agent --servir | --escuchar [PUERTO]",
        long_about = "El otro lado de una copia entre equipos. «copyza cp Fotos \
                      usuario@host:/ruta» lo lanza en el otro equipo con «ssh usuario@host \
                      copyza agent --servir» y le habla por la entrada y la salida estándar, \
                      como rsync. No hace falta lanzarlo a mano.\n\n«copyza agent --escuchar» \
                      atiende por QUIC a los equipos emparejados (copyza equipos), con \
                      cifrado y solo dentro de las carpetas compartidas: «copyza cp Fotos \
                      copyza://equipo/» desde el otro."
    )]
    Agent(remoto::ArgsAgente),
    // --- F8A: integridad avanzada (docs/diseno/fase8.md) ---
    /// Escribe el manifiesto de una carpeta (y, si se pide, su registro de recuperación)
    #[command(
        help_template = PLANTILLA,
        override_usage = "copyza manifiesto [OPCIONES] CARPETA -o FICHERO",
        long_about = "Escribe el manifiesto de hashes de CARPETA en el formato de b3sum o \
                      sha256sum (rutas relativas a CARPETA), que se comprueba con \
                      «copyza verificar --manifiesto FICHERO CARPETA» o con b3sum --check.\n\n\
                      Con --recuperacion PCT escribe también FICHERO.copyza-rec con un PCT % \
                      de paridad Reed-Solomon para reparar bloques dañados con «copyza reparar».",
        after_help = "Ejemplos:\n  copyza manifiesto Fotos -o fotos.blake3\n  copyza manifiesto --recuperacion 10 /media/usb/Fotos -o /media/usb/fotos.sha256"
    )]
    Manifiesto(integridad::ArgsManifiesto),
    /// Repara bloques dañados con el registro de recuperación de un manifiesto
    #[command(
        help_template = PLANTILLA,
        override_usage = "copyza reparar [OPCIONES] CARPETA --manifiesto FICHERO",
        long_about = "Comprueba CARPETA bloque a bloque contra el registro de recuperación \
                      (FICHERO.copyza-rec) y reconstruye lo dañado o lo que falta. Cada \
                      fichero se repara en un temporal y solo sustituye al dañado si su huella \
                      entera coincide: reparar nunca empeora un fichero.",
        after_help = "Ejemplos:\n  copyza reparar --comprobar Fotos --manifiesto fotos.blake3\n  copyza reparar Fotos --manifiesto fotos.blake3"
    )]
    Reparar(integridad::ArgsReparar),
    /// Deja DESTINO igual que ORIGEN, con vista previa obligatoria de los borrados
    #[command(
        help_template = PLANTILLA,
        override_usage = "copyza espejo [OPCIONES] ORIGEN DESTINO",
        long_about = "Calcula qué copiar, qué actualizar y qué borrar en DESTINO para que quede \
                      igual que ORIGEN. Sin --aplicar solo muestra el plan.\n\n\
                      Lo que se borra no se borra: se mueve a DESTINO/.copyza-cuarentena/<fecha>. \
                      Borrar exige --confirmar-borrados y, si es más del 50 % del destino, \
                      también --borrado-masivo. Con el origen vacío o inexistente (¿desmontado?) \
                      no se hace nada.",
        after_help = "Ejemplos:\n  copyza espejo Fotos /media/usb/Fotos\n  copyza espejo --aplicar --confirmar-borrados Fotos /media/usb/Fotos\n  copyza espejo --aplicar --sin-borrar Fotos /media/usb/Fotos"
    )]
    Espejo(integridad::ArgsEspejo),
    // --- fin F8A ---
    // --- F8B: copias programadas (docs/diseno/fase8.md §7) ---
    /// Copias y espejos programados con el programador del sistema
    #[command(
        help_template = PLANTILLA,
        override_usage = "copyza programar [lista|añadir|quitar|ejecutar] [OPCIONES]",
        subcommand_help_heading = "Acciones",
        subcommand_value_name = "ACCIÓN",
        long_about = "Guarda una copia (copyza cp) o un espejo (copyza espejo) con un horario y \
                      la registra en el programador del sistema del usuario: temporizadores de \
                      systemd (o cron) en Linux, launchd en macOS y el Programador de tareas en \
                      Windows, sin administrador. A su hora se ejecuta sin ventana, anota el \
                      resultado y lo notifica.\n\n\
                      Un espejo programado nunca borra si no se creó con --confirmar-borrados, y \
                      aun así no hace nada si el origen está vacío, si el destino no está montado \
                      o si se borraría más del 50 %.",
        after_help = "Ejemplos:\n  copyza programar añadir --hora 03:00 cp ~/Fotos /media/usb/\n  copyza programar añadir --hora 22:30 --dias lun,jue espejo ~/Trabajo /media/copia/Trabajo\n  copyza programar lista\n  copyza programar ejecutar 3f2a\n  copyza programar quitar 3f2a"
    )]
    Programar(programar::ArgsProgramar),
    // --- fin F8B ---
    /// Equipos emparejados para copiar sin SSH (copyza://equipo/ruta)
    #[command(
        help_template = PLANTILLA,
        override_usage = "copyza equipos [lista|emparejar|olvidar] [OPCIONES]",
        subcommand_help_heading = "Acciones",
        subcommand_value_name = "ACCIÓN",
        long_about = "Empareja este equipo con otro de la red de casa: uno espera \
                      («copyza equipos emparejar --esperar»), el otro lo inicia («copyza \
                      equipos emparejar») y los dos enseñan un código de 6 cifras que hay \
                      que comprobar que es el mismo. Desde entonces cada uno reconoce al \
                      otro por su clave y nadie más puede conectarse. En el que recibe, \
                      «copyza agent --escuchar» atiende las copias.",
        after_help = "Ejemplos:\n  copyza equipos\n  copyza equipos emparejar --esperar\n  copyza equipos emparejar\n  copyza equipos emparejar 192.168.1.20\n  copyza equipos olvidar portatil\n  copyza cp Fotos copyza://sobremesa/"
    )]
    Equipos(equipos::ArgsEquipos),
    // --- F7: beta pública y paquetes (docs/diseno/fase7.md) ---
    /// Prepara un informe de fallo con los datos del sistema
    #[command(
        help_template = PLANTILLA,
        override_usage = "copyza fallo [--tipo TIPO] [--abrir]",
        long_about = "Enseña los datos del sistema que ayudan a reproducir un fallo (versión \
                      de Copyza, sistema, arquitectura y cómo se instaló; nada personal) y la \
                      dirección del formulario de GitHub con ellos ya puestos. Con --abrir lo \
                      abre en el navegador. No se envía nada: el formulario lo revisas y lo \
                      mandas tú.",
        after_help = "Ejemplos:\n  copyza fallo\n  copyza fallo --tipo perdida-de-datos --abrir"
    )]
    Fallo(distribucion::ArgsFallo),
    /// Lo que necesitan los paquetes y la web (páginas man, Info.plist…)
    #[command(hide = true)]
    Distribucion(distribucion::ArgsDistribucion),
    // --- fin F7 ---
}

/// Qué hacer si el destino ya existe y es distinto.
#[derive(ValueEnum, Clone, Copy, Debug)]
enum SiExiste {
    /// No tocar el destino (por defecto)
    Saltar,
    /// Sustituir el destino
    Reemplazar,
    /// Sustituir solo si el origen es más reciente
    MasNuevo,
    /// Copiar con otro nombre: «foto (1).jpg»
    Ambos,
}

#[derive(ValueEnum, Clone, Copy, Debug)]
enum NivelVerificacion {
    /// No releer nada (permite la copia del sistema, más rápida)
    Ninguna,
    /// Releer sin caché lo copiado y compararlo con el hash del origen
    Normal,
    /// Como normal, y además releer los clonados
    Completa,
}

#[derive(ValueEnum, Clone, Copy, Debug)]
enum AlgoritmoCli {
    /// BLAKE3 (por defecto; manifiestos de b3sum)
    Blake3,
    /// SHA-256 (manifiestos de sha256sum)
    Sha256,
}

#[derive(ValueEnum, Clone, Copy, Debug)]
enum EstrategiaCli {
    /// Clonar si se puede; si no, copia del sistema o flujo propio (por defecto)
    Auto,
    /// Clonar siempre (CoW)
    Clonar,
    /// Copia del sistema (copy_file_range, fcopyfile, CopyFile2)
    Nucleo,
    /// Lectura única con hash propia: nunca clona
    Flujo,
}

impl From<EstrategiaCli> for EstrategiaPedida {
    fn from(e: EstrategiaCli) -> Self {
        match e {
            EstrategiaCli::Auto => EstrategiaPedida::Auto,
            EstrategiaCli::Clonar => EstrategiaPedida::Clonar,
            EstrategiaCli::Nucleo => EstrategiaPedida::EnNucleo,
            EstrategiaCli::Flujo => EstrategiaPedida::Flujo,
        }
    }
}

#[derive(ValueEnum, Clone, Copy, Debug)]
enum SincronizacionCli {
    /// Por grupos de ficheros
    Agrupada,
    /// Un fsync por fichero y por carpeta
    Fichero,
}

impl From<SincronizacionCli> for Sincronizacion {
    fn from(s: SincronizacionCli) -> Self {
        match s {
            SincronizacionCli::Agrupada => Sincronizacion::Agrupada,
            SincronizacionCli::Fichero => Sincronizacion::PorFichero,
        }
    }
}

#[derive(ValueEnum, Clone, Copy, Debug)]
enum OrdenFisicoCli {
    /// Solo si el origen es un disco duro giratorio (por defecto)
    Auto,
    /// Siempre
    Si,
    /// Nunca
    No,
}

impl From<OrdenFisicoCli> for OrdenFisico {
    fn from(o: OrdenFisicoCli) -> Self {
        match o {
            OrdenFisicoCli::Auto => OrdenFisico::Auto,
            OrdenFisicoCli::Si => OrdenFisico::Si,
            OrdenFisicoCli::No => OrdenFisico::No,
        }
    }
}

// --- R1: orden de la cola (rediseño §2.1) ---
#[derive(ValueEnum, Clone, Copy, Debug)]
enum OrdenColaCli {
    /// De mayor a menor tamaño (por defecto)
    Peso,
    /// En el orden en que se listan
    Origen,
}

impl From<OrdenColaCli> for copyza_core::OrdenCola {
    fn from(o: OrdenColaCli) -> Self {
        match o {
            OrdenColaCli::Peso => Self::Peso,
            OrdenColaCli::Origen => Self::Origen,
        }
    }
}
// --- fin R1 ---

impl From<AlgoritmoCli> for Algoritmo {
    fn from(a: AlgoritmoCli) -> Self {
        match a {
            AlgoritmoCli::Blake3 => Algoritmo::Blake3,
            AlgoritmoCli::Sha256 => Algoritmo::Sha256,
        }
    }
}

/// Opciones de salida comunes.
#[derive(Args, Debug)]
#[command(next_help_heading = "Salida")]
struct ArgsSalida {
    /// Emite los eventos del motor en stdout, uno por línea (JSON Lines)
    #[arg(long)]
    json: bool,
}

// --- R1: evento `cola` en --json ---
#[derive(Args, Debug)]
struct ArgsCola {
    /// Con --json, emite también el evento cola: lo que falta por copiar, en orden, y lo
    /// que se copia ahora con su progreso (cuando cambia, como mucho cada 250 ms)
    #[arg(long, requires = "json")]
    cola: bool,
}
// --- fin R1 ---

#[derive(Args, Debug)]
#[command(next_help_heading = "Opciones")]
struct ArgsCopia {
    /// Orígenes y, al final, el destino
    #[arg(
        value_name = "RUTA",
        required = true,
        num_args = 2..,
        help_heading = "Argumentos"
    )]
    rutas: Vec<PathBuf>,

    /// Si el destino existe y es distinto: saltar (por defecto), reemplazar, mas-nuevo
    /// (reemplazar solo si el origen es más reciente) o ambos (copiar como «foto (1).jpg»)
    #[arg(
        long,
        value_enum,
        value_name = "POLÍTICA",
        default_value = "saltar",
        hide_possible_values = true,
        hide_default_value = true
    )]
    si_existe: SiExiste,

    /// No saltar los ficheros idénticos (mismo tamaño y hash) sin más
    #[arg(long)]
    no_saltar_identicos: bool,

    /// Verificación: normal (por defecto; relee sin caché y compara con el hash del
    /// origen), completa (relee también los clonados) o ninguna (más rápida).
    /// Con valor, se escribe con signo igual: --verificar=normal. Sin valor
    /// (--verificar) equivale a --verificar=completa
    #[arg(
        long,
        value_enum,
        value_name = "NIVEL",
        num_args = 0..=1,
        require_equals = true,
        default_value = "normal",
        default_missing_value = "completa",
        hide_possible_values = true,
        hide_default_value = true
    )]
    verificar: NivelVerificacion,

    /// Hash de la verificación y del manifiesto: blake3 (por defecto) o sha256
    #[arg(
        long,
        value_enum,
        value_name = "ALGORITMO",
        default_value = "blake3",
        hide_possible_values = true,
        hide_default_value = true
    )]
    algoritmo: AlgoritmoCli,

    /// Hilos de copia (por defecto, automático)
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..=256))]
    hilos: Option<u32>,

    /// Velocidad máxima de copia, por segundo: 50M, 1,5G (o 1.5G), 800K o bytes sin
    /// sufijo. Unidades del SI, como el resto de la salida (1M = 1 000 000 bytes); con
    /// «i», binarias (1Mi = 1 048 576). Se puede añadir B y /s (50MB/s). Lo clonado y
    /// lo renombrado no mueven datos y no cuentan
    #[arg(long, value_name = "VELOCIDAD", value_parser = formato::velocidad_desde_texto)]
    limite: Option<u64>,

    /// Copiar lo que apuntan los enlaces simbólicos en lugar de los enlaces
    #[arg(long)]
    seguir_enlaces: bool,

    /// No copiar fechas, permisos, atributos extendidos ni ACL
    #[arg(long)]
    sin_metadatos: bool,

    /// No escribe nada: muestra lo que se haría (vista previa). También --dry-run
    #[arg(short = 'n', long, alias = "dry-run")]
    simular: bool,

    /// Con --simular, confirma los idénticos leyendo los dos lados (más lento)
    #[arg(long, requires = "simular")]
    comparar: bool,

    /// Escribe un manifiesto de hashes del destino (.blake3 o .sha256)
    #[arg(long, value_name = "FICHERO")]
    manifiesto: Option<PathBuf>,

    /// Carpeta de los diarios de reanudación
    #[arg(long, value_name = "CARPETA")]
    diarios: Option<PathBuf>,

    /// Muestra cada fichero, la estrategia y los reintentos (con --json, eventos por fichero)
    #[arg(long, short = 'v')]
    detalle: bool,

    #[command(flatten)]
    avanzadas: ArgsAvanzadas,

    #[command(flatten)]
    red: remoto::ArgsRed,

    #[command(flatten)]
    salida: ArgsSalida,

    // --- R1 ---
    #[command(flatten)]
    cola: ArgsCola,
    // --- fin R1 ---

    // --- F8A: modo disco dañado ---
    #[command(flatten)]
    rescate: integridad::ArgsRescate,
    // --- fin F8A ---

    // --- F8B: destinos en la nube ---
    #[command(flatten)]
    nube: nube::ArgsNube,
    // --- fin F8B ---
}

/// Opciones avanzadas de copia: sobre todo para medir y comparar. Sin ellas,
/// el motor elige solo.
#[derive(Args, Debug)]
#[command(next_help_heading = "Opciones avanzadas")]
struct ArgsAvanzadas {
    /// Cómo copiar los datos: auto (por defecto), clonar, nucleo (copia del sistema) o
    /// flujo (lectura única con hash propia, nunca clona). Si la pedida no es posible
    /// (clonar entre discos o en un sistema de ficheros sin clonado), se copia con flujo
    /// y se avisa. Mover en el mismo volumen siempre renombra
    #[arg(
        long,
        value_enum,
        value_name = "ESTRATEGIA",
        default_value = "auto",
        hide_possible_values = true,
        hide_default_value = true
    )]
    estrategia: EstrategiaCli,

    /// Cuándo hacer fsync: agrupada (por grupos de ficheros) o fichero (uno por fichero y
    /// carpeta). Por defecto, la del motor
    #[arg(long, value_enum, value_name = "MODO", hide_possible_values = true)]
    sincronizacion: Option<SincronizacionCli>,

    /// Leer el origen en el orden físico del disco: auto (por defecto, solo desde un disco
    /// duro giratorio), si o no
    #[arg(
        long,
        value_enum,
        value_name = "MODO",
        default_value = "auto",
        hide_possible_values = true,
        hide_default_value = true
    )]
    orden_fisico: OrdenFisicoCli,

    /// Prioridad baja de disco y CPU para no molestar a otros programas
    #[arg(long)]
    discreto: bool,

    // --- R1: cola viva (rediseño §2.1-§2.2) ---
    /// Orden de los ficheros grandes: peso (por defecto, de mayor a menor) u origen (en
    /// el orden en que se listan)
    #[arg(
        long,
        value_enum,
        value_name = "ORDEN",
        default_value = "peso",
        hide_possible_values = true,
        hide_default_value = true
    )]
    orden: OrdenColaCli,

    /// Tamaño por debajo del cual un fichero va al grupo de pequeños, que se copia por
    /// lotes en paralelo con los grandes: 1Mi (por defecto), 256K, 4M… (sufijos como en
    /// --limite)
    #[arg(long, value_name = "TAMAÑO", value_parser = formato::tamano_desde_texto)]
    umbral_pequeno: Option<u64>,
    // --- fin R1 ---
    // --- Fase 6: optimizador ---
    /// No ajustar hilos ni bloque midiendo: el perfil del disco toda la copia (para
    /// comparar)
    #[arg(long)]
    sin_optimizar: bool,

    /// Guarda en FICHERO (JSON) las decisiones del optimizador con su motivo
    #[arg(long, value_name = "FICHERO")]
    decisiones: Option<PathBuf>,
    // --- fin Fase 6 ---
}

#[derive(Args, Debug)]
#[command(next_help_heading = "Opciones")]
struct ArgsVerificar {
    /// ORIGEN y DESTINO, o solo la CARPETA con --manifiesto
    #[arg(
        value_name = "RUTA",
        required = true,
        num_args = 1..=2,
        help_heading = "Argumentos"
    )]
    rutas: Vec<PathBuf>,

    /// Verifica CARPETA contra este manifiesto (formato de b3sum o sha256sum)
    #[arg(long, value_name = "FICHERO")]
    manifiesto: Option<PathBuf>,

    /// Hash: blake3 o sha256 (con manifiesto, por defecto según la extensión: .sha256 o
    /// blake3)
    #[arg(
        long,
        value_enum,
        value_name = "ALGORITMO",
        hide_possible_values = true
    )]
    algoritmo: Option<AlgoritmoCli>,

    /// Hilos lectores (por defecto, automático)
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..=256))]
    hilos: Option<u32>,

    #[command(flatten)]
    salida: ArgsSalida,
}

#[derive(Args, Debug)]
#[command(next_help_heading = "Opciones")]
struct ArgsReanudar {
    /// Identificador de la tarea (o su principio) o ruta de su diario
    #[arg(value_name = "TAREA", help_heading = "Argumentos")]
    tarea: Option<OsString>,

    /// Carpeta de los diarios de reanudación
    #[arg(long, value_name = "CARPETA")]
    diarios: Option<PathBuf>,

    #[command(flatten)]
    salida: ArgsSalida,
}

#[derive(Args, Debug)]
#[command(next_help_heading = "Opciones")]
struct ArgsListar {
    /// Carpeta de los diarios de reanudación
    #[arg(long, value_name = "CARPETA")]
    diarios: Option<PathBuf>,

    /// Una tarea por línea en JSON (JSON Lines)
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    ExitCode::from(principal())
}

/// Ruta absoluta (sin resolver enlaces) para que las sugerencias y el diario
/// sirvan desde cualquier carpeta.
pub(crate) fn absoluta(p: Option<PathBuf>) -> Option<PathBuf> {
    p.map(|p| std::path::absolute(&p).unwrap_or(p))
}

/// La orden entera, como la ve el usuario (también para las páginas man y
/// la referencia de la web: `copyza distribucion`).
pub(crate) fn comando() -> clap::Command {
    let version = format!(
        "{} (eventos v{}, diario v{})",
        env!("CARGO_PKG_VERSION"),
        copyza_core::VERSION_EVENTOS,
        copyza_core::VERSION_DIARIO
    );
    Cli::command()
        // Sin la feature `string` de clap: se cede la cadena (una vez por
        // llamada; en un proceso normal, una vez).
        .version(&*version.leak())
        .help_template(PLANTILLA)
        .mut_subcommands(|s| s.disable_help_flag(true))
}

fn principal() -> u8 {
    let cli = match comando()
        .try_get_matches()
        .and_then(|m| Cli::from_arg_matches(&m))
    {
        Ok(c) => c,
        Err(e) => return error_de_uso(&e),
    };
    // El agente no: tiene su propio manejo (ver `remoto::agente`).
    if !matches!(cli.orden, OrdenCli::Agent(_)) {
        senal::instalar();
    }
    match cli.orden {
        OrdenCli::Cp(a) => copiar(a, Operacion::Copiar),
        OrdenCli::Mv(a) => copiar(a, Operacion::Mover),
        OrdenCli::Verify(a) => verificar(a),
        OrdenCli::Resume(a) => reanudar(a),
        OrdenCli::List(a) => listar(&a),
        OrdenCli::Historial(a) => historial::ejecutar(a),
        OrdenCli::Integrar(a) => integrar::ejecutar(a),
        OrdenCli::Agent(a) => remoto::agente(a),
        // --- F8A ---
        OrdenCli::Manifiesto(a) => integridad::manifiesto(a),
        OrdenCli::Reparar(a) => integridad::reparar(a),
        OrdenCli::Espejo(a) => integridad::espejo(a),
        // --- fin F8A ---
        // --- F8B ---
        OrdenCli::Programar(a) => programar::ejecutar(a),
        // --- fin F8B ---
        OrdenCli::Equipos(a) => equipos::ejecutar(a),
        // --- F7 ---
        OrdenCli::Fallo(a) => distribucion::fallo(&a),
        OrdenCli::Distribucion(a) => distribucion::distribucion(a),
        // --- fin F7 ---
    }
}

/// Errores de clap en español. La ayuda y la versión salen con 0.
fn error_de_uso(e: &clap::Error) -> u8 {
    match e.kind() {
        ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => {
            let _ = e.print();
            return codigos::EXITO;
        }
        ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand => {
            let _ = e.print();
            return codigos::USO;
        }
        _ => {}
    }
    let ctx = |k: ContextKind| match e.get(k) {
        Some(ContextValue::String(s)) => s.clone(),
        Some(ContextValue::Strings(v)) => v.join(", "),
        Some(otro) => otro.to_string(),
        None => String::new(),
    };
    let arg = ctx(ContextKind::InvalidArg);
    let valor = ctx(ContextKind::InvalidValue);
    let mensaje = match e.kind() {
        ErrorKind::InvalidSubcommand => {
            format!(
                "orden desconocida «{}»",
                ctx(ContextKind::InvalidSubcommand)
            )
        }
        ErrorKind::UnknownArgument => format!("opción desconocida «{arg}»"),
        ErrorKind::InvalidValue => {
            let validos = ctx(ContextKind::ValidValue);
            if validos.is_empty() {
                format!("valor no válido «{valor}» para {arg}")
            } else {
                format!("valor no válido «{valor}» para {arg} (válidos: {validos})")
            }
        }
        // Los analizadores propios explican qué esperan; los de clap, no (y
        // en inglés).
        ErrorKind::ValueValidation => match std::error::Error::source(&e)
            .and_then(|c| c.downcast_ref::<formato::ValorNoValido>())
        {
            Some(causa) => format!("valor no válido «{valor}» para {arg}: {causa}"),
            None => format!("valor no válido «{valor}» para {arg}"),
        },
        ErrorKind::MissingRequiredArgument => format!("faltan argumentos: {arg}"),
        ErrorKind::TooFewValues | ErrorKind::WrongNumberOfValues => {
            format!("faltan o sobran argumentos en {arg}")
        }
        ErrorKind::TooManyValues => format!("sobra el argumento «{valor}»"),
        ErrorKind::ArgumentConflict => {
            format!("{arg} no se puede usar con {}", ctx(ContextKind::PriorArg))
        }
        ErrorKind::MissingSubcommand => "falta la orden".to_owned(),
        ErrorKind::NoEquals => format!("{arg} necesita un valor con «=»"),
        ErrorKind::InvalidUtf8 => "argumento con caracteres no válidos".to_owned(),
        _ => e.kind().to_string(),
    };
    let mut err = anstream::stderr().lock();
    let _ = writeln!(
        err,
        "copyza: {mensaje}\n\nUso: {}\nPrueba «copyza --help» para más información.",
        uso_de(e)
    );
    codigos::USO
}

fn uso_de(e: &clap::Error) -> String {
    match e.get(ContextKind::Usage) {
        Some(ContextValue::StyledStr(s)) => {
            s.to_string().trim_start_matches("Usage:").trim().to_owned()
        }
        _ => "copyza <ORDEN> [OPCIONES]".to_owned(),
    }
}

pub(crate) fn error_uso(mensaje: &str) -> u8 {
    salida::error_general(mensaje);
    codigos::USO
}

/// `true` si la ruta acaba en un separador (`/`, y también `\` en Windows).
fn acaba_en_separador(p: &Path) -> bool {
    p.as_os_str()
        .to_string_lossy()
        .chars()
        .next_back()
        .is_some_and(std::path::is_separator)
}

fn copiar(mut a: ArgsCopia, operacion: Operacion) -> u8 {
    a.diarios = absoluta(a.diarios.take());
    // --- F8B: s3://cubo/prefijo ---
    if nube::es_nube(&a.rutas) {
        return nube::copiar(a, operacion == Operacion::Mover);
    }
    // --- fin F8B ---
    if remoto::hay_remoto(&a.rutas) {
        // --- F8A ---
        if a.rescate.rescate {
            return error_uso("--rescate solo vale entre carpetas locales");
        }
        // --- fin F8A ---
        return remoto::copiar(a, operacion == Operacion::Mover);
    }
    let mut rutas = a.rutas;
    let Some(destino) = rutas.pop() else {
        return error_uso("faltan el origen y el destino");
    };
    if rutas.is_empty() {
        return error_uso("falta el destino");
    }
    let destino = if rutas.len() > 1 || destino.is_dir() || acaba_en_separador(&destino) {
        Destino::Carpeta(destino)
    } else {
        Destino::Ruta(destino)
    };
    // --- F8A: modo disco dañado (no pasa por el motor) ---
    if a.rescate.rescate {
        if operacion == Operacion::Mover {
            return error_uso(
                "--rescate solo vale con «copyza cp»: nunca se borra un origen dañado",
            );
        }
        if a.simular || a.manifiesto.is_some() {
            return error_uso("--rescate no admite --simular ni --manifiesto");
        }
        let (d, carpeta) = match &destino {
            Destino::Carpeta(d) => (d, true),
            Destino::Ruta(d) => (d, false),
        };
        return integridad::rescatar(&a.rescate, &rutas, d, carpeta, a.salida.json);
    }
    // --- fin F8A ---

    let mut opciones = copyza_core::Opciones {
        verificacion: match a.verificar {
            NivelVerificacion::Ninguna => Verificacion::Ninguna,
            NivelVerificacion::Normal => Verificacion::Normal,
            NivelVerificacion::Completa => Verificacion::Completa,
        },
        algoritmo: a.algoritmo.into(),
        conflictos: PoliticaConflictos {
            saltar_identicos: !a.no_saltar_identicos,
            si_difieren: match a.si_existe {
                SiExiste::Saltar => Resolucion::Saltar,
                SiExiste::Reemplazar => Resolucion::Reemplazar,
                SiExiste::MasNuevo => Resolucion::ReemplazarSiMasNuevo,
                SiExiste::Ambos => Resolucion::ConservarAmbos,
            },
        },
        enlaces: if a.seguir_enlaces {
            Enlaces::Seguir
        } else {
            Enlaces::Copiar
        },
        hilos: a.hilos.unwrap_or(0),
        eventos_por_fichero: a.detalle || a.manifiesto.is_some(),
        // El manifiesto necesita la huella de todo lo que acaba en el destino
        // (también clonados y renombrados); la calcula el motor.
        calcular_huellas: a.manifiesto.is_some() && !a.simular,
        simular: a.simular,
        comparar_en_vista_previa: a.comparar,
        carpeta_diarios: a.diarios.clone(),
        estrategia: a.avanzadas.estrategia.into(),
        orden_fisico: a.avanzadas.orden_fisico.into(),
        discreto: a.avanzadas.discreto,
        limite_bytes_s: a.limite,
        // --- R1 ---
        orden_cola: a.avanzadas.orden.into(),
        umbral_pequeno: a
            .avanzadas
            .umbral_pequeno
            .unwrap_or(copyza_core::Opciones::default().umbral_pequeno),
        eventos_cola: a.cola.cola,
        // --- fin R1 ---
        optimizar: !a.avanzadas.sin_optimizar,
        ..copyza_core::Opciones::default()
    };
    if let Some(s) = a.avanzadas.sincronizacion {
        opciones.sincronizacion = s.into();
    }
    if a.sin_metadatos {
        opciones.metadatos = OpcionesMetadatos {
            fechas: false,
            permisos: false,
            propietario: false,
            xattrs: false,
            acl: false,
            flujos_alternativos: false,
        };
    }

    let manifiesto = match (&a.manifiesto, a.simular) {
        (Some(_), true) => {
            salida::error_general("con --simular no se escribe el manifiesto");
            None
        }
        (Some(m), false) => {
            let raiz = match &destino {
                Destino::Carpeta(d) => d.clone(),
                // Al copiar una carpeta como DESTINO, las rutas son relativas a
                // ella; al copiar un fichero, a la carpeta que lo contiene.
                Destino::Ruta(r) if rutas.first().is_some_and(|o| o.is_dir()) => r.clone(),
                Destino::Ruta(r) => r
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .map_or_else(|| PathBuf::from("."), Path::to_path_buf),
            };
            Some((Recolector::nuevo(opciones.algoritmo), raiz, m.clone()))
        }
        (None, _) => None,
    };

    let peticion = Peticion {
        operacion,
        origenes: rutas,
        destino,
        opciones,
    };
    let tarea = match Motor::nuevo().iniciar(peticion) {
        Ok(t) => t,
        Err(e) => {
            salida::error_general(&e.to_string());
            return codigos::FALLIDA;
        }
    };
    salida::ejecutar(
        tarea,
        Ejecucion {
            orden: if operacion == Operacion::Mover {
                Orden::Mover
            } else {
                Orden::Copiar
            },
            json: a.salida.json,
            detalle: a.detalle,
            simular: a.simular,
            diarios: a.diarios,
            manifiesto,
            decisiones: a.avanzadas.decisiones,
        },
    )
}

fn verificar(a: ArgsVerificar) -> u8 {
    let (referencia, objetivo, algoritmo) = match (&a.manifiesto, a.rutas.as_slice()) {
        (Some(m), [carpeta]) => (
            Referencia::Manifiesto(m.clone()),
            carpeta.clone(),
            a.algoritmo
                .map_or_else(|| manifiesto::algoritmo_por_nombre(m), Algoritmo::from),
        ),
        (Some(_), _) => {
            return error_uso("con --manifiesto se indica solo la CARPETA que se verifica");
        }
        (None, [origen, destino]) => (
            Referencia::Ruta(origen.clone()),
            destino.clone(),
            a.algoritmo.map_or(Algoritmo::Blake3, Algoritmo::from),
        ),
        (None, _) => {
            return error_uso("indica ORIGEN y DESTINO, o --manifiesto FICHERO y la CARPETA");
        }
    };
    if let Referencia::Ruta(origen) = &referencia {
        if !origen.exists() {
            salida::error_general(&format!("el origen no existe: «{}»", origen.display()));
            return codigos::FALLIDA;
        }
        if !objetivo.exists() {
            salida::error_general(&format!("el destino no existe: «{}»", objetivo.display()));
            return codigos::FALLIDA;
        }
    }
    // --- F8A: sobrantes ---
    let sobrantes = match &referencia {
        Referencia::Manifiesto(m) => Some((objetivo.clone(), m.clone())),
        Referencia::Ruta(_) => None,
    };
    // --- fin F8A ---
    let peticion = PeticionVerificacion {
        referencia,
        objetivo,
        algoritmo,
        hilos: a.hilos.unwrap_or(0),
    };
    let tarea = match Motor::nuevo().verificar(peticion) {
        Ok(t) => t,
        Err(e) => {
            salida::error_general(&e.to_string());
            return codigos::FALLIDA;
        }
    };
    let codigo = salida::ejecutar(
        tarea,
        Ejecucion {
            orden: Orden::Verificar,
            json: a.salida.json,
            detalle: false,
            simular: false,
            diarios: None,
            manifiesto: None,
            decisiones: None,
        },
    );
    // --- F8A ---
    match sobrantes {
        Some((carpeta, m))
            if matches!(
                codigo,
                codigos::EXITO | codigos::CON_ERRORES | codigos::CON_AVISOS
            ) =>
        {
            integridad::avisar_sobrantes(&carpeta, &m, algoritmo, a.salida.json, codigo)
        }
        _ => codigo,
    }
    // --- fin F8A ---
}

/// Busca el diario de una tarea: ruta de un fichero, identificador o principio
/// del identificador entre las pendientes, o la más reciente.
fn buscar_diario(tarea: Option<&OsString>, diarios: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(t) = tarea {
        let p = Path::new(t);
        if p.is_file() {
            return Ok(p.to_path_buf());
        }
    }
    let pendientes = copyza_core::pendientes(diarios).map_err(|e| e.to_string())?;
    match tarea {
        None => pendientes
            .into_iter()
            .next()
            .map(|r| r.ruta)
            .ok_or_else(|| "no hay tareas pendientes de reanudar".to_owned()),
        Some(t) => {
            let buscado = t.to_string_lossy().to_lowercase();
            let mut candidatas: Vec<ResumenDiario> = pendientes
                .into_iter()
                .filter(|r| r.id_tarea.to_string().starts_with(&buscado))
                .collect();
            match candidatas.len() {
                0 => Err(format!(
                    "no hay ninguna tarea pendiente «{buscado}» (mira «copyza list»)"
                )),
                1 => Ok(candidatas.remove(0).ruta),
                n => Err(format!(
                    "«{buscado}» coincide con {n} tareas: escribe más dígitos del identificador"
                )),
            }
        }
    }
}

fn reanudar(mut a: ArgsReanudar) -> u8 {
    a.diarios = absoluta(a.diarios.take());
    let diario = match buscar_diario(a.tarea.as_ref(), a.diarios.as_deref()) {
        Ok(d) => d,
        Err(m) => return error_uso(&m),
    };
    let tarea = match Motor::nuevo().reanudar(&diario) {
        Ok(t) => t,
        Err(e) => {
            salida::error_general(&e.to_string());
            return codigos::FALLIDA;
        }
    };
    salida::ejecutar(
        tarea,
        Ejecucion {
            orden: Orden::Reanudar,
            json: a.salida.json,
            detalle: false,
            simular: false,
            diarios: a.diarios,
            manifiesto: None,
            decisiones: None,
        },
    )
}

/// Una tarea pendiente en `copyza list --json`.
#[derive(Serialize)]
struct TareaJson<'a> {
    v: u32,
    id_tarea: String,
    estado: copyza_core::EstadoTarea,
    operacion: Operacion,
    origenes: Vec<RutaEvento>,
    destino: RutaEvento,
    ficheros_hechos: u64,
    bytes_hechos: u64,
    creado_ms: i64,
    actualizado_ms: i64,
    diario: &'a RutaEvento,
}

fn listar(a: &ArgsListar) -> u8 {
    let pendientes = match copyza_core::pendientes(a.diarios.as_deref()) {
        Ok(p) => p,
        Err(e) => {
            salida::error_general(&e.to_string());
            return codigos::FALLIDA;
        }
    };
    let mut out = std::io::stdout().lock();
    if a.json {
        for r in &pendientes {
            let diario = RutaEvento(r.ruta.clone());
            let t = TareaJson {
                v: copyza_core::VERSION_EVENTOS,
                id_tarea: r.id_tarea.to_string(),
                estado: r.estado,
                operacion: r.operacion,
                origenes: r.origenes.iter().cloned().map(RutaEvento).collect(),
                destino: RutaEvento(r.destino.clone()),
                ficheros_hechos: r.ficheros_hechos,
                bytes_hechos: r.bytes_hechos,
                creado_ms: r.creado_ms,
                actualizado_ms: r.actualizado_ms,
                diario: &diario,
            };
            if let Ok(l) = serde_json::to_string(&t) {
                let _ = writeln!(out, "{l}");
            }
        }
        return codigos::EXITO;
    }
    if pendientes.is_empty() {
        let _ = writeln!(out, "No hay tareas pendientes.");
        return codigos::EXITO;
    }
    let ahora = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
    let _ = writeln!(
        out,
        "{} {}:",
        pendientes.len(),
        formato::plural(
            pendientes.len() as u64,
            "tarea pendiente",
            "tareas pendientes"
        )
    );
    for r in &pendientes {
        let estado = serde_json::to_value(r.estado)
            .ok()
            .and_then(|v| v.as_str().map(|s| s.replace('_', " ")))
            .unwrap_or_default();
        let verbo = if r.operacion == Operacion::Mover {
            "mover"
        } else {
            "copiar"
        };
        let origen = match r.origenes.as_slice() {
            [uno] => uno.display().to_string(),
            v => format!("{} orígenes", v.len()),
        };
        let hace = u64::try_from(ahora.saturating_sub(r.actualizado_ms)).unwrap_or(0) / 1000;
        let _ = writeln!(
            out,
            "  {}  {estado:<10} {verbo} {origen} → {}\n                    {} {} hechos ({}), hace {}",
            r.id_tarea,
            r.destino.display(),
            formato::entero(r.ficheros_hechos),
            formato::plural(r.ficheros_hechos, "fichero", "ficheros"),
            formato::bytes(r.bytes_hechos),
            formato::duracion_s(hace),
        );
    }
    let _ = writeln!(out, "\nPara reanudar: copyza resume [ID]");
    codigos::EXITO
}
