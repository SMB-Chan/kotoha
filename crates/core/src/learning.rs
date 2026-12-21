//! Personalization and correction-history memory inspired by `nagamochi-v1`.
//!
//! Tracks raw commit counts, recency, explicit post-commit corrections,
//! word-level correction transfer to longer sentences, and TSV persistence.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io;
use std::path::Path;

/// A user correction observed after committing a candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorrectionEvent {
    pub reading: String,
    pub rejected: String,
    pub accepted: String,
    pub tick: u64,
}

#[derive(Debug, Default, Clone)]
struct SurfaceStats {
    commits: u32,
    rejections: u32,
    last_tick: u64,
}

/// Tracks commit frequency, recency, and explicit correction history.
#[derive(Debug, Clone)]
pub struct LearningMemory {
    tick: u64,
    stats: HashMap<String, HashMap<String, SurfaceStats>>,
    corrections: VecDeque<CorrectionEvent>,
    max_corrections: usize,
}

impl Default for LearningMemory {
    fn default() -> Self {
        Self::new(64)
    }
}

impl LearningMemory {
    pub fn new(max_corrections: usize) -> Self {
        Self {
            tick: 0,
            stats: HashMap::new(),
            corrections: VecDeque::new(),
            max_corrections,
        }
    }

    /// Record a normal committed conversion.
    pub fn record_commit(&mut self, reading: &str, surface: &str) {
        self.tick += 1;
        let entry = self
            .stats
            .entry(reading.to_string())
            .or_default()
            .entry(surface.to_string())
            .or_default();
        entry.commits += 1;
        entry.last_tick = self.tick;
    }

    /// Record an explicit post-commit correction (e.g., user deleted `rejected` and picked `accepted`).
    pub fn record_correction(&mut self, reading: &str, rejected: &str, accepted: &str) {
        self.tick += 1;
        {
            let map = self.stats.entry(reading.to_string()).or_default();
            let rej = map.entry(rejected.to_string()).or_default();
            rej.rejections += 1;
            rej.last_tick = self.tick;

            let acc = map.entry(accepted.to_string()).or_default();
            acc.commits += 2;
            acc.last_tick = self.tick;
        }

        if rejected != accepted {
            self.corrections.push_back(CorrectionEvent {
                reading: reading.to_string(),
                rejected: rejected.to_string(),
                accepted: accepted.to_string(),
                tick: self.tick,
            });
            while self.corrections.len() > self.max_corrections {
                self.corrections.pop_front();
            }
        }
    }

    /// Return a cost adjustment (negative = boost, positive = penalty).
    pub fn cost_adjustment(&self, reading: &str, surface: &str) -> i32 {
        let Some(map) = self.stats.get(reading) else {
            return 0;
        };
        let Some(st) = map.get(surface) else {
            return 0;
        };

        let age = self.tick.saturating_sub(st.last_tick);
        let recency_bonus = if age <= 5 {
            350
        } else if age <= 20 {
            180
        } else {
            50
        };
        let commit_bonus = (st.commits.min(10) as i32) * 140;
        let reject_penalty = (st.rejections.min(10) as i32) * 500;

        reject_penalty - (commit_bonus + recency_bonus)
    }

    /// Recent correction events formatted for neural prompt injection (RAG-style).
    pub fn recent_corrections(&self, limit: usize) -> Vec<&CorrectionEvent> {
        self.corrections.iter().rev().take(limit).collect()
    }

    /// Number of stored correction events.
    pub fn correction_count(&self) -> usize {
        self.corrections.len()
    }

    /// Total commit-history entries tracked.
    pub fn stat_reading_count(&self) -> usize {
        self.stats.len()
    }

    /// Remove matching correction events `(reading, accepted)` from history and reset stats for them.
    pub fn remove_correction(&mut self, reading: &str, accepted: &str) -> bool {
        let before = self.corrections.len();
        self.corrections
            .retain(|ev| !(ev.reading == reading && ev.accepted == accepted));
        if let Some(map) = self.stats.get_mut(reading) {
            map.remove(accepted);
            if map.is_empty() {
                self.stats.remove(reading);
            }
        }
        self.corrections.len() != before
    }

