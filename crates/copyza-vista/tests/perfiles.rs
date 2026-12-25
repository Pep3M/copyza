// SPDX-License-Identifier: GPL-3.0-or-later

//! Perfiles y favoritos (fase3 §7.J): un perfil aplicado da exactamente las
//! `Opciones` que dice, ida y vuelta; y los perfiles y favoritos de los
//! `ajustes.json` fijos de `tests/datos/` se siguen leyendo.

mod comun;

use std::path::{Path, PathBuf};

use copyza_core::{Opciones, PoliticaConflictos, Resolucion, RutaEvento, Verificacion};
use copyza_vista::ajustes::{self, Ajustes, AlTerminar, Apertura, Tema};
use copyza_vista::destinos::DiscoGuardado;
use copyza_vista::{Favorito, Perfil};

/// Las opciones de base de la GUI: política `preguntar`, diarios en una
/// carpeta propia y un límite (el de `COPYZA_LIMITE`).
fn base() -> Opciones {
    Opciones {
        conflictos: PoliticaConflictos {
            saltar_identicos: true,
            si_difieren: Resolucion::Preguntar,
        },
        carpeta_diarios: Some(PathBuf::from("/tmp/diarios")),
        ..Opciones::default()
    }
}

fn backup_de_fotos() -> Perfil {
    Perfil {
        nombre: "Backup de fotos".to_owned(),
        destino: Some(RutaEvento(PathBuf::from("/media/yo/USB/Fotos"))),
        verificacion: Verificacion::Completa,
        saltar_identicos: true,
        si_difieren: None,
        discreto: true,
        limite_bytes_s: None,
        manifiesto: true,
        al_terminar: Some(AlTerminar::Expulsar),
    }
}

#[test]
fn un_perfil_da_exactamente_las_opciones_que_dice() {
    let o = backup_de_fotos().opciones(&base());
    // Todo campo de `Opciones`, escrito a mano: si `Opciones` gana un campo,
    // este test deja de compilar y obliga a decidir si el perfil lo toca.
    let esperadas = Opciones {
        verificacion: Verificacion::Completa,
        algoritmo: Opciones::default().algoritmo,
        conflictos: PoliticaConflictos {
            saltar_identicos: true,
            si_difieren: Resolucion::Preguntar,
        },
        metadatos: Opciones::default().metadatos,
        enlaces: Opciones::default().enlaces,
        hilos: 0,
        hilos_verificacion: 0,
        sincronizacion: Opciones::default().sincronizacion,
        estrategia: Opciones::default().estrategia,
        orden_fisico: Opciones::default().orden_fisico,
        discreto: true,
        limite_bytes_s: None,
        reintentos: Opciones::default().reintentos,
        eventos_por_fichero: true,
        calcular_huellas: true,
        intervalo_progreso_ms: 100,
        simular: false,
        comparar_en_vista_previa: false,
        carpeta_diarios: Some(PathBuf::from("/tmp/diarios")),
        orden_cola: Opciones::default().orden_cola,
        umbral_pequeno: Opciones::default().umbral_pequeno,
        eventos_cola: false,
        // El perfil no toca el optimizador (Fase 6).
        optimizar: true,
    };
    assert_eq!(o, esperadas);
    assert_eq!(
        backup_de_fotos().al_terminar(AlTerminar::Notificar),
        AlTerminar::Expulsar
    );
}

#[test]
fn cada_opcion_del_perfil_cambia_solo_su_campo() {
    let b = base();
    // El perfil por defecto no cambia nada de la base.
    assert_eq!(Perfil::nuevo("x").opciones(&b), b);

    let mut p = Perfil::nuevo("x");
    p.verificacion = Verificacion::Ninguna;
    assert_eq!(
        p.opciones(&b),
        Opciones {
            verificacion: Verificacion::Ninguna,
            ..b.clone()
        }
    );

    let mut p = Perfil::nuevo("x");
    p.saltar_identicos = false;
    let mut o = b.clone();
    o.conflictos.saltar_identicos = false;
    assert_eq!(p.opciones(&b), o);

    let mut p = Perfil::nuevo("x");
    p.si_difieren = Some(Resolucion::ConservarAmbos);
    let mut o = b.clone();
    o.conflictos.si_difieren = Resolucion::ConservarAmbos;
    assert_eq!(p.opciones(&b), o);

    let mut p = Perfil::nuevo("x");
    p.discreto = true;
    assert_eq!(
        p.opciones(&b),
        Opciones {
            discreto: true,
            ..b.clone()
        }
    );

    let mut p = Perfil::nuevo("x");
    p.limite_bytes_s = Some(10_000_000);
    assert_eq!(
        p.opciones(&b),
        Opciones {
            limite_bytes_s: Some(10_000_000),
            ..b.clone()
        }
    );

    let mut p = Perfil::nuevo("x");
    p.manifiesto = true;
    assert_eq!(
        p.opciones(&b),
        Opciones {
            eventos_por_fichero: true,
            calcular_huellas: true,
            ..b.clone()
        }
    );

    // Destino y «al terminar» no están en `Opciones`.
    let mut p = Perfil::nuevo("x");
    p.destino = Some(RutaEvento(PathBuf::from("/d")));
    p.al_terminar = Some(AlTerminar::Nada);
    assert_eq!(p.opciones(&b), b);
}

