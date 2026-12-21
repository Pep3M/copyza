// SPDX-License-Identifier: GPL-3.0-or-later

//! Tests de `SistemaNativo` (§9.B): estado, listado, volumen, carpetas,
//! enlaces, renombrados con y sin reemplazo, borrados y metadatos.

#![allow(clippy::unwrap_used)] // Ayudantes de test fuera de `#[test]`.

mod comun;

use std::fs::{self, File, FileTimes};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use comun::{fichero, saltar};
use copyza_io::{
    ClaseError, OpcionesMetadatos, Reemplazo, SistemaFicheros, SistemaNativo, TipoEntrada,
};

fn sistema() -> SistemaNativo {
    SistemaNativo::nuevo()
}

#[test]
fn renombrar_sin_reemplazo_no_pisa() {
    let dir = tempfile::tempdir().unwrap();
    let de = dir.path().join("de");
    let a = dir.path().join("a");
    fs::write(&de, b"nuevo").unwrap();
    fs::write(&a, b"viejo").unwrap();
    let e = sistema().renombrar(&de, &a, Reemplazo::No).unwrap_err();
    assert_eq!(e.clase(), ClaseError::YaExiste, "{e}");
    assert_eq!(fs::read(&a).unwrap(), b"viejo", "el destino sigue intacto");
    assert_eq!(fs::read(&de).unwrap(), b"nuevo", "el origen sigue ahí");

    let libre = dir.path().join("libre");
    sistema().renombrar(&de, &libre, Reemplazo::No).unwrap();
    assert!(!de.exists());
    assert_eq!(fs::read(&libre).unwrap(), b"nuevo");
}

#[test]
fn renombrar_reemplazando_sustituye_aunque_sea_de_solo_lectura() {
    let dir = tempfile::tempdir().unwrap();
    let de = dir.path().join("de");
    let a = dir.path().join("a");
    fs::write(&de, b"nuevo").unwrap();
    fs::write(&a, b"viejo").unwrap();
    let mut permisos = fs::metadata(&a).unwrap().permissions();
    permisos.set_readonly(true);
    fs::set_permissions(&a, permisos).unwrap();
    sistema().renombrar(&de, &a, Reemplazo::Si).unwrap();
    assert!(!de.exists());
    assert_eq!(fs::read(&a).unwrap(), b"nuevo");
}

#[test]
fn estado_y_listar() {
    let dir = tempfile::tempdir().unwrap();
    let s = sistema();
    fichero(&dir.path().join("fichero"), 1234, 1);
    s.crear_carpeta(&dir.path().join("carpeta")).unwrap();
    let hay_enlace = s
        .crear_enlace(Path::new("fichero"), &dir.path().join("enlace"), false)
        .map_err(|e| saltar(&format!("sin enlaces simbólicos: {e}")))
        .is_ok();

    let e = s.estado(&dir.path().join("fichero")).unwrap();
    assert_eq!(e.tipo, TipoEntrada::Fichero);
    assert_eq!(e.tamano, 1234);
    assert!(e.modificado.is_some());
    assert!(!e.solo_lectura);
    let c = s.estado(&dir.path().join("carpeta")).unwrap();
    assert_eq!(c.tipo, TipoEntrada::Carpeta);
    assert_eq!(c.tamano, 0);
    assert_eq!(c.volumen, e.volumen);
    assert_ne!(c.id_fichero, e.id_fichero);

    let mut lista = s.listar(dir.path()).unwrap();
    lista.sort_by(|a, b| a.nombre.cmp(&b.nombre));
    let nombres: Vec<_> = lista
        .iter()
        .map(|e| e.nombre.to_string_lossy().into_owned())
        .collect();
    let mut esperados = vec!["carpeta", "fichero"];
    if hay_enlace {
        esperados = vec!["carpeta", "enlace", "fichero"];
    }
    assert_eq!(nombres, esperados);
    let f = lista.iter().find(|e| e.nombre == "fichero").unwrap();
    assert_eq!(f.estado.tipo, TipoEntrada::Fichero);
    assert_eq!(f.estado.tamano, 1234);
    assert_eq!(f.estado.volumen, e.volumen);
    assert_eq!(
        f.estado.id_fichero, e.id_fichero,
        "el listado y estado dan el mismo id"
    );
    if hay_enlace {
        let enlace = lista.iter().find(|e| e.nombre == "enlace").unwrap();
        assert_eq!(enlace.estado.tipo, TipoEntrada::Enlace);
        assert_eq!(
            s.estado(&dir.path().join("enlace")).unwrap().tipo,
            TipoEntrada::Enlace
        );
        assert_eq!(
            s.leer_enlace(&dir.path().join("enlace")).unwrap(),
            Path::new("fichero")
        );
    }

    let e = s.estado(&dir.path().join("no-existe")).unwrap_err();
    assert_eq!(e.clase(), ClaseError::NoExiste);
}

