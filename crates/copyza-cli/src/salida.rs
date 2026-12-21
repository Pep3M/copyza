// SPDX-License-Identifier: GPL-3.0-or-later

//! Consumo de los eventos de una tarea: salida humana (stderr) o JSON Lines
//! (stdout), código de salida y manifiesto.

use std::collections::BTreeMap;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;

use anstyle::{AnsiColor, Style};
use copyza_core::{
    Accion, CuerpoEvento, ErrorCopia, EstadoTarea, Evento, Fase, Informe, MotivoEstrategia,
    Operacion, Progreso, Resultado, Tarea, TipoAviso,
};

use crate::codigos;
use crate::formato::{bytes, duracion_ms, duracion_s, entero, plural, recortar_inicio, velocidad};
use crate::manifiesto::Recolector;
use crate::senal;

/// Errores que se repiten en el informe final como mucho (los demás se
/// cuentan).
const MAX_ERRORES_INFORME: usize = 20;

/// Qué se está haciendo, para los textos.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Orden {
    Copiar,
    Mover,
    Verificar,
    Reanudar,
}

/// Opciones de salida de una ejecución.
pub struct Ejecucion {
    pub orden: Orden,
    pub json: bool,
    pub detalle: bool,
    pub simular: bool,
    /// `--diarios`, para la sugerencia de `copyza resume`.
    pub diarios: Option<PathBuf>,
    /// `--manifiesto`: recolector, carpeta raíz de las rutas y fichero de salida.
    pub manifiesto: Option<(Recolector, PathBuf, PathBuf)>,
}

/// Lee todos los eventos de la tarea, los muestra, espera el final y devuelve
/// el código de salida.
pub fn ejecutar(tarea: Tarea, mut e: Ejecucion) -> u8 {
    senal::vigilar(tarea.mando());
    let mut humano = (!e.json).then(|| Humano::nuevo(e.orden, e.detalle, e.simular));
    let mut stdout = std::io::stdout().lock();
    let mut avisos_relevantes = 0u64;

    for ev in tarea.eventos().iter() {
        if let CuerpoEvento::Aviso { aviso, .. } = &ev.cuerpo
            && aviso_relevante(*aviso)
        {
            avisos_relevantes += 1;
        }
        if let Some((r, _, _)) = &mut e.manifiesto {
            r.anotar(&ev.cuerpo);
        }
        match &mut humano {
            Some(h) => h.evento(&ev),
            None => {
                // Si stdout se cierra (`| head`), se sigue vaciando el canal
                // para que el motor termine bien.
                if let Ok(linea) = ev.a_json() {
                    let _ = writeln!(stdout, "{linea}");
                    let _ = stdout.flush();
                }
            }
        }
    }

    let informe = match tarea.esperar() {
        Ok(i) => i,
        Err(err) => {
            if let Some(h) = &mut humano {
                h.limpiar_linea();
            }
            error_general(&err.to_string());
            return codigos::FALLIDA;
        }
    };
    let mut codigo = codigo_de(&informe, avisos_relevantes);

    if let Some(h) = &mut humano
        && informe.resultado == Resultado::Cancelada
    {
        h.sugerir_reanudar(&informe.id_tarea, e.diarios.as_deref());
    }

    if let Some((r, raiz, salida)) = e.manifiesto.take()
        && !e.simular
        && matches!(
            informe.resultado,
            Resultado::Completada | Resultado::CompletadaConErrores
        )
    {
        match r.escribir(&raiz, &salida) {
            Ok(n) => {
                if let Some(h) = &mut humano {
                    h.linea(&format!(
                        "Manifiesto: {} ({} {})",
                        salida.display(),
                        entero(n as u64),
                        plural(n as u64, "fichero", "ficheros")
                    ));
                }
            }
            Err(m) => {
                error_general(&format!("no se pudo escribir el manifiesto: {m}"));
                if codigo == codigos::EXITO || codigo == codigos::CON_AVISOS {
                    codigo = codigos::CON_ERRORES;
                }
            }
        }
    }
    codigo
}

