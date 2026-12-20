//! Lattice-based Viterbi draft generator (supporting Mozc's exact 2672×2672 connection matrix)
//! + Zenzai-style pluggable neural reranker.

use std::collections::HashSet;
use std::sync::Arc;

use crate::dict::{connection_cost, ConnectionMatrix, Dictionary, Pos};
use crate::learning::LearningMemory;

/// One converted segment (reading -> surface).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub reading: String,
    pub surface: String,
    pub pos: Pos,
    pub cost: i32,
}

/// A full conversion candidate composed of segments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub surface: String,
    pub segments: Vec<Segment>,
    /// Lower total score is better.
    pub score: i32,
}

/// Pluggable reranking interface for neural/LLM models (e.g., `zenz-v3` / `nagamochi-v1` via `llama.cpp` GGUF).
pub trait NeuralReranker {
    fn rerank(
        &self,
        reading: &str,
        left_context: &str,
        right_context: &str,
        memory: &LearningMemory,
        candidates: &mut [Candidate],
    );

    /// Optional fast live-conversion draft (e.g., via `zenz-v3.2-xsmall`) shown during typing.
    fn live_draft(
        &self,
        _reading: &str,
        _left_context: &str,
        _memory: &LearningMemory,
    ) -> Option<String> {
        None
    }
}

/// Baseline no-op reranker (pure statistical Viterbi + learning memory).
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopReranker;

impl NeuralReranker for NoopReranker {
    fn rerank(
        &self,
        _reading: &str,
        _left_context: &str,
        _right_context: &str,
        _memory: &LearningMemory,
        _candidates: &mut [Candidate],
    ) {
    }
}

/// Lightweight deterministic context-cue reranker used in unit tests / zero-LLM demos.
#[derive(Debug, Default, Clone, Copy)]
pub struct ContextHintReranker;

impl NeuralReranker for ContextHintReranker {
    fn rerank(
        &self,
        reading: &str,
        left_context: &str,
        right_context: &str,
        memory: &LearningMemory,
        candidates: &mut [Candidate],
    ) {
        let cues: &[(&[&str], &str, i32)] = &[
            (&["かわ", "川", "わたる", "渡る"], "橋", -1200),
            (&["しょくじ", "食事", "ごはん", "ご飯", "たべる", "食べる"], "箸", -1200),
            (&["てがみ", "手紙", "かく", "書く", "いんさつ", "印刷"], "紙", -1200),
            (&["びようしつ", "美容室", "きる", "切る"], "髪", -1200),
            (&["こうじょう", "工場", "うごかす", "動かす", "ぶひん", "部品"], "機械", -1200),
            (&["えいご", "英語", "はなす", "話す", "つくる", "作る"], "機会", -1200),
            (&["さーばー", "サーバー", "しすてむ", "システム"], "移行", -1200),
            (&["どうが", "動画", "しゃしん", "写真"], "制作", -1200),
        ];

        let recent = memory.recent_corrections(8);

        for cand in candidates.iter_mut() {
            for (keywords, target_surface, delta) in cues {
                if cand.surface.contains(target_surface)
                    && keywords
                        .iter()
                        .any(|kw| left_context.contains(kw) || right_context.contains(kw) || reading.contains(kw))
                {
                    cand.score += *delta;
                }
            }

            for ev in &recent {
                if cand.surface.contains(&ev.accepted) {
                    cand.score -= 600;
                } else if cand.surface.contains(&ev.rejected) {
                    cand.score += 600;
                }
            }
        }

        candidates.sort_by_key(|c| c.score);
    }
}

/// Core converter combining dictionary lattice generation, exact Mozc Viterbi N-best search,
/// learning memory, and a pluggable `NeuralReranker`.
#[derive(Debug, Clone)]
pub struct Converter<R = NoopReranker> {
    pub dict: Dictionary,
    pub conn: Option<Arc<ConnectionMatrix>>,
    pub reranker: R,
}

impl<R: NeuralReranker> Converter<R> {
    pub fn new(dict: Dictionary, reranker: R) -> Self {
        Self {
            dict,
            conn: None,
            reranker,
        }
    }

    /// Attach Mozc's exact `connection_single_column.txt` matrix for high-quality Viterbi paths.
    pub fn with_connection_matrix(mut self, matrix: Arc<ConnectionMatrix>) -> Self {
        self.conn = Some(matrix);
        self
    }