    /// Clear all learned statistics and correction events.
    pub fn clear(&mut self) {
        self.tick = 0;
        self.stats.clear();
        self.corrections.clear();
    }

    /// Predictive completions from user commit history matching `reading_prefix`
    /// (excluding exact matches), ranked by frequency + recency.
    pub fn predict_completions(&self, reading_prefix: &str, limit: usize) -> Vec<String> {
        self.predict_entries(reading_prefix, limit)
            .into_iter()
            .map(|(_, surface)| surface)
            .collect()
    }

    /// Like [`Self::predict_completions`], but also returns each completion's full reading
    /// as `(reading, surface)`.
    pub fn predict_entries(&self, reading_prefix: &str, limit: usize) -> Vec<(String, String)> {
        if reading_prefix.chars().count() < 2 || limit == 0 {
            return Vec::new();
        }
        let mut hits: Vec<(i32, &str, &str)> = Vec::new();
        for (reading, map) in &self.stats {
            if reading.len() > reading_prefix.len() && reading.starts_with(reading_prefix) {
                for (surface, st) in map {
                    if st.commits > st.rejections {
                        let score = (st.commits as i32) * 100 + (st.last_tick.min(1000) as i32)
                            - (st.rejections as i32) * 200;
                        hits.push((score, reading.as_str(), surface.as_str()));
                    }
                }
            }
        }
        hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.2.cmp(b.2)));
        let mut out: Vec<(String, String)> = Vec::new();
        for (_, reading, surface) in hits {
            if !out.iter().any(|(_, s)| s == surface) {
                out.push((reading.to_string(), surface.to_string()));
                if out.len() >= limit {
                    break;
                }
            }
        }
        out
    }

    /// Transfer word-level corrections (`nagamochi-v1`-inspired) to longer brand-new sentences:
    /// 1. Direct word correction: `(reading="せんこう", rejected="先行", accepted="専攻")` applies
    ///    whenever `reading` contains `"せんこう"` and `surface` contains `"先行"`.
    /// 2. Sentence correction sub-span transfer: `(rejected="今日は箸を渡る", accepted="今日は橋を渡る")`
    ///    extracts the minimal differing span (including an adjacent grammatical anchor for single-char
    ///    diffs, e.g. `"箸を" -> "橋を"`), requires reading bigram overlap, and transfers it only at
    ///    safe kanji boundaries (so `"日本" -> "二本"` never corrupts `"日本語"`, and `"箸を" -> "橋を"`
    ///    never corrupts `"お箸で食べる"` or `"菜箸を"`).
    pub fn apply_word_corrections(&self, reading: &str, surface: &str) -> Option<String> {
        self.apply_word_corrections_with_probe(reading, surface)
            .map(|(adapted, _)| adapted)
    }

    /// Like [`Self::apply_word_corrections`], but also returns a probe: the adapted surface
    /// with every learned word the language model cannot judge (Latin letters, digits) written
    /// as its reading in katakana. A caller can score the probe in context to check that the
    /// rewrite still reads as a sentence (`そのことは知っている` must not become
    /// `そのKotoha知っている` because `ことは` was learned as `Kotoha`).
    pub fn apply_word_corrections_with_probe(
        &self,
        reading: &str,
        surface: &str,
    ) -> Option<(String, String)> {
        let mut adapted = surface.to_string();
        let mut probe = surface.to_string();
        let mut changed = false;
        for ev in self.corrections.iter().rev().take(24) {
            if ev.reading.chars().count() < 2 || ev.rejected.is_empty() || ev.accepted.is_empty() {
                continue;
            }
            if reading.contains(&ev.reading) && adapted.contains(&ev.rejected) {
                adapted = adapted.replace(&ev.rejected, &ev.accepted);
                probe = probe.replace(&ev.rejected, &stand_in(&ev.reading, &ev.accepted));
                changed = true;
            } else if shares_reading_bigram(&ev.reading, reading) {
                if let Some((rej_diff, acc_diff)) = extract_minimal_diff(&ev.rejected, &ev.accepted)
                {
                    let has_kanji = rej_diff.chars().any(is_cjk_kanji);
                    if has_kanji {
                        if let Some(next) =
                            replace_at_kanji_boundary(&adapted, &rej_diff, &acc_diff)
                        {
                            adapted = next;
                            probe = replace_at_kanji_boundary(&probe, &rej_diff, &acc_diff)
                                .unwrap_or_else(|| adapted.clone());
                            changed = true;
                        }
                    }
                }
            }
        }
        changed.then_some((adapted, probe))
    }

    /// Persist commit statistics and explicit correction history to a TSV file.
    pub fn save_tsv(&self, path: impl AsRef<Path>) -> io::Result<()> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let mut out = String::new();
        out.push_str(&format!("T\t{}\n", self.tick));
        for (reading, map) in &self.stats {
            for (surface, st) in map {
                out.push_str(&format!(
                    "S\t{}\t{}\t{}\t{}\t{}\n",
                    escape_field(reading),
                    escape_field(surface),
                    st.commits,
                    st.rejections,
                    st.last_tick
                ));
            }
        }
        for ev in &self.corrections {
            out.push_str(&format!(
                "C\t{}\t{}\t{}\t{}\n",
                escape_field(&ev.reading),
                escape_field(&ev.rejected),
                escape_field(&ev.accepted),
                ev.tick
            ));
        }
        fs::write(path, out)
    }

    /// Load previously persisted statistics and correction history from a TSV file.
    pub fn load_tsv(path: impl AsRef<Path>) -> io::Result<Self> {
        let content = fs::read_to_string(path)?;
        let mut mem = Self::default();
        for line in content.lines() {
            let mut parts = line.split('\t');
            match parts.next() {
                Some("T") => {
                    if let Some(t) = parts.next().and_then(|s| s.parse::<u64>().ok()) {
                        mem.tick = t;
                    }
                }
                Some("S") => {
                    let (Some(r), Some(s), Some(c), Some(rej), Some(lt)) = (
                        parts.next(),
                        parts.next(),
                        parts.next().and_then(|v| v.parse::<u32>().ok()),
                        parts.next().and_then(|v| v.parse::<u32>().ok()),
                        parts.next().and_then(|v| v.parse::<u64>().ok()),
                    ) else {
                        continue;
                    };
                    mem.stats.entry(unescape_field(r)).or_default().insert(
                        unescape_field(s),
                        SurfaceStats {
                            commits: c,
                            rejections: rej,
                            last_tick: lt,
                        },
                    );
                }
                Some("C") => {
                    let (Some(r), Some(rej), Some(acc), Some(t)) = (
                        parts.next(),
                        parts.next(),
                        parts.next(),
                        parts.next().and_then(|v| v.parse::<u64>().ok()),
                    ) else {
                        continue;
                    };
                    mem.corrections.push_back(CorrectionEvent {
                        reading: unescape_field(r),
                        rejected: unescape_field(rej),
                        accepted: unescape_field(acc),
                        tick: t,
                    });
                    while mem.corrections.len() > mem.max_corrections {
                        mem.corrections.pop_front();
                    }
                }
                _ => {}
            }
        }
        Ok(mem)
    }
}

