//! JIME-Bench: a Japanese IME benchmark that measures what AJIMEE-Bench cannot.
//!
//! * 13 phenomenon categories (minimal pairs, right context, numerals, chat, business, ...)
//!   reported separately and macro-averaged, so one domain cannot hide another.
//! * A dev split for error analysis and a sealed test split for reporting. Per-item
//!   misses of the test split are only printed with `--unseal`.
//! * Severity: a miss that does not preserve the typed reading (dropped or invented
//!   text) is counted as a severe error, separately from a wrong homophone.
//! * Accuracy within the daemon's real time budget (falls back to the dictionary).
//! * Live conversion: per-keystroke drafts, their stability and latency.
//! * Learning: whether one correction carries over to new sentences without
//!   breaking unrelated conversions.
//! * Per-item results are saved so two runs can be compared with an exact McNemar test.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Write;
use std::sync::Arc;
use std::time::Instant;

use linuxime_core::zenz::json_escape;
use linuxime_core::{
    Config, ConnectionMatrix, Converter, Dictionary, LearningMemory, NeuralReranker, NoopReranker,
    ReadingAligner, ZenzServer,
};

use crate::{
    char_edit_distance, load_mozc_with_conn, parse_json_str_array_field, parse_json_str_field,
};

pub const BENCH_VERSION: &str = "1.0";

const CATEGORY_ORDER: &[&str] = &[
    "homophone_pair",
    "homophone_local",
    "short_ctx",
    "right_ctx",
    "numeral",
    "loanword_it",
    "proper_noun",
    "colloquial",
    "business",
    "technical",
    "idiom",
    "notation",
    "long",
];

#[derive(Debug, Clone)]
pub struct Item {
    pub id: String,
    pub split: String,
    pub category: String,
    pub context: String,
    pub reading: String,
    pub right: String,
    pub group: String,
    pub expected: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct LearnStep {
    pub scenario: String,
    pub split: String,
    pub kind: String,
    pub context: String,
    pub reading: String,
    pub expected: Vec<String>,
}

pub fn load_items(path: &str) -> Vec<Item> {
    let text = fs::read_to_string(path).unwrap_or_else(|e| panic!("failed to read {path}: {e}"));
    text.lines()
        .filter(|l| l.trim_start().starts_with('{'))
        .map(|obj| Item {
            id: parse_json_str_field(obj, "id").unwrap_or_default(),
            split: parse_json_str_field(obj, "split").unwrap_or_default(),
            category: parse_json_str_field(obj, "category").unwrap_or_default(),
            context: parse_json_str_field(obj, "context_text").unwrap_or_default(),
            reading: parse_json_str_field(obj, "reading").unwrap_or_default(),
            right: parse_json_str_field(obj, "right_context").unwrap_or_default(),
            group: parse_json_str_field(obj, "group").unwrap_or_default(),
            expected: parse_json_str_array_field(obj, "expected_output"),
        })
        .collect()
}

pub fn load_learning(path: &str) -> Vec<LearnStep> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .filter(|l| l.trim_start().starts_with('{'))
        .map(|obj| LearnStep {
            scenario: parse_json_str_field(obj, "scenario").unwrap_or_default(),
            split: parse_json_str_field(obj, "split").unwrap_or_default(),
            kind: parse_json_str_field(obj, "kind").unwrap_or_default(),
            context: parse_json_str_field(obj, "context_text").unwrap_or_default(),
            reading: parse_json_str_field(obj, "reading").unwrap_or_default(),
            expected: parse_json_str_array_field(obj, "expected_output"),
        })
        .collect()
}

/// Width is a user preference, not a conversion error: fold full-width ASCII and the
/// ideographic space before comparing.
pub fn fold(s: &str) -> String {
    s.chars()
        .map(|ch| match ch as u32 {
            c @ 0xFF01..=0xFF5E => char::from_u32(c - 0xFEE0).unwrap_or(ch),
            0x3000 => ' ',
            _ => ch,
        })
        .collect()
}

fn matches(pred: &str, expected: &[String]) -> bool {
    let p = fold(pred);
    expected.iter().any(|e| fold(e) == p)
}

fn closest_ref<'a>(pred: &str, expected: &'a [String]) -> (usize, &'a str) {
    let p = fold(pred);
    expected
        .iter()
        .map(|e| (char_edit_distance(&p, &fold(e)), e.as_str()))
        .min_by_key(|(d, _)| *d)
        .unwrap_or((p.chars().count(), ""))
}

// ---------------------------------------------------------------- options

