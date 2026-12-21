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
    /// if the user previously corrected `(reading="せんこう", rejected="先行", accepted="専攻")`
    /// and a longer `reading` contains `"せんこう"` while `surface` contains `"先行"`,
    /// return the adapted surface with `"先行"` replaced by `"専攻"`.
    pub fn apply_word_corrections(&self, reading: &str, surface: &str) -> Option<String> {
        let mut adapted = surface.to_string();
        let mut changed = false;
        for ev in self.corrections.iter().rev().take(24) {
            if ev.reading.chars().count() < 2 || ev.rejected.is_empty() || ev.accepted.is_empty() {
                continue;
            }
            if reading.contains(&ev.reading) && adapted.contains(&ev.rejected) {
                adapted = adapted.replace(&ev.rejected, &ev.accepted);
                changed = true;
            }
        }
        changed.then_some(adapted)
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
    fn transfers_word_correction_to_longer_sentence() {
        let mut mem = LearningMemory::default();
        mem.record_correction("せんこう", "先行", "専攻");
        let fixed =
            mem.apply_word_corrections("れきしをせんこうしておらず", "歴史を先行しておらず");
        assert_eq!(fixed.as_deref(), Some("歴史を専攻しておらず"));
        assert_eq!(mem.apply_word_corrections("はしをわたる", "橋を渡る"), None);
    }
}
