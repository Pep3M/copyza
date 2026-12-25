// SPDX-License-Identifier: GPL-3.0-or-later

//! Vista del historial, sin Slint (fase3 §3.4 y §7.I): filas de la lista,
//! búsqueda, detalle de una entrada e informe en texto legible.
//!
//! La GUI carga el historial entero en el hilo de servicios
//! ([`VistaHistorial::cargar`]) y busca en memoria ([`VistaHistorial::filtrar`]),
//! que con 5 000 entradas tarda menos de un milisegundo en release. Las
//! fechas se escriben en la hora local de la [`Zona`] que se pasa.

use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};

use copyza_core::historial::Exportado;
use copyza_core::{EnMemoria, EntradaHistorial, ErrorHistorial, Filtro, Historial, Resultado};

use crate::fecha::{Zona, fecha_hora, fecha_hora_con_desfase, local};
use crate::formato::{self, Idioma};
use crate::textos;

fn t(idioma: Idioma, es: &'static str, en: &'static str) -> &'static str {
    match idioma {
        Idioma::Es => es,
        Idioma::En => en,
    }
}

const MS_DIA: i64 = 86_400_000;

/// Inicio del día `a-m-d` en ms desde 1970 (UTC), para los filtros de fecha.
pub fn dia_ms(a: i64, m: i64, d: i64) -> i64 {
    let a = if m <= 2 { a - 1 } else { a };
    let era = a.div_euclid(400);
    let ade = a - era * 400;
    let dda = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    let dde = ade * 365 + ade / 4 - ade / 100 + dda;
    (era * 146_097 + dde - 719_468) * MS_DIA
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
    /// Fecha y hora de inicio, en hora local.
    pub fecha: String,
    /// Resultado en palabras.
    pub resultado: String,
    /// Resultado (para el color o el icono).
    pub codigo: Resultado,
    /// Texto para el lector de pantalla: todo lo anterior en una frase.
    pub accesible: String,
    // --- R5: pestaña Registro ---
    /// De dónde a dónde: «~/Fotos → /media/USB» ([`textos::ruta_copia`]).
    pub ruta: String,
    /// Hora de inicio, en hora local: «11:42».
    pub hora: String,
    /// Inicio, ms desde 1970 (para agrupar por días con [`dia`]).
    pub inicio_ms: i64,
    // --- fin R5 ---
}

/// Nombre corto de una ruta: su último componente, o la ruta entera.
fn nombre(r: &Path) -> String {
    r.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| r.to_string_lossy().into_owned())
}

