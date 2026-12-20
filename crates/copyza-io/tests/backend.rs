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
