// SPDX-License-Identifier: GPL-3.0-or-later

//! Expulsar el disco extraíble de una ruta.
//!
//! Primero se detecta el disco como en el resto de copyza-io
//! ([`crate::SistemaFicheros::discos`]) y se comprueba que hay uno solo y que es extraíble.
//! Si ya lo han desconectado, la ruta cae en el disco del sistema, que no es
//! extraíble: no se toca nada.
//!
//! - **Linux**: UDisks2 por D-Bus. Se desmontan todas las particiones del
//!   disco (también las cifradas, que además se cierran) y se le corta la
//!   corriente (`PowerOff`), como hace el gestor de archivos. A las tarjetas,
//!   a los discos ópticos y a los lectores con varias ranuras no se les corta,
//!   porque desaparecería el lector: se usa `Eject`. Nunca con `force`.
//! - **macOS**: `diskutil eject diskN` desmonta todos los volúmenes (también
//!   los de sus contenedores APFS) y expulsa el disco.
//! - **Windows**: `CM_Request_Device_EjectW` sobre el dispositivo USB, lo mismo
//!   que «Quitar hardware de forma segura». No se usa
//!   `IOCTL_STORAGE_EJECT_MEDIA`: abre el volumen en exclusiva, va por volumen
//!   y no por disco, y en un disco USB no avisa a los demás programas.

use std::path::Path;

use super::ErrorAccion;
use crate::{DiscoFisico, sistema_por_defecto};

/// Expulsa **de verdad** el disco extraíble que contiene `ruta`, con todas sus
/// particiones. Vuelve cuando se puede desconectar.
pub fn expulsar(ruta: &Path) -> Result<(), ErrorAccion> {
    let discos = sistema_por_defecto().discos(ruta).map_err(|e| {
        ErrorAccion::Rechazado(format!("no se sabe en qué disco está el destino: {e}"))
    })?;
    sistema::expulsar(unico_extraible(&discos)?)
}

/// El disco de la ruta, si es uno solo y extraíble.
fn unico_extraible(discos: &[DiscoFisico]) -> Result<&DiscoFisico, ErrorAccion> {
    match discos {
        [d] if d.extraible => Ok(d),
        [_] => Err(ErrorAccion::Rechazado(
            "el destino no está en un disco extraíble (¿ya se ha desconectado?)".to_owned(),
        )),
        [] => Err(ErrorAccion::Rechazado(
            "no se sabe en qué disco está el destino".to_owned(),
        )),
        _ => Err(ErrorAccion::Rechazado(
            "el destino ocupa varios discos: hay que expulsarlos a mano".to_owned(),
        )),
    }
}

#[cfg(target_os = "linux")]
mod sistema {
    use std::collections::HashMap;

    use zbus::blocking::Connection;
    use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

    use super::super::error_dbus;
    use super::ErrorAccion;
    use crate::DiscoFisico;

    const DESTINO: &str = "org.freedesktop.UDisks2";
    const I_BLOQUE: &str = "org.freedesktop.UDisks2.Block";
    const I_VOLUMEN: &str = "org.freedesktop.UDisks2.Filesystem";
    const I_CIFRADO: &str = "org.freedesktop.UDisks2.Encrypted";
    const I_UNIDAD: &str = "org.freedesktop.UDisks2.Drive";

    /// Si algo del disco está montado aquí, el sistema vive en él.
    const DEL_SISTEMA: &[&str] = &[
        "/",
        "/boot",
        "/boot/efi",
        "/efi",
        "/home",
        "/nix",
        "/opt",
        "/usr",
        "/var",
    ];

    /// Un dispositivo de bloques de UDisks2 (disco, partición o volumen
    /// descifrado).
    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    struct Bloque {
        ruta: String,
        /// `st_rdev`.
        numero: u64,
        unidad: String,
        /// El bloque cifrado del que sale este (`/` si ninguno).
        respaldo: String,
        montajes: Vec<String>,
    }

