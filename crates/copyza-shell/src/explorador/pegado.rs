// SPDX-License-Identifier: GPL-3.0-or-later

//! Sustitución opcional de Ctrl+V en el Explorador (fase4 §3.3).
//!
//! Un proceso aparte, `copyza-app --pegado-explorador`, pone un gancho de
//! teclado de bajo nivel (`WH_KEYBOARD_LL`). Ese gancho **no se inyecta** en
//! el Explorador: Windows llama a este proceso, que tiene que contestar
//! enseguida. Si se cuelga o muere, Windows lo salta y el Explorador sigue
//! como siempre; nada de lo del Explorador cambia ni hay que repararlo al
//! quitarlo.
//!
//! Solo se toma la pulsación si se cumple todo esto:
//! - es Ctrl+V sin Mayúsculas, Alt ni Windows, y no la generó un programa;
//! - la ventana activa es del Explorador (`CabinetWClass`);
//! - el foco está en la lista de ficheros (`DirectUIHWND` dentro de
//!   `SHELLDLL_DefView`), no en la barra de direcciones, el buscador ni un
//!   nombre que se está editando;
//! - hay ficheros en el portapapeles (`CF_HDROP`).
//!
//! Entonces un hilo aparte pregunta al Explorador por COM (`IShellWindows`)
//! qué carpeta enseña esa vista y lanza `copyza-app --pegar-en CARPETA`. Si
//! no lo sabe (una carpeta virtual, como «Este equipo», o cualquier error),
//! **devuelve la pulsación** (`SendInput`) y pega el Explorador: nunca se
//! pierde un Ctrl+V. El gancho no hace nada lento: lo de COM, fuera de él.
//!
//! Se apaga sola: cada 5 s mira `SustituirPegado` en el registro y, si ya no
//! está (`copyza integrar quitar` o instalar sin la opción), sale.

use std::ffi::{OsString, c_void};
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::{null, null_mut};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, WPARAM,
};
use windows_sys::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
    VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT, VK_V,
};
use windows_sys::Win32::UI::Shell::Common::ITEMIDLIST;
use windows_sys::Win32::UI::Shell::{GPFIDL_DEFAULT, SHGetPathFromIDListEx};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GUITHREADINFO, GetClassNameW, GetForegroundWindow, GetGUIThreadInfo,
    GetMessageW, GetParent, GetWindowThreadProcessId, HC_ACTION, KBDLLHOOKSTRUCT, LLKHF_INJECTED,
    MSG, SetTimer, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_KEYDOWN, WM_TIMER,
};
use windows_sys::core::GUID;

use super::registro::ancho;
use super::{Raices, portapapeles, sustitucion_activa};

const CLSID_SHELL_WINDOWS: GUID = GUID::from_u128(0x9BA05972_F6A8_11CF_A442_00A0C90A8F39);
const IID_ISHELL_WINDOWS: GUID = GUID::from_u128(0x85CB6900_4D95_11CF_960C_0080C7F4EE85);
const IID_ISERVICE_PROVIDER: GUID = GUID::from_u128(0x6D5140C1_7436_11CE_8034_00AA006009FA);
const SID_STOP_LEVEL_BROWSER: GUID = GUID::from_u128(0x4C96BE40_915C_11CF_99D3_00AA004AE837);
const IID_ISHELL_BROWSER: GUID = GUID::from_u128(0x000214E2_0000_0000_C000_000000000046);
const IID_IFOLDER_VIEW: GUID = GUID::from_u128(0xCDE725B0_CCC9_4519_917E_325D72FAB4CE);
const IID_IPERSIST_FOLDER2: GUID = GUID::from_u128(0x1AC3D9F0_175C_11D1_95BE_00609797EA4F);

/// Lo que se marca en las pulsaciones devueltas (además, Windows las marca
/// como inyectadas y el gancho las deja pasar).
const MARCA_ENTRADA: usize = 0xC0B2_A000;

/// Dos Ctrl+V en menos de esto son uno (la tecla mantenida se repite).
const REBOTE: Duration = Duration::from_millis(700);

/// Al hilo de COM: la vista (`SHELLDLL_DefView`) donde se pulsó Ctrl+V. Se
/// vacía al salir para que el hilo termine.
static CANAL: OnceLock<Mutex<Option<Sender<usize>>>> = OnceLock::new();

