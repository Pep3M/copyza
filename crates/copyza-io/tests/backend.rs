// SPDX-License-Identifier: GPL-3.0-or-later

//! Tests de `BackendBloqueante` (§9.B): flujo, huecos, clonado y degradación,
//! cancelación, origen cambiante y lectura sin caché. Los que dependen del
//! sistema de ficheros del `TMPDIR` se adaptan o se saltan, nunca fallan por
//! el entorno. Para probar el clonado en Linux: `TMPDIR=/ruta/en/btrfs`.

#![allow(clippy::unwrap_used)] // Ayudantes de test fuera de `#[test]`.

mod comun;

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use comun::{Registro, Suceso, datos, fichero, saltar};
use copyza_io::{
    Backend, BackendBloqueante, ClaseError, ErrorIo, Estrategia, IdTrabajo, Lectura, PoolDeBuffers,
    SistemaFicheros, SistemaNativo, Soporte, TipoSistemaFicheros, Trabajo, Via,
};

const MIB: u64 = 1 << 20;

fn trabajo(origen: &Path, destino: &Path, tamano: u64, estrategia: Estrategia) -> Trabajo {
    Trabajo {
        id: IdTrabajo(1),
        origen: origen.to_path_buf(),
        destino: destino.to_path_buf(),
        tamano,
        estrategia,
        entregar_datos: true,
        sincronizar: true,
        conservar_huecos: true,
        escritura_suave: false,
        metadatos: None,
    }
}

const FLUJO: Estrategia = Estrategia::Flujo { directo: false };

fn copiar(t: Trabajo, obs: &mut Registro) -> Result<copyza_io::Hecho, ErrorIo> {
    let id = t.id;
    BackendBloqueante::nuevo().copiar_lote(&[t], &mut PoolDeBuffers::default(), obs);
    obs.resultado(id)
}

fn tipo_de(ruta: &Path) -> TipoSistemaFicheros {
    SistemaNativo::nuevo()
        .volumen(ruta)
        .expect("volumen del directorio temporal")
        .tipo
}

#[test]
fn flujo_copia_todos_los_tamanos() {
    let dir = tempfile::tempdir().unwrap();
    let tamanos = [0usize, 1, 4095, 1 << 20, (1 << 20) + 1, 10 << 20];
    for (i, &tamano) in tamanos.iter().enumerate() {
        let origen = dir.path().join(format!("origen-{i}"));
        let destino = dir.path().join(format!("destino-{i}.tmp"));
        let contenido = fichero(&origen, tamano, i as u64 + 7);
        let mut obs = Registro::con_contenido();
        let hecho = copiar(trabajo(&origen, &destino, tamano as u64, FLUJO), &mut obs)
            .unwrap_or_else(|e| panic!("copia de {tamano} B: {e}"));
        assert_eq!(hecho.via, Via::Flujo);
        assert_eq!(hecho.bytes, tamano as u64);
        assert!(hecho.datos_entregados);
        assert!(hecho.sincronizado);
        assert_eq!(fs::read(&destino).unwrap(), contenido, "{tamano} B");
        let id = IdTrabajo(1);
        assert_eq!(obs.cubierto(id), tamano as u64);
        if tamano > 0 {
            assert_eq!(
                obs.contenido[&id], contenido,
                "datos del observador, {tamano} B"
            );
            assert!(
                obs.sucesos[&id]
                    .iter()
                    .all(|s| matches!(s, Suceso::Trozo(..))),
                "un fichero sin huecos solo da trozos"
            );
        }
    }
}

#[test]
fn flujo_sustituye_un_temporal_viejo_de_solo_lectura() {
    let dir = tempfile::tempdir().unwrap();
    let origen = dir.path().join("origen");
    let destino = dir.path().join("destino.tmp");
    let contenido = fichero(&origen, 5000, 3);
    fs::write(&destino, b"resto de un corte").unwrap();
    let mut permisos = fs::metadata(&destino).unwrap().permissions();
    permisos.set_readonly(true);
    fs::set_permissions(&destino, permisos).unwrap();
    let mut obs = Registro::default();
    copiar(trabajo(&origen, &destino, 5000, FLUJO), &mut obs).unwrap();
    assert_eq!(fs::read(&destino).unwrap(), contenido);
}