#[derive(Debug, Clone)]
struct Opts {
    items: String,
    learning: String,
    mozc: String,
    model: String,
    live_model: String,
    split: String,
    cats: Option<Vec<String>>,
    limit: Option<usize>,
    branches: usize,
    margin: f64,
    neural: bool,
    live: bool,
    learn: bool,
    misses: bool,
    unseal: bool,
    out: Option<String>,
    port: u16,
    budget_ms: u128,
    live_budget_ms: u128,
    live_max_chars: usize,
}

impl Opts {
    fn parse(args: &[String]) -> Self {
        let cfg = Config::default();
        let mut o = Opts {
            items: "data/jime-bench/items.jsonl".into(),
            learning: "data/jime-bench/learning.jsonl".into(),
            mozc: "data/external/mozc".into(),
            model: "models/zenz-v3.2-small-patched.gguf".into(),
            live_model: "models/zenz-v3.2-xsmall-patched.gguf".into(),
            split: "test".into(),
            cats: None,
            limit: None,
            branches: cfg.max_branches,
            margin: cfg.branch_margin,
            neural: true,
            live: true,
            learn: true,
            misses: false,
            unseal: false,
            out: None,
            port: std::env::var("KOTOHA_EVAL_PORT")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(18189),
            budget_ms: 1500,
            live_budget_ms: 45,
            live_max_chars: 24,
        };
        let mut it = args.iter();
        while let Some(a) = it.next() {
            let mut val = || {
                it.next()
                    .cloned()
                    .unwrap_or_else(|| panic!("{a} needs a value"))
            };
            match a.as_str() {
                "--items" => o.items = val(),
                "--learning" => o.learning = val(),
                "--mozc" => o.mozc = val(),
                "--model" => o.model = val(),
                "--live-model" => o.live_model = val(),
                "--split" => o.split = val(),
                "--cat" => o.cats = Some(val().split(',').map(str::to_string).collect()),
                "--limit" => o.limit = val().parse().ok(),
                "--branches" => o.branches = val().parse().expect("--branches N"),
                "--margin" => o.margin = val().parse().expect("--margin F"),
                "--port" => o.port = val().parse().expect("--port N"),
                "--budget-ms" => o.budget_ms = val().parse().expect("--budget-ms N"),
                "--out" => o.out = Some(val()),
                "--no-neural" => o.neural = false,
                "--no-live" => o.live = false,
                "--no-learning" => o.learn = false,
                "--quick" => {
                    o.live = false;
                    o.learn = false;
                }
                "--misses" => o.misses = true,
                "--unseal" => o.unseal = true,
                other => panic!("unknown JIME-Bench option: {other}"),
            }
        }
        assert!(
            matches!(o.split.as_str(), "dev" | "test" | "all"),
            "--split must be dev, test or all"
        );
        o
    }

    fn in_split(&self, split: &str) -> bool {
        self.split == "all" || self.split == split
    }

    fn may_show(&self, split: &str) -> bool {
        split == "dev" || self.unseal
    }
}

// ---------------------------------------------------------------- results

#[derive(Debug, Clone)]
struct ItemResult {
    id: String,
    split: String,
    category: String,
    group: String,
    ok: bool,
    rank: Option<usize>,
    top: Vec<String>,
    edits: usize,
    ref_chars: usize,
    latency_us: u128,
    mozc_ok: bool,
    mozc_top: String,
    severe: bool,
}

#[derive(Default, Clone)]
struct Agg {
    n: usize,
    ok: usize,
    top5: usize,
    rr: f64,
    edits: usize,
    ref_chars: usize,
    severe: usize,
    mozc_ok: usize,
    budget_ok: usize,
}

impl Agg {
    fn add(&mut self, r: &ItemResult, budget_us: u128) {
        self.n += 1;
        self.ok += usize::from(r.ok);
        if let Some(k) = r.rank {
            self.top5 += 1;
            self.rr += 1.0 / k as f64;
        }
        self.edits += r.edits;
        self.ref_chars += r.ref_chars;
        self.severe += usize::from(r.severe);
        self.mozc_ok += usize::from(r.mozc_ok);
        let in_budget = if r.latency_us <= budget_us {
            r.ok
        } else {
            r.mozc_ok
        };
        self.budget_ok += usize::from(in_budget);
    }
    fn pct(&self, x: usize) -> f64 {
        x as f64 * 100.0 / self.n.max(1) as f64
    }
}

fn wilson(ok: usize, n: usize) -> (f64, f64) {
    if n == 0 {
        return (0.0, 0.0);
    }
    let z = 1.96f64;
    let n_f = n as f64;
    let p = ok as f64 / n_f;
    let denom = 1.0 + z * z / n_f;
    let center = (p + z * z / (2.0 * n_f)) / denom;
    let half = z * (p * (1.0 - p) / n_f + z * z / (4.0 * n_f * n_f)).sqrt() / denom;
    ((center - half) * 100.0, (center + half) * 100.0)
}