/// El proceso residente. Devuelve el código de salida.
pub fn residente(app: &Path, raices: &Raices) -> i32 {
    if !sustitucion_activa(raices) {
        return 0;
    }
    let nombre = ancho(r"Local\CopyzaPegadoExplorador");
    // SAFETY: `nombre` acaba en cero; sin atributos de seguridad.
    let mutex = unsafe { CreateMutexW(null(), 0, nombre.as_ptr()) };
    if mutex.is_null() {
        return 1;
    }
    // SAFETY: justo después de `CreateMutexW`.
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        // Ya hay uno.
        // SAFETY: el asa es nuestra.
        unsafe { CloseHandle(mutex) };
        return 0;
    }
    let codigo = escuchar(app, raices);
    // SAFETY: el asa es nuestra.
    unsafe { CloseHandle(mutex) };
    codigo
}

fn escuchar(app: &Path, raices: &Raices) -> i32 {
    let (tx, rx) = mpsc::channel();
    if CANAL.set(Mutex::new(Some(tx))).is_err() {
        return 1;
    }
    let app = app.to_path_buf();
    let Ok(hilo) = std::thread::Builder::new()
        .name("copyza-pegado".to_owned())
        .spawn(move || trabajar(&rx, &app))
    else {
        return 1;
    };
    // SAFETY: el módulo de este ejecutable, que contiene `gancho`.
    let modulo = unsafe { GetModuleHandleW(null()) };
    // SAFETY: `gancho` cumple el contrato de HOOKPROC y vive todo el proceso.
    let g = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(gancho), modulo, 0) };
    let mut codigo = 0;
    if g.is_null() {
        codigo = 1;
    } else {
        // SAFETY: temporizador del hilo, sin ventana ni función.
        unsafe { SetTimer(null_mut(), 0, 5_000, None) };
        // SAFETY: MSG es una estructura C sin invariantes; todo ceros vale.
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        loop {
            // SAFETY: `msg` es una variable local; el bucle de mensajes es el
            // que hace que Windows llame al gancho.
            let r = unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) };
            if r <= 0 || (msg.message == WM_TIMER && !sustitucion_activa(raices)) {
                break;
            }
        }
        // SAFETY: el gancho es nuestro.
        unsafe { UnhookWindowsHookEx(g) };
    }
    // Sin emisor, el hilo de COM sale de su bucle.
    if let Some(c) = CANAL.get()
        && let Ok(mut c) = c.lock()
    {
        c.take();
    }
    let _ = hilo.join();
    codigo
}

fn pulsada(tecla: u16) -> bool {
    // SAFETY: sin punteros.
    unsafe { GetAsyncKeyState(i32::from(tecla)) < 0 }
}

/// El gancho de teclado. Tiene que ser rápido: nada de COM aquí.
unsafe extern "system" fn gancho(codigo: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // Un pánico no puede salir de una función `extern "system"` (abortaría).
    let tragar = std::panic::catch_unwind(|| {
        if codigo != HC_ACTION as i32 || wparam != WM_KEYDOWN as usize {
            return false;
        }
        // SAFETY: con HC_ACTION, `lparam` apunta a un KBDLLHOOKSTRUCT válido
        // durante la llamada.
        let k = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
        if k.vkCode != u32::from(VK_V) || k.flags & LLKHF_INJECTED != 0 {
            return false;
        }
        if !pulsada(VK_CONTROL)
            || [VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN]
                .into_iter()
                .any(pulsada)
        {
            return false;
        }
        let Some(vista) = vista_del_explorador() else {
            return false;
        };
        if !portapapeles::hay_ficheros() {
            return false;
        }
        CANAL
            .get()
            .and_then(|c| c.lock().ok())
            .and_then(|c| c.as_ref().map(|tx| tx.send(vista as usize).is_ok()))
            .unwrap_or(false)
    })
    .unwrap_or(false);
    if tragar {
        1
    } else {
        // SAFETY: se pasa la pulsación tal cual al siguiente gancho.
        unsafe { CallNextHookEx(null_mut(), codigo, wparam, lparam) }
    }
}

fn clase(h: HWND) -> String {
    let mut b = [0u16; 64];
    // SAFETY: `b` tiene 64 elementos.
    let n = unsafe { GetClassNameW(h, b.as_mut_ptr(), 64) };
    let n = usize::try_from(n).unwrap_or(0).min(b.len());
    String::from_utf16_lossy(&b[..n])
}

/// La vista de ficheros con el foco, si la ventana activa es del Explorador.
fn vista_del_explorador() -> Option<HWND> {
    // SAFETY: llamadas de consulta sobre ventanas; `info` es local y lleva su
    // tamaño en `cbSize`.
    unsafe {
        let activa = GetForegroundWindow();
        if activa.is_null() || clase(activa) != "CabinetWClass" {
            return None;
        }
        let hilo = GetWindowThreadProcessId(activa, null_mut());
        let mut info: GUITHREADINFO = std::mem::zeroed();
        info.cbSize = u32::try_from(std::mem::size_of::<GUITHREADINFO>()).ok()?;
        if GetGUIThreadInfo(hilo, &mut info) == 0 {
            return None;
        }
        let foco = info.hwndFocus;
        if foco.is_null() || clase(foco) != "DirectUIHWND" {
            return None;
        }
        let vista = GetParent(foco);
        (!vista.is_null() && clase(vista) == "SHELLDLL_DefView").then_some(vista)
    }
}

