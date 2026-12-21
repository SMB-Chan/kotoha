mod jime;

use std::env;
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use linuxime_core::{
    Config, ConnectionMatrix, ContextBuffer, ContextHintReranker, Converter, Dictionary,
    LearningMemory, NeuralReranker, NoopReranker, RomajiConverter, ZenzServer,
    katakana_to_hiragana, sanitize_neural_output,
};

struct BenchCase {
    context: String,
    reading: String,
    expected: Vec<String>,
}

fn load_tsv_bench(path: impl AsRef<Path>) -> Vec<BenchCase> {
    let text = fs::read_to_string(path).expect("failed to read benchmark TSV");
    text.lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                return None;
            }
            let mut parts = trimmed.split('\t');
            let context = parts.next()?.to_string();
            let reading = parts.next()?.to_string();
            let expected = parts.next()?.to_string();
            Some(BenchCase {
                context,
                reading,
                expected: vec![expected],
            })
        })
        .collect()
}

/// Minimal zero-dependency parser for AJIMEE-Bench `evaluation_items.json`.
fn load_ajimee_json(path: impl AsRef<Path>) -> Vec<BenchCase> {
    let text = fs::read_to_string(path).expect("failed to read AJIMEE JSON");
    let mut cases = Vec::new();
    let mut pos = 0usize;

    while let Some(obj_start) = text[pos..].find('{') {
        let abs_start = pos + obj_start;
        // Find matching closing brace outside strings.
        let Some(abs_end) = find_object_end(&text, abs_start) else {
            break;
        };
        let obj = &text[abs_start..=abs_end];
        pos = abs_end + 1;

        let context = parse_json_str_field(obj, "context_text").unwrap_or_default();
        let Some(reading) = parse_json_str_field(obj, "input") else {
            continue;
        };
        let expected = parse_json_str_array_field(obj, "expected_output");
        if !expected.is_empty() {
            cases.push(BenchCase {
                context,
                reading,
                expected,
            });
        }
    }
    cases
}

fn find_object_end(s: &str, start: usize) -> Option<usize> {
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
        match ch {
            '"' => in_str = true,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(start + rel);
                }
            }
            _ => {}
        }
    }
    None
}

fn parse_json_str_field(obj: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let idx = obj.find(&needle)?;
    let rest = obj[idx + needle.len()..].split_once(':')?.1.trim_start();
    parse_json_string(rest).map(|(s, _)| s)
}

fn parse_json_str_array_field(obj: &str, key: &str) -> Vec<String> {
    let needle = format!("\"{key}\"");
    let Some(idx) = obj.find(&needle) else {
        return Vec::new();
    };
    let Some(after_colon) = obj[idx + needle.len()..].split_once(':').map(|x| x.1) else {
        return Vec::new();
    };
    let mut rest = after_colon.trim_start();
    if !rest.starts_with('[') {
        return Vec::new();
    }
    rest = &rest[1..];
    let mut out = Vec::new();
    loop {
        rest = rest.trim_start();
        if rest.starts_with(']') || rest.is_empty() {
            break;
        }
        if rest.starts_with(',') {
            rest = &rest[1..];
            continue;
        }
        if let Some((s, consumed)) = parse_json_string(rest) {
            out.push(s);
            rest = &rest[consumed..];
        } else {
            break;
        }
    }
    out
}

