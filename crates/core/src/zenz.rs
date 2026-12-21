//! Local neural kana-kanji conversion backend speaking to `llama-server`
//! over loopback HTTP/1.1 with **zero external crate dependencies**.
//!
//! Targets `zenz-v3` GGUF models (e.g., `Miwa-Keita/zenz-v3.2-xsmall-gguf`),
//! using the exact PUA delimiter protocol:
//! - `\u{EE02}{left_context}\u{EE00}{katakana_reading}\u{EE01}`
//! - `\u{EE00}{katakana_reading}\u{EE01}` (when no left context is available)

use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::context::next_char_boundary;
use crate::converter::{Candidate, NeuralReranker, ScoreQuery};
use crate::kana::normalize_for_zenz;
use crate::learning::LearningMemory;

pub const TOKEN_INPUT_START: char = '\u{EE00}';
pub const TOKEN_OUTPUT_START: char = '\u{EE01}';
pub const TOKEN_CONTEXT: char = '\u{EE02}';

/// Maximum UTF-8 bytes of left context passed to `zenz-v3` (`n_ctx = 256`) so long
/// Wayland `surrounding_text` buffers (up to 4,000 bytes) never overflow the model.
pub const ZENZ_MAX_CONTEXT_BYTES: usize = 180;

/// Build a `zenz-v3` completion prompt from reading and optional left context.
/// Safely tail-truncates `left_context` on a valid UTF-8 boundary so `llama-server`
/// never rejects long documents with a context-length overflow error.
pub fn build_zenz_prompt(reading: &str, left_context: &str) -> String {
    let katakana = normalize_for_zenz(reading);
    if left_context.is_empty() {
        return format!("{TOKEN_INPUT_START}{katakana}{TOKEN_OUTPUT_START}");
    }
    let ctx = if left_context.len() > ZENZ_MAX_CONTEXT_BYTES {
        let start = left_context.len() - ZENZ_MAX_CONTEXT_BYTES;
        &left_context[next_char_boundary(left_context, start)..]
    } else {
        left_context
    };
    format!("{TOKEN_CONTEXT}{ctx}{TOKEN_INPUT_START}{katakana}{TOKEN_OUTPUT_START}")
}

/// Context tokens per server slot (`zenz-v3` is trained with `n_ctx = 256`).
pub const SLOT_CONTEXT: usize = 256;

/// Server slots. Generation uses one at a time; forced scoring of several candidates runs
/// in parallel and is batched by the server.
pub const SERVER_SLOTS: usize = 4;

/// Configuration for a local `llama-server` instance serving a `zenz` GGUF model.
#[derive(Debug, Clone)]
pub struct ZenzConfig {
    pub host: String,
    pub port: u16,
    pub n_predict: usize,
    pub timeout: Duration,
    /// Number of KV-cached uncertainty branches to explore when the model hesitates
    /// between homophones (0 = greedy only, 2 = explore top-2 uncertain token splits).
    pub max_branches: usize,
    /// Log-probability margin (`lp0 - lp1`) below which a token step triggers a branch.
    pub branch_margin: f64,
}

impl Default for ZenzConfig {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".to_string(),
            port: 18089,
            n_predict: 128,
            timeout: Duration::from_secs(10),
            max_branches: 3,
            branch_margin: 2.5,
        }
    }
}

/// Managed `llama-server` child process that shuts down cleanly on `Drop`.
pub struct ZenzServer {
    child: Child,
    pub config: ZenzConfig,
}

impl ZenzServer {
    /// Platform-appropriate relative path to the bundled `llama-server` executable.
    pub fn default_llama_bin() -> &'static str {
        #[cfg(windows)]
        {
            "bin/llama/llama-server.exe"
        }
        #[cfg(not(windows))]
        {
            "bin/llama/llama-server"
        }
    }

    pub fn spawn(
        server_bin: impl AsRef<Path>,
        lib_dir: impl AsRef<Path>,
        model_path: impl AsRef<Path>,
        port: u16,
        threads: usize,
    ) -> io::Result<Self> {
        let gpu_layers = std::env::var("KOTOHA_GPU_LAYERS")
            .ok()
            .and_then(|v| v.parse::<i32>().ok())
            .or({
                #[cfg(windows)]
                {
                    // On Windows, CPU AVX2 gives much lower p95 tail latency than Vulkan for
                    // tiny 21MB/74MB Zenz models; override via KOTOHA_GPU_LAYERS or --gpu-layers.
                    Some(0)
                }
                #[cfg(not(windows))]
                {
                    None
                }
            });
        Self::spawn_with_gpu(server_bin, lib_dir, model_path, port, threads, gpu_layers)
    }

    pub fn spawn_with_gpu(
        server_bin: impl AsRef<Path>,
        lib_dir: impl AsRef<Path>,
        model_path: impl AsRef<Path>,
        port: u16,
        threads: usize,
        gpu_layers: Option<i32>,
    ) -> io::Result<Self> {
        let mut cmd = Command::new(server_bin.as_ref());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
            let existing = std::env::var_os("PATH").unwrap_or_default();
            let mut new_path = lib_dir.as_ref().as_os_str().to_os_string();
            if !existing.is_empty() {
                new_path.push(";");
                new_path.push(existing);
            }
            cmd.env("PATH", new_path);
        }
        #[cfg(not(windows))]
        {
            cmd.env("LD_LIBRARY_PATH", lib_dir.as_ref());
        }

        cmd.arg("-m")
            .arg(model_path.as_ref())
            .arg("--host")
            .arg("127.0.0.1")
            .arg("--port")
            .arg(port.to_string())
            .arg("-c")
            .arg((SLOT_CONTEXT * SERVER_SLOTS).to_string())
            .arg("-np")
            .arg(SERVER_SLOTS.to_string())
            .arg("-t")
            .arg(threads.to_string());
        let effective_ngl = gpu_layers.or_else(|| {
            #[cfg(windows)]
            {
                Some(0)
            }
            #[cfg(not(windows))]
            {
                None
            }
        });
        if let Some(ngl) = effective_ngl {
            cmd.arg("-ngl").arg(ngl.to_string());
        }
        let mut child = cmd
            .arg("--log-disable")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;

        let config = ZenzConfig {
            host: "127.0.0.1".to_string(),
            port,
            ..Default::default()
        };

        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            if let Some(status) = child.try_wait()? {
                return Err(io::Error::other(format!(
                    "llama-server exited early with status {status}"
                )));
            }
            if http_get_health(&config.host, config.port).unwrap_or(false) {
                return Ok(Self { child, config });
            }
            thread::sleep(Duration::from_millis(50));
        }

        let _ = child.kill();
        let _ = child.wait();
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "timed out waiting for llama-server /health",
        ))
    }

    pub fn client(&self) -> ZenzClient {
        ZenzClient::new(self.config.clone())
    }
}

