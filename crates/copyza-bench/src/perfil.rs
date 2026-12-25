// SPDX-License-Identifier: GPL-3.0-or-later

//! `copyza-bench perfil`: coste por fichero de cada operación del camino de
//! un fichero pequeño (escribir, sincronizar, metadatos, renombrar…), medida
//! por separado sobre todos los ficheros de una carpeta y con varios hilos.
//!
//! Sirve donde no hay `strace` ni `perf` (Windows en la CI): cada fase se
//! cronometra sola, así que la suma de las fases dice dónde se va el tiempo
//! de `copyza cp` y cuánto cuesta cada llamada frente a las demás. Usa las
//! mismas funciones de copyza-io que el motor ([`SistemaFicheros`]), no
//! copias suyas.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use copyza_io::{OpcionesMetadatos, Reemplazo, SistemaFicheros};

/// Ficheros del origen (recursivo), en orden, como mucho `max`.
fn ficheros(raiz: &Path, max: usize) -> io::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    let mut pila = vec![raiz.to_path_buf()];
    while let Some(d) = pila.pop() {
        let mut entradas: Vec<_> = fs::read_dir(&d)?.collect::<Result<_, _>>()?;
        entradas.sort_by_key(fs::DirEntry::file_name);
        for e in entradas {
            let tipo = e.file_type()?;
            if tipo.is_dir() {
                pila.push(e.path());
            } else if tipo.is_file() {
                out.push(e.path());
                if out.len() >= max {
                    return Ok(out);
                }
            }
        }
    }
    Ok(out)
}

/// Resultado de una fase.
struct Fase {
    nombre: &'static str,
    segundos: f64,
    errores: usize,
    primer_error: Option<String>,
    /// La fase es una sola llamada para todos los ficheros (no por fichero).
    unica: bool,
}