#[inline]
/// How a learned word appears in a probe for the language model: as written when it is in
/// Japanese script, otherwise as its reading in katakana (`Kotoha` -> `コトハ`).
pub fn stand_in(reading: &str, accepted: &str) -> String {
    if accepted
        .chars()
        .any(|c| c.is_ascii_alphanumeric() || ('Ａ'..='ｚ').contains(&c))
    {
        crate::kana::hiragana_to_katakana(reading)
    } else {
        accepted.to_string()
    }
}

fn is_cjk_kanji(c: char) -> bool {
    ('\u{4E00}'..='\u{9FFF}').contains(&c) || ('\u{3400}'..='\u{4DBF}').contains(&c)
}

/// Check whether two hiragana readings share at least one 2-character substring so a kanji
/// corrected under one reading (e.g. `行く` = `いく`) cannot transfer to an unrelated reading
/// (`行う` = `おこなう`).
fn shares_reading_bigram(a: &str, b: &str) -> bool {
    let ac: Vec<char> = a.chars().collect();
    if ac.len() < 2 {
        return false;
    }
    let mut buf = String::with_capacity(8);
    for w in ac.windows(2) {
        buf.clear();
        buf.push(w[0]);
        buf.push(w[1]);
        if b.contains(&buf) {
            return true;
        }
    }
    false
}