#[test]
fn lote_de_varios_termina_cada_uno_una_vez() {
    let dir = tempfile::tempdir().unwrap();
    let mut lote = Vec::new();
    let mut esperado = Vec::new();
    for i in 0..5u64 {
        let origen = dir.path().join(format!("o{i}"));
        let destino = dir.path().join(format!("d{i}.tmp"));
        let tamano = 1000 * i as usize;
        esperado.push((destino.clone(), fichero(&origen, tamano, i)));
        let mut t = trabajo(&origen, &destino, tamano as u64, FLUJO);
        t.id = IdTrabajo(i);
        lote.push(t);
    }
    // Uno que no existe: falla solo él.
    let mut roto = trabajo(
        &dir.path().join("no-existe"),
        &dir.path().join("roto.tmp"),
        10,
        FLUJO,
    );
    roto.id = IdTrabajo(99);
    lote.push(roto);
    let mut obs = Registro::default();
    BackendBloqueante::nuevo().copiar_lote(&lote, &mut PoolDeBuffers::default(), &mut obs);
    for (i, (destino, contenido)) in esperado.iter().enumerate() {
        obs.resultado(IdTrabajo(i as u64)).unwrap();
        assert_eq!(&fs::read(destino).unwrap(), contenido);
    }
    let e = obs.resultado(IdTrabajo(99)).unwrap_err();
    assert_eq!(e.clase(), ClaseError::NoExiste);
    assert!(!dir.path().join("roto.tmp").exists());
}

/// Bytes asignados en el disco (no el tamaño lógico).
#[cfg(unix)]
fn asignado(ruta: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(ruta).unwrap().blocks() * 512
}

#[cfg(windows)]
fn asignado(ruta: &Path) -> u64 {
    use std::os::windows::ffi::OsStrExt;
    let w: Vec<u16> = ruta.as_os_str().encode_wide().chain([0]).collect();
    let mut alto = 0u32;
    // SAFETY: cadena terminada en nulo y puntero válido.
    let bajo = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetCompressedFileSizeW(w.as_ptr(), &mut alto)
    };
    (u64::from(alto) << 32) | u64::from(bajo)
}

#[cfg(windows)]
fn marcar_disperso(f: &File) {
    use std::os::windows::io::AsRawHandle;
    let mut devueltos = 0u32;
    // SAFETY: handle válido; FSCTL_SET_SPARSE admite entrada y salida nulas.
    let ok = unsafe {
        windows_sys::Win32::System::IO::DeviceIoControl(
            f.as_raw_handle(),
            windows_sys::Win32::System::Ioctl::FSCTL_SET_SPARSE,
            std::ptr::null(),
            0,
            std::ptr::null_mut(),
            0,
            &mut devueltos,
            std::ptr::null_mut(),
        )
    };
    assert_ne!(ok, 0, "FSCTL_SET_SPARSE");
}

#[cfg(not(windows))]
fn marcar_disperso(_: &File) {}

fn escribir_en(f: &File, datos: &[u8], desplazamiento: u64) {
    #[cfg(unix)]
    std::os::unix::fs::FileExt::write_all_at(f, datos, desplazamiento).unwrap();
    #[cfg(windows)]
    {
        let mut hecho = 0;
        while hecho < datos.len() {
            hecho += std::os::windows::fs::FileExt::seek_write(
                f,
                &datos[hecho..],
                desplazamiento + hecho as u64,
            )
            .unwrap();
        }
    }
}

