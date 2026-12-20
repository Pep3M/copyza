// SPDX-License-Identifier: GPL-3.0-or-later

//! Discos físicos en macOS: `statfs` da el nodo montado (`f_mntfromname`,
//! `/dev/disk3s1s1`) y su sistema de ficheros; IOKit (FFI directa, sin crates)
//! da el resto. Desde el `IOMedia` de ese BSD name se sube por el plano
//! `IOService` hasta el dispositivo de almacenamiento:
//!
//! ```text
//! disk3s1 (AppleAPFSVolume) → disk3 (contenedor APFS, «Whole») →
//! AppleAPFSContainer → disk0s2 (almacén físico) → disk0 (IOMedia «Whole») →
//! IOBlockStorageDriver → IONVMeBlockStorageDevice («Device Characteristics»,
//! «Protocol Characteristics»)
//! ```
//!
//! El disco es el `IOMedia` «Whole» más alto de la cadena (el más cercano al
//! hardware) y la clase sale de `Physical Interconnect` (USB, PCI-Express,
//! Apple Fabric, SATA, Thunderbolt…) y `Medium Type` (Solid State o
//! Rotational).

use std::ffi::{CStr, CString, c_char, c_void};
use std::mem::MaybeUninit;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use super::{ClaseDisco, DiscoFisico, IdDisco};

type CFTypeRef = *const c_void;
type CFAllocatorRef = *const c_void;
type CFTypeID = usize;
type CFIndex = isize;
type IoObject = u32;
type KernReturn = i32;

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
/// `kIOMainPortDefault` (`MACH_PORT_NULL`).
const PUERTO_PRINCIPAL: u32 = 0;
const PLANO_IOSERVICE: &CStr = c"IOService";
/// Pasos máximos al subir por el registro.
const PASOS_MAXIMOS: usize = 64;

/// Sistemas de ficheros de red de macOS.
const DE_RED: &[&str] = &["smbfs", "nfs", "afpfs", "webdav", "ftp", "cifs", "osxfuse"];

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithCString(
        alloc: CFAllocatorRef,
        s: *const c_char,
        encoding: u32,
    ) -> CFTypeRef;
    fn CFStringGetCString(s: CFTypeRef, buffer: *mut c_char, size: CFIndex, encoding: u32) -> u8;
    fn CFGetTypeID(cf: CFTypeRef) -> CFTypeID;
    fn CFStringGetTypeID() -> CFTypeID;
    fn CFBooleanGetTypeID() -> CFTypeID;
    fn CFDictionaryGetTypeID() -> CFTypeID;
    fn CFBooleanGetValue(b: CFTypeRef) -> u8;
    fn CFDictionaryGetValue(d: CFTypeRef, clave: *const c_void) -> *const c_void;
    fn CFRelease(cf: CFTypeRef);
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOBSDNameMatching(puerto: u32, opciones: u32, nombre: *const c_char) -> *mut c_void;
    fn IOServiceGetMatchingService(puerto: u32, filtro: *mut c_void) -> IoObject;
    fn IORegistryEntryGetParentEntry(
        entrada: IoObject,
        plano: *const c_char,
        madre: *mut IoObject,
    ) -> KernReturn;
    fn IORegistryEntryCreateCFProperty(
        entrada: IoObject,
        clave: CFTypeRef,
        alloc: CFAllocatorRef,
        opciones: u32,
    ) -> CFTypeRef;
    fn IOObjectConformsTo(objeto: IoObject, clase: *const c_char) -> i32;
    fn IOObjectRelease(objeto: IoObject) -> KernReturn;
}

/// Un objeto de CoreFoundation propio (regla «Create»): se libera al soltarlo.
struct Cf(CFTypeRef);

