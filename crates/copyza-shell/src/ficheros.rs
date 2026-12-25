// SPDX-License-Identifier: GPL-3.0-or-later

//! Instalar y quitar ficheros enteros con la marca (fase4 §4.1).
//!
//! - Cada fichero se escribe en un temporal y se renombra: nunca queda uno a
//!   medias que un gestor pueda leer.
//! - Solo se borra lo que lleva [`MARCA`].
//! - Las carpetas que se crean para ponerlos se apuntan en
//!   `<datos>/copyza/integracion-carpetas` y al quitar se borran si quedan
//!   vacías. Así `quitar` deja el árbol como estaba, también sin carpetas
//!   vacías de más, y nunca borra una carpeta que el usuario ya tenía.

use std::collections::BTreeSet;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::{Entorno, Error, Estado, Informe, MARCA, io_en};

/// Un fichero que se instala.
#[derive(Debug, Clone)]
pub struct Fichero {
    /// Dónde.
    pub ruta: PathBuf,
    /// Qué (lleva la marca).
    pub contenido: String,
    /// Con permiso de ejecución (scripts de Nautilus, menús de Dolphin).
    pub ejecutable: bool,
}

impl Fichero {
    pub fn nuevo(ruta: PathBuf, contenido: String, ejecutable: bool) -> Self {
        debug_assert!(contenido.contains(MARCA), "{}", ruta.display());
        Self {
            ruta,
            contenido,
            ejecutable,
        }
    }
}

/// Escribe los ficheros.
pub fn instalar(e: &Entorno, piezas: &[Fichero]) -> Result<Vec<String>, Error> {
    let mut carpetas = Carpetas::leer(e);
    let mut hechos = Vec::new();
    let resultado = (|| {
        for f in piezas {
            if let Some(texto) = leer_si_existe(&f.ruta)?
                && !texto.contains(MARCA)
            {
                // Un fichero del usuario con el mismo nombre: no se pisa.
                hechos.push(format!(
                    "{}: ya existe y no es de Copyza; se deja",
                    f.ruta.display()
                ));
                continue;
            }
            if let Some(padre) = f.ruta.parent() {
                carpetas.crear(padre)?;
            }
            escribir(&f.ruta, f.contenido.as_bytes(), f.ejecutable)?;
            hechos.push(f.ruta.display().to_string());
        }
        Ok(())
    })();
    // Lo creado se apunta aunque algo fallara a medias, para poder quitarlo.
    carpetas.guardar(e)?;
    resultado.map(|()| hechos)
}

/// Borra los ficheros con la marca y las carpetas que se crearon para ellos
/// y han quedado vacías.
pub fn quitar(e: &Entorno, piezas: &[Fichero]) -> Result<Vec<String>, Error> {
    let mut hechos = Vec::new();
    for f in piezas {
        match leer_si_existe(&f.ruta)? {
            None => {}
            Some(t) if t.contains(MARCA) => {
                std::fs::remove_file(&f.ruta).map_err(io_en(&f.ruta))?;
                hechos.push(f.ruta.display().to_string());
            }
            Some(_) => hechos.push(format!("{}: no es de Copyza; se deja", f.ruta.display())),
        }
    }
    let mut carpetas = Carpetas::leer(e);
    carpetas.recoger();
    carpetas.guardar(e)?;
    Ok(hechos)
}

/// Cuántos de los ficheros están puestos.
pub fn estado(piezas: &[Fichero]) -> Informe {
    let mut puestos = 0;
    let mut detalle = Vec::new();
    for f in piezas {
        let si = leer_si_existe(&f.ruta)
            .ok()
            .flatten()
            .is_some_and(|t| t.contains(MARCA));
        puestos += usize::from(si);
        detalle.push(format!(
            "{} {}",
            if si { "sí" } else { "no" },
            f.ruta.display()
        ));
    }
    Informe {
        estado: match puestos {
            0 => Estado::No,
            n if n == piezas.len() => Estado::Si,
            _ => Estado::Parcial,
        },
        detalle,
    }
}

/// El contenido de `ruta`, o `None` si no existe. Lo que no es UTF-8 se lee
/// con reemplazos: solo se busca la marca.
pub fn leer_si_existe(ruta: &Path) -> Result<Option<String>, Error> {
    match std::fs::read(ruta) {
        Ok(b) => Ok(Some(String::from_utf8_lossy(&b).into_owned())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io_en(ruta)(e)),
    }
}

