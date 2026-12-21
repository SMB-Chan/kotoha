//! Backend data layer for `kotoha-settings.exe`:
//! - `%APPDATA%\kotoha\config.toml` & `user_dict.tsv`
//! - `%LOCALAPPDATA%\kotoha\memory.tsv` & daemon logs
//! - Named Pipe IPC (`DaemonClient`) for status, hot-reload, word add, memory, and conversion tests
//! - Registry integration (TSF COM check, InstallDir/RepoDir lookup, Login Autostart)
//! - Daemon lifecycle control (Start / Stop / Restart) and clipboard text helper.

use std::ffi::c_void;
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use kotoha_tsf::client::{DaemonClient, DaemonStatus, escape_json};
use kotoha_tsf::ui_config::{ThemeMode, UiAppearance};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ,
    RRF_RT_REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegGetValueW, RegOpenKeyExW,
    RegSetValueExW,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows_core::PCWSTR;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CF_UNICODETEXT: u32 = 13;

pub fn to_wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn format_commas(n: usize) -> String {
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

pub fn config_dir() -> PathBuf {
    std::env::var("APPDATA")
        .map(|d| PathBuf::from(d).join("kotoha"))
        .unwrap_or_else(|_| PathBuf::from("."))
}

pub fn local_data_dir() -> PathBuf {
    std::env::var("LOCALAPPDATA")
        .map(|d| PathBuf::from(d).join("kotoha"))
        .unwrap_or_else(|_| PathBuf::from("."))
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.toml")
}

pub fn user_dict_path() -> PathBuf {
    config_dir().join("user_dict.tsv")
}

pub fn memory_path() -> PathBuf {
    local_data_dir().join("memory.tsv")
}

fn read_hklm_sz(subkey: &str, value_name: Option<&str>) -> Option<String> {
    let sub = to_wide_nul(subkey);
    let val_w = value_name.map(to_wide_nul);
    let val_ptr = val_w
        .as_ref()
        .map(|v| PCWSTR(v.as_ptr()))
        .unwrap_or(PCWSTR::null());
    let mut buf = vec![0u16; 512];
    let mut size = (buf.len() * 2) as u32;
    let ok = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(sub.as_ptr()),
            val_ptr,
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast::<c_void>()),
            Some(&mut size),
        )
    };
    if ok.is_ok() {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        if len > 0 {
            return Some(String::from_utf16_lossy(&buf[..len]));
        }
    }
    None
}