#[test]
fn fichero_disperso_sigue_disperso() {
    let dir = tempfile::tempdir().unwrap();
    let origen = dir.path().join("disperso");
    let destino = dir.path().join("disperso.tmp");
    let tamano = 1024 * MIB;
    let trozos = [
        (100 * MIB, datos(MIB as usize, 1)),
        (700 * MIB, datos(MIB as usize, 2)),
    ];
    {
        let f = File::create(&origen).unwrap();
        marcar_disperso(&f);
        f.set_len(tamano).unwrap();
        for (desplazamiento, d) in &trozos {
            escribir_en(&f, d, *desplazamiento);
        }
        f.sync_all().unwrap();
    }
    if asignado(&origen) > 64 * MIB {
        saltar("el sistema de ficheros del TMPDIR no crea ficheros dispersos");
        return;
    }
    let mut obs = Registro::default();
    let hecho = copiar(trabajo(&origen, &destino, tamano, FLUJO), &mut obs).unwrap();
    assert!(hecho.datos_entregados);
    let id = IdTrabajo(1);
    assert_eq!(
        obs.cubierto(id),
        tamano,
        "trozos y huecos cubren todo el fichero"
    );
    let sucesos = &obs.sucesos[&id];
    let leido: u64 = sucesos
        .iter()
        .map(|s| match s {
            Suceso::Trozo(_, n) => *n,
            Suceso::Hueco(..) => 0,
        })
        .sum();
    assert!(
        sucesos.iter().any(|s| matches!(s, Suceso::Hueco(..))),
        "el observador recibe los huecos"
    );
    assert!(
        leido < 64 * MIB,
        "solo se leen las regiones con datos ({leido} B)"
    );
    assert!(
        asignado(&destino) < 64 * MIB,
        "el destino sigue disperso ({} B asignados)",
        asignado(&destino)
    );
    assert_eq!(fs::metadata(&destino).unwrap().len(), tamano);
    let copia = File::open(&destino).unwrap();
    for (desplazamiento, d) in &trozos {
        let mut leido = vec![0u8; d.len()];
        leer_exacto(&copia, &mut leido, *desplazamiento);
        assert_eq!(&leido, d, "datos en {desplazamiento}");
    }
    let mut ceros = vec![1u8; 4096];
    leer_exacto(&copia, &mut ceros, 400 * MIB);
    assert!(
        ceros.iter().all(|b| *b == 0),
        "los huecos se leen como ceros"
    );
}

fn leer_exacto(f: &File, buffer: &mut [u8], desplazamiento: u64) {
    #[cfg(unix)]
    std::os::unix::fs::FileExt::read_exact_at(f, buffer, desplazamiento).unwrap();
    #[cfg(windows)]
    {
        let mut hecho = 0;
        while hecho < buffer.len() {
            let n = std::os::windows::fs::FileExt::seek_read(
                f,
                &mut buffer[hecho..],
                desplazamiento + hecho as u64,
            )
            .unwrap();
            assert!(n > 0);
            hecho += n;
        }
    }
}

#[test]
fn clonar_o_degradar_a_flujo() {
    let dir = tempfile::tempdir().unwrap();
    let origen = dir.path().join("origen");
    let destino = dir.path().join("destino.tmp");
    let tamano = 3 * MIB as usize + 5;
    let contenido = fichero(&origen, tamano, 11);
    let mut obs = Registro::con_contenido();
    let hecho = copiar(
        trabajo(&origen, &destino, tamano as u64, Estrategia::Clonar),
        &mut obs,
    )
    .unwrap();
    assert_eq!(fs::read(&destino).unwrap(), contenido);
    let tipo = tipo_de(dir.path());
    match tipo {
        TipoSistemaFicheros::Btrfs | TipoSistemaFicheros::Apfs => {
            assert_eq!(hecho.via, Via::Clonado, "{tipo:?} clona");
            assert!(!hecho.datos_entregados);
        }
        TipoSistemaFicheros::Ext4
        | TipoSistemaFicheros::Tmpfs
        | TipoSistemaFicheros::Ntfs
        | TipoSistemaFicheros::Hfs => {
            assert_eq!(hecho.via, Via::Flujo, "{tipo:?} no clona: degrada a flujo");
            assert!(hecho.datos_entregados);
            assert_eq!(obs.contenido[&IdTrabajo(1)], contenido);
        }
        otro => saltar(&format!(
            "{otro:?}: el clonado depende del sistema ({:?})",
            hecho.via
        )),
    }
}

#[test]
fn clonar_sobre_un_temporal_existente() {
    let dir = tempfile::tempdir().unwrap();
    let origen = dir.path().join("origen");
    let destino = dir.path().join("destino.tmp");
    let contenido = fichero(&origen, 70_000, 5);
    fs::write(&destino, datos(200_000, 9)).unwrap();
    let mut obs = Registro::default();
    copiar(
        trabajo(&origen, &destino, 70_000, Estrategia::Clonar),
        &mut obs,
    )
    .unwrap();
    assert_eq!(fs::read(&destino).unwrap(), contenido);
}

#[test]
fn en_nucleo_o_degradar_a_flujo() {
    let dir = tempfile::tempdir().unwrap();
    let origen = dir.path().join("origen");
    let destino = dir.path().join("destino.tmp");
    let tamano = 2 * MIB as usize + 77;
    let contenido = fichero(&origen, tamano, 13);
    let mut obs = Registro::con_contenido();
    let hecho = copiar(
        trabajo(&origen, &destino, tamano as u64, Estrategia::EnNucleo),
        &mut obs,
    )
    .unwrap();
    assert_eq!(fs::read(&destino).unwrap(), contenido);
    match hecho.via {
        Via::EnNucleo => assert!(!hecho.datos_entregados),
        Via::Flujo => {
            assert!(hecho.datos_entregados);
            assert_eq!(obs.contenido[&IdTrabajo(1)], contenido);
        }
        otra => panic!("vía inesperada: {otra:?}"),
    }
}