/// Avisos que cambian el código de salida a «completada con avisos». Los que
/// dependen solo del sistema de ficheros (`verificacion_con_cache` en tmpfs o
/// macOS) o son informativos (`espacio_justo`, `reanudacion_comparada`) no lo
/// cambian: saldrían en cada copia a esos destinos sin que haya nada que hacer.
fn aviso_relevante(aviso: TipoAviso) -> bool {
    matches!(
        aviso,
        TipoAviso::MetadatosParciales
            | TipoAviso::EntradaEspecialSaltada
            | TipoAviso::DestinoModificado
    )
}

/// Código de salida de un informe (ver `codigos`).
pub fn codigo_de(informe: &Informe, avisos_relevantes: u64) -> u8 {
    match informe.resultado {
        Resultado::Fallida => codigos::FALLIDA,
        Resultado::Cancelada => codigos::CANCELADA,
        _ if !informe.errores.is_empty() => codigos::CON_ERRORES,
        Resultado::CompletadaConErrores => codigos::CON_AVISOS,
        _ if avisos_relevantes > 0 || informe.acciones.saltados_existentes > 0 => {
            codigos::CON_AVISOS
        }
        _ => codigos::EXITO,
    }
}

/// Error de la tarea entera o de la CLI, en stderr.
pub fn error_general(mensaje: &str) {
    let rojo = Style::new().fg_color(Some(AnsiColor::Red.into())).bold();
    let mut err = anstream::stderr().lock();
    let _ = writeln!(err, "{rojo}copyza: error{rojo:#}: {mensaje}");
}

/// Salida para personas, en stderr.
struct Humano {
    orden: Orden,
    detalle: bool,
    simular: bool,
    err: anstream::AutoStream<std::io::Stderr>,
    /// Hay una línea de progreso dibujada (solo en una terminal).
    terminal: bool,
    ancho: usize,
    linea_activa: usize,
    operacion: Operacion,
    /// Simulación: ficheros y bytes por acción.
    plan: BTreeMap<Accion, (u64, u64)>,
    conflictos: u64,
    /// Esperando a que otra copia suelte el mismo disco (estado `en_cola`).
    en_cola: bool,
}

/// Lo que se muestra mientras la tarea espera su turno en el disco.
const TEXTO_EN_COLA: &str =
    "En cola: otra copia está usando el mismo disco; esta empieza en cuanto termine…";

fn estilo(c: AnsiColor) -> Style {
    Style::new().fg_color(Some(c.into()))
}

impl Humano {
    fn nuevo(orden: Orden, detalle: bool, simular: bool) -> Self {
        let terminal = std::io::stderr().is_terminal();
        let ancho = std::env::var("COLUMNS")
            .ok()
            .and_then(|c| c.trim().parse::<usize>().ok())
            .filter(|&c| c >= 20)
            .unwrap_or(80);
        Self {
            orden,
            detalle,
            simular,
            err: anstream::stderr(),
            terminal,
            ancho,
            linea_activa: 0,
            operacion: Operacion::Copiar,
            plan: BTreeMap::new(),
            conflictos: 0,
            en_cola: false,
        }
    }

    /// Borra la línea de progreso, si la hay, para escribir otra cosa.
    fn limpiar_linea(&mut self) {
        if self.linea_activa > 0 {
            // Sin secuencias ANSI de borrado: espacios y retorno de carro
            // funcionan igual en todas las consolas, también en Windows.
            let _ = write!(self.err, "\r{}\r", " ".repeat(self.linea_activa));
            self.linea_activa = 0;
        }
    }

    /// Escribe una línea completa (por encima de la de progreso).
    fn linea(&mut self, texto: &str) {
        self.limpiar_linea();
        let _ = writeln!(self.err, "{texto}");
    }