pub fn find_repo_root() -> PathBuf {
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
    if let Some(inst) = read_hklm_sz(r"SOFTWARE\Kotoha", Some("InstallDir")) {
        let p = PathBuf::from(inst);
        if p.join("linuxime-daemon.exe").exists() || p.join("models").exists() {
            return p;
        }
    }
    if let Some(repo) = read_hklm_sz(r"SOFTWARE\Kotoha", Some("RepoDir")) {
        let p = PathBuf::from(repo);
        if p.exists() {
            return p;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            return dir.to_path_buf();
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

pub fn find_daemon_exe(root: &Path) -> Option<PathBuf> {
    [
        root.join("target").join("release").join("linuxime-daemon.exe"),
        root.join("target").join("debug").join("linuxime-daemon.exe"),
        root.join("linuxime-daemon.exe"),
    ]
    .into_iter()
    .find(|p| p.exists())
}

pub fn find_tray_exe(root: &Path) -> Option<PathBuf> {
    let mut cands = Vec::new();
    if let Some(inst) = read_hklm_sz(r"SOFTWARE\Kotoha", Some("InstallDir")) {
        cands.push(PathBuf::from(inst).join("kotoha-tray.exe"));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            cands.push(dir.join("kotoha-tray.exe"));
        }
    }
    cands.push(root.join("windows").join("target").join("release").join("kotoha-tray.exe"));
    cands.push(root.join("windows").join("target").join("debug").join("kotoha-tray.exe"));
    cands.into_iter().find(|p| p.exists())
}

#[derive(Debug, Clone, PartialEq)]
pub struct KotohaConfig {
    pub live_conversion: bool,
    pub shift_english_mode: bool,
    pub emoji_candidates: bool,
    pub punctuation: String, // "jp" | "en" | "mixed"
    pub space_width: String, // "half" | "full"
    pub threads: usize,
    pub max_branches: usize,
    pub branch_margin: f64,
    pub ui: UiAppearance,
}

impl Default for KotohaConfig {
    fn default() -> Self {
        let default_threads = std::thread::available_parallelism()
            .map(|n| (n.get() / 2).clamp(2, 4))
            .unwrap_or(2);
        Self {
            live_conversion: true,
            shift_english_mode: true,
            emoji_candidates: true,
            punctuation: "jp".to_string(),
            space_width: "half".to_string(),
            threads: default_threads,
            max_branches: 3,
            branch_margin: 2.5,
            ui: UiAppearance::default(),
        }
    }
}

impl KotohaConfig {
    pub fn from_toml_str(s: &str) -> Self {
        let mut cfg = Self::default();
        for raw in s.lines() {
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() || line.starts_with('[') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let key = k.trim();
            let val = v.trim().trim_matches('"').trim_matches('\'');
            match key {
                "live_conversion" => {
                    if let Ok(b) = val.parse::<bool>() {
                        cfg.live_conversion = b;
                    }
                }
                "shift_english_mode" => {
                    if let Ok(b) = val.parse::<bool>() {
                        cfg.shift_english_mode = b;
                    }
                }
                "emoji_candidates" => {
                    if let Ok(b) = val.parse::<bool>() {
                        cfg.emoji_candidates = b;
                    }
                }
                "punctuation" | "punctuation_style" => {
                    cfg.punctuation = match val.to_ascii_lowercase().as_str() {
                        "en" | "fullwidth_ascii" | "comma_period" => "en".to_string(),
                        "mixed" => "mixed".to_string(),
                        _ => "jp".to_string(),
                    };
                }
                "space_width" => {
                    cfg.space_width = match val.to_ascii_lowercase().as_str() {
                        "full" | "wide" => "full".to_string(),
                        _ => "half".to_string(),
                    };
                }
                "threads" => {
                    if let Ok(n) = val.parse::<usize>() {
                        cfg.threads = n.clamp(1, 16);
                    }
                }
                "max_branches" => {
                    if let Ok(n) = val.parse::<usize>() {
                        cfg.max_branches = n.min(4);
                    }
                }
                "branch_margin" => {
                    if let Ok(m) = val.parse::<f64>() {
                        cfg.branch_margin = (m.clamp(0.0, 6.0) * 10.0).round() / 10.0;
                    }
                }
                "candidate_theme" | "ui_theme" => {
                    cfg.ui.theme = ThemeMode::from_str_lossy(val);
                }
                "candidate_font_size" | "ui_font_size" => {
                    if let Ok(n) = val.parse::<u32>() {
                        cfg.ui.font_size = n.clamp(11, 22);
                    }
                }
                "candidate_page_size" | "ui_page_size" => {
                    if let Ok(n) = val.parse::<usize>() {
                        cfg.ui.page_size = n.clamp(5, 9);
                    }
                }
                "show_candidate_footer" | "ui_footer" => {
                    if let Ok(b) = val.parse::<bool>() {
                        cfg.ui.show_footer = b;
                    }
                }
                "show_mode_indicator" | "ui_mode_indicator" => {
                    if let Ok(b) = val.parse::<bool>() {
                        cfg.ui.show_mode_indicator = b;
                    }
                }
                _ => {}
            }
        }
        cfg
    }

    pub fn to_toml_string(&self) -> String {
        format!(
            "# Kotoha (Windows) user configuration\n\
             live_conversion = {}\n\
             shift_english_mode = {}  # Shift+Letter starts inline English word (Rust, GitHub, API)\n\
             emoji_candidates = {}    # Append emoji candidates after kanji (e.g. かんりょう -> ✅)\n\
             punctuation = \"{}\"      # jp (、。) | en (，．) | mixed (、．)\n\
             space_width = \"{}\"      # half ( ) | full (　)\n\
             threads = {}\n\
             max_branches = {}\n\
             branch_margin = {:.1}\n\
             candidate_theme = \"{}\"  # auto | light | dark\n\
             candidate_font_size = {}\n\
             candidate_page_size = {}\n\
             show_candidate_footer = {}\n\
             show_mode_indicator = {}\n",
            self.live_conversion,
            self.shift_english_mode,
            self.emoji_candidates,
            self.punctuation,
            self.space_width,
            self.threads,
            self.max_branches,
            self.branch_margin,
            self.ui.theme.as_str(),
            self.ui.font_size,
            self.ui.page_size,
            self.ui.show_footer,
            self.ui.show_mode_indicator,
        )
    }

    pub fn load() -> Self {
        let p = config_path();
        match fs::read_to_string(p) {
            Ok(s) => Self::from_toml_str(&s),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) -> std::io::Result<()> {
        let dir = config_dir();
        fs::create_dir_all(&dir)?;
        fs::write(config_path(), self.to_toml_string())
    }
}

pub const POS_OPTIONS: &[(&str, &str)] = &[
    ("noun", "名詞"),
    ("verb", "動詞"),
    ("adj", "形容詞"),
    ("adverb", "副詞"),
    ("prefix", "接頭辞"),
    ("suffix", "接尾辞"),
    ("punct", "記号"),
    ("other", "その他"),
];

pub fn pos_code_to_ja(code: &str) -> &'static str {
    let lower = code.trim().to_ascii_lowercase();
    for &(c, ja) in POS_OPTIONS {
        if c == lower || code.trim().starts_with(ja) {
            return ja;
        }
    }
    "名詞"
}

pub fn normalize_pos_code(raw: &str) -> String {
    let s = raw.trim();
    let lower = s.to_ascii_lowercase();
    if lower.is_empty() || lower == "noun" || s.starts_with("名詞") || s.contains("固有名詞") || s.contains("人名") {
        "noun".to_string()
    } else if lower == "verb" || s.starts_with("動詞") {
        "verb".to_string()
    } else if lower == "adj" || s.starts_with("形容詞") {
        "adj".to_string()
    } else if lower == "adverb" || s.starts_with("副詞") {
        "adverb".to_string()
    } else if lower == "prefix" || s.starts_with("接頭") {
        "prefix".to_string()
    } else if lower == "suffix" || s.starts_with("接尾") {
        "suffix".to_string()
    } else if lower == "punct" || s.starts_with("記号") || s.contains("顔文字") {
        "punct".to_string()
    } else if lower == "other" || s.starts_with("その他") {
        "other".to_string()
    } else {
        "noun".to_string()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserWord {
    pub reading: String,
    pub surface: String,
    pub pos: String,
    pub cost: i32,
}

pub fn load_user_dict() -> Vec<UserWord> {
    load_user_dict_from(&user_dict_path())
}

pub fn load_user_dict_from(path: &Path) -> Vec<UserWord> {
    let Ok(content) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('!') {
            continue;
        }
        let mut parts = line.split('\t');
        let Some(r) = parts.next().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let Some(s) = parts.next().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let pos = parts
            .next()
            .map(normalize_pos_code)
            .unwrap_or_else(|| "noun".to_string());
        let cost = parts
            .next()
            .and_then(|c| c.trim().parse::<i32>().ok())
            .unwrap_or(1500);
        rows.push(UserWord {
            reading: r.to_string(),
            surface: s.to_string(),
            pos,
            cost,
        });
    }
    rows
}

pub fn save_user_dict(rows: &[UserWord]) -> std::io::Result<()> {
    let dir = config_dir();
    fs::create_dir_all(&dir)?;
    save_user_dict_to(&user_dict_path(), rows)
}

pub fn save_user_dict_to(path: &Path, rows: &[UserWord]) -> std::io::Result<()> {
    let mut out = String::from("# reading\tsurface\tpos\tcost\n");
    for w in rows {
        out.push_str(&format!("{}\t{}\t{}\t{}\n", w.reading, w.surface, w.pos, w.cost));
    }
    fs::write(path, out)
}

pub fn import_tsv_into_user_dict(src: &Path) -> std::io::Result<(usize, usize)> {
    let mut rows = load_user_dict();
    let incoming = load_user_dict_from(src);
    let mut added = 0usize;
    for w in incoming {
        let dup = rows
            .iter()
            .any(|e| e.reading == w.reading && e.surface == w.surface);
        if !dup {
            rows.push(w);
            added += 1;
        }
    }
    save_user_dict(&rows)?;
    Ok((added, rows.len()))
}

pub fn add_user_word_live(
    client: &mut DaemonClient,
    reading: &str,
    surface: &str,
    pos: &str,
) -> bool {
    let reading = reading.trim();
    let surface = surface.trim();
    let pos_code = normalize_pos_code(pos);
    if reading.is_empty() || surface.is_empty() {
        return false;
    }

    // Update local TSV without duplicates, then hot-reload (or add_word).
    let mut rows = load_user_dict();
    if let Some(existing) = rows
        .iter_mut()
        .find(|w| w.reading == reading && w.surface == surface)
    {
        existing.pos = pos_code.clone();
    } else {
        rows.push(UserWord {
            reading: reading.to_string(),
            surface: surface.to_string(),
            pos: pos_code.clone(),
            cost: 1500,
        });
    }
    let _ = save_user_dict(&rows);

    if client.send_reload("settings").is_some_and(|r| r.ok) {
        return true;
    }
    let req = format!(
        "{{\"op\":\"add_word\",\"reading\":\"{}\",\"surface\":\"{}\",\"pos\":\"{}\"}}",
        escape_json(reading),
        escape_json(surface),
        escape_json(&pos_code)
    );
    client.send_raw(&req).is_some_and(|s| s.contains("\"ok\":true"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorrectionItem {
    pub reading: String,
    pub rejected: String,
    pub accepted: String,
    pub tick: u64,
}

pub fn load_corrections(client: &mut DaemonClient) -> (usize, Vec<CorrectionItem>) {
    if let Some(raw) = client.send_raw(r#"{"op":"list_memory"}"#) {
        if raw.contains("\"ok\":true") {
            return parse_list_memory_json(&raw);
        }
    }
    load_corrections_offline()
}

pub fn load_corrections_offline() -> (usize, Vec<CorrectionItem>) {
    let Ok(content) = fs::read_to_string(memory_path()) else {
        return (0, Vec::new());
    };
    let mut learned = 0usize;
    let mut items = Vec::new();
    for line in content.lines() {
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.first() == Some(&"S") {
            learned += 1;
        } else if parts.len() >= 5 && parts[0] == "C" {
            items.push(CorrectionItem {
                reading: parts[1].to_string(),
                rejected: parts[2].to_string(),
                accepted: parts[3].to_string(),
                tick: parts[4].parse().unwrap_or(0),
            });
        }
    }
    items.reverse();
    (learned, items)
}

pub fn delete_correction(client: &mut DaemonClient, reading: &str, accepted: &str) -> bool {
    let req = format!(
        "{{\"op\":\"delete_correction\",\"reading\":\"{}\",\"accepted\":\"{}\"}}",
        escape_json(reading),
        escape_json(accepted)
    );
    if client.send_raw(&req).is_some_and(|s| s.contains("\"ok\":true")) {
        return true;
    }
    // Offline fallback: filter memory.tsv directly.
    let p = memory_path();
    if let Ok(content) = fs::read_to_string(&p) {
        let filtered: Vec<&str> = content
            .lines()
            .filter(|line| {
                let parts: Vec<&str> = line.split('\t').collect();
                !(parts.len() >= 4 && parts[0] == "C" && parts[1] == reading && parts[3] == accepted)
            })
            .collect();
        let _ = fs::write(p, filtered.join("\n") + "\n");
    }
    false
}

pub fn clear_memory(client: &mut DaemonClient) -> bool {
    let ok = client
        .send_raw(r#"{"op":"clear_memory"}"#)
        .is_some_and(|s| s.contains("\"ok\":true"));
    let p = memory_path();
    if p.exists() {
        let _ = fs::remove_file(p);
    }
    ok
}

pub fn parse_list_memory_json(json: &str) -> (usize, Vec<CorrectionItem>) {
    let learned = extract_json_u64(json, "learned_readings").unwrap_or(0) as usize;
    let mut items = Vec::new();
    let Some(arr_start) = json.find("\"corrections\"").and_then(|i| json[i..].find('[').map(|j| i + j + 1)) else {
        return (learned, items);
    };
    let slice = &json[arr_start..];
    let mut pos = 0usize;
    while let Some(obj_rel) = slice[pos..].find('{') {
        let obj_start = pos + obj_rel;
        // Find matching '}' outside JSON string literals.
        let mut in_str = false;
        let mut esc = false;
        let mut obj_end = None;
        for (i, b) in slice[obj_start..].bytes().enumerate() {
            if in_str {
                if esc {
                    esc = false;
                } else if b == b'\\' {
                    esc = true;
                } else if b == b'"' {
                    in_str = false;
                }
            } else if b == b'"' {
                in_str = true;
            } else if b == b'}' {
                obj_end = Some(obj_start + i);
                break;
            }
        }
        let Some(end) = obj_end else { break };
        let obj = &slice[obj_start..=end];
        items.push(CorrectionItem {
            reading: extract_json_str(obj, "reading").unwrap_or_default(),
            rejected: extract_json_str(obj, "rejected").unwrap_or_default(),
            accepted: extract_json_str(obj, "accepted").unwrap_or_default(),
            tick: extract_json_u64(obj, "tick").unwrap_or(0),
        });
        pos = end + 1;
    }
    (learned, items)
}

#[derive(Debug, Clone, Default)]
pub struct PreviewResult {
    pub ok: bool,
    pub ms: f64,
    pub candidates: Vec<String>,
}

pub fn run_convert_preview(
    client: &mut DaemonClient,
    context: &str,
    reading: &str,
) -> PreviewResult {
    let req = format!(
        "{{\"op\":\"convert_preview\",\"context\":\"{}\",\"reading\":\"{}\"}}",
        escape_json(context),
        escape_json(reading)
    );
    let Some(raw) = client.send_raw(&req) else {
        return PreviewResult::default();
    };
    if !raw.contains("\"ok\":true") {
        return PreviewResult::default();
    }
    let ms = extract_json_f64(&raw, "ms").unwrap_or(0.0);
    let parsed = kotoha_tsf::client::parse_engine_response(&raw);
    PreviewResult {
        ok: true,
        ms,
        candidates: parsed.candidates,
    }
}

pub fn is_autostart_enabled() -> bool {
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

pub fn set_autostart(enabled: bool, root: &Path) -> bool {
    let sub = to_wide_nul(r"Software\Microsoft\Windows\CurrentVersion\Run");
    let val = to_wide_nul("Kotoha");
    if enabled {
        let Some(tray) = find_tray_exe(root) else {
            return false;
        };
        let cmd_val = to_wide_nul(&format!("\"{}\"", tray.display()));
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
                let res = RegSetValueExW(hkey, PCWSTR(val.as_ptr()), 0, REG_SZ, Some(bytes)).is_ok();
                let _ = RegCloseKey(hkey);
                return res;
            }
        }
        false
    } else {
        let mut hkey = HKEY::default();
        unsafe {
            if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(sub.as_ptr()), 0, KEY_WRITE, &mut hkey)
                .is_ok()
            {
                let _ = RegDeleteValueW(hkey, PCWSTR(val.as_ptr()));
                let _ = RegCloseKey(hkey);
                return true;
            }
        }
        true
    }
}

#[derive(Debug, Clone)]
pub struct HealthCheckItem {
    pub label: String,
    pub ok: bool,
    pub detail: String,
}

#[derive(Debug, Clone)]
pub struct DoctorSnapshot {
    pub status: Option<DaemonStatus>,
    pub tsf_dll: Option<String>,
    pub autostart: bool,
    pub checks: Vec<HealthCheckItem>,
    pub log_tail: Vec<String>,
}

pub fn collect_doctor_snapshot(client: &mut DaemonClient, root: &Path) -> DoctorSnapshot {
    let status = client.send_detailed_status("settings").filter(|s| s.ok);
    let tsf_dll = read_hklm_sz(
        r"SOFTWARE\Classes\CLSID\{6E8D4F10-4A3B-4B9E-9A21-7C4E5D2F1001}\InprocServer32",
        None,
    );
    let autostart = is_autostart_enabled();

    let mut checks = Vec::new();
    checks.push(HealthCheckItem {
        label: "Kotoha 変換デーモン".to_string(),
        ok: status.is_some(),
        detail: match &status {
            Some(st) if st.pid > 0 => format!(
                "稼働中 (PID {} / {}語 / カスケード{})",
                st.pid,
                format_commas(st.entries),
                if st.cascade { "有効" } else { "単体" }
            ),
            Some(st) => format!(
                "稼働中 ({}語 / カスケード{})",
                format_commas(st.entries),
                if st.cascade { "有効" } else { "単体" }
            ),
            None => "停止中（「起動」ボタンまたは .\\kotoha.cmd start）".to_string(),
        },
    });
    checks.push(HealthCheckItem {
        label: "Windows TSF IME 登録".to_string(),
        ok: tsf_dll.as_deref().is_some_and(|p| Path::new(p).exists()),
        detail: match &tsf_dll {
            Some(p) if Path::new(p).exists() => format!("登録済み ({p})"),
            Some(p) => format!("登録パス不在 ({p})"),
            None => "未登録（管理者権限で .\\kotoha.cmd install を実行）".to_string(),
        },
    });

    let mozc_dir = root.join("data").join("external").join("mozc");
    let mozc_bin = mozc_dir.join(".linuxime_dict.bin");
    let mozc_txt = mozc_dir.join("dictionary00.txt");
    let mozc_path = if mozc_bin.exists() { mozc_bin } else { mozc_txt };

    let file_checks = [
        ("linuxime-daemon.exe", find_daemon_exe(root)),
        ("kotoha-tray.exe", find_tray_exe(root)),
        ("llama-server.exe", Some(root.join("bin").join("llama").join("llama-server.exe"))),
        ("zenz-v3.2-small GGUF", Some(root.join("models").join("zenz-v3.2-small-patched.gguf"))),
        ("zenz-v3.2-xsmall GGUF", Some(root.join("models").join("zenz-v3.2-xsmall-patched.gguf"))),
        ("Mozc 辞書 & 接続行列", Some(mozc_path)),
    ];
    for (name, path_opt) in file_checks {
        let ok = path_opt.as_ref().is_some_and(|p| p.exists());
        let detail = match path_opt {
            Some(p) if ok => p.display().to_string(),
            Some(p) => format!("未配置: {}", p.display()),
            None => "未ビルド / 未配置".to_string(),
        };
        checks.push(HealthCheckItem {
            label: name.to_string(),
            ok,
            detail,
        });
    }

    let log_tail = read_daemon_log_tail(14);
    DoctorSnapshot {
        status,
        tsf_dll,
        autostart,
        checks,
        log_tail,
    }
}

pub fn read_daemon_log_tail(max_lines: usize) -> Vec<String> {
    let dir = local_data_dir();
    let candidates = [dir.join("daemon.err.log"), dir.join("daemon.log")];
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for p in candidates {
        if let Ok(meta) = fs::metadata(&p) {
            if meta.len() > 0 {
                let mtime = meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                if best.as_ref().is_none_or(|(t, _)| mtime > *t) {
                    best = Some((mtime, p));
                }
            }
        }
    }
    let Some((_, path)) = best else {
        return vec!["(ログファイルはまだありません)".to_string()];
    };
    let Ok(text) = fs::read_to_string(path) else {
        return vec!["(ログを読み込めませんでした)".to_string()];
    };
    let lines: Vec<String> = text
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    if lines.len() <= max_lines {
        lines
    } else {
        lines[lines.len() - max_lines..].to_vec()
    }
}

pub fn start_daemon(root: &Path) -> bool {
    let Some(exe) = find_daemon_exe(root) else {
        return false;
    };
    let log_dir = local_data_dir();
    let _ = fs::create_dir_all(&log_dir);
    let log_path = log_dir.join("daemon.err.log");

    let mut cmd = Command::new(&exe);
    cmd.current_dir(root)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null());
    if let Ok(file) = fs::OpenOptions::new().create(true).append(true).open(&log_path) {
        cmd.stdout(Stdio::null()).stderr(Stdio::from(file));
    } else {
        cmd.stdout(Stdio::null()).stderr(Stdio::null());
    }
    cmd.spawn().is_ok()
}

pub fn stop_daemon(client: &mut DaemonClient) {
    let _ = client.send_raw(r#"{"op":"shutdown"}"#);
    client.close();
}

pub fn restart_daemon(client: &mut DaemonClient, root: &Path) -> bool {
    stop_daemon(client);
    std::thread::sleep(Duration::from_millis(350));
    start_daemon(root)
}

pub fn open_folder(path: &Path) {
    let _ = fs::create_dir_all(path);
    let open_w = to_wide_nul("open");
    let path_w = to_wide_nul(&path.to_string_lossy());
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

/// Read short single-line Unicode text from the Windows clipboard (max 64 chars)
/// for quick word registration prefill.
pub fn read_short_clipboard_text() -> Option<String> {
    unsafe {
        if OpenClipboard(None).is_err() {
            return None;
        }
        let result = (|| -> Option<String> {
            let h: HANDLE = GetClipboardData(CF_UNICODETEXT).ok()?;
            if h.0.is_null() {
                return None;
            }
            let hglobal = windows::Win32::Foundation::HGLOBAL(h.0);
            let ptr = GlobalLock(hglobal) as *const u16;
            if ptr.is_null() {
                return None;
            }
            let mut len = 0usize;
            while len < 256 && *ptr.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(ptr, len);
            let text = String::from_utf16_lossy(slice);
            let _ = GlobalUnlock(hglobal);
            let trimmed = text.lines().next().unwrap_or("").trim();
            if trimmed.is_empty() || trimmed.chars().count() > 48 {
                None
            } else {
                Some(trimmed.to_string())
            }
        })();
        let _ = CloseClipboard();
        result
    }
}

fn find_json_val_pos(json: &str, key: &str) -> Option<usize> {
    let needle = format!("\"{key}\"");
    let mut search = 0usize;
    while let Some(rel) = json[search..].find(&needle) {
        let after = search + rel + needle.len();
        let trimmed = json[after..].trim_start();
        if let Some(after_colon) = trimmed.strip_prefix(':') {
            let off = json.len() - after_colon.len();
            let ws = after_colon.len() - after_colon.trim_start().len();
            return Some(off + ws);
        }
        search = after;
    }
    None
}

fn extract_json_u64(json: &str, key: &str) -> Option<u64> {
    let pos = find_json_val_pos(json, key)?;
    let num: String = json[pos..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    num.parse::<u64>().ok()
}

fn extract_json_f64(json: &str, key: &str) -> Option<f64> {
    let pos = find_json_val_pos(json, key)?;
    let num: String = json[pos..]
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
        .collect();
    num.parse::<f64>().ok()
}

fn extract_json_str(json: &str, key: &str) -> Option<String> {
    let mut pos = find_json_val_pos(json, key)?;
    let bytes = json.as_bytes();
    if pos >= bytes.len() || bytes[pos] != b'"' {
        return None;
    }
    pos += 1;
    let mut out = String::new();
    let mut chars = json[pos..].chars();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return Some(out),
            '\\' => {
                let esc = chars.next()?;
                match esc {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    '/' => out.push('/'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    'u' => {
                        let mut v = 0u32;
                        for _ in 0..4 {
                            let c = chars.next()?;
                            v = (v << 4) | c.to_digit(16)?;
                        }
                        if let Some(decoded) = char::from_u32(v) {
                            out.push(decoded);
                        }
                    }
                    other => out.push(other),
                }
            }
            c => out.push(c),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_roundtrip_preserves_engine_and_ui_fields() {
        let mut cfg = KotohaConfig::default();
        cfg.live_conversion = false;
        cfg.punctuation = "en".to_string();
        cfg.space_width = "full".to_string();
        cfg.threads = 4;
        cfg.max_branches = 2;
        cfg.branch_margin = 3.1;
        cfg.ui = UiAppearance {
            theme: ThemeMode::Dark,
            font_size: 18,
            page_size: 7,
            show_footer: false,
            show_mode_indicator: false,
        };
        let parsed = KotohaConfig::from_toml_str(&cfg.to_toml_string());
        assert_eq!(parsed, cfg);
    }

    #[test]
    fn parses_list_memory_json_correctly() {
        let sample = r#"{"ok":true,"learned_readings":14,"corrections":[{"reading":"はし","rejected":"箸","accepted":"橋","tick":7},{"reading":"かんりょう","rejected":"官僚","accepted":"完了","tick":9}]}"#;
        let (learned, items) = parse_list_memory_json(sample);
        assert_eq!(learned, 14);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].reading, "はし");
        assert_eq!(items[0].rejected, "箸");
        assert_eq!(items[0].accepted, "橋");
        assert_eq!(items[1].tick, 9);
    }

    #[test]
    fn normalizes_mozc_and_kotoha_pos_labels() {
        assert_eq!(normalize_pos_code("名詞"), "noun");
        assert_eq!(normalize_pos_code("固有名詞"), "noun");
        assert_eq!(normalize_pos_code("動詞"), "verb");
        assert_eq!(normalize_pos_code("記号"), "punct");
        assert_eq!(pos_code_to_ja("adj"), "形容詞");
    }
}