fn percentile(sorted: &[u128], q: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() as f64 - 1.0) * q).round() as usize;
    sorted[idx.min(sorted.len() - 1)] as f64 / 1000.0
}

/// A miss is severe when the prediction preserves the typed reading worse than the
/// reference does: text was dropped, invented, or converted to a different sound.
fn is_severe(aligner: &ReadingAligner<'_>, pred: &str, expected: &[String]) -> bool {
    if pred.trim().is_empty() {
        return true;
    }
    let ref_un = expected
        .iter()
        .filter_map(|e| aligner.align(e))
        .map(|a| a.unaligned_chars)
        .min();
    match (aligner.align(pred).map(|a| a.unaligned_chars), ref_un) {
        (Some(p), Some(r)) => p > r,
        (None, Some(_)) => true,
        _ => false,
    }
}

fn eval_static<R: NeuralReranker>(
    conv: &Converter<R>,
    mozc: &Converter<NoopReranker>,
    items: &[&Item],
    neural: bool,
) -> Vec<ItemResult> {
    let mem = LearningMemory::default();
    let mut out = Vec::with_capacity(items.len());
    let t_all = Instant::now();
    for (i, item) in items.iter().enumerate() {
        let mozc_cands = mozc.convert(&item.reading, &item.context, &item.right, &mem, 5);
        let mozc_top = mozc_cands
            .first()
            .map(|c| c.surface.clone())
            .unwrap_or_default();
        let (cands, latency_us) = if neural {
            let t0 = Instant::now();
            let c = conv.convert(&item.reading, &item.context, &item.right, &mem, 5);
            (c, t0.elapsed().as_micros())
        } else {
            let t0 = Instant::now();
            let c = mozc_cands.clone();
            (c, t0.elapsed().as_micros())
        };
        let top: Vec<String> = cands.iter().map(|c| c.surface.clone()).collect();
        let pred = top.first().cloned().unwrap_or_default();
        let ok = matches(&pred, &item.expected);
        let rank = top
            .iter()
            .position(|s| matches(s, &item.expected))
            .map(|p| p + 1);
        let (edits, best_ref) = closest_ref(&pred, &item.expected);
        let severe = !ok && {
            let aligner = ReadingAligner::new(&conv.dict, conv.conn.as_deref(), &item.reading);
            is_severe(&aligner, &pred, &item.expected)
        };
        out.push(ItemResult {
            id: item.id.clone(),
            split: item.split.clone(),
            category: item.category.clone(),
            group: item.group.clone(),
            ok,
            rank,
            top,
            edits,
            ref_chars: best_ref.chars().count(),
            latency_us,
            mozc_ok: matches(&mozc_top, &item.expected),
            mozc_top,
            severe,
        });
        if (i + 1) % 50 == 0 {
            eprintln!(
                "  [{}/{}] {:.1}s",
                i + 1,
                items.len(),
                t_all.elapsed().as_secs_f64()
            );
        }
    }
    out
}

