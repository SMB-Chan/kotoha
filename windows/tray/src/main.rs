//! `kotoha-tray.exe` — Windows system tray supervisor for `linuxime-daemon.exe`.
//!
//! - Ensures a single tray instance per user session via named Win32 mutex.
//! - Auto-launches `linuxime-daemon.exe` silently (`CREATE_NO_WINDOW`) if not running.
//! - Provides quick menu for Live Conversion toggle, Hot Reload, Settings GUI, Restart, and Exit.

#![cfg(windows)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::cell::RefCell;
use std::ffi::c_void;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use kotoha_tsf::client::DaemonClient;
use kotoha_tsf::langbar::create_mode_icon;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, POINT,
    WPARAM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
    ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DestroyWindow, DispatchMessageW, GWLP_USERDATA, GetCursorPos, GetMessageW, GetWindowLongPtrW,
    HICON, MF_DISABLED, MF_GRAYED, MF_SEPARATOR, MF_STRING, MSG, PostQuitMessage, RegisterClassW,
    SW_SHOWNORMAL, SetForegroundWindow, SetTimer, SetWindowLongPtrW, TPM_BOTTOMALIGN,
    TPM_RIGHTALIGN, TrackPopupMenu, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP,
    WM_COMMAND, WM_DESTROY, WM_LBUTTONUP, WM_RBUTTONUP, WM_TIMER, WNDCLASSW,
};
use windows_core::PCWSTR;

const WM_TRAYICON: u32 = WM_APP + 1;
const TIMER_HEALTH: usize = 1;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const CMD_SETTINGS: usize = 1001;
const CMD_TOGGLE_LIVE: usize = 1002;
const CMD_RELOAD: usize = 1003;
const CMD_RESTART: usize = 1004;
const CMD_EXIT: usize = 1005;

struct TrayState {
    hwnd: HWND,
    icon: HICON,
    repo_root: PathBuf,
    daemon_child: Option<Child>,
    client: DaemonClient,
    shutting_down: bool,
}

fn to_wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn find_repo_root() -> PathBuf {
    use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};

    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors().skip(1).take(5) {
            if anc.join("target").join("release").join("linuxime-daemon.exe").exists()
                || anc.join("linuxime-daemon.exe").exists()
                || anc.join("models").exists()
            {
                return anc.to_path_buf();
            }
        }
    }
    // Fallback to HKLM\SOFTWARE\Kotoha\RepoDir when tray is launched from C:\Program Files\Kotoha.
    let sub = to_wide_nul(r"SOFTWARE\Kotoha");
    let val = to_wide_nul("RepoDir");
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
            let p = PathBuf::from(String::from_utf16_lossy(&buf[..len]));
            if p.exists() {
                return p;
            }
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            return dir.to_path_buf();
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn find_daemon_exe(root: &Path) -> Option<PathBuf> {
    let candidates = [
        root.join("linuxime-daemon.exe"),
        root.join("target").join("release").join("linuxime-daemon.exe"),
        root.join("target").join("debug").join("linuxime-daemon.exe"),
    ];
    candidates.into_iter().find(|p| p.exists())
}

fn find_settings_script(root: &Path) -> Option<PathBuf> {
    let candidates = [
        root.join("kotoha-settings.exe"),
        root.join("windows").join("gui").join("kotoha_settings.py"),
    ];
    candidates.into_iter().find(|p| p.exists())
}

