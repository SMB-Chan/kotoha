//! Core Windows installation, online download, TSF/ARP registration, and uninstallation engine.

use std::ffi::c_void;
use std::fs;
use std::io;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kotoha_tsf::client::DaemonClient;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE,
    REG_SZ, RRF_RT_REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW,
    RegGetValueW, RegOpenKeyExW, RegSetValueExW,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, OpenProcessToken, WaitForSingleObject,
};
use windows::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWNORMAL};
use windows_core::PCWSTR;

use crate::sfx::{copy_exe_stub, detect_sfx_trailer, extract_embedded_sfx, extract_zip_file};

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEFAULT_RELEASE_ZIP_URL: &str =
    "https://github.com/SMB-Chan/kotoha/releases/latest/download/kotoha-windows-x64.zip";
pub const LLAMA_WIN_CPU_URL: &str =
    "https://github.com/ggml-org/llama.cpp/releases/download/b13555/llama-b13555-bin-win-cpu-x64.zip";
pub const ZENZ_SMALL_URL: &str =
    "https://huggingface.co/Miwa-Keita/zenz-v3.2-small-gguf/resolve/main/ggml-model-Q5_K_M.gguf";
pub const ZENZ_XSMALL_URL: &str =
    "https://huggingface.co/Miwa-Keita/zenz-v3.2-xsmall-gguf/resolve/main/ggml-model-Q5_K_M.gguf";
pub const MOZC_BASE_URL: &str =
    "https://raw.githubusercontent.com/google/mozc/master/src/data/dictionary_oss";
pub const KOTOHA_TIP_ID: &str =
    "0411:{6E8D4F10-4A3B-4B9E-9A21-7C4E5D2F1001}{6E8D4F10-4A3B-4B9E-9A21-7C4E5D2F1002}";

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const WAIT_TIMEOUT_CODE: u32 = 0x0000_0102;

pub fn to_wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn default_install_dir() -> PathBuf {
    std::env::var("ProgramFiles")
        .map(|p| PathBuf::from(p).join("Kotoha"))
        .unwrap_or_else(|_| PathBuf::from(r"C:\Program Files\Kotoha"))
}

pub fn is_elevated() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elev = TOKEN_ELEVATION::default();
        let mut ret_len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some((&raw mut elev).cast::<c_void>()),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && elev.TokenIsElevated != 0
    }
}

#[derive(Debug, Clone)]
pub enum PayloadSource {
    EmbeddedSfx,
    LocalZip(PathBuf),
    LocalDir(PathBuf),
    Online(String),
}

impl PayloadSource {
    pub fn label(&self) -> &'static str {
        match self {
            Self::EmbeddedSfx | Self::LocalZip(_) | Self::LocalDir(_) => "オフライン完全版",
            Self::Online(_) => "オンライン軽量版",
        }
    }

    pub fn is_offline(&self) -> bool {
        !matches!(self, Self::Online(_))
    }
}