fn report_static(opts: &Opts, items: &[&Item], results: &[ItemResult], neural: bool) -> String {
    let budget_us = opts.budget_ms * 1000;
    let mut by_cat: BTreeMap<usize, (String, Agg)> = BTreeMap::new();
    let mut total = Agg::default();
    for r in results {
        let order = CATEGORY_ORDER
            .iter()
            .position(|c| *c == r.category)
            .unwrap_or(CATEGORY_ORDER.len());
        by_cat
            .entry(order)
            .or_insert_with(|| (r.category.clone(), Agg::default()))
            .1
            .add(r, budget_us);
        total.add(r, budget_us);
    }

    let mut s = String::new();
    let splits = if opts.split == "all" {
        "dev+test"
    } else {
        opts.split.as_str()
    };
    s.push_str(&format!(
        "JIME-Bench v{BENCH_VERSION} | split: {splits} | {} items | engine: {}\n",
        results.len(),
        if neural {
            format!(
                "Kotoha hybrid (branches={}, margin={})",
                opts.branches, opts.margin
            )
        } else {
            "Mozc dictionary + Viterbi only".to_string()
        }
    ));
    s.push_str(&format!(
        "{:<16} {:>4} {:>7} {:>7} {:>6} {:>6} {:>7} {:>7}\n",
        "category", "n", "Acc@1", "Top5", "MRR", "CER", "severe", "Mozc@1"
    ));
    let mut macro_sum = 0.0;
    let mut macro_n = 0usize;
    for (cat, a) in by_cat.values() {
        let acc = a.pct(a.ok);
        macro_sum += acc;
        macro_n += 1;
        s.push_str(&format!(
            "{:<16} {:>4} {:>6.1}% {:>6.1}% {:>6.3} {:>5.2}% {:>7} {:>6.1}%\n",
            cat,
            a.n,
            acc,
            a.pct(a.top5),
            a.rr / a.n.max(1) as f64,
            a.edits as f64 * 100.0 / a.ref_chars.max(1) as f64,
            a.severe,
            a.pct(a.mozc_ok)
        ));
    }
    let (lo, hi) = wilson(total.ok, total.n);
    let jime_score = macro_sum / macro_n.max(1) as f64;
    s.push_str(&format!(
        "{:<16} {:>4} {:>6.1}% {:>6.1}% {:>6.3} {:>5.2}% {:>7} {:>6.1}%\n",
        "micro",
        total.n,
        total.pct(total.ok),
        total.pct(total.top5),
        total.rr / total.n.max(1) as f64,
        total.edits as f64 * 100.0 / total.ref_chars.max(1) as f64,
        total.severe,
        total.pct(total.mozc_ok)
    ));
    s.push('\n');
    s.push_str(&format!(
        "JIME score (macro Acc@1 over {macro_n} categories): {jime_score:.1}%\n"
    ));
    s.push_str(&format!(
        "Micro Acc@1: {}/{} = {:.1}%  (95% CI {lo:.1}–{hi:.1}%)\n",
        total.ok,
        total.n,
        total.pct(total.ok)
    ));

    // Minimal pairs: a group counts only if every member is right.
    let mut groups: HashMap<&str, (usize, usize)> = HashMap::new();
    for r in results.iter().filter(|r| !r.group.is_empty()) {
        let e = groups.entry(r.group.as_str()).or_default();
        e.0 += 1;
        e.1 += usize::from(r.ok);
    }
    let pairs_ok = groups.values().filter(|(n, ok)| n == ok).count();
    // A group where every member got the same surface means the context was ignored.
    let mut ctx_blind = 0usize;
    let mut tops: HashMap<&str, Vec<&str>> = HashMap::new();
    for r in results.iter().filter(|r| !r.group.is_empty()) {
        tops.entry(r.group.as_str())
            .or_default()
            .push(r.top.first().map(String::as_str).unwrap_or(""));
    }
    for v in tops.values() {
        if v.len() > 1 && v.iter().all(|t| *t == v[0]) {
            ctx_blind += 1;
        }
    }
    s.push_str(&format!(
        "Context pairs: {pairs_ok}/{} groups fully correct ({:.1}%), {ctx_blind} groups gave one answer to every context\n",
        groups.len(),
        pairs_ok as f64 * 100.0 / groups.len().max(1) as f64
    ));
    s.push_str(&format!(
        "Severe errors (reading not preserved): {} ({:.1}% of items, {:.1}% of misses)\n",
        total.severe,
        total.pct(total.severe),
        total.severe as f64 * 100.0 / (total.n - total.ok).max(1) as f64
    ));
    if neural {
        let mut lat: Vec<u128> = results.iter().map(|r| r.latency_us).collect();
        lat.sort_unstable();
        let over = results.iter().filter(|r| r.latency_us > budget_us).count();
        s.push_str(&format!(
            "Within {} ms budget (dictionary fallback when slower): {:.1}% Acc@1, {over} items over budget\n",
            opts.budget_ms,
            total.pct(total.budget_ok)
        ));
        s.push_str(&format!(
            "Latency: p50 {:.1} ms | p95 {:.1} ms | p99 {:.1} ms | max {:.1} ms\n",
            percentile(&lat, 0.50),
            percentile(&lat, 0.95),
            percentile(&lat, 0.99),
            percentile(&lat, 1.0)
        ));
    }

    if opts.misses {
        let by_id: HashMap<&str, &&Item> = items.iter().map(|i| (i.id.as_str(), i)).collect();
        let mut hidden = 0usize;
        s.push_str("\nMisses:\n");
        for r in results.iter().filter(|r| !r.ok) {
            if !opts.may_show(&r.split) {
                hidden += 1;
                continue;
            }
            let item = by_id[r.id.as_str()];
            s.push_str(&format!(
                "{} [{}{}{}] ctx='{}' in='{}'{} exp='{}' got='{}' top5={}\n",
                r.id,
                r.category,
                if r.severe { ", SEVERE" } else { "" },
                r.rank.map(|k| format!(", rank {k}")).unwrap_or_default(),
                item.context,
                item.reading,
                if item.right.is_empty() {
                    String::new()
                } else {
                    format!(" right='{}'", item.right)
                },
                item.expected[0],
                r.top.first().map(String::as_str).unwrap_or(""),
                r.top.join(" / ")
            ));
        }
        if hidden > 0 {
            s.push_str(&format!(
                "({hidden} test-split misses hidden; the test split is sealed. Use --unseal only for final reporting.)\n"
            ));
        }
    }
    s
}

// ---------------------------------------------------------------- live conversion

