//! `kotoha-tray.exe` — Windows system tray supervisor for `linuxime-daemon.exe`.
//!
//! - Ensures a single tray instance per user session via named Win32 mutex.
//! - Auto-launches `linuxime-daemon.exe` silently (`CREATE_NO_WINDOW`) if not running.
//! - Displays branded Kotoha `言` status icon (teal online / slate-amber offline) and live tooltip.
//! - Re-registers tray icon automatically if Explorer restarts (`TaskbarCreated`).
//! - Provides rich quick menu for Settings, Quick Word Registration, User Dictionary,
//!   Learning History, Diagnostics, Live Conversion toggle, Autostart toggle, Reload, Restart, and Exit.

#![cfg(windows)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::cell::RefCell;
use std::ffi::c_void;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use kotoha_tsf::client::DaemonClient;
use kotoha_tsf::ui_config::create_kotoha_brand_icon;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, POINT,
    WPARAM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ,
    RRF_RT_REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegGetValueW, RegOpenKeyExW,
    RegSetValueExW,
};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DestroyWindow, DispatchMessageW, GWLP_USERDATA, GetCursorPos, GetMessageW, GetWindowLongPtrW,
    HICON, MF_CHECKED, MF_DISABLED, MF_GRAYED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG,
    PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SW_SHOWNORMAL, SetForegroundWindow,
    SetMenuDefaultItem, SetTimer, SetWindowLongPtrW, TPM_BOTTOMALIGN, TPM_RIGHTALIGN,
    TrackPopupMenu, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_COMMAND,
    WM_DESTROY, WM_LBUTTONUP, WM_RBUTTONUP, WM_TIMER, WNDCLASSW,
};
use windows_core::PCWSTR;

const WM_TRAYICON: u32 = WM_APP + 1;
const TIMER_HEALTH: usize = 1;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const CMD_SETTINGS: usize = 1001;
const CMD_REGISTER_WORD: usize = 1002;
const CMD_USER_DICT: usize = 1003;
const CMD_LEARNING: usize = 1004;
const CMD_DIAGNOSTICS: usize = 1005;
const CMD_TOGGLE_LIVE: usize = 1006;
const CMD_RELOAD: usize = 1007;
const CMD_AUTOSTART: usize = 1008;
const CMD_OPEN_CONFIG_DIR: usize = 1009;
const CMD_RESTART: usize = 1010;
const CMD_EXIT: usize = 1011;

struct TrayState {
    hwnd: HWND,
    icon_online: HICON,
    icon_offline: HICON,
    last_online: bool,
    last_tip: String,
    taskbar_created_msg: u32,
    repo_root: PathBuf,
    daemon_child: Option<Child>,
    client: DaemonClient,
    shutting_down: bool,
}

fn to_wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn format_commas(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn read_hklm_kotoha(value_name: &str) -> Option<PathBuf> {
    let sub = to_wide_nul(r"SOFTWARE\Kotoha");
    let val = to_wide_nul(value_name);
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
                return Some(p);
            }
        }
    }
    None
}

fn find_repo_root() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors().skip(1).take(5) {
            if anc.join("linuxime-daemon.exe").exists()
                || anc.join("target").join("release").join("linuxime-daemon.exe").exists()
                || anc.join("models").exists()
            {
                return anc.to_path_buf();
            }
        }
    }
    if let Some(inst) = read_hklm_kotoha("InstallDir") {
        if inst.join("linuxime-daemon.exe").exists() || inst.join("models").exists() {
            return inst;
        }
    }
    if let Some(repo) = read_hklm_kotoha("RepoDir") {
        return repo;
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

fn find_settings_target(root: &Path) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("kotoha-settings.exe"));
        }
    }
    if let Some(install_dir) = read_hklm_kotoha("InstallDir") {
        candidates.push(install_dir.join("kotoha-settings.exe"));
    }
    candidates.push(root.join("kotoha-settings.exe"));
    candidates.push(root.join("windows").join("target").join("release").join("kotoha-settings.exe"));
    candidates.push(root.join("windows").join("target").join("debug").join("kotoha-settings.exe"));
    candidates.push(root.join("windows").join("gui").join("kotoha_settings.py"));
    candidates.into_iter().find(|p| p.exists())
}

