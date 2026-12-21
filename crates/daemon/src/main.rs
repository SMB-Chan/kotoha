//! `linuxime-daemon` — Multi-client concurrent IPC IME engine server.
//!
//! Architecture:
//! - Spawns one thread per IPC client (Unix domain socket on Linux; AppContainer-accessible
//!   Named Pipe `\\.\pipe\kotoha-ime` on Windows) sharing a single `Arc<Mutex<DaemonState>>`
//!   so persistent IME connections never block CLI utilities or concurrent app windows.
//! - Dual-model cascade (`zenz-v3.2-xsmall` for live drafts + `zenz-v3.2-small` for Space/commit).
//! - Fast binary cache (`LIMEDIC1` / `LIMECONN`, ~0.30s load for 1.26M entries + 7.13M costs).
//! - Per-window session isolation (`Direct`/`Hiragana` mode + `ContextBuffer`) with zero RAM copy.

use linuxime_core::state::InputSession;
use std::collections::VecDeque;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use linuxime_core::zenz::{extract_json_string_field, json_escape};
use linuxime_core::{
    Config, ConnectionMatrix, Converter, DictEntry, Dictionary, EngineOutput, ImeState,
    InputScriptMode, KeyEvent, LearningMemory, NeuralReranker, Pos, SpecialKey, ZenzServer,
};

mod gguf;
mod inference;
mod ipc;
use inference::BackendReranker;
use ipc::{IpcListener, IpcStream};

struct SessionManager {
    active_id: String,
    saved: VecDeque<(String, InputSession)>,
}

impl SessionManager {
    fn new() -> Self {
        Self {
            active_id: "default".into(),
            saved: VecDeque::new(),
        }
    }

    fn activate<R: NeuralReranker>(&mut self, session_id: &str, ime: &mut ImeState<R>) {
        if session_id.is_empty() || session_id == self.active_id {
            return;
        }
        let next = self
            .saved
            .iter()
            .position(|(id, _)| id == session_id)
            .and_then(|i| self.saved.remove(i))
            .map(|(_, session)| session)
            .unwrap_or_default();
        let previous = std::mem::replace(&mut self.active_id, session_id.to_owned());
        self.saved.push_back((previous, ime.exchange_session(next)));
        if self.saved.len() > 64 {
            self.saved.pop_front();
        }
    }
}

struct DaemonState {
    ime: ImeState<BackendReranker>,
    sessions: SessionManager,
    memory_path: PathBuf,
    user_dict_path: PathBuf,
    config_path: PathBuf,
    is_cascade: bool,
    config_rev: u64,
}

fn parse_u64_field(json: &str, key: &str) -> Option<u64> {
    let needle = format!("\"{key}\"");
    let start = json.find(&needle)?;
    let rest = json[start + needle.len()..].split_once(':')?.1.trim_start();
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<u64>().ok()
}

fn format_output_json(out: &EngineOutput) -> String {
    let commit = match &out.commit {
        Some(s) => format!("\"{}\"", json_escape(s)),
        None => "null".to_string(),
    };
    let (f_start, f_end) = out.focus_range.unwrap_or((0, 0));
    let (del_off, del_len) = out.delete_surrounding.unwrap_or((0, 0));
    let cands: Vec<String> = out
        .candidates
        .iter()
        .map(|c| format!("\"{}\"", json_escape(c)))
        .collect();
    format!(
        "{{\"ok\":true,\"consumed\":{},\"direct\":{},\"live\":{},\"preedit\":\"{}\",\"cursor\":{},\"focus_start\":{f_start},\"focus_end\":{f_end},\"delete_offset\":{del_off},\"delete_chars\":{del_len},\"commit\":{commit},\"candidates\":[{}],\"selected\":{}}}\n",
        out.consumed,
        out.direct,
        out.live,
        json_escape(&out.preedit),
        out.preedit_cursor,
        cands.join(","),
        out.selected_candidate
    )
}