#[derive(Default)]
struct LiveStats {
    items: usize,
    final_ok: usize,
    steps: usize,
    erased: usize,
    final_chars: usize,
    over_budget: usize,
    latencies: Vec<u128>,
    flips: usize,
}

fn lcp_chars(a: &str, b: &str) -> usize {
    a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count()
}

fn eval_live<R: NeuralReranker>(
    conv: &Converter<R>,
    items: &[&Item],
    max_chars: usize,
    budget_ms: u128,
) -> LiveStats {
    let mem = LearningMemory::default();
    let mut st = LiveStats::default();
    for item in items
        .iter()
        .filter(|i| i.reading.chars().count() <= max_chars && i.category != "long")
    {
        st.items += 1;
        let chars: Vec<char> = item.reading.chars().collect();
        let mut prev = String::new();
        let mut last = String::new();
        for k in 1..=chars.len() {
            let prefix: String = chars[..k].iter().collect();
            let t0 = Instant::now();
            let draft = conv
                .live_draft(&prefix, &item.context, &mem)
                .unwrap_or(prefix);
            let us = t0.elapsed().as_micros();
            st.latencies.push(us);
            st.steps += 1;
            if us > budget_ms * 1000 {
                st.over_budget += 1;
            }
            let keep = lcp_chars(&prev, &draft);
            let erased = prev.chars().count() - keep;
            st.erased += erased;
            // A "flip" rewrites more than the trailing two characters of what was shown.
            if erased > 2 {
                st.flips += 1;
            }
            prev = draft.clone();
            last = draft;
        }
        st.final_chars += last.chars().count();
        st.final_ok += usize::from(matches(&last, &item.expected));
    }
    st.latencies.sort_unstable();
    st
}

fn report_live(st: &LiveStats, budget_ms: u128) -> String {
    format!(
        "Live conversion ({} inputs, {} keystrokes):\n  final draft Acc@1 {:.1}% | erased {:.1} chars per 100 shown | flips (>2 chars rewritten) {:.1} per 100 keys\n  per-key latency p50 {:.1} ms | p95 {:.1} ms | over {budget_ms} ms budget: {:.1}% of keys\n",
        st.items,
        st.steps,
        st.final_ok as f64 * 100.0 / st.items.max(1) as f64,
        st.erased as f64 * 100.0 / st.final_chars.max(1) as f64,
        st.flips as f64 * 100.0 / st.steps.max(1) as f64,
        percentile(&st.latencies, 0.50),
        percentile(&st.latencies, 0.95),
        st.over_budget as f64 * 100.0 / st.steps.max(1) as f64,
    )
}

// ---------------------------------------------------------------- learning

#[derive(Default)]
struct LearnStats {
    scenarios: usize,
    corrected: usize,
    recall: usize,
    adapt_n: usize,
    adapt_pre: usize,
    adapt_post: usize,
    guard_n: usize,
    guard_pre: usize,
    guard_kept: usize,
    guard_broken: Vec<String>,
    adapt_cum: usize,
    guard_cum_kept: usize,
    trace: Vec<String>,
}

fn top1<R: NeuralReranker>(
    conv: &Converter<R>,
    mem: &LearningMemory,
    ctx: &str,
    reading: &str,
) -> String {
    conv.convert(reading, ctx, "", mem, 5)
        .into_iter()
        .next()
        .map(|c| c.surface)
        .unwrap_or_default()
}

fn teach<R: NeuralReranker>(
    conv: &Converter<R>,
    mem: &mut LearningMemory,
    step: &LearnStep,
) -> bool {
    let target = &step.expected[0];
    let got = top1(conv, mem, &step.context, &step.reading);
    if matches(&got, &step.expected) {
        mem.record_commit(&step.reading, target);
        false
    } else {
        mem.record_correction(&step.reading, &got, target);
        true
    }
}