#[test]
fn carpetas_y_borrados() {
    let dir = tempfile::tempdir().unwrap();
    let s = sistema();
    let carpeta = dir.path().join("c");
    s.crear_carpeta(&carpeta).unwrap();
    s.crear_carpeta(&carpeta).unwrap();
    let f = carpeta.join("f");
    fs::write(&f, b"x").unwrap();
    assert!(s.crear_carpeta(&f).is_err(), "un fichero no es una carpeta");
    assert!(s.borrar_carpeta_vacia(&carpeta).is_err(), "no está vacía");
    s.sincronizar_carpeta(&carpeta).unwrap();
    s.borrar_fichero(&f).unwrap();
    assert_eq!(
        s.borrar_fichero(&f).unwrap_err().clase(),
        ClaseError::NoExiste
    );
    s.borrar_carpeta_vacia(&carpeta).unwrap();
    assert!(!carpeta.exists());
}

/// El `rmdir` de macOS borra una carpeta en la que solo hay ficheros «._*»
/// (y los ficheros con ella). `borrar_carpeta_vacia` no puede.
#[test]
fn borrar_carpeta_vacia_no_borra_ficheros_appledouble() {
    let dir = tempfile::tempdir().unwrap();
    let s = sistema();
    let carpeta = dir.path().join("c");
    s.crear_carpeta(&carpeta).unwrap();
    fs::write(carpeta.join("._x"), b"del usuario").unwrap();
    fs::write(carpeta.join("._y"), b"").unwrap();
    assert!(s.borrar_carpeta_vacia(&carpeta).is_err(), "no está vacía");
    assert_eq!(fs::read(carpeta.join("._x")).unwrap(), b"del usuario");
    assert!(carpeta.join("._y").exists());
}

#[test]
fn borrar_un_fichero_de_solo_lectura() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("f");
    fs::write(&f, b"x").unwrap();
    let mut permisos = fs::metadata(&f).unwrap().permissions();
    permisos.set_readonly(true);
    fs::set_permissions(&f, permisos).unwrap();
    sistema().borrar_fichero(&f).unwrap();
    assert!(!f.exists());
}

#[test]
fn volumen_del_directorio_temporal() {
    let dir = tempfile::tempdir().unwrap();
    let s = sistema();
    let v = s.volumen(dir.path()).unwrap();
    assert!(v.total > 0, "{v:?}");
    assert!(v.libre <= v.total);
    assert!(v.alineacion_directa.is_power_of_two(), "{v:?}");
    assert!(v.reglas.max_nombre > 0);
    assert!(!v.solo_lectura);
    assert_eq!(v.id, s.estado(dir.path()).unwrap().volumen);
    eprintln!("volumen del TMPDIR: {:?}", v.tipo);
}

fn fecha(segundos: u64, nanos: u32) -> SystemTime {
    UNIX_EPOCH + Duration::new(segundos, nanos)
}

#[test]
fn metadatos_fechas_y_permisos() {
    let dir = tempfile::tempdir().unwrap();
    let origen = dir.path().join("origen");
    let destino = dir.path().join("destino");
    fichero(&origen, 100, 1);
    fichero(&destino, 100, 1);
    // ns en Unix; múltiplo de 100 ns en Windows.
    let modificado = fecha(1_600_000_000, 123_456_700);
    let accedido = fecha(1_650_000_000, 987_654_300);
    let creado = fecha(1_500_000_000, 500_000_000);
    {
        let f = File::options().write(true).open(&origen).unwrap();
        #[allow(unused_mut)]
        let mut tiempos = FileTimes::new()
            .set_modified(modificado)
            .set_accessed(accedido);
        #[cfg(windows)]
        {
            use std::os::windows::fs::FileTimesExt;
            tiempos = tiempos.set_created(creado);
        }
        #[cfg(target_os = "macos")]
        {
            use std::os::macos::fs::FileTimesExt;
            tiempos = tiempos.set_created(creado);
        }
        f.set_times(tiempos).unwrap();
    }
    poner_permisos(&origen);

    let informe = sistema()
        .copiar_metadatos(&origen, &destino, &OpcionesMetadatos::default())
        .unwrap();
    assert!(informe.fallos.is_empty(), "{:?}", informe.fallos);
    let m = fs::metadata(&destino).unwrap();
    assert_eq!(m.modified().unwrap(), modificado);
    assert_eq!(m.accessed().unwrap(), accedido);
    if cfg!(any(windows, target_os = "macos")) {
        assert_eq!(m.created().unwrap(), creado);
    }
    comprobar_permisos(&destino);
    quitar_solo_lectura(&origen);
    quitar_solo_lectura(&destino);
}