    /// Una unidad (el aparato entero).
    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    struct Unidad {
        ruta: String,
        /// Tipo de medio: `thumb`, `flash_sd`, `optical_cd`…
        medio: String,
        expulsable: bool,
        apagable: bool,
        /// Igual en las unidades del mismo aparato (un lector con ranuras).
        hermanas: String,
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Paso {
        Desmontar(String),
        CerrarCifrado(String),
        Expulsar(String),
        CortarCorriente(String),
    }

    pub(super) fn expulsar(disco: &DiscoFisico) -> Result<(), ErrorAccion> {
        let bus = Connection::system().map_err(|e| error_dbus(&e))?;
        let (bloques, unidades) = leer(&bus)?;
        for paso in planear(&bloques, &unidades, numero(&disco.id.0))? {
            let (ruta, interfaz, metodo) = match &paso {
                Paso::Desmontar(r) => (r, I_VOLUMEN, "Unmount"),
                Paso::CerrarCifrado(r) => (r, I_CIFRADO, "Lock"),
                Paso::Expulsar(r) => (r, I_UNIDAD, "Eject"),
                Paso::CortarCorriente(r) => (r, I_UNIDAD, "PowerOff"),
            };
            let opciones: HashMap<&str, Value<'_>> = HashMap::new();
            bus.call_method(
                Some(DESTINO),
                ruta.as_str(),
                Some(interfaz),
                metodo,
                &(opciones,),
            )
            .map_err(|e| error_dbus(&e))?;
        }
        Ok(())
    }

    /// `8:16` → número de dispositivo.
    fn numero(id: &str) -> Option<u64> {
        let (mayor, menor) = id.split_once(':')?;
        Some(rustix::fs::makedev(
            mayor.parse().ok()?,
            menor.parse().ok()?,
        ))
    }

    /// Qué hay que hacer, en orden, para expulsar el disco `numero`.
    fn planear(
        bloques: &[Bloque],
        unidades: &[Unidad],
        numero: Option<u64>,
    ) -> Result<Vec<Paso>, ErrorAccion> {
        let unidad = bloques
            .iter()
            .find(|b| Some(b.numero) == numero)
            .and_then(|b| unidades.iter().find(|u| u.ruta == b.unidad))
            .ok_or_else(|| ErrorAccion::NoDisponible("UDisks2 no conoce este disco".to_owned()))?;
        let mut pasos = Vec::new();
        for b in bloques.iter().filter(|b| b.unidad == unidad.ruta) {
            soltar(bloques, b, &mut pasos)?;
        }
        let comparte = !unidad.hermanas.is_empty()
            && unidades
                .iter()
                .any(|u| u.ruta != unidad.ruta && u.hermanas == unidad.hermanas);
        let medio_suelto = unidad.medio.starts_with("flash") || unidad.medio.starts_with("optical");
        if unidad.apagable && !comparte && !medio_suelto {
            pasos.push(Paso::CortarCorriente(unidad.ruta.clone()));
        } else if unidad.expulsable {
            pasos.push(Paso::Expulsar(unidad.ruta.clone()));
        }
        // Si no se puede ni una cosa ni la otra, basta con desmontarlo.
        Ok(pasos)
    }

    /// Desmonta `b` y, si está cifrado y abierto, lo que hay dentro.
    fn soltar(bloques: &[Bloque], b: &Bloque, pasos: &mut Vec<Paso>) -> Result<(), ErrorAccion> {
        for m in &b.montajes {
            if DEL_SISTEMA.contains(&m.as_str()) {
                return Err(ErrorAccion::Rechazado(format!(
                    "el sistema usa este disco (montado en {m})"
                )));
            }
            // `Unmount` quita un punto de montaje cada vez.
            pasos.push(Paso::Desmontar(b.ruta.clone()));
        }
        for dentro in bloques
            .iter()
            .filter(|d| d.respaldo == b.ruta && d.ruta != b.ruta)
        {
            soltar(bloques, dentro, pasos)?;
            pasos.push(Paso::CerrarCifrado(b.ruta.clone()));
        }
        Ok(())
    }

    type Propiedades = HashMap<String, OwnedValue>;
    type Objetos = HashMap<OwnedObjectPath, HashMap<String, Propiedades>>;

    /// Lee todos los objetos de UDisks2 (solo consulta).
    fn leer(bus: &Connection) -> Result<(Vec<Bloque>, Vec<Unidad>), ErrorAccion> {
        let respuesta = bus
            .call_method(
                Some(DESTINO),
                "/org/freedesktop/UDisks2",
                Some("org.freedesktop.DBus.ObjectManager"),
                "GetManagedObjects",
                &(),
            )
            .map_err(|e| error_dbus(&e))?;
        let objetos: Objetos = respuesta.body().deserialize().map_err(|e| error_dbus(&e))?;
        let mut bloques = Vec::new();
        let mut unidades = Vec::new();
        for (ruta, interfaces) in &objetos {
            if let Some(p) = interfaces.get(I_BLOQUE) {
                bloques.push(Bloque {
                    ruta: ruta.as_str().to_owned(),
                    numero: propiedad(p, "DeviceNumber").unwrap_or_default(),
                    unidad: ruta_en(p, "Drive"),
                    respaldo: ruta_en(p, "CryptoBackingDevice"),
                    montajes: interfaces
                        .get(I_VOLUMEN)
                        .and_then(|v| propiedad::<Vec<Vec<u8>>>(v, "MountPoints"))
                        .unwrap_or_default()
                        .iter()
                        .map(|m| {
                            // Cadenas de bytes terminadas en NUL.
                            String::from_utf8_lossy(m.strip_suffix(&[0]).unwrap_or(m)).into_owned()
                        })
                        .collect(),
                });
            }
            if let Some(p) = interfaces.get(I_UNIDAD) {
                unidades.push(Unidad {
                    ruta: ruta.as_str().to_owned(),
                    medio: propiedad(p, "Media").unwrap_or_default(),
                    expulsable: propiedad(p, "Ejectable").unwrap_or_default(),
                    apagable: propiedad(p, "CanPowerOff").unwrap_or_default(),
                    hermanas: propiedad(p, "SiblingId").unwrap_or_default(),
                });
            }
        }
        // El mapa no tiene orden: así el plan es siempre el mismo.
        bloques.sort_by(|a, b| a.ruta.cmp(&b.ruta));
        Ok((bloques, unidades))
    }

    fn propiedad<T: TryFrom<OwnedValue>>(p: &Propiedades, nombre: &str) -> Option<T> {
        p.get(nombre)?.try_clone().ok()?.try_into().ok()
    }

    fn ruta_en(p: &Propiedades, nombre: &str) -> String {
        propiedad::<OwnedObjectPath>(p, nombre)
            .map(|r| r.as_str().to_owned())
            .unwrap_or_default()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn bloque(ruta: &str, numero: u64, unidad: &str, montajes: &[&str]) -> Bloque {
            Bloque {
                ruta: ruta.into(),
                numero,
                unidad: unidad.into(),
                respaldo: "/".into(),
                montajes: montajes.iter().map(|m| (*m).to_owned()).collect(),
            }
        }

        fn lapiz() -> Unidad {
            Unidad {
                ruta: "usb".into(),
                medio: "thumb".into(),
                expulsable: true,
                apagable: true,
                hermanas: "aparato".into(),
            }
        }

        fn sistema() -> Bloque {
            bloque("nvme0n1p1", 1, "nvme", &["/"])
        }

        #[test]
        fn numero_de_dispositivo() {
            assert_eq!(numero("8:16"), Some(0x810));
            assert_eq!(numero("red:servidor"), None);
        }

        #[test]
        fn desmonta_todas_las_particiones_y_corta_la_corriente() {
            let b = [
                sistema(),
                bloque("sdb", 16, "usb", &[]),
                bloque("sdb1", 17, "usb", &["/run/media/ana/FOTOS"]),
                bloque("sdb2", 18, "usb", &["/mnt/a", "/mnt/b"]),
            ];
            assert_eq!(
                planear(&b, &[lapiz()], Some(16)),
                Ok(vec![
                    Paso::Desmontar("sdb1".into()),
                    Paso::Desmontar("sdb2".into()),
                    Paso::Desmontar("sdb2".into()),
                    Paso::CortarCorriente("usb".into()),
                ])
            );
        }

        #[test]
        fn cierra_el_cifrado_despues_de_desmontar_lo_de_dentro() {
            let mut dentro = bloque("dm-3", 99, "/", &["/run/media/ana/SECRETO"]);
            dentro.respaldo = "sdb1".into();
            let b = [
                dentro,
                bloque("sdb", 16, "usb", &[]),
                bloque("sdb1", 17, "usb", &[]),
            ];
            assert_eq!(
                planear(&b, &[lapiz()], Some(16)),
                Ok(vec![
                    Paso::Desmontar("dm-3".into()),
                    Paso::CerrarCifrado("sdb1".into()),
                    Paso::CortarCorriente("usb".into()),
                ])
            );
        }

        #[test]
        fn a_un_lector_de_tarjetas_no_se_le_corta_la_corriente() {
            let b = [bloque("sdb", 16, "usb", &["/mnt/sd"])];
            let expulsar = Ok(vec![
                Paso::Desmontar("sdb".into()),
                Paso::Expulsar("usb".into()),
            ]);
            let tarjeta = Unidad {
                medio: "flash_sd".into(),
                ..lapiz()
            };
            assert_eq!(planear(&b, &[tarjeta], Some(16)), expulsar);
            let otra = Unidad {
                ruta: "otra".into(),
                ..lapiz()
            };
            assert_eq!(planear(&b, &[lapiz(), otra], Some(16)), expulsar);
        }

        #[test]
        fn no_toca_un_disco_del_que_vive_el_sistema() {
            let b = [
                bloque("sdb1", 17, "usb", &["/mnt/datos"]),
                bloque("sdb2", 18, "usb", &["/home"]),
            ];
            assert!(matches!(
                planear(&b, &[lapiz()], Some(17)),
                Err(ErrorAccion::Rechazado(_))
            ));
        }

        #[test]
        fn un_disco_que_udisks_no_conoce() {
            for n in [None, Some(16)] {
                assert!(matches!(
                    planear(&[sistema()], &[lapiz()], n),
                    Err(ErrorAccion::NoDisponible(_))
                ));
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod sistema {
    use super::super::lanzar;
    use super::ErrorAccion;
    use crate::DiscoFisico;

    pub(super) fn expulsar(disco: &DiscoFisico) -> Result<(), ErrorAccion> {
        let bsd = nombre_bsd(&disco.id.0)?;
        lanzar("/usr/sbin/diskutil", &["eject", bsd]).map_err(clasificar)
    }

    /// Solo `diskN`: nada más llega a `diskutil`.
    fn nombre_bsd(id: &str) -> Result<&str, ErrorAccion> {
        id.strip_prefix("disk")
            .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            .map(|_| id)
            .ok_or_else(|| ErrorAccion::NoDisponible(format!("no es un disco local: {id}")))
    }

    /// `diskutil` dice «Unmount … failed: … dissented by PID 123 (…)» si un
    /// programa lo usa.
    fn clasificar(e: ErrorAccion) -> ErrorAccion {
        match e {
            ErrorAccion::Rechazado(t)
                if ["dissented", "could not be unmounted", "in use", "busy"]
                    .iter()
                    .any(|p| t.contains(p)) =>
            {
                ErrorAccion::Ocupado(t)
            }
            otro => otro,
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn solo_discos_enteros() {
            assert_eq!(nombre_bsd("disk4"), Ok("disk4"));
            for malo in ["disk", "disk4s1", "red:servidor", "-disk4", "disk4 x"] {
                assert!(nombre_bsd(malo).is_err(), "{malo}");
            }
        }

        #[test]
        fn ocupado() {
            let t = "Unmount of disk4 failed: at least one volume could not be unmounted";
            assert_eq!(
                clasificar(ErrorAccion::Rechazado(t.into())),
                ErrorAccion::Ocupado(t.into())
            );
        }
    }
}

#[cfg(windows)]
mod sistema {
    use std::fs::OpenOptions;
    use std::mem::{offset_of, size_of, size_of_val};
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Devices::DeviceAndDriverInstallation as di;
    use windows_sys::Win32::Storage::FileSystem as sf;
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Ioctl as ctl;

    use super::ErrorAccion;
    use crate::DiscoFisico;

    /// Antepasados que se miran hasta dar con el que se puede quitar.
    const PASOS_MAXIMOS: usize = 4;

    pub(super) fn expulsar(disco: &DiscoFisico) -> Result<(), ErrorAccion> {
        let numero = numero(&disco.id.0).ok_or_else(|| {
            ErrorAccion::NoDisponible(format!("no es un disco local: {}", disco.id))
        })?;
        let nodo = nodo_del_disco(numero)
            .and_then(nodo_extraible)
            .ok_or_else(|| {
                ErrorAccion::NoDisponible("Windows no ofrece expulsar este disco".to_owned())
            })?;
        pedir_expulsion(nodo)
    }

    /// `PhysicalDrive2` → 2.
    fn numero(id: &str) -> Option<u32> {
        id.strip_prefix("PhysicalDrive")?.parse().ok()
    }

    /// Lista de dispositivos de SetupAPI; se libera al soltarla.
    struct Lista(di::HDEVINFO);

    impl Drop for Lista {
        fn drop(&mut self) {
            // SAFETY: la dio SetupDiGetClassDevsW y solo se libera aquí.
            unsafe { di::SetupDiDestroyDeviceInfoList(self.0) };
        }
    }

    /// El nodo de Plug and Play del disco `numero`.
    fn nodo_del_disco(numero: u32) -> Option<u32> {
        let clase = ctl::GUID_DEVINTERFACE_DISK;
        // SAFETY: el GUID vive durante la llamada; lo demás puede ser nulo.
        let h = unsafe {
            di::SetupDiGetClassDevsW(
                &clase,
                null(),
                null_mut(),
                di::DIGCF_PRESENT | di::DIGCF_DEVICEINTERFACE,
            )
        };
        // INVALID_HANDLE_VALUE.
        if h == -1 {
            return None;
        }
        let lista = Lista(h);
        for i in 0.. {
            let mut interfaz = di::SP_DEVICE_INTERFACE_DATA {
                cbSize: u32::try_from(size_of::<di::SP_DEVICE_INTERFACE_DATA>()).ok()?,
                ..Default::default()
            };
            // SAFETY: la lista es válida y `interfaz` lleva su tamaño.
            let ok = unsafe {
                di::SetupDiEnumDeviceInterfaces(lista.0, null(), &clase, i, &mut interfaz)
            };
            if ok == 0 {
                return None; // No hay más.
            }
            if let Some((ruta, nodo)) = detalle(&lista, &interfaz)
                && numero_de(&ruta) == Some(numero)
            {
                return Some(nodo);
            }
        }
        None
    }

    /// Ruta (`\\?\usbstor#…`) y nodo de una interfaz de disco.
    fn detalle(lista: &Lista, interfaz: &di::SP_DEVICE_INTERFACE_DATA) -> Option<(String, u32)> {
        // u32 para que el buffer tenga la alineación de la estructura.
        let mut buf = vec![0u32; 1024];
        let tamano = u32::try_from(size_of_val(buf.as_slice())).ok()?;
        buf[0] = u32::try_from(size_of::<di::SP_DEVICE_INTERFACE_DETAIL_DATA_W>()).ok()?;
        let mut dispositivo = di::SP_DEVINFO_DATA {
            cbSize: u32::try_from(size_of::<di::SP_DEVINFO_DATA>()).ok()?,
            ..Default::default()
        };
        // SAFETY: `cbSize` (el primer campo) está puesto, el buffer está
        // alineado y tiene el tamaño que se pasa, y `dispositivo` es escribible.
        let ok = unsafe {
            di::SetupDiGetDeviceInterfaceDetailW(
                lista.0,
                interfaz,
                buf.as_mut_ptr().cast(),
                tamano,
                null_mut(),
                &mut dispositivo,
            )
        };
        if ok == 0 {
            return None;
        }
        let inicio = offset_of!(di::SP_DEVICE_INTERFACE_DETAIL_DATA_W, DevicePath) / 2;
        let letras: Vec<u16> = buf
            .iter()
            .flat_map(|v| {
                let b = v.to_ne_bytes();
                [
                    u16::from_ne_bytes([b[0], b[1]]),
                    u16::from_ne_bytes([b[2], b[3]]),
                ]
            })
            .skip(inicio)
            .take_while(|&c| c != 0)
            .collect();
        Some((String::from_utf16_lossy(&letras), dispositivo.DevInst))
    }

    /// El N de `PhysicalDriveN` de una interfaz (sin pedir derechos).
    fn numero_de(ruta: &str) -> Option<u32> {
        let f = OpenOptions::new()
            .access_mode(0)
            .share_mode(sf::FILE_SHARE_READ | sf::FILE_SHARE_WRITE)
            .open(ruta)
            .ok()?;
        let mut n = ctl::STORAGE_DEVICE_NUMBER::default();
        let mut devueltos = 0u32;
        // SAFETY: el handle vive hasta el final de la función y `n` es
        // escribible con el tamaño que se pasa; sin OVERLAPPED.
        let ok = unsafe {
            DeviceIoControl(
                f.as_raw_handle(),
                ctl::IOCTL_STORAGE_GET_DEVICE_NUMBER,
                null(),
                0,
                (&raw mut n).cast(),
                u32::try_from(size_of::<ctl::STORAGE_DEVICE_NUMBER>()).ok()?,
                &mut devueltos,
                null_mut(),
            )
        };
        (ok != 0).then_some(n.DeviceNumber)
    }

    /// El primer nodo, desde el disco hacia arriba, que Windows deja quitar
    /// (en una memoria USB, su padre: el dispositivo USB).
    fn nodo_extraible(disco: u32) -> Option<u32> {
        let mut nodo = disco;
        for _ in 0..PASOS_MAXIMOS {
            if es_extraible(nodo) {
                return Some(nodo);
            }
            let mut padre = 0u32;
            // SAFETY: `padre` es escribible y `nodo` lo dio el sistema.
            if unsafe { di::CM_Get_Parent(&mut padre, nodo, 0) } != di::CR_SUCCESS {
                return None;
            }
            nodo = padre;
        }
        None
    }

    fn es_extraible(nodo: u32) -> bool {
        let mut capacidades = 0u32;
        let mut tamano = 4u32;
        // SAFETY: CM_DRP_CAPABILITIES es un DWORD: caben los 4 bytes que se
        // anuncian; el tipo no se pide.
        let r = unsafe {
            di::CM_Get_DevNode_Registry_PropertyW(
                nodo,
                di::CM_DRP_CAPABILITIES,
                null_mut(),
                (&raw mut capacidades).cast(),
                &mut tamano,
                0,
            )
        };
        r == di::CR_SUCCESS && capacidades & (di::CM_DEVCAP_REMOVABLE as u32) != 0
    }

    fn pedir_expulsion(nodo: u32) -> Result<(), ErrorAccion> {
        let mut veto = di::PNP_VetoTypeUnknown;
        let mut nombre = [0u16; 260];
        // SAFETY: los dos buffers son escribibles y se pasa la capacidad del
        // segundo. Con ellos, Windows no enseña su propio aviso.
        let r = unsafe {
            di::CM_Request_Device_EjectW(
                nodo,
                &mut veto,
                nombre.as_mut_ptr(),
                nombre.len() as u32,
                0,
            )
        };
        if r == di::CR_SUCCESS {
            return Ok(());
        }
        let fin = nombre.iter().position(|&c| c == 0).unwrap_or(nombre.len());
        let quien = String::from_utf16_lossy(&nombre[..fin]);
        Err(if r == di::CR_REMOVE_VETOED && de_uso(veto) {
            ErrorAccion::Ocupado(if quien.is_empty() {
                "un programa tiene ficheros abiertos".to_owned()
            } else {
                quien
            })
        } else {
            ErrorAccion::Rechazado(format!(
                "Windows no lo permite (código {r}, veto {veto}) {quien}"
            ))
        })
    }

    /// Vetos que significan «alguien lo está usando».
    fn de_uso(veto: di::PNP_VETO_TYPE) -> bool {
        [
            di::PNP_VetoPendingClose,
            di::PNP_VetoWindowsApp,
            di::PNP_VetoWindowsService,
            di::PNP_VetoOutstandingOpen,
            di::PNP_VetoDevice,
            di::PNP_VetoTypeUnknown,
        ]
        .contains(&veto)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn numero_del_disco() {
            assert_eq!(numero("PhysicalDrive12"), Some(12));
            assert_eq!(numero("red:servidor"), None);
        }

        #[test]
        fn vetos() {
            assert!(de_uso(di::PNP_VetoOutstandingOpen));
            assert!(!de_uso(di::PNP_VetoInsufficientRights));
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod sistema {
    use super::ErrorAccion;
    use crate::DiscoFisico;

    pub(super) fn expulsar(_disco: &DiscoFisico) -> Result<(), ErrorAccion> {
        Err(ErrorAccion::NoDisponible(
            "no hay forma de expulsar en este sistema".to_owned(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ClaseDisco;

    #[test]
    fn solo_un_disco_extraible() {
        let mut usb = DiscoFisico::nuevo("8:16", ClaseDisco::Usb);
        usb.extraible = true;
        let interno = DiscoFisico::nuevo("259:0", ClaseDisco::Nvme);
        assert_eq!(unico_extraible(std::slice::from_ref(&usb)), Ok(&usb));
        assert!(unico_extraible(std::slice::from_ref(&interno)).is_err());
        assert!(unico_extraible(&[usb.clone(), interno]).is_err());
        assert!(unico_extraible(&[usb.clone(), usb]).is_err());
        assert!(unico_extraible(&[]).is_err());
    }
}
