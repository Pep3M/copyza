// SPDX-License-Identifier: GPL-3.0-or-later

//! Tests del doble buffer del flujo (Fase 2, §3.6): desde 8 MiB un hilo
//! lector va por delante, y el observador tiene que seguir recibiendo los
//! trozos en orden, en el hilo que llamó, con la cancelación, el origen
//! cambiado y los huecos igual que en serie.

#![allow(clippy::unwrap_used)] // Ayudantes de test fuera de `#[test]`.

mod comun;

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::thread;
use std::time::Duration;

use comun::{Registro, Suceso, fichero};
use copyza_io::{
    Backend, BackendBloqueante, ClaseError, ErrorIo, Estrategia, IdTrabajo, Lectura, PoolDeBuffers,
    Trabajo, UMBRAL_DOBLE_BUFFER,
};

const MIB: u64 = 1 << 20;

fn trabajo(origen: &Path, destino: &Path, tamano: u64) -> Trabajo {
    Trabajo {
        id: IdTrabajo(3),
        origen: origen.to_path_buf(),
        destino: destino.to_path_buf(),
        tamano,
        estrategia: Estrategia::Flujo { directo: false },
        entregar_datos: true,
        sincronizar: false,
        conservar_huecos: true,
        escritura_suave: false,
        metadatos: None,
    }
}

fn copiar(
    t: Trabajo,
    pool: &mut PoolDeBuffers,
    obs: &mut Registro,
) -> Result<copyza_io::Hecho, ErrorIo> {
    let id = t.id;
    BackendBloqueante::nuevo().copiar_lote(&[t], pool, obs);
    obs.resultado(id)
}

#[test]
fn copia_con_doble_buffer_en_los_tamanos_limite() {
    let dir = tempfile::tempdir().unwrap();
    let u = UMBRAL_DOBLE_BUFFER;
    let tamanos = [u - 1, u, u + 1, 3 * u + 4097, 20 * MIB + 123];
    // Con bloques de 1 MiB (NVMe) y de 4 MiB (HDD, USB): el último trozo
    // de cada fichero queda a medias.
    for bloque in [MIB as usize, 4 * MIB as usize] {
        let mut pool = PoolDeBuffers::nuevo(bloque, 4096);
        for (i, &tamano) in tamanos.iter().enumerate() {
            let origen = dir.path().join(format!("origen-{i}"));
            let destino = dir.path().join(format!("destino-{i}.tmp"));
            let contenido = fichero(&origen, tamano as usize, i as u64 + 41);
            let mut obs = Registro::con_contenido();
            let hecho = copiar(trabajo(&origen, &destino, tamano), &mut pool, &mut obs).unwrap();
            assert!(hecho.datos_entregados);
            assert_eq!(hecho.bytes, tamano);
            let id = IdTrabajo(3);
            // `Registro` comprueba el orden y que no se solapen.
            assert_eq!(obs.cubierto(id), tamano, "{tamano} B, bloque {bloque}");
            assert!(
                obs.sucesos[&id].iter().all(|s| match s {
                    Suceso::Trozo(_, n) => *n <= bloque as u64,
                    Suceso::Hueco(..) => false,
                }),
                "trozos de como mucho un bloque"
            );
            assert_eq!(obs.contenido[&id], contenido, "observador, {tamano} B");
            assert_eq!(
                fs::read(&destino).unwrap(),
                contenido,
                "destino, {tamano} B"
            );
            fs::remove_file(&destino).unwrap();
        }
    }
}

/// Modo discreto: con la escritura suave (vaciado por tramos mientras se
/// escribe) el destino y lo que ve el observador son los mismos, en los
/// tamaños límite del tramo y con huecos.
#[test]
fn escritura_suave_copia_igual() {
    let dir = tempfile::tempdir().unwrap();
    let tramo = 8 * MIB;
    let tamanos = [tramo - 1, tramo, tramo + 1, 2 * tramo, 3 * tramo + 4097];
    let mut pool = PoolDeBuffers::default();
    for (i, &tamano) in tamanos.iter().enumerate() {
        let origen = dir.path().join(format!("origen-{i}"));
        let destino = dir.path().join(format!("destino-{i}.tmp"));
        let contenido = fichero(&origen, tamano as usize, i as u64 + 7);
        let mut t = trabajo(&origen, &destino, tamano);
        t.escritura_suave = true;
        let mut obs = Registro::con_contenido();
        let hecho = copiar(t, &mut pool, &mut obs).unwrap();
        assert!(hecho.datos_entregados);
        let id = IdTrabajo(3);
        assert_eq!(obs.cubierto(id), tamano);
        assert_eq!(obs.contenido[&id], contenido, "observador, {tamano} B");
        assert_eq!(
            fs::read(&destino).unwrap(),
            contenido,
            "destino, {tamano} B"
        );
    }
}