/// Replace `needle` with `replacement` only where kanji edges of `needle` are not glued to
/// adjacent kanji (prevents `"日本" -> "二本"` from rewriting `"日本語"` into `"二本語"`, and
/// `"箸を" -> "橋を"` from rewriting `"菜箸を"` into `"菜橋を"`).
fn replace_at_kanji_boundary(text: &str, needle: &str, replacement: &str) -> Option<String> {
    let needle_starts_kanji = needle.chars().next().is_some_and(is_cjk_kanji);
    let needle_ends_kanji = needle.chars().next_back().is_some_and(is_cjk_kanji);
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    let mut replaced = false;
    while let Some(rel) = text[cursor..].find(needle) {
        let start = cursor + rel;
        let end = start + needle.len();
        let left_glued =
            needle_starts_kanji && text[..start].chars().next_back().is_some_and(is_cjk_kanji);
        let right_glued = needle_ends_kanji && text[end..].chars().next().is_some_and(is_cjk_kanji);
        if !left_glued && !right_glued {
            out.push_str(&text[cursor..start]);
            out.push_str(replacement);
            replaced = true;
            cursor = end;
        } else {
            out.push_str(&text[cursor..end]);
            cursor = end;
        }
    }
    if !replaced {
        return None;
    }
    out.push_str(&text[cursor..]);
    Some(out)
}

fn extract_minimal_diff(rejected: &str, accepted: &str) -> Option<(String, String)> {
    let rc: Vec<char> = rejected.chars().collect();
    let ac: Vec<char> = accepted.chars().collect();
    let mut pref = 0usize;
    while pref < rc.len() && pref < ac.len() && rc[pref] == ac[pref] {
        pref += 1;
    }
    let mut suf = 0usize;
    while pref + suf < rc.len()
        && pref + suf < ac.len()
        && rc[rc.len() - 1 - suf] == ac[ac.len() - 1 - suf]
    {
        suf += 1;
    }
    if pref == 0 && suf == 0 {
        return None;
    }
    let mut r_start = pref;
    let mut r_end = rc.len() - suf;
    let mut a_start = pref;
    let mut a_end = ac.len() - suf;
    if r_end <= r_start || a_end <= a_start || r_end - r_start > 8 || a_end - a_start > 8 {
        return None;
    }
    // Single-character diffs (e.g. `箸` -> `橋`) are heavily context-dependent; anchor them with
    // one immediate shared neighbor (e.g. `箸を` -> `橋を`) to prevent false-positive rewrites.
    if r_end - r_start == 1 || a_end - a_start == 1 {
        if suf > 0 {
            r_end += 1;
            a_end += 1;
        } else if pref > 0 {
            r_start -= 1;
            a_start -= 1;
        }
    }
    Some((
        rc[r_start..r_end].iter().collect(),
        ac[a_start..a_end].iter().collect(),
    ))
}

