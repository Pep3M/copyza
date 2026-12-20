// SPDX-License-Identifier: GPL-3.0-or-later

//! Pruebas de punta a punta del binario `copyza` sobre carpetas temporales.
//!
//! Los temporales van en `CARGO_TARGET_TMPDIR` (dentro de `target/`, en
//! disco) y no en `/tmp`, que a menudo es tmpfs. Los diarios van siempre a una
//! carpeta del temporal (`--diarios`) para no tocar los del usuario.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const EXITO: i32 = 0;
const CON_ERRORES: i32 = 1;
const USO: i32 = 2;
const FALLIDA: i32 = 4;
const CON_AVISOS: i32 = 5;

fn copyza(args: &[&str]) -> Output {
    copyza_en(None, args)
}

fn copyza_en(cwd: Option<&Path>, args: &[&str]) -> Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_copyza"));
    c.args(args).env("NO_COLOR", "1");
    if let Some(d) = cwd {
        c.current_dir(d);
    }
    c.output().expect("no se pudo lanzar copyza")
}

fn texto(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn codigo(out: &Output) -> i32 {
    out.status.code().unwrap_or(-1)
}

/// Comprueba el código y, si no es el esperado, enseña lo que dijo copyza.
#[track_caller]
fn esperar_codigo(out: &Output, esperado: i32) {
    assert_eq!(
        codigo(out),
        esperado,
        "código inesperado\n--- stdout ---\n{}\n--- stderr ---\n{}",
        texto(&out.stdout),
        texto(&out.stderr)
    );
}

struct Entorno {
    _dir: tempfile::TempDir,
    raiz: PathBuf,
}

impl Entorno {
    fn nuevo() -> Self {
        let dir = tempfile::Builder::new()
            .prefix("cli-")
            .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
            .expect("temporal");
        let raiz = dir.path().to_path_buf();
        Self { _dir: dir, raiz }
    }

    fn ruta(&self, rel: &str) -> PathBuf {
        self.raiz.join(rel)
    }

    fn s(&self, rel: &str) -> String {
        self.ruta(rel).to_string_lossy().into_owned()
    }

    fn diarios(&self) -> String {
        self.s("diarios")
    }

    fn escribir(&self, rel: &str, datos: &[u8]) {
        let p = self.ruta(rel);
        if let Some(padre) = p.parent() {
            fs::create_dir_all(padre).expect("crear carpeta");
        }
        fs::write(p, datos).expect("escribir");
    }

    /// Árbol de prueba: carpetas anidadas, una vacía, un fichero vacío y uno
    /// de 3 MiB + 1 (varios trozos de 1 MiB).
    fn arbol(&self, rel: &str) {
        self.escribir(&format!("{rel}/hola.txt"), b"hola, mundo\n");
        self.escribir(&format!("{rel}/vacio.bin"), b"");
        self.escribir(&format!("{rel}/sub/otro.txt"), b"otro contenido");
        let grande: Vec<u8> = (0..3 * 1024 * 1024 + 1)
            .map(|i: u32| (i.wrapping_mul(2_654_435_761) >> 24) as u8)
            .collect();
        self.escribir(&format!("{rel}/sub/profunda/grande.bin"), &grande);
        fs::create_dir_all(self.ruta(&format!("{rel}/carpeta_vacia"))).expect("carpeta vacía");
    }
}

/// Ficheros (ruta relativa → contenido) y carpetas de un árbol, ordenados.
fn contenido(raiz: &Path) -> Vec<(String, Option<Vec<u8>>)> {
    fn recorrer(base: &Path, actual: &Path, v: &mut Vec<(String, Option<Vec<u8>>)>) {
        let mut entradas: Vec<_> = fs::read_dir(actual)
            .expect("leer carpeta")
            .map(|e| e.expect("entrada").path())
            .collect();
        entradas.sort();
        for p in entradas {
            let rel = p
                .strip_prefix(base)
                .expect("dentro")
                .to_string_lossy()
                .replace('\\', "/");
            if p.is_dir() {
                v.push((rel, None));
                recorrer(base, &p, v);
            } else {
                v.push((rel, Some(fs::read(&p).expect("leer"))));
            }
        }
    }
    let mut v = Vec::new();
    recorrer(raiz, raiz, &mut v);
    v
}

/// Ningún temporal de Copyza en el árbol.
fn sin_temporales(raiz: &Path) {
    for (rel, _) in contenido(raiz) {
        let nombre = rel.rsplit('/').next().unwrap_or(&rel);
        assert!(
            !(nombre.starts_with(".copyza-") && nombre.ends_with(".tmp")),
            "quedó un temporal: {rel}"
        );
    }
}

/// Líneas de stdout como JSON.
fn eventos(out: &Output) -> Vec<serde_json::Value> {
    texto(&out.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("línea no JSON ({e}): {l:?}")))
        .collect()
}