/// Aplica `f` a cada índice de `0..n` con `hilos` hilos (trozos contiguos) y
/// cronometra el conjunto.
fn fase<F>(nombre: &'static str, n: usize, hilos: usize, f: F) -> Fase
where
    F: Fn(usize) -> Result<(), String> + Sync,
{
    let hilos = hilos.clamp(1, n.max(1));
    let trozo = n.div_ceil(hilos).max(1);
    let inicio = Instant::now();
    let resultados: Vec<(usize, Option<String>)> = std::thread::scope(|s| {
        let tareas: Vec<_> = (0..n)
            .step_by(trozo)
            .map(|desde| {
                let f = &f;
                s.spawn(move || {
                    let mut errores = 0;
                    let mut primero = None;
                    for i in desde..(desde + trozo).min(n) {
                        if let Err(e) = f(i) {
                            errores += 1;
                            primero.get_or_insert(e);
                        }
                    }
                    (errores, primero)
                })
            })
            .collect();
        tareas
            .into_iter()
            .map(|t| {
                t.join()
                    .unwrap_or((1, Some("el hilo terminó con pánico".into())))
            })
            .collect()
    });
    Fase {
        nombre,
        segundos: inicio.elapsed().as_secs_f64(),
        errores: resultados.iter().map(|r| r.0).sum(),
        primer_error: resultados.into_iter().find_map(|r| r.1),
        unica: false,
    }
}

fn una_vez(nombre: &'static str, f: impl FnOnce() -> Result<(), String>) -> Fase {
    let inicio = Instant::now();
    let r = f();
    Fase {
        nombre,
        segundos: inicio.elapsed().as_secs_f64(),
        errores: usize::from(r.is_err()),
        primer_error: r.err(),
        unica: true,
    }
}

fn solo(f: impl FnOnce(&mut OpcionesMetadatos)) -> OpcionesMetadatos {
    let mut o = OpcionesMetadatos {
        fechas: false,
        permisos: false,
        propietario: false,
        xattrs: false,
        acl: false,
        flujos_alternativos: false,
    };
    f(&mut o);
    o
}

/// Mide las fases con `hilos` hilos sobre los ficheros de `origen`,
/// escribiendo en `destino` (que se crea y se borra al terminar).
pub fn ejecutar(
    origen: &Path,
    destino: &Path,
    hilos: &[usize],
    max: usize,
    salida: &mut dyn Write,
) -> io::Result<()> {
    let sistema: Arc<dyn SistemaFicheros> = copyza_io::sistema_por_defecto();
    let lista = ficheros(origen, max)?;
    if lista.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("no hay ficheros en {}", origen.display()),
        ));
    }
    let n = lista.len();
    let bytes: u64 = lista
        .iter()
        .map(|p| fs::metadata(p).map_or(0, |m| m.len()))
        .sum();
    writeln!(
        salida,
        "Perfil por fichero: {n} ficheros ({bytes} bytes) de {}, destino {}",
        origen.display(),
        destino.display()
    )?;
    let datos: Vec<Vec<u8>> = lista.iter().map(fs::read).collect::<Result<_, _>>()?;
    let sist = sistema.as_ref();
    let metadatos = [
        (
            "metadatos: fechas y atributos",
            solo(|o| {
                o.fechas = true;
                o.permisos = true;
            }),
        ),
        ("metadatos: ACL (DACL)", solo(|o| o.acl = true)),
        (
            "metadatos: flujos alternativos",
            solo(|o| o.flujos_alternativos = true),
        ),
        ("metadatos: xattrs", solo(|o| o.xattrs = true)),
        (
            "metadatos: todos (por defecto)",
            OpcionesMetadatos::default(),
        ),
    ];

    for &h in hilos {
        let base = destino.join(format!("perfil-{h}"));
        if base.exists() {
            fs::remove_dir_all(&base)?;
        }
        fs::create_dir_all(&base)?;
        // Un fichero por índice, todos en la misma carpeta (como un lote de
        // la cola de una carpeta del corpus).
        let tmp = |i: usize| base.join(format!(".copyza-perfil-{i}.tmp"));
        let fin = |i: usize| base.join(format!("f{i}"));
        let mut fases = Vec::new();
        let err = |e: io::Error| e.to_string();
        let err_io = |e: copyza_io::ErrorIo| e.to_string();
        let borrar_todo = |fases: &mut Vec<Fase>| {
            fases.push(fase("borrar", n, h, |i| {
                let _ = fs::remove_file(tmp(i));
                fs::remove_file(fin(i)).or(Ok(()))
            }));
        };

        // Ronda 1: el camino de la Fase 1 (lo que hace hoy Copyza sin
        // sincronización por volumen), una operación por fase.
        fases.push(fase("leer origen (con caché)", n, h, |i| {
            fs::read(&lista[i]).map(|_| ()).map_err(err)
        }));
        fases.push(fase("crear y escribir el temporal", n, h, |i| {
            fs::write(tmp(i), &datos[i]).map_err(err)
        }));
        fases.push(fase("sincronizar el fichero (reabrir)", n, h, |i| {
            sist.sincronizar_fichero(&tmp(i)).map_err(err_io)
        }));
        fases.push(fase("estado (lstat)", n, h, |i| {
            sist.estado(&tmp(i)).map(|_| ()).map_err(err_io)
        }));
        for (nombre, opciones) in &metadatos {
            fases.push(fase(nombre, n, h, |i| {
                let inf = sist
                    .copiar_metadatos(&lista[i], &tmp(i), opciones)
                    .map_err(err_io)?;
                match inf.fallos.first() {
                    Some((parte, e)) => Err(format!("{parte:?}: {e}")),
                    None => Ok(()),
                }
            }));
        }
        fases.push(fase("renombrar (motor)", n, h, |i| {
            sist.renombrar(&tmp(i), &fin(i), Reemplazo::No)
                .map_err(err_io)
        }));
        borrar_todo(&mut fases);

        // Ronda 2: variantes más baratas para comparar.
        fases.push(fase(
            "crear, escribir y sincronizar (mismo handle)",
            n,
            h,
            |i| {
                let mut f = fs::File::create(tmp(i)).map_err(err)?;
                f.write_all(&datos[i]).map_err(err)?;
                f.sync_all().map_err(err)
            },
        ));
        fases.push(fase("renombrar (std::fs::rename)", n, h, |i| {
            fs::rename(tmp(i), fin(i)).map_err(err)
        }));
        borrar_todo(&mut fases);

        // Ronda 3: escribir todo sin sincronizar y una sola sincronización
        // del volumen (lo que hace la sincronización agrupada donde la hay).
        fases.push(fase("crear y escribir el temporal", n, h, |i| {
            fs::write(tmp(i), &datos[i]).map_err(err)
        }));
        fases.push(una_vez("sincronizar el volumen (una vez)", || {
            sist.sincronizar_volumen(&base).map_err(err_io)
        }));
        fases.push(fase("renombrar (std::fs::rename)", n, h, |i| {
            fs::rename(tmp(i), fin(i)).map_err(err)
        }));
        fases.push(una_vez("sincronizar el volumen (una vez)", || {
            sist.sincronizar_volumen(&base).map_err(err_io)
        }));
        borrar_todo(&mut fases);

        // Ronda 4 (Linux, Fase 6): temporal con nombre y renombrado frente
        // a temporal sin nombre (`O_TMPFILE`) y `linkat`, cada uno con una
        // sincronización del volumen al final, como la agrupada.
        #[cfg(target_os = "linux")]
        {
            fases.push(fase("con nombre: crear, escribir, renombrar", n, h, |i| {
                let mut f = fs::File::create_new(tmp(i)).map_err(err)?;
                f.write_all(&datos[i]).map_err(err)?;
                drop(f);
                sist.renombrar(&tmp(i), &fin(i), Reemplazo::No)
                    .map_err(err_io)
            }));
            fases.push(una_vez("sincronizar el volumen (una vez)", || {
                sist.sincronizar_volumen(&base).map_err(err_io)
            }));
            borrar_todo(&mut fases);
            fases.push(fase("sin nombre: O_TMPFILE, escribir, linkat", n, h, |i| {
                sin_nombre::escribir_y_enlazar(&base, &fin(i), &datos[i]).map_err(err)
            }));
            fases.push(una_vez("sincronizar el volumen (una vez)", || {
                sist.sincronizar_volumen(&base).map_err(err_io)
            }));
            borrar_todo(&mut fases);
            // Como lo haría el motor con la sincronización agrupada: los
            // datos son duraderos antes de que aparezca el nombre, así que
            // el descriptor sigue abierto hasta después de sincronizar (la
            // ronda 3 es lo mismo con nombre).
            let _ = sin_nombre::subir_limite_descriptores();
            let abiertos: Vec<std::sync::Mutex<Option<fs::File>>> =
                (0..n).map(|_| std::sync::Mutex::new(None)).collect();
            fases.push(fase("sin nombre: O_TMPFILE y escribir", n, h, |i| {
                let f = sin_nombre::escribir(&base, &datos[i]).map_err(err)?;
                if let Ok(mut a) = abiertos[i].lock() {
                    *a = Some(f);
                }
                Ok(())
            }));
            fases.push(una_vez("sincronizar el volumen (una vez)", || {
                sist.sincronizar_volumen(&base).map_err(err_io)
            }));
            fases.push(fase("sin nombre: linkat", n, h, |i| {
                let f = abiertos[i]
                    .lock()
                    .ok()
                    .and_then(|mut a| a.take())
                    .ok_or("sin descriptor")?;
                sin_nombre::enlazar(&f, &fin(i)).map_err(err)
            }));
            fases.push(una_vez("sincronizar el volumen (una vez)", || {
                sist.sincronizar_volumen(&base).map_err(err_io)
            }));
            borrar_todo(&mut fases);
        }

        writeln!(salida, "\n### {h} hilo(s)\n")?;
        writeln!(
            salida,
            "| Fase | Total (s) | µs por fichero | Ficheros/s | Errores |"
        )?;
        writeln!(salida, "|---|---:|---:|---:|---|")?;
        for f in &fases {
            let por = f.segundos * 1e6 / n as f64;
            let errores = match (&f.primer_error, f.errores) {
                (Some(e), k) => format!("{k}: {e}"),
                (None, _) => "0".to_owned(),
            };
            if f.unica {
                writeln!(
                    salida,
                    "| {} | {:.3} | {:.0} (repartido) | — | {} |",
                    f.nombre, f.segundos, por, errores
                )?;
            } else {
                writeln!(
                    salida,
                    "| {} | {:.3} | {:.0} | {:.0} | {} |",
                    f.nombre,
                    f.segundos,
                    por,
                    n as f64 / f.segundos.max(1e-9),
                    errores
                )?;
            }
        }
        let _ = fs::remove_dir_all(&base);
    }
    Ok(())
}