fn eval_learning<R: NeuralReranker>(
    conv: &Converter<R>,
    steps: &[&LearnStep],
    show: &dyn Fn(&str) -> bool,
) -> LearnStats {
    let mut st = LearnStats::default();
    let mut order: Vec<&str> = Vec::new();
    for s in steps {
        if !order.contains(&s.scenario.as_str()) {
            order.push(&s.scenario);
        }
    }
    let empty = LearningMemory::default();
    let mut pre_ok: HashMap<(String, String), bool> = HashMap::new();
    for sid in &order {
        let sc: Vec<&&LearnStep> = steps.iter().filter(|s| s.scenario == *sid).collect();
        let Some(teach_step) = sc.iter().find(|s| s.kind == "teach") else {
            continue;
        };
        st.scenarios += 1;
        let probes: Vec<&&&LearnStep> = sc.iter().filter(|s| s.kind != "teach").collect();
        for p in &probes {
            let ok = matches(&top1(conv, &empty, &p.context, &p.reading), &p.expected);
            pre_ok.insert((p.scenario.clone(), p.reading.clone()), ok);
        }
        let mut mem = LearningMemory::default();
        let before_teach = top1(conv, &mem, &teach_step.context, &teach_step.reading);
        st.corrected += usize::from(teach(conv, &mut mem, teach_step));
        let recalled = top1(conv, &mem, &teach_step.context, &teach_step.reading);
        st.recall += usize::from(matches(&recalled, &teach_step.expected));
        if show(sid) {
            st.trace.push(format!(
                "{sid} teach '{}' : '{before_teach}' => '{}' (recalled '{recalled}')",
                teach_step.reading, teach_step.expected[0]
            ));
        }
        for p in &probes {
            let got = top1(conv, &mem, &p.context, &p.reading);
            let ok = matches(&got, &p.expected);
            let was = pre_ok[&(p.scenario.clone(), p.reading.clone())];
            if show(sid) {
                st.trace.push(format!(
                    "{sid}   {} '{}' -> '{got}' [{}{}]",
                    p.kind,
                    p.reading,
                    if was { "ok" } else { "ng" },
                    if ok { "→ok" } else { "→ng" }
                ));
            }
            if p.kind == "adapt" {
                st.adapt_n += 1;
                st.adapt_pre += usize::from(was);
                st.adapt_post += usize::from(ok);
            } else {
                st.guard_n += 1;
                st.guard_pre += usize::from(was);
                if was && ok {
                    st.guard_kept += 1;
                } else if was && show(&p.scenario) {
                    st.guard_broken.push(format!(
                        "{} '{}' -> '{}' (was '{}')",
                        p.scenario, p.reading, got, p.expected[0]
                    ));
                }
            }
        }
    }

    // Cumulative: every correction of the split in one memory, then every probe.
    let mut mem = LearningMemory::default();
    for s in steps.iter().filter(|s| s.kind == "teach") {
        teach(conv, &mut mem, s);
    }
    for p in steps.iter().filter(|s| s.kind != "teach") {
        let ok = matches(&top1(conv, &mem, &p.context, &p.reading), &p.expected);
        if p.kind == "adapt" {
            st.adapt_cum += usize::from(ok);
        } else if pre_ok[&(p.scenario.clone(), p.reading.clone())] && ok {
            st.guard_cum_kept += 1;
        }
    }
    st
}

fn report_learning(st: &LearnStats, verbose: bool) -> String {
    let pct = |a: usize, b: usize| a as f64 * 100.0 / b.max(1) as f64;
    let adapt = pct(st.adapt_post, st.adapt_n);
    let keep = pct(st.guard_kept, st.guard_pre);
    let f = if adapt + keep > 0.0 {
        2.0 * adapt * keep / (adapt + keep)
    } else {
        0.0
    };
    let mut s = format!(
        "Learning ({} scenarios, {} needed a correction):\n  same input recalled: {}/{}\n  carry-over to new sentences: {:.1}% after (was {:.1}% before)\n  unrelated inputs kept correct: {}/{} ({keep:.1}%)\n  learning score (harmonic mean of carry-over and kept): {f:.1}\n  all corrections at once: carry-over {:.1}%, kept {:.1}%\n",
        st.scenarios,
        st.corrected,
        st.recall,
        st.scenarios,
        adapt,
        pct(st.adapt_pre, st.adapt_n),
        st.guard_kept,
        st.guard_pre,
        pct(st.adapt_cum, st.adapt_n),
        pct(st.guard_cum_kept, st.guard_pre),
    );
    for b in &st.guard_broken {
        s.push_str(&format!("  broken: {b}\n"));
    }
    if verbose {
        for t in &st.trace {
            s.push_str(&format!("  {t}\n"));
        }
    }
    s
}

// ---------------------------------------------------------------- saving & comparing

fn write_results(path: &str, opts: &Opts, results: &[ItemResult], summary: &str) {
    let mut f = fs::File::create(path).unwrap_or_else(|e| panic!("cannot write {path}: {e}"));
    let _ = writeln!(
        f,
        "{{\"meta\":true,\"bench\":\"JIME-Bench\",\"version\":\"{BENCH_VERSION}\",\"split\":\"{}\",\"model\":\"{}\",\"branches\":{},\"margin\":{},\"neural\":{},\"summary\":\"{}\"}}",
        opts.split,
        json_escape(&opts.model),
        opts.branches,
        opts.margin,
        opts.neural,
        json_escape(summary)
    );
    for r in results {
        let top: Vec<String> = r
            .top
            .iter()
            .map(|t| format!("\"{}\"", json_escape(t)))
            .collect();
        let _ = writeln!(
            f,
            "{{\"id\":\"{}\",\"split\":\"{}\",\"category\":\"{}\",\"ok\":{},\"rank\":{},\"severe\":{},\"latency_ms\":{:.2},\"mozc_ok\":{},\"mozc_top\":\"{}\",\"top\":[{}]}}",
            r.id,
            r.split,
            r.category,
            r.ok,
            r.rank.unwrap_or(0),
            r.severe,
            r.latency_us as f64 / 1000.0,
            r.mozc_ok,
            json_escape(&r.mozc_top),
            top.join(",")
        );
    }
}