impl Drop for ZenzServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Clean or reject obvious neural generation hallucinations without altering valid kanji choices:
/// 1. Rejects multi-character repetition loops (e.g. `今日今日今日...`, `今まで今まで今まで...`).
/// 2. Rejects runaway length explosions far exceeding the input reading length.
/// 3. Truncates runaway identical-symbol runs (e.g. `////////////////`) not present in `reading`.
/// 4. Collapses accidental duplicate closing brackets and preserves explicit trailing delimiters.
pub fn sanitize_neural_output(reading: &str, raw: &str) -> String {
    let trimmed = raw.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.is_empty() {
        return String::new();
    }

    // 0. Reject PUA control tokens (e.g. U+EE00..U+EEFF) or runaway repetition loops.
    if trimmed
        .chars()
        .any(|c| ('\u{E000}'..='\u{F8FF}').contains(&c))
    {
        return String::new();
    }
    if has_phrase_repetition_loop(trimmed, reading) {
        return String::new();
    }
    // Reject hallucinated ASCII-only words when the input reading had no ASCII letters
    // (unless short known acronym <= 4 chars like `API` / `URL` / `OS`).
    let reading_has_ascii = reading.chars().any(|c| c.is_ascii_alphabetic());
    if !reading_has_ascii
        && trimmed.chars().all(|c| c.is_ascii_alphabetic())
        && trimmed.chars().count() > 4
        && trimmed.chars().any(|c| c.is_ascii_lowercase())
    {
        return String::new();
    }

    // 1. Cut off runaway identical symbol runs (>= 3 consecutive) unless also in input.
    let mut out = String::with_capacity(raw.len());
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        let mut j = i + 1;
        while j < chars.len() && chars[j] == ch {
            j += 1;
        }
        let run_len = j - i;
        let is_symbol = !ch.is_alphanumeric() && !is_japanese_letter(ch);
        if is_symbol && run_len >= 3 {
            let input_max = max_consecutive_char(reading, ch);
            if run_len > input_max {
                break;
            }
        }
        if matches!(
            ch,
            '（' | '(' | '「' | '『' | '【' | '）' | ')' | '」' | '』' | '】'
        ) && run_len > max_consecutive_char(reading, ch)
        {
            let keep = max_consecutive_char(reading, ch).max(1);
            for _ in 0..keep {
                out.push(ch);
            }
        } else {
            for _ in 0..run_len {
                out.push(ch);
            }
        }
        i = j;
    }

    // 2. Reject runaway length explosion or severe truncation relative to reading length.
    let r_chars = reading.chars().count();
    let o_chars = out.chars().count();
    if r_chars > 0 && o_chars > 8 && o_chars > r_chars * 2 + 4 {
        return String::new();
    }
    if r_chars >= 5 && o_chars * 4 < r_chars {
        return String::new();
    }
    // Reject hallucinated empty brackets when the input reading had content inside matching brackets.
    if (out.contains("（）")
        && !reading.contains("（）")
        && reading.contains('（')
        && reading.contains('）'))
        || (out.contains("「」")
            && !reading.contains("「」")
            && reading.contains('「')
            && reading.contains('」'))
    {
        return String::new();
    }

    // 3. Preserve unambiguous trailing structural delimiter if input ends with one.
    if let Some(tail) = reading.chars().last() {
        if matches!(
            tail,
            '（' | '「' | '『' | '、' | '。' | '，' | '．' | '！' | '？'
        ) && !out.ends_with(tail)
        {
            out.push(tail);
        }
    }

    out
}

/// Detect any 1..=6 char Japanese/alphanumeric unit repeating >= 3 consecutive times
/// (e.g. `今日今日今日` or `今まで今まで今まで`) that isn't legitimately repeated in `reading`.
fn has_phrase_repetition_loop(s: &str, reading: &str) -> bool {
    let chars: Vec<char> = s.chars().collect();
    let n = chars.len();
    for unit_len in 1..=6 {
        if n < unit_len * 3 {
            continue;
        }
        for start in 0..=(n - unit_len * 3) {
            let unit = &chars[start..start + unit_len];
            // Skip pure symbols (handled separately by truncation so valid prefix is kept).
            if unit
                .iter()
                .all(|&c| !c.is_alphanumeric() && !is_japanese_letter(c))
            {
                continue;
            }
            if &chars[start + unit_len..start + unit_len * 2] == unit
                && &chars[start + unit_len * 2..start + unit_len * 3] == unit
            {
                let triple: String = unit.iter().cycle().take(unit_len * 3).collect();
                if !reading.contains(&triple) {
                    return true;
                }
            }
        }
    }
    false
}

fn is_japanese_letter(ch: char) -> bool {
    let c = ch as u32;
    (0x3040..=0x30FF).contains(&c) || (0x4E00..=0x9FFF).contains(&c) || ch == 'ー' || ch == '々'
}

fn max_consecutive_char(s: &str, target: char) -> usize {
    let mut best = 0usize;
    let mut cur = 0usize;
    for ch in s.chars() {
        if ch == target {
            cur += 1;
            best = best.max(cur);
        } else {
            cur = 0;
        }
    }
    best
}

/// Small bounded LRU cache (zero external deps) for instant `< 0.05 ms` repeat/backspace lookups.
#[derive(Debug)]
struct SmallLru<V> {
    cap: usize,
    entries: VecDeque<(String, V)>,
}

impl<V: Clone> SmallLru<V> {
    fn new(cap: usize) -> Self {
        Self {
            cap,
            entries: VecDeque::with_capacity(cap),
        }
    }

    fn get(&mut self, key: &str) -> Option<V> {
        let pos = self.entries.iter().position(|(k, _)| k == key)?;
        let item = self.entries.remove(pos)?;
        let val = item.1.clone();
        self.entries.push_back(item);
        Some(val)
    }

    fn insert(&mut self, key: String, val: V) {
        if let Some(pos) = self.entries.iter().position(|(k, _)| k == &key) {
            self.entries.remove(pos);
        } else if self.entries.len() >= self.cap {
            self.entries.pop_front();
        }
        self.entries.push_back((key, val));
    }
}