#[test]
fn ida_y_vuelta_perfil_opciones_perfil() {
    let b = base();
    let mut perfiles = vec![backup_de_fotos(), Perfil::nuevo("vacío")];
    for v in [
        Verificacion::Ninguna,
        Verificacion::Normal,
        Verificacion::Completa,
    ] {
        for r in [
            None,
            Some(Resolucion::Preguntar),
            Some(Resolucion::Saltar),
            Some(Resolucion::Reemplazar),
            Some(Resolucion::ReemplazarSiMasNuevo),
            Some(Resolucion::ConservarAmbos),
        ] {
            for (i, l) in [None, Some(1), Some(25_000_000)].into_iter().enumerate() {
                perfiles.push(Perfil {
                    nombre: format!("{v:?} {r:?} {l:?}"),
                    destino: None,
                    verificacion: v,
                    saltar_identicos: i % 2 == 0,
                    si_difieren: r,
                    discreto: i == 1,
                    limite_bytes_s: l,
                    manifiesto: i == 2,
                    al_terminar: [None, Some(AlTerminar::Nada), Some(AlTerminar::Expulsar)][i],
                });
            }
        }
    }
    for p in &perfiles {
        let o = p.opciones(&b);
        let vuelta = Perfil::de_opciones(p.nombre.clone(), p.destino.clone(), p.al_terminar, &o);
        // La vuelta da las mismas opciones…
        assert_eq!(vuelta.opciones(&b), o, "perfil {}", p.nombre);
        // …y con otra base también, porque fija lo que en el perfil era «el
        // general»: lo que se aplicó es lo que queda.
        assert_eq!(
            vuelta.opciones(&Opciones::default()).conflictos,
            o.conflictos
        );
        // Un perfil que ya fija todo vuelve igual.
        if p.si_difieren.is_some() && p.limite_bytes_s.is_some() {
            assert_eq!(&vuelta, p);
        }
        // Y por JSON (como se guarda en `ajustes.json`), idéntico.
        let json = serde_json::to_string(p).expect("serializar");
        let leido: Perfil = serde_json::from_str(&json).expect("leer");
        assert_eq!(&leido, p);
        assert_eq!(leido.opciones(&b), o);
    }
}

#[test]
fn guardar_y_leer_conserva_perfiles_y_favoritos() {
    let t = tempfile::tempdir().expect("tmp");
    let ruta = t.path().join(ajustes::NOMBRE_FICHERO);
    let a = Ajustes {
        perfiles: vec![backup_de_fotos(), Perfil::nuevo("Otro")],
        perfil_por_defecto: Some("Otro".to_owned()),
        favoritos: vec![Favorito {
            nombre: "USB".to_owned(),
            ruta: RutaEvento(PathBuf::from("/media/yo/USB")),
            disco: Some(DiscoGuardado {
                id: "usb-1".to_owned(),
                nombre: "USB".to_owned(),
                modelo: None,
            }),
        }],
        ..Ajustes::default()
    };
    ajustes::guardar(&ruta, &a).expect("guardar");
    let c = ajustes::cargar(&ruta);
    assert_eq!(c.problema, None);
    assert_eq!(c.ajustes, a);
    assert_eq!(
        c.ajustes.perfil_por_defecto().map(|p| p.nombre.as_str()),
        Some("Otro")
    );
}

fn fijo(nombre: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/datos")
        .join(nombre)
}

/// Copia un fichero fijo a un temporal (cargar aparta los malos: el fijo no
/// se toca nunca).
fn cargar_fijo(nombre: &str) -> ajustes::Carga {
    let t = tempfile::tempdir().expect("tmp");
    let ruta = t.path().join(ajustes::NOMBRE_FICHERO);
    std::fs::copy(fijo(nombre), &ruta).expect("copiar el fijo");
    ajustes::cargar(&ruta)
}

#[test]
fn ajustes_de_antes_de_los_perfiles_se_leen() {
    // Tal como lo escribía la aplicación antes del paquete J.
    let c = cargar_fijo("ajustes-v1-sin-perfiles.json");
    assert_eq!(c.problema, None);
    assert_eq!(c.ajustes.tema, Tema::Oscuro);
    // --- R3: el nivel 2 de entonces es «con gráfica» ---
    assert_eq!(c.ajustes.apertura, Apertura::ConGrafica);
    assert_eq!(c.ajustes.nivel_viejo, None);
    assert!(c.ajustes.perfiles.is_empty());
    assert!(c.ajustes.favoritos.is_empty());
    assert_eq!(c.ajustes.perfil_por_defecto, None);
}

