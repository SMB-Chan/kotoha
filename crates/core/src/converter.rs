//! Lattice-based Viterbi draft generator (supporting Mozc's exact 2672×2672 connection matrix)
//! + Zenzai-style pluggable neural reranker.

use std::collections::HashSet;
use std::sync::Arc;

use crate::align::ReadingAligner;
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

    /// Optional neural N-best generator returning `(surface, logprob)` pairs ranked descending.
    /// When implemented, `Converter` fuses neural log-probabilities with Mozc phonetic lattice
    /// alignment and exact `2672×2672` connection costs.
    fn generate_neural_candidates(
        &self,
        _reading: &str,
        _left_context: &str,
        _right_context: &str,
        _memory: &LearningMemory,
    ) -> Option<Vec<(String, f64)>> {
        None
    }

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

        // 1. Respect explicit exact-reading user corrections (`~2 ms`, bypasses neural overhead).
        if let Some(ev) = memory
            .recent_corrections(16)
            .into_iter()
            .find(|ev| ev.reading == reading)
        {
            let min_score = candidates.iter().map(|c| c.score).min().unwrap_or(0);
            if let Some(existing) = candidates.iter_mut().find(|c| c.surface == ev.accepted) {
                existing.score = min_score - 30_000;
            } else {
                candidates.insert(
                    0,
                    Candidate {
                        surface: ev.accepted.clone(),
                        segments: Vec::new(),
                        score: min_score - 30_000,
                    },
                );
            }
            candidates.sort_by_key(|c| c.score);
            dedup_preserve_order(&mut candidates);
            candidates.truncate(max_candidates);
            return candidates;
        }

        // 2. Neural-Mozc Phonetic Lattice Fusion (when a neural generator like Zenz is attached).
        if let Some(neural_cands) =
            self.reranker
                .generate_neural_candidates(reading, left_context, right_context, memory)
        {
            if !neural_cands.is_empty() {
                self.fuse_neural_and_mozc(
                    reading,
                    left_context,
                    right_context,
                    memory,
                    neural_cands,
                    &mut candidates,
                );
                self.promote_user_dictionary_candidates(
                    reading,
                    left_context,
                    right_context,
                    memory,
                    &mut candidates,
                );
                candidates.sort_by_key(|c| c.score);
                dedup_preserve_order(&mut candidates);
                candidates.truncate(max_candidates);
                return candidates;
            }
        }

        // 3. Fallback to generic reranker (`NoopReranker`, `ContextHintReranker`, custom).
        self.reranker
            .rerank(reading, left_context, right_context, memory, &mut candidates);
        self.promote_user_dictionary_candidates(
            reading,
            left_context,
            right_context,
            memory,
            &mut candidates,
        );
        candidates.sort_by_key(|c| c.score);
        dedup_preserve_order(&mut candidates);
        candidates.truncate(max_candidates);
        candidates
    }

    /// Ensure explicitly registered user dictionary words (`~/.config/linuxime/user_dict.tsv`)
    /// are NEVER crushed by neural conversion — both on exact readings (`ことは` -> `Kotoha`)
    /// and inside longer sentences (`ことはをつかう` -> `Kotohaを使う`).
    fn promote_user_dictionary_candidates(
        &self,
        reading: &str,
        left_context: &str,
        right_context: &str,
        memory: &LearningMemory,
        candidates: &mut Vec<Candidate>,
    ) {
        let min_score = candidates.iter().map(|c| c.score).min().unwrap_or(0);

        // Case A: Exact user-dictionary reading match.
        let exact_user = self.dict.user_surfaces(reading);
        if !exact_user.is_empty() {
            for (idx, surf) in exact_user.into_iter().enumerate() {
                upsert_candidate(
                    candidates,
                    surf.to_string(),
                    min_score.saturating_sub(25_000).saturating_add(idx as i32 * 50),
                );
            }
            return;
        }

        // Case B: Registered user word embedded inside a longer sentence.
        if let Some((start, end, _u_read, u_surf)) = self.dict.find_user_word_span(reading) {
            let top_already_has = candidates
                .iter()
                .min_by_key(|c| c.score)
                .is_some_and(|c| c.surface.contains(u_surf));
            if !top_already_has {
                let left_part = &reading[..start];
                let right_part = &reading[end..];
                let left_surf = if left_part.is_empty() {
                    String::new()
                } else {
                    self.convert_plain_piece(left_part, left_context, "", memory)
                };
                let right_surf = if right_part.is_empty() {
                    String::new()
                } else {
                    let mut ctx_for_right = String::with_capacity(
                        left_context.len() + left_surf.len() + u_surf.len(),
                    );
                    ctx_for_right.push_str(left_context);
                    ctx_for_right.push_str(&left_surf);
                    ctx_for_right.push_str(u_surf);
                    self.convert_plain_piece(right_part, &ctx_for_right, right_context, memory)
                };
                let composed = format!("{left_surf}{u_surf}{right_surf}");
                upsert_candidate(candidates, composed, min_score.saturating_sub(20_000));
            }
        }
    }

    fn convert_plain_piece(
        &self,
        piece: &str,
        left_context: &str,
        right_context: &str,
        memory: &LearningMemory,
    ) -> String {
        if let Some(neural) =
            self.reranker
                .generate_neural_candidates(piece, left_context, right_context, memory)
        {
            if let Some((surf, _)) = neural.into_iter().next() {
                if !surf.is_empty() {
                    return surf;
                }
            }
        }
        self.viterbi_nbest(piece, memory, 1)
            .into_iter()
            .next()
            .map(|c| c.surface)
            .unwrap_or_else(|| piece.to_string())
    }

    /// Log-linear fusion of neural N-best candidates with Mozc's exact phonetic lattice alignment:
    /// - Penalizes phonetic hallucinations (`もろく` -> `も緑`, `さいさうんどう` -> `再左腕`)
    /// - Penalizes dropped reading spans and extra hallucinated suffixes
    /// - Breaks tight neural homophone ties gently using Mozc's 1.26M dict + `2672×2672` matrix
    /// - Uses `right_context` leading morpheme `left_id`s for exact syntactic boundary scoring
    /// - Allows clean Mozc #1 rescue if all neural candidates have severe phonetic mismatches.
    fn fuse_neural_and_mozc(
        &self,
        reading: &str,
        _left_context: &str,
        right_context: &str,
        memory: &LearningMemory,
        neural_cands: Vec<(String, f64)>,
        candidates: &mut Vec<Candidate>,
    ) {
        let best_mozc_cost = candidates.first().map(|c| c.score).unwrap_or(0);
        let base_anchor = best_mozc_cost.saturating_sub(16_000);
        let best_lp = neural_cands
            .iter()
            .map(|(_, lp)| *lp)
            .fold(f64::NEG_INFINITY, f64::max);

        let aligner = ReadingAligner::new(&self.dict, self.conn.as_deref(), reading);
        let right_targets = self.leading_right_context_targets(right_context);

        // Give clean Mozc Viterbi candidates a rescue score band (`base_anchor + 6500 + delta`)
        // so Mozc never overrides a valid neural sentence (even with 1 rare kanji), but cleanly
        // rescues severe neural hallucinations (`unaligned >= 3` or dropped clauses)!
        for cand in candidates.iter_mut() {
            let rel = (cand.score - best_mozc_cost).max(0) / 8;
            cand.score = base_anchor.saturating_add(6_500).saturating_add(rel);
        }

        let mut raw_scored: Vec<(String, i32, Option<i32>)> = Vec::with_capacity(neural_cands.len());
        let mut best_rc_trans = i32::MAX;

        for (surface, lp) in neural_cands {
            let neural_nll = ((best_lp - lp).max(0.0) * 1000.0).round() as i32;
            let (phonetic_pen, mozc_tiebreak, rc_trans) = if let Some(al) = aligner.align(&surface) {
                let p_pen = (al.unaligned_chars as i32) * 2_600
                    + (al.dropped_reading_chars as i32) * 1_200
                    + (al.extra_surface_chars as i32) * 800;
                let m_delta = (al.lattice_cost - best_mozc_cost).max(0);
                let m_tie = (m_delta / 12).min(1_200);
                let rc = self.best_right_boundary_cost(al.last_pos, al.last_right_id, &right_targets);
                if let Some(rc_val) = rc {
                    best_rc_trans = best_rc_trans.min(rc_val);
                }
                (p_pen, m_tie, rc)
            } else {
                (0, 0, None)
            };
            let fused = base_anchor
                .saturating_add(neural_nll)
                .saturating_add(phonetic_pen)
                .saturating_add(mozc_tiebreak);
            raw_scored.push((surface, fused, rc_trans));
        }

        let mut scored_neural: Vec<(String, i32)> = raw_scored
            .into_iter()
            .map(|(surface, fused, rc_trans)| {
                let rc_pen = match rc_trans {
                    Some(rc) if best_rc_trans < i32::MAX => ((rc - best_rc_trans).max(0) / 6).min(900),
                    _ => 0,
                };
                (surface, fused.saturating_add(rc_pen))
            })
            .collect();

        scored_neural.sort_by_key(|(_, s)| *s);

        // Apply word-level learned corrections (`nagamochi-v1`-inspired) on top of the best
        // fused neural surface while preserving the raw surface right behind it.
        if let Some((top_surf, top_score)) = scored_neural.first().cloned() {
            if let Some(adapted) = memory.apply_word_corrections(reading, &top_surf) {
                upsert_candidate(candidates, adapted, top_score.saturating_sub(6_000));
            }
        }

        for (surface, score) in scored_neural {
            upsert_candidate(candidates, surface, score);
        }
    }

    /// Look up Mozc `(left_id, Pos)` targets for the leading morpheme of `right_context` in O(1)
    /// (covers kana particles/auxiliaries/punctuation like `を`, `が`, `な`, `する`, `です`, `、`).
    fn leading_right_context_targets(&self, right_context: &str) -> Vec<(u16, Pos)> {
        let trimmed = right_context.trim_start();
        if trimmed.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        self.dict
            .common_prefix_visit_full(trimmed, 8, |w_read, w_surf, pos, lid, _rid, _cost| {
                if w_surf == w_read && !out.iter().any(|&(l, p)| l == lid && p == pos) {
                    out.push((lid, pos));
                }
            });
        out
    }

    fn best_right_boundary_cost(
        &self,
        last_pos: Pos,
        last_rid: u16,
        right_targets: &[(u16, Pos)],
    ) -> Option<i32> {
        if right_targets.is_empty() {
            return None;
        }
        right_targets
            .iter()
            .map(|&(lid, pos)| self.trans_cost(last_pos, last_rid, pos, lid))
            .min()
    }

    /// Generate a fast live-conversion preview using the reranker's `live_draft` hook
    /// (e.g. `zenz-v3.2-xsmall`), respecting user dictionary entries and falling back to Viterbi.
    pub fn live_draft(
        &self,
        reading: &str,
        left_context: &str,
        memory: &LearningMemory,
    ) -> Option<String> {
        if reading.is_empty() {
            return None;
        }
        // Respect exact user-dictionary word immediately (< 0.01 ms).
        if let Some(top_user) = self.dict.user_surfaces(reading).into_iter().next() {
            return Some(top_user.to_string());
        }
        // Respect user word inside a longer live sentence (`ことはをつかう` -> `Kotohaを使う`).
        if let Some((start, end, _u_read, u_surf)) = self.dict.find_user_word_span(reading) {
            let left_part = &reading[..start];
            let right_part = &reading[end..];
            let left_surf = if left_part.is_empty() {
                String::new()
            } else {
                self.reranker
                    .live_draft(left_part, left_context, memory)
                    .or_else(|| {
                        self.viterbi_nbest(left_part, memory, 1)
                            .into_iter()
                            .next()
                            .map(|c| c.surface)
                    })
                    .unwrap_or_else(|| left_part.to_string())
            };
            let right_surf = if right_part.is_empty() {
                String::new()
            } else {
                let mut ctx = String::with_capacity(left_context.len() + left_surf.len() + u_surf.len());
                ctx.push_str(left_context);
                ctx.push_str(&left_surf);
                ctx.push_str(u_surf);
                self.reranker
                    .live_draft(right_part, &ctx, memory)
                    .or_else(|| {
                        self.viterbi_nbest(right_part, memory, 1)
                            .into_iter()
                            .next()
                            .map(|c| c.surface)
                    })
                    .unwrap_or_else(|| right_part.to_string())
            };
            return Some(format!("{left_surf}{u_surf}{right_surf}"));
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

fn upsert_candidate(candidates: &mut Vec<Candidate>, surface: String, score: i32) {
    if let Some(existing) = candidates.iter_mut().find(|c| c.surface == surface) {
        existing.score = existing.score.min(score);
    } else {
        candidates.push(Candidate {
            surface,
            segments: Vec::new(),
            score,
        });
    }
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

    struct MockNeural(Vec<(String, f64)>);
    impl NeuralReranker for MockNeural {
        fn rerank(&self, _: &str, _: &str, _: &str, _: &LearningMemory, _: &mut [Candidate]) {}
        fn generate_neural_candidates(
            &self,
            _: &str,
            _: &str,
            _: &str,
            _: &LearningMemory,
        ) -> Option<Vec<(String, f64)>> {
            Some(self.0.clone())
        }
        fn live_draft(&self, _: &str, _: &str, _: &LearningMemory) -> Option<String> {
            self.0.first().map(|(s, _)| s.clone())
        }
    }

    #[test]
    fn user_dictionary_fuses_above_neural_for_exact_and_sentence() {
        let mut dict = Dictionary::from_tsv_str(
            "ことは\t事は\tnoun\t3000\nを\tを\tparticle\t1500\nつかう\t使う\tverb\t2800\n",
        );
        dict.insert_user_entry(crate::dict::DictEntry {
            reading: "ことは".to_string(),
            surface: "Kotoha".to_string(),
            pos: Pos::Noun,
            left_id: 1851,
            right_id: 1851,
            cost: 1500,
        });
        let neural = MockNeural(vec![("事は".to_string(), -1.0)]);
        let conv = Converter::new(dict, neural);
        let mem = LearningMemory::default();

        // Exact user word beats neural #1 while keeping neural right behind.
        let exact = conv.convert("ことは", "", "", &mem, 5);
        assert_eq!(exact[0].surface, "Kotoha");
        assert!(exact.iter().any(|c| c.surface == "事は"));

        // Sentence containing user word fuses cleanly (`Kotohaを使う`).
        let sent = conv.convert("ことはをつかう", "", "", &mem, 5);
        assert_eq!(sent[0].surface, "Kotohaを使う");
        assert_eq!(conv.live_draft("ことは", "", &mem).as_deref(), Some("Kotoha"));
    }

    #[test]
    fn right_context_boundary_breaks_neural_tie() {
        let dict = Dictionary::from_tsv_str(
            "はし\t橋\tnoun\t3000\nはし\t走る\tverb\t3000\nを\tを\tparticle\t1500\n",
        );
        // Tie between Noun (`橋`) and Verb (`走る`) right before particle `を` (`Noun -> Particle` cost 50 vs `Verb -> Particle` cost 200).
        let neural = MockNeural(vec![
            ("走る".to_string(), -2.0),
            ("橋".to_string(), -2.01),
        ]);
        let conv = Converter::new(dict, neural);
        let mem = LearningMemory::default();
        let cands = conv.convert("はし", "", "を渡る", &mem, 5);
        assert_eq!(cands[0].surface, "橋");
    }
}