/// Zero-dependency HTTP/1.1 Keep-Alive client for a running `llama-server` hosting a `zenz-v3` model.
#[derive(Debug, Clone)]
pub struct ZenzClient {
    config: ZenzConfig,
    /// Persistent loopback TCP connection reused across live drafts & neural N-best branches.
    pool: Arc<Mutex<Option<TcpStream>>>,
    /// Bounded LRU cache of raw greedy live drafts keyed by exact prompt.
    draft_cache: Arc<Mutex<SmallLru<String>>>,
    /// Bounded LRU cache of neural N-best lists keyed by exact prompt.
    nbest_cache: Arc<Mutex<SmallLru<Vec<(String, f64)>>>>,
    /// Bounded LRU cache of forced sequence log-likelihoods keyed by prompt + output.
    score_cache: Arc<Mutex<SmallLru<f64>>>,
    /// Idle keep-alive connections for parallel scoring workers.
    spare: Arc<Mutex<Vec<TcpStream>>>,
}

#[derive(Debug, Clone)]
struct TokenStep {
    token: String,
    logprob: f64,
    alts: Vec<(String, f64)>,
}

impl ZenzClient {
    pub fn new(config: ZenzConfig) -> Self {
        Self {
            config,
            pool: Arc::new(Mutex::new(None)),
            draft_cache: Arc::new(Mutex::new(SmallLru::new(256))),
            nbest_cache: Arc::new(Mutex::new(SmallLru::new(128))),
            score_cache: Arc::new(Mutex::new(SmallLru::new(512))),
            spare: Arc::new(Mutex::new(Vec::new())),
        }
    }

    pub fn with_branching(mut self, max_branches: usize, branch_margin: f64) -> Self {
        self.config.max_branches = max_branches;
        self.config.branch_margin = branch_margin;
        self
    }