#[cfg(unix)]
fn poner_permisos(ruta: &Path) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(ruta, fs::Permissions::from_mode(0o751)).unwrap();
}

#[cfg(unix)]
fn comprobar_permisos(ruta: &Path) {
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        fs::metadata(ruta).unwrap().permissions().mode() & 0o7777,
        0o751
    );
}

#[cfg(windows)]
fn atributos(ruta: &Path) -> u32 {
    use std::os::windows::fs::MetadataExt;
    fs::metadata(ruta).unwrap().file_attributes()
}

#[cfg(windows)]
fn fijar_atributos(ruta: &Path, atributos: u32) {
    use std::os::windows::ffi::OsStrExt;
    let w: Vec<u16> = ruta.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: cadena terminada en nulo.
    let ok = unsafe {
        windows_sys::Win32::Storage::FileSystem::SetFileAttributesW(w.as_ptr(), atributos)
    };
    assert_ne!(ok, 0);
}

#[cfg(windows)]
fn poner_permisos(ruta: &Path) {
    use windows_sys::Win32::Storage::FileSystem as sf;
    fijar_atributos(
        ruta,
        sf::FILE_ATTRIBUTE_READONLY | sf::FILE_ATTRIBUTE_HIDDEN,
    );
}

#[cfg(windows)]
fn comprobar_permisos(ruta: &Path) {
    use windows_sys::Win32::Storage::FileSystem as sf;
    let a = atributos(ruta);
    assert_ne!(a & sf::FILE_ATTRIBUTE_READONLY, 0, "solo lectura");
    assert_ne!(a & sf::FILE_ATTRIBUTE_HIDDEN, 0, "oculto");
}