fn parse_json_string(s: &str) -> Option<(String, usize)> {
    let mut iter = s.char_indices();
    if iter.next()?.1 != '"' {
        return None;
    }
    let mut out = String::new();
    while let Some((byte_idx, ch)) = iter.next() {
        match ch {
            '"' => return Some((out, byte_idx + 1)),
            '\\' => {
                let (_, esc) = iter.next()?;
                match esc {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    '/' => out.push('/'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    'u' => {
                        let mut code = 0u16;
                        for _ in 0..4 {
                            let d = iter.next()?.1.to_digit(16)? as u16;
                            code = (code << 4) | d;
                        }
                        if let Some(c) = char::from_u32(code as u32) {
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

/// Compute Levenshtein edit distance over Unicode scalar values.
fn char_edit_distance(a: &str, b: &str) -> usize {
    let av: Vec<char> = a.chars().collect();
    let bv: Vec<char> = b.chars().collect();
    let m = av.len();
    let n = bv.len();
    let mut dp = vec![0usize; n + 1];
    for j in 0..=n {
        dp[j] = j;
    }
    for i in 1..=m {
        let mut prev = dp[0];
        dp[0] = i;
        for j in 1..=n {
            let temp = dp[j];
            let cost = if av[i - 1] == bv[j - 1] { 0 } else { 1 };
            dp[j] = (dp[j] + 1).min(dp[j - 1] + 1).min(prev + cost);
            prev = temp;
        }
    }
    dp[n]
}

fn best_match<'a>(pred: &str, expected: &'a [String]) -> (bool, usize, &'a str) {
    let mut best_dist = usize::MAX;
    let mut best_ref = expected[0].as_str();
    for exp in expected {
        if pred == exp {
            return (true, 0, exp.as_str());
        }
        let d = char_edit_distance(pred, exp);
        if d < best_dist {
            best_dist = d;
            best_ref = exp.as_str();
        }
    }
    (false, best_dist, best_ref)
}

fn print_summary(
    name: &str,
    exact: usize,
    ctx_ok: usize,
    ctx_total: usize,
    noctx_ok: usize,
    noctx_total: usize,
    total_edits: usize,
    total_ref_chars: usize,
    mut latencies_us: Vec<u128>,
    misses: Vec<String>,
) {
    latencies_us.sort_unstable();
    let total = ctx_total + noctx_total;
    let p50 = latencies_us[latencies_us.len() / 2];
    let p95 = latencies_us[(latencies_us.len() * 95 / 100).min(latencies_us.len() - 1)];
    let acc1 = (exact as f64 / total.max(1) as f64) * 100.0;
    let cer = (total_edits as f64 / total_ref_chars.max(1) as f64) * 100.0;

    println!("=== {name} ===");
    println!("  Acc@1       : {exact}/{total} ({acc1:.1}%)");
    if ctx_total > 0 && noctx_total > 0 {
        println!(
            "    with ctx  : {ctx_ok}/{ctx_total} ({:.1}%)",
            ctx_ok as f64 / ctx_total as f64 * 100.0
        );
        println!(
            "    no ctx    : {noctx_ok}/{noctx_total} ({:.1}%)",
            noctx_ok as f64 / noctx_total as f64 * 100.0
        );
    }
    println!("  CER         : {cer:.2}%");
    println!(
        "  Latency     : p50 = {:.2} ms, p95 = {:.2} ms",
        p50 as f64 / 1000.0,
        p95 as f64 / 1000.0
    );
    if !misses.is_empty() {
        println!("  Sample misses (first {}):", misses.len().min(6));
        for m in misses.iter().take(6) {
            println!("    - {m}");
        }
    }
    println!();
}

fn eval_converter<R: NeuralReranker>(
    name: &str,
    conv: &Converter<R>,
    cases: &[BenchCase],
    convert_input_to_hiragana: bool,
) {
    let mem = LearningMemory::default();
    let (mut exact, mut recall5, mut ctx_ok, mut ctx_total, mut noctx_ok, mut noctx_total) =
        (0, 0, 0, 0, 0, 0);
    let (mut total_edits, mut total_ref_chars) = (0, 0);
    let mut latencies = Vec::with_capacity(cases.len());
    let mut misses = Vec::new();

    for case in cases {
        let reading = if convert_input_to_hiragana {
            katakana_to_hiragana(&case.reading)
        } else {
            case.reading.clone()
        };

        let t0 = Instant::now();
        let cands = conv.convert(&reading, &case.context, "", &mem, 5);
        latencies.push(t0.elapsed().as_micros());

        let pred = cands.first().map(|c| c.surface.as_str()).unwrap_or("");
        let (ok, dist, best_ref) = best_match(pred, &case.expected);
        let in_top5 = cands
            .iter()
            .any(|c| best_match(&c.surface, &case.expected).0);
        if in_top5 {
            recall5 += 1;
        }
        let has_ctx = !case.context.is_empty();
        if has_ctx {
            ctx_total += 1;
            if ok {
                ctx_ok += 1;
            }
        } else {
            noctx_total += 1;
            if ok {
                noctx_ok += 1;
            }
        }
        if ok {
            exact += 1;
        } else {
            misses.push(format!(
                "ctx='{}' in='{}' -> '{}' (exp '{}')",
                case.context, case.reading, pred, best_ref
            ));
        }
        total_edits += dist;
        total_ref_chars += best_ref.chars().count();
    }

    print_summary(
        name,
        exact,
        ctx_ok,
        ctx_total,
        noctx_ok,
        noctx_total,
        total_edits,
        total_ref_chars,
        latencies,
        misses,
    );
    let total = ctx_total + noctx_total;
    println!(
        "  Recall@5    : {recall5}/{total} ({:.1}%)\n",
        recall5 as f64 / total.max(1) as f64 * 100.0
    );
}

#[allow(dead_code)]
fn normalize_width(s: &str) -> String {
    s.chars()
        .map(|ch| {
            let c = ch as u32;
            if (0xFF01..=0xFF5E).contains(&c) {
                char::from_u32(c - 0xFEE0).unwrap_or(ch)
            } else if ch == '　' {
                ' '
            } else {
                ch
            }
        })
        .collect()
}

#[allow(dead_code)]
fn eval_zenz_direct(
    name: &str,
    client: &linuxime_core::ZenzClient,
    cases: &[BenchCase],
    apply_guard: bool,
) {
    let (mut exact, mut ctx_ok, mut ctx_total, mut noctx_ok, mut noctx_total) = (0, 0, 0, 0, 0);
    let (mut total_edits, mut total_ref_chars) = (0, 0);
    let (mut width_only_misses, mut punct_loop_misses, mut other_misses) = (0usize, 0usize, 0usize);
    let mut latencies = Vec::with_capacity(cases.len());
    let mut misses = Vec::new();

    for case in cases {
        let t0 = Instant::now();
        let raw = client
            .generate(&case.reading, &case.context)
            .unwrap_or_default();
        latencies.push(t0.elapsed().as_micros());

        let pred = if apply_guard {
            sanitize_neural_output(&case.reading, &raw)
        } else {
            raw
        };

        let (ok, dist, best_ref) = best_match(&pred, &case.expected);
        let has_ctx = !case.context.is_empty();
        if has_ctx {
            ctx_total += 1;
            if ok {
                ctx_ok += 1;
            }
        } else {
            noctx_total += 1;
            if ok {
                noctx_ok += 1;
            }
        }
        if ok {
            exact += 1;
        } else {
            if normalize_width(&pred) == normalize_width(best_ref) {
                width_only_misses += 1;
            } else if pred.contains("///")
                || pred.contains("））")
                || pred.ends_with("（") != best_ref.ends_with("（")
            {
                punct_loop_misses += 1;
            } else {
                other_misses += 1;
            }
            misses.push(format!(
                "ctx='{}' in='{}' -> '{}' (exp '{}')",
                case.context, case.reading, pred, best_ref
            ));
        }
        total_edits += dist;
        total_ref_chars += best_ref.chars().count();
    }

    print_summary(
        name,
        exact,
        ctx_ok,
        ctx_total,
        noctx_ok,
        noctx_total,
        total_edits,
        total_ref_chars,
        latencies,
        misses,
    );
    println!(
        "  Miss breakdown: width-only={width_only_misses}, punct/loop={punct_loop_misses}, kanji/other={other_misses}\n"
    );
}

fn load_mozc_with_conn(mozc_dir: &str) -> (Dictionary, Option<Arc<ConnectionMatrix>>) {
    let t_dict = Instant::now();
    let dict_bin = Path::new(mozc_dir).join(".linuxime_dict.bin");
    let dict = if dict_bin.exists() {
        Dictionary::load_bin(&dict_bin).unwrap_or_else(|_| {
            let d = Dictionary::load_mozc_dir(mozc_dir, Some(80))
                .expect("failed to load Mozc OSS dictionary");
            let _ = d.save_bin(&dict_bin);
            d
        })
    } else {
        let d = Dictionary::load_mozc_dir(mozc_dir, Some(80))
            .expect("failed to load Mozc OSS dictionary");
        let _ = d.save_bin(&dict_bin);
        d
    };
    let conn_bin = Path::new(mozc_dir).join(".linuxime_conn.bin");
    let conn_path = Path::new(mozc_dir).join("connection_single_column.txt");
    let conn = if conn_bin.exists() || conn_path.exists() {
        let t_conn = Instant::now();
        let m = if conn_bin.exists() {
            ConnectionMatrix::load_bin(&conn_bin)
                .or_else(|_| ConnectionMatrix::load_mozc(&conn_path))
                .expect("failed to load Mozc connection matrix")
        } else {
            ConnectionMatrix::load_mozc(&conn_path).expect("failed to load Mozc connection matrix")
        };
        println!(
            "Loaded Mozc OSS dict: {} readings, {} entries in {:.2}s | conn matrix {}x{} in {:.2}s\n",
            dict.reading_count(),
            dict.entry_count(),
            t_dict.elapsed().as_secs_f64(),
            m.size(),
            m.size(),
            t_conn.elapsed().as_secs_f64()
        );
        Some(Arc::new(m))
    } else {
        println!(
            "Loaded Mozc OSS dict: {} readings, {} entries in {:.2}s (no connection matrix found)\n",
            dict.reading_count(),
            dict.entry_count(),
            t_dict.elapsed().as_secs_f64()
        );
        None
    };
    (dict, conn)
}

fn run_interactive(mozc_dir: &str, model_path: &str) {
    println!("Loading Mozc OSS dictionary from {mozc_dir}...");
    let (dict, conn) = load_mozc_with_conn(mozc_dir);
    println!("Starting local llama-server for {model_path}...");
    let cfg = Config::default();
    let eval_port: u16 = env::var("KOTOHA_EVAL_PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(18189);
    let server = ZenzServer::spawn(
        ZenzServer::default_llama_bin(),
        "bin/llama",
        model_path,
        eval_port,
        cfg.threads,
    )
    .expect("failed to start llama-server");
    let mut conv = Converter::new(dict, server.client());
    if let Some(m) = conn {
        conv = conv.with_connection_matrix(m);
    }
    let mut ctx = ContextBuffer::default();
    let mut mem = LearningMemory::default();
    let mut last_pair: Option<(String, String)> = None;

    println!("\n=== linuxime Interactive CLI ===");
    println!("Enter romaji or kana to convert (context carries across lines).");
    println!("Commands: /fix <correct> (record correction), /clear (reset context), /quit\n");

    let stdin = io::stdin();
    let mut stdout = io::stdout();
    for line in stdin.lock().lines() {
        print!("input> ");
        let _ = stdout.flush();
        let Ok(line) = line else { break };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed == "/quit" || trimmed == "/exit" {
            break;
        }
        if trimmed == "/clear" {
            ctx.clear_app_context();
            ctx = ContextBuffer::default();
            last_pair = None;
            println!("(context cleared)");
            continue;
        }
        if let Some(fixed) = trimmed.strip_prefix("/fix ") {
            if let Some((ref reading, ref wrong)) = last_pair {
                mem.record_correction(reading, wrong, fixed.trim());
                ctx.pop_committed_chars(wrong.chars().count());
                ctx.push_committed(fixed.trim());
                println!(
                    "(learned correction: {reading} -> {wrong} => {})",
                    fixed.trim()
                );
            } else {
                println!("(no previous conversion to fix)");
            }
            continue;
        }

        let reading = if trimmed.is_ascii() {
            RomajiConverter::flush(trimmed)
        } else {
            katakana_to_hiragana(trimmed)
        };

        let t0 = Instant::now();
        let cands = conv.convert(&reading, ctx.left_context(), "", &mem, 5);
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        let top = cands.first().map(|c| c.surface.as_str()).unwrap_or("");
        println!(
            "  => {top}  ({ms:.1} ms | ctx='{}')",
            ctx.tail_left_context(60)
        );
        if cands.len() > 1 {
            let alts: Vec<&str> = cands.iter().skip(1).map(|c| c.surface.as_str()).collect();
            println!("     alts: {}", alts.join(" / "));
        }
        ctx.push_committed(top);
        last_pair = Some((reading, top.to_string()));
    }
}

fn main() {
    let args: Vec<String> = env::args().collect();

    match args.get(1).map(String::as_str) {
        Some("--jime") => return jime::run(&args[2..]),
        Some("--jime-compare") => return jime::compare(&args[2..]),
        Some("--jime-validate") => return jime::validate(&args[2..]),
        _ => {}
    }

    if args.get(1).map(String::as_str) == Some("--interactive") {
        let mozc_dir = args
            .get(2)
            .map(String::as_str)
            .unwrap_or("data/external/mozc");
        let model_path = args
            .get(3)
            .map(String::as_str)
            .unwrap_or("models/zenz-v3.2-small-patched.gguf");
        run_interactive(mozc_dir, model_path);
        return;
    }

    if args.get(1).map(String::as_str) == Some("--error-analysis") {
        let ajimee_path = args
            .get(2)
            .map(String::as_str)
            .unwrap_or("data/external/ajimee_v1.json");
        let mozc_dir = args
            .get(3)
            .map(String::as_str)
            .unwrap_or("data/external/mozc");
        let model_path = args
            .get(4)
            .map(String::as_str)
            .unwrap_or("models/zenz-v3.2-small-patched.gguf");
        let cfg = Config::default();
        let branches: usize = args
            .get(5)
            .and_then(|s| s.parse().ok())
            .unwrap_or(cfg.max_branches);
        let margin: f64 = args
            .get(6)
            .and_then(|s| s.parse().ok())
            .unwrap_or(cfg.branch_margin);

        let cases = load_ajimee_json(ajimee_path);
        let (dict, conn) = load_mozc_with_conn(mozc_dir);
        let eval_port: u16 = env::var("KOTOHA_EVAL_PORT")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(18189);
        let server = ZenzServer::spawn(
            ZenzServer::default_llama_bin(),
            "bin/llama",
            model_path,
            eval_port,
            cfg.threads,
        )
        .expect("failed to start llama-server");
        let client = server.client().with_branching(branches, margin);
        let mut conv = Converter::new(dict, client);
        if let Some(m) = conn {
            conv = conv.with_connection_matrix(m);
        }
        let mem = LearningMemory::default();
        let mut exact = 0usize;
        let mut recall5 = 0usize;
        let mut misses = Vec::new();
        let mut long_latencies = Vec::new();
        let mut long_exact = 0;
        let mut edits = 0;
        let mut reference_chars = 0;
        let mut latencies = Vec::with_capacity(cases.len());

        for (idx, case) in cases.iter().enumerate() {
            let reading = katakana_to_hiragana(&case.reading);
            let t0 = Instant::now();
            let cands = conv.convert(&reading, &case.context, "", &mem, 5);
            let elapsed = t0.elapsed().as_micros();
            latencies.push(elapsed);
            let pred = cands.first().map(|c| c.surface.as_str()).unwrap_or("");
            let (ok, dist, best_ref) = best_match(pred, &case.expected);
            edits += dist;
            reference_chars += best_ref.chars().count();
            if reading.chars().count() >= 40 {
                long_latencies.push(elapsed);
                long_exact += usize::from(ok);
            }
            let in_top5 = cands
                .iter()
                .position(|c| best_match(&c.surface, &case.expected).0);
            if in_top5.is_some() {
                recall5 += 1;
            }
            if ok {
                exact += 1;
            } else {
                let top5: Vec<String> = cands
                    .iter()
                    .enumerate()
                    .map(|(i, c)| format!("{}:{}({})", i + 1, c.surface, c.score))
                    .collect();
                misses.push(format!(
                    "#{idx:03} [top5={:?}] ctx='{}' | in='{}' | exp='{}' | cands=[{}]",
                    in_top5.map(|p| p + 1),
                    case.context,
                    case.reading,
                    best_ref,
                    top5.join(", ")
                ));
            }
        }
        latencies.sort_unstable();
        println!(
            "Acc@1: {exact}/{} ({:.1}%) | Recall@5: {recall5}/{} ({:.1}%) | p50: {:.2} ms | p95: {:.2} ms\n",
            cases.len(),
            exact as f64 / cases.len() as f64 * 100.0,
            cases.len(),
            recall5 as f64 / cases.len() as f64 * 100.0,
            latencies[latencies.len() / 2] as f64 / 1000.0,
            latencies[(latencies.len() * 95 / 100).min(latencies.len() - 1)] as f64 / 1000.0,
        );
        println!(
            "CER: {:.2}%",
            edits as f64 * 100.0 / reference_chars.max(1) as f64
        );
        if !long_latencies.is_empty() {
            long_latencies.sort_unstable();
            let n = long_latencies.len();
            println!(
                "Long readings (>=40 chars): Acc@1: {long_exact}/{n} | p50: {:.2} ms | p95: {:.2} ms",
                long_latencies[n / 2] as f64 / 1000.0,
                long_latencies[n * 95 / 100] as f64 / 1000.0
            );
        }
        for m in &misses {
            println!("{m}");
        }
        return;
    }

    if args.get(1).map(String::as_str) == Some("--ajimee") {
        let ajimee_path = args
            .get(2)
            .map(String::as_str)
            .unwrap_or("data/external/ajimee_v1.json");
        let mozc_dir = args
            .get(3)
            .map(String::as_str)
            .unwrap_or("data/external/mozc");
        let model_path = args
            .get(4)
            .map(String::as_str)
            .unwrap_or("models/zenz-v3.2-xsmall-patched.gguf");

        let cases = load_ajimee_json(ajimee_path);
        println!("Loaded AJIMEE-Bench: {} items", cases.len());

        let (dict, conn) = load_mozc_with_conn(mozc_dir);

        let mut mozc_exact = Converter::new(dict.clone(), NoopReranker);
        if let Some(ref m) = conn {
            mozc_exact = mozc_exact.with_connection_matrix(Arc::clone(m));
        }

        eval_converter(
            "Mozc OSS Dict + Exact 2672x2672 Matrix (Viterbi)",
            &mozc_exact,
            &cases,
            true,
        );

        let cfg = Config::default();
        println!("Starting local llama-server for {model_path}...");
        let eval_port: u16 = env::var("KOTOHA_EVAL_PORT")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(18189);
        let server = ZenzServer::spawn(
            ZenzServer::default_llama_bin(),
            "bin/llama",
            model_path,
            eval_port,
            cfg.threads,
        )
        .expect("failed to start llama-server");
        let greedy_client = server.client().with_branching(0, 0.0);
        let mut hybrid_greedy = Converter::new(dict.clone(), greedy_client);
        if let Some(ref m) = conn {
            hybrid_greedy = hybrid_greedy.with_connection_matrix(Arc::clone(m));
        }
        eval_converter(
            "Hybrid (Greedy): Exact Mozc N-best + Zenz v3.2-small + Output Guard",
            &hybrid_greedy,
            &cases,
            true,
        );

        let branched_client = server
            .client()
            .with_branching(cfg.max_branches, cfg.branch_margin);
        let mut hybrid_branched = Converter::new(dict, branched_client);
        if let Some(m) = conn {
            hybrid_branched = hybrid_branched.with_connection_matrix(m);
        }
        eval_converter(
            &format!(
                "Hybrid (KV-Cached Neural N-Best, branches={}, margin={:.1})",
                cfg.max_branches, cfg.branch_margin
            ),
            &hybrid_branched,
            &cases,
            true,
        );
        return;
    }

    let dict_path = args
        .get(1)
        .map(String::as_str)
        .unwrap_or("data/sample_dict.tsv");
    let bench_path = args
        .get(2)
        .map(String::as_str)
        .unwrap_or("data/sample_bench.tsv");

    let dict = Dictionary::load_tsv(dict_path).expect("failed to load dictionary TSV");
    let cases = load_tsv_bench(bench_path);
    println!(
        "Loaded dict: {} readings, {} entries | bench: {} cases\n",
        dict.reading_count(),
        dict.entry_count(),
        cases.len()
    );

    let baseline = Converter::new(dict.clone(), NoopReranker);
    let contextual = Converter::new(dict, ContextHintReranker);

    eval_converter("Baseline (Viterbi only)", &baseline, &cases, false);
    eval_converter(
        "Contextual (Viterbi + ContextHintReranker)",
        &contextual,
        &cases,
        false,
    );
}