    /// Run single-pass greedy kana-kanji conversion via `/completion` (used for fast live drafts),
    /// backed by an in-memory LRU cache so backspace / repeat conversions complete in `< 0.05 ms`.
    pub fn generate(&self, reading: &str, left_context: &str) -> io::Result<String> {
        let prompt = build_zenz_prompt(reading, left_context);
        if let Some(hit) = self
            .draft_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&prompt)
        {
            return Ok(hit);
        }
        let max_tokens = (reading.chars().count() + 6).clamp(8, self.config.n_predict);
        let (content, _) = self.complete_raw(&prompt, max_tokens, 0)?;
        self.draft_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(prompt, content.clone());
        Ok(content)
    }

    /// Uncertainty-Triggered KV-Cached Neural N-Best Decoding:
    /// 1. Runs 1 greedy pass with `n_probs: 3` (zero extra decode passes).
    /// 2. Identifies up to `max_branches` high-entropy homophone split points where
    ///    `lp0 - lp1 < branch_margin` (e.g. `先` vs `専`, `加` vs `過`, `白` vs `城`).
    /// 3. Continues ONLY from `prompt + prefix + alt_token` (reusing KV cache!),
    ///    reuses the greedy tail score when the alternative rejoins it unambiguously.
    pub fn generate_nbest(
        &self,
        reading: &str,
        left_context: &str,
    ) -> io::Result<Vec<(String, f64)>> {
        let prompt = build_zenz_prompt(reading, left_context);
        if let Some(hit) = self
            .nbest_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&prompt)
        {
            return Ok(hit);
        }
        let max_tokens = (reading.chars().count() + 6).clamp(8, self.config.n_predict);

        if self.config.max_branches == 0 {
            let (raw, _) = self.complete_raw(&prompt, max_tokens, 0)?;
            let clean = sanitize_neural_output(reading, &raw);
            let res = if clean.is_empty() {
                Vec::new()
            } else {
                vec![(clean, 0.0)]
            };
            self.nbest_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(prompt, res.clone());
            return Ok(res);
        }

        let (greedy_raw, steps) = self.complete_raw(&prompt, max_tokens, 4)?;
        let greedy_lp: f64 = steps.iter().map(|s| s.logprob).sum();
        let greedy_clean = sanitize_neural_output(reading, &greedy_raw);

        let mut results: Vec<(String, f64)> = Vec::new();
        if !greedy_clean.is_empty() {
            results.push((greedy_clean.clone(), greedy_lp));
        }

        // Collect uncertain alternatives sorted by `(alt_rank, margin)` so every distinct
        // uncertain word in the sentence gets its top alternative explored FIRST (position
        // diversity), while remaining branch slots still explore 2nd/3rd homophones on
        // single-locus sentences (e.g. `三重`/`三銃`/`三十`, `白`/`シロ`/`城`).
        let mut branches: Vec<(usize, f64, String, f64, String, f64, usize)> = Vec::new();
        let mut prefix = String::new();
        let mut prefix_lp = 0.0f64;

        for (step_idx, step) in steps.iter().enumerate() {
            if is_control_or_broken_token(&step.token) {
                break;
            }
            let mut alt_rank = 0usize;
            for (alt_tok, alt_lp) in &step.alts {
                if alt_tok == &step.token || is_control_or_broken_token(alt_tok) {
                    continue;
                }
                // Clamp tiny floating-point ties (-0.0001) to 0.0 so exact 0.0 ties are never dropped.
                let margin = (step.logprob - *alt_lp).max(0.0);
                if margin < self.config.branch_margin {
                    branches.push((
                        alt_rank,
                        margin,
                        prefix.clone(),
                        prefix_lp,
                        alt_tok.clone(),
                        *alt_lp,
                        step_idx,
                    ));
                    alt_rank += 1;
                }
            }
            prefix.push_str(&step.token);
            prefix_lp += step.logprob;
        }

        branches.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));

        // Track per-branch outputs so independent single-span homophone fixes in the same
        // sentence (e.g. `最新/再審` + `開放/解放`, `追求/追究` + `優生/有性`) can be recombined
        // with zero extra LLM calls.
        let mut branch_outputs: Vec<(String, f64)> = Vec::new();
        for (_rank, _margin, pref, pref_lp, alt_tok, alt_lp, step_idx) in
            branches.into_iter().take(self.config.max_branches)
        {
            let branch_prompt = format!("{prompt}{pref}{alt_tok}");
            let rem_tokens = max_tokens.saturating_sub(step_idx + 1).max(8);
            if let Ok((suffix_raw, suffix_lp)) =
                self.complete_branch(&branch_prompt, rem_tokens, &steps[step_idx + 1..])
            {
                let full_raw = format!("{pref}{alt_tok}{suffix_raw}");
                let clean = sanitize_neural_output(reading, &full_raw);
                let total_lp = pref_lp + alt_lp + suffix_lp;
                if !clean.is_empty() {
                    if clean != greedy_clean {
                        branch_outputs.push((clean.clone(), total_lp));
                    }
                    if let Some(existing) = results.iter_mut().find(|(s, _)| *s == clean) {
                        if total_lp > existing.1 {
                            existing.1 = total_lp;
                        }
                    } else {
                        results.push((clean, total_lp));
                    }
                }
            }
        }

        // Synthesize disjoint multi-edit recombinations of single-locus branches (0 extra LLM calls).
        if !greedy_clean.is_empty() && branch_outputs.len() >= 2 {
            for (combo, combo_lp) in
                recombine_disjoint_branches(&greedy_clean, greedy_lp, &branch_outputs)
            {
                let clean = sanitize_neural_output(reading, &combo);
                if !clean.is_empty() {
                    if let Some(existing) = results.iter_mut().find(|(s, _)| *s == clean) {
                        if combo_lp > existing.1 {
                            existing.1 = combo_lp;
                        }
                    } else {
                        results.push((clean, combo_lp));
                    }
                }
            }
        }

        // Rejoined branches use the original tail log-probability as an estimate.
        results.sort_by(|a, b| b.1.total_cmp(&a.1));
        self.nbest_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(prompt, results.clone());
        Ok(results)
    }

    /// Exact log-likelihood of `output` as the conversion of `reading` after `left_context`.
    ///
    /// Uses grammar-forced decoding (`root ::= "<output>"`): llama-server reports the model's
    /// raw (pre-grammar) log-probability of every forced token, including the final
    /// end-of-sequence token, so the sum is the sequence score the model would assign.
    /// The prompt prefix stays in the slot's KV cache, so scoring several outputs for one
    /// prompt only decodes the output tokens.
    pub fn score_output(&self, reading: &str, left_context: &str, output: &str) -> io::Result<f64> {
        self.score_output_on(&self.pool, reading, left_context, "", output)
    }

    fn score_output_on(
        &self,
        conn: &Arc<Mutex<Option<TcpStream>>>,
        reading: &str,
        left_context: &str,
        prefix: &str,
        output: &str,
    ) -> io::Result<f64> {
        let prompt = format!("{}{prefix}", build_zenz_prompt(reading, left_context));
        let key = format!("{prompt}\u{1F}{output}");
        if let Some(hit) = self
            .score_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
        {
            return Ok(hit);
        }
        let grammar = format!("root ::= \"{}\"", gbnf_escape(output));
        // Byte-fallback tokens can split one kanji into several tokens; leave room for EOS.
        let n_predict = (output.chars().count() * 3 + 2).clamp(8, 192);
        let body = format!(
            "{{\"prompt\":\"{}\",\"grammar\":\"{}\",\"n_predict\":{n_predict},\"temperature\":0.0,\"cache_prompt\":true,\"n_probs\":1}}",
            json_escape(&prompt),
            json_escape(&grammar),
        );
        let resp_body = http_post_json_keepalive(
            conn,
            &self.config.host,
            self.config.port,
            "/completion",
            &body,
            self.config.timeout,
        )?;
        let content = extract_json_string_field(&resp_body, "content").unwrap_or_default();
        let steps = parse_completion_probabilities(&resp_body);
        if content != output || !steps.last().is_some_and(|s| s.token.is_empty()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("forced scoring did not reproduce {output:?} (got {content:?})"),
            ));
        }
        let lp: f64 = steps.iter().map(|s| s.logprob).sum();
        self.score_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, lp);
        Ok(lp)
    }

    /// Score queries, up to [`SERVER_SLOTS`] at a time. Queries that share a prompt should
    /// be adjacent so each slot reuses its cached prefix. `None` if any query fails.
    pub fn score_batch(&self, queries: &[ScoreQuery]) -> Option<Vec<f64>> {
        let workers = SERVER_SLOTS.min(queries.len());
        if workers <= 1 {
            return queries
                .iter()
                .map(|q| {
                    self.score_output_on(
                        &self.pool,
                        &q.reading,
                        &q.left_context,
                        &q.prefix,
                        &q.output,
                    )
                    .ok()
                })
                .collect();
        }
        let next = std::sync::atomic::AtomicUsize::new(0);
        let results: Mutex<Vec<Option<f64>>> = Mutex::new(vec![None; queries.len()]);
        thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    let spare = self.spare.lock().unwrap_or_else(|e| e.into_inner()).pop();
                    let conn = Arc::new(Mutex::new(spare));
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(q) = queries.get(i) else {
                            break;
                        };
                        let lp = self
                            .score_output_on(
                                &conn,
                                &q.reading,
                                &q.left_context,
                                &q.prefix,
                                &q.output,
                            )
                            .ok();
                        results.lock().unwrap_or_else(|e| e.into_inner())[i] = lp;
                    }
                    if let Some(stream) = conn.lock().unwrap_or_else(|e| e.into_inner()).take() {
                        self.spare
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .push(stream);
                    }
                });
            }
        });
        results
            .into_inner()
            .unwrap_or_else(|e| e.into_inner())
            .into_iter()
            .collect()
    }

    /// Most alternative spellings change just one word. Decode a local
    /// continuation first if enough tokens remain to amortize the HTTP call.
    fn complete_branch(
        &self,
        prompt: &str,
        limit: usize,
        greedy_tail: &[TokenStep],
    ) -> io::Result<(String, f64)> {
        const LOOKAHEAD: usize = 6;
        if greedy_tail.len() > LOOKAHEAD + 3 && limit > LOOKAHEAD {
            let (mut text, steps) = self.complete_raw(prompt, LOOKAHEAD, 1)?;
            if steps.len() == LOOKAHEAD {
                if let Some(rest) = matching_tail(greedy_tail, &steps)
                    .filter(|tail| LOOKAHEAD + tail.len() <= limit)
                {
                    let mut lp: f64 = steps.iter().map(|step| step.logprob).sum();
                    for step in rest {
                        text.push_str(&step.token);
                        lp += step.logprob;
                    }
                    return Ok((text, lp));
                }
            }
            // Ambiguous or divergent continuation. Decode the original branch
            // normally, so an incomplete probe never becomes a candidate.
        }
        let (text, steps) = self.complete_raw(prompt, limit, 1)?;
        Ok((text, steps.iter().map(|step| step.logprob).sum()))
    }

    fn complete_raw(
        &self,
        prompt: &str,
        max_tokens: usize,
        n_probs: usize,
    ) -> io::Result<(String, Vec<TokenStep>)> {
        let escaped_prompt = json_escape(prompt);
        let probs_part = if n_probs > 0 {
            format!(",\"n_probs\":{n_probs}")
        } else {
            String::new()
        };
        let body = format!(
            "{{\"prompt\":\"{escaped_prompt}\",\"n_predict\":{max_tokens},\"temperature\":0.0,\"cache_prompt\":true{probs_part},\"stop\":[\"</s>\",\"<s>\",\"\\uEE00\",\"\\uEE01\",\"\\uEE02\"]}}"
        );

        let resp_body = http_post_json_keepalive(
            &self.pool,
            &self.config.host,
            self.config.port,
            "/completion",
            &body,
            self.config.timeout,
        )?;

        let content = extract_json_string_field(&resp_body, "content").ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("missing 'content' field in llama-server response: {resp_body}"),
            )
        })?;
        let steps = if n_probs > 0 {
            parse_completion_probabilities(&resp_body)
        } else {
            Vec::new()
        };
        Ok((content, steps))
    }
}