/// La fila de una entrada.
pub fn fila(e: &EntradaHistorial, idioma: Idioma, zona: Zona) -> FilaHistorial {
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
    let fecha = fecha_hora(i.inicio_ms, idioma, zona);
    let resultado = textos::resultado(i.resultado, idioma).to_owned();
    let accesible = format!("{titulo}. {resultado}. {fecha}. {resumen}");
    // --- R5 ---
    let origenes: Vec<String> = e
        .peticion
        .origenes
        .iter()
        .map(ToString::to_string)
        .collect();
    let ruta = textos::ruta_copia(&origenes, &e.peticion.destino.to_string(), idioma);
    let hora = textos::hora_minutos(local(i.inicio_ms, zona));
    // --- fin R5 ---
    FilaHistorial {
        clave: e.clave.clone(),
        titulo,
        resumen,
        fecha,
        resultado,
        codigo: i.resultado,
        accesible,
        ruta,
        hora,
        inicio_ms: i.inicio_ms,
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
pub fn detalle(e: &EntradaHistorial, idioma: Idioma, zona: Zona) -> Detalle {
    let i = &e.informe;
    let p = &e.peticion;
    let mut datos: Vec<(String, String)> = Vec::new();
    let mut dato = |k: &str, v: String| datos.push((k.to_owned(), v));
    dato(
        t(idioma, "Resultado", "Result"),
        textos::resultado(i.resultado, idioma).to_owned(),
    );
    dato(
        t(idioma, "Inicio", "Started"),
        fecha_hora_con_desfase(i.inicio_ms, idioma, zona),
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
        titulo: fila(e, idioma, zona).titulo,
        datos,
        errores,
        errores_total: e.errores_total,
        con_manifiesto: e.manifiesto.is_some(),
    }
}

/// Informe en texto legible, en el idioma de la interfaz.
pub fn informe_texto(e: &EntradaHistorial, idioma: Idioma, zona: Zona) -> String {
    let d = detalle(e, idioma, zona);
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
    zona: Zona,
) -> Result<ExportadoVista, ErrorHistorial> {
    let Exportado { json, manifiesto } = h.exportar(e, carpeta)?;
    let texto = json.with_extension("txt");
    std::fs::write(&texto, informe_texto(e, idioma, zona)).map_err(|fuente: io::Error| {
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
    // --- R5: filtros Todas / Con errores / Canceladas ---
    por_resultado: FiltroResultado,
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
            por_resultado: FiltroResultado::default(),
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
        // --- R5 ---
        if self.por_resultado != FiltroResultado::Todas {
            let todo = self.todo.entradas();
            let f = self.por_resultado;
            self.visibles
                .retain(|i| todo.get(*i).is_some_and(|e| f.admite(e)));
        }
    }

    // --- R5: filtros por resultado y acceso por índice ---
    /// Cambia el filtro por resultado (y conserva la búsqueda).
    pub fn filtrar_resultado(&mut self, f: FiltroResultado) {
        self.por_resultado = f;
        self.aplicar();
    }

    /// El filtro por resultado.
    pub fn por_resultado(&self) -> FiltroResultado {
        self.por_resultado
    }

    /// Todas las entradas, de la más reciente a la más antigua.
    pub fn todas(&self) -> &[EntradaHistorial] {
        self.todo.entradas()
    }

    /// Índices (en [`Self::todas`]) de las que pasan los filtros.
    pub fn indices(&self) -> &[usize] {
        &self.visibles
    }
    // --- fin R5 ---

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
    pub fn filas(&self, idioma: Idioma, zona: Zona) -> Vec<FilaHistorial> {
        self.visibles().map(|e| fila(e, idioma, zona)).collect()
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

// --- R5: pestaña Registro (fase3-rediseno §1) ---
//
// La lista agrupada por días, los filtros por resultado y el detalle de una
// copia con lo que guarda el registro completo (§2.6): las cinco cifras, la
// gráfica de toda la copia (con la media, las pausas, la cancelación y la
// franja de qué frenó), el reparto en %, los errores, las decisiones y la
// línea de tiempo. También las peticiones de «Repetir», «Reintentar» y el
// diario de «Seguir donde se quedó». Nada de esto toca el disco: el registro
// lo carga quien llama ([`Historial::registro`]) al elegir la entrada.

use copyza_core::registro::Suceso;
use copyza_core::{
    Destino, EstadoTarea, Limitante, Operacion, Peticion, RegistroCopia, ResumenDiario,
};

use crate::grafico::escala_ejes;

/// Qué copias enseña la lista según cómo acabaron.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FiltroResultado {
    /// Todas.
    #[default]
    Todas,
    /// Las que tuvieron algún error (o fallaron enteras).
    ConErrores,
    /// Las canceladas.
    Canceladas,
}

impl FiltroResultado {
    /// Desde el índice de la interfaz: 0 todas, 1 con errores, 2 canceladas.
    pub fn de_indice(i: i32) -> Self {
        match i {
            1 => Self::ConErrores,
            2 => Self::Canceladas,
            _ => Self::Todas,
        }
    }

    /// `true` si la entrada pasa el filtro.
    pub fn admite(self, e: &EntradaHistorial) -> bool {
        match self {
            Self::Todas => true,
            Self::ConErrores => e.errores_total > 0 || e.informe.resultado == Resultado::Fallida,
            Self::Canceladas => e.informe.resultado == Resultado::Cancelada,
        }
    }
}

/// El día de un instante para agrupar la lista: «Hoy», «Ayer», «20 dic».
pub fn dia(ms: i64, ahora_ms: i64, idioma: Idioma, zona: Zona) -> String {
    textos::dia_registro(local(ms, zona), local(ahora_ms, zona), idioma)
}

/// Caja en la que se dibuja la gráfica de toda la copia (la misma que la de
/// los últimos 60 s).
pub const ANCHO_GRAFICA: f32 = 600.0;
/// Ver [`ANCHO_GRAFICA`].
pub const ALTO_GRAFICA: f32 = 160.0;

/// Como mucho tantas marcas de pausa en la gráfica.
const MAX_MARCAS: usize = 12;

/// Una de las cinco cifras.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CifraRegistro {
    /// «Velocidad media».
    pub nombre: String,
    /// «172 MB/s».
    pub valor: String,
    /// Lo de debajo: «en 9 min 12 s».
    pub sub: String,
}

/// Un trozo de algo a lo largo del tiempo: de `desde` a `hasta`, fracciones
/// del ancho (0 al empezar la copia, 1 al acabar).
#[derive(Debug, Clone, PartialEq)]
pub struct TramoRegistro {
    /// Principio.
    pub desde: f32,
    /// Fin.
    pub hasta: f32,
    /// «Destino».
    pub nombre: String,
    /// 0 otro, 1 el origen, 2 el destino, 3 los ficheros pequeños (como la
    /// franja de la gráfica de los últimos 60 s).
    pub tipo: i32,
}

/// Una marca vertical en la gráfica (una pausa, la cancelación).
#[derive(Debug, Clone, PartialEq)]
pub struct MarcaRegistro {
    /// Dónde, fracción del ancho.
    pub fraccion: f32,
    /// «En pausa 1 min 4 s».
    pub texto: String,
}

/// La gráfica de toda la copia, en una caja de [`ANCHO_GRAFICA`] ×
/// [`ALTO_GRAFICA`].
#[derive(Debug, Clone, PartialEq)]
pub struct GraficaRegistro {
    /// Línea de la velocidad.
    pub linea: String,
    /// La misma, cerrada por abajo.
    pub area: String,
    /// La media, en discontinua.
    pub media: String,
    /// Altura de la media (fracción desde arriba).
    pub media_fraccion: f32,
    /// «media 172 MB/s».
    pub media_texto: String,
    /// Unidad del eje vertical.
    pub unidad: String,
    /// Valores del eje vertical, de arriba abajo, con su altura.
    pub eje: Vec<(String, f32)>,
    /// Valores del eje del tiempo, de izquierda a derecha, con su posición.
    pub tiempo: Vec<(String, f32)>,
    /// La franja de qué frenaba.
    pub tramos: Vec<TramoRegistro>,
    /// Pausas y cancelación.
    pub marcas: Vec<MarcaRegistro>,
    /// Para el lector de pantalla.
    pub descripcion: String,
}

/// Un error de la pestaña Errores.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorRegistro {
    /// Nombre del fichero.
    pub fichero: String,
    /// Carpeta en la que está.
    pub carpeta: String,
    /// Ruta entera del origen.
    pub ruta: String,
    /// «Sin permiso al copiar».
    pub motivo: String,
    /// Se puede reintentar este fichero solo.
    pub reintentable: bool,
}

/// Una fila de la pestaña Decisiones.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecisionRegistro {
    /// «214 ficheros ya estaban y eran idénticos».
    pub que: String,
    /// «Saltados».
    pub decision: String,
    /// «Automático», «Tú, a las 11:43».
    pub quien: String,
}

/// Una fila de la pestaña Eventos.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventoRegistro {
    /// «11:42:03».
    pub hora: String,
    /// La frase.
    pub texto: String,
    /// Color: ver [`textos::TipoSuceso`].
    pub tipo: i32,
}

