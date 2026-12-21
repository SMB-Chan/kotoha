//! `kotoha_tsf.dll` — Native Windows Text Services Framework (TSF) Japanese IME DLL.
//!
//! Exports standard COM in-process server entrypoints:
//! - `DllMain`
//! - `DllGetClassObject`
//! - `DllCanUnloadNow`
//! - `DllRegisterServer`
//! - `DllUnregisterServer`

#![cfg(windows)]

pub mod candidate_window;
pub mod client;
pub mod display_attr;
pub mod edit_session;
pub mod guids;
pub mod keymap;
pub mod langbar;
pub mod mode_indicator;
pub mod register;
pub mod text_service;
pub mod ui_config;

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering};

use windows::Win32::Foundation::{
    BOOL, CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_INVALIDARG, HINSTANCE, S_FALSE, S_OK,
};
use windows::Win32::System::Com::{IClassFactory, IClassFactory_Impl};
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::System::SystemServices::DLL_PROCESS_ATTACH;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows_core::{Error, GUID, HRESULT, Interface, IUnknown, PCWSTR, Result, implement};

use crate::guids::CLSID_KOTOHA_TEXT_SERVICE;
use crate::text_service::KotohaTextService;

static DLL_HINSTANCE: AtomicIsize = AtomicIsize::new(0);
static DLL_REF_COUNT: AtomicUsize = AtomicUsize::new(0);

pub fn dll_hinstance() -> HINSTANCE {
    HINSTANCE(DLL_HINSTANCE.load(Ordering::Relaxed) as *mut c_void)
}

pub fn inc_dll_ref() {
    DLL_REF_COUNT.fetch_add(1, Ordering::Relaxed);
}

pub fn dec_dll_ref() {
    DLL_REF_COUNT.fetch_sub(1, Ordering::Relaxed);
}

fn read_hklm_kotoha_path(value_name: &str) -> Option<PathBuf> {
    let sub: Vec<u16> = "SOFTWARE\\Kotoha\0".encode_utf16().collect();
    let val: Vec<u16> = format!("{value_name}\0").encode_utf16().collect();
    let mut buf = vec![0u16; 512];
    let mut size = (buf.len() * 2) as u32;
    let ok = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(sub.as_ptr()),
            PCWSTR(val.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast::<c_void>()),
            Some(&mut size),
        )
    };
    if ok.is_ok() {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        if len > 0 {
            return Some(PathBuf::from(String::from_utf16_lossy(&buf[..len])));
        }
    }
    None
}

pub fn launch_settings_gui() {
    launch_settings_with_args("");
}

pub fn launch_settings_with_args(extra_args: &str) {
    let mut candidates: Vec<PathBuf> = Vec::new();
    // 1. Check registry InstallDir and RepoDir.
    if let Some(dir) = read_hklm_kotoha_path("InstallDir") {
        candidates.push(dir.join("kotoha-settings.exe"));
    }
    if let Some(repo) = read_hklm_kotoha_path("RepoDir") {
        candidates.push(repo.join("windows").join("target").join("release").join("kotoha-settings.exe"));
        candidates.push(repo.join("windows").join("target").join("debug").join("kotoha-settings.exe"));
        candidates.push(repo.join("kotoha-settings.exe"));
        candidates.push(repo.join("windows").join("gui").join("kotoha_settings.py"));
        candidates.push(repo.join("kotoha.ps1"));
    }
    // 2. Fallback relative to the loaded DLL path.
    if let Some(dir) = register::dll_path().parent() {
        candidates.push(dir.join("kotoha-settings.exe"));
        for anc in dir.ancestors().take(4) {
            candidates.push(anc.join("windows").join("target").join("release").join("kotoha-settings.exe"));
            candidates.push(anc.join("windows").join("gui").join("kotoha_settings.py"));
            candidates.push(anc.join("kotoha.ps1"));
        }
    }

    for path in candidates {
        if !path.exists() {
            continue;
        }
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        let (file_w, params_w): (Vec<u16>, Vec<u16>) = if ext.eq_ignore_ascii_case("py") {
            (
                "pythonw.exe\0".encode_utf16().collect(),
                format!("\"{}\"\0", path.display()).encode_utf16().collect(),
            )
        } else if ext.eq_ignore_ascii_case("ps1") {
            let suffix = if extra_args.is_empty() {
                String::new()
            } else {
                format!(" {extra_args}")
            };
            (
                "powershell.exe\0".encode_utf16().collect(),
                format!(
                    "-NoProfile -WindowStyle Hidden -ExecutionPolicy Bypass -File \"{}\" settings{suffix}\0",
                    path.display()
                )
                .encode_utf16()
                .collect(),
            )
        } else {
            (
                format!("{}\0", path.display()).encode_utf16().collect(),
                format!("{extra_args}\0").encode_utf16().collect(),
            )
        };
        let open_w: Vec<u16> = "open\0".encode_utf16().collect();
        unsafe {
            ShellExecuteW(
                None,
                PCWSTR(open_w.as_ptr()),
                PCWSTR(file_w.as_ptr()),
                PCWSTR(params_w.as_ptr()),
                None,
                SW_SHOWNORMAL,
            );
        }
        break;
    }
}

#[implement(IClassFactory)]
struct KotohaClassFactory;

impl IClassFactory_Impl for KotohaClassFactory_Impl {
    fn CreateInstance(
        &self,
        punkouter: Option<&IUnknown>,
        riid: *const GUID,
        ppvobject: *mut *mut c_void,
    ) -> Result<()> {
        if ppvobject.is_null() || riid.is_null() {
            return Err(Error::from(E_INVALIDARG));
        }
        unsafe {
            *ppvobject = std::ptr::null_mut();
        }
        if punkouter.is_some() {
            return Err(Error::from(CLASS_E_NOAGGREGATION));
        }
        let service: IUnknown = KotohaTextService::new().into();
        let hr = unsafe { service.query(riid, ppvobject) };
        if hr.is_ok() {
            Ok(())
        } else {
            Err(Error::from(hr))
        }
    }

    fn LockServer(&self, flock: BOOL) -> Result<()> {
        if flock.as_bool() {
            inc_dll_ref();
        } else {
            dec_dll_ref();
        }
        Ok(())
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllMain(
    hinst: HINSTANCE,
    reason: u32,
    _reserved: *mut c_void,
) -> BOOL {
    if reason == DLL_PROCESS_ATTACH {
        DLL_HINSTANCE.store(hinst.0 as isize, Ordering::Relaxed);
    }
    BOOL(1)
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllGetClassObject(
    rclsid: *const GUID,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if rclsid.is_null() || riid.is_null() || ppv.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        *ppv = std::ptr::null_mut();
    }
    let clsid = unsafe { *rclsid };
    if clsid != CLSID_KOTOHA_TEXT_SERVICE {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let factory: IClassFactory = KotohaClassFactory.into();
    unsafe { factory.query(riid, ppv) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllCanUnloadNow() -> HRESULT {
    if DLL_REF_COUNT.load(Ordering::Relaxed) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllRegisterServer() -> HRESULT {
    match register::register_server() {
        Ok(()) => S_OK,
        Err(e) => e.code(),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllUnregisterServer() -> HRESULT {
    match register::unregister_server() {
        Ok(()) => S_OK,
        Err(e) => e.code(),
    }
}