/// Require a unique four-token anchor near the expected position. Allow
/// small changes in word length (e.g. kana versus kanji). The final empty
/// token from llama-server represents EOS and contributes to the score.
fn matching_tail<'a>(greedy: &'a [TokenStep], probe: &[TokenStep]) -> Option<&'a [TokenStep]> {
    const ANCHOR: usize = 4;
    if !greedy.last()?.token.is_empty()
        || greedy[..greedy.len() - 1]
            .iter()
            .chain(probe)
            .any(|s| is_control_or_broken_token(&s.token))
    {
        return None;
    }
    let offset = probe.len().checked_sub(ANCHOR)?;
    let mut hits = greedy.windows(ANCHOR).enumerate().filter(|(_, window)| {
        window
            .iter()
            .zip(&probe[offset..])
            .all(|(a, b)| a.token == b.token)
    });
    let (at, _) = hits.next()?;
    if at.abs_diff(offset) > 2 || hits.next().is_some() {
        return None;
    }
    Some(&greedy[at + ANCHOR..])
}

/// Combine pairs of branches that alter strictly disjoint character spans of `base`
/// (with at least 1 shared unchanged character separating them), estimating combined
/// log-probability additively (`base_lp + delta_a + delta_b`) with zero extra LLM calls.
fn recombine_disjoint_branches(
    base: &str,
    base_lp: f64,
    branches: &[(String, f64)],
) -> Vec<(String, f64)> {
    let base_chars: Vec<char> = base.chars().collect();
    if base_chars.len() < 4 {
        return Vec::new();
    }

    struct LocalEdit {
        start: usize,
        end: usize,
        replacement: Vec<char>,
        delta_lp: f64,
    }

    let mut edits = Vec::new();
    for (surf, lp) in branches {
        let sc: Vec<char> = surf.chars().collect();
        let mut pref = 0usize;
        while pref < base_chars.len() && pref < sc.len() && base_chars[pref] == sc[pref] {
            pref += 1;
        }
        let mut suf = 0usize;
        while pref + suf < base_chars.len()
            && pref + suf < sc.len()
            && base_chars[base_chars.len() - 1 - suf] == sc[sc.len() - 1 - suf]
        {
            suf += 1;
        }
        let base_end = base_chars.len() - suf;
        let alt_end = sc.len() - suf;
        // Only treat localized single-word edits (<= 6 chars) as safely composable.
        if base_end > pref
            && base_end - pref <= 6
            && alt_end - pref <= 6
            && !(pref == 0 && suf == 0)
        {
            edits.push(LocalEdit {
                start: pref,
                end: base_end,
                replacement: sc[pref..alt_end].to_vec(),
                delta_lp: *lp - base_lp,
            });
        }
    }

    let mut out = Vec::new();
    for i in 0..edits.len() {
        for j in (i + 1)..edits.len() {
            let (first, second) = if edits[i].start <= edits[j].start {
                (&edits[i], &edits[j])
            } else {
                (&edits[j], &edits[i])
            };
            // Require at least 1 unchanged anchor character between edits so interactions stay local.
            if first.end + 1 <= second.start {
                let mut combined = String::with_capacity(base.len() + 16);
                combined.extend(&base_chars[..first.start]);
                combined.extend(&first.replacement);
                combined.extend(&base_chars[first.end..second.start]);
                combined.extend(&second.replacement);
                combined.extend(&base_chars[second.end..]);
                out.push((combined, base_lp + first.delta_lp + second.delta_lp));
            }
        }
    }
    out
}

fn is_control_or_broken_token(tok: &str) -> bool {
    tok.is_empty()
        || tok == "</s>"
        || tok == "<s>"
        || tok == "[UNK]"
        || tok == "[PAD]"
        || tok.contains('\u{FFFD}')
        || tok
            .chars()
            .any(|c| matches!(c, '\u{E000}'..='\u{F8FF}' | '\n' | '\r'))
}

impl NeuralReranker for ZenzClient {
    fn rerank(
        &self,
        reading: &str,
        left_context: &str,
        _right_context: &str,
        memory: &LearningMemory,
        candidates: &mut [Candidate],
    ) {
        rerank_with_client(self, reading, left_context, memory, candidates);
    }

    fn generate_neural_candidates(
        &self,
        reading: &str,
        left_context: &str,
        _right_context: &str,
        _memory: &LearningMemory,
    ) -> Option<Vec<(String, f64)>> {
        self.generate_nbest(reading, left_context).ok()
    }

    fn score_outputs(&self, queries: &[ScoreQuery]) -> Option<Vec<f64>> {
        self.score_batch(queries)
    }

    fn live_draft(
        &self,
        reading: &str,
        left_context: &str,
        memory: &LearningMemory,
    ) -> Option<String> {
        if let Some(ev) = memory
            .recent_corrections(16)
            .into_iter()
            .find(|ev| ev.reading == reading)
        {
            return Some(ev.accepted.clone());
        }
        let raw = self.generate(reading, left_context).ok()?;
        let clean = sanitize_neural_output(reading, &raw);
        let final_out = memory
            .apply_word_corrections(reading, &clean)
            .unwrap_or(clean);
        (!final_out.is_empty()).then_some(final_out)
    }
}