/// Detect whether this installer carries an embedded SFX payload, has a sibling payload,
/// or should run in online download mode.
pub fn detect_payload_source(explicit_payload: Option<&Path>, force_online: bool) -> PayloadSource {
    if !force_online {
        if let Some(p) = explicit_payload {
            if p.is_dir() {
                return PayloadSource::LocalDir(p.to_path_buf());
            }
            if p.is_file() {
                return PayloadSource::LocalZip(p.to_path_buf());
            }
        }
        if let Ok(exe) = std::env::current_exe() {
            if detect_sfx_trailer(&exe).is_some() {
                return PayloadSource::EmbeddedSfx;
            }
            if let Some(dir) = exe.parent() {
                let sib_dir = dir.join("payload");
                if sib_dir.join("kotoha_tsf.dll").exists() {
                    return PayloadSource::LocalDir(sib_dir);
                }
                let sib_zip = dir.join("kotoha-windows-x64.zip");
                if sib_zip.is_file() {
                    return PayloadSource::LocalZip(sib_zip);
                }
            }
        }
    }
    let url = std::env::var("KOTOHA_RELEASE_URL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_RELEASE_ZIP_URL.to_string());
    PayloadSource::Online(url)
}

#[derive(Debug, Clone)]
pub struct InstallOptions {
    pub install_dir: PathBuf,
    pub autostart: bool,
    pub start_menu: bool,
    pub launch_after: bool,
    pub payload_arg: Option<PathBuf>,
    pub force_online: bool,
}

impl Default for InstallOptions {
    fn default() -> Self {
        Self {
            install_dir: default_install_dir(),
            autostart: true,
            start_menu: true,
            launch_after: true,
            payload_arg: None,
            force_online: false,
        }
    }
}

pub fn write_status(status_file: Option<&Path>, pct: u32, title: &str, detail: &str) {
    if let Some(path) = status_file {
        let _ = fs::write(path, format!("{pct}\t{title}\t{detail}\n"));
    }
}

pub fn read_status(status_file: &Path) -> Option<(u32, String, String)> {
    let raw = fs::read_to_string(status_file).ok()?;
    let line = raw.lines().next()?;
    let mut parts = line.splitn(3, '\t');
    let pct = parts.next()?.parse::<u32>().ok()?;
    let title = parts.next().unwrap_or("").to_string();
    let detail = parts.next().unwrap_or("").to_string();
    Some((pct, title, detail))
}

/// Launch the current `kotoha-setup.exe` elevated via UAC (`runas`) and return the child process handle.
pub fn spawn_elevated_worker(args: &str) -> io::Result<HANDLE> {
    let exe = std::env::current_exe()?;
    let verb_w = to_wide_nul("runas");
    let file_w = to_wide_nul(&exe.to_string_lossy());
    let params_w = to_wide_nul(args);

    let mut sei = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: PCWSTR(verb_w.as_ptr()),
        lpFile: PCWSTR(file_w.as_ptr()),
        lpParameters: PCWSTR(params_w.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };

    unsafe {
        ShellExecuteExW(&mut sei)
            .map_err(|e| io::Error::other(format!("UAC 昇格がキャンセルまたは失敗しました: {e}")))?;
    }
    if sei.hProcess.is_invalid() || sei.hProcess.0.is_null() {
        return Err(io::Error::other("昇格プロセスハンドルを取得できませんでした"));
    }
    Ok(sei.hProcess)
}

/// Poll an elevated worker handle non-blockingly (`None` = still running, `Some(code)` = exited).
pub fn poll_process(handle: HANDLE) -> Option<u32> {
    unsafe {
        let w = WaitForSingleObject(handle, 0);
        if w.0 == WAIT_TIMEOUT_CODE {
            return None;
        }
        let mut code = 1u32;
        let _ = GetExitCodeProcess(handle, &mut code);
        Some(code)
    }
}

pub fn wait_process(handle: HANDLE) -> u32 {
    unsafe {
        let _ = WaitForSingleObject(handle, u32::MAX);
        let mut code = 1u32;
        let _ = GetExitCodeProcess(handle, &mut code);
        let _ = CloseHandle(handle);
        code
    }
}

fn reg_set_sz(root: HKEY, subkey: &str, name: Option<&str>, val: &str) -> io::Result<()> {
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
        .ok()
        .map_err(|e| io::Error::other(e.to_string()))?;
    }
    let val_w = to_wide_nul(val);
    let bytes = unsafe { std::slice::from_raw_parts(val_w.as_ptr().cast::<u8>(), val_w.len() * 2) };
    let name_w = name.map(to_wide_nul);
    let name_ptr = name_w
        .as_ref()
        .map(|w| PCWSTR(w.as_ptr()))
        .unwrap_or(PCWSTR::null());
    let res = unsafe {
        RegSetValueExW(hkey, name_ptr, 0, REG_SZ, Some(bytes))
            .ok()
            .map_err(|e| io::Error::other(e.to_string()))
    };
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    res
}