    /// Generate up to `max_candidates` ranked conversion candidates for `reading`.
    pub fn convert(
        &self,
        reading: &str,
        left_context: &str,
        right_context: &str,
        memory: &LearningMemory,
        max_candidates: usize,
    ) -> Vec<Candidate> {
        if reading.is_empty() {
            return Vec::new();
        }

        let mut candidates = self.viterbi_nbest(reading, memory, max_candidates.max(8));
        self.reranker
            .rerank(reading, left_context, right_context, memory, &mut candidates);
        candidates.sort_by_key(|c| c.score);
        dedup_preserve_order(&mut candidates);
        candidates.truncate(max_candidates);
        candidates
    }

    /// Generate a fast live-conversion preview using the reranker's `live_draft` hook
    /// (e.g. `zenz-v3.2-xsmall`), falling back to the top Viterbi path if unavailable.
    pub fn live_draft(
        &self,
        reading: &str,
        left_context: &str,
        memory: &LearningMemory,
    ) -> Option<String> {
        if reading.is_empty() {
            return None;
        }
        if let Some(draft) = self.reranker.live_draft(reading, left_context, memory) {
            if !draft.is_empty() {
                return Some(draft);
            }
        }
        self.viterbi_nbest(reading, memory, 1)
            .into_iter()
            .next()
            .map(|c| c.surface)
    }

    /// Segment a hiragana reading into natural Japanese bunsetsu (clauses) using
    /// Mozc Viterbi morpheme boundaries (content word + attached particles/auxiliaries).
    pub fn split_clauses(&self, reading: &str, memory: &LearningMemory) -> Vec<String> {
        if reading.is_empty() {
            return Vec::new();
        }
        let Some(best) = self.viterbi_nbest(reading, memory, 1).into_iter().next() else {
            return vec![reading.to_string()];
        };
        if best.segments.is_empty() {
            return vec![reading.to_string()];
        }

        let mut clauses: Vec<String> = Vec::new();
        let mut current = String::new();
        let mut prev_attached = false;

        for seg in best.segments {
            let is_content = matches!(
                seg.pos,
                Pos::Noun | Pos::Verb | Pos::Adj | Pos::Adverb | Pos::Prefix | Pos::Conj
            );
            let is_attach = matches!(seg.pos, Pos::Particle | Pos::Aux | Pos::Suffix | Pos::Punct);

            if !current.is_empty() && is_content && prev_attached {
                clauses.push(current);
                current = String::new();
            }
            current.push_str(&seg.reading);
            prev_attached = is_attach;
        }
        if !current.is_empty() {
            clauses.push(current);
        }
        if clauses.is_empty() {
            vec![reading.to_string()]
        } else {
            clauses
        }
    }

    #[inline]
    fn trans_cost(&self, prev_pos: Pos, prev_rid: u16, next_pos: Pos, next_lid: u16) -> i32 {
        if let Some(ref conn) = self.conn {
            conn.cost(prev_rid, next_lid)
        } else {
            connection_cost(prev_pos, next_pos)
        }
    }