/// El detalle de una copia en la pestaña Registro.
#[derive(Debug, Clone, PartialEq)]
pub struct DetalleRegistro {
    /// Título (el de la fila).
    pub titulo: String,
    /// De dónde a dónde.
    pub ruta: String,
    /// «Hoy, de 11:42 a 11:51 · 9 min 12 s».
    pub cuando: String,
    /// La insignia: «Terminada con 3 errores».
    pub resultado: String,
    /// Resultado (para el color).
    pub codigo: Resultado,
    /// Lo copiado, los ficheros, la media, el pico y la verificación.
    pub cifras: Vec<CifraRegistro>,
    /// `true` si la entrada trae registro completo (las antiguas no).
    pub con_registro: bool,
    /// La gráfica, si hay muestras de velocidad.
    pub grafica: Option<GraficaRegistro>,
    /// Qué frenó y cuánto, de más a menos.
    pub reparto: Vec<TramoRegistro>,
    /// Los errores guardados.
    pub errores: Vec<ErrorRegistro>,
    /// Los que hubo de verdad.
    pub errores_total: u64,
    /// «Se guardan los 1 000 primeros…», o vacío.
    pub errores_nota: String,
    /// Las decisiones de conflictos.
    pub decisiones: Vec<DecisionRegistro>,
    /// La línea de tiempo.
    pub eventos: Vec<EventoRegistro>,
    /// «12 sucesos más no cupieron…», o vacío.
    pub eventos_nota: String,
    /// Se puede repetir (no es una verificación).
    pub puede_repetir: bool,
    /// Texto del botón de reintentar; vacío si no hay nada que reintentar.
    pub reintentar: String,
    /// La copia se canceló (se podría seguir donde se quedó).
    pub cancelada: bool,
    /// Tiene manifiesto (se exporta con el informe).
    pub con_manifiesto: bool,
}

/// «m:ss» o «h:mm:ss»; por debajo de un minuto de copia, «13 s».
fn reloj(ms: u64, total_ms: u64, idioma: Idioma) -> String {
    if total_ms < 60_000 {
        return formato::duracion_s((ms + 500) / 1000, idioma);
    }
    let s = (ms + 500) / 1000;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// 1 el origen, 2 el destino, 3 los pequeños, 0 lo demás.
fn tipo_limitante(l: Limitante) -> i32 {
    match l {
        Limitante::DiscoOrigen => 1,
        Limitante::DiscoDestino => 2,
        Limitante::PorFichero => 3,
        _ => 0,
    }
}

fn polilinea_registro(puntos: &[(f32, f32)]) -> String {
    let mut s = String::with_capacity(puntos.len() * 16);
    for (i, (x, y)) in puntos.iter().enumerate() {
        let orden = if i == 0 { 'M' } else { 'L' };
        let _ = write!(s, "{orden}{x:.1} {y:.1} ");
    }
    s.trim_end().to_owned()
}

/// Una raya horizontal discontinua a la altura `y` de la caja.
fn raya_discontinua(y: f32) -> String {
    let mut s = String::new();
    let mut x = 0.0f32;
    while x < ANCHO_GRAFICA {
        let fin = (x + 6.0).min(ANCHO_GRAFICA);
        let _ = write!(s, "M{x:.1} {y:.1} L{fin:.1} {y:.1} ");
        x += 10.0;
    }
    s.trim_end().to_owned()
}

/// Pausas (con lo que duraron) y cancelación, de la línea de tiempo.
fn marcas(r: &RegistroCopia, total: u64, idioma: Idioma) -> Vec<MarcaRegistro> {
    #[allow(clippy::cast_precision_loss)]
    let x = |ms: u64| (ms as f32 / total as f32).clamp(0.0, 1.0);
    let mut v = Vec::new();
    let mut pausa: Option<u64> = None;
    let cerrar = |pausa: &mut Option<u64>, hasta: u64, v: &mut Vec<MarcaRegistro>| {
        if let Some(desde) = pausa.take() {
            v.push(MarcaRegistro {
                fraccion: x(desde),
                texto: textos::marca_pausa(hasta.saturating_sub(desde), idioma),
            });
        }
    };
    for p in &r.linea {
        match p.suceso {
            // R6: ceder el turno por prioridad también es una pausa.
            Suceso::Estado {
                estado: EstadoTarea::Pausada,
            }
            | Suceso::CambioPrioridad => {
                if pausa.is_none() {
                    pausa = Some(p.t_ms);
                }
            }
            Suceso::Estado { .. } | Suceso::Inicio { .. } => cerrar(&mut pausa, p.t_ms, &mut v),
            Suceso::Fin { resultado } => {
                cerrar(&mut pausa, p.t_ms, &mut v);
                if resultado == Resultado::Cancelada {
                    v.push(MarcaRegistro {
                        fraccion: x(p.t_ms),
                        texto: textos::marca_cancelada(idioma).to_owned(),
                    });
                }
            }
            _ => {}
        }
    }
    cerrar(&mut pausa, total, &mut v);
    if v.len() > MAX_MARCAS {
        // La cancelación (la última) siempre se ve.
        let ultima = v.pop();
        v.truncate(MAX_MARCAS - 1);
        v.extend(ultima);
    }
    v
}

/// La gráfica de toda la copia, si el registro tiene muestras.
fn grafica(e: &EntradaHistorial, r: &RegistroCopia, idioma: Idioma) -> Option<GraficaRegistro> {
    if r.velocidad.is_empty() {
        return None;
    }
    let i = &e.informe;
    let paso = r.paso_ms.max(1);
    let ultima = r.velocidad.last().map_or(0, |m| m.t_ms + paso);
    let total = i.duracion_ms.max(ultima).max(1);
    let maximo = r
        .velocidad
        .iter()
        .map(|m| m.bytes_s)
        .max()
        .unwrap_or(0)
        .max(i.velocidad_media);
    let escala = escala_ejes(maximo);
    let tope = escala.tope.max(1);
    #[allow(clippy::cast_precision_loss)]
    let y = |v: u64| ALTO_GRAFICA * (1.0 - (v as f32 / tope as f32).min(1.0));
    #[allow(clippy::cast_precision_loss)]
    let x = |ms: u64| (ANCHO_GRAFICA * ms as f32 / total as f32).clamp(0.0, ANCHO_GRAFICA);
    let mut puntos: Vec<(f32, f32)> = r
        .velocidad
        .iter()
        .map(|m| (x(m.t_ms + paso / 2), y(m.bytes_s)))
        .collect();
    if let [solo] = puntos.as_slice() {
        // Una sola muestra: una raya a lo ancho de su paso.
        let (px, py) = *solo;
        puntos = vec![(x(0), py), (px.max(x(paso)), py)];
    }
    let linea = polilinea_registro(&puntos);
    let primera = puntos.first().map_or(0.0, |p| p.0);
    let ultima_x = puntos.last().map_or(ANCHO_GRAFICA, |p| p.0);
    let area =
        format!("{linea} L{ultima_x:.1} {ALTO_GRAFICA:.1} L{primera:.1} {ALTO_GRAFICA:.1} Z");
    let media_y = y(i.velocidad_media);
    let (unidad, valores) = textos::eje_velocidad(&escala, idioma);
    #[allow(clippy::cast_precision_loss)]
    let n = valores.len().saturating_sub(1).max(1) as f32;
    #[allow(clippy::cast_precision_loss)]
    let eje = valores
        .into_iter()
        .enumerate()
        .map(|(k, v)| (v, k as f32 / n))
        .collect();
    let tiempo = [0.0f32, 0.25, 0.5, 0.75, 1.0]
        .into_iter()
        .map(|f| {
            #[allow(
                clippy::cast_precision_loss,
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss
            )]
            let ms = (total as f64 * f64::from(f)) as u64;
            (reloj(ms, total, idioma), f)
        })
        .collect();
    #[allow(clippy::cast_precision_loss)]
    let fx = |ms: u64| (ms as f32 / total as f32).clamp(0.0, 1.0);
    let tramos = r
        .tramos
        .iter()
        .filter_map(|t| {
            let l = t.limita?;
            let (desde, hasta) = (fx(t.desde_ms), fx(t.hasta_ms));
            (hasta > desde).then(|| TramoRegistro {
                desde,
                hasta,
                nombre: textos::tramo(l, idioma).to_owned(),
                tipo: tipo_limitante(l),
            })
        })
        .collect();
    let pico = r.pico.map_or(0, |p| p.bytes_s).max(i.velocidad_media);
    let descripcion = textos::descripcion_registro(
        i.velocidad_media,
        pico,
        r.limitante_principal().map(|p| (p.limita, p.porcentaje)),
        idioma,
    );
    Some(GraficaRegistro {
        linea,
        area,
        media: if i.velocidad_media > 0 {
            raya_discontinua(media_y)
        } else {
            String::new()
        },
        media_fraccion: media_y / ALTO_GRAFICA,
        media_texto: textos::media_grafica(i.velocidad_media, idioma),
        unidad,
        eje,
        tiempo,
        tramos,
        marcas: marcas(r, total, idioma),
        descripcion,
    })
}