fn reg_set_dword(root: HKEY, subkey: &str, name: &str, val: u32) -> io::Result<()> {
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
        .ok()
        .map_err(|e| io::Error::other(e.to_string()))?;
    }
    let name_w = to_wide_nul(name);
    let bytes = val.to_le_bytes();
    let res = unsafe {
        RegSetValueExW(hkey, PCWSTR(name_w.as_ptr()), 0, REG_DWORD, Some(&bytes))
            .ok()
            .map_err(|e| io::Error::other(e.to_string()))
    };
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    res
}

pub fn read_installed_dir() -> Option<PathBuf> {
    let sub = to_wide_nul(r"SOFTWARE\Kotoha");
    let val = to_wide_nul("InstallDir");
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

fn stop_kotoha_processes() {
    let mut client = DaemonClient::new();
    let _ = client.send_raw(r#"{"op":"shutdown"}"#);
    client.close();
    std::thread::sleep(Duration::from_millis(250));
    for proc_name in ["kotoha-tray.exe", "kotoha-settings.exe", "linuxime-daemon.exe"] {
        let _ = Command::new("taskkill.exe")
            .args(["/F", "/IM", proc_name])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    std::thread::sleep(Duration::from_millis(180));
}

fn download_url(url: &str, dest: &Path) -> io::Result<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = dest.with_extension("part");
    let _ = fs::remove_file(&tmp);
    let status = Command::new("curl.exe")
        .args(["-sSL", "--fail", "--retry", "3", "--retry-delay", "2", "-o"])
        .arg(&tmp)
        .arg(url)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !status.success() {
        let _ = fs::remove_file(&tmp);
        return Err(io::Error::other(format!(
            "ダウンロードに失敗しました ({url})"
        )));
    }
    let _ = fs::remove_file(dest);
    fs::rename(tmp, dest)?;
    Ok(())
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let src_p = entry.path();
        let name = entry.file_name();
        let dst_p = dst.join(&name);
        if ty.is_dir() {
            copy_dir_recursive(&src_p, &dst_p)?;
        } else if ty.is_file() {
            copy_with_hotswap(&src_p, &dst_p)?;
        }
    }
    Ok(())
}

fn copy_with_hotswap(src: &Path, dst: &Path) -> io::Result<()> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    if fs::copy(src, dst).is_ok() {
        return Ok(());
    }
    // Hot-swap locked DLL (e.g., kotoha_tsf.dll currently mapped into Notepad/Explorer).
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let fname = dst.file_name().and_then(|s| s.to_str()).unwrap_or("file");
    let backup = dst.with_file_name(format!("{fname}.old.{ts}"));
    let _ = fs::rename(dst, &backup);
    fs::copy(src, dst)?;
    Ok(())
}

fn dir_size_kb(dir: &Path) -> u32 {
    fn walk(p: &Path, acc: &mut u64) {
        if let Ok(rd) = fs::read_dir(p) {
            for e in rd.flatten() {
                let path = e.path();
                if path.is_dir() {
                    walk(&path, acc);
                } else if let Ok(m) = e.metadata() {
                    *acc += m.len();
                }
            }
        }
    }
    let mut total = 0u64;
    walk(dir, &mut total);
    (total / 1024).min(u32::MAX as u64) as u32
}

fn find_extracted_root(stage: &Path) -> PathBuf {
    if stage.join("kotoha_tsf.dll").exists() {
        return stage.to_path_buf();
    }
    if let Ok(rd) = fs::read_dir(stage) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() && p.join("kotoha_tsf.dll").exists() {
                return p;
            }
        }
    }
    stage.to_path_buf()
}