/// Dual-model cascade combining:
/// - `fast` (`zenz-v3.2-xsmall`, ~21 MB, p50 ≈ 35 ms) for instant live-conversion drafts
/// - `accurate` (`zenz-v3.2-small`, ~74 MB, Acc@1 = 84.5%) for final Space/Enter conversion
/// - Exact user correction overrides (`~2 ms`, bypasses both models)
#[derive(Debug, Clone)]
pub struct CascadeZenz {
    pub fast: ZenzClient,
    pub accurate: ZenzClient,
}

impl CascadeZenz {
    pub fn new(fast: ZenzClient, accurate: ZenzClient) -> Self {
        Self { fast, accurate }
    }

    /// Generate a fast live-conversion draft using the `xsmall` model (or instant user override).
    pub fn draft(
        &self,
        reading: &str,
        left_context: &str,
        memory: &LearningMemory,
    ) -> io::Result<String> {
        if let Some(ev) = memory
            .recent_corrections(16)
            .into_iter()
            .find(|ev| ev.reading == reading)
        {
            return Ok(ev.accepted.clone());
        }
        let raw = self.fast.generate(reading, left_context)?;
        let clean = sanitize_neural_output(reading, &raw);
        Ok(memory
            .apply_word_corrections(reading, &clean)
            .unwrap_or(clean))
    }

    /// Generate the final high-accuracy conversion using the `small` model (or instant user override).
    pub fn commit(
        &self,
        reading: &str,
        left_context: &str,
        memory: &LearningMemory,
    ) -> io::Result<String> {
        if let Some(ev) = memory
            .recent_corrections(16)
            .into_iter()
            .find(|ev| ev.reading == reading)
        {
            return Ok(ev.accepted.clone());
        }
        let raw = self.accurate.generate(reading, left_context)?;
        Ok(sanitize_neural_output(reading, &raw))
    }
}

impl NeuralReranker for CascadeZenz {
    fn rerank(
        &self,
        reading: &str,
        left_context: &str,
        _right_context: &str,
        memory: &LearningMemory,
        candidates: &mut [Candidate],
    ) {
        rerank_with_client(&self.accurate, reading, left_context, memory, candidates);
    }

    fn generate_neural_candidates(
        &self,
        reading: &str,
        left_context: &str,
        _right_context: &str,
        _memory: &LearningMemory,
    ) -> Option<Vec<(String, f64)>> {
        self.accurate.generate_nbest(reading, left_context).ok()
    }

    fn score_outputs(&self, queries: &[ScoreQuery]) -> Option<Vec<f64>> {
        self.accurate.score_batch(queries)
    }

    fn live_draft(
        &self,
        reading: &str,
        left_context: &str,
        memory: &LearningMemory,
    ) -> Option<String> {
        let s = self.draft(reading, left_context, memory).ok()?;
        (!s.is_empty()).then_some(s)
    }
}

fn rerank_with_client(
    client: &ZenzClient,
    reading: &str,
    left_context: &str,
    memory: &LearningMemory,
    candidates: &mut [Candidate],
) {
    // Respect explicit user corrections (`nagamochi-v1`-inspired override):
    // if the user recently corrected this exact reading, promote their accepted surface to #1.
    if let Some(ev) = memory
        .recent_corrections(16)
        .into_iter()
        .find(|ev| ev.reading == reading)
    {
        let min_score = candidates.iter().map(|c| c.score).min().unwrap_or(0);
        if let Some(existing) = candidates.iter_mut().find(|c| c.surface == ev.accepted) {
            existing.score = min_score - 20_000;
        } else if let Some(last) = candidates.last_mut() {
            last.surface = ev.accepted.clone();
            last.score = min_score - 20_000;
        }
        candidates.sort_by_key(|c| c.score);
        return;
    }

    let Ok(neural_cands) = client.generate_nbest(reading, left_context) else {
        return;
    };
    if neural_cands.is_empty() {
        return;
    }

    let min_score = candidates.iter().map(|c| c.score).min().unwrap_or(0);
    // Insert neural candidates in ranked order (#1, #2, #3...) ahead of Mozc drafts.
    // Apply word-level learned corrections (`nagamochi-v1`-inspired) on top of #1 while
    // preserving the raw neural candidate right behind it.
    let mut rank_offset = 0i32;
    for (surface, _lp) in neural_cands {
        if rank_offset == 0 {
            if let Some(adapted) = memory.apply_word_corrections(reading, &surface) {
                promote_surface(candidates, adapted, min_score - 20_000);
                promote_surface(candidates, surface, min_score - 15_000);
                rank_offset += 2;
                continue;
            }
        }
        promote_surface(candidates, surface, min_score - 15_000 + rank_offset * 100);
        rank_offset += 1;
    }
    candidates.sort_by_key(|c| c.score);
}

fn promote_surface(candidates: &mut [Candidate], surface: String, score: i32) {
    if let Some(existing) = candidates.iter_mut().find(|c| c.surface == surface) {
        existing.score = existing.score.min(score);
    } else if let Some(slot) = candidates.iter_mut().max_by_key(|c| c.score) {
        slot.surface = surface;
        slot.score = score;
    }
}

/// Format a string as JSON string contents (without surrounding quotes).
pub fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04X}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

/// Escape a string for use inside a double-quoted GBNF literal.
fn gbnf_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

/// Extract a top-level string field value from a JSON object (handles `\uXXXX` and surrogate pairs).
pub fn extract_json_string_field(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let start = json.find(&needle)?;
    let after_key = &json[start + needle.len()..];
    let colon = after_key.find(':')?;
    let mut chars = after_key[colon + 1..].trim_start().chars();
    if chars.next()? != '"' {
        return None;
    }

    let mut result = String::new();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return Some(result),
            '\\' => match chars.next()? {
                '"' => result.push('"'),
                '\\' => result.push('\\'),
                '/' => result.push('/'),
                'b' => result.push('\x08'),
                'f' => result.push('\x0C'),
                'n' => result.push('\n'),
                'r' => result.push('\r'),
                't' => result.push('\t'),
                'u' => {
                    let code = parse_hex4(&mut chars)?;
                    if (0xD800..=0xDBFF).contains(&code) {
                        // UTF-16 surrogate pair
                        if chars.next()? == '\\' && chars.next()? == 'u' {
                            let low = parse_hex4(&mut chars)?;
                            let scalar =
                                0x10000 + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                            if let Some(c) = char::from_u32(scalar) {
                                result.push(c);
                            }
                        }
                    } else if let Some(c) = char::from_u32(code as u32) {
                        result.push(c);
                    }
                }
                other => result.push(other),
            },
            c => result.push(c),
        }
    }
    None
}