fn process_request_line(
    trimmed: &str,
    shared: &Mutex<DaemonState>,
    shutdown_flag: &AtomicBool,
) -> (String, bool) {
    let op = extract_json_string_field(trimmed, "op").unwrap_or_default();
    let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
    let state = &mut *guard;
    if let Some(sid) = extract_json_string_field(trimmed, "session") {
        state.sessions.activate(&sid, &mut state.ime);
    }
    let draft_key = (op == "key")
        .then(|| extract_json_string_field(trimmed, "char"))
        .flatten()
        .and_then(|s| s.chars().next());
    let conversion = match op.as_str() {
        "key" => draft_key
            .and_then(|ch| state.ime.next_draft_reading(ch))
            .map(|r| (r, state.ime.context.left_context().to_owned())),
        "special"
            if matches!(
                extract_json_string_field(trimmed, "key").as_deref(),
                Some("Space" | "Tab")
            ) =>
        {
            state
                .ime
                .conversion_reading()
                .map(|r| (r, state.ime.context.left_context().to_owned()))
        }
        "convert_preview" => Some((
            extract_json_string_field(trimmed, "reading").unwrap_or_default(),
            extract_json_string_field(trimmed, "context").unwrap_or_default(),
        )),
        _ => None,
    };
    let started = Instant::now();
    let full_conversion = op != "key" && conversion.is_some();
    if let Some((reading, left)) = conversion.filter(|(r, _)| {
        !r.is_empty()
            && !state
                .ime
                .memory
                .recent_corrections(16)
                .iter()
                .any(|ev| ev.reading == *r)
    }) {
        let sid = state.sessions.active_id.clone();
        let backend = &state.ime.converter.reranker;
        let worker = if op == "key" {
            &backend.fast
        } else {
            &backend.accurate
        }
        .clone();
        drop(guard);
        let prepared = worker.prepare(reading, left, op == "key");
        guard = shared.lock().unwrap_or_else(|e| e.into_inner());
        let state = &mut *guard;
        if op != "convert_preview" {
            state.sessions.activate(&sid, &mut state.ime);
            let current = match draft_key {
                Some(ch) => state.ime.next_draft_reading(ch),
                None => state.ime.conversion_reading(),
            };
            if current.as_ref() != Some(&prepared.reading)
                || state.ime.context.left_context() != prepared.left
            {
                return (
                    "{\"ok\":false,\"error\":\"stale conversion\"}\n".into(),
                    false,
                );
            }
        }
        state.ime.converter.reranker.prepared = Some(prepared);
    }
    // Share one budget across all supplementary lookups (including split user words). A full
    // conversion also re-scores its closest candidates exactly (~150-250 ms on CPU); past the
    // deadline the converter keeps its fused ranking.
    let supplementary_ms = if op == "key" {
        45
    } else if full_conversion {
        450
    } else {
        150
    };
    guard.ime.converter.reranker.deadline =
        Instant::now() + Duration::from_millis(supplementary_ms);
    let output = dispatch(trimmed, &op, &mut guard, shutdown_flag, started);
    guard.ime.converter.reranker.prepared = None;
    output
}

