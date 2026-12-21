// SPDX-License-Identifier: GPL-3.0-or-later

//! Vista del historial, sin Slint (fase3 §3.4 y §7.I): filas de la lista,
//! búsqueda, detalle de una entrada e informe en texto legible.
//!
//! La GUI carga el historial entero en el hilo de servicios
//! ([`VistaHistorial::cargar`]) y busca en memoria ([`VistaHistorial::filtrar`]),
//! que con 5 000 entradas tarda menos de un milisegundo en release. Las
//! fechas van en UTC (el motor no tiene zona horaria; mostrar la hora local es
//! trabajo pendiente) y lo dicen.

use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};

use copyza_core::historial::Exportado;
use copyza_core::{EnMemoria, EntradaHistorial, ErrorHistorial, Filtro, Historial, Resultado};

use crate::formato::{self, Idioma};
use crate::textos;

fn t(idioma: Idioma, es: &'static str, en: &'static str) -> &'static str {
    match idioma {
        Idioma::Es => es,
        Idioma::En => en,
    }
}

const MS_DIA: i64 = 86_400_000;

/// Fecha y hora en UTC: «21/12/2026 13:05» (es) o «2026-12-21 13:05» (en).
pub fn fecha_hora(ms: i64, idioma: Idioma) -> String {
    let (a, m, d) = civil(ms.div_euclid(MS_DIA));
    let s = ms.rem_euclid(MS_DIA) / 1000;
    let (h, min) = (s / 3600, (s / 60) % 60);
    match idioma {
        Idioma::Es => format!("{d:02}/{m:02}/{a:04} {h:02}:{min:02}"),
        Idioma::En => format!("{a:04}-{m:02}-{d:02} {h:02}:{min:02}"),
    }
}

/// Inicio del día `a-m-d` en ms desde 1970 (UTC), para los filtros de fecha.
pub fn dia_ms(a: i64, m: i64, d: i64) -> i64 {
    let a = if m <= 2 { a - 1 } else { a };
    let era = a.div_euclid(400);
    let ade = a - era * 400;
    let dda = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    let dde = ade * 365 + ade / 4 - ade / 100 + dda;
    (era * 146_097 + dde - 719_468) * MS_DIA
}

/// (año, mes, día) de unos días desde 1970 (algoritmo de Howard Hinnant).
fn civil(dias: i64) -> (i64, i64, i64) {
    let z = dias + 719_468;
    let era = z.div_euclid(146_097);
    let dde = z - era * 146_097;
    let ade = (dde - dde / 1460 + dde / 36_524 - dde / 146_096) / 365;
    let dda = dde - (365 * ade + ade / 4 - ade / 100);
    let mp = (5 * dda + 2) / 153;
    let d = dda - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (ade + era * 400 + i64::from(m <= 2), m, d)
}

/// Una fila de la lista del historial, ya con sus textos.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilaHistorial {
    /// Clave de la entrada (para pedir el detalle, exportar o borrar).
    pub clave: String,
    /// «Copiar Fotos → usb».
    pub titulo: String,
    /// «1 234 ficheros · 3,4 GB · 1 min 20 s».
    pub resumen: String,
    /// Fecha y hora de inicio (UTC).
    pub fecha: String,
    /// Resultado en palabras.
    pub resultado: String,
    /// Resultado (para el color o el icono).
    pub codigo: Resultado,
    /// Texto para el lector de pantalla: todo lo anterior en una frase.
    pub accesible: String,
}

/// Nombre corto de una ruta: su último componente, o la ruta entera.
fn nombre(r: &Path) -> String {
    r.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| r.to_string_lossy().into_owned())
}

/// La fila de una entrada.
pub fn fila(e: &EntradaHistorial, idioma: Idioma) -> FilaHistorial {
    let origen = match e.peticion.origenes.as_slice() {
        [uno] => nombre(&uno.0),
        v => match idioma {
            Idioma::Es => format!("{} orígenes", v.len()),
            Idioma::En => format!("{} sources", v.len()),
        },
    };
    let titulo = format!(
        "{} {origen} → {}",
        textos::operacion(e.peticion.operacion, idioma),
        nombre(&e.peticion.destino.0)
    );
    let i = &e.informe;
    let ficheros = match (idioma, i.ficheros) {
        (Idioma::Es, 1) => "1 fichero".to_owned(),
        (Idioma::Es, n) => format!("{} ficheros", formato::entero(n, idioma)),
        (Idioma::En, 1) => "1 file".to_owned(),
        (Idioma::En, n) => format!("{} files", formato::entero(n, idioma)),
    };
    let mut resumen = format!(
        "{ficheros} · {} · {}",
        formato::bytes(i.bytes, idioma),
        formato::duracion_ms(i.duracion_ms, idioma)
    );
    if e.errores_total > 0 {
        let n = formato::entero(e.errores_total, idioma);
        let _ = match (idioma, e.errores_total) {
            (Idioma::Es, 1) => write!(resumen, " · 1 error"),
            (Idioma::Es, _) => write!(resumen, " · {n} errores"),
            (Idioma::En, 1) => write!(resumen, " · 1 error"),
            (Idioma::En, _) => write!(resumen, " · {n} errors"),
        };
    }
    let fecha = fecha_hora(i.inicio_ms, idioma);
    let resultado = textos::resultado(i.resultado, idioma).to_owned();
    let accesible = format!("{titulo}. {resultado}. {fecha} UTC. {resumen}");
    FilaHistorial {
        clave: e.clave.clone(),
        titulo,
        resumen,
        fecha,
        resultado,
        codigo: i.resultado,
        accesible,
    }
}