fn ensure_runtime_assets_online(install_dir: &Path, status_file: Option<&Path>) -> io::Result<()> {
    let daemon = install_dir.join("linuxime-daemon.exe");
    let llama_dir = install_dir.join("bin").join("llama");
    let models_dir = install_dir.join("models");
    let mozc_dir = install_dir.join("data").join("external").join("mozc");

    // 1. llama-server minimal set if absent
    if !llama_dir.join("llama-server.exe").exists() {
        write_status(status_file, 34, "推論ランタイムを取得中...", "llama.cpp Windows x64 をダウンロードしています");
        let tmp_zip = std::env::temp_dir().join(format!("kotoha-llama-{}.zip", std::process::id()));
        let tmp_dir = std::env::temp_dir().join(format!("kotoha-llama-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp_dir);
        download_url(LLAMA_WIN_CPU_URL, &tmp_zip)?;
        extract_zip_file(&tmp_zip, &tmp_dir)?;
        let _ = fs::remove_file(&tmp_zip);
        fs::create_dir_all(&llama_dir)?;
        // Copy only minimal llama-server runtime DLLs.
        let mut stack = vec![tmp_dir.clone()];
        while let Some(d) = stack.pop() {
            if let Ok(rd) = fs::read_dir(&d) {
                for e in rd.flatten() {
                    let p = e.path();
                    if p.is_dir() {
                        stack.push(p);
                    } else if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                        let keep = matches!(
                            name,
                            "llama-server.exe"
                                | "llama-server-impl.dll"
                                | "llama.dll"
                                | "llama-common.dll"
                                | "ggml.dll"
                                | "ggml-base.dll"
                                | "mtmd.dll"
                                | "libomp.dll"
                        ) || name.starts_with("ggml-cpu-")
                            || name.starts_with("LICENSE");
                        if keep {
                            let _ = fs::copy(&p, llama_dir.join(name));
                        }
                    }
                }
            }
        }
        let _ = fs::remove_dir_all(&tmp_dir);
    }

    // 2. Zenz v3.2 small & xsmall GGUF (patched natively with linuxime-daemon --patch-gguf, ZERO Python!)
    fs::create_dir_all(&models_dir)?;
    let small_dst = models_dir.join("zenz-v3.2-small-patched.gguf");
    if !small_dst.exists() {
        write_status(status_file, 44, "Zenz v3.2 モデルを取得中...", "zenz-v3.2-small (70MB) をダウンロード＆パッチ適用中");
        let raw = std::env::temp_dir().join(format!("zenz-small-{}.gguf", std::process::id()));
        download_url(ZENZ_SMALL_URL, &raw)?;
        let st = Command::new(&daemon)
            .args(["--patch-gguf"])
            .arg(&raw)
            .arg(&small_dst)
            .arg("default")
            .creation_flags(CREATE_NO_WINDOW)
            .status()?;
        let _ = fs::remove_file(&raw);
        if !st.success() {
            return Err(io::Error::other("zenz-v3.2-small GGUF パッチ適用に失敗しました"));
        }
    }

    let xsmall_dst = models_dir.join("zenz-v3.2-xsmall-patched.gguf");
    if !xsmall_dst.exists() {
        write_status(status_file, 54, "ライブ変換モデルを取得中...", "zenz-v3.2-xsmall (20MB) をダウンロード＆パッチ適用中");
        let raw = std::env::temp_dir().join(format!("zenz-xsmall-{}.gguf", std::process::id()));
        download_url(ZENZ_XSMALL_URL, &raw)?;
        let st = Command::new(&daemon)
            .args(["--patch-gguf"])
            .arg(&raw)
            .arg(&xsmall_dst)
            .arg("default")
            .creation_flags(CREATE_NO_WINDOW)
            .status()?;
        let _ = fs::remove_file(&raw);
        if !st.success() {
            return Err(io::Error::other("zenz-v3.2-xsmall GGUF パッチ適用に失敗しました"));
        }
    }

    // 3. Mozc dictionary binary cache
    fs::create_dir_all(&mozc_dir)?;
    if !mozc_dir.join(".linuxime_dict.bin").exists() {
        write_status(status_file, 62, "Mozc 128万語辞書を取得中...", "辞書データと接続行列をダウンロードしています");
        for i in ["00", "01", "02", "03", "04", "05", "06", "07", "08", "09"] {
            let fname = format!("dictionary{i}.txt");
            let dst = mozc_dir.join(&fname);
            if !dst.exists() {
                download_url(&format!("{MOZC_BASE_URL}/{fname}"), &dst)?;
            }
        }
        for fname in ["id.def", "connection_single_column.txt"] {
            let dst = mozc_dir.join(fname);
            if !dst.exists() {
                download_url(&format!("{MOZC_BASE_URL}/{fname}"), &dst)?;
            }
        }
        write_status(status_file, 68, "高速辞書キャッシュを生成中...", "起動時間を 0.5 秒に短縮するバイナリキャッシュを構築中");
        let st = Command::new(&daemon)
            .args(["--build-cache", "--mozc"])
            .arg(&mozc_dir)
            .creation_flags(CREATE_NO_WINDOW)
            .status()?;
        if st.success() && mozc_dir.join(".linuxime_dict.bin").exists() {
            // Remove huge raw text files after binary cache is built cleanly.
            for i in ["00", "01", "02", "03", "04", "05", "06", "07", "08", "09"] {
                let _ = fs::remove_file(mozc_dir.join(format!("dictionary{i}.txt")));
            }
            let _ = fs::remove_file(mozc_dir.join("connection_single_column.txt"));
            let _ = fs::remove_file(mozc_dir.join("id.def"));
        }
    }
    Ok(())
}

/// Elevated worker performing machine-wide installation into `install_dir`,
/// AppContainer ACL grants, `regsvr32`, and Add/Remove Programs registration.
pub fn run_worker_install(
    opts: &InstallOptions,
    status_file: Option<&Path>,
) -> io::Result<()> {
    write_status(status_file, 8, "既存の Kotoha プロセスを停止中...", "安全にファイルを更新するためバックグラウンド処理を停止します");
    stop_kotoha_processes();

    let stage_dir = std::env::temp_dir().join(format!("kotoha-stage-{}", std::process::id()));
    let _ = fs::remove_dir_all(&stage_dir);

    let source = detect_payload_source(opts.payload_arg.as_deref(), opts.force_online);
    let src_root = match source {
        PayloadSource::EmbeddedSfx => {
            write_status(status_file, 20, "同梱パッケージを展開中...", "オフライン完全版データを展開しています");
            let exe = std::env::current_exe()?;
            let trailer = detect_sfx_trailer(&exe)
                .ok_or_else(|| io::Error::other("SFX トレイラーを読み取れませんでした"))?;
            extract_embedded_sfx(&exe, trailer, &stage_dir)?;
            find_extracted_root(&stage_dir)
        }
        PayloadSource::LocalZip(zip) => {
            write_status(status_file, 20, "アーカイブを展開中...", &zip.display().to_string());
            extract_zip_file(&zip, &stage_dir)?;
            find_extracted_root(&stage_dir)
        }
        PayloadSource::LocalDir(dir) => {
            write_status(status_file, 20, "インストールファイルを準備中...", &dir.display().to_string());
            dir
        }
        PayloadSource::Online(url) => {
            write_status(status_file, 18, "Kotoha 最新版をダウンロード中...", &url);
            let tmp_zip = std::env::temp_dir().join(format!("kotoha-release-{}.zip", std::process::id()));
            download_url(&url, &tmp_zip)?;
            write_status(status_file, 30, "パッケージを展開中...", "ダウンロードしたアーカイブを展開しています");
            extract_zip_file(&tmp_zip, &stage_dir)?;
            let _ = fs::remove_file(&tmp_zip);
            find_extracted_root(&stage_dir)
        }
    };

    write_status(
        status_file,
        50,
        "プログラムファイルを配置中...",
        &opts.install_dir.display().to_string(),
    );
    fs::create_dir_all(&opts.install_dir)?;

    // Clean stale hot-swapped backups if unlocked.
    if let Ok(rd) = fs::read_dir(&opts.install_dir) {
        for e in rd.flatten() {
            if let Some(n) = e.file_name().to_str() {
                if n.contains(".old.") {
                    let _ = fs::remove_file(e.path());
                }
            }
        }
    }

    copy_dir_recursive(&src_root, &opts.install_dir)?;
    let _ = fs::remove_dir_all(&stage_dir);

    // Ensure models / llama / mozc exist (online mode or slim archive).
    ensure_runtime_assets_online(&opts.install_dir, status_file)?;

    // Install lightweight uninstaller stub (~800 KB, without appended SFX ZIP).
    if let Ok(exe) = std::env::current_exe() {
        let uninst_dst = opts.install_dir.join("kotoha-uninstall.exe");
        let _ = copy_exe_stub(&exe, &uninst_dst);
    }

    // Grant AppContainer + LPAC Read+Execute ACLs so Win11 Notepad / UWP / Edge can load kotoha_tsf.dll.
    write_status(status_file, 76, "AppContainer 権限を設定中...", "メモ帳 / Edge / UWP アプリから IME を読み込み可能にします");
    let _ = Command::new("icacls.exe")
        .arg(&opts.install_dir)
        .args(["/grant", "*S-1-15-2-1:(OI)(CI)(RX)", "/grant", "*S-1-15-2-2:(OI)(CI)(RX)", "/Q"])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();

    // Record InstallDir / RepoDir in HKLM\SOFTWARE\Kotoha.
    let dir_str = opts.install_dir.to_string_lossy().into_owned();
    reg_set_sz(HKEY_LOCAL_MACHINE, r"SOFTWARE\Kotoha", Some("InstallDir"), &dir_str)?;
    reg_set_sz(HKEY_LOCAL_MACHINE, r"SOFTWARE\Kotoha", Some("RepoDir"), &dir_str)?;
    reg_set_sz(HKEY_LOCAL_MACHINE, r"SOFTWARE\Kotoha", Some("Version"), APP_VERSION)?;

    // Register TSF COM DLL via regsvr32.
    write_status(status_file, 84, "Windows TSF IME を登録中...", "regsvr32 で Kotoha テキストサービスを登録しています");
    let dll_path = opts.install_dir.join("kotoha_tsf.dll");
    if !dll_path.exists() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("kotoha_tsf.dll が見つかりません: {}", dll_path.display()),
        ));
    }
    let reg_st = Command::new("regsvr32.exe")
        .args(["/s"])
        .arg(&dll_path)
        .creation_flags(CREATE_NO_WINDOW)
        .status()?;
    if !reg_st.success() {
        return Err(io::Error::other(format!(
            "regsvr32 登録に失敗しました (code={:?})",
            reg_st.code()
        )));
    }

    // Register in Windows Settings -> Apps (Add/Remove Programs).
    write_status(status_file, 92, "Windows アプリ一覧へ登録中...", "「設定 → アプリ」から正規アンインストール可能にします");
    let arp_key = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Kotoha";
    let uninst_exe = opts.install_dir.join("kotoha-uninstall.exe");
    let settings_exe = opts.install_dir.join("kotoha-settings.exe");
    reg_set_sz(HKEY_LOCAL_MACHINE, arp_key, Some("DisplayName"), "Kotoha (ことは) 日本語 IME")?;
    reg_set_sz(HKEY_LOCAL_MACHINE, arp_key, Some("DisplayVersion"), APP_VERSION)?;
    reg_set_sz(HKEY_LOCAL_MACHINE, arp_key, Some("Publisher"), "Kotoha Project (SMB-Chan)")?;
    reg_set_sz(HKEY_LOCAL_MACHINE, arp_key, Some("InstallLocation"), &dir_str)?;
    reg_set_sz(
        HKEY_LOCAL_MACHINE,
        arp_key,
        Some("DisplayIcon"),
        &format!("{},0", settings_exe.display()),
    )?;
    reg_set_sz(
        HKEY_LOCAL_MACHINE,
        arp_key,
        Some("UninstallString"),
        &format!("\"{}\" --uninstall", uninst_exe.display()),
    )?;
    reg_set_sz(
        HKEY_LOCAL_MACHINE,
        arp_key,
        Some("QuietUninstallString"),
        &format!("\"{}\" --uninstall --silent", uninst_exe.display()),
    )?;
    reg_set_sz(
        HKEY_LOCAL_MACHINE,
        arp_key,
        Some("URLInfoAbout"),
        "https://github.com/SMB-Chan/kotoha",
    )?;
    let _ = reg_set_dword(HKEY_LOCAL_MACHINE, arp_key, "EstimatedSize", dir_size_kb(&opts.install_dir));
    let _ = reg_set_dword(HKEY_LOCAL_MACHINE, arp_key, "NoModify", 1);
    let _ = reg_set_dword(HKEY_LOCAL_MACHINE, arp_key, "NoRepair", 1);

    write_status(status_file, 96, "ユーザー環境を仕上げ中...", "Win+Space 入力方式・スタートメニューを設定します");
    Ok(())
}

