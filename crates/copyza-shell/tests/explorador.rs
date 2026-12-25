// SPDX-License-Identifier: GPL-3.0-or-later

//! El menú del Explorador y el pegado, en una clave de pruebas de
//! `HKEY_CURRENT_USER\Software` que se borra al terminar (fase4 §8).

#![cfg(windows)]

use std::path::{Path, PathBuf};

use copyza_shell::explorador::registro::{self, Clave};
use copyza_shell::explorador::{Raices, portapapeles, sustitucion_activa};
use copyza_shell::{Entorno, Estado, Gestor, MARCA, Opciones, estado, instalar, quitar};

/// La clave de pruebas; se borra entera al soltarla (también si el test
/// falla).
struct Prueba {
    prefijo: String,
}

impl Prueba {
    fn nueva(nombre: &str) -> Self {
        let n = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        Self {
            prefijo: format!(r"CopyzaPruebas\{nombre}-{}-{n}", std::process::id()),
        }
    }

    fn raiz(&self) -> String {
        format!(r"Software\{}", self.prefijo)
    }

    fn entorno(&self, t: &Path) -> Entorno {
        let mut e =
            Entorno::de_pruebas(t, PathBuf::from(r"C:\Program Files\Copyza\copyza-app.exe"));
        e.registro = Raices::de_pruebas(&self.prefijo);
        e
    }
}

impl Drop for Prueba {
    fn drop(&mut self) {
        let _ = registro::borrar_arbol(&self.raiz());
        let _ = registro::borrar_si_vacia(r"Software\CopyzaPruebas");
    }
}

/// Todas las claves y valores debajo de `ruta`, como texto ordenado.
fn foto(ruta: &str) -> Vec<String> {
    let salida = std::process::Command::new("reg")
        .args(["query", &format!(r"HKCU\{ruta}"), "/s"])
        .output()
        .expect("reg query");
    let mut v: Vec<String> = String::from_utf8_lossy(&salida.stdout)
        .lines()
        .map(|l| l.trim().to_owned())
        .filter(|l| !l.is_empty())
        .collect();
    v.sort();
    v
}