/// Detalle de una entrada: pares etiqueta → valor y los errores en texto.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Detalle {
    /// Título (el de la fila).
    pub titulo: String,
    /// Datos, en orden.
    pub datos: Vec<(String, String)>,
    /// Un texto por error guardado (como mucho 1 000).
    pub errores: Vec<String>,
    /// Errores que hubo de verdad.
    pub errores_total: u64,
    /// `true` si la entrada tiene manifiesto.
    pub con_manifiesto: bool,
}

/// El detalle de una entrada.
pub fn detalle(e: &EntradaHistorial, idioma: Idioma) -> Detalle {
    let i = &e.informe;
    let p = &e.peticion;
    let mut datos: Vec<(String, String)> = Vec::new();
    let mut dato = |k: &str, v: String| datos.push((k.to_owned(), v));
    dato(
        t(idioma, "Resultado", "Result"),
        textos::resultado(i.resultado, idioma).to_owned(),
    );
    dato(
        t(idioma, "Inicio (UTC)", "Started (UTC)"),
        fecha_hora(i.inicio_ms, idioma),
    );
    dato(
        t(idioma, "Duración", "Duration"),
        formato::duracion_ms(i.duracion_ms, idioma),
    );
    let origenes: Vec<String> = p.origenes.iter().map(ToString::to_string).collect();
    dato(t(idioma, "Origen", "Source"), origenes.join("\n"));
    dato(t(idioma, "Destino", "Destination"), p.destino.to_string());
    dato(
        t(idioma, "Ficheros", "Files"),
        formato::entero(i.ficheros, idioma),
    );
    dato(t(idioma, "Tamaño", "Size"), formato::bytes(i.bytes, idioma));
    dato(
        t(idioma, "Verificado", "Verified"),
        formato::bytes(i.bytes_verificados, idioma),
    );
    dato(
        t(idioma, "Velocidad media", "Average speed"),
        formato::velocidad(i.velocidad_media, idioma),
    );
    let a = &i.acciones;
    let saltados = a.saltados_identicos + a.saltados_existentes + a.saltados_especiales;
    if saltados > 0 {
        dato(
            t(idioma, "Saltados", "Skipped"),
            formato::entero(saltados, idioma),
        );
    }
    if i.avisos > 0 {
        dato(
            t(idioma, "Avisos", "Warnings"),
            formato::entero(i.avisos, idioma),
        );
    }
    dato(
        t(idioma, "Errores", "Errors"),
        formato::entero(e.errores_total, idioma),
    );
    let discos = |d: &copyza_core::DiscosRuta| d.describir();
    if let Some(d) = &e.entorno.destino {
        dato(t(idioma, "Disco de destino", "Destination disk"), discos(d));
    }
    if !e.entorno.origenes.is_empty() {
        let v: Vec<String> = e.entorno.origenes.iter().map(discos).collect();
        dato(t(idioma, "Disco de origen", "Source disk"), v.join("\n"));
    }
    dato(
        t(idioma, "Versión de Copyza", "Copyza version"),
        e.version_copyza.clone(),
    );
    dato(t(idioma, "Tarea", "Task"), i.id_tarea.clone());
    let errores = i
        .errores
        .iter()
        .map(|er| {
            format!(
                "{}: {} {} ({}). {}",
                er.ruta,
                textos::tipo_error(er.tipo, idioma),
                textos::etapa(er.etapa, idioma),
                er.causa,
                textos::sugerencia(er.sugerencia.codigo, idioma)
            )
        })
        .collect();
    Detalle {
        titulo: fila(e, idioma).titulo,
        datos,
        errores,
        errores_total: e.errores_total,
        con_manifiesto: e.manifiesto.is_some(),
    }
}