/// Las cinco cifras.
fn cifras(e: &EntradaHistorial, r: Option<&RegistroCopia>, idioma: Idioma) -> Vec<CifraRegistro> {
    let i = &e.informe;
    let a = &i.acciones;
    let cifra = |nombre: &str, valor: String, sub: String| CifraRegistro {
        nombre: nombre.to_owned(),
        valor,
        sub,
    };
    let duracion = formato::duracion_ms(i.duracion_ms, idioma);
    let (pico, pico_sub) = match r.and_then(|r| r.pico) {
        // El pico es de la velocidad suavizada: en una copia corta sale por
        // debajo de la media. Se enseña el mayor de los dos.
        Some(p) if p.bytes_s >= i.velocidad_media => (
            formato::velocidad(p.bytes_s, idioma),
            textos::a_los(&reloj(p.t_ms, i.duracion_ms, idioma), idioma),
        ),
        _ if r.is_some_and(|r| !r.vacio()) || i.velocidad_media > 0 => {
            (formato::velocidad(i.velocidad_media, idioma), String::new())
        }
        _ => ("—".to_owned(), String::new()),
    };
    let (verif, verif_sub) = textos::verificacion_registro(
        e.peticion.opciones.verificacion,
        i.bytes_verificados,
        idioma,
    );
    vec![
        cifra(
            textos::cifra_llevado(e.peticion.operacion, idioma),
            formato::bytes(i.bytes, idioma),
            textos::saltados(
                a.saltados_identicos + a.saltados_existentes + a.saltados_especiales,
                a.saltados_por_usuario,
                idioma,
            ),
        ),
        cifra(
            textos::cifra_ficheros(idioma),
            formato::entero(i.ficheros, idioma),
            textos::fallaron(e.errores_total, idioma),
        ),
        cifra(
            textos::cifra_media(idioma),
            formato::velocidad(i.velocidad_media, idioma),
            textos::en_tiempo(&duracion, idioma),
        ),
        cifra(textos::cifra_pico(idioma), pico, pico_sub),
        cifra(textos::cifra_verificacion(idioma), verif, verif_sub),
    ]
}

/// Destino de `origen` en la copia de `e`, calculado con sus orígenes y su
/// destino (para los errores que no traen el suyo).
fn destino_calculado(e: &EntradaHistorial, origen: &Path) -> Option<PathBuf> {
    let p = &e.peticion;
    let destino = p.destino.ruta();
    p.origenes.iter().find_map(|o| {
        let o = o.ruta();
        if !origen.starts_with(o) {
            return None;
        }
        if p.dentro_de_destino {
            let base = o.parent().unwrap_or(Path::new(""));
            origen.strip_prefix(base).ok().map(|rel| destino.join(rel))
        } else {
            origen.strip_prefix(o).ok().map(|rel| {
                if rel.as_os_str().is_empty() {
                    destino.to_path_buf()
                } else {
                    destino.join(rel)
                }
            })
        }
    })
}