fn parse_hex4(chars: &mut std::str::Chars<'_>) -> Option<u16> {
    let mut val = 0u16;
    for _ in 0..4 {
        let d = chars.next()?.to_digit(16)? as u16;
        val = (val << 4) | d;
    }
    Some(val)
}

/// Zero-dependency parser for `llama-server`'s `completion_probabilities` JSON array.
fn parse_completion_probabilities(json: &str) -> Vec<TokenStep> {
    let Some(idx) = json.find("\"completion_probabilities\"") else {
        return Vec::new();
    };
    let Some(arr_start_rel) = json[idx..].find('[') else {
        return Vec::new();
    };
    let arr_start = idx + arr_start_rel;
    let Some(arr_end) = find_matching_bracket(json, arr_start, '[', ']') else {
        return Vec::new();
    };
    let inner = &json[arr_start + 1..arr_end];

    let mut steps = Vec::new();
    let mut pos = 0usize;
    while let Some(rel) = inner[pos..].find('{') {
        let obj_start = pos + rel;
        let Some(obj_end) = find_matching_bracket(inner, obj_start, '{', '}') else {
            break;
        };
        let obj = &inner[obj_start..=obj_end];
        pos = obj_end + 1;

        let Some(token) = extract_json_string_field(obj, "token") else {
            continue;
        };
        let logprob = extract_json_f64_field(obj, "logprob").unwrap_or(-100.0);

        let mut alts = Vec::new();
        if let Some(tp_idx) = obj.find("\"top_logprobs\"") {
            if let Some(tp_arr_rel) = obj[tp_idx..].find('[') {
                let tp_start = tp_idx + tp_arr_rel;
                if let Some(tp_end) = find_matching_bracket(obj, tp_start, '[', ']') {
                    let tp_inner = &obj[tp_start + 1..tp_end];
                    let mut p2 = 0usize;
                    while let Some(r2) = tp_inner[p2..].find('{') {
                        let s2 = p2 + r2;
                        let Some(e2) = find_matching_bracket(tp_inner, s2, '{', '}') else {
                            break;
                        };
                        let alt_obj = &tp_inner[s2..=e2];
                        p2 = e2 + 1;
                        if let (Some(at), Some(alp)) = (
                            extract_json_string_field(alt_obj, "token"),
                            extract_json_f64_field(alt_obj, "logprob"),
                        ) {
                            alts.push((at, alp));
                        }
                    }
                }
            }
        }
        steps.push(TokenStep {
            token,
            logprob,
            alts,
        });
    }
    steps
}

fn find_matching_bracket(s: &str, start: usize, open: char, close: char) -> Option<usize> {
    let mut depth = 0usize;
    let mut in_str = false;
    let mut escape = false;
    for (rel, ch) in s[start..].char_indices() {
        if in_str {
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        if ch == '"' {
            in_str = true;
        } else if ch == open {
            depth += 1;
        } else if ch == close {
            depth -= 1;
            if depth == 0 {
                return Some(start + rel);
            }
        }
    }
    None
}

fn extract_json_f64_field(json: &str, key: &str) -> Option<f64> {
    let needle = format!("\"{key}\"");
    let start = json.find(&needle)?;
    let rest = json[start + needle.len()..].split_once(':')?.1.trim_start();
    let num_str: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || matches!(c, '-' | '+' | '.' | 'e' | 'E'))
        .collect();
    num_str.parse::<f64>().ok()
}

fn http_get_health(host: &str, port: u16) -> io::Result<bool> {
    let addr = format!("{host}:{port}");
    let mut stream =
        TcpStream::connect_timeout(&addr.parse().unwrap(), Duration::from_millis(300))?;
    stream.set_read_timeout(Some(Duration::from_millis(500)))?;
    let req = format!("GET /health HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\n\r\n");
    stream.write_all(req.as_bytes())?;
    let mut resp = String::new();
    stream.read_to_string(&mut resp)?;
    Ok(resp.starts_with("HTTP/1.1 200") || resp.starts_with("HTTP/1.0 200"))
}

fn http_post_json_keepalive(
    pool: &Arc<Mutex<Option<TcpStream>>>,
    host: &str,
    port: u16,
    path: &str,
    body: &str,
    timeout: Duration,
) -> io::Result<String> {
    let mut guard = pool.lock().unwrap_or_else(|e| e.into_inner());
    let req = format!(
        "POST {path} HTTP/1.1\r\nHost: {host}:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{body}",
        body.len()
    );

    // Try existing pooled socket first, then reconnect once cleanly if peer closed it.
    for attempt in 0..2 {
        if guard.is_none() {
            let addr = format!("{host}:{port}");
            let s = TcpStream::connect(&addr)?;
            let _ = s.set_nodelay(true);
            s.set_read_timeout(Some(timeout))?;
            s.set_write_timeout(Some(timeout))?;
            *guard = Some(s);
        }

        let stream = guard.as_mut().unwrap();
        if stream.write_all(req.as_bytes()).is_err() || stream.flush().is_err() {
            *guard = None;
            if attempt == 0 {
                continue;
            }
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "failed to write request to llama-server",
            ));
        }

        match read_http_response_keepalive(stream) {
            Ok((resp_body, keep_alive)) => {
                if !keep_alive {
                    *guard = None;
                }
                return Ok(resp_body);
            }
            Err(e) => {
                *guard = None;
                if attempt == 0 {
                    continue;
                }
                return Err(e);
            }
        }
    }

    Err(io::Error::other("unreachable keep-alive retry state"))
}