/// Non-elevated user-session finalization: Win+Space language list, Start Menu shortcuts,
/// Login Autostart, and launching `kotoha-tray.exe` cleanly as the normal user!
pub fn finalize_user_session(opts: &InstallOptions) {
    let settings_exe = opts.install_dir.join("kotoha-settings.exe");
    let tray_exe = opts.install_dir.join("kotoha-tray.exe");

    // 1. Add Kotoha to current user's Japanese input method tips (Win+Space).
    let ps_tip = format!(
        "$langs = Get-WinUserLanguageList; \
         $ja = $langs | Where-Object {{ $_.LanguageTag -like 'ja*' }} | Select-Object -First 1; \
         if (-not $ja) {{ $ja = New-WinUserLanguageList 'ja-JP'; $langs.Add($ja[0]); $ja = $langs[-1]; }} \
         if ($ja -and -not ($ja.InputMethodTips -contains '{KOTOHA_TIP_ID}')) {{ \
             $ja.InputMethodTips.Add('{KOTOHA_TIP_ID}'); \
             Set-WinUserLanguageList $langs -Force; \
         }}"
    );
    let _ = Command::new("powershell.exe")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &ps_tip])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();

    // 2. Start Menu shortcuts
    if opts.start_menu && settings_exe.exists() {
        let s_esc = settings_exe.to_string_lossy().replace('\'', "''");
        let ps_menu = format!(
            "$d = Join-Path $env:APPDATA 'Microsoft\\Windows\\Start Menu\\Programs\\Kotoha'; \
             New-Item -ItemType Directory -Force -Path $d | Out-Null; \
             $w = New-Object -ComObject WScript.Shell; \
             $s1 = $w.CreateShortcut((Join-Path $d 'Kotoha 設定.lnk')); \
             $s1.TargetPath = '{s_esc}'; $s1.Save(); \
             $s2 = $w.CreateShortcut((Join-Path $d 'Kotoha 単語登録.lnk')); \
             $s2.TargetPath = '{s_esc}'; $s2.Arguments = '--register'; $s2.Save();"
        );
        let _ = Command::new("powershell.exe")
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &ps_menu])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }

    // 3. Login autostart (HKCU\...\Run\Kotoha)
    let run_sub = r"Software\Microsoft\Windows\CurrentVersion\Run";
    if opts.autostart && tray_exe.exists() {
        let _ = reg_set_sz(
            HKEY_CURRENT_USER,
            run_sub,
            Some("Kotoha"),
            &format!("\"{}\"", tray_exe.display()),
        );
    } else {
        let sub_w = to_wide_nul(run_sub);
        let val_w = to_wide_nul("Kotoha");
        let mut hkey = HKEY::default();
        unsafe {
            if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(sub_w.as_ptr()), 0, KEY_WRITE, &mut hkey).is_ok() {
                let _ = RegDeleteValueW(hkey, PCWSTR(val_w.as_ptr()));
                let _ = RegCloseKey(hkey);
            }
        }
    }

    // 4. Launch tray supervisor (which automatically spawns linuxime-daemon.exe silently).
    if opts.launch_after && tray_exe.exists() {
        let _ = Command::new(&tray_exe)
            .current_dir(&opts.install_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

/// Remove per-user language tip, Start Menu shortcuts, autostart entry, and optionally user data.
pub fn cleanup_user_session(remove_user_data: bool) {
    let ps_tip = format!(
        "$langs = Get-WinUserLanguageList; \
         $ja = $langs | Where-Object {{ $_.LanguageTag -like 'ja*' }} | Select-Object -First 1; \
         if ($ja -and ($ja.InputMethodTips -contains '{KOTOHA_TIP_ID}')) {{ \
             [void]$ja.InputMethodTips.Remove('{KOTOHA_TIP_ID}'); \
             Set-WinUserLanguageList $langs -Force; \
         }}"
    );
    let _ = Command::new("powershell.exe")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &ps_tip])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();

    if let Ok(appdata) = std::env::var("APPDATA") {
        let menu_dir = PathBuf::from(&appdata)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join("Kotoha");
        let _ = fs::remove_dir_all(menu_dir);
        if remove_user_data {
            let _ = fs::remove_dir_all(PathBuf::from(&appdata).join("kotoha"));
        }
    }
    if remove_user_data {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            let _ = fs::remove_dir_all(PathBuf::from(local).join("kotoha"));
        }
    }

    let sub_w = to_wide_nul(r"Software\Microsoft\Windows\CurrentVersion\Run");
    let val_w = to_wide_nul("Kotoha");
    let mut hkey = HKEY::default();
    unsafe {
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(sub_w.as_ptr()), 0, KEY_WRITE, &mut hkey).is_ok() {
            let _ = RegDeleteValueW(hkey, PCWSTR(val_w.as_ptr()));
            let _ = RegCloseKey(hkey);
        }
    }
}