/// Informe en texto legible, en el idioma de la interfaz.
pub fn informe_texto(e: &EntradaHistorial, idioma: Idioma) -> String {
    let d = detalle(e, idioma);
    let mut s = String::new();
    let _ = writeln!(s, "Copyza · {}", d.titulo);
    let _ = writeln!(s, "{}", "=".repeat(d.titulo.chars().count() + 9));
    let _ = writeln!(s);
    let ancho = d
        .datos
        .iter()
        .map(|(k, _)| k.chars().count())
        .max()
        .unwrap_or(0);
    for (k, v) in &d.datos {
        let relleno = " ".repeat(ancho - k.chars().count());
        let mut lineas = v.lines();
        let _ = writeln!(s, "{k}:{relleno} {}", lineas.next().unwrap_or_default());
        for l in lineas {
            let _ = writeln!(s, "{} {l}", " ".repeat(ancho + 1));
        }
    }
    if !d.errores.is_empty() {
        let _ = writeln!(s);
        let _ = writeln!(s, "{}:", t(idioma, "Errores", "Errors"));
        for er in &d.errores {
            let _ = writeln!(s, "- {er}");
        }
        let faltan = d.errores_total.saturating_sub(d.errores.len() as u64);
        if faltan > 0 {
            let _ = match idioma {
                Idioma::Es => writeln!(
                    s,
                    "(y {} más, que no se guardan en el historial)",
                    formato::entero(faltan, idioma)
                ),
                Idioma::En => writeln!(
                    s,
                    "(and {} more, not kept in the history)",
                    formato::entero(faltan, idioma)
                ),
            };
        }
    }
    s
}

/// Ficheros escritos al exportar desde la GUI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportadoVista {
    /// JSON.
    pub json: PathBuf,
    /// Texto legible.
    pub texto: PathBuf,
    /// Manifiesto, si lo había.
    pub manifiesto: Option<PathBuf>,
}

/// Exporta el informe de `e` a `carpeta`: el JSON y el manifiesto del motor
/// y, al lado, el texto legible (`.txt`) en `idioma`.
pub fn exportar(
    h: &Historial,
    e: &EntradaHistorial,
    carpeta: &Path,
    idioma: Idioma,
) -> Result<ExportadoVista, ErrorHistorial> {
    let Exportado { json, manifiesto } = h.exportar(e, carpeta)?;
    let texto = json.with_extension("txt");
    std::fs::write(&texto, informe_texto(e, idioma)).map_err(|fuente: io::Error| {
        ErrorHistorial::Io {
            ruta: texto.clone(),
            fuente,
        }
    })?;
    Ok(ExportadoVista {
        json,
        texto,
        manifiesto,
    })
}

/// Lo que enseña la vista: el historial en memoria, el filtro y las filas que
/// pasan.
#[derive(Debug, Clone, Default)]
pub struct VistaHistorial {
    todo: EnMemoria,
    filtro: Filtro,
    visibles: Vec<usize>,
}

impl VistaHistorial {
    /// Carga el historial (en el hilo de servicios: abre la base).
    pub fn cargar(h: &Historial) -> Result<Self, ErrorHistorial> {
        Ok(Self::con(h.cargar()?))
    }

    /// Desde un historial ya en memoria.
    pub fn con(todo: EnMemoria) -> Self {
        let visibles = (0..todo.len()).collect();
        Self {
            todo,
            filtro: Filtro::default(),
            visibles,
        }
    }

    /// Cambia el texto de búsqueda (y conserva el resto del filtro).
    pub fn buscar(&mut self, texto: &str) {
        self.filtro.texto = texto.to_owned();
        self.aplicar();
    }

    /// Cambia el filtro entero.
    pub fn filtrar(&mut self, filtro: Filtro) {
        self.filtro = filtro;
        self.aplicar();
    }

    fn aplicar(&mut self) {
        self.visibles = self.todo.buscar(&self.filtro);
    }

    /// Filtro actual.
    pub fn filtro(&self) -> &Filtro {
        &self.filtro
    }

    /// Total de entradas (sin filtrar).
    pub fn total(&self) -> usize {
        self.todo.len()
    }

    /// Entradas que pasan el filtro, de la más reciente a la más antigua.
    pub fn visibles(&self) -> impl ExactSizeIterator<Item = &EntradaHistorial> {
        self.visibles.iter().map(|i| &self.todo.entradas()[*i])
    }

    /// Las filas que pasan el filtro.
    pub fn filas(&self, idioma: Idioma) -> Vec<FilaHistorial> {
        self.visibles().map(|e| fila(e, idioma)).collect()
    }

    /// La entrada con esa clave.
    pub fn entrada(&self, clave: &str) -> Option<&EntradaHistorial> {
        self.todo.entrada(clave)
    }

    /// Quita una entrada ya borrada de la base.
    pub fn quitar(&mut self, clave: &str) {
        if self.todo.quitar(clave) {
            self.aplicar();
        }
    }

    /// «3 de 120 copias» o «120 copias».
    pub fn cuenta(&self, idioma: Idioma) -> String {
        let (v, n) = (self.visibles.len() as u64, self.total() as u64);
        let total = match (idioma, n) {
            (Idioma::Es, 1) => "1 copia".to_owned(),
            (Idioma::Es, n) => format!("{} copias", formato::entero(n, idioma)),
            (Idioma::En, 1) => "1 copy".to_owned(),
            (Idioma::En, n) => format!("{} copies", formato::entero(n, idioma)),
        };
        if v == n {
            total
        } else {
            match idioma {
                Idioma::Es => format!("{} de {total}", formato::entero(v, idioma)),
                Idioma::En => format!("{} of {total}", formato::entero(v, idioma)),
            }
        }
    }
}