#[test]
fn el_observador_se_llama_en_el_hilo_del_backend() {
    let dir = tempfile::tempdir().unwrap();
    let origen = dir.path().join("origen");
    let destino = dir.path().join("destino.tmp");
    fichero(&origen, 12 * MIB as usize, 43);
    let hilo = thread::current().id();
    let mut obs = Registro::default();
    obs.al_recibir = Some(Box::new(move |_| {
        assert_eq!(thread::current().id(), hilo, "observador fuera de su hilo");
    }));
    copiar(
        trabajo(&origen, &destino, 12 * MIB),
        &mut PoolDeBuffers::default(),
        &mut obs,
    )
    .unwrap();
}

#[test]
fn cancelar_con_doble_buffer_para_al_lector_y_borra_el_temporal() {
    let dir = tempfile::tempdir().unwrap();
    let origen = dir.path().join("origen");
    let destino = dir.path().join("destino.tmp");
    fichero(&origen, 64 * MIB as usize, 47);
    let mut pool = PoolDeBuffers::default();
    let mut obs = Registro::default();
    obs.cancelar_tras = Some(3);
    let e = copiar(trabajo(&origen, &destino, 64 * MIB), &mut pool, &mut obs).unwrap_err();
    assert!(matches!(e, ErrorIo::Cancelado), "{e}");
    assert!(!destino.exists(), "no queda temporal");
    // Tras cancelar no llega nada más: el último suceso es el tercer trozo.
    assert_eq!(obs.sucesos[&IdTrabajo(3)].len(), 3);
    // Los buffers vuelven al pool: la copia siguiente funciona igual.
    let mut obs = Registro::default();
    copiar(trabajo(&origen, &destino, 64 * MIB), &mut pool, &mut obs).unwrap();
    assert_eq!(obs.cubierto(IdTrabajo(3)), 64 * MIB);
}

#[test]
fn una_pausa_en_el_observador_no_pierde_ni_desordena_trozos() {
    let dir = tempfile::tempdir().unwrap();
    let origen = dir.path().join("origen");
    let destino = dir.path().join("destino.tmp");
    let contenido = fichero(&origen, 16 * MIB as usize, 53);
    let mut obs = Registro::con_contenido();
    // La pausa bloquea dentro de `trozo`: el lector se queda sin buffers
    // libres y espera.
    obs.al_recibir = Some(Box::new(|desplazamiento| {
        if desplazamiento == 2 * MIB {
            thread::sleep(Duration::from_millis(200));
        }
    }));
    copiar(
        trabajo(&origen, &destino, 16 * MIB),
        &mut PoolDeBuffers::default(),
        &mut obs,
    )
    .unwrap();
    assert_eq!(obs.contenido[&IdTrabajo(3)], contenido);
    assert_eq!(fs::read(&destino).unwrap(), contenido);
}

#[test]
fn origen_que_encoge_con_doble_buffer() {
    let dir = tempfile::tempdir().unwrap();
    let origen = dir.path().join("origen");
    let destino = dir.path().join("destino.tmp");
    fichero(&origen, 32 * MIB as usize, 59);
    let ruta = origen.clone();
    let mut obs = Registro::default();
    // Otro programa lo trunca en cuanto llega el primer trozo: el lector
    // puede llevar uno leído, pero no los 32.
    obs.al_recibir = Some(Box::new(move |desplazamiento| {
        if desplazamiento == 0 {
            OpenOptions::new()
                .write(true)
                .open(&ruta)
                .unwrap()
                .set_len(5 * MIB)
                .unwrap();
        }
    }));
    let e = copiar(
        trabajo(&origen, &destino, 32 * MIB),
        &mut PoolDeBuffers::default(),
        &mut obs,
    )
    .unwrap_err();
    assert!(matches!(e, ErrorIo::OrigenCambiado { .. }), "{e}");
    assert!(!destino.exists(), "no queda temporal");
}

#[test]
fn origen_que_crece_con_doble_buffer() {
    let dir = tempfile::tempdir().unwrap();
    let origen = dir.path().join("origen");
    let destino = dir.path().join("destino.tmp");
    fichero(&origen, 9 * MIB as usize, 61);
    let ruta = origen.clone();
    let mut obs = Registro::default();
    obs.al_recibir = Some(Box::new(move |desplazamiento| {
        if desplazamiento == 0 {
            let mut f = OpenOptions::new().append(true).open(&ruta).unwrap();
            f.write_all(b"mas datos").unwrap();
        }
    }));
    let e = copiar(
        trabajo(&origen, &destino, 9 * MIB),
        &mut PoolDeBuffers::default(),
        &mut obs,
    )
    .unwrap_err();
    assert_eq!(e.clase(), ClaseError::OrigenCambiado, "{e}");
    assert!(!destino.exists(), "no queda temporal");
}

#[cfg(target_os = "linux")]
fn asignado(ruta: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(ruta).unwrap().blocks() * 512
}