/// Elevated worker performing machine-wide uninstallation.
pub fn run_worker_uninstall(status_file: Option<&Path>) -> io::Result<()> {
    write_status(status_file, 15, "Kotoha プロセスを停止中...", "デーモンとシステムトレイを終了しています");
    stop_kotoha_processes();

    let install_dir = read_installed_dir().unwrap_or_else(default_install_dir);
    let dll = install_dir.join("kotoha_tsf.dll");

    write_status(status_file, 45, "Windows TSF IME 登録を解除中...", "regsvr32 /u を実行しています");
    if dll.exists() {
        let _ = Command::new("regsvr32.exe")
            .args(["/u", "/s"])
            .arg(&dll)
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }

    write_status(status_file, 68, "レジストリ情報を削除中...", "アプリ一覧と構成キーを削除しています");
    for key in [
        r"SOFTWARE\Kotoha",
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Kotoha",
    ] {
        let w = to_wide_nul(key);
        unsafe {
            let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE, PCWSTR(w.as_ptr()));
        }
    }

    write_status(status_file, 85, "プログラムファイルを削除中...", &install_dir.display().to_string());
    // Best-effort remove files now (skip self executable), then schedule delayed dir cleanup.
    let self_exe = std::env::current_exe().ok();
    if let Ok(rd) = fs::read_dir(&install_dir) {
        for e in rd.flatten() {
            let p = e.path();
            if self_exe.as_ref().is_some_and(|s| s == &p) {
                continue;
            }
            if p.is_dir() {
                let _ = fs::remove_dir_all(&p);
            } else {
                let _ = fs::remove_file(&p);
            }
        }
    }

    // Delayed cleanup of install_dir & kotoha-uninstall.exe after this process exits.
    if install_dir.exists() {
        let cmd_str = format!(
            "ping 127.0.0.1 -n 3 > NUL & rmdir /S /Q \"{}\"",
            install_dir.display()
        );
        let _ = Command::new("cmd.exe")
            .args(["/C", &cmd_str])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }

    write_status(status_file, 100, "アンインストール完了", "Kotoha をシステムから削除しました");
    Ok(())
}

pub fn launch_installed_settings(install_dir: &Path) {
    let exe = install_dir.join("kotoha-settings.exe");
    if exe.exists() {
        let open_w = to_wide_nul("open");
        let exe_w = to_wide_nul(&exe.to_string_lossy());
        unsafe {
            windows::Win32::UI::Shell::ShellExecuteW(
                None,
                PCWSTR(open_w.as_ptr()),
                PCWSTR(exe_w.as_ptr()),
                PCWSTR::null(),
                None,
                SW_SHOWNORMAL,
            );
        }
    }
}