/// Las peticiones que reintentan los errores guardados de `e` (o solo el de
/// `solo`, la ruta de su origen): una por carpeta de destino, con la misma
/// operación y las mismas opciones. Las verificaciones no se reintentan así.
/// `carpeta_diarios` es la de la aplicación (no se guarda en el historial).
pub fn reintentos(
    e: &EntradaHistorial,
    solo: Option<&Path>,
    carpeta_diarios: Option<PathBuf>,
) -> Vec<Peticion> {
    use std::collections::{BTreeMap, HashSet};
    let operacion = e.peticion.operacion;
    if operacion == Operacion::Verificar {
        return Vec::new();
    }
    let mut por_carpeta: BTreeMap<PathBuf, Vec<PathBuf>> = BTreeMap::new();
    let mut sueltos: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut vistos: HashSet<&Path> = HashSet::new();
    for er in &e.informe.errores {
        let origen = er.ruta.ruta();
        if solo.is_some_and(|s| s != origen) || !vistos.insert(origen) {
            continue;
        }
        let destino = match &er.destino {
            Some(d) => Some(d.ruta().to_path_buf()),
            None => destino_calculado(e, origen),
        };
        let Some(destino) = destino else { continue };
        match destino.parent().filter(|p| !p.as_os_str().is_empty()) {
            Some(c) if destino.file_name() == origen.file_name() => {
                por_carpeta
                    .entry(c.to_path_buf())
                    .or_default()
                    .push(origen.to_path_buf());
            }
            _ => sueltos.push((origen.to_path_buf(), destino)),
        }
    }
    let mut opciones = e.peticion.opciones.clone();
    opciones.carpeta_diarios = carpeta_diarios;
    opciones.simular = false;
    let mut v: Vec<Peticion> = por_carpeta
        .into_iter()
        .map(|(carpeta, origenes)| Peticion {
            operacion,
            origenes,
            destino: Destino::Carpeta(carpeta),
            opciones: opciones.clone(),
        })
        .collect();
    v.extend(sueltos.into_iter().map(|(origen, destino)| Peticion {
        operacion,
        origenes: vec![origen],
        destino: Destino::Ruta(destino),
        opciones: opciones.clone(),
    }));
    v
}

/// Ficheros que reintentan unas peticiones.
pub fn ficheros_de(v: &[Peticion]) -> usize {
    v.iter().map(|p| p.origenes.len()).sum()
}

/// La misma copia otra vez: los mismos orígenes, el mismo destino y las
/// mismas opciones. `None` en una verificación (no se lanza con una
/// [`Peticion`]).
pub fn repetir(e: &EntradaHistorial, carpeta_diarios: Option<PathBuf>) -> Option<Peticion> {
    let p = &e.peticion;
    if p.operacion == Operacion::Verificar {
        return None;
    }
    let destino = p.destino.ruta().to_path_buf();
    let mut opciones = p.opciones.clone();
    opciones.carpeta_diarios = carpeta_diarios;
    opciones.simular = false;
    Some(Peticion {
        operacion: p.operacion,
        origenes: p.origenes.iter().map(|o| o.ruta().to_path_buf()).collect(),
        destino: if p.dentro_de_destino {
            Destino::Carpeta(destino)
        } else {
            Destino::Ruta(destino)
        },
        opciones,
    })
}

/// El diario con el que seguir una copia cancelada, si sigue en
/// `pendientes` (los de [`copyza_core::pendientes`]).
pub fn diario_de<'a>(e: &EntradaHistorial, pendientes: &'a [ResumenDiario]) -> Option<&'a Path> {
    if e.informe.resultado != Resultado::Cancelada {
        return None;
    }
    pendientes
        .iter()
        .find(|r| r.id_tarea.to_string() == e.informe.id_tarea)
        .map(|r| r.ruta.as_path())
}

/// El detalle de `e` en la pestaña Registro. `registro` es el de
/// [`Historial::registro`] (`None` en las entradas antiguas o mientras se
/// carga); `ahora_ms`, para escribir «Hoy» o «Ayer».
pub fn detalle_registro(
    e: &EntradaHistorial,
    registro: Option<&RegistroCopia>,
    idioma: Idioma,
    zona: Zona,
    ahora_ms: i64,
) -> DetalleRegistro {
    let i = &e.informe;
    let f = fila(e, idioma, zona);
    let inicio = local(i.inicio_ms, zona);
    let fin_ms = i
        .inicio_ms
        .saturating_add(i64::try_from(i.duracion_ms).unwrap_or(i64::MAX));
    let cuando = textos::cuando_registro(
        &textos::dia_registro(inicio, local(ahora_ms, zona), idioma),
        &textos::hora_minutos(inicio),
        &textos::hora_minutos(local(fin_ms, zona)),
        &formato::duracion_ms(i.duracion_ms, idioma),
        idioma,
    );
    let registro = registro.filter(|r| !r.vacio());
    let a_hora = |ms: u64, segundos: bool| {
        let l = local(
            i.inicio_ms
                .saturating_add(i64::try_from(ms).unwrap_or(i64::MAX)),
            zona,
        );
        if segundos {
            textos::hora_segundos(l)
        } else {
            textos::hora_minutos(l)
        }
    };
    let errores: Vec<ErrorRegistro> = i
        .errores
        .iter()
        .map(|er| {
            let r = er.ruta.ruta();
            let reintentable = e.peticion.operacion != Operacion::Verificar
                && (er.destino.is_some() || destino_calculado(e, r).is_some());
            ErrorRegistro {
                fichero: nombre(r),
                carpeta: r
                    .parent()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default(),
                ruta: r.display().to_string(),
                motivo: textos::error_motivo(er.tipo, er.etapa, idioma),
                reintentable,
            }
        })
        .collect();
    let guardados = errores.len() as u64;
    let errores_nota = if e.errores_total > guardados {
        textos::errores_guardados(guardados, e.errores_total, idioma)
    } else {
        String::new()
    };
    let n_reintentar = ficheros_de(&reintentos(e, None, None));
    let decisiones = registro.map_or_else(Vec::new, |r| {
        r.decisiones
            .iter()
            .map(|d| DecisionRegistro {
                que: textos::decision_que(d.tipo, d.cuantos, idioma),
                decision: textos::decision_hecha(d.tipo, idioma).to_owned(),
                quien: textos::decision_quien(d.quien, &a_hora(d.primera_ms, false), idioma),
            })
            .collect()
    });
    let eventos = registro.map_or_else(Vec::new, |r| {
        r.linea
            .iter()
            .map(|p| {
                let (texto, tipo) = textos::suceso(p, e.peticion.operacion, idioma);
                EventoRegistro {
                    hora: a_hora(p.t_ms, true),
                    texto,
                    tipo,
                }
            })
            .collect()
    });
    let reparto = registro.map_or_else(Vec::new, |r| {
        r.reparto
            .iter()
            .filter(|x| x.porcentaje >= 0.5)
            .take(5)
            .map(|x| TramoRegistro {
                desde: 0.0,
                hasta: x.porcentaje / 100.0,
                nombre: textos::tramo(x.limita, idioma).to_owned(),
                tipo: tipo_limitante(x.limita),
            })
            .collect()
    });
    DetalleRegistro {
        titulo: f.titulo,
        ruta: f.ruta,
        cuando,
        resultado: textos::resultado_registro(i.resultado, e.errores_total, idioma),
        codigo: i.resultado,
        cifras: cifras(e, registro, idioma),
        con_registro: registro.is_some(),
        grafica: registro.and_then(|r| grafica(e, r, idioma)),
        reparto,
        errores,
        errores_total: e.errores_total,
        errores_nota,
        decisiones,
        eventos,
        eventos_nota: registro.map_or_else(String::new, |r| {
            textos::sucesos_omitidos(r.linea_omitidos, idioma)
        }),
        puede_repetir: e.peticion.operacion != Operacion::Verificar,
        reintentar: if n_reintentar > 0 {
            textos::reintentar_errores(n_reintentar, idioma)
        } else {
            String::new()
        },
        cancelada: i.resultado == Resultado::Cancelada,
        con_manifiesto: e.manifiesto.is_some(),
    }
}

