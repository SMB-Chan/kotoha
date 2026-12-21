//! Persistent Windows Named Pipe JSON client speaking to `linuxime-daemon.exe`.
//!
//! Designed specifically for TSF in-process DLL safety:
//! - Short non-blocking wait on `ERROR_PIPE_BUSY` (never freezes host app UI thread).
//! - Cooldown on missing pipe so typing still works smoothly when the daemon is stopped.
//! - Zero external JSON crate dependencies.

use std::ffi::c_void;
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{
    CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY, GENERIC_READ, GENERIC_WRITE, GetLastError,
    HANDLE, INVALID_HANDLE_VALUE,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_NONE, OPEN_EXISTING, ReadFile, WriteFile,
};
use windows::Win32::System::Pipes::WaitNamedPipeW;
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use windows_core::PCWSTR;

use crate::ui_config::{ThemeMode, UiAppearance};

pub const DEFAULT_PIPE_NAME: &str = r"\\.\pipe\kotoha-ime";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
static LAST_AUTOSTART_SECS: AtomicI64 = AtomicI64::new(0);

/// Optional debug trace written to `%LOCALAPPDATA%\kotoha\tsf-debug.log` when
/// `KOTOHA_TSF_DEBUG=1` or `%LOCALAPPDATA%\kotoha\debug.flag` is present.
pub fn debug_log(msg: &str) {
    let enabled = std::env::var("KOTOHA_TSF_DEBUG").ok().as_deref() == Some("1")
        || std::env::var("LOCALAPPDATA")
            .map(|d| PathBuf::from(d).join("kotoha").join("debug.flag").exists())
            .unwrap_or(false);
    if !enabled {
        return;
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let dir = PathBuf::from(local).join("kotoha");
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("tsf-debug.log"))
        {
            let pid = std::process::id();
            let _ = writeln!(f, "[pid={pid}] {msg}");
        }
    }
}