fn read_results(path: &str) -> BTreeMap<String, (String, String, bool, String)> {
    let text = fs::read_to_string(path).unwrap_or_else(|e| panic!("failed to read {path}: {e}"));
    text.lines()
        .filter(|l| l.starts_with("{\"id\""))
        .filter_map(|l| {
            let id = parse_json_str_field(l, "id")?;
            let split = parse_json_str_field(l, "split")?;
            let cat = parse_json_str_field(l, "category")?;
            let ok = l.contains("\"ok\":true");
            let top = parse_json_str_array_field(l, "top")
                .into_iter()
                .next()
                .unwrap_or_default();
            Some((id, (split, cat, ok, top)))
        })
        .collect()
}

/// Exact two-sided McNemar test on discordant pairs.
fn mcnemar_p(b: usize, c: usize) -> f64 {
    let n = b + c;
    if n == 0 {
        return 1.0;
    }
    let k = b.min(c);
    let ln_half_n = -(n as f64) * std::f64::consts::LN_2;
    let mut ln_choose = 0.0f64; // ln C(n, 0)
    let mut tail = 0.0f64;
    for i in 0..=k {
        if i > 0 {
            ln_choose += ((n - i + 1) as f64).ln() - (i as f64).ln();
        }
        tail += (ln_choose + ln_half_n).exp();
    }
    (2.0 * tail).min(1.0)
}

pub fn compare(args: &[String]) {
    let unseal = args.iter().any(|a| a == "--unseal");
    let files: Vec<&String> = args.iter().filter(|a| !a.starts_with("--")).collect();
    assert!(
        files.len() == 2,
        "usage: --jime-compare BEFORE.jsonl AFTER.jsonl [--unseal]"
    );
    let a = read_results(files[0]);
    let b = read_results(files[1]);
    for split in ["dev", "test"] {
        let ids: Vec<&String> = a
            .iter()
            .filter(|(id, v)| v.0 == split && b.contains_key(*id))
            .map(|(id, _)| id)
            .collect();
        if ids.is_empty() {
            continue;
        }
        let (mut a_ok, mut b_ok, mut gained, mut lost) = (0usize, 0usize, Vec::new(), Vec::new());
        for id in &ids {
            let (x, y) = (&a[*id], &b[*id]);
            a_ok += usize::from(x.2);
            b_ok += usize::from(y.2);
            match (x.2, y.2) {
                (false, true) => gained.push((*id, x, y)),
                (true, false) => lost.push((*id, x, y)),
                _ => {}
            }
        }
        let n = ids.len();
        println!(
            "[{split}] {n} items: {a_ok} -> {b_ok} correct ({:.1}% -> {:.1}%), +{} / -{}, McNemar exact p = {:.4}",
            a_ok as f64 * 100.0 / n as f64,
            b_ok as f64 * 100.0 / n as f64,
            gained.len(),
            lost.len(),
            mcnemar_p(gained.len(), lost.len())
        );
        if split == "dev" || unseal {
            for (id, x, y) in &gained {
                println!("  + {id} [{}] '{}' -> '{}'", x.1, x.3, y.3);
            }
            for (id, x, y) in &lost {
                println!("  - {id} [{}] '{}' -> '{}'", x.1, x.3, y.3);
            }
        }
    }
}

// ---------------------------------------------------------------- data validation

/// Check that every reference answer is reachable from its reading with the Mozc
/// lattice. Items listed here deserve a human look (wrong reading, typo in answer)
/// unless the answer legitimately uses digits, Latin letters or out-of-dictionary words.
pub fn validate(args: &[String]) {
    let opts = Opts::parse(args);
    let items = load_items(&opts.items);
    let (dict, conn): (Dictionary, Option<Arc<ConnectionMatrix>>) = load_mozc_with_conn(&opts.mozc);
    let mut flagged = 0;
    for item in &items {
        let aligner = ReadingAligner::new(&dict, conn.as_deref(), &item.reading);
        let best = item
            .expected
            .iter()
            .map(|e| (aligner.align(e).map(|a| a.unaligned_chars), e))
            .min_by_key(|(u, _)| u.unwrap_or(usize::MAX));
        if let Some((u, e)) = best
            && u != Some(0)
        {
            flagged += 1;
            println!(
                "{} [{}] unaligned={} in='{}' best='{}'",
                item.id,
                item.category,
                u.map(|x| x.to_string()).unwrap_or_else(|| "-".into()),
                item.reading,
                e
            );
        }
    }
    println!(
        "\n{flagged}/{} items have no fully aligned reference",
        items.len()
    );
}