/// El porcentaje de un tramo del reparto (`hasta` × 100), en texto.
pub fn porcentaje_reparto(t: &TramoRegistro, idioma: Idioma) -> String {
    textos::porcentaje_reparto(t.hasta * 100.0, idioma)
}

#[cfg(test)]
mod tests_r5 {
    use std::path::PathBuf;

    use copyza_core::registro::{
        DecisionesConflicto, MuestraVelocidad, PicoVelocidad, PuntoLinea, QuienDecide,
        RepartoLimitante, Suceso, TipoDecision, TramoLimitante,
    };
    use copyza_core::{
        Entorno, ErrorCopia, Etapa, Informe, Opciones, Peticion, ResumenAcciones, TipoError,
    };

    use super::*;

    const ZONA: Zona = Zona::UTC;
    /// 21/12/2026 14:03 UTC.
    const INICIO: i64 = 1_797_861_780_000;

    fn entrada(resultado: Resultado, errores: Vec<ErrorCopia>) -> EntradaHistorial {
        let p = Peticion {
            operacion: Operacion::Copiar,
            origenes: vec![PathBuf::from("/home/ana/Fotos")],
            destino: Destino::Carpeta(PathBuf::from("/media/usb")),
            opciones: Opciones {
                carpeta_diarios: Some(PathBuf::from("/no/se/guarda")),
                ..Opciones::default()
            },
        };
        let i = Informe {
            id_tarea: "00000000000000ab".to_owned(),
            resultado,
            estado: EstadoTarea::Terminada,
            inicio_ms: INICIO,
            duracion_ms: 100_000,
            ficheros: 1_281,
            bytes: 6_800_000_000,
            bytes_verificados: 6_800_000_000,
            velocidad_media: 68_000_000,
            acciones: ResumenAcciones {
                saltados_identicos: 214,
                saltados_por_usuario: 3,
                ..ResumenAcciones::default()
            },
            avisos: 0,
            errores,
        };
        EntradaHistorial::nueva(&p, &i, Entorno::default())
    }

    fn error(ruta: &str) -> ErrorCopia {
        ErrorCopia::nuevo(
            Etapa::Copia,
            TipoError::SinPermiso,
            PathBuf::from(ruta),
            None,
            "EACCES",
            1,
        )
    }

    fn punto(t_ms: u64, suceso: Suceso) -> PuntoLinea {
        PuntoLinea {
            t_ms,
            hasta_ms: None,
            veces: 1,
            ruta: None,
            suceso,
        }
    }

    fn registro() -> RegistroCopia {
        RegistroCopia {
            decisiones: vec![
                DecisionesConflicto {
                    tipo: TipoDecision::SaltarIdenticos,
                    quien: QuienDecide::Automatico,
                    cuantos: 214,
                    primera_ms: 1_000,
                    ultima_ms: 2_000,
                },
                DecisionesConflicto {
                    tipo: TipoDecision::Reemplazar,
                    quien: QuienDecide::Usuario,
                    cuantos: 12,
                    primera_ms: 60_000,
                    ultima_ms: 61_000,
                },
            ],
            linea: vec![
                punto(0, Suceso::Inicio { reanudada: false }),
                punto(
                    20_000,
                    Suceso::Estado {
                        estado: EstadoTarea::Pausada,
                    },
                ),
                punto(
                    30_000,
                    Suceso::Estado {
                        estado: EstadoTarea::EnCurso,
                    },
                ),
                PuntoLinea {
                    veces: 3,
                    ruta: Some(copyza_core::RutaEvento(PathBuf::from(
                        "/home/ana/Fotos/a.png",
                    ))),
                    ..punto(
                        40_000,
                        Suceso::Error {
                            error: TipoError::SinPermiso,
                        },
                    )
                },
                punto(
                    100_000,
                    Suceso::Fin {
                        resultado: Resultado::Cancelada,
                    },
                ),
            ],
            linea_omitidos: 2,
            velocidad: (0..100u64)
                .map(|k| MuestraVelocidad {
                    t_ms: k * 1000,
                    bytes_s: if (20..30).contains(&k) { 0 } else { 80_000_000 },
                })
                .collect(),
            paso_ms: 1000,
            tramos: vec![
                TramoLimitante {
                    limita: Some(Limitante::DiscoDestino),
                    desde_ms: 0,
                    hasta_ms: 20_000,
                },
                TramoLimitante {
                    limita: None,
                    desde_ms: 20_000,
                    hasta_ms: 30_000,
                },
                TramoLimitante {
                    limita: Some(Limitante::PorFichero),
                    desde_ms: 30_000,
                    hasta_ms: 100_000,
                },
            ],
            tramos_recortados: false,
            reparto: vec![
                RepartoLimitante {
                    limita: Limitante::PorFichero,
                    ms: 70_000,
                    porcentaje: 77.8,
                },
                RepartoLimitante {
                    limita: Limitante::DiscoDestino,
                    ms: 20_000,
                    porcentaje: 22.2,
                },
            ],
            // Suavizado: por debajo de la media de la copia.
            pico: Some(PicoVelocidad {
                bytes_s: 50_000_000,
                t_ms: 5_000,
            }),
            ajustes: Default::default(),
        }
    }