fn quitar_solo_lectura(ruta: &Path) {
    let mut permisos = fs::metadata(ruta).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    permisos.set_readonly(false);
    fs::set_permissions(ruta, permisos).unwrap();
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn metadatos_xattr_de_usuario() {
    use rustix::fs::XattrFlags;
    let dir = tempfile::tempdir().unwrap();
    let origen = dir.path().join("origen");
    let destino = dir.path().join("destino");
    fichero(&origen, 10, 1);
    fichero(&destino, 10, 1);
    let nombre = if cfg!(target_os = "linux") {
        "user.copyza.prueba"
    } else {
        "com.copyza.prueba"
    };
    if let Err(e) = rustix::fs::setxattr(&origen, nombre, b"valor", XattrFlags::empty()) {
        saltar(&format!("el TMPDIR no admite xattrs de usuario: {e}"));
        return;
    }
    let informe = sistema()
        .copiar_metadatos(&origen, &destino, &OpcionesMetadatos::default())
        .unwrap();
    assert!(informe.fallos.is_empty(), "{:?}", informe.fallos);
    let mut valor = [0u8; 64];
    let n = rustix::fs::getxattr(&destino, nombre, &mut valor[..]).unwrap();
    assert_eq!(&valor[..n], b"valor");
}

#[cfg(windows)]
#[test]
fn metadatos_flujo_alternativo() {
    let dir = tempfile::tempdir().unwrap();
    let origen = dir.path().join("origen");
    let destino = dir.path().join("destino");
    fichero(&origen, 10, 1);
    fichero(&destino, 10, 1);
    let con = |p: &Path| {
        let mut s = p.as_os_str().to_os_string();
        s.push(":copyza");
        std::path::PathBuf::from(s)
    };
    fs::write(con(&origen), b"flujo secreto").unwrap();
    let informe = sistema()
        .copiar_metadatos(&origen, &destino, &OpcionesMetadatos::default())
        .unwrap();
    assert!(informe.fallos.is_empty(), "{:?}", informe.fallos);
    assert_eq!(fs::read(con(&destino)).unwrap(), b"flujo secreto");
}

/// Salida de `icacls` para una ruta (la DACL, con `(I)` en las entradas
/// heredadas).
#[cfg(windows)]
fn icacls(ruta: &Path, args: &[&str]) -> String {
    let salida = std::process::Command::new("icacls")
        .arg(ruta)
        .args(args)
        .output()
        .unwrap();
    assert!(salida.status.success(), "icacls {args:?}: {salida:?}");
    String::from_utf8_lossy(&salida.stdout).into_owned()
}

/// Una entrada propia de la DACL del origen (no heredada) llega al destino.
#[cfg(windows)]
#[test]
fn metadatos_acl_con_entrada_propia() {
    let dir = tempfile::tempdir().unwrap();
    let origen = dir.path().join("origen");
    let destino = dir.path().join("destino");
    fichero(&origen, 10, 1);
    fichero(&destino, 10, 1);
    // Todos (S-1-1-0) con lectura, explícita.
    icacls(&origen, &["/grant", "*S-1-1-0:(R)"]);
    let propia = |texto: &str| {
        texto
            .lines()
            .any(|l| l.contains(":(R)") && !l.contains("(I)"))
    };
    assert!(propia(&icacls(&origen, &[])));
    assert!(!propia(&icacls(&destino, &[])));
    let solo_acl = OpcionesMetadatos {
        fechas: false,
        permisos: false,
        propietario: false,
        xattrs: false,
        acl: true,
        flujos_alternativos: false,
    };
    let informe = sistema()
        .copiar_metadatos(&origen, &destino, &solo_acl)
        .unwrap();
    assert!(informe.fallos.is_empty(), "{:?}", informe.fallos);
    let texto = icacls(&destino, &[]);
    assert!(propia(&texto), "{texto}");
}

/// Con una DACL solo heredada en el origen, el destino se queda con la que
/// hereda de su carpeta (la misma que tenía), sin errores.
#[cfg(windows)]
#[test]
fn metadatos_acl_solo_heredada() {
    let dir = tempfile::tempdir().unwrap();
    let origen = dir.path().join("origen");
    let destino = dir.path().join("destino");
    fichero(&origen, 10, 1);
    fichero(&destino, 10, 1);
    let antes = icacls(&destino, &[]);
    let informe = sistema()
        .copiar_metadatos(&origen, &destino, &OpcionesMetadatos::default())
        .unwrap();
    assert!(informe.fallos.is_empty(), "{:?}", informe.fallos);
    assert_eq!(icacls(&destino, &[]), antes);
}

/// En Windows nunca es `No` en un disco local: `Completa` si se puede
/// vaciar el volumen (administrador) y, si no, de uno en uno.
#[cfg(windows)]
#[test]
fn sincronizacion_de_volumen_en_windows() {
    use copyza_io::SincronizacionVolumen;
    let dir = tempfile::tempdir().unwrap();
    let s = sistema();
    match s.sincronizacion_volumen(dir.path()) {
        SincronizacionVolumen::Completa => s.sincronizar_volumen(dir.path()).unwrap(),
        SincronizacionVolumen::FicheroEnSerie => {
            assert!(s.sincronizar_volumen(dir.path()).is_err());
        }
        otro => panic!("{otro:?}"),
    }
}

/// Renombrar sin esperar: renombra, no pisa sin reemplazo y sí con él.
#[cfg(windows)]
#[test]
fn renombrar_sin_esperar_en_windows() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b, c) = (
        dir.path().join("a"),
        dir.path().join("b"),
        dir.path().join("c"),
    );
    fs::write(&a, b"a").unwrap();
    fs::write(&c, b"c").unwrap();
    let s = sistema();
    assert!(s.renombrar_sin_esperar(&a, &b, Reemplazo::No).unwrap());
    assert!(!a.exists());
    assert_eq!(fs::read(&b).unwrap(), b"a");
    let e = s.renombrar_sin_esperar(&c, &b, Reemplazo::No).unwrap_err();
    assert_eq!(e.clase(), ClaseError::YaExiste);
    assert!(s.renombrar_sin_esperar(&c, &b, Reemplazo::Si).unwrap());
    assert_eq!(fs::read(&b).unwrap(), b"c");
}

/// Fija las fechas de un enlace simbólico (no las de su objetivo).
#[cfg(unix)]
fn fechas_de_enlace(enlace: &Path, cuando: SystemTime) {
    use rustix::fs::{AtFlags, CWD, Timespec, Timestamps};
    let d = cuando.duration_since(UNIX_EPOCH).unwrap();
    let ts = Timespec {
        tv_sec: d.as_secs() as _,
        tv_nsec: d.subsec_nanos() as _,
    };
    let fechas = Timestamps {
        last_access: ts,
        last_modification: ts,
    };
    rustix::fs::utimensat(CWD, enlace, &fechas, AtFlags::SYMLINK_NOFOLLOW).unwrap();
}