#[test]
fn perfiles_de_un_ajustes_fijo_se_leen_y_dan_sus_opciones() {
    // El primer formato con perfiles y favoritos, congelado: cualquier
    // versión futura tiene que seguir leyéndolo igual. Trae además un perfil
    // con un valor que no se entiende, otro repetido, algo que no es un
    // perfil, un favorito sin ruta y un campo desconocido: se descartan sin
    // perder lo demás.
    let c = cargar_fijo("ajustes-v1-perfiles.json");
    assert_eq!(c.problema, None);
    let a = c.ajustes;
    assert_eq!(a.conflictos, Resolucion::ReemplazarSiMasNuevo);
    assert!(a.reducir_movimiento);
    let nombres: Vec<&str> = a.perfiles.iter().map(|p| p.nombre.as_str()).collect();
    assert_eq!(nombres, ["Backup de fotos", "Rápida", "Solo el nombre"]);
    assert_eq!(a.perfiles[0], backup_de_fotos());
    assert_eq!(
        a.perfil_por_defecto().map(|p| p.nombre.as_str()),
        Some("Backup de fotos")
    );

    let b = base();
    assert_eq!(a.perfiles[0].opciones(&b), backup_de_fotos().opciones(&b));
    assert_eq!(
        a.perfiles[1].opciones(&b),
        Opciones {
            verificacion: Verificacion::Ninguna,
            conflictos: PoliticaConflictos {
                saltar_identicos: false,
                si_difieren: Resolucion::Reemplazar,
            },
            limite_bytes_s: Some(25_000_000),
            ..b.clone()
        }
    );
    // Con solo el nombre, todo lo demás por defecto: las opciones de base.
    assert_eq!(a.perfiles[2].opciones(&b), b);

    assert_eq!(
        a.favoritos,
        [
            Favorito {
                nombre: "Fotos en el USB".to_owned(),
                ruta: RutaEvento(PathBuf::from("/media/yo/USB/Fotos")),
                disco: Some(DiscoGuardado {
                    id: "8:16".to_owned(),
                    nombre: "Kingston DataTraveler (USB)".to_owned(),
                    modelo: Some("Kingston DataTraveler".to_owned()),
                }),
            },
            Favorito {
                nombre: "Copias".to_owned(),
                ruta: RutaEvento(PathBuf::from("/home/yo/Copias")),
                disco: None,
            },
        ]
    );
}

#[test]
fn un_perfil_por_defecto_que_no_existe_se_olvida() {
    let t = tempfile::tempdir().expect("tmp");
    let ruta = t.path().join(ajustes::NOMBRE_FICHERO);
    std::fs::write(
        &ruta,
        r#"{"version":1,"perfiles":[{"nombre":"A"}],"perfil_por_defecto":"B","favoritos":7}"#,
    )
    .expect("escribir");
    let c = ajustes::cargar(&ruta);
    assert_eq!(c.problema, None);
    assert_eq!(c.ajustes.perfiles, [Perfil::nuevo("A")]);
    assert_eq!(c.ajustes.perfil_por_defecto, None);
    assert!(c.ajustes.favoritos.is_empty());
}

#[test]
fn recientes_son_los_10_ultimos_destinos_distintos() {
    use copyza_core::{Historial, Resultado};
    use copyza_vista::destinos::{MAX_RECIENTES, recientes};

    let t = tempfile::tempdir().expect("tmp");
    let j = t.path().join("diarios");
    comun::sembrar(&t.path().join("Fotos"), 1, 10);
    let tarea = comun::motor()
        .iniciar(comun::peticion(
            &t.path().join("Fotos"),
            &t.path().join("usb"),
            &j,
        ))
        .expect("iniciar");
    for _ in tarea.eventos().iter() {}
    assert_eq!(
        tarea.esperar().expect("informe").resultado,
        Resultado::Completada
    );
    let h = Historial::para_diarios(Some(&j)).expect("historial");
    let base = h.cargar().expect("cargar").entradas()[0].clone();

    // 15 copias más a 13 destinos (dos repetidos), cada una más reciente.
    let mut entradas = vec![base.clone()];
    for i in 0..15_i64 {
        let mut e = base.clone();
        e.clave = format!("{i:013}-x");
        e.fin_ms = base.fin_ms + 1000 * (i + 1);
        let n = if i == 14 {
            3
        } else if i == 13 {
            12
        } else {
            i
        };
        e.peticion.destino = RutaEvento(PathBuf::from(format!("/d/{n}")));
        entradas.push(e);
    }
    // Una copia «como» (un único origen): cuenta su carpeta.
    let mut como = base.clone();
    como.fin_ms = base.fin_ms + 100_000;
    como.peticion.dentro_de_destino = false;
    como.peticion.destino = RutaEvento(PathBuf::from("/e/foto.jpg"));
    entradas.push(como);

    let favoritos = [PathBuf::from("/d/11")];
    let r = recientes(&entradas, &favoritos, MAX_RECIENTES);
    let esperado: Vec<PathBuf> = [
        "/e", "/d/3", "/d/12", "/d/10", "/d/9", "/d/8", "/d/7", "/d/6", "/d/5", "/d/4",
    ]
    .iter()
    .map(PathBuf::from)
    .collect();
    assert_eq!(r, esperado);
}