    #[test]
    fn filtros_por_resultado() {
        let mut con = entrada(Resultado::CompletadaConErrores, vec![error("/x")]);
        con.clave = "2".to_owned();
        let mut cancelada = entrada(Resultado::Cancelada, Vec::new());
        cancelada.clave = "1".to_owned();
        let mut bien = entrada(Resultado::Completada, Vec::new());
        bien.clave = "0".to_owned();
        let mut v = VistaHistorial::con(EnMemoria::nueva(vec![con, cancelada, bien]));
        assert_eq!(v.indices().len(), 3);
        v.filtrar_resultado(FiltroResultado::ConErrores);
        assert_eq!(v.indices(), [0]);
        v.filtrar_resultado(FiltroResultado::de_indice(2));
        assert_eq!(v.indices(), [1]);
        assert_eq!(v.cuenta(Idioma::Es), "1 de 3 copias");
        // La búsqueda y el filtro se suman.
        v.buscar("nada");
        assert!(v.indices().is_empty());
        v.buscar("");
        v.filtrar_resultado(FiltroResultado::Todas);
        assert_eq!(v.indices().len(), 3);
    }

    #[test]
    fn dias_de_la_lista() {
        let hoy = INICIO;
        assert_eq!(dia(hoy, hoy, Idioma::Es, ZONA), "Hoy");
        assert_eq!(dia(hoy - 86_400_000, hoy, Idioma::En, ZONA), "Yesterday");
        assert_eq!(dia(hoy - 86_400_000, hoy, Idioma::Es, ZONA), "Ayer");
        assert_eq!(dia(hoy - 2 * 86_400_000, hoy, Idioma::Es, ZONA), "19 dic");
        assert_eq!(dia(hoy - 2 * 86_400_000, hoy, Idioma::En, ZONA), "Dec 19");
        assert_eq!(
            dia(hoy - 365 * 86_400_000, hoy, Idioma::Es, ZONA),
            "21 dic 2025"
        );
        let f = fila(
            &entrada(Resultado::Completada, Vec::new()),
            Idioma::Es,
            ZONA,
        );
        assert_eq!(f.hora, "14:03");
        assert_eq!(f.ruta, "/home/ana/Fotos → /media/usb");
    }

    #[test]
    fn detalle_con_registro_completo() {
        let e = entrada(
            Resultado::Cancelada,
            vec![error("/home/ana/Fotos/a.png"), error("/otra/b.png")],
        );
        let r = registro();
        let d = detalle_registro(&e, Some(&r), Idioma::Es, ZONA, INICIO);
        assert_eq!(d.resultado, "Cancelada");
        assert!(d.cancelada && d.con_registro && d.puede_repetir);
        assert_eq!(d.cuando, "Hoy, de 14:03 a 14:04 · 1\u{a0}min 40\u{a0}s");
        let cifras: Vec<(&str, &str, &str)> = d
            .cifras
            .iter()
            .map(|c| (c.nombre.as_str(), c.valor.as_str(), c.sub.as_str()))
            .collect();
        assert_eq!(
            cifras[0],
            ("Copiado", "6,8\u{a0}GB", "214 saltados · 3 saltados por ti")
        );
        assert_eq!(cifras[1], ("Ficheros", "1\u{a0}281", "2 fallaron"));
        // El pico suavizado (50 MB/s) queda por debajo de la media: se ve
        // la media.
        assert_eq!(cifras[3], ("Pico", "68,0\u{a0}MB/s", ""));
        let g = d.grafica.as_ref().expect("gráfica");
        assert!(g.linea.starts_with('M') && g.area.ends_with('Z'));
        assert!(!g.media.is_empty());
        assert_eq!(g.media_texto, "media 68,0\u{a0}MB/s");
        assert_eq!(g.tiempo.first().map(|t| t.0.as_str()), Some("0:00"));
        assert_eq!(g.tiempo.last().map(|t| t.0.as_str()), Some("1:40"));
        // La pausa (10 s) y la cancelación.
        let marcas: Vec<(f32, &str)> = g
            .marcas
            .iter()
            .map(|m| (m.fraccion, m.texto.as_str()))
            .collect();
        assert_eq!(marcas, [(0.2, "En pausa 10\u{a0}s"), (1.0, "Cancelada")]);
        // La franja sin el hueco de la pausa.
        let tramos: Vec<(f32, f32, i32)> = g
            .tramos
            .iter()
            .map(|t| (t.desde, t.hasta, t.tipo))
            .collect();
        assert_eq!(tramos, [(0.0, 0.2, 2), (0.3, 1.0, 3)]);
        assert_eq!(d.reparto.len(), 2);
        assert_eq!(porcentaje_reparto(&d.reparto[0], Idioma::Es), "78\u{a0}%");
        assert_eq!(d.reparto[0].nombre, "Muchos pequeños");
        assert!(
            g.descripcion.contains("Muchos pequeños"),
            "{}",
            g.descripcion
        );
        // Decisiones.
        assert_eq!(
            d.decisiones[0].que,
            "214 ficheros ya estaban y eran idénticos"
        );
        assert_eq!(d.decisiones[0].quien, "Automático");
        assert_eq!(d.decisiones[1].decision, "Reemplazados");
        assert_eq!(d.decisiones[1].quien, "Tú, a las 14:04");
        // Eventos.
        let ev: Vec<(&str, &str, i32)> = d
            .eventos
            .iter()
            .map(|x| (x.hora.as_str(), x.texto.as_str(), x.tipo))
            .collect();
        assert_eq!(ev[0], ("14:03:00", "Empieza la copia.", 1));
        assert_eq!(ev[1].1, "En pausa.");
        assert_eq!(ev[3].1, "3 errores; el primero, «a.png»: sin permiso.");
        assert_eq!(ev[4].1, "Cancelada.");
        assert_eq!(d.eventos_nota, "2 sucesos más no cupieron en el registro.");
        // Errores: el segundo no cuelga del origen y no tiene destino.
        assert_eq!(d.errores[0].fichero, "a.png");
        assert_eq!(d.errores[0].carpeta, "/home/ana/Fotos");
        assert_eq!(d.errores[0].motivo, "Sin permiso al copiar");
        assert!(d.errores[0].reintentable && !d.errores[1].reintentable);
        assert_eq!(d.reintentar, "Reintentar el error");
    }