#[cfg(windows)]
fn fechas_de_enlace(enlace: &Path, cuando: SystemTime) {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem as sf;
    let f = File::options()
        .access_mode(sf::FILE_WRITE_ATTRIBUTES)
        .custom_flags(sf::FILE_FLAG_OPEN_REPARSE_POINT | sf::FILE_FLAG_BACKUP_SEMANTICS)
        .open(enlace)
        .unwrap();
    f.set_times(FileTimes::new().set_modified(cuando).set_accessed(cuando))
        .unwrap();
}

#[test]
fn metadatos_de_un_enlace_son_los_del_enlace() {
    let dir = tempfile::tempdir().unwrap();
    let s = sistema();
    let objetivo = dir.path().join("objetivo");
    fichero(&objetivo, 10, 1);
    let enlace_origen = dir.path().join("enlace-origen");
    let enlace_destino = dir.path().join("enlace-destino");
    if let Err(e) = s.crear_enlace(Path::new("objetivo"), &enlace_origen, false) {
        assert_eq!(e.clase(), ClaseError::SinPermiso, "{e}");
        saltar(&format!("sin permiso para crear enlaces simbólicos: {e}"));
        return;
    }
    s.crear_enlace(Path::new("objetivo"), &enlace_destino, false)
        .unwrap();
    let fecha_objetivo = fs::metadata(&objetivo).unwrap().modified().unwrap();
    let cuando = fecha(1_400_000_000, 100);
    fechas_de_enlace(&enlace_origen, cuando);

    let informe = s
        .copiar_metadatos(
            &enlace_origen,
            &enlace_destino,
            &OpcionesMetadatos::default(),
        )
        .unwrap();
    assert!(
        informe
            .fallos
            .iter()
            .all(|(parte, _)| *parte != copyza_io::ParteMetadatos::Fechas),
        "{:?}",
        informe.fallos
    );
    let m = fs::symlink_metadata(&enlace_destino).unwrap();
    assert!(m.file_type().is_symlink());
    assert_eq!(m.modified().unwrap(), cuando, "fechas del enlace");
    assert_eq!(
        fs::metadata(&objetivo).unwrap().modified().unwrap(),
        fecha_objetivo,
        "el objetivo no se toca"
    );
}

#[test]
fn metadatos_de_una_carpeta() {
    let dir = tempfile::tempdir().unwrap();
    let s = sistema();
    let origen = dir.path().join("o");
    let destino = dir.path().join("d");
    s.crear_carpeta(&origen).unwrap();
    s.crear_carpeta(&destino).unwrap();
    let cuando = fecha(1_300_000_000, 0);
    let ruta_o = origen.clone();
    // En Windows hace falta FILE_FLAG_BACKUP_SEMANTICS para abrir una carpeta.
    #[cfg(windows)]
    let f = {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem as sf;
        File::options()
            .access_mode(sf::FILE_WRITE_ATTRIBUTES)
            .custom_flags(sf::FILE_FLAG_BACKUP_SEMANTICS)
            .open(&ruta_o)
            .unwrap()
    };
    #[cfg(unix)]
    let f = File::open(&ruta_o).unwrap();
    f.set_times(FileTimes::new().set_modified(cuando).set_accessed(cuando))
        .unwrap();
    drop(f);
    let informe = s
        .copiar_metadatos(&origen, &destino, &OpcionesMetadatos::default())
        .unwrap();
    assert!(informe.fallos.is_empty(), "{:?}", informe.fallos);
    assert_eq!(fs::metadata(&destino).unwrap().modified().unwrap(), cuando);
}

#[test]
fn metadatos_de_un_origen_que_no_existe() {
    let dir = tempfile::tempdir().unwrap();
    let e = sistema()
        .copiar_metadatos(
            &dir.path().join("no"),
            &dir.path().join("tampoco"),
            &OpcionesMetadatos::default(),
        )
        .unwrap_err();
    assert_eq!(e.clase(), ClaseError::NoExiste);
}

/// Un enlace a una carpeta no es una carpeta: `crear_carpeta` no lo acepta
/// como «ya existe» (escribir dentro sería escribir donde apunta).
#[cfg(unix)]
#[test]
fn crear_carpeta_no_acepta_un_enlace_a_carpeta() {
    let dir = tempfile::tempdir().unwrap();
    let ajena = dir.path().join("ajena");
    fs::create_dir(&ajena).unwrap();
    let enlace = dir.path().join("enlace");
    std::os::unix::fs::symlink(&ajena, &enlace).unwrap();
    let e = sistema().crear_carpeta(&enlace).unwrap_err();
    assert_eq!(e.clase(), ClaseError::YaExiste, "{e}");
    // Una carpeta de verdad que ya existe, sí.
    sistema().crear_carpeta(&ajena).unwrap();
}