    /// Beam-pruned Viterbi N-best search over the character lattice.
    fn viterbi_nbest(&self, reading: &str, memory: &LearningMemory, beam: usize) -> Vec<Candidate> {
        let mut boundaries: Vec<usize> = reading.char_indices().map(|(i, _)| i).collect();
        boundaries.push(reading.len());
        let n = boundaries.len() - 1;

        // State tuple: (total_cost, last_pos, last_right_id, segments)
        let mut states: Vec<Vec<(i32, Pos, u16, Vec<Segment>)>> = vec![Vec::new(); n + 1];
        states[0].push((0, Pos::Bos, 0, Vec::new()));

        let max_per_prefix = if self.conn.is_some() { 24 } else { 16 };
        let bucket_cap = beam * 3;

        for i in 0..n {
            if states[i].is_empty() {
                continue;
            }
            let start_byte = boundaries[i];
            let suffix = &reading[start_byte..];

            let mut edges: Vec<(usize, u16, u16, Segment)> = Vec::new();

            // Dictionary entries matching a prefix starting at `start_byte`.
            self.dict
                .common_prefix_visit_full(suffix, max_per_prefix, |r, s, pos, lid, rid, cost| {
                    let end_byte = start_byte + r.len();
                    if let Ok(end_idx) = boundaries.binary_search(&end_byte) {
                        let adj = memory.cost_adjustment(r, s);
                        edges.push((
                            end_idx,
                            lid,
                            rid,
                            Segment {
                                reading: r.to_string(),
                                surface: s.to_string(),
                                pos,
                                cost: cost + adj,
                            },
                        ));
                    }
                });

            // Always allow single-char passthrough fallback (low cost for punctuation/ASCII/digits).
            let end_byte = boundaries[i + 1];
            let ch_str = &reading[start_byte..end_byte];
            let ch = ch_str.chars().next().unwrap();
            let (fallback_pos, fallback_cost) = if is_passthrough_punct_or_ascii(ch) {
                (Pos::Punct, 2500)
            } else {
                (Pos::Other, 11000)
            };
            edges.push((
                i + 1,
                0,
                0,
                Segment {
                    reading: ch_str.to_string(),
                    surface: ch_str.to_string(),
                    pos: fallback_pos,
                    cost: fallback_cost,
                },
            ));

            let current = std::mem::take(&mut states[i]);
            for (prev_cost, prev_pos, prev_rid, prev_segs) in current {
                for &(end_idx, lid, rid, ref seg) in &edges {
                    let mut next_segs = prev_segs.clone();
                    let tcost = self.trans_cost(prev_pos, prev_rid, seg.pos, lid);
                    let total = prev_cost + tcost + seg.cost;
                    next_segs.push(seg.clone());
                    states[end_idx].push((total, seg.pos, rid, next_segs));
                }
            }

            // Keep top distinct-surface candidates per forward bucket to preserve N-best diversity.
            for bucket in states.iter_mut().skip(i + 1) {
                if bucket.len() > bucket_cap {
                    bucket.sort_by_key(|(c, _, _, _)| *c);
                    bucket.truncate(bucket_cap);
                }
            }
        }

        let mut results: Vec<Candidate> = states[n]
            .drain(..)
            .map(|(cost, last_pos, last_rid, segs)| {
                let surface: String = segs.iter().map(|s| s.surface.as_str()).collect();
                let eos = self.trans_cost(last_pos, last_rid, Pos::Eos, 0);
                Candidate {
                    surface,
                    segments: segs,
                    score: cost + eos,
                }
            })
            .collect();

        results.sort_by_key(|c| c.score);
        dedup_preserve_order(&mut results);
        results.truncate(beam);
        results
    }
}

/// Remove duplicate surfaces (even non-adjacent) while preserving rank order.
fn dedup_preserve_order(candidates: &mut Vec<Candidate>) {
    let mut seen = HashSet::with_capacity(candidates.len());
    candidates.retain(|c| seen.insert(c.surface.clone()));
}

fn is_passthrough_punct_or_ascii(ch: char) -> bool {
    ch.is_ascii()
        || matches!(
            ch,
            '、' | '。' | '，' | '．' | '・' | '（' | '）' | '「' | '」' | '『' | '』' | '【' | '】'
                | '！' | '？' | '：' | '；' | 'ー' | '〜' | '　'
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_hint_reranker_disambiguates_hashi() {
        let dict = Dictionary::from_tsv_str(
            "はし\t端\tnoun\t3500\nはし\t橋\tnoun\t3600\nはし\t箸\tnoun\t3700\nを\tを\tparticle\t1800\nわたる\t渡る\tverb\t3000\nつかう\t使う\tverb\t2900\n",
        );
        let conv = Converter::new(dict, ContextHintReranker);
        let mem = LearningMemory::default();

        let bridge = conv.convert("はしをわたる", "かわを", "", &mem, 5);
        assert_eq!(bridge[0].surface, "橋を渡る");

        let chopsticks = conv.convert("はしをつかう", "しょくじで", "", &mem, 5);
        assert_eq!(chopsticks[0].surface, "箸を使う");
    }

    #[test]
    fn splits_sentence_into_natural_clauses() {
        let dict = Dictionary::from_tsv_str(
            "はし\t橋\tnoun\t3600\nを\tを\tparticle\t1800\nわたる\t渡る\tverb\t3000\n",
        );
        let conv = Converter::new(dict, NoopReranker);
        let mem = LearningMemory::default();
        assert_eq!(conv.split_clauses("はしをわたる", &mem), vec!["はしを", "わたる"]);
    }
}