fn dispatch(
    trimmed: &str,
    op: &str,
    state: &mut DaemonState,
    shutdown_flag: &AtomicBool,
    started: Instant,
) -> (String, bool) {
    match op {
        "ping" => ("{\"ok\":true,\"pong\":true}\n".to_string(), false),
        "status" => (
            format!(
                "{{\"ok\":true,\"entries\":{},\"corrections\":{},\"learned_readings\":{},\"sessions\":{},\"active_session\":\"{}\",\"direct\":{},\"live\":{},\"cascade\":{},\"pid\":{},\"config_rev\":{},\"ui_theme\":\"{}\",\"ui_font_size\":{},\"ui_page_size\":{},\"ui_footer\":{},\"ui_mode_indicator\":{}}}\n",
                state.ime.converter.dict.entry_count(),
                state.ime.memory.correction_count(),
                state.ime.memory.stat_reading_count(),
                state.sessions.saved.len() + 1,
                json_escape(&state.sessions.active_id),
                state.ime.script_mode() == InputScriptMode::Direct,
                state.ime.live_conversion(),
                state.is_cascade,
                std::process::id(),
                state.config_rev,
                state.ime.config.candidate_theme.as_str(),
                state.ime.config.candidate_font_size,
                state.ime.config.candidate_page_size,
                state.ime.config.show_candidate_footer,
                state.ime.config.show_mode_indicator
            ),
            false,
        ),
        "reload" => {
            let mut reloaded_cfg = false;
            if state.config_path.exists() {
                if let Ok(cfg) = Config::load(&state.config_path) {
                    state.ime.apply_config(cfg);
                    reloaded_cfg = true;
                }
            }
            state.config_rev = state.config_rev.saturating_add(1);
            let added_words = if state.user_dict_path.exists() {
                state
                    .ime
                    .converter
                    .dict
                    .merge_user_tsv(&state.user_dict_path)
                    .unwrap_or(0)
            } else {
                0
            };
            (
                format!(
                    "{{\"ok\":true,\"reloaded_config\":{reloaded_cfg},\"merged_user_words\":{added_words},\"live\":{},\"config_rev\":{},\"ui_theme\":\"{}\",\"ui_font_size\":{},\"ui_page_size\":{},\"ui_footer\":{},\"ui_mode_indicator\":{}}}\n",
                    state.ime.live_conversion(),
                    state.config_rev,
                    state.ime.config.candidate_theme.as_str(),
                    state.ime.config.candidate_font_size,
                    state.ime.config.candidate_page_size,
                    state.ime.config.show_candidate_footer,
                    state.ime.config.show_mode_indicator
                ),
                false,
            )
        }
        "list_memory" => {
            let items: Vec<String> = state
                .ime
                .memory
                .recent_corrections(200)
                .into_iter()
                .map(|ev| {
                    format!(
                        "{{\"reading\":\"{}\",\"rejected\":\"{}\",\"accepted\":\"{}\",\"tick\":{}}}",
                        json_escape(&ev.reading),
                        json_escape(&ev.rejected),
                        json_escape(&ev.accepted),
                        ev.tick
                    )
                })
                .collect();
            (
                format!(
                    "{{\"ok\":true,\"learned_readings\":{},\"corrections\":[{}]}}\n",
                    state.ime.memory.stat_reading_count(),
                    items.join(",")
                ),
                false,
            )
        }
        "delete_correction" => {
            let reading = extract_json_string_field(trimmed, "reading").unwrap_or_default();
            let accepted = extract_json_string_field(trimmed, "accepted").unwrap_or_default();
            let removed = state.ime.memory.remove_correction(&reading, &accepted);
            let _ = state.ime.memory.save_tsv(&state.memory_path);
            (format!("{{\"ok\":true,\"removed\":{removed}}}\n"), false)
        }
        "clear_memory" => {
            state.ime.memory.clear();
            let _ = state.ime.memory.save_tsv(&state.memory_path);
            ("{\"ok\":true,\"cleared\":true}\n".to_string(), false)
        }
        "convert_preview" => {
            let ctx = extract_json_string_field(trimmed, "context").unwrap_or_default();
            let reading = extract_json_string_field(trimmed, "reading").unwrap_or_default();
            let t0 = started;
            let cands = state
                .ime
                .converter
                .convert(&reading, &ctx, "", &state.ime.memory, 8);
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            let list: Vec<String> = cands
                .into_iter()
                .map(|c| format!("\"{}\"", json_escape(&c.surface)))
                .collect();
            (
                format!(
                    "{{\"ok\":true,\"ms\":{ms:.2},\"candidates\":[{}]}}\n",
                    list.join(",")
                ),
                false,
            )
        }
        "add_word" => {
            let reading = extract_json_string_field(trimmed, "reading").unwrap_or_default();
            let surface = extract_json_string_field(trimmed, "surface").unwrap_or_default();
            let pos_raw = extract_json_string_field(trimmed, "pos").unwrap_or_default();
            let pos_label = if pos_raw.trim().is_empty() {
                "noun".to_string()
            } else {
                pos_raw.trim().to_string()
            };
            let pos = if pos_label.eq_ignore_ascii_case("noun") {
                Pos::Noun
            } else {
                Pos::from_label(&pos_label)
            };
            if reading.is_empty() || surface.is_empty() {
                (
                    "{\"ok\":false,\"error\":\"reading and surface required\"}\n".to_string(),
                    false,
                )
            } else {
                state.ime.converter.dict.insert_user_entry(DictEntry {
                    reading: reading.clone(),
                    surface: surface.clone(),
                    pos,
                    left_id: 1851,
                    right_id: 1851,
                    cost: 1500,
                });
                if let Some(parent) = state.user_dict_path.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                if let Ok(mut f) = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&state.user_dict_path)
                {
                    let _ = writeln!(f, "{reading}\t{surface}\t{pos_label}\t1500");
                }
                (
                    format!(
                        "{{\"ok\":true,\"added\":{{\"reading\":\"{}\",\"surface\":\"{}\",\"pos\":\"{}\"}}}}\n",
                        json_escape(&reading),
                        json_escape(&surface),
                        json_escape(&pos_label)
                    ),
                    false,
                )
            }
        }
        "shutdown" => {
            let _ = state.ime.memory.save_tsv(&state.memory_path);
            shutdown_flag.store(true, Ordering::SeqCst);
            ("{\"ok\":true,\"bye\":true}\n".to_string(), true)
        }
        "reset" => {
            state.ime.reset();
            (
                format!(
                    "{{\"ok\":true,\"consumed\":false,\"direct\":{},\"live\":{},\"preedit\":\"\",\"cursor\":0,\"focus_start\":0,\"focus_end\":0,\"delete_offset\":0,\"delete_chars\":0,\"commit\":null,\"candidates\":[],\"selected\":0}}\n",
                    state.ime.script_mode() == InputScriptMode::Direct,
                    state.ime.live_conversion()
                ),
                false,
            )
        }
        "surrounding" => {
            let text = extract_json_string_field(trimmed, "text").unwrap_or_default();
            let cursor_byte = parse_u64_field(trimmed, "cursor_byte").unwrap_or(0) as usize;
            let anchor_byte = parse_u64_field(trimmed, "anchor_byte")
                .map(|v| v as usize)
                .unwrap_or(cursor_byte);
            state
                .ime
                .set_surrounding_text_with_anchor(&text, cursor_byte, anchor_byte);
            ("{\"ok\":true}\n".to_string(), false)
        }
        "key" => {
            let ch_str = extract_json_string_field(trimmed, "char").unwrap_or_default();
            if let Some(ch) = ch_str.chars().next() {
                let out = state.ime.handle_key(KeyEvent::Char(ch));
                if out.commit.is_some() {
                    let _ = state.ime.memory.save_tsv(&state.memory_path);
                }
                (format_output_json(&out), false)
            } else {
                (
                    "{\"ok\":false,\"error\":\"missing char\"}\n".to_string(),
                    false,
                )
            }
        }
        "special" => {
            let key_name = extract_json_string_field(trimmed, "key").unwrap_or_default();
            let sk = match key_name.as_str() {
                "Space" => Some(SpecialKey::Space),
                "Enter" => Some(SpecialKey::Enter),
                "Backspace" => Some(SpecialKey::Backspace),
                "Delete" => Some(SpecialKey::Delete),
                "Home" => Some(SpecialKey::Home),
                "End" => Some(SpecialKey::End),
                "Escape" => Some(SpecialKey::Escape),
                "Tab" => Some(SpecialKey::Tab),
                "Up" => Some(SpecialKey::Up),
                "Down" => Some(SpecialKey::Down),
                "PageUp" => Some(SpecialKey::PageUp),
                "PageDown" => Some(SpecialKey::PageDown),
                "Left" => Some(SpecialKey::Left),
                "Right" => Some(SpecialKey::Right),
                "ShiftLeft" => Some(SpecialKey::ShiftLeft),
                "ShiftRight" => Some(SpecialKey::ShiftRight),
                "F6" => Some(SpecialKey::F6),
                "F7" => Some(SpecialKey::F7),
                "F8" => Some(SpecialKey::F8),
                "F9" => Some(SpecialKey::F9),
                "F10" => Some(SpecialKey::F10),
                "ToggleMode" => Some(SpecialKey::ToggleMode),
                "SetHiragana" => Some(SpecialKey::SetHiragana),
                "SetDirect" => Some(SpecialKey::SetDirect),
                "ToggleLive" => Some(SpecialKey::ToggleLive),
                "Reconvert" => Some(SpecialKey::Reconvert),
                _ => None,
            };
            if let Some(key) = sk {
                let out = state.ime.handle_key(KeyEvent::Special(key));
                if out.commit.is_some() {
                    let _ = state.ime.memory.save_tsv(&state.memory_path);
                }
                (format_output_json(&out), false)
            } else {
                (
                    "{\"ok\":false,\"error\":\"unknown special key\"}\n".to_string(),
                    false,
                )
            }
        }
        "select" => {
            let idx = parse_u64_field(trimmed, "index").unwrap_or(0) as usize;
            let out = state.ime.select_candidate(idx);
            if out.commit.is_some() {
                let _ = state.ime.memory.save_tsv(&state.memory_path);
            }
            (format_output_json(&out), false)
        }
        _ => (
            "{\"ok\":false,\"error\":\"unknown op\"}\n".to_string(),
            false,
        ),
    }
}