    /// Redibuja la línea de progreso (solo si stderr es una terminal).
    fn progreso_linea(&mut self, texto: &str) {
        if !self.terminal {
            return;
        }
        let max = self.ancho.saturating_sub(1);
        let texto = if texto.chars().count() > max {
            texto.chars().take(max).collect::<String>()
        } else {
            texto.to_owned()
        };
        let n = texto.chars().count();
        let relleno = self.linea_activa.saturating_sub(n);
        let _ = write!(self.err, "\r{texto}{}", " ".repeat(relleno));
        if relleno > 0 {
            let _ = write!(self.err, "\r{texto}");
        }
        let _ = self.err.flush();
        self.linea_activa = n.max(1);
    }

    fn evento(&mut self, ev: &Evento) {
        match &ev.cuerpo {
            CuerpoEvento::Inicio {
                id_tarea,
                operacion,
                origenes,
                destino,
                reanudada,
                discos_origenes,
                discos_destino,
                ..
            } => {
                self.operacion = *operacion;
                let negrita = Style::new().bold();
                let verbo = match (self.orden, operacion, reanudada) {
                    (_, Operacion::Verificar, _) => "Verificando",
                    (_, _, true) => "Reanudando",
                    _ if self.simular => "Simulando",
                    (_, Operacion::Mover, _) => "Moviendo",
                    _ => "Copiando",
                };
                let que = if origenes.len() == 1 {
                    format!("«{}»", origenes[0])
                } else {
                    format!("{} orígenes", origenes.len())
                };
                let prep = if *operacion == Operacion::Verificar {
                    "contra"
                } else {
                    "a"
                };
                let (que, destino) = if *operacion == Operacion::Verificar {
                    (format!("«{destino}»"), que)
                } else {
                    (que, format!("«{destino}»"))
                };
                self.linea(&format!(
                    "{negrita}{verbo}{negrita:#} {que} {prep} {destino} {gris}(tarea {id_tarea}){gris:#}",
                    gris = estilo(AnsiColor::BrightBlack)
                ));
                if self.detalle {
                    // Discos físicos (Fase 2): «origen: NVMe (LUKS, Btrfs)».
                    let gris = estilo(AnsiColor::BrightBlack);
                    let mut vistos: Vec<String> = Vec::new();
                    for d in discos_origenes {
                        let t = d.describir();
                        if !vistos.contains(&t) {
                            vistos.push(t);
                        }
                    }
                    if !vistos.is_empty() {
                        self.linea(&format!("{gris}origen:{gris:#} {}", vistos.join("; ")));
                    }
                    if let Some(d) = discos_destino {
                        self.linea(&format!("{gris}destino:{gris:#} {}", d.describir()));
                    }
                }
            }
            CuerpoEvento::Escaneo {
                ficheros,
                bytes: b,
                terminado,
                ..
            } => {
                if !terminado {
                    self.progreso_linea(&format!(
                        "Escaneando… {} {}, {}",
                        entero(*ficheros),
                        plural(*ficheros, "fichero", "ficheros"),
                        bytes(*b)
                    ));
                }
            }
            CuerpoEvento::Estrategia {
                texto,
                motivo,
                accion,
                ..
            } => {
                if *motivo == MotivoEstrategia::Forzada && self.detalle {
                    let gris = estilo(AnsiColor::BrightBlack);
                    let como = match accion {
                        Accion::Clonar => "clonado",
                        Accion::EnNucleo => "copia del sistema",
                        Accion::Flujo => "flujo propio con hash",
                        _ => "otra",
                    };
                    self.linea(&format!(
                        "{gris}estrategia:{gris:#} {como} (forzada con --estrategia)."
                    ));
                } else if *motivo == MotivoEstrategia::ForzadaNoPosible {
                    // Se pidió con --estrategia: se avisa aunque no haya --detalle.
                    let amarillo = estilo(AnsiColor::Yellow);
                    self.linea(&format!("{amarillo}aviso{amarillo:#} {texto}"));
                } else if self.detalle {
                    let gris = estilo(AnsiColor::BrightBlack);
                    self.linea(&format!("{gris}estrategia:{gris:#} {texto}"));
                }
            }
            CuerpoEvento::Plan {
                ruta,
                destino,
                accion,
                tamano,
            } => {
                let e = self.plan.entry(*accion).or_default();
                e.0 += 1;
                e.1 += tamano;
                if self.simular && self.detalle {
                    let tam = if *accion == Accion::CrearCarpeta {
                        String::new()
                    } else {
                        format!(" ({})", bytes(*tamano))
                    };
                    self.linea(&format!(
                        "  {:<17} {ruta} → {destino}{tam}",
                        nombre_accion(*accion)
                    ));
                }
            }
            CuerpoEvento::Progreso(p) => {
                // En cola no hay progreso que contar: se deja el aviso.
                let t = if self.en_cola {
                    TEXTO_EN_COLA.to_owned()
                } else {
                    self.texto_progreso(p)
                };
                self.progreso_linea(&t);
            }
            CuerpoEvento::FicheroTerminado {
                ruta,
                destino,
                accion,
                ..
            } => {
                if self.detalle {
                    let verde = estilo(AnsiColor::Green);
                    self.linea(&format!(
                        "{verde}{}{verde:#} {ruta} → {destino}",
                        nombre_accion(*accion)
                    ));
                }
            }
            CuerpoEvento::ConflictoResuelto {
                ruta,
                resolucion,
                identicos,
                ..
            } => {
                self.conflictos += 1;
                if self.detalle {
                    let amarillo = estilo(AnsiColor::Yellow);
                    let como = if *identicos {
                        "idéntico, saltado".to_owned()
                    } else {
                        serde_json::to_value(resolucion)
                            .ok()
                            .and_then(|v| v.as_str().map(str::to_owned))
                            .unwrap_or_default()
                            .replace('_', " ")
                    };
                    self.linea(&format!("{amarillo}conflicto{amarillo:#} {ruta}: {como}"));
                }
            }
            CuerpoEvento::ConflictoPendiente { ruta, .. } => {
                let amarillo = estilo(AnsiColor::Yellow);
                self.linea(&format!("{amarillo}conflicto pendiente{amarillo:#} {ruta}"));
            }
            CuerpoEvento::Reintento {
                intento,
                espera_ms,
                error,
            } => {
                if self.detalle {
                    let amarillo = estilo(AnsiColor::Yellow);
                    self.linea(&format!(
                        "{amarillo}reintento {intento}{amarillo:#} en {}: {}: {}",
                        duracion_ms(*espera_ms),
                        error.ruta,
                        error.causa
                    ));
                }
            }
            CuerpoEvento::Error { error } => {
                let rojo = estilo(AnsiColor::Red).bold();
                let ruta = self.ruta_error(error);
                self.linea(&format!("{rojo}error{rojo:#} {ruta}: {}", error.causa));
            }
            CuerpoEvento::Aviso { ruta, texto, .. } => {
                let amarillo = estilo(AnsiColor::Yellow);
                let donde = ruta.as_ref().map(|r| format!(" {r}:")).unwrap_or_default();
                self.linea(&format!("{amarillo}aviso{amarillo:#}{donde} {texto}"));
            }
            CuerpoEvento::Estado { estado, .. } => {
                if *estado == EstadoTarea::EnCola {
                    self.en_cola = true;
                    // En una terminal va en la línea de progreso y desaparece
                    // al empezar; si no, queda escrito.
                    if self.terminal {
                        self.progreso_linea(TEXTO_EN_COLA);
                    } else {
                        self.linea(TEXTO_EN_COLA);
                    }
                    return;
                }
                if std::mem::take(&mut self.en_cola) {
                    if self.terminal {
                        self.limpiar_linea();
                    } else if *estado == EstadoTarea::EnCurso {
                        self.linea("El disco ya está libre: empieza la copia.");
                    }
                }
                let texto = match estado {
                    EstadoTarea::Pausada => Some("En pausa."),
                    EstadoTarea::SinEspacio => Some(
                        "En pausa: no queda espacio en el destino. Libera espacio; la tarea \
                         se puede reanudar con «copyza resume».",
                    ),
                    EstadoTarea::EsperandoDecisiones => {
                        Some("Esperando decisiones sobre conflictos.")
                    }
                    _ => None,
                };
                if let Some(t) = texto {
                    let amarillo = estilo(AnsiColor::Yellow);
                    self.linea(&format!("{amarillo}{t}{amarillo:#}"));
                }
            }
            CuerpoEvento::EspacioInsuficiente {
                destino,
                necesario,
                libre,
            } => {
                let rojo = estilo(AnsiColor::Red).bold();
                self.linea(&format!(
                    "{rojo}sin espacio{rojo:#} en «{destino}»: faltan {} y quedan {} libres.",
                    bytes(*necesario),
                    bytes(*libre)
                ));
            }
            CuerpoEvento::Fin(informe) => self.informe(informe),
            // Tipos nuevos: la CLI los ignora (los muestra `--json`).
            _ => {}
        }
    }