/// El hilo de COM: resuelve la carpeta y lanza la copia, o devuelve la
/// pulsación.
fn trabajar(rx: &Receiver<usize>, app: &Path) {
    // SAFETY: COM en este hilo (multihilo: solo hay llamadas a otro proceso).
    let com = unsafe { CoInitializeEx(null(), COINIT_MULTITHREADED as u32) } >= 0;
    let mut ultimo: Option<Instant> = None;
    for vista in rx {
        if ultimo.is_some_and(|u| u.elapsed() < REBOTE) {
            continue;
        }
        ultimo = Some(Instant::now());
        let lanzado = com
            && carpeta_de_vista(vista as HWND)
                .is_some_and(|c| Command::new(app).arg("--pegar-en").arg(c).spawn().is_ok());
        if !lanzado {
            devolver_pulsacion();
        }
    }
    if com {
        // SAFETY: emparejado con el `CoInitializeEx` que salió bien.
        unsafe { CoUninitialize() };
    }
}

/// Ctrl+V otra vez, marcado como inyectado: el gancho lo deja pasar y pega
/// el Explorador.
fn devolver_pulsacion() {
    let ctrl = pulsada(VK_CONTROL);
    let tecla = |vk: u16, arriba: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if arriba { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: MARCA_ENTRADA,
            },
        },
    };
    let mut v = Vec::with_capacity(4);
    if !ctrl {
        v.push(tecla(VK_CONTROL, false));
    }
    v.push(tecla(VK_V, false));
    v.push(tecla(VK_V, true));
    if !ctrl {
        v.push(tecla(VK_CONTROL, true));
    }
    let (Ok(n), Ok(tam)) = (
        u32::try_from(v.len()),
        i32::try_from(std::mem::size_of::<INPUT>()),
    ) else {
        return;
    };
    // SAFETY: `v` tiene `n` entradas de tamaño `tam`.
    unsafe { SendInput(n, v.as_ptr(), tam) };
}

/// Una interfaz COM con una referencia nuestra; se suelta con `Release`.
struct Com(*mut c_void);

type FnQueryInterface =
    unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32;
type FnRelease = unsafe extern "system" fn(*mut c_void) -> u32;

impl Com {
    /// SAFETY: `p` es nulo o una interfaz COM con una referencia que pasa a
    /// ser de este valor.
    unsafe fn de(p: *mut c_void) -> Option<Self> {
        (!p.is_null()).then_some(Self(p))
    }

    /// La entrada `i` de la tabla de métodos.
    ///
    /// SAFETY: la interfaz tiene al menos `i + 1` métodos.
    unsafe fn metodo(&self, i: usize) -> *const c_void {
        // SAFETY: el primer campo de una interfaz COM es su tabla de métodos.
        unsafe {
            let tabla = *(self.0 as *const *const *const c_void);
            *tabla.add(i)
        }
    }

    fn consultar(&self, iid: &GUID) -> Option<Com> {
        let mut p = null_mut();
        // SAFETY: QueryInterface es el método 0 de toda interfaz.
        unsafe {
            let f = std::mem::transmute::<*const c_void, FnQueryInterface>(self.metodo(0));
            if f(self.0, iid, &mut p) < 0 {
                return None;
            }
            Com::de(p)
        }
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: Release es el método 2 de toda interfaz; la referencia es
        // nuestra y se suelta una vez.
        unsafe {
            let f = std::mem::transmute::<*const c_void, FnRelease>(self.metodo(2));
            f(self.0);
        }
    }
}

/// `VARIANT` con un entero (`VT_I4`), del tamaño del de Windows: 16 bytes en
/// 32 bits y 24 en 64.
#[repr(C)]
#[derive(Clone, Copy)]
struct Variante {
    vt: u16,
    reservado: [u16; 3],
    valor: [u64; if cfg!(target_pointer_width = "64") {
        2
    } else {
        1
    }],
}

impl Variante {
    fn entero(i: i32) -> Self {
        let mut valor = [0; if cfg!(target_pointer_width = "64") {
            2
        } else {
            1
        }];
        valor[0] = u64::from(i.cast_unsigned());
        Self {
            vt: 3, // VT_I4
            reservado: [0; 3],
            valor,
        }
    }
}