// ---------------------------------------------------------------- entry point

pub fn run(args: &[String]) {
    let opts = Opts::parse(args);
    let all_items = load_items(&opts.items);
    assert!(!all_items.is_empty(), "no items in {}", opts.items);
    let mut items: Vec<&Item> = all_items
        .iter()
        .filter(|i| opts.in_split(&i.split))
        .filter(|i| opts.cats.as_ref().is_none_or(|c| c.contains(&i.category)))
        .collect();
    if let Some(n) = opts.limit {
        items.truncate(n);
    }
    let steps_all = load_learning(&opts.learning);
    let steps: Vec<&LearnStep> = steps_all
        .iter()
        .filter(|s| opts.in_split(&s.split))
        .collect();

    let (dict, conn) = load_mozc_with_conn(&opts.mozc);
    let mut mozc = Converter::new(dict.clone(), NoopReranker);
    if let Some(m) = &conn {
        mozc = mozc.with_connection_matrix(Arc::clone(m));
    }

    let mut report = String::new();
    let results;
    if opts.neural {
        let cfg = Config::default();
        eprintln!("Starting llama-server for {} ...", opts.model);
        let server = ZenzServer::spawn(
            ZenzServer::default_llama_bin(),
            "bin/llama",
            &opts.model,
            opts.port,
            cfg.threads,
        )
        .expect("failed to start llama-server");
        let client = server.client().with_branching(opts.branches, opts.margin);
        let mut conv = Converter::new(dict.clone(), client);
        if let Some(m) = &conn {
            conv = conv.with_connection_matrix(Arc::clone(m));
        }
        eprintln!("Static conversion: {} items", items.len());
        results = eval_static(&conv, &mozc, &items, true);
        report.push_str(&report_static(&opts, &items, &results, true));

        if opts.learn && !steps.is_empty() {
            eprintln!("Learning scenarios ...");
            let unseal = opts.unseal;
            let split_of: HashMap<&str, &str> = steps
                .iter()
                .map(|s| (s.scenario.as_str(), s.split.as_str()))
                .collect();
            let show = |sid: &str| unseal || split_of.get(sid) == Some(&"dev");
            let st = eval_learning(&conv, &steps, &show);
            report.push('\n');
            report.push_str(&report_learning(&st, opts.misses));
        }

        if opts.live {
            eprintln!(
                "Starting llama-server for live drafts {} ...",
                opts.live_model
            );
            let live_server = ZenzServer::spawn(
                ZenzServer::default_llama_bin(),
                "bin/llama",
                &opts.live_model,
                opts.port + 1,
                cfg.threads,
            )
            .expect("failed to start live llama-server");
            let mut live_conv = Converter::new(dict, live_server.client());
            if let Some(m) = &conn {
                live_conv = live_conv.with_connection_matrix(Arc::clone(m));
            }
            eprintln!("Live conversion ...");
            let st = eval_live(&live_conv, &items, opts.live_max_chars, opts.live_budget_ms);
            report.push('\n');
            report.push_str(&report_live(&st, opts.live_budget_ms));
        }
    } else {
        results = eval_static(&mozc, &mozc, &items, false);
        report.push_str(&report_static(&opts, &items, &results, false));
    }

    println!("{report}");
    if let Some(path) = &opts.out {
        let summary: String = report
            .lines()
            .take_while(|l| !l.starts_with("Misses:"))
            .collect::<Vec<_>>()
            .join("\n");
        write_results(path, &opts, &results, &summary);
        eprintln!("Saved per-item results to {path}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds_width_only() {
        assert_eq!(fold("３，５００円？"), "3,500円?");
        assert!(matches("３人", &["3人".to_string()]));
        assert!(!matches("三人", &["3人".to_string()]));
    }

    #[test]
    fn mcnemar_is_symmetric_and_bounded() {
        assert_eq!(mcnemar_p(0, 0), 1.0);
        assert!((mcnemar_p(3, 7) - mcnemar_p(7, 3)).abs() < 1e-12);
        // 0 vs 10 discordant: p = 2 * 0.5^10
        assert!((mcnemar_p(0, 10) - 2.0 * 0.5f64.powi(10)).abs() < 1e-12);
        assert!(mcnemar_p(5, 5) >= 0.99);
    }

    #[test]
    fn wilson_interval_contains_estimate() {
        let (lo, hi) = wilson(90, 100);
        assert!(lo < 90.0 && hi > 90.0 && lo > 80.0 && hi < 96.0);
    }
}