/// Escribe `ruta` entera de una vez: temporal al lado y renombrar.
pub fn escribir(ruta: &Path, datos: &[u8], ejecutable: bool) -> Result<(), Error> {
    let nombre = ruta
        .file_name()
        .ok_or_else(|| io_en(ruta)(io::ErrorKind::InvalidInput.into()))?;
    let mut temporal_nombre = std::ffi::OsString::from(".");
    temporal_nombre.push(nombre);
    temporal_nombre.push(".copyza-tmp");
    let temporal = ruta.with_file_name(temporal_nombre);
    let r = (|| {
        let mut f = std::fs::File::create(&temporal)?;
        f.write_all(datos)?;
        f.sync_all()?;
        drop(f);
        poner_permisos(&temporal, ejecutable)?;
        std::fs::rename(&temporal, ruta)
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&temporal);
    }
    r.map_err(io_en(ruta))
}

#[cfg(unix)]
fn poner_permisos(ruta: &Path, ejecutable: bool) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let modo = if ejecutable { 0o755 } else { 0o644 };
    std::fs::set_permissions(ruta, std::fs::Permissions::from_mode(modo))
}

#[cfg(not(unix))]
fn poner_permisos(_: &Path, _: bool) -> io::Result<()> {
    Ok(())
}

/// Carpetas creadas por Copyza para la integración.
#[derive(Debug, Default)]
pub struct Carpetas {
    rutas: BTreeSet<PathBuf>,
}

impl Carpetas {
    fn registro(e: &Entorno) -> PathBuf {
        e.datos.join("copyza").join("integracion-carpetas")
    }

    /// Las apuntadas. Sin el fichero (o ilegible), ninguna.
    pub fn leer(e: &Entorno) -> Self {
        let rutas = std::fs::read_to_string(Self::registro(e))
            .map(|t| {
                t.lines()
                    .map(PathBuf::from)
                    .filter(|p| p.is_absolute())
                    .collect()
            })
            .unwrap_or_default();
        Self { rutas }
    }

    /// Crea `carpeta` y sus padres, y apunta los que no existían.
    pub fn crear(&mut self, carpeta: &Path) -> Result<(), Error> {
        let mut faltan = Vec::new();
        let mut c = carpeta;
        while !c.exists() {
            faltan.push(c.to_path_buf());
            match c.parent() {
                Some(p) => c = p,
                None => break,
            }
        }
        std::fs::create_dir_all(carpeta).map_err(io_en(carpeta))?;
        // Solo las que se pueden escribir en el registro (UTF-8).
        self.rutas
            .extend(faltan.into_iter().filter(|p| p.to_str().is_some()));
        Ok(())
    }

    /// Borra las apuntadas que estén vacías, de la más honda a la menos, y
    /// olvida las que ya no existen.
    pub fn recoger(&mut self) {
        let mut por_hondura: Vec<PathBuf> = self.rutas.iter().cloned().collect();
        por_hondura.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
        for p in por_hondura {
            // Si no está vacía, falla y se queda (es de otra cosa o del usuario).
            let _ = std::fs::remove_dir(&p);
        }
        self.rutas.retain(|p| p.exists());
    }

    /// Guarda el registro; sin carpetas apuntadas, lo borra, y también su
    /// carpeta si quedó vacía y la creó Copyza.
    pub fn guardar(&mut self, e: &Entorno) -> Result<(), Error> {
        let registro = Self::registro(e);
        let carpeta = registro.parent().map(Path::to_path_buf);
        if self.rutas.is_empty() {
            match std::fs::remove_file(&registro) {
                Ok(()) => {}
                Err(er) if er.kind() == io::ErrorKind::NotFound => {}
                Err(er) => return Err(io_en(&registro)(er)),
            }
            return Ok(());
        }
        if let Some(c) = &carpeta {
            self.crear(c)?;
        }
        // La carpeta del registro también se recoge al final, si se creó.
        let mut texto = String::new();
        for p in &self.rutas {
            if let Some(s) = p.to_str() {
                texto.push_str(s);
                texto.push('\n');
            }
        }
        escribir(&registro, texto.as_bytes(), false)?;
        // Si lo único que queda es la carpeta del propio registro (y sus
        // padres), ya no hace falta.
        let solo_registro = carpeta
            .as_ref()
            .is_some_and(|c| self.rutas.iter().all(|p| c.starts_with(p)));
        if solo_registro {
            let _ = std::fs::remove_file(&registro);
            self.recoger();
        }
        Ok(())
    }
}