#[test]
fn cancelar_a_mitad_borra_el_temporal() {
    let dir = tempfile::tempdir().unwrap();
    let origen = dir.path().join("origen");
    let destino = dir.path().join("destino.tmp");
    fichero(&origen, 10 * MIB as usize, 17);
    let mut obs = Registro::default();
    obs.cancelar_tras = Some(2);
    let e = copiar(trabajo(&origen, &destino, 10 * MIB, FLUJO), &mut obs).unwrap_err();
    assert!(matches!(e, ErrorIo::Cancelado), "{e}");
    assert_eq!(e.clase(), ClaseError::Cancelado);
    assert!(!destino.exists(), "no queda temporal");
}

#[test]
fn origen_que_crece_durante_la_copia() {
    let dir = tempfile::tempdir().unwrap();
    let origen = dir.path().join("origen");
    let destino = dir.path().join("destino.tmp");
    fichero(&origen, 4 * MIB as usize, 19);
    let ruta: PathBuf = origen.clone();
    let mut obs = Registro::default();
    // Otro escritor añade datos mientras se copia (en cuanto llega el primer
    // trozo, para que el test sea determinista).
    obs.al_recibir = Some(Box::new(move |desplazamiento| {
        if desplazamiento == 0 {
            let mut f = OpenOptions::new().append(true).open(&ruta).unwrap();
            f.write_all(b"mas datos").unwrap();
        }
    }));
    let e = copiar(trabajo(&origen, &destino, 4 * MIB, FLUJO), &mut obs).unwrap_err();
    assert!(matches!(e, ErrorIo::OrigenCambiado { .. }), "{e}");
    assert_eq!(e.clase(), ClaseError::OrigenCambiado);
    assert!(!destino.exists(), "no queda temporal");
}

#[test]
fn origen_con_otro_tamano_que_el_escaneo() {
    let dir = tempfile::tempdir().unwrap();
    let origen = dir.path().join("origen");
    let destino = dir.path().join("destino.tmp");
    fichero(&origen, 1000, 23);
    let mut obs = Registro::default();
    let e = copiar(trabajo(&origen, &destino, 999, FLUJO), &mut obs).unwrap_err();
    assert_eq!(e.clase(), ClaseError::OrigenCambiado);
}

fn leer(ruta: &Path, tamano: u64, sin_cache: bool) -> (copyza_io::Hecho, Vec<u8>) {
    let mut obs = Registro::con_contenido();
    let lectura = Lectura {
        id: IdTrabajo(7),
        ruta: ruta.to_path_buf(),
        tamano,
        sin_cache,
    };
    BackendBloqueante::nuevo().leer_lote(&[lectura], &mut PoolDeBuffers::default(), &mut obs);
    let hecho = obs.resultado(IdTrabajo(7)).unwrap();
    assert_eq!(obs.cubierto(IdTrabajo(7)), tamano);
    (
        hecho,
        obs.contenido.remove(&IdTrabajo(7)).unwrap_or_default(),
    )
}

#[test]
fn leer_sin_cache_devuelve_el_contenido_real() {
    let dir = tempfile::tempdir().unwrap();
    let ruta = dir.path().join("verificar");
    for (i, tamano) in [0usize, 1, 4096, 3 * (1 << 20) + 123]
        .into_iter()
        .enumerate()
    {
        let contenido = fichero(&ruta, tamano, 29 + i as u64);
        // En Windows, FlushFileBuffers exige abrir con escritura.
        OpenOptions::new()
            .write(true)
            .open(&ruta)
            .unwrap()
            .sync_all()
            .unwrap();
        let (hecho, leido) = leer(&ruta, tamano as u64, true);
        assert_eq!(leido, contenido, "{tamano} B");
        assert!(hecho.datos_entregados);
        let tipo = tipo_de(dir.path());
        match tipo {
            TipoSistemaFicheros::Tmpfs => assert_eq!(hecho.via, Via::LecturaConCache),
            TipoSistemaFicheros::Ext4
            | TipoSistemaFicheros::Xfs
            | TipoSistemaFicheros::Btrfs
            | TipoSistemaFicheros::Ntfs
            | TipoSistemaFicheros::Apfs => {
                assert_eq!(hecho.via, Via::LecturaSinCache, "{tipo:?}");
            }
            otro => saltar(&format!("{otro:?}: lectura sin caché vía {:?}", hecho.via)),
        }
    }
}