fn handle_client_thread(
    stream: IpcStream,
    shared: Arc<Mutex<DaemonState>>,
    shutdown_flag: Arc<AtomicBool>,
    endpoint: String,
) {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();

    loop {
        line.clear();
        let Ok(n) = reader.read_line(&mut line) else {
            break;
        };
        if n == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let (resp, should_shutdown) = process_request_line(trimmed, &shared, &shutdown_flag);
        let writer = reader.get_mut();
        if writer.write_all(resp.as_bytes()).is_err() || writer.flush().is_err() {
            break;
        }
        if should_shutdown {
            // Wake main accept() loop immediately.
            ipc::wake_listener(&endpoint);
            break;
        }
    }
}

fn fallback_cache_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Ok(local) = env::var("LOCALAPPDATA") {
            return PathBuf::from(local).join("kotoha").join("cache");
        }
    }
    #[cfg(not(windows))]
    {
        if let Ok(home) = env::var("HOME") {
            return PathBuf::from(home).join(".cache/linuxime");
        }
    }
    env::temp_dir().join("kotoha-cache")
}

fn load_dict_and_conn(
    mozc_dir: &Path,
    user_dict_path: &Path,
) -> (Dictionary, Option<Arc<ConnectionMatrix>>) {
    let dict_bin = mozc_dir.join(".linuxime_dict.bin");
    let local_cache = fallback_cache_dir();
    let local_dict_bin = local_cache.join(".linuxime_dict.bin");
    let mut dict = if dict_bin.exists() {
        Dictionary::load_bin(&dict_bin).unwrap_or_else(|_| {
            let d = Dictionary::load_mozc_dir(mozc_dir, Some(80))
                .expect("failed to load Mozc OSS dictionary");
            if d.save_bin(&dict_bin).is_err() {
                let _ = fs::create_dir_all(&local_cache);
                let _ = d.save_bin(&local_dict_bin);
            }
            d
        })
    } else if local_dict_bin.exists() {
        Dictionary::load_bin(&local_dict_bin).unwrap_or_else(|_| {
            let d = Dictionary::load_mozc_dir(mozc_dir, Some(80))
                .expect("failed to load Mozc OSS dictionary");
            let _ = d.save_bin(&local_dict_bin);
            d
        })
    } else {
        let d = Dictionary::load_mozc_dir(mozc_dir, Some(80))
            .expect("failed to load Mozc OSS dictionary");
        if d.save_bin(&dict_bin).is_err() {
            let _ = fs::create_dir_all(&local_cache);
            let _ = d.save_bin(&local_dict_bin);
        }
        d
    };
    if user_dict_path.exists() {
        match dict.merge_user_tsv(user_dict_path) {
            Ok(n) => eprintln!(
                "[linuxime-daemon] Merged {n} user dictionary entries from {}",
                user_dict_path.display()
            ),
            Err(e) => eprintln!("[linuxime-daemon] Warning: failed to load user dict: {e}"),
        }
    }
    let conn_path = mozc_dir.join("connection_single_column.txt");
    let conn_bin = mozc_dir.join(".linuxime_conn.bin");
    let local_conn_bin = local_cache.join(".linuxime_conn.bin");
    let conn = if conn_bin.exists() {
        ConnectionMatrix::load_bin(&conn_bin)
            .ok()
            .or_else(|| ConnectionMatrix::load_mozc(&conn_path).ok())
            .map(Arc::new)
    } else if local_conn_bin.exists() {
        ConnectionMatrix::load_bin(&local_conn_bin)
            .ok()
            .or_else(|| ConnectionMatrix::load_mozc(&conn_path).ok())
            .map(Arc::new)
    } else if conn_path.exists() {
        let m = ConnectionMatrix::load_mozc(&conn_path).expect("failed to load connection matrix");
        if m.save_bin(&conn_bin).is_err() {
            let _ = fs::create_dir_all(&local_cache);
            let _ = m.save_bin(&local_conn_bin);
        }
        Some(Arc::new(m))
    } else {
        None
    };
    (dict, conn)
}

