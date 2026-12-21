//! COM + TSF profile & category registration (`DllRegisterServer` / `DllUnregisterServer`).

use std::ffi::c_void;
use std::path::PathBuf;

use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
    RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW,
};
use windows::Win32::UI::TextServices::{
    CLSID_TF_CategoryMgr, CLSID_TF_InputProcessorProfiles, GUID_TFCAT_DISPLAYATTRIBUTEPROVIDER,
    GUID_TFCAT_TIP_KEYBOARD, GUID_TFCAT_TIPCAP_COMLESS, GUID_TFCAT_TIPCAP_INPUTMODECOMPARTMENT,
    GUID_TFCAT_TIPCAP_SECUREMODE, GUID_TFCAT_TIPCAP_UIELEMENTENABLED, ITfCategoryMgr,
    ITfInputProcessorProfileMgr,
};
use windows_core::{GUID, PCWSTR, Result};

use crate::dll_hinstance;
use crate::guids::{
    CLSID_KOTOHA_TEXT_SERVICE, GUID_KOTOHA_PROFILE, GUID_TFCAT_TIPCAP_IMMERSIVESUPPORT,
    GUID_TFCAT_TIPCAP_SYSTRAYSUPPORT, LANGID_JAPANESE, format_guid_braced,
};

const KOTOHA_DISPLAY_NAME: &str = "Kotoha (ことは)";

const TSF_CATEGORIES: [GUID; 8] = [
    GUID_TFCAT_TIP_KEYBOARD,
    GUID_TFCAT_TIPCAP_SECUREMODE,
    GUID_TFCAT_TIPCAP_UIELEMENTENABLED,
    GUID_TFCAT_TIPCAP_INPUTMODECOMPARTMENT,
    GUID_TFCAT_TIPCAP_COMLESS,
    GUID_TFCAT_TIPCAP_IMMERSIVESUPPORT,
    GUID_TFCAT_TIPCAP_SYSTRAYSUPPORT,
    GUID_TFCAT_DISPLAYATTRIBUTEPROVIDER,
];

fn to_wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn dll_path() -> PathBuf {
    let mut buf = vec![0u16; 1024];
    let len = unsafe { GetModuleFileNameW(dll_hinstance(), &mut buf) } as usize;
    buf.truncate(len);
    PathBuf::from(String::from_utf16_lossy(&buf))
}

fn reg_set_sz(root: HKEY, subkey: &str, name: Option<&str>, val: &str) -> Result<()> {
    let sub_w = to_wide_nul(subkey);
    let mut hkey = HKEY::default();
    unsafe {
        RegCreateKeyExW(
            root,
            PCWSTR(sub_w.as_ptr()),
            0,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        )
        .ok()?;
    }
    let val_w = to_wide_nul(val);
    let val_bytes =
        unsafe { std::slice::from_raw_parts(val_w.as_ptr().cast::<u8>(), val_w.len() * 2) };
    let name_w = name.map(to_wide_nul);
    let name_ptr = match &name_w {
        Some(w) => PCWSTR(w.as_ptr()),
        None => PCWSTR::null(),
    };
    let res = unsafe { RegSetValueExW(hkey, name_ptr, 0, REG_SZ, Some(val_bytes)).ok() };
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    res
}

pub fn register_server() -> Result<()> {
    let dll = dll_path();
    let dll_str = dll.to_string_lossy().into_owned();
    let clsid = format_guid_braced(&CLSID_KOTOHA_TEXT_SERVICE);

    // 1. Register COM InprocServer32 under HKLM\SOFTWARE\Classes\CLSID\{...}
    let clsid_key = format!(r"SOFTWARE\Classes\CLSID\{clsid}");
    let inproc_key = format!(r"{clsid_key}\InprocServer32");
    reg_set_sz(HKEY_LOCAL_MACHINE, &clsid_key, None, KOTOHA_DISPLAY_NAME)?;
    reg_set_sz(HKEY_LOCAL_MACHINE, &inproc_key, None, &dll_str)?;
    reg_set_sz(HKEY_LOCAL_MACHINE, &inproc_key, Some("ThreadingModel"), "Apartment")?;

    // Store InstallDir so apps/tray/settings locate Kotoha assets cleanly.
    if let Some(dir) = dll.parent() {
        let _ = reg_set_sz(
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\Kotoha",
            Some("InstallDir"),
            &dir.to_string_lossy(),
        );
    }

    // 2. Register TSF Profile & Categories via COM.
    let com_init = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
    let reg_result = (|| -> Result<()> {
        let profile_mgr: ITfInputProcessorProfileMgr = unsafe {
            CoCreateInstance(
                &CLSID_TF_InputProcessorProfiles,
                None,
                CLSCTX_INPROC_SERVER,
            )?
        };
        let desc_u16: Vec<u16> = KOTOHA_DISPLAY_NAME.encode_utf16().collect();
        let icon_u16: Vec<u16> = dll_str.encode_utf16().collect();
        unsafe {
            profile_mgr.RegisterProfile(
                &CLSID_KOTOHA_TEXT_SERVICE,
                LANGID_JAPANESE,
                &GUID_KOTOHA_PROFILE,
                &desc_u16,
                &icon_u16,
                0,
                None,
                0,
                true,
                0,
            )?;
        }

        let cat_mgr: ITfCategoryMgr = unsafe {
            CoCreateInstance(&CLSID_TF_CategoryMgr, None, CLSCTX_INPROC_SERVER)?
        };
        for cat in &TSF_CATEGORIES {
            unsafe {
                cat_mgr.RegisterCategory(
                    &CLSID_KOTOHA_TEXT_SERVICE,
                    cat,
                    &CLSID_KOTOHA_TEXT_SERVICE,
                )?;
            }
        }
        Ok(())
    })();

    if com_init {
        unsafe {
            CoUninitialize();
        }
    }
    reg_result
}

pub fn unregister_server() -> Result<()> {
    let com_init = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
    unsafe {
        if let Ok(profile_mgr) = CoCreateInstance::<_, ITfInputProcessorProfileMgr>(
            &CLSID_TF_InputProcessorProfiles,
            None,
            CLSCTX_INPROC_SERVER,
        ) {
            let _ = profile_mgr.UnregisterProfile(
                &CLSID_KOTOHA_TEXT_SERVICE,
                LANGID_JAPANESE,
                &GUID_KOTOHA_PROFILE,
                0,
            );
        }
        if let Ok(cat_mgr) = CoCreateInstance::<_, ITfCategoryMgr>(
            &CLSID_TF_CategoryMgr,
            None,
            CLSCTX_INPROC_SERVER,
        ) {
            for cat in &TSF_CATEGORIES {
                let _ = cat_mgr.UnregisterCategory(
                    &CLSID_KOTOHA_TEXT_SERVICE,
                    cat,
                    &CLSID_KOTOHA_TEXT_SERVICE,
                );
            }
        }
    }
    if com_init {
        unsafe {
            CoUninitialize();
        }
    }

    let clsid = format_guid_braced(&CLSID_KOTOHA_TEXT_SERVICE);
    let clsid_key = to_wide_nul(&format!(r"SOFTWARE\Classes\CLSID\{clsid}"));
    unsafe {
        let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE, PCWSTR(clsid_key.as_ptr()));
    }
    Ok(())
}

#[allow(dead_code)]
fn _unused_void(_: *const c_void) {}