    #[test]
    fn sin_registro_no_inventa_nada() {
        let e = entrada(Resultado::Completada, Vec::new());
        let d = detalle_registro(&e, None, Idioma::Es, ZONA, INICIO + 3 * 86_400_000);
        assert!(!d.con_registro && d.grafica.is_none());
        assert!(d.eventos.is_empty() && d.decisiones.is_empty() && d.reparto.is_empty());
        assert!(d.reintentar.is_empty());
        assert_eq!(d.cifras[3].valor, "68,0\u{a0}MB/s");
        assert!(d.cuando.starts_with("21 dic, de 14:03"), "{}", d.cuando);
        // Un registro vacío es como ninguno.
        let vacio = RegistroCopia::default();
        assert!(!detalle_registro(&e, Some(&vacio), Idioma::Es, ZONA, INICIO).con_registro);
    }

    #[test]
    fn el_pico_de_verdad_si_supera_la_media() {
        let e = entrada(Resultado::Completada, Vec::new());
        let mut r = registro();
        r.pico = Some(PicoVelocidad {
            bytes_s: 91_000_000,
            t_ms: 70_000,
        });
        let d = detalle_registro(&e, Some(&r), Idioma::En, ZONA, INICIO);
        assert_eq!(d.cifras[3].valor, "91.0 MB/s");
        assert_eq!(d.cifras[3].sub, "at 1:10");
    }

    #[test]
    fn en_ingles_nada_en_espanol() {
        let e = entrada(Resultado::Cancelada, vec![error("/home/ana/Fotos/a.png")]);
        let mut r = registro();
        r.linea.extend([
            punto(1, Suceso::ConflictoPendiente),
            punto(
                2,
                Suceso::ConflictoDecidido {
                    decision: TipoDecision::ConservarAmbos,
                    para_todos: true,
                },
            ),
            punto(
                3,
                Suceso::ConflictoResuelto {
                    decision: TipoDecision::Saltar,
                },
            ),
            punto(3, Suceso::CambioPrioridad),
            punto(
                4,
                Suceso::Aviso {
                    aviso: copyza_core::TipoAviso::CaidaVelocidad,
                },
            ),
            punto(
                5,
                Suceso::EspacioInsuficiente {
                    necesario: 10,
                    libre: 1,
                },
            ),
            punto(
                6,
                Suceso::Estado {
                    estado: EstadoTarea::SinEspacio,
                },
            ),
            punto(
                7,
                Suceso::Fin {
                    resultado: Resultado::Completada,
                },
            ),
        ]);
        let d = detalle_registro(&e, Some(&r), Idioma::En, ZONA, INICIO);
        let g = d.grafica.as_ref().expect("gráfica");
        let mut textos: Vec<String> = vec![
            d.cuando.clone(),
            d.resultado.clone(),
            d.reintentar.clone(),
            d.eventos_nota.clone(),
            g.media_texto.clone(),
            g.descripcion.clone(),
        ];
        for c in &d.cifras {
            textos.extend([c.nombre.clone(), c.valor.clone(), c.sub.clone()]);
        }
        for m in &g.marcas {
            textos.push(m.texto.clone());
        }
        for x in &d.decisiones {
            textos.extend([x.que.clone(), x.decision.clone(), x.quien.clone()]);
        }
        for x in &d.eventos {
            textos.push(x.texto.clone());
        }
        textos.push(d.errores[0].motivo.clone());
        textos.push(textos::seguir_sin_diario(Idioma::En).to_owned());
        textos.push(textos::errores_guardados(1, 2, Idioma::En));
        textos.push(textos::resultado_registro(
            Resultado::CompletadaConErrores,
            0,
            Idioma::En,
        ));
        for t in textos {
            assert!(
                crate::textos::parece_espanol(&t).is_none(),
                "«{t}»: {:?}",
                crate::textos::parece_espanol(&t)
            );
        }
    }

    #[test]
    fn repetir_reintentar_y_seguir() {
        let e = entrada(
            Resultado::Cancelada,
            vec![
                error("/home/ana/Fotos/2025/a.png"),
                error("/home/ana/Fotos/2025/b.png"),
                error("/home/ana/Fotos/c.png"),
            ],
        );
        let diarios = Some(PathBuf::from("/tmp/diarios"));
        let p = repetir(&e, diarios.clone()).expect("repetir");
        assert_eq!(p.origenes, [PathBuf::from("/home/ana/Fotos")]);
        assert_eq!(p.destino, Destino::Carpeta(PathBuf::from("/media/usb")));
        // La carpeta de diarios es la de la aplicación, no la guardada.
        assert_eq!(p.opciones.carpeta_diarios, diarios);
        let v = reintentos(&e, None, None);
        assert_eq!(ficheros_de(&v), 3);
        assert_eq!(v.len(), 2);
        assert_eq!(
            v[0].destino,
            Destino::Carpeta(PathBuf::from("/media/usb/Fotos"))
        );
        assert_eq!(
            v[1].destino,
            Destino::Carpeta(PathBuf::from("/media/usb/Fotos/2025"))
        );
        assert_eq!(v[1].origenes.len(), 2);
        let solo = reintentos(&e, Some(Path::new("/home/ana/Fotos/c.png")), None);
        assert_eq!(ficheros_de(&solo), 1);
        // Seguir: solo con el diario de la misma tarea.
        let resumen = |id: u64| ResumenDiario {
            ruta: PathBuf::from(format!("/d/{id}.redb")),
            id_tarea: copyza_core::IdTarea(id),
            estado: EstadoTarea::Cancelada,
            operacion: Operacion::Copiar,
            origenes: Vec::new(),
            destino: PathBuf::new(),
            ficheros_hechos: 0,
            bytes_hechos: 0,
            creado_ms: 0,
            actualizado_ms: 0,
        };
        let pendientes = [resumen(1), resumen(0xab)];
        assert_eq!(diario_de(&e, &pendientes), Some(Path::new("/d/171.redb")));
        assert_eq!(diario_de(&e, &pendientes[..1]), None);
        let bien = entrada(Resultado::Completada, Vec::new());
        assert_eq!(diario_de(&bien, &pendientes), None);
    }
}
// --- fin R5 ---
