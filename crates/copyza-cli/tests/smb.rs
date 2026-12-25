// SPDX-License-Identifier: GPL-3.0-or-later

//! Copia en el servidor de verdad (fase8 §8): un recurso de Samba montado
//! con SMB 3.1.1 en `COPYZA_PRUEBA_SMB` (solo en la CI de Linux, dentro del
//! runner: `prueba-rama.yml`). Copia dentro del recurso y comprueba que el
//! planificador pidió la copia del sistema por ser copia en el servidor y
//! que lo copiado es idéntico. Sin la variable, no hace nada.

use std::path::PathBuf;
use std::process::Command;

#[test]
fn copia_dentro_de_un_recurso_smb() {
    let Some(raiz) = std::env::var_os("COPYZA_PRUEBA_SMB").map(PathBuf::from) else {
        eprintln!("COPYZA_PRUEBA_SMB sin definir: no se prueba contra Samba");
        return;
    };
    let carpeta = raiz.join(format!("copyza-{}", std::process::id()));
    let origen = carpeta.join("origen");
    std::fs::create_dir_all(&origen).expect("carpeta en el recurso");
    let datos: Vec<u8> = (0..(24usize << 20)).map(|i| (i * 7 % 253) as u8).collect();
    std::fs::write(origen.join("grande.bin"), &datos).expect("escribir");
    std::fs::write(origen.join("pequeno.txt"), b"hola").expect("escribir");
    let estado = tempfile::tempdir().expect("temporal");

    let out = Command::new(env!("CARGO_BIN_EXE_copyza"))
        .args(["cp", "--json", "--detalle"])
        .arg(&origen)
        .arg(carpeta.join("destino"))
        .env("NO_COLOR", "1")
        .env("XDG_STATE_HOME", estado.path())
        .env("XDG_CONFIG_HOME", estado.path())
        .env("COPYZA_SIN_NOTIFICACIONES", "1")
        .output()
        .expect("lanzar copyza");
    let json = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{json}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let estrategias: Vec<(String, String)> = json
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|v| v["tipo"] == "estrategia")
        .map(|v| {
            (
                v["accion"].as_str().unwrap_or_default().to_owned(),
                v["motivo"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    assert!(
        estrategias.iter().any(|(_, m)| m == "copia_en_servidor"),
        "sin copia en el servidor: {estrategias:?}"
    );
    let copiado = std::fs::read(carpeta.join("destino/grande.bin")).expect("leer");
    assert!(copiado == datos, "el destino no es igual al origen");
    let stats = std::fs::read_to_string("/proc/fs/cifs/Stats").unwrap_or_default();
    let _ = std::fs::remove_dir_all(&carpeta);
    println!("Stats de cifs:\n{stats}");
    println!("RESULTADO smb: copia en el servidor pedida {estrategias:?} y destino idéntico");
}