#[cfg(target_os = "linux")]
#[test]
fn huecos_con_doble_buffer() {
    use comun::saltar;
    use std::fs::File;
    use std::os::unix::fs::FileExt;
    let dir = tempfile::tempdir().unwrap();
    let origen = dir.path().join("disperso");
    let destino = dir.path().join("disperso.tmp");
    let tamano = 256 * MIB;
    // 3 regiones con datos (12 MiB en total, más que el umbral) separadas
    // por huecos, y un hueco al final.
    let regiones = [
        (0, comun::datos(5 * MIB as usize, 1)),
        (64 * MIB, comun::datos(4 * MIB as usize + 100, 2)),
        (200 * MIB, comun::datos(3 * MIB as usize, 3)),
    ];
    {
        let f = File::create(&origen).unwrap();
        f.set_len(tamano).unwrap();
        for (d, datos) in &regiones {
            f.write_all_at(datos, *d).unwrap();
        }
        f.sync_all().unwrap();
    }
    if asignado(&origen) > 64 * MIB {
        saltar("el sistema de ficheros del TMPDIR no crea ficheros dispersos");
        return;
    }
    let mut obs = Registro::con_contenido();
    // Con escritura suave (modo discreto), los huecos se conservan igual.
    let mut t = trabajo(&origen, &destino, tamano);
    t.escritura_suave = true;
    copiar(t, &mut PoolDeBuffers::default(), &mut obs).unwrap();
    let id = IdTrabajo(3);
    assert_eq!(obs.cubierto(id), tamano);
    let huecos = obs.sucesos[&id]
        .iter()
        .filter(|s| matches!(s, Suceso::Hueco(..)))
        .count();
    assert!(huecos >= 2, "el observador recibe los huecos: {huecos}");
    let original = fs::read(&origen).unwrap();
    assert_eq!(obs.contenido[&id], original);
    assert_eq!(fs::read(&destino).unwrap(), original);
    assert!(asignado(&destino) < 64 * MIB, "el destino sigue disperso");
}

fn leer(
    ruta: &Path,
    tamano: u64,
    sin_cache: bool,
    obs: &mut Registro,
) -> Result<copyza_io::Hecho, ErrorIo> {
    let lectura = Lectura {
        id: IdTrabajo(9),
        ruta: ruta.to_path_buf(),
        tamano,
        sin_cache,
    };
    BackendBloqueante::nuevo().leer_lote(&[lectura], &mut PoolDeBuffers::default(), obs);
    obs.resultado(IdTrabajo(9))
}

#[test]
fn leer_con_doble_buffer_en_los_tamanos_limite() {
    let dir = tempfile::tempdir().unwrap();
    let ruta = dir.path().join("verificar");
    let u = UMBRAL_DOBLE_BUFFER;
    for (i, tamano) in [u - 1, u, u + 1, 2 * u + 4097].into_iter().enumerate() {
        let contenido = fichero(&ruta, tamano as usize, 67 + i as u64);
        OpenOptions::new()
            .write(true)
            .open(&ruta)
            .unwrap()
            .sync_all()
            .unwrap();
        for sin_cache in [true, false] {
            let mut obs = Registro::con_contenido();
            let hecho = leer(&ruta, tamano, sin_cache, &mut obs).unwrap();
            assert!(hecho.datos_entregados);
            assert_eq!(obs.cubierto(IdTrabajo(9)), tamano);
            assert_eq!(obs.contenido[&IdTrabajo(9)], contenido, "{tamano} B");
        }
    }
}

#[test]
fn leer_un_fichero_que_encoge_con_doble_buffer() {
    let dir = tempfile::tempdir().unwrap();
    let ruta = dir.path().join("verificar");
    fichero(&ruta, 24 * MIB as usize, 71);
    let truncar = ruta.clone();
    let mut obs = Registro::default();
    obs.al_recibir = Some(Box::new(move |desplazamiento| {
        if desplazamiento == 0 {
            OpenOptions::new()
                .write(true)
                .open(&truncar)
                .unwrap()
                .set_len(3 * MIB)
                .unwrap();
        }
    }));
    let e = leer(&ruta, 24 * MIB, true, &mut obs).unwrap_err();
    assert_eq!(e.clase(), ClaseError::OrigenCambiado, "{e}");
}

#[test]
fn cancelar_una_lectura_con_doble_buffer() {
    let dir = tempfile::tempdir().unwrap();
    let ruta = dir.path().join("verificar");
    fichero(&ruta, 24 * MIB as usize, 73);
    let mut obs = Registro::default();
    obs.cancelar_tras = Some(4);
    let e = leer(&ruta, 24 * MIB, false, &mut obs).unwrap_err();
    assert!(matches!(e, ErrorIo::Cancelado), "{e}");
    assert_eq!(obs.sucesos[&IdTrabajo(9)].len(), 4);
}