fn is_autostart_enabled() -> bool {
    let sub = to_wide_nul(r"Software\Microsoft\Windows\CurrentVersion\Run");
    let val = to_wide_nul("Kotoha");
    let mut buf = vec![0u16; 512];
    let mut size = (buf.len() * 2) as u32;
    let ok = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(sub.as_ptr()),
            PCWSTR(val.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast::<c_void>()),
            Some(&mut size),
        )
    };
    ok.is_ok() && size > 2
}

fn set_autostart(enabled: bool) {
    let sub = to_wide_nul(r"Software\Microsoft\Windows\CurrentVersion\Run");
    let val = to_wide_nul("Kotoha");
    if enabled {
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let cmd_val = to_wide_nul(&format!("\"{}\"", exe.display()));
        let bytes = unsafe {
            std::slice::from_raw_parts(cmd_val.as_ptr().cast::<u8>(), cmd_val.len() * 2)
        };
        let mut hkey = HKEY::default();
        unsafe {
            if RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(sub.as_ptr()),
                0,
                None,
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                None,
                &mut hkey,
                None,
            )
            .is_ok()
            {
                let _ = RegSetValueExW(hkey, PCWSTR(val.as_ptr()), 0, REG_SZ, Some(bytes));
                let _ = RegCloseKey(hkey);
            }
        }
    } else {
        let mut hkey = HKEY::default();
        unsafe {
            if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(sub.as_ptr()), 0, KEY_WRITE, &mut hkey)
                .is_ok()
            {
                let _ = RegDeleteValueW(hkey, PCWSTR(val.as_ptr()));
                let _ = RegCloseKey(hkey);
            }
        }
    }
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

fn open_settings(root: &Path, args: &str) {
    let Some(target) = find_settings_target(root) else {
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
        (to_wide_nul(&target.to_string_lossy()), to_wide_nul(args))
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

fn open_config_folder() {
    let dir = std::env::var("APPDATA")
        .map(|d| PathBuf::from(d).join("kotoha"))
        .unwrap_or_else(|_| PathBuf::from("."));
    let _ = std::fs::create_dir_all(&dir);
    let open_w = to_wide_nul("open");
    let path_w = to_wide_nul(&dir.to_string_lossy());
    unsafe {
        ShellExecuteW(
            None,
            PCWSTR(open_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            None,
            SW_SHOWNORMAL,
        );
    }
}

fn build_nid(hwnd: HWND, icon: HICON, tip: &str) -> NOTIFYICONDATAW {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAYICON,
        hIcon: icon,
        ..Default::default()
    };
    // Leave at least one trailing NUL in szTip (128 UTF-16 code units).
    for (dst, src) in nid.szTip.iter_mut().take(127).zip(tip.encode_utf16()) {
        *dst = src;
    }
    nid
}

fn add_tray_icon(state: &TrayState) {
    let icon = if state.last_online {
        state.icon_online
    } else {
        state.icon_offline
    };
    let nid = build_nid(state.hwnd, icon, &state.last_tip);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_ADD, &nid);
    }
}