/// La carpeta (del sistema de ficheros) que enseña la vista `vista`.
pub fn carpeta_de_vista(vista: HWND) -> Option<PathBuf> {
    type FnCuenta = unsafe extern "system" fn(*mut c_void, *mut i32) -> i32;
    type FnElemento = unsafe extern "system" fn(*mut c_void, Variante, *mut *mut c_void) -> i32;
    let mut p = null_mut();
    // SAFETY: CoCreateInstance con GUID válidos y un puntero local; los
    // métodos 7 (get_Count) y 8 (Item) son los de IShellWindows.
    unsafe {
        if CoCreateInstance(
            &CLSID_SHELL_WINDOWS,
            null_mut(),
            CLSCTX_ALL,
            &IID_ISHELL_WINDOWS,
            &mut p,
        ) < 0
        {
            return None;
        }
        let ventanas = Com::de(p)?;
        let cuenta = std::mem::transmute::<*const c_void, FnCuenta>(ventanas.metodo(7));
        let elemento = std::mem::transmute::<*const c_void, FnElemento>(ventanas.metodo(8));
        let mut n = 0;
        if cuenta(ventanas.0, &mut n) < 0 {
            return None;
        }
        for i in 0..n {
            let mut d = null_mut();
            if elemento(ventanas.0, Variante::entero(i), &mut d) < 0 {
                continue;
            }
            let Some(ventana) = Com::de(d) else { continue };
            if let Some(c) = carpeta_si_es(&ventana, vista) {
                return Some(c);
            }
        }
        None
    }
}

/// Si la ventana del Explorador `ventana` (un `IDispatch` de IShellWindows)
/// tiene activa la vista `vista`, su carpeta.
fn carpeta_si_es(ventana: &Com, vista: HWND) -> Option<PathBuf> {
    type FnServicio =
        unsafe extern "system" fn(*mut c_void, *const GUID, *const GUID, *mut *mut c_void) -> i32;
    type FnPuntero = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32;
    type FnVentana = unsafe extern "system" fn(*mut c_void, *mut HWND) -> i32;
    type FnCarpeta = unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32;
    type FnPidl = unsafe extern "system" fn(*mut c_void, *mut *mut ITEMIDLIST) -> i32;
    // SAFETY: cada método se llama en la interfaz que lo tiene, con el
    // índice de su tabla: IServiceProvider::QueryService (3),
    // IShellBrowser::QueryActiveShellView (15), IShellView::GetWindow (3),
    // IFolderView::GetFolder (5) e IPersistFolder2::GetCurFolder (5).
    unsafe {
        let servicios = ventana.consultar(&IID_ISERVICE_PROVIDER)?;
        let mut p = null_mut();
        let f = std::mem::transmute::<*const c_void, FnServicio>(servicios.metodo(3));
        if f(
            servicios.0,
            &SID_STOP_LEVEL_BROWSER,
            &IID_ISHELL_BROWSER,
            &mut p,
        ) < 0
        {
            return None;
        }
        let navegador = Com::de(p)?;
        let mut p = null_mut();
        let f = std::mem::transmute::<*const c_void, FnPuntero>(navegador.metodo(15));
        if f(navegador.0, &mut p) < 0 {
            return None;
        }
        let vista_activa = Com::de(p)?;
        let mut h: HWND = null_mut();
        let f = std::mem::transmute::<*const c_void, FnVentana>(vista_activa.metodo(3));
        if f(vista_activa.0, &mut h) < 0 || h != vista {
            return None;
        }
        let carpetas = vista_activa.consultar(&IID_IFOLDER_VIEW)?;
        let mut p = null_mut();
        let f = std::mem::transmute::<*const c_void, FnCarpeta>(carpetas.metodo(5));
        if f(carpetas.0, &IID_IPERSIST_FOLDER2, &mut p) < 0 {
            return None;
        }
        let persistente = Com::de(p)?;
        let mut pidl: *mut ITEMIDLIST = null_mut();
        let f = std::mem::transmute::<*const c_void, FnPidl>(persistente.metodo(5));
        if f(persistente.0, &mut pidl) < 0 || pidl.is_null() {
            return None;
        }
        let mut buf = vec![0u16; 32_768];
        let ok = SHGetPathFromIDListEx(pidl, buf.as_mut_ptr(), 32_768, GPFIDL_DEFAULT);
        CoTaskMemFree(pidl.cast_const().cast());
        if ok == 0 {
            return None; // carpeta virtual: «Este equipo», «Red», bibliotecas…
        }
        let largo = buf.iter().position(|&c| c == 0)?;
        Some(PathBuf::from(OsString::from_wide(&buf[..largo])))
    }
}