fn read_http_response_keepalive(stream: &mut TcpStream) -> io::Result<(String, bool)> {
    let mut reader = BufReader::new(stream);
    let mut status_line = String::new();
    if reader.read_line(&mut status_line)? == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "empty response",
        ));
    }
    if !status_line.starts_with("HTTP/1.1 200") && !status_line.starts_with("HTTP/1.0 200") {
        return Err(io::Error::other(format!(
            "llama-server returned error: {}",
            status_line.trim()
        )));
    }

    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    let mut close_conn = status_line.starts_with("HTTP/1.0");

    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        let lower = line.to_ascii_lowercase();
        if let Some(v) = lower.strip_prefix("content-length:") {
            content_length = v.trim().parse::<usize>().ok();
        } else if lower.starts_with("transfer-encoding:") && lower.contains("chunked") {
            chunked = true;
        } else if lower.starts_with("connection:") && lower.contains("close") {
            close_conn = true;
        }
    }

    if let Some(len) = content_length {
        let mut buf = vec![0u8; len];
        reader.read_exact(&mut buf)?;
        Ok((String::from_utf8_lossy(&buf).into_owned(), !close_conn))
    } else if chunked {
        let mut out = Vec::new();
        loop {
            let mut size_line = String::new();
            if reader.read_line(&mut size_line)? == 0 {
                break;
            }
            let hex = size_line.split(';').next().unwrap_or("").trim();
            let len = usize::from_str_radix(hex, 16).unwrap_or(0);
            if len == 0 {
                let mut trailer = String::new();
                let _ = reader.read_line(&mut trailer);
                break;
            }
            let start = out.len();
            out.resize(start + len, 0);
            reader.read_exact(&mut out[start..])?;
            let mut crlf = [0u8; 2];
            let _ = reader.read_exact(&mut crlf);
        }
        Ok((String::from_utf8_lossy(&out).into_owned(), !close_conn))
    } else {
        let mut raw = Vec::new();
        reader.read_to_end(&mut raw)?;
        Ok((String::from_utf8_lossy(&raw).into_owned(), false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_reuse_requires_unique_nearby_anchor_and_complete_output() {
        let steps = |s: &str| {
            s.chars()
                .map(|ch| TokenStep {
                    token: if ch == '$' {
                        String::new()
                    } else {
                        ch.to_string()
                    },
                    logprob: -0.1,
                    alts: vec![],
                })
                .collect::<Vec<_>>()
        };
        let probe = steps("ものを運んで");
        let greedy = steps("者を運んでいる$");
        let rest = matching_tail(&greedy, &probe).unwrap();
        assert_eq!(
            rest.iter().map(|s| s.token.as_str()).collect::<String>(),
            "いる"
        );
        for bad in [
            "者を運んでいる",
            "者を運んで荷物を運んでいる$",
            "者を集めている$",
            "遠くから人を運んでいる$",
        ] {
            assert!(matching_tail(&steps(bad), &probe).is_none());
        }
    }

    #[test]
    fn builds_zenz_v3_prompt() {
        assert_eq!(
            build_zenz_prompt("はしをわたる", "かわを"),
            "\u{EE02}かわを\u{EE00}ハシヲワタル\u{EE01}"
        );
        assert_eq!(
            build_zenz_prompt("はしをわたる", ""),
            "\u{EE00}ハシヲワタル\u{EE01}"
        );
    }

    #[test]
    fn truncates_long_wayland_context_safely() {
        let long_ctx = "あ".repeat(1500); // 4,500 UTF-8 bytes
        let prompt = build_zenz_prompt("はし", &long_ctx);
        assert!(prompt.starts_with(TOKEN_CONTEXT));
        assert!(prompt.len() <= ZENZ_MAX_CONTEXT_BYTES + 40);
        assert!(prompt.ends_with("\u{EE00}ハシ\u{EE01}"));
    }

    #[test]
    fn extracts_json_content_with_escapes() {
        let j = r#"{"content":"橋を渡る\n\"テスト\"","stop":true}"#;
        assert_eq!(
            extract_json_string_field(j, "content").as_deref(),
            Some("橋を渡る\n\"テスト\"")
        );
    }

    #[test]
    fn sanitizes_symbol_loops_and_duplicate_brackets() {
        assert_eq!(
            sanitize_neural_output("セイイシキ（", "性意識////////////////"),
            "性意識（"
        );
        assert_eq!(
            sanitize_neural_output("アリ（コウジュツ）、スモウベヤ", "あり（後述））、相撲部屋"),
            "あり（後述）、相撲部屋"
        );
        assert_eq!(
            sanitize_neural_output("ハシヲワタル", "橋を渡る"),
            "橋を渡る"
        );
        assert_eq!(
            sanitize_neural_output("いま", "今日今日今日今日今日今日"),
            ""
        );
        assert_eq!(
            sanitize_neural_output("いま", "今まで今まで今まで今まで"),
            ""
        );
        assert_eq!(
            sanitize_neural_output("（セイサクキョク", "（（制作局"),
            "（制作局"
        );
        assert_eq!(sanitize_neural_output("（セイサクキョク", "（"), "");
        assert_eq!(
            sanitize_neural_output("ホウムショウレイ（カイシャ）デ", "法務省令（）で"),
            ""
        );
    }

    #[test]
    fn lru_cache_evicts_oldest_and_promotes_hits() {
        let mut lru = SmallLru::new(2);
        lru.insert("a".to_string(), 1);
        lru.insert("b".to_string(), 2);
        assert_eq!(lru.get("a"), Some(1)); // promotes "a", so "b" is now oldest
        lru.insert("c".to_string(), 3);
        assert_eq!(lru.get("b"), None);
        assert_eq!(lru.get("a"), Some(1));
        assert_eq!(lru.get("c"), Some(3));
    }

    #[test]
    fn recombines_disjoint_single_word_branches() {
        let base = "最新の上開放を勝ち取った";
        let branches = vec![
            ("再審の上開放を勝ち取った".to_string(), -5.8),
            ("最新の上解放を勝ち取った".to_string(), -6.1),
        ];
        let combos = recombine_disjoint_branches(base, -5.0, &branches);
        assert_eq!(combos.len(), 1);
        assert_eq!(combos[0].0, "再審の上解放を勝ち取った");
        assert!((combos[0].1 - (-6.9)).abs() < 1e-6);
    }

    #[test]
    fn parses_completion_probabilities_json() {
        let sample = r#"{"content":"橋","completion_probabilities":[{"id":1,"token":"橋","logprob":-0.53,"top_logprobs":[{"token":"橋","logprob":-0.53},{"token":"箸","logprob":-0.94}]}]}"#;
        let steps = parse_completion_probabilities(sample);
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].token, "橋");
        assert_eq!(steps[0].alts.len(), 2);
        assert_eq!(steps[0].alts[1].0, "箸");
    }

    #[test]
    fn escapes_gbnf_literals() {
        assert_eq!(gbnf_escape("漢字"), "漢字");
        assert_eq!(gbnf_escape("a\"b\\c\nd"), "a\\\"b\\\\c\\nd");
    }
}