fn refresh_tray_status(state: &mut TrayState) {
    let (online, tip) = match state.client.send_detailed_status("tray") {
        Some(st) if st.ok => {
            let live = if st.live { "ON" } else { "OFF" };
            (
                true,
                format!(
                    "Kotoha (ことは) — 稼働中 | ライブ変換 {} | {}語",
                    live,
                    format_commas(st.entries)
                ),
            )
        }
        _ => (false, "Kotoha (ことは) — デーモン待機中 / 起動中".to_string()),
    };

    if online != state.last_online || tip != state.last_tip {
        state.last_online = online;
        state.last_tip = tip;
        let icon = if online {
            state.icon_online
        } else {
            state.icon_offline
        };
        let nid = build_nid(state.hwnd, icon, &state.last_tip);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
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
    let status_opt = state.client.send_detailed_status("tray");
    let (status_label, live_on) = match status_opt {
        Some(st) if st.ok => (
            format!(
                "Kotoha 稼働中 — {}語 / 訂正学習 {}件",
                format_commas(st.entries),
                st.corrections
            ),
            st.live,
        ),
        _ => ("Kotoha デーモン起動中 / 待機中".to_string(), true),
    };
    let autostart_on = is_autostart_enabled();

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

        add(MF_STRING, CMD_SETTINGS, "Kotoha 設定を開く...");
        let _ = SetMenuDefaultItem(menu, CMD_SETTINGS as u32, 0);
        add(MF_STRING, CMD_REGISTER_WORD, "単語登録...");
        add(MF_STRING, CMD_USER_DICT, "ユーザー辞書管理...");
        add(MF_STRING, CMD_LEARNING, "学習・訂正履歴...");
        add(MF_STRING, CMD_DIAGNOSTICS, "変換テスト・診断...");

        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        add(
            MF_STRING | if live_on { MF_CHECKED } else { MF_UNCHECKED },
            CMD_TOGGLE_LIVE,
            "ライブ変換 (Ctrl+L)",
        );
        add(MF_STRING, CMD_RELOAD, "辞書・設定をホットリロード");
        add(
            MF_STRING | if autostart_on { MF_CHECKED } else { MF_UNCHECKED },
            CMD_AUTOSTART,
            "Windows ログイン時に自動起動",
        );

        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        add(MF_STRING, CMD_OPEN_CONFIG_DIR, "設定フォルダを開く");
        add(MF_STRING, CMD_RESTART, "デーモンを再起動");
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

    // Handle Explorer restart notification cleanly.
    if let Ok(st) = state_cell.try_borrow() {
        if st.taskbar_created_msg != 0 && msg == st.taskbar_created_msg {
            add_tray_icon(&st);
            return LRESULT(0);
        }
    }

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
                    refresh_tray_status(&mut st);
                }
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let cmd = wparam.0 & 0xFFFF;
            if let Ok(mut st) = state_cell.try_borrow_mut() {
                match cmd {
                    CMD_SETTINGS => open_settings(&st.repo_root, ""),
                    CMD_REGISTER_WORD => open_settings(&st.repo_root, "--register"),
                    CMD_USER_DICT => open_settings(&st.repo_root, "--page dict"),
                    CMD_LEARNING => open_settings(&st.repo_root, "--page learning"),
                    CMD_DIAGNOSTICS => open_settings(&st.repo_root, "--page diagnostics"),
                    CMD_TOGGLE_LIVE => {
                        let _ = st.client.send_special("tray", "ToggleLive");
                        refresh_tray_status(&mut st);
                    }
                    CMD_RELOAD => {
                        let _ = st.client.send_reload("tray");
                        refresh_tray_status(&mut st);
                    }
                    CMD_AUTOSTART => {
                        let next = !is_autostart_enabled();
                        set_autostart(next);
                    }
                    CMD_OPEN_CONFIG_DIR => open_config_folder(),
                    CMD_RESTART => {
                        stop_daemon(&mut st);
                        std::thread::sleep(Duration::from_millis(250));
                        ensure_daemon_running(&mut st);
                        refresh_tray_status(&mut st);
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

    let taskbar_msg_w = to_wide_nul("TaskbarCreated");
    let taskbar_created_msg = unsafe { RegisterWindowMessageW(PCWSTR(taskbar_msg_w.as_ptr())) };

    let icon_online = create_kotoha_brand_icon(true).unwrap_or_default();
    let icon_offline = create_kotoha_brand_icon(false).unwrap_or_default();
    let repo_root = find_repo_root();
    let state = Box::new(RefCell::new(TrayState {
        hwnd,
        icon_online,
        icon_offline,
        last_online: false,
        last_tip: "Kotoha (ことは) — 起動中...".to_string(),
        taskbar_created_msg,
        repo_root,
        daemon_child: None,
        client: DaemonClient::new(),
        shutting_down: false,
    }));

    {
        let mut st = state.borrow_mut();
        ensure_daemon_running(&mut st);
        add_tray_icon(&st);
        refresh_tray_status(&mut st);
    }

    let raw = Box::into_raw(state);
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw as isize);
        let _ = SetTimer(hwnd, TIMER_HEALTH, 4000, None);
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
        if !st.icon_online.0.is_null() {
            let _ = DestroyIcon(st.icon_online);
        }
        if !st.icon_offline.0.is_null() {
            let _ = DestroyIcon(st.icon_offline);
        }
        let _ = CloseHandle(hmutex);
    }
}

#[allow(dead_code)]
fn _keep_void(_: *const c_void) {}