/// Temporal sin nombre en Linux: `O_TMPFILE` en la carpeta y `linkat` por
/// `/proc/self/fd` al nombre final (falla con `EEXIST` si ya existe, como
/// el renombrado sin reemplazo).
#[cfg(target_os = "linux")]
mod sin_nombre {
    use std::io::{self, Write};
    use std::os::fd::AsRawFd;
    use std::path::Path;

    use rustix::fs::{AtFlags, CWD, Mode, OFlags};

    pub fn escribir(carpeta: &Path, datos: &[u8]) -> io::Result<std::fs::File> {
        let fd = rustix::fs::openat(
            CWD,
            carpeta,
            OFlags::TMPFILE | OFlags::WRONLY | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o644),
        )?;
        let mut f = std::fs::File::from(fd);
        f.write_all(datos)?;
        Ok(f)
    }

    pub fn enlazar(f: &std::fs::File, fin: &Path) -> io::Result<()> {
        let proc = format!("/proc/self/fd/{}", f.as_raw_fd());
        rustix::fs::linkat(CWD, proc.as_str(), CWD, fin, AtFlags::SYMLINK_FOLLOW)?;
        Ok(())
    }

    pub fn escribir_y_enlazar(carpeta: &Path, fin: &Path, datos: &[u8]) -> io::Result<()> {
        enlazar(&escribir(carpeta, datos)?, fin)
    }

    /// Sube el límite blando de descriptores al duro (hacen falta tantos
    /// como ficheros esperan a la sincronización).
    pub fn subir_limite_descriptores() -> Result<(), nix::Error> {
        use nix::sys::resource::{Resource, getrlimit, setrlimit};
        let (_, duro) = getrlimit(Resource::RLIMIT_NOFILE)?;
        setrlimit(Resource::RLIMIT_NOFILE, duro, duro)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mide_todas_las_fases() {
        let base = std::env::temp_dir().join(format!("copyza-perfil-{}", std::process::id()));
        let origen = base.join("origen");
        fs::create_dir_all(origen.join("sub")).unwrap();
        for i in 0..5 {
            fs::write(origen.join(format!("a{i}")), vec![i as u8; 100 + i]).unwrap();
        }
        fs::write(origen.join("sub/b"), b"hola").unwrap();
        let mut texto = Vec::new();
        ejecutar(&origen, &base.join("destino"), &[1, 3], 4, &mut texto).unwrap();
        let texto = String::from_utf8(texto).unwrap();
        assert!(texto.contains("4 ficheros"), "{texto}");
        assert!(texto.contains("### 3 hilo(s)"), "{texto}");
        assert!(texto.contains("| renombrar (motor) |"), "{texto}");
        // El destino se limpia.
        assert!(!base.join("destino/perfil-1").exists());
        fs::remove_dir_all(&base).unwrap();
    }
}