#[test]
fn leer_con_cache() {
    let dir = tempfile::tempdir().unwrap();
    let ruta = dir.path().join("comparar");
    let contenido = fichero(&ruta, 1_500_000, 31);
    let (hecho, leido) = leer(&ruta, 1_500_000, false);
    assert_eq!(leido, contenido);
    assert_eq!(hecho.via, Via::LecturaConCache);
}

#[test]
fn leer_con_tamano_distinto() {
    let dir = tempfile::tempdir().unwrap();
    let ruta = dir.path().join("f");
    fichero(&ruta, 100, 1);
    let mut obs = Registro::default();
    let lectura = Lectura {
        id: IdTrabajo(1),
        ruta,
        tamano: 101,
        sin_cache: true,
    };
    BackendBloqueante::nuevo().leer_lote(&[lectura], &mut PoolDeBuffers::default(), &mut obs);
    assert_eq!(
        obs.resultado(IdTrabajo(1)).unwrap_err().clase(),
        ClaseError::OrigenCambiado
    );
}

#[test]
fn capacidades_segun_el_volumen() {
    let dir = tempfile::tempdir().unwrap();
    let sistema = SistemaNativo::nuevo();
    let vol = sistema.volumen(dir.path()).unwrap();
    let backend = BackendBloqueante::nuevo();
    let c = backend.capacidades(&vol, &vol);
    assert_eq!(c.en_nucleo, Soporte::Si);
    match vol.tipo {
        TipoSistemaFicheros::Btrfs | TipoSistemaFicheros::Apfs => assert_eq!(c.clonar, Soporte::Si),
        TipoSistemaFicheros::Ext4 | TipoSistemaFicheros::Tmpfs | TipoSistemaFicheros::Ntfs => {
            assert_eq!(c.clonar, Soporte::No);
        }
        _ => {}
    }
    if vol.tipo == TipoSistemaFicheros::Tmpfs {
        assert_eq!(c.sin_cache, Soporte::No);
    }
    let mut otro = vol.clone();
    otro.id = copyza_io::IdVolumen(vol.id.0.wrapping_add(1));
    assert_eq!(backend.capacidades(&vol, &otro).clonar, Soporte::No);
}

/// Si en el nombre del temporal hay un enlace simbólico (a un fichero ajeno),
/// la copia quita el enlace y escribe un fichero nuevo: el fichero ajeno no se
/// trunca ni se sobrescribe.
#[cfg(unix)]
#[test]
fn el_temporal_nunca_se_escribe_a_traves_de_un_enlace() {
    let dir = tempfile::tempdir().unwrap();
    let origen = dir.path().join("origen");
    let contenido = fichero(&origen, 70_000, 5);
    let ajeno = dir.path().join("ajeno");
    fs::write(&ajeno, b"no me toques").unwrap();
    for estrategia in [FLUJO, Estrategia::Clonar, Estrategia::EnNucleo] {
        let temporal = dir.path().join("x.tmp");
        let _ = fs::remove_file(&temporal);
        std::os::unix::fs::symlink(&ajeno, &temporal).unwrap();
        let mut obs = Registro::con_contenido();
        copiar(trabajo(&origen, &temporal, 70_000, estrategia), &mut obs)
            .unwrap_or_else(|e| panic!("{estrategia:?}: {e}"));
        assert_eq!(fs::read(&ajeno).unwrap(), b"no me toques", "{estrategia:?}");
        assert!(
            !fs::symlink_metadata(&temporal)
                .unwrap()
                .file_type()
                .is_symlink(),
            "{estrategia:?}"
        );
        assert_eq!(fs::read(&temporal).unwrap(), contenido, "{estrategia:?}");
    }
}

// ---- Camino rápido por fichero (Fase 2, paquete E) ----

#[cfg(unix)]
fn con_metadatos(origen: &Path, destino: &Path, tamano: u64, estrategia: Estrategia) -> Trabajo {
    let mut t = trabajo(origen, destino, tamano, estrategia);
    t.metadatos = Some(copyza_io::OpcionesMetadatos::default());
    t
}