#[test]
fn instala_los_verbos_y_quitar_deja_lo_del_usuario() {
    let p = Prueba::nueva("verbos");
    let t = tempfile::tempdir().expect("tmp");
    let e = p.entorno(t.path());
    // Lo del usuario: un verbo propio en la misma clase y un valor en Run.
    let suyo = format!(
        r"{}\AllFilesystemObjects\shell\SuyoVerbo",
        e.registro.clases
    );
    Clave::crear(&suyo)
        .and_then(|c| c.poner_texto("", "Lo mío"))
        .expect("verbo del usuario");
    Clave::crear(&e.registro.inicio)
        .and_then(|c| c.poner_texto("OtroPrograma", r"C:\otro.exe"))
        .expect("run del usuario");
    let antes = foto(&p.raiz());

    assert_eq!(
        estado(&e, Gestor::Explorador).expect("estado").estado,
        Estado::No
    );
    instalar(&e, Gestor::Explorador, &Opciones::default()).expect("instalar");
    assert_eq!(
        estado(&e, Gestor::Explorador).expect("estado").estado,
        Estado::Si
    );
    let copiar = format!(
        r"{}\AllFilesystemObjects\shell\Copyza.Copiar",
        e.registro.clases
    );
    let c = Clave::abrir(&copiar).expect("abrir").expect("existe");
    assert_eq!(
        c.texto("MUIVerb").expect("leer").as_deref(),
        Some("Copiar con Copyza…")
    );
    assert_eq!(
        c.texto("MultiSelectModel").expect("leer").as_deref(),
        Some("Player")
    );
    assert!(c.texto(MARCA).expect("leer").is_some());
    let orden = Clave::abrir(&format!(r"{copiar}\command"))
        .expect("abrir")
        .expect("existe")
        .texto("")
        .expect("leer");
    assert_eq!(
        orden.as_deref(),
        Some(r#""C:\Program Files\Copyza\copyza-app.exe" --nueva -- "%1""#)
    );
    let pegar = format!(
        r"{}\Directory\Background\shell\Copyza.Pegar\command",
        e.registro.clases
    );
    assert_eq!(
        Clave::abrir(&pegar)
            .expect("abrir")
            .expect("existe")
            .texto("")
            .expect("leer")
            .as_deref(),
        Some(r#""C:\Program Files\Copyza\copyza-app.exe" --pegar-en "%V""#)
    );
    assert!(!sustitucion_activa(&e.registro));

    // Con la sustitución de Ctrl+V.
    instalar(
        &e,
        Gestor::Explorador,
        &Opciones {
            sustituir_pegado: true,
        },
    )
    .expect("instalar con pegado");
    assert!(sustitucion_activa(&e.registro));
    let run = Clave::abrir(&e.registro.inicio)
        .expect("abrir")
        .expect("existe")
        .texto("CopyzaPegado")
        .expect("leer");
    assert_eq!(
        run.as_deref(),
        Some(r#""C:\Program Files\Copyza\copyza-app.exe" --pegado-explorador"#)
    );
    // Instalar sin la opción la apaga.
    instalar(&e, Gestor::Explorador, &Opciones::default()).expect("instalar sin pegado");
    assert!(!sustitucion_activa(&e.registro));
    instalar(
        &e,
        Gestor::Explorador,
        &Opciones {
            sustituir_pegado: true,
        },
    )
    .expect("instalar con pegado");

    quitar(&e, Gestor::Explorador).expect("quitar");
    assert_eq!(
        estado(&e, Gestor::Explorador).expect("estado").estado,
        Estado::No
    );
    assert!(!sustitucion_activa(&e.registro));
    assert_eq!(foto(&p.raiz()), antes);
}

#[test]
fn un_verbo_del_usuario_con_el_mismo_nombre_no_se_toca() {
    let p = Prueba::nueva("ajeno");
    let t = tempfile::tempdir().expect("tmp");
    let e = p.entorno(t.path());
    let mismo = format!(r"{}\Drive\shell\Copyza.Pegar", e.registro.clases);
    Clave::crear(&mismo)
        .and_then(|c| c.poner_texto("", "Mío"))
        .expect("crear");
    let antes = foto(&p.raiz());
    instalar(&e, Gestor::Explorador, &Opciones::default()).expect("instalar");
    assert_eq!(
        estado(&e, Gestor::Explorador).expect("estado").estado,
        Estado::Parcial
    );
    assert_eq!(
        Clave::abrir(&mismo)
            .expect("abrir")
            .expect("existe")
            .texto("")
            .expect("leer")
            .as_deref(),
        Some("Mío")
    );
    quitar(&e, Gestor::Explorador).expect("quitar");
    assert_eq!(foto(&p.raiz()), antes);
}

/// El portapapeles de verdad: solo en la CI (en el equipo de alguien le
/// cambiaría lo que tiene copiado).
#[test]
fn el_portapapeles_ida_y_vuelta() {
    if std::env::var_os("CI").is_none() {
        eprintln!("fuera de la CI no se toca el portapapeles");
        return;
    }
    let rutas = [Path::new(r"C:\Fotos\año 2026"), Path::new(r"D:\ñ\😀.txt")];
    // Los ejecutores de Windows de la CI tienen sesión de escritorio: si no
    // se puede abrir el portapapeles, es un fallo de verdad.
    portapapeles::escribir(&rutas, true).expect("escribir en el portapapeles");
    let c = portapapeles::leer().expect("leer").expect("hay ficheros");
    assert!(c.mover);
    assert_eq!(
        c.rutas,
        rutas.iter().map(|r| r.to_path_buf()).collect::<Vec<_>>()
    );
    assert!(portapapeles::hay_ficheros());
    portapapeles::escribir(&rutas[..1], false).expect("escribir");
    let c = portapapeles::leer().expect("leer").expect("hay ficheros");
    assert!(!c.mover);
}