fn main() {
    ipc::setup_process_job();

    let mut endpoint = ipc::default_endpoint();
    let mut memory_path = ipc::default_memory_path();
    let mut user_dict_path = ipc::default_user_dict_path();
    let mut config_path = ipc::default_config_path();
    let mut mozc_dir = PathBuf::from("data/external/mozc");
    let mut model_path = PathBuf::from("models/zenz-v3.2-small-patched.gguf");
    let mut fast_model_path = PathBuf::from("models/zenz-v3.2-xsmall-patched.gguf");
    let mut llama_bin = PathBuf::from(ZenzServer::default_llama_bin());
    let mut llama_lib = PathBuf::from("bin/llama");
    let mut port: u16 = 18089;
    let mut fast_port: u16 = 18090;
    let mut threads_override: Option<usize> = None;
    let mut gpu_layers_override: Option<i32> = None;
    let mut live_override: Option<bool> = None;
    let mut disable_fast = false;
    let mut build_cache_only = false;

    let args: Vec<String> = env::args().collect();
    if args.get(1).map(String::as_str) == Some("--patch-gguf") {
        if args.len() < 4 {
            eprintln!("Usage: linuxime-daemon --patch-gguf <src.gguf> <dst.gguf> [new_pre]");
            std::process::exit(2);
        }
        let pre = args.get(4).map(String::as_str).unwrap_or("default");
        if let Err(e) = gguf::patch_gguf_file(Path::new(&args[2]), Path::new(&args[3]), pre) {
            eprintln!("[linuxime-daemon] Failed to patch GGUF: {e}");
            std::process::exit(1);
        }
        return;
    }

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--build-cache" => {
                build_cache_only = true;
                i += 1;
            }
            "--socket" | "--pipe" if i + 1 < args.len() => {
                endpoint = args[i + 1].clone();
                i += 2;
            }
            "--memory" if i + 1 < args.len() => {
                memory_path = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--user-dict" if i + 1 < args.len() => {
                user_dict_path = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--config" if i + 1 < args.len() => {
                config_path = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--mozc" if i + 1 < args.len() => {
                mozc_dir = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--model" if i + 1 < args.len() => {
                model_path = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--fast-model" if i + 1 < args.len() => {
                fast_model_path = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--llama-bin" if i + 1 < args.len() => {
                llama_bin = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--llama-lib" if i + 1 < args.len() => {
                llama_lib = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--port" if i + 1 < args.len() => {
                port = args[i + 1].parse().unwrap_or(18089);
                i += 2;
            }
            "--fast-port" if i + 1 < args.len() => {
                fast_port = args[i + 1].parse().unwrap_or(18090);
                i += 2;
            }
            "--threads" if i + 1 < args.len() => {
                threads_override = args[i + 1].parse().ok();
                i += 2;
            }
            "--gpu-layers" | "-ngl" if i + 1 < args.len() => {
                gpu_layers_override = args[i + 1].parse().ok();
                i += 2;
            }
            "--no-live" => {
                live_override = Some(false);
                i += 1;
            }
            "--single-model" => {
                disable_fast = true;
                i += 1;
            }
            _ => {
                i += 1;
            }
        }
    }

    mozc_dir = ipc::resolve_asset_path(mozc_dir);
    model_path = ipc::resolve_asset_path(model_path);
    fast_model_path = ipc::resolve_asset_path(fast_model_path);
    llama_bin = ipc::resolve_asset_path(llama_bin);
    llama_lib = ipc::resolve_asset_path(llama_lib);

    if build_cache_only {
        let t0 = Instant::now();
        let (dict, conn) = load_dict_and_conn(&mozc_dir, Path::new(""));
        eprintln!(
            "[linuxime-daemon] Built Mozc binary cache ({} entries, conn={}) in {:.2}s",
            dict.entry_count(),
            conn.is_some(),
            t0.elapsed().as_secs_f64()
        );
        return;
    }

    let mut config = if config_path.exists() {
        match Config::load(&config_path) {
            Ok(c) => {
                eprintln!(
                    "[linuxime-daemon] Loaded config from {}",
                    config_path.display()
                );
                c
            }
            Err(e) => {
                eprintln!("[linuxime-daemon] Warning: failed to read config: {e}");
                Config::default()
            }
        }
    } else {
        Config::default()
    };
    if let Some(t) = threads_override {
        config.threads = t;
    }
    if let Some(l) = live_override {
        config.live_conversion = l;
    }
    let threads = config.threads;
    let live_default = config.live_conversion;
    let gpu_layers = gpu_layers_override.or_else(|| {
        env::var("KOTOHA_GPU_LAYERS")
            .ok()
            .and_then(|v| v.parse::<i32>().ok())
    });

    let t0 = Instant::now();
    let (dict, conn) = load_dict_and_conn(&mozc_dir, &user_dict_path);
    eprintln!(
        "[linuxime-daemon] Loaded Mozc dict ({} entries) + matrix in {:.2}s",
        dict.entry_count(),
        t0.elapsed().as_secs_f64()
    );

    let mut main_server = ZenzServer::spawn_with_gpu(
        &llama_bin,
        &llama_lib,
        &model_path,
        port,
        threads,
        gpu_layers,
    )
    .expect("failed to start main llama-server");
    eprintln!(
        "[linuxime-daemon] Main model ({}) ready on port {port} (threads={threads})",
        model_path.display()
    );

    main_server.config.timeout = Duration::from_millis(1500);
    let main_client = main_server
        .client()
        .with_branching(config.max_branches, config.branch_margin);

    let (_fast_guard, backend, is_cascade) = if !disable_fast && fast_model_path.exists() {
        let mut fast_server = ZenzServer::spawn_with_gpu(
            &llama_bin,
            &llama_lib,
            &fast_model_path,
            fast_port,
            threads,
            gpu_layers,
        )
        .expect("failed to start fast llama-server");
        eprintln!(
            "[linuxime-daemon] Fast live-draft model ({}) ready on port {fast_port} (CascadeZenz enabled)",
            fast_model_path.display()
        );
        fast_server.config.timeout = Duration::from_millis(300);
        let backend = BackendReranker::new(main_client, Some(fast_server.client()));
        (Some(fast_server), backend, true)
    } else {
        (None, BackendReranker::new(main_client, None), false)
    };

    let mut conv = Converter::new(dict, backend);
    if let Some(m) = conn {
        conv = conv.with_connection_matrix(m);
    }
    let mut ime = ImeState::new(conv);
    ime.apply_config(config);
    if memory_path.exists() {
        match LearningMemory::load_tsv(&memory_path) {
            Ok(mem) => {
                eprintln!(
                    "[linuxime-daemon] Restored learning memory from {}",
                    memory_path.display()
                );
                ime.memory = mem;
            }
            Err(e) => eprintln!("[linuxime-daemon] Warning: failed to load memory: {e}"),
        }
    }

    let listener = IpcListener::bind(&endpoint).expect("failed to bind IPC listener");
    eprintln!(
        "[linuxime-daemon] Listening on {endpoint} (multi-client, live_conversion={live_default})"
    );

    let shared = Arc::new(Mutex::new(DaemonState {
        ime,
        sessions: SessionManager::new(),
        memory_path,
        user_dict_path,
        config_path,
        is_cascade,
        config_rev: 1,
    }));
    let shutdown_flag = Arc::new(AtomicBool::new(false));

    loop {
        if shutdown_flag.load(Ordering::SeqCst) {
            break;
        }
        match listener.accept() {
            Ok(s) => {
                if shutdown_flag.load(Ordering::SeqCst) {
                    break;
                }
                let shared_c = Arc::clone(&shared);
                let flag_c = Arc::clone(&shutdown_flag);
                let ep_c = endpoint.clone();
                thread::spawn(move || handle_client_thread(s, shared_c, flag_c, ep_c));
            }
            Err(e) => {
                eprintln!("[linuxime-daemon] Accept error: {e}");
                thread::sleep(Duration::from_millis(20));
            }
        }
    }

    listener.cleanup();
    eprintln!("[linuxime-daemon] Shutdown complete.");
}