    fn texto_progreso(&self, p: &Progreso) -> String {
        let fase = match p.fase {
            Fase::Preparando => return "Preparando…".to_owned(),
            Fase::Terminando => return "Terminando…".to_owned(),
            Fase::Verificando => "verificando ",
            Fase::Copiando => "",
        };
        let pct = p
            .bytes_hechos
            .saturating_mul(100)
            .checked_div(p.bytes_total)
            .or_else(|| {
                p.ficheros_hechos
                    .saturating_mul(100)
                    .checked_div(p.ficheros_total)
            })
            .unwrap_or(0)
            .min(100);
        let mas = if p.total_definitivo { "" } else { "+" };
        let restante = match p.restante_s {
            Some(s) if p.total_definitivo => format!("quedan {}", duracion_s(s)),
            _ => "calculando…".to_owned(),
        };
        let mut t = format!(
            "{fase}{pct:>3}%  {} de {}{mas} · {} · {restante} · {}/{}{mas} {}",
            bytes(p.bytes_hechos),
            bytes(p.bytes_total),
            velocidad(p.velocidad),
            entero(p.ficheros_hechos),
            entero(p.ficheros_total),
            plural(p.ficheros_total, "fichero", "ficheros"),
        );
        if p.errores > 0 {
            t.push_str(&format!(
                " · {} {}",
                entero(p.errores),
                plural(p.errores, "error", "errores")
            ));
        }
        if let Some(f) = &p.fichero_actual {
            let usado = t.chars().count() + 3;
            let libre = self.ancho.saturating_sub(1).saturating_sub(usado);
            if libre >= 12 {
                let nombre = f
                    .ruta()
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| f.to_string());
                t.push_str(" · ");
                t.push_str(&recortar_inicio(&nombre, libre));
            }
        }
        t
    }

    fn informe(&mut self, i: &Informe) {
        self.limpiar_linea();
        if self.simular {
            self.informe_simulacion(i);
            return;
        }
        let verificar = self.operacion == Operacion::Verificar;
        let (color, titulo) = match (i.resultado, verificar) {
            (Resultado::Completada, false) => (AnsiColor::Green, "Completada"),
            (Resultado::Completada, true) => (AnsiColor::Green, "Verificación correcta"),
            (Resultado::CompletadaConErrores, false) if i.errores.is_empty() => {
                (AnsiColor::Yellow, "Completada con avisos")
            }
            (Resultado::CompletadaConErrores, false) => {
                (AnsiColor::Yellow, "Completada con errores")
            }
            (Resultado::CompletadaConErrores, true) => {
                (AnsiColor::Red, "Verificación con diferencias")
            }
            (Resultado::Cancelada, _) => (AnsiColor::Yellow, "Cancelada"),
            (Resultado::Fallida, _) => (AnsiColor::Red, "Fallida"),
        };
        let c = estilo(color).bold();
        let mut out = String::new();
        let n_ficheros = i.ficheros;
        let accion = if verificar {
            plural(n_ficheros, "verificado", "verificados")
        } else if self.operacion == Operacion::Mover {
            plural(n_ficheros, "movido", "movidos")
        } else {
            plural(n_ficheros, "copiado", "copiados")
        };
        out.push_str(&format!(
            "{c}{titulo}{c:#} en {}: {} {} {accion}, {}",
            duracion_ms(i.duracion_ms),
            entero(n_ficheros),
            plural(n_ficheros, "fichero", "ficheros"),
            bytes(i.bytes),
        ));
        if i.velocidad_media > 0 && i.duracion_ms >= 1000 {
            out.push_str(&format!(" a {}", velocidad(i.velocidad_media)));
        }
        out.push('\n');
        let a = &i.acciones;
        let mut como = Vec::new();
        for (n, uno, varios) in [
            (a.flujo, "copiado", "copiados"),
            (a.clonados, "clonado", "clonados"),
            (a.renombrados, "renombrado", "renombrados"),
            (
                a.en_nucleo,
                "copiado por el sistema",
                "copiados por el sistema",
            ),
        ] {
            if n > 0 && !verificar {
                como.push(format!("{} {}", entero(n), plural(n, uno, varios)));
            }
        }
        // Solo si hubo algo más que el flujo propio (que ya dice «Verificados»).
        if como.len() > usize::from(a.flujo > 0) {
            out.push_str(&format!("  Cómo: {}\n", como.join(", ")));
        }
        if i.bytes_verificados > 0 && !verificar {
            out.push_str(&format!(
                "  Verificados: {} releídos del destino\n",
                bytes(i.bytes_verificados)
            ));
        }
        let mut saltados = Vec::new();
        if a.saltados_identicos > 0 {
            saltados.push(format!("{} idénticos", entero(a.saltados_identicos)));
        }
        if a.saltados_existentes > 0 {
            saltados.push(format!(
                "{} ya {} en el destino y {} (usa --si-existe para decidir)",
                entero(a.saltados_existentes),
                plural(a.saltados_existentes, "existía", "existían"),
                plural(a.saltados_existentes, "es distinto", "son distintos"),
            ));
        }
        if a.saltados_especiales > 0 {
            saltados.push(format!(
                "{} especiales (FIFO, socket, dispositivo)",
                entero(a.saltados_especiales)
            ));
        }
        if !saltados.is_empty() {
            out.push_str(&format!("  Saltados: {}\n", saltados.join(", ")));
        }
        if !verificar && (a.carpetas > 0 || a.enlaces > 0) {
            out.push_str(&format!(
                "  Carpetas: {} · Enlaces: {}\n",
                entero(a.carpetas),
                entero(a.enlaces)
            ));
        }
        if i.avisos > 0 {
            let am = estilo(AnsiColor::Yellow);
            out.push_str(&format!("  {am}Avisos:{am:#} {}\n", entero(i.avisos)));
        }
        if !i.errores.is_empty() {
            let rojo = estilo(AnsiColor::Red).bold();
            let n = i.errores.len() as u64;
            out.push_str(&format!(
                "  {rojo}{} {}:{rojo:#}\n",
                entero(n),
                plural(n, "error", "errores")
            ));
            for e in i.errores.iter().take(MAX_ERRORES_INFORME) {
                out.push_str(&texto_error(self.ruta_error(e), e));
            }
            if i.errores.len() > MAX_ERRORES_INFORME {
                out.push_str(&format!(
                    "    … y {} más (usa --json para verlos todos)\n",
                    entero((i.errores.len() - MAX_ERRORES_INFORME) as u64)
                ));
            }
        }
        let _ = write!(self.err, "{out}");
        let _ = self.err.flush();
    }

    fn informe_simulacion(&mut self, i: &Informe) {
        let mut out = String::new();
        let c = estilo(AnsiColor::Cyan).bold();
        out.push_str(&format!(
            "{c}Simulación{c:#} (no se ha escrito nada) en {}:\n",
            duracion_ms(i.duracion_ms)
        ));
        let verbo = if self.operacion == Operacion::Mover {
            "Se moverían"
        } else {
            "Se copiarían"
        };
        let mut copiar = (0u64, 0u64);
        for (acc, (n, b)) in &self.plan {
            if matches!(
                acc,
                Accion::Flujo | Accion::Clonar | Accion::EnNucleo | Accion::Renombrar
            ) {
                copiar.0 += n;
                copiar.1 += b;
            }
        }
        out.push_str(&format!(
            "  {verbo} {} {} ({})\n",
            entero(copiar.0),
            plural(copiar.0, "fichero", "ficheros"),
            bytes(copiar.1)
        ));
        for (acc, (n, b)) in &self.plan {
            let texto = match acc {
                Accion::CrearCarpeta => format!(
                    "{} {}",
                    entero(*n),
                    plural(*n, "carpeta nueva", "carpetas nuevas")
                ),
                Accion::CrearEnlace => {
                    format!("{} {}", entero(*n), plural(*n, "enlace", "enlaces"))
                }
                Accion::Comparar => format!(
                    "{} se compararían con lo que ya hay en el destino ({})",
                    entero(*n),
                    bytes(*b)
                ),
                Accion::SaltarIdentico => format!("{} idénticos se saltarían", entero(*n)),
                Accion::SaltarExistente => {
                    format!("{} existentes y distintos se saltarían", entero(*n))
                }
                Accion::SaltarEspecial => format!("{} especiales se saltarían", entero(*n)),
                _ => continue,
            };
            out.push_str(&format!("  {texto}\n"));
        }
        if !i.errores.is_empty() {
            let rojo = estilo(AnsiColor::Red).bold();
            let n = i.errores.len() as u64;
            out.push_str(&format!(
                "  {rojo}{} {} previsto(s):{rojo:#}\n",
                entero(n),
                plural(n, "error", "errores")
            ));
            for e in i.errores.iter().take(MAX_ERRORES_INFORME) {
                out.push_str(&texto_error(self.ruta_error(e), e));
            }
        }
        let _ = write!(self.err, "{out}");
        let _ = self.err.flush();
    }

    /// Ruta que se muestra de un error: la del origen, salvo al verificar,
    /// donde interesa el fichero verificado.
    fn ruta_error<'a>(&self, e: &'a ErrorCopia) -> &'a copyza_core::RutaEvento {
        match (&e.destino, self.operacion) {
            (Some(d), Operacion::Verificar) => d,
            _ => &e.ruta,
        }
    }

    fn sugerir_reanudar(&mut self, id: &str, diarios: Option<&std::path::Path>) {
        let extra = diarios
            .map(|d| format!(" --diarios \"{}\"", d.display()))
            .unwrap_or_default();
        let negrita = Style::new().bold();
        self.linea(&format!(
            "  Lo copiado se queda. Para terminar: {negrita}copyza resume {id}{extra}{negrita:#}"
        ));
    }
}

fn texto_error(ruta: &copyza_core::RutaEvento, e: &ErrorCopia) -> String {
    let gris = estilo(AnsiColor::BrightBlack);
    let mut s = format!("    {ruta}\n      {}\n", e.causa);
    if !e.sugerencia.texto.is_empty() {
        s.push_str(&format!("      {gris}→ {}{gris:#}\n", e.sugerencia.texto));
    }
    s
}

fn nombre_accion(a: Accion) -> &'static str {
    match a {
        Accion::Renombrar => "renombrar",
        Accion::Clonar => "clonar",
        Accion::EnNucleo => "copiar (sistema)",
        Accion::Flujo => "copiar",
        Accion::CrearCarpeta => "crear carpeta",
        Accion::CrearEnlace => "crear enlace",
        Accion::Comparar => "comparar",
        Accion::SaltarIdentico => "saltar (idéntico)",
        Accion::SaltarExistente => "saltar (existe)",
        Accion::SaltarEspecial => "saltar (especial)",
        _ => "otra",
    }
}