fn daemon_is_alive(client: &mut DaemonClient) -> bool {
    client
        .send_raw(r#"{"op":"ping"}"#)
        .is_some_and(|s| s.contains("\"pong\":true"))
}

fn ensure_daemon_running(state: &mut TrayState) {
    if state.shutting_down {
        return;
    }
    if let Some(ref mut child) = state.daemon_child {
        if let Ok(None) = child.try_wait() {
            return;
        }
        state.daemon_child = None;
    }
    if daemon_is_alive(&mut state.client) {
        return;
    }
    let Some(exe) = find_daemon_exe(&state.repo_root) else {
        return;
    };
    let log_dir = std::env::var("LOCALAPPDATA")
        .map(|d| PathBuf::from(d).join("kotoha"))
        .unwrap_or_else(|_| state.repo_root.clone());
    let _ = std::fs::create_dir_all(&log_dir);
    let log_path = log_dir.join("daemon.log");

    let mut cmd = Command::new(&exe);
    cmd.current_dir(&state.repo_root)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null());
    if let Ok(file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
    {
        if let Ok(file_err) = file.try_clone() {
            cmd.stdout(Stdio::from(file)).stderr(Stdio::from(file_err));
        } else {
            cmd.stdout(Stdio::null()).stderr(Stdio::from(file));
        }
    } else {
        cmd.stdout(Stdio::null()).stderr(Stdio::null());
    }

    if let Ok(child) = cmd.spawn() {
        state.daemon_child = Some(child);
    }
}

fn stop_daemon(state: &mut TrayState) {
    let _ = state.client.send_raw(r#"{"op":"shutdown"}"#);
    state.client.close();
    if let Some(mut child) = state.daemon_child.take() {
        for _ in 0..15 {
            if let Ok(Some(_)) = child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(80));
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn open_settings(root: &Path) {
    let Some(target) = find_settings_script(root) else {
        return;
    };
    let open_w = to_wide_nul("open");
    let ext = target.extension().and_then(|s| s.to_str()).unwrap_or("");
    let (file_w, params_w) = if ext.eq_ignore_ascii_case("py") {
        (
            to_wide_nul("pythonw.exe"),
            to_wide_nul(&format!("\"{}\"", target.display())),
        )
    } else {
        (to_wide_nul(&target.to_string_lossy()), to_wide_nul(""))
    };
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
}

fn add_tray_icon(hwnd: HWND, icon: HICON) {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAYICON,
        hIcon: icon,
        ..Default::default()
    };
    let tip = "Kotoha (ことは) — Neural Japanese IME";
    for (dst, src) in nid.szTip.iter_mut().zip(tip.encode_utf16()) {
        *dst = src;
    }
    unsafe {
        let _ = Shell_NotifyIconW(NIM_ADD, &nid);
    }
}

fn remove_tray_icon(hwnd: HWND) {
    let nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        ..Default::default()
    };
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

fn show_context_menu(state: &mut TrayState) {
    let status_label = match state.client.send_status("tray") {
        Some(st) if st.ok => format!(
            "Kotoha 稼働中 — ライブ変換 {}",
            if st.live { "ON" } else { "OFF" }
        ),
        _ => "Kotoha デーモン起動中 / 待機中".to_string(),
    };

    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };
        let add = |flags, id, text: &str| {
            let w = to_wide_nul(text);
            let _ = AppendMenuW(menu, flags, id, PCWSTR(w.as_ptr()));
        };
        add(MF_STRING | MF_DISABLED | MF_GRAYED, 0, &status_label);
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        add(MF_STRING, CMD_SETTINGS, "設定・ユーザー辞書を開く...");
        add(MF_STRING, CMD_TOGGLE_LIVE, "ライブ変換 ON/OFF 切替");
        add(MF_STRING, CMD_RELOAD, "辞書・設定をホットリロード");
        add(MF_STRING, CMD_RESTART, "デーモンを再起動");
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        add(MF_STRING, CMD_EXIT, "Kotoha を終了");

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(state.hwnd);
        let _ = TrackPopupMenu(
            menu,
            TPM_RIGHTALIGN | TPM_BOTTOMALIGN,
            pt.x,
            pt.y,
            0,
            state.hwnd,
            None,
        );
        let _ = DestroyMenu(menu);
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
    if ptr == 0 {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let state_cell = unsafe { &*(ptr as *const RefCell<TrayState>) };

    match msg {
        WM_TRAYICON => {
            let ev = (lparam.0 & 0xFFFF) as u32;
            if ev == WM_RBUTTONUP || ev == WM_LBUTTONUP {
                if let Ok(mut st) = state_cell.try_borrow_mut() {
                    show_context_menu(&mut st);
                }
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_HEALTH {
                if let Ok(mut st) = state_cell.try_borrow_mut() {
                    ensure_daemon_running(&mut st);
                }
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let cmd = wparam.0 & 0xFFFF;
            if let Ok(mut st) = state_cell.try_borrow_mut() {
                match cmd {
                    CMD_SETTINGS => open_settings(&st.repo_root),
                    CMD_TOGGLE_LIVE => {
                        let _ = st.client.send_special("tray", "ToggleLive");
                    }
                    CMD_RELOAD => {
                        let _ = st.client.send_reload("tray");
                    }
                    CMD_RESTART => {
                        stop_daemon(&mut st);
                        std::thread::sleep(Duration::from_millis(250));
                        ensure_daemon_running(&mut st);
                    }
                    CMD_EXIT => {
                        st.shutting_down = true;
                        stop_daemon(&mut st);
                        let hwnd = st.hwnd;
                        drop(st);
                        unsafe {
                            let _ = DestroyWindow(hwnd);
                        }
                    }
                    _ => {}
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            remove_tray_icon(hwnd);
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn main() {
    let mutex_name = to_wide_nul("Local\\KotohaTraySupervisorMutex");
    let hmutex = unsafe { CreateMutexW(None, true, PCWSTR(mutex_name.as_ptr())) };
    let Ok(hmutex) = hmutex else {
        return;
    };
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        unsafe {
            let _ = CloseHandle(hmutex);
        }
        return;
    }

    let hinst: HINSTANCE = unsafe { GetModuleHandleW(None).unwrap_or_default().into() };
    let class_w = to_wide_nul("KotohaTrayWindow");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(wnd_proc),
        hInstance: hinst,
        lpszClassName: PCWSTR(class_w.as_ptr()),
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassW(&wc);
    }

    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(class_w.as_ptr()),
            PCWSTR(class_w.as_ptr()),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            None,
            None,
            hinst,
            None,
        )
    };
    let Ok(hwnd) = hwnd else {
        unsafe {
            let _ = CloseHandle(hmutex);
        }
        return;
    };

    let icon = create_mode_icon(false).unwrap_or_default();
    let repo_root = find_repo_root();
    let state = Box::new(RefCell::new(TrayState {
        hwnd,
        icon,
        repo_root,
        daemon_child: None,
        client: DaemonClient::new(),
        shutting_down: false,
    }));

    ensure_daemon_running(&mut state.borrow_mut());
    add_tray_icon(hwnd, icon);

    let raw = Box::into_raw(state);
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw as isize);
        let _ = SetTimer(hwnd, TIMER_HEALTH, 5000, None);
    }

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let boxed = Box::from_raw(raw);
        let st = boxed.into_inner();
        if !st.icon.0.is_null() {
            let _ = DestroyIcon(st.icon);
        }
        let _ = CloseHandle(hmutex);
    }
}

#[allow(dead_code)]
fn _keep_void(_: *const c_void) {}