#[test]
fn muestra_la_version() {
    let out = copyza(&["--version"]);
    assert!(out.status.success());
    let texto = String::from_utf8_lossy(&out.stdout);
    assert!(texto.starts_with("copyza "), "salida inesperada: {texto}");
}

#[test]
fn orden_desconocida_sale_con_codigo_2() {
    let out = copyza(&["volar"]);
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn la_ayuda_esta_en_espanol() {
    let out = copyza(&["--help"]);
    esperar_codigo(&out, EXITO);
    let t = texto(&out.stdout);
    for clave in ["Uso:", "Órdenes:", "cp", "mv", "verify", "resume", "list"] {
        assert!(t.contains(clave), "falta «{clave}» en la ayuda:\n{t}");
    }
    let out = copyza(&["cp", "--help"]);
    esperar_codigo(&out, EXITO);
    let t = texto(&out.stdout);
    for clave in [
        "--si-existe",
        "--simular",
        "--json",
        "--manifiesto",
        "Opciones:",
    ] {
        assert!(t.contains(clave), "falta «{clave}» en la ayuda de cp:\n{t}");
    }
}

#[test]
fn errores_de_uso_salen_con_2() {
    let e = Entorno::nuevo();
    e.arbol("origen");
    // Falta el destino.
    esperar_codigo(&copyza(&["cp", &e.s("origen")]), USO);
    // Valor no válido.
    let out = copyza(&[
        "cp",
        "--si-existe",
        "a-veces",
        &e.s("origen"),
        &e.s("destino"),
    ]);
    esperar_codigo(&out, USO);
    assert!(texto(&out.stderr).contains("a-veces"));
    // verify con manifiesto y dos rutas.
    esperar_codigo(
        &copyza(&["verify", "--manifiesto", "m.blake3", "a", "b"]),
        USO,
    );
    // resume de una tarea que no existe.
    esperar_codigo(
        &copyza(&["resume", "--diarios", &e.diarios(), "ffff0000"]),
        USO,
    );
}

#[test]
fn origen_inexistente_sale_con_4() {
    let e = Entorno::nuevo();
    let out = copyza(&[
        "cp",
        "--diarios",
        &e.diarios(),
        &e.s("no-existe"),
        &e.s("destino"),
    ]);
    esperar_codigo(&out, FALLIDA);
    assert!(texto(&out.stderr).contains("no existe"));
}

#[test]
fn copia_un_arbol() {
    let e = Entorno::nuevo();
    e.arbol("origen");
    let out = copyza(&[
        "cp",
        "--diarios",
        &e.diarios(),
        &e.s("origen"),
        &e.s("copia"),
    ]);
    esperar_codigo(&out, EXITO);
    assert_eq!(contenido(&e.ruta("origen")), contenido(&e.ruta("copia")));
    sin_temporales(&e.ruta("copia"));
    let err = texto(&out.stderr);
    assert!(err.contains("Completada"), "sin resumen: {err}");
    // Sin colores con NO_COLOR (y sin terminal).
    assert!(!err.contains('\u{1b}'), "hay secuencias de color: {err:?}");
    // stdout queda libre para los datos.
    assert!(out.stdout.is_empty());
    // Terminada sin errores: no queda diario pendiente.
    let lista = copyza(&["list", "--diarios", &e.diarios()]);
    esperar_codigo(&lista, EXITO);
    assert!(texto(&lista.stdout).contains("No hay tareas pendientes"));
}

#[test]
fn copia_dentro_de_una_carpeta_existente() {
    let e = Entorno::nuevo();
    e.arbol("origen");
    e.escribir("suelto.txt", b"suelto");
    fs::create_dir_all(e.ruta("destino")).expect("destino");
    let out = copyza(&[
        "cp",
        "--diarios",
        &e.diarios(),
        &e.s("origen"),
        &e.s("suelto.txt"),
        &e.s("destino"),
    ]);
    esperar_codigo(&out, EXITO);
    assert_eq!(
        contenido(&e.ruta("origen")),
        contenido(&e.ruta("destino/origen"))
    );
    assert_eq!(
        fs::read(e.ruta("destino/suelto.txt")).expect("suelto"),
        b"suelto"
    );
}

#[test]
fn mueve_un_arbol() {
    let e = Entorno::nuevo();
    e.arbol("origen");
    e.arbol("referencia");
    let out = copyza(&[
        "mv",
        "--diarios",
        &e.diarios(),
        &e.s("origen"),
        &e.s("movido"),
    ]);
    esperar_codigo(&out, EXITO);
    assert!(!e.ruta("origen").exists(), "el origen sigue ahí");
    assert_eq!(
        contenido(&e.ruta("referencia")),
        contenido(&e.ruta("movido"))
    );
    sin_temporales(&e.ruta("movido"));
}

#[test]
fn conflictos() {
    let e = Entorno::nuevo();
    e.arbol("origen");
    let d = e.diarios();
    // «copia» existe: cada vez se copia dentro, como «copia/origen».
    fs::create_dir_all(e.ruta("copia")).expect("copia");
    let cp = |extra: &[&str]| {
        let mut args = vec!["cp", "--diarios", d.as_str()];
        args.extend_from_slice(extra);
        let o = e.s("origen");
        let c = e.s("copia");
        args.push(&o);
        args.push(&c);
        copyza(&args)
    };
    esperar_codigo(&cp(&[]), EXITO);

    // Idénticos: se saltan sin más y es un éxito.
    let out = cp(&["--json"]);
    esperar_codigo(&out, EXITO);
    let fin = eventos(&out).pop().expect("fin");
    assert_eq!(fin["acciones"]["saltados_identicos"], 4, "{fin}");
    assert_eq!(fin["ficheros"], 0, "{fin}");

    // Distinto: por defecto se salta, el destino no se toca y sale con avisos.
    e.escribir("origen/hola.txt", b"hola, otra vez\n");
    let out = cp(&[]);
    esperar_codigo(&out, CON_AVISOS);
    assert_eq!(
        fs::read(e.ruta("copia/origen/hola.txt")).expect("leer"),
        b"hola, mundo\n"
    );
    assert!(texto(&out.stderr).contains("--si-existe"));

    // Conservar ambos: «hola (1).txt».
    esperar_codigo(&cp(&["--si-existe", "ambos"]), EXITO);
    assert_eq!(
        fs::read(e.ruta("copia/origen/hola (1).txt")).expect("conservar ambos"),
        b"hola, otra vez\n"
    );
    assert_eq!(
        fs::read(e.ruta("copia/origen/hola.txt")).expect("leer"),
        b"hola, mundo\n"
    );

    // Reemplazar.
    esperar_codigo(&cp(&["--si-existe", "reemplazar"]), EXITO);
    assert_eq!(
        fs::read(e.ruta("copia/origen/hola.txt")).expect("leer"),
        b"hola, otra vez\n"
    );
    sin_temporales(&e.ruta("copia"));
}

#[test]
fn json_lines_validos() {
    let e = Entorno::nuevo();
    e.arbol("origen");
    let out = copyza(&[
        "cp",
        "--json",
        "--detalle",
        "--diarios",
        &e.diarios(),
        &e.s("origen"),
        &e.s("copia"),
    ]);
    esperar_codigo(&out, EXITO);
    let ev = eventos(&out);
    assert!(ev.len() >= 2);
    let mut seq_anterior = None;
    for v in &ev {
        assert_eq!(v["v"], 1, "{v}");
        assert!(v["tipo"].is_string(), "{v}");
        let seq = v["seq"].as_u64().expect("seq");
        if let Some(a) = seq_anterior {
            assert!(seq > a, "seq no creciente: {a} → {seq}");
        }
        seq_anterior = Some(seq);
    }
    assert_eq!(ev[0]["tipo"], "inicio");
    let fin = ev.last().expect("fin");
    assert_eq!(fin["tipo"], "fin");
    assert_eq!(fin["resultado"], "completada");
    // Con --detalle hay un evento por fichero.
    let terminados = ev
        .iter()
        .filter(|v| v["tipo"] == "fichero_terminado")
        .count();
    assert_eq!(terminados, 4);
    // Con --json, stderr no lleva la salida humana.
    assert!(!texto(&out.stderr).contains("Completada"));
}

#[test]
fn simular_no_escribe() {
    let e = Entorno::nuevo();
    e.arbol("origen");
    for opcion in ["--simular", "--dry-run"] {
        let out = copyza(&[
            "cp",
            opcion,
            "--diarios",
            &e.diarios(),
            &e.s("origen"),
            &e.s("copia"),
        ]);
        esperar_codigo(&out, EXITO);
        assert!(!e.ruta("copia").exists(), "{opcion} creó el destino");
        assert!(!e.ruta("diarios").exists(), "{opcion} creó un diario");
        assert!(texto(&out.stderr).contains("Se copiarían 4 ficheros"));
    }
    // También con --json: eventos `plan` y nada escrito.
    let out = copyza(&["cp", "--simular", "--json", &e.s("origen"), &e.s("copia")]);
    esperar_codigo(&out, EXITO);
    assert!(eventos(&out).iter().any(|v| v["tipo"] == "plan"));
    assert!(!e.ruta("copia").exists());
}

#[test]
fn verify_detecta_una_corrupcion() {
    let e = Entorno::nuevo();
    e.arbol("origen");
    esperar_codigo(
        &copyza(&[
            "cp",
            "--diarios",
            &e.diarios(),
            &e.s("origen"),
            &e.s("copia"),
        ]),
        EXITO,
    );
    esperar_codigo(&copyza(&["verify", &e.s("origen"), &e.s("copia")]), EXITO);

    // Un byte cambiado en medio del fichero grande.
    let grande = e.ruta("copia/sub/profunda/grande.bin");
    let mut datos = fs::read(&grande).expect("leer");
    datos[1_500_000] ^= 0xff;
    fs::write(&grande, &datos).expect("corromper");

    let out = copyza(&["verify", &e.s("origen"), &e.s("copia")]);
    esperar_codigo(&out, CON_ERRORES);
    assert!(texto(&out.stderr).contains("grande.bin"));

    let out = copyza(&["verify", "--json", &e.s("origen"), &e.s("copia")]);
    esperar_codigo(&out, CON_ERRORES);
    let errores: Vec<_> = eventos(&out)
        .into_iter()
        .filter(|v| v["tipo"] == "error")
        .collect();
    assert_eq!(errores.len(), 1);
    assert_eq!(errores[0]["error"]["tipo"], "verificacion_fallida");
}

#[test]
fn manifiesto_y_verify_con_manifiesto() {
    let e = Entorno::nuevo();
    e.arbol("origen");
    let m = e.s("copia.blake3");
    let out = copyza(&[
        "cp",
        "--manifiesto",
        &m,
        "--diarios",
        &e.diarios(),
        &e.s("origen"),
        &e.s("copia"),
    ]);
    esperar_codigo(&out, EXITO);
    let manifiesto = fs::read_to_string(&m).expect("manifiesto");
    assert_eq!(manifiesto.lines().count(), 4, "{manifiesto}");
    assert!(
        manifiesto.contains("  sub/profunda/grande.bin\n"),
        "{manifiesto}"
    );

    esperar_codigo(
        &copyza(&["verify", "--manifiesto", &m, &e.s("copia")]),
        EXITO,
    );
    e.escribir("copia/sub/otro.txt", b"otro contenidO");
    esperar_codigo(
        &copyza(&["verify", "--manifiesto", &m, &e.s("copia")]),
        CON_ERRORES,
    );

    // SHA-256, por la extensión.
    let m2 = e.s("copia2.sha256");
    esperar_codigo(
        &copyza(&[
            "cp",
            "--algoritmo",
            "sha256",
            "--manifiesto",
            &m2,
            "--diarios",
            &e.diarios(),
            &e.s("origen"),
            &e.s("copia2"),
        ]),
        EXITO,
    );
    esperar_codigo(
        &copyza(&["verify", "--manifiesto", &m2, &e.s("copia2")]),
        EXITO,
    );
}

/// Idénticos saltados y renombrados (mover en el mismo volumen) entran en el
/// manifiesto con la huella que da el motor.
#[test]
fn manifiesto_con_identicos_y_renombrados() {
    let e = Entorno::nuevo();
    e.arbol("origen");
    esperar_codigo(
        &copyza(&[
            "cp",
            "--diarios",
            &e.diarios(),
            &e.s("origen"),
            &e.s("copia/"),
        ]),
        EXITO,
    );
    // Segunda copia sobre la primera: todo idéntico.
    let m = e.s("identicos.blake3");
    let out = copyza(&[
        "cp",
        "--json",
        "--manifiesto",
        &m,
        "--diarios",
        &e.diarios(),
        &e.s("origen"),
        &e.s("copia"),
    ]);
    esperar_codigo(&out, EXITO);
    let identicos: Vec<_> = eventos(&out)
        .into_iter()
        .filter(|v| v["tipo"] == "conflicto_resuelto" && v["identicos"] == true)
        .collect();
    assert_eq!(identicos.len(), 4);
    assert!(
        identicos.iter().all(|v| v["huella"]
            .as_str()
            .is_some_and(|h| h.starts_with("blake3:"))),
        "{identicos:?}"
    );
    assert_eq!(
        fs::read_to_string(&m).expect("manifiesto").lines().count(),
        4
    );
    esperar_codigo(
        &copyza(&["verify", "--manifiesto", &m, &e.s("copia")]),
        EXITO,
    );

    // Mover en el mismo volumen: renombrados, con huella en el evento.
    let m2 = e.s("movido.blake3");
    let out = copyza(&[
        "mv",
        "--json",
        "--manifiesto",
        &m2,
        "--diarios",
        &e.diarios(),
        &e.s("copia/origen"),
        &e.s("movido"),
    ]);
    esperar_codigo(&out, EXITO);
    let renombrados: Vec<_> = eventos(&out)
        .into_iter()
        .filter(|v| v["tipo"] == "fichero_terminado" && v["accion"] == "renombrar")
        .collect();
    assert_eq!(renombrados.len(), 4);
    assert!(
        renombrados.iter().all(|v| v["huella"].is_string()),
        "{renombrados:?}"
    );
    assert_eq!(
        fs::read_to_string(&m2).expect("manifiesto").lines().count(),
        4
    );
    esperar_codigo(
        &copyza(&["verify", "--manifiesto", &m2, &e.s("movido")]),
        EXITO,
    );
}

#[test]
fn rutas_relativas() {
    let e = Entorno::nuevo();
    e.arbol("origen");
    let out = copyza_en(
        Some(&e.raiz),
        &["cp", "--diarios", "diarios", "origen", "copia/"],
    );
    esperar_codigo(&out, EXITO);
    assert_eq!(
        contenido(&e.ruta("origen")),
        contenido(&e.ruta("copia/origen"))
    );
}

/// Un fichero ilegible da un error con causa y sugerencia, el resto se copia y
/// el código es 1.
#[cfg(unix)]
#[test]
fn error_parcial_sale_con_1() {
    use std::os::unix::fs::PermissionsExt;
    let e = Entorno::nuevo();
    e.arbol("origen");
    let cerrado = e.ruta("origen/cerrado.txt");
    fs::write(&cerrado, b"secreto").expect("escribir");
    fs::set_permissions(&cerrado, fs::Permissions::from_mode(0o000)).expect("chmod");
    if fs::read(&cerrado).is_ok() {
        eprintln!("se omite: se ejecuta como root y puede leer cualquier fichero");
        return;
    }
    let out = copyza(&[
        "cp",
        "--diarios",
        &e.diarios(),
        &e.s("origen"),
        &e.s("copia"),
    ]);
    fs::set_permissions(&cerrado, fs::Permissions::from_mode(0o644)).expect("chmod");
    esperar_codigo(&out, CON_ERRORES);
    let err = texto(&out.stderr);
    assert!(err.contains("cerrado.txt"), "{err}");
    assert!(err.contains("→"), "sin sugerencia: {err}");
    assert_eq!(
        fs::read(e.ruta("copia/hola.txt")).expect("el resto se copia"),
        b"hola, mundo\n"
    );
}

/// Ctrl+C cancela de forma ordenada (código 3), la tarea aparece en `list` y
/// `resume` la termina.
#[cfg(unix)]
#[test]
fn ctrl_c_cancela_y_resume_termina() {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;

    let e = Entorno::nuevo();
    // Muchos ficheros pequeños: con un fsync por fichero, la copia dura lo
    // bastante para interrumpirla.
    for i in 0..5000 {
        e.escribir(
            &format!("origen/d{}/f{i}.txt", i % 50),
            format!("{i}").as_bytes(),
        );
    }
    let mut hijo = Command::new(env!("CARGO_BIN_EXE_copyza"))
        .args([
            "cp",
            "--json",
            "--diarios",
            &e.diarios(),
            &e.s("origen"),
            &e.s("copia"),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("lanzar");
    let mut lector = BufReader::new(hijo.stdout.take().expect("stdout"));
    let mut primera = String::new();
    lector.read_line(&mut primera).expect("leer inicio");
    assert!(primera.contains("\"tipo\":\"inicio\""), "{primera}");
    let estado = Command::new("kill")
        .args(["-INT", &hijo.id().to_string()])
        .status()
        .expect("kill");
    assert!(estado.success());
    let mut resto = String::new();
    for l in lector.lines() {
        resto.push_str(&l.expect("línea"));
        resto.push('\n');
    }
    let fin = hijo.wait_with_output().expect("esperar");
    assert_eq!(
        fin.status.code(),
        Some(3),
        "no se canceló (¿terminó antes de la señal?)\n{}",
        texto(&fin.stderr)
    );
    let ultima: serde_json::Value =
        serde_json::from_str(resto.lines().last().expect("fin")).expect("json");
    assert_eq!(ultima["tipo"], "fin");
    assert_eq!(ultima["resultado"], "cancelada");
    let id = ultima["id_tarea"].as_str().expect("id").to_owned();

    // `list` la muestra (también en JSON).
    let lista = copyza(&["list", "--diarios", &e.diarios()]);
    esperar_codigo(&lista, EXITO);
    assert!(
        texto(&lista.stdout).contains(&id),
        "{}",
        texto(&lista.stdout)
    );
    let lista = copyza(&["list", "--json", "--diarios", &e.diarios()]);
    let tareas = eventos(&lista);
    assert_eq!(tareas.len(), 1);
    assert_eq!(tareas[0]["id_tarea"], id.as_str());
    assert_eq!(tareas[0]["estado"], "cancelada");

    // `resume` con el principio del identificador.
    let out = copyza(&["resume", "--diarios", &e.diarios(), &id[..6]]);
    esperar_codigo(&out, EXITO);
    assert_eq!(contenido(&e.ruta("origen")), contenido(&e.ruta("copia")));
    sin_temporales(&e.ruta("copia"));
    let lista = copyza(&["list", "--diarios", &e.diarios()]);
    assert!(texto(&lista.stdout).contains("No hay tareas pendientes"));
}