#[cfg(test)]
mod tests {
    use super::*;
    use linuxime_core::NoopReranker;

    #[test]
    fn sessions_isolate_deletion_correction_and_composition() {
        let mut ime = ImeState::new(Converter::new(Dictionary::new(), NoopReranker));
        let mut sessions = SessionManager::new();
        let special = KeyEvent::Special;
        sessions.activate("one", &mut ime);
        ime.handle_key(KeyEvent::Char('a'));
        ime.handle_key(special(SpecialKey::Enter));
        sessions.activate("two", &mut ime);
        assert_eq!(
            ime.handle_key(special(SpecialKey::Reconvert))
                .delete_surrounding,
            None
        );
        assert_eq!(ime.context.left_context(), "");
        ime.handle_key(KeyEvent::Char('k'));
        sessions.activate("one", &mut ime);
        assert_eq!(
            ime.handle_key(special(SpecialKey::Reconvert))
                .delete_surrounding,
            Some((-1, 1))
        );
        sessions.activate("two", &mut ime);
        assert_eq!(ime.handle_key(KeyEvent::Char('a')).preedit, "か");
        ime.handle_key(special(SpecialKey::Enter));
        ime.reset();
        assert_eq!(
            ime.handle_key(special(SpecialKey::Reconvert))
                .delete_surrounding,
            None
        );
        assert_eq!(ime.context.left_context(), "");
        sessions.activate("one", &mut ime);
        assert!(ime.handle_key(special(SpecialKey::Enter)).commit.is_some());
    }

    #[test]
    fn recently_restored_sessions_survive_eviction() {
        let mut ime = ImeState::new(Converter::new(Dictionary::new(), NoopReranker));
        let mut sessions = SessionManager::new();
        for i in 0..65 {
            sessions.activate(&i.to_string(), &mut ime);
        }
        sessions.activate("0", &mut ime);
        sessions.activate("65", &mut ime);
        assert_eq!(sessions.saved.len(), 64);
        assert!(sessions.saved.iter().any(|(id, _)| id == "0"));
        assert!(!sessions.saved.iter().any(|(id, _)| id == "1"));
    }
}