impl Drop for Cf {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` viene de una función «Create» o «Copy» y es
            // nuestro; se libera una sola vez.
            unsafe { CFRelease(self.0) }
        }
    }
}

impl Cf {
    fn cadena(s: &CStr) -> Option<Self> {
        // SAFETY: `s` es una cadena C válida terminada en NUL; el asignador
        // nulo es el de por defecto.
        let p = unsafe {
            CFStringCreateWithCString(std::ptr::null(), s.as_ptr(), K_CF_STRING_ENCODING_UTF8)
        };
        (!p.is_null()).then_some(Self(p))
    }
}

/// Un objeto de IOKit propio: se libera al soltarlo.
struct Io(IoObject);

impl Drop for Io {
    fn drop(&mut self) {
        if self.0 != 0 {
            // SAFETY: `self.0` es un objeto de IOKit con una referencia
            // nuestra; se libera una sola vez.
            unsafe { IOObjectRelease(self.0) };
        }
    }
}

impl Io {
    fn es(&self, clase: &CStr) -> bool {
        // SAFETY: objeto válido y cadena C terminada en NUL.
        unsafe { IOObjectConformsTo(self.0, clase.as_ptr()) != 0 }
    }

    fn madre(&self) -> Option<Io> {
        let mut m: IoObject = 0;
        // SAFETY: objeto válido, plano terminado en NUL y `m` es un puntero
        // válido donde IOKit deja la madre (con una referencia nuestra).
        let r = unsafe { IORegistryEntryGetParentEntry(self.0, PLANO_IOSERVICE.as_ptr(), &mut m) };
        (r == 0 && m != 0).then_some(Io(m))
    }

    /// Una propiedad (copia propia).
    fn propiedad(&self, clave: &CStr) -> Option<Cf> {
        let k = Cf::cadena(clave)?;
        // SAFETY: objeto válido y clave CFString válida; el resultado sigue
        // la regla «Create» (lo libera `Cf`).
        let p = unsafe { IORegistryEntryCreateCFProperty(self.0, k.0, std::ptr::null(), 0) };
        (!p.is_null()).then_some(Cf(p))
    }
}

/// Texto de un CFString (sin tomar propiedad).
fn texto(cf: CFTypeRef) -> Option<String> {
    // SAFETY: `cf` es un objeto CF válido (no nulo).
    if cf.is_null() || unsafe { CFGetTypeID(cf) != CFStringGetTypeID() } {
        return None;
    }
    let mut buf = [0 as c_char; 512];
    // SAFETY: `cf` es un CFString; el buffer tiene el tamaño que se pasa.
    let ok = unsafe {
        CFStringGetCString(
            cf,
            buf.as_mut_ptr(),
            buf.len() as CFIndex,
            K_CF_STRING_ENCODING_UTF8,
        )
    };
    if ok == 0 {
        return None;
    }
    // SAFETY: CFStringGetCString deja una cadena terminada en NUL en `buf`.
    let s = unsafe { CStr::from_ptr(buf.as_ptr()) };
    let s = s.to_string_lossy().trim().to_owned();
    (!s.is_empty()).then_some(s)
}

/// Valor de un CFBoolean (sin tomar propiedad).
fn booleano(cf: CFTypeRef) -> Option<bool> {
    // SAFETY: `cf` es un objeto CF válido (no nulo).
    if cf.is_null() || unsafe { CFGetTypeID(cf) != CFBooleanGetTypeID() } {
        return None;
    }
    // SAFETY: `cf` es un CFBoolean.
    Some(unsafe { CFBooleanGetValue(cf) } != 0)
}

/// Texto de `clave` dentro del diccionario `dic` (sin tomar propiedad).
fn en_diccionario(dic: &Cf, clave: &CStr) -> Option<String> {
    // SAFETY: `dic.0` es un objeto CF válido.
    if unsafe { CFGetTypeID(dic.0) != CFDictionaryGetTypeID() } {
        return None;
    }
    let k = Cf::cadena(clave)?;
    // SAFETY: diccionario y clave válidos; el valor devuelto no es nuestro
    // (regla «Get») y vive lo que viva `dic`.
    let v = unsafe { CFDictionaryGetValue(dic.0, k.0) };
    texto(v)
}

/// `statfs`: (`f_mntfromname`, `f_fstypename`).
fn montaje(ruta: &Path) -> Option<(String, String)> {
    let c = CString::new(ruta.as_os_str().as_bytes()).ok()?;
    let mut st = MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: ruta C válida y `st` apunta a memoria del tamaño de `statfs`.
    if unsafe { libc::statfs(c.as_ptr(), st.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: statfs devolvió 0, así que rellenó `st`.
    let st = unsafe { st.assume_init() };
    // SAFETY: los dos campos son cadenas C terminadas en NUL dentro del
    // propio struct.
    let (origen, tipo) = unsafe {
        (
            CStr::from_ptr(st.f_mntfromname.as_ptr()),
            CStr::from_ptr(st.f_fstypename.as_ptr()),
        )
    };
    Some((
        origen.to_string_lossy().into_owned(),
        tipo.to_string_lossy().into_owned(),
    ))
}

pub(super) fn discos(ruta: &Path) -> Vec<DiscoFisico> {
    let Some((origen, tipo)) = montaje(ruta) else {
        return Vec::new();
    };
    if DE_RED.contains(&tipo.as_str()) || tipo.starts_with("macfuse") {
        return vec![DiscoFisico::nuevo(format!("red:{origen}"), ClaseDisco::Red)];
    }
    let Some(bsd) = origen.strip_prefix("/dev/") else {
        return vec![DiscoFisico::desconocido(format!("volumen:{origen}"))];
    };
    vec![disco_de_bsd(bsd)]
}

/// Sube desde el `IOMedia` de `bsd` hasta el dispositivo físico.
fn disco_de_bsd(bsd: &str) -> DiscoFisico {
    let desconocido = || DiscoFisico::desconocido(format!("volumen:{bsd}"));
    let Ok(c) = CString::new(bsd) else {
        return desconocido();
    };
    // SAFETY: cadena C válida. IOServiceGetMatchingService consume el
    // diccionario (también si es nulo, que no hace nada).
    let servicio = unsafe {
        let filtro = IOBSDNameMatching(PUERTO_PRINCIPAL, 0, c.as_ptr());
        if filtro.is_null() {
            return desconocido();
        }
        IOServiceGetMatchingService(PUERTO_PRINCIPAL, filtro)
    };
    if servicio == 0 {
        return desconocido();
    }
    let mut actual = Io(servicio);
    let mut entero: Option<String> = None;
    let mut extraible = false;
    let mut caracteristicas: Option<Cf> = None;
    let mut protocolo: Option<Cf> = None;
    for _ in 0..PASOS_MAXIMOS {
        if actual.es(c"IOMedia")
            && actual
                .propiedad(c"Whole")
                .and_then(|w| booleano(w.0))
                .unwrap_or(false)
        {
            entero = actual
                .propiedad(c"BSD Name")
                .and_then(|n| texto(n.0))
                .or(entero);
            extraible = [c"Removable", c"Ejectable"].iter().any(|k| {
                actual
                    .propiedad(k)
                    .and_then(|v| booleano(v.0))
                    .unwrap_or(false)
            });
        }
        if caracteristicas.is_none() {
            caracteristicas = actual.propiedad(c"Device Characteristics");
        }
        if protocolo.is_none() {
            protocolo = actual.propiedad(c"Protocol Characteristics");
        }
        if caracteristicas.is_some() && protocolo.is_some() {
            break;
        }
        match actual.madre() {
            Some(m) => actual = m,
            None => break,
        }
    }
    let medio = caracteristicas
        .as_ref()
        .and_then(|d| en_diccionario(d, c"Medium Type"));
    let modelo = caracteristicas
        .as_ref()
        .and_then(|d| en_diccionario(d, c"Product Name"));
    let conexion = protocolo
        .as_ref()
        .and_then(|d| en_diccionario(d, c"Physical Interconnect"));
    let externo = protocolo
        .as_ref()
        .and_then(|d| en_diccionario(d, c"Physical Interconnect Location"))
        .is_some_and(|l| l.eq_ignore_ascii_case("External"));
    let rotacional = match medio.as_deref() {
        Some("Rotational") => Some(true),
        Some("Solid State") => Some(false),
        _ => None,
    };
    let (clase, capas) = clasificar(conexion.as_deref(), rotacional);
    DiscoFisico {
        id: IdDisco(entero.unwrap_or_else(|| bsd.to_owned())),
        clase,
        rotacional,
        extraible: extraible || externo || clase == ClaseDisco::Usb,
        modelo,
        planificador_es: None,
        capas,
    }
}

/// Clase según la conexión física y el medio.
fn clasificar(conexion: Option<&str>, rotacional: Option<bool>) -> (ClaseDisco, Vec<String>) {
    let por_medio = match rotacional {
        Some(true) => ClaseDisco::Hdd,
        Some(false) => ClaseDisco::Ssd,
        None => ClaseDisco::Desconocido,
    };
    let c = conexion.unwrap_or("").to_ascii_lowercase();
    let clase = if c.contains("usb") || c.contains("secure digital") {
        ClaseDisco::Usb
    } else if c.contains("virtual") {
        // Imagen de disco (hdiutil): el disco de verdad es el del fichero.
        return (ClaseDisco::Desconocido, vec!["imagen de disco".to_owned()]);
    } else if (c.contains("pci")
        || c.contains("fabric")
        || c.contains("nvme")
        || c.contains("thunderbolt"))
        && rotacional != Some(true)
    {
        // PCIe, NVMe, el SSD interno de Apple Silicon («Apple Fabric») o una
        // caja Thunderbolt (casi siempre NVMe).
        ClaseDisco::Nvme
    } else {
        por_medio
    };
    (clase, Vec::new())
}

#[cfg(test)]
mod pruebas {
    use super::*;

    #[test]
    fn clases_por_conexion() {
        assert_eq!(
            clasificar(Some("Apple Fabric"), Some(false)).0,
            ClaseDisco::Nvme
        );
        assert_eq!(
            clasificar(Some("PCI-Express"), Some(false)).0,
            ClaseDisco::Nvme
        );
        assert_eq!(clasificar(Some("USB"), Some(false)).0, ClaseDisco::Usb);
        assert_eq!(clasificar(Some("SATA"), Some(true)).0, ClaseDisco::Hdd);
        assert_eq!(clasificar(Some("SATA"), Some(false)).0, ClaseDisco::Ssd);
        assert_eq!(
            clasificar(Some("Virtual Interface"), None).0,
            ClaseDisco::Desconocido
        );
        assert_eq!(clasificar(None, None).0, ClaseDisco::Desconocido);
    }

    #[test]
    fn raiz_del_sistema() {
        let d = discos(Path::new("/"));
        assert_eq!(d.len(), 1, "{d:?}");
        assert!(d[0].id.0.starts_with("disk"), "{d:?}");
    }
}