fn read_hklm_kotoha_str(value_name: &str) -> Option<PathBuf> {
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

/// Best-effort lazy launch of `linuxime-daemon.exe` if the Named Pipe is not running yet.
/// Rate-limited to once per 15 seconds and safe to fail silently inside AppContainer.
pub fn maybe_autostart_daemon() {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let prev = LAST_AUTOSTART_SECS.load(Ordering::Relaxed);
    if now - prev < 15 {
        return;
    }
    if LAST_AUTOSTART_SECS
        .compare_exchange(prev, now, Ordering::SeqCst, Ordering::Relaxed)
        .is_err()
    {
        return;
    }

    let mut candidates = Vec::new();
    if let Some(inst) = read_hklm_kotoha_str("InstallDir") {
        candidates.push((inst.join("linuxime-daemon.exe"), inst));
    }
    if let Some(repo_dir) = read_hklm_kotoha_str("RepoDir") {
        candidates.push((
            repo_dir.join("target").join("release").join("linuxime-daemon.exe"),
            repo_dir.clone(),
        ));
        candidates.push((repo_dir.join("linuxime-daemon.exe"), repo_dir));
    }

    if let Some((exe, cwd)) = candidates.into_iter().find(|(p, _)| p.exists()) {
        debug_log(&format!("Auto-starting daemon: {}", exe.display()));
        let _ = Command::new(&exe)
            .current_dir(&cwd)
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EngineResponse {
    pub ok: bool,
    pub consumed: bool,
    pub direct: bool,
    pub live: bool,
    pub preedit: String,
    pub cursor: usize,
    pub focus_start: usize,
    pub focus_end: usize,
    pub delete_offset: i32,
    pub delete_chars: u32,
    pub commit: Option<String>,
    pub candidates: Vec<String>,
    pub selected: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DaemonStatus {
    pub ok: bool,
    pub entries: usize,
    pub corrections: usize,
    pub learned_readings: usize,
    pub sessions: usize,
    pub direct: bool,
    pub live: bool,
    pub cascade: bool,
    pub pid: u32,
    pub config_rev: u64,
    pub ui: UiAppearance,
    pub has_ui_fields: bool,
}

pub struct DaemonClient {
    pipe_name: String,
    handle: Option<HANDLE>,
    read_buf: Vec<u8>,
    last_connect_fail: Option<Instant>,
}

impl DaemonClient {
    pub fn new() -> Self {
        let pipe_name = std::env::var("KOTOHA_PIPE")
            .ok()
            .filter(|s| !s.is_empty())
            .map(|p| {
                if p.starts_with(r"\\.\pipe\") || p.starts_with(r"\\?\pipe\") {
                    p
                } else {
                    format!(r"\\.\pipe\{}", p.trim_start_matches(['\\', '/']))
                }
            })
            .unwrap_or_else(|| DEFAULT_PIPE_NAME.to_string());
        Self {
            pipe_name,
            handle: None,
            read_buf: Vec::with_capacity(4096),
            last_connect_fail: None,
        }
    }

    pub fn with_pipe_name(pipe_name: impl Into<String>) -> Self {
        Self {
            pipe_name: pipe_name.into(),
            handle: None,
            read_buf: Vec::with_capacity(4096),
            last_connect_fail: None,
        }
    }

    pub fn close(&mut self) {
        if let Some(h) = self.handle.take() {
            unsafe {
                let _ = CloseHandle(h);
            }
        }
        self.read_buf.clear();
    }

    fn ensure_connected(&mut self) -> bool {
        if self.handle.is_some() {
            return true;
        }
        if let Some(last) = self.last_connect_fail {
            if last.elapsed() < Duration::from_millis(800) {
                return false;
            }
        }
        let wide: Vec<u16> = self
            .pipe_name
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        for attempt in 0..2 {
            let h = unsafe {
                CreateFileW(
                    PCWSTR(wide.as_ptr()),
                    GENERIC_READ.0 | GENERIC_WRITE.0,
                    FILE_SHARE_NONE,
                    None,
                    OPEN_EXISTING,
                    FILE_FLAGS_AND_ATTRIBUTES(0),
                    HANDLE::default(),
                )
            };
            match h {
                Ok(valid) if valid != INVALID_HANDLE_VALUE && !valid.is_invalid() => {
                    self.handle = Some(valid);
                    self.last_connect_fail = None;
                    return true;
                }
                _ => {
                    let err = unsafe { GetLastError() };
                    if err == ERROR_PIPE_BUSY && attempt == 0 {
                        let _ = unsafe { WaitNamedPipeW(PCWSTR(wide.as_ptr()), 120) };
                        continue;
                    }
                    if err == ERROR_FILE_NOT_FOUND {
                        debug_log(&format!("Pipe not found: {}", self.pipe_name));
                        if self.pipe_name == DEFAULT_PIPE_NAME {
                            maybe_autostart_daemon();
                        }
                        self.last_connect_fail = Some(Instant::now());
                    } else {
                        debug_log(&format!("Pipe connect error: {err:?} ({})", self.pipe_name));
                        self.last_connect_fail = Some(Instant::now());
                    }
                    return false;
                }
            }
        }
        false
    }

    pub fn send_raw(&mut self, json_line: &str) -> Option<String> {
        let mut payload = json_line.as_bytes().to_vec();
        if !payload.ends_with(b"\n") {
            payload.push(b'\n');
        }

        for attempt in 0..2 {
            if !self.ensure_connected() {
                return None;
            }
            let h = self.handle?;
            let mut offset = 0usize;
            let mut write_ok = true;
            while offset < payload.len() {
                let mut written = 0u32;
                let chunk = &payload[offset..];
                let res = unsafe { WriteFile(h, Some(chunk), Some(&mut written), None) };
                if res.is_err() || written == 0 {
                    write_ok = false;
                    break;
                }
                offset += written as usize;
            }
            if !write_ok {
                self.close();
                if attempt == 0 {
                    continue;
                }
                return None;
            }
            if let Some(line) = self.read_line() {
                return Some(line);
            }
            self.close();
        }
        None
    }

    fn read_line(&mut self) -> Option<String> {
        let h = self.handle?;
        let mut tmp = [0u8; 4096];
        loop {
            if let Some(pos) = self.read_buf.iter().position(|&b| b == b'\n') {
                let line_bytes: Vec<u8> = self.read_buf.drain(..=pos).collect();
                return Some(String::from_utf8_lossy(&line_bytes).trim_end().to_string());
            }
            let mut n = 0u32;
            let res = unsafe { ReadFile(h, Some(&mut tmp), Some(&mut n), None) };
            if res.is_err() || n == 0 {
                return None;
            }
            self.read_buf.extend_from_slice(&tmp[..n as usize]);
            if self.read_buf.len() > 262_144 {
                self.read_buf.clear();
                return None;
            }
        }
    }

    pub fn send_key(&mut self, session: &str, ch: char) -> Option<EngineResponse> {
        let mut buf = [0u8; 4];
        let s = ch.encode_utf8(&mut buf);
        let req = format!(
            "{{\"session\":\"{}\",\"op\":\"key\",\"char\":\"{}\"}}",
            escape_json(session),
            escape_json(s)
        );
        self.send_raw(&req).map(|r| parse_engine_response(&r))
    }

    pub fn send_special(&mut self, session: &str, key_name: &str) -> Option<EngineResponse> {
        let req = format!(
            "{{\"session\":\"{}\",\"op\":\"special\",\"key\":\"{}\"}}",
            escape_json(session),
            escape_json(key_name)
        );
        self.send_raw(&req).map(|r| parse_engine_response(&r))
    }

    pub fn send_select(&mut self, session: &str, index: usize) -> Option<EngineResponse> {
        let req = format!(
            "{{\"session\":\"{}\",\"op\":\"select\",\"index\":{index}}}",
            escape_json(session)
        );
        self.send_raw(&req).map(|r| parse_engine_response(&r))
    }

    pub fn send_reset(&mut self, session: &str) -> Option<EngineResponse> {
        let req = format!("{{\"session\":\"{}\",\"op\":\"reset\"}}", escape_json(session));
        self.send_raw(&req).map(|r| parse_engine_response(&r))
    }

    pub fn send_status(&mut self, session: &str) -> Option<EngineResponse> {
        let req = format!("{{\"session\":\"{}\",\"op\":\"status\"}}", escape_json(session));
        self.send_raw(&req).map(|r| parse_engine_response(&r))
    }

    pub fn send_detailed_status(&mut self, session: &str) -> Option<DaemonStatus> {
        let req = format!("{{\"session\":\"{}\",\"op\":\"status\"}}", escape_json(session));
        self.send_raw(&req).map(|r| parse_daemon_status(&r))
    }

    pub fn send_reload(&mut self, session: &str) -> Option<EngineResponse> {
        let req = format!("{{\"session\":\"{}\",\"op\":\"reload\"}}", escape_json(session));
        self.send_raw(&req).map(|r| parse_engine_response(&r))
    }

    pub fn send_reload_status(&mut self, session: &str) -> Option<DaemonStatus> {
        let req = format!("{{\"session\":\"{}\",\"op\":\"reload\"}}", escape_json(session));
        self.send_raw(&req).map(|r| parse_daemon_status(&r))
    }

    pub fn send_surrounding(
        &mut self,
        session: &str,
        text: &str,
        cursor_byte: usize,
        anchor_byte: usize,
    ) -> bool {
        let req = format!(
            "{{\"session\":\"{}\",\"op\":\"surrounding\",\"text\":\"{}\",\"cursor_byte\":{cursor_byte},\"anchor_byte\":{anchor_byte}}}",
            escape_json(session),
            escape_json(text)
        );
        self.send_raw(&req).is_some()
    }
}

impl Drop for DaemonClient {
    fn drop(&mut self) {
        self.close();
    }
}

pub fn escape_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn find_key_value_pos(json: &str, key: &str) -> Option<usize> {
    let needle = format!("\"{key}\"");
    let mut search = 0usize;
    while let Some(rel) = json[search..].find(&needle) {
        let idx = search + rel;
        let after = idx + needle.len();
        let rest = &json[after..];
        let trimmed = rest.trim_start();
        if let Some(after_colon) = trimmed.strip_prefix(':') {
            let offset = json.len() - after_colon.len();
            let ws_skipped = after_colon.len() - after_colon.trim_start().len();
            return Some(offset + ws_skipped);
        }
        search = after;
    }
    None
}

fn parse_json_string_at(s: &str, pos: &mut usize) -> Option<String> {
    let bytes = s.as_bytes();
    if *pos >= bytes.len() || bytes[*pos] != b'"' {
        return None;
    }
    *pos += 1;
    let mut out = String::new();
    let mut chars = s[*pos..].char_indices().peekable();
    while let Some((rel, ch)) = chars.next() {
        match ch {
            '"' => {
                *pos = *pos + rel + 1;
                return Some(out);
            }
            '\\' => {
                let (_, esc) = chars.next()?;
                match esc {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    '/' => out.push('/'),
                    'b' => out.push('\x08'),
                    'f' => out.push('\x0C'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    'u' => {
                        let code = parse_hex4(&mut chars)?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            if matches!(chars.next(), Some((_, '\\')))
                                && matches!(chars.next(), Some((_, 'u')))
                            {
                                let low = parse_hex4(&mut chars)?;
                                let scalar = 0x10000
                                    + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                                if let Some(c) = char::from_u32(scalar) {
                                    out.push(c);
                                }
                            }
                        } else if let Some(c) = char::from_u32(code as u32) {
                            out.push(c);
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

fn parse_hex4(chars: &mut std::iter::Peekable<std::str::CharIndices<'_>>) -> Option<u16> {
    let mut v = 0u16;
    for _ in 0..4 {
        let (_, c) = chars.next()?;
        v = (v << 4) | (c.to_digit(16)? as u16);
    }
    Some(v)
}

fn extract_bool(json: &str, key: &str, fallback: bool) -> bool {
    let Some(pos) = find_key_value_pos(json, key) else {
        return fallback;
    };
    let rest = &json[pos..];
    if rest.starts_with("true") {
        true
    } else if rest.starts_with("false") {
        false
    } else {
        fallback
    }
}

fn extract_i64(json: &str, key: &str, fallback: i64) -> i64 {
    let Some(pos) = find_key_value_pos(json, key) else {
        return fallback;
    };
    let rest = &json[pos..];
    let num: String = rest
        .chars()
        .enumerate()
        .take_while(|&(i, c)| c.is_ascii_digit() || (i == 0 && c == '-'))
        .map(|(_, c)| c)
        .collect();
    num.parse::<i64>().unwrap_or(fallback)
}

pub fn parse_engine_response(json: &str) -> EngineResponse {
    let mut r = EngineResponse {
        ok: extract_bool(json, "ok", false),
        consumed: extract_bool(json, "consumed", false),
        direct: extract_bool(json, "direct", false),
        live: extract_bool(json, "live", true),
        cursor: extract_i64(json, "cursor", 0).max(0) as usize,
        focus_start: extract_i64(json, "focus_start", 0).max(0) as usize,
        focus_end: extract_i64(json, "focus_end", 0).max(0) as usize,
        delete_offset: extract_i64(json, "delete_offset", 0) as i32,
        delete_chars: extract_i64(json, "delete_chars", 0).max(0) as u32,
        selected: extract_i64(json, "selected", 0).max(0) as usize,
        ..Default::default()
    };

    if let Some(mut pos) = find_key_value_pos(json, "preedit") {
        if let Some(s) = parse_json_string_at(json, &mut pos) {
            r.preedit = s;
        }
    }
    if let Some(mut pos) = find_key_value_pos(json, "commit") {
        if json[pos..].starts_with('"') {
            r.commit = parse_json_string_at(json, &mut pos);
        }
    }
    if let Some(mut pos) = find_key_value_pos(json, "candidates") {
        if json[pos..].starts_with('[') {
            pos += 1;
            let bytes = json.as_bytes();
            while pos < bytes.len() {
                while pos < bytes.len()
                    && matches!(bytes[pos], b' ' | b'\t' | b'\r' | b'\n' | b',')
                {
                    pos += 1;
                }
                if pos >= bytes.len() || bytes[pos] == b']' {
                    break;
                }
                let Some(item) = parse_json_string_at(json, &mut pos) else {
                    break;
                };
                r.candidates.push(item);
            }
        }
    }
    r
}

pub fn parse_daemon_status(json: &str) -> DaemonStatus {
    let mut ui = UiAppearance::default();
    let has_ui_fields = find_key_value_pos(json, "ui_theme").is_some()
        || find_key_value_pos(json, "ui_font_size").is_some()
        || find_key_value_pos(json, "ui_page_size").is_some();

    if let Some(mut pos) = find_key_value_pos(json, "ui_theme") {
        if let Some(s) = parse_json_string_at(json, &mut pos) {
            ui.theme = ThemeMode::from_str_lossy(&s);
        }
    }
    if find_key_value_pos(json, "ui_font_size").is_some() {
        ui.font_size = (extract_i64(json, "ui_font_size", 15).clamp(11, 22)) as u32;
    }
    if find_key_value_pos(json, "ui_page_size").is_some() {
        ui.page_size = (extract_i64(json, "ui_page_size", 9).clamp(5, 9)) as usize;
    }
    if find_key_value_pos(json, "ui_footer").is_some() {
        ui.show_footer = extract_bool(json, "ui_footer", true);
    }
    if find_key_value_pos(json, "ui_mode_indicator").is_some() {
        ui.show_mode_indicator = extract_bool(json, "ui_mode_indicator", true);
    }

    DaemonStatus {
        ok: extract_bool(json, "ok", false),
        entries: extract_i64(json, "entries", 0).max(0) as usize,
        corrections: extract_i64(json, "corrections", 0).max(0) as usize,
        learned_readings: extract_i64(json, "learned_readings", 0).max(0) as usize,
        sessions: extract_i64(json, "sessions", 1).max(0) as usize,
        direct: extract_bool(json, "direct", false),
        live: extract_bool(json, "live", true),
        cascade: extract_bool(json, "cascade", false),
        pid: extract_i64(json, "pid", 0).max(0) as u32,
        config_rev: extract_i64(json, "config_rev", 0).max(0) as u64,
        ui,
        has_ui_fields,
    }
}

// Keep `c_void` imported if needed later; silence unused warning cleanly.
#[allow(dead_code)]
fn _unused_void_check(_: *const c_void) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_daemon_engine_response_with_emoji_and_candidates() {
        let json = r#"{"ok":true,"consumed":true,"direct":false,"live":true,"preedit":"橋を渡る","cursor":4,"focus_start":0,"focus_end":2,"delete_offset":-3,"delete_chars":3,"commit":"完了✅","candidates":["橋を渡る","箸を渡る","\"引用\""],"selected":1}"#;
        let r = parse_engine_response(json);
        assert!(r.ok);
        assert!(r.consumed);
        assert!(!r.direct);
        assert!(r.live);
        assert_eq!(r.preedit, "橋を渡る");
        assert_eq!(r.cursor, 4);
        assert_eq!(r.focus_start, 0);
        assert_eq!(r.focus_end, 2);
        assert_eq!(r.delete_offset, -3);
        assert_eq!(r.delete_chars, 3);
        assert_eq!(r.commit.as_deref(), Some("完了✅"));
        assert_eq!(r.candidates, vec!["橋を渡る", "箸を渡る", "\"引用\""]);
        assert_eq!(r.selected, 1);
    }

    #[test]
    fn parses_null_commit_and_surrogate_pairs() {
        let json = r#"{"ok":true,"consumed":true,"direct":false,"live":true,"preedit":"\uD83D\uDE80","cursor":1,"focus_start":0,"focus_end":0,"delete_offset":0,"delete_chars":0,"commit":null,"candidates":[],"selected":0}"#;
        let r = parse_engine_response(json);
        assert_eq!(r.preedit, "🚀");
        assert_eq!(r.commit, None);
        assert!(r.candidates.is_empty());
    }
}