#[cfg(unix)]
fn modo(ruta: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(ruta).unwrap().permissions().mode() & 0o7777
}

/// En Linux el backend aplica permisos, fechas y xattrs sobre el temporal
/// abierto y lo dice al observador; en el resto no aplica nada (lo hace el
/// motor por ruta). Con todas las vías.
#[cfg(unix)]
#[test]
fn metadatos_sobre_el_descriptor() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let origen = dir.path().join("origen");
    let contenido = fichero(&origen, 70_000, 9);
    let fecha =
        std::time::SystemTime::UNIX_EPOCH + std::time::Duration::new(1_500_000_000, 123_456_789);
    File::options()
        .write(true)
        .open(&origen)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(fecha).set_accessed(fecha))
        .unwrap();
    #[cfg(target_os = "linux")]
    let con_xattr = rustix::fs::setxattr(
        &origen,
        "user.copyza",
        b"valor",
        rustix::fs::XattrFlags::empty(),
    )
    .is_ok();
    fs::set_permissions(&origen, fs::Permissions::from_mode(0o640)).unwrap();
    for (i, estrategia) in [FLUJO, Estrategia::Clonar, Estrategia::EnNucleo]
        .into_iter()
        .enumerate()
    {
        let temporal = dir.path().join(format!("m{i}.tmp"));
        let mut obs = Registro::default();
        copiar(
            con_metadatos(&origen, &temporal, 70_000, estrategia),
            &mut obs,
        )
        .unwrap_or_else(|e| panic!("{estrategia:?}: {e}"));
        assert_eq!(fs::read(&temporal).unwrap(), contenido, "{estrategia:?}");
        let informe = obs.metadatos.remove(&IdTrabajo(1));
        if cfg!(target_os = "linux") {
            let informe = informe.unwrap_or_else(|| panic!("{estrategia:?}: sin metadatos"));
            assert!(
                informe.fallos.is_empty(),
                "{estrategia:?}: {:?}",
                informe.fallos
            );
            assert_eq!(modo(&temporal), 0o640, "{estrategia:?}");
            assert_eq!(
                fs::metadata(&temporal).unwrap().modified().unwrap(),
                fecha,
                "{estrategia:?}"
            );
            #[cfg(target_os = "linux")]
            if con_xattr {
                let mut v = [0u8; 16];
                let n = rustix::fs::getxattr(&temporal, "user.copyza", &mut v[..]).unwrap();
                assert_eq!(&v[..n], b"valor", "{estrategia:?}");
            }
        } else {
            assert!(informe.is_none(), "{estrategia:?}");
        }
    }
}

/// Un origen que su dueño no puede leer: si el temporal naciera así, la
/// verificación no podría releerlo. El backend no aplica nada y lo deja al
/// motor (que pone los permisos después de verificar). Solo tiene sentido
/// si el origen se puede abrir (root).
#[cfg(unix)]
#[test]
fn sin_lectura_para_el_dueno_los_metadatos_van_despues() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let origen = dir.path().join("origen");
    fichero(&origen, 5000, 2);
    fs::set_permissions(&origen, fs::Permissions::from_mode(0o200)).unwrap();
    if File::open(&origen).is_err() {
        saltar("sin root, un origen sin permiso de lectura no se puede abrir");
        return;
    }
    let temporal = dir.path().join("x.tmp");
    let mut obs = Registro::default();
    copiar(con_metadatos(&origen, &temporal, 5000, FLUJO), &mut obs).unwrap();
    assert!(obs.metadatos.is_empty());
}

/// setuid/setgid sobreviven: el modo llega con `fchmod` después de escribir
/// (escribir los quitaría).
#[cfg(target_os = "linux")]
#[test]
fn setuid_y_setgid_se_conservan() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let origen = dir.path().join("origen");
    fichero(&origen, 5000, 4);
    fs::set_permissions(&origen, fs::Permissions::from_mode(0o6755)).unwrap();
    if modo(&origen) != 0o6755 {
        saltar("el sistema de ficheros no guarda setuid/setgid");
        return;
    }
    let temporal = dir.path().join("x.tmp");
    let mut obs = Registro::default();
    copiar(con_metadatos(&origen, &temporal, 5000, FLUJO), &mut obs).unwrap();
    assert_eq!(modo(&temporal), 0o6755);
}