fn escape_field(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('\t', "\\t")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

fn unescape_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('t') => out.push('\t'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn correction_boosts_accepted_and_penalizes_rejected() {
        let mut mem = LearningMemory::default();
        mem.record_correction("はし", "橋", "箸");
        let acc = mem.cost_adjustment("はし", "箸");
        let rej = mem.cost_adjustment("はし", "橋");
        assert!(acc < 0, "accepted surface should get negative cost bonus");
        assert!(rej > 0, "rejected surface should get positive cost penalty");
        assert_eq!(mem.recent_corrections(1).len(), 1);
    }

    #[test]
    fn persists_and_reloads_tsv() {
        let mut mem = LearningMemory::default();
        mem.record_commit("にほんご", "日本語");
        mem.record_correction("はしをつかう", "橋を使う", "箸を使う");
        let tmp = std::env::temp_dir().join("linuxime_memory_roundtrip_test.tsv");
        mem.save_tsv(&tmp).expect("save_tsv failed");
        let loaded = LearningMemory::load_tsv(&tmp).expect("load_tsv failed");
        let _ = fs::remove_file(&tmp);
        assert_eq!(loaded.recent_corrections(1).len(), 1);
        assert_eq!(loaded.recent_corrections(1)[0].accepted, "箸を使う");
        assert!(loaded.cost_adjustment("にほんご", "日本語") < 0);
    }

    #[test]
    fn transfers_sentence_correction_subspan_to_new_sentence() {
        let mut mem = LearningMemory::default();
        mem.record_correction("きょうははしをわたる", "今日は箸を渡る", "今日は橋を渡る");
        assert_eq!(mem.correction_count(), 1);
        let fixed = mem.apply_word_corrections("きのうはしをわたった", "昨日は箸を渡った");
        assert_eq!(fixed.as_deref(), Some("昨日は橋を渡った"));
        // Single-kanji correction must not leak into unrelated constructions or kanji compounds.
        assert_eq!(
            mem.apply_word_corrections("おはしでたべる", "お箸で食べる"),
            None
        );
        assert_eq!(
            mem.apply_word_corrections("さいばしをつかう", "菜箸を使う"),
            None
        );

        // Multi-kanji sub-span transfers cleanly across sentences with overlapping readings.
        let mut mem_word = LearningMemory::default();
        mem_word.record_correction(
            "かれはせんこうをかえた",
            "彼は先行を変えた",
            "彼は専攻を変えた",
        );
        assert_eq!(
            mem_word
                .apply_word_corrections("せんこうをえらぶ", "先行を選ぶ")
                .as_deref(),
            Some("専攻を選ぶ")
        );

        // Must not corrupt longer kanji compounds (`日本` -> `二本` must not alter `日本語`).
        let mut mem2 = LearningMemory::default();
        mem2.record_correction("にほんかう", "日本買う", "二本買う");
        assert_eq!(
            mem2.apply_word_corrections("にほんごをべんきょう", "日本語を勉強"),
            None
        );

        // Must not cross unrelated readings (`行く` = `いく` must not rewrite `行う` = `おこなう`).
        let mut mem3 = LearningMemory::default();
        mem3.record_correction("きょうはいく", "今日は行く", "今日は逝く");
        assert_eq!(mem3.apply_word_corrections("おこなう", "行う"), None);
    }

    #[test]
    fn transfers_word_correction_to_longer_sentence() {
        let mut mem = LearningMemory::default();
        mem.record_correction("せんこう", "先行", "専攻");
        let fixed =
            mem.apply_word_corrections("れきしをせんこうしておらず", "歴史を先行しておらず");
        assert_eq!(fixed.as_deref(), Some("歴史を専攻しておらず"));
        assert_eq!(mem.apply_word_corrections("はしをわたる", "橋を渡る"), None);
    }

    #[test]
    fn probe_writes_unjudgeable_words_as_katakana() {
        assert_eq!(stand_in("ことは", "Kotoha"), "コトハ");
        assert_eq!(stand_in("わたなべ", "渡部"), "渡部");
        let mut mem = LearningMemory::default();
        mem.record_correction("ことは", "ことは", "Kotoha");
        assert_eq!(
            mem.apply_word_corrections_with_probe("そのことはしっている", "そのことは知っている"),
            Some((
                "そのKotoha知っている".to_string(),
                "そのコトハ知っている".to_string()
            ))
        );
        mem.record_correction("くもがいる", "雲がいる", "蜘蛛がいる");
        let (adapted, probe) = mem
            .apply_word_corrections_with_probe("くもがでてきた", "雲が出てきた")
            .unwrap();
        assert_eq!(adapted, "蜘蛛が出てきた");
        assert_eq!(probe, adapted);
    }
}