/// Un enlace duro con el nombre del temporal (resto de otra cosa, o puesto a
/// propósito) no se trunca ni se sobrescribe en Linux: se desengancha y se
/// crea un fichero nuevo.
#[cfg(target_os = "linux")]
#[test]
fn un_enlace_duro_en_el_temporal_no_se_pisa() {
    let dir = tempfile::tempdir().unwrap();
    let origen = dir.path().join("origen");
    let contenido = fichero(&origen, 70_000, 6);
    let ajeno = dir.path().join("ajeno");
    for estrategia in [FLUJO, Estrategia::Clonar, Estrategia::EnNucleo] {
        fs::write(&ajeno, b"no me toques").unwrap();
        let temporal = dir.path().join("x.tmp");
        let _ = fs::remove_file(&temporal);
        fs::hard_link(&ajeno, &temporal).unwrap();
        let mut obs = Registro::default();
        copiar(trabajo(&origen, &temporal, 70_000, estrategia), &mut obs)
            .unwrap_or_else(|e| panic!("{estrategia:?}: {e}"));
        assert_eq!(fs::read(&ajeno).unwrap(), b"no me toques", "{estrategia:?}");
        assert_eq!(fs::read(&temporal).unwrap(), contenido, "{estrategia:?}");
    }
}

/// Muchos ficheros en muchas carpetas desde un mismo hilo: la caché de
/// carpetas (16 por hilo) se llena y se vacía sin mezclar carpetas, y un
/// renombrado de carpeta entre medias no deja descriptores viejos.
#[test]
fn muchas_carpetas_y_una_renombrada() {
    let dir = tempfile::tempdir().unwrap();
    let sistema = SistemaNativo::nuevo();
    let mut lote = Vec::new();
    let mut esperado = Vec::new();
    for c in 0..40u64 {
        let o = dir.path().join(format!("o{c}"));
        let d = dir.path().join(format!("d{c}"));
        fs::create_dir(&o).unwrap();
        fs::create_dir(&d).unwrap();
        for f in 0..3u64 {
            let origen = o.join(format!("f{f}"));
            let destino = d.join(format!("f{f}.tmp"));
            let tamano = 100 + f as usize;
            esperado.push((destino.clone(), fichero(&origen, tamano, c * 3 + f)));
            let mut t = trabajo(&origen, &destino, tamano as u64, FLUJO);
            t.id = IdTrabajo(c * 3 + f);
            lote.push(t);
        }
    }
    let mut obs = Registro::default();
    BackendBloqueante::nuevo().copiar_lote(&lote, &mut PoolDeBuffers::default(), &mut obs);
    for t in &lote {
        obs.resultado(t.id).unwrap();
    }
    for (destino, contenido) in &esperado {
        assert_eq!(&fs::read(destino).unwrap(), contenido);
    }
    // La carpeta d39 se renombra y se crea otra con su nombre: lo siguiente
    // tiene que ir a la nueva, no a la renombrada.
    let d39 = dir.path().join("d39");
    sistema
        .renombrar(&d39, &dir.path().join("vieja"), copyza_io::Reemplazo::No)
        .unwrap();
    fs::create_dir(&d39).unwrap();
    let origen = dir.path().join("o39").join("f0");
    let destino = d39.join("otra.tmp");
    let mut obs = Registro::default();
    copiar(trabajo(&origen, &destino, 100, FLUJO), &mut obs).unwrap();
    assert!(destino.exists());
    assert!(!dir.path().join("vieja").join("otra.tmp").exists());
}

/// El modo final es el del origen también cuando el temporal nace ya con él
/// (sin `fchmod`) y cuando la `umask` le quitaría bits (0666, 0777).
#[cfg(unix)]
#[test]
fn el_modo_final_es_el_del_origen() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    for (i, m) in [0o600u32, 0o644, 0o755, 0o444, 0o666, 0o777, 0o640]
        .into_iter()
        .enumerate()
    {
        let origen = dir.path().join(format!("o{i}"));
        fichero(&origen, 100, i as u64);
        fs::set_permissions(&origen, fs::Permissions::from_mode(m)).unwrap();
        let temporal = dir.path().join(format!("t{i}.tmp"));
        let mut obs = Registro::default();
        copiar(con_metadatos(&origen, &temporal, 100, FLUJO), &mut obs).unwrap();
        if cfg!(target_os = "linux") {
            assert_eq!(modo(&temporal), m, "{m:o}");
        }
    }
}
