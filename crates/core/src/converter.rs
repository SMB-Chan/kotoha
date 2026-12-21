//! Lattice-based Viterbi draft generator (supporting Mozc's exact 2672×2672 connection matrix)
//! + Zenzai-style pluggable neural reranker.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::align::ReadingAligner;
use crate::dict::{ConnectionMatrix, Dictionary, Pos, connection_cost};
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

    /// Optional exact sequence scoring: for each query, the log-likelihood of `output` as the
    /// continuation of `prefix` in the conversion of `reading` after `left_context`.
    /// `Converter` uses it to re-score close candidates with context-aware decoding.
    /// `None` when unsupported or when any query fails.
    fn score_outputs(&self, _queries: &[ScoreQuery]) -> Option<Vec<f64>> {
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

/// One forced-scoring request for [`NeuralReranker::score_outputs`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScoreQuery {
    pub reading: String,
    pub left_context: String,
    /// Output already produced before `output` (shared by the candidates being compared).
    pub prefix: String,
    pub output: String,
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
            (
                &["しょくじ", "食事", "ごはん", "ご飯", "たべる", "食べる"],
                "箸",
                -1200,
            ),
            (
                &["てがみ", "手紙", "かく", "書く", "いんさつ", "印刷"],
                "紙",
                -1200,
            ),
            (&["びようしつ", "美容室", "きる", "切る"], "髪", -1200),
            (
                &["こうじょう", "工場", "うごかす", "動かす", "ぶひん", "部品"],
                "機械",
                -1200,
            ),
            (
                &["えいご", "英語", "はなす", "話す", "つくる", "作る"],
                "機会",
                -1200,
            ),
            (
                &["さーばー", "サーバー", "しすてむ", "システム"],
                "移行",
                -1200,
            ),
            (&["どうが", "動画", "しゃしん", "写真"], "制作", -1200),
        ];

        let recent = memory.recent_corrections(8);

        for cand in candidates.iter_mut() {
            for (keywords, target_surface, delta) in cues {
                if cand.surface.contains(target_surface)
                    && keywords.iter().any(|kw| {
                        left_context.contains(kw)
                            || right_context.contains(kw)
                            || reading.contains(kw)
                    })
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

/// Re-scoring with exact model scores (see `Converter::context_rescore`), tuned on the
/// JIME-Bench dev split.
mod rescore {
    /// Longest reading (characters) re-scored for its context.
    pub const MAX_READING: usize = 16;
    /// Closest phonetically clean neural candidates in the pool.
    pub const NEURAL_POOL: usize = 2;
    /// Best Mozc candidates added to the pool.
    pub const MOZC_POOL: usize = 1;
    /// A Mozc candidate joins only within this distance of Mozc's best (`rel` = cost delta / 8).
    pub const MOZC_MAX_REL: i32 = 1_500;
    /// Neural candidates join only within this fused-score distance of the top.
    pub const WINDOW: i32 = 5_000;
    /// Weight of the context contrast `S_ctx - S_noctx` (context-aware decoding).
    pub const CAD_LAMBDA: f64 = 1.0;
    /// Characters of right context scored jointly with each candidate.
    pub const RIGHT_CONTEXT_CHARS: usize = 8;
    /// Shortest reading of a word on Mozc's best path that counts as lexicalized (with at
    /// least two kanji): four-character idioms, proverbs, set compounds.
    pub const LEXICAL_WORD_READING: usize = 6;
    /// Lattice gap above which a neural surface missing such a word is penalized.
    pub const LEXICAL_GAP: i32 = 5_000;
    /// Penalty per unit of lattice gap above `LEXICAL_GAP`.
    pub const LEXICAL_SLOPE: f64 = 1.0;
    /// Longest reading re-scored because of a lexical gap alone.
    pub const LEXICAL_MAX_READING: usize = 40;
    /// A learned rewrite leads only if its probe scores at most this far (nats) below the top.
    pub const LEARNED_MARGIN: f64 = 3.0;
    /// The same for a probe with a katakana stand-in, which also pays for the spelling.
    pub const LEARNED_STAND_IN_MARGIN: f64 = 8.5;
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
        self.reranker.rerank(
            reading,
            left_context,
            right_context,
            memory,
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
                    min_score
                        .saturating_sub(25_000)
                        .saturating_add(idx as i32 * 50),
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
                    let mut ctx_for_right =
                        String::with_capacity(left_context.len() + left_surf.len() + u_surf.len());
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
        left_context: &str,
        right_context: &str,
        memory: &LearningMemory,
        neural_cands: Vec<(String, f64)>,
        candidates: &mut Vec<Candidate>,
    ) {
        let best_mozc_cost = candidates.first().map(|c| c.score).unwrap_or(0);
        // Long multi-kanji words on Mozc's best path: idioms, proverbs, set compounds.
        let lexical_words: Vec<String> = candidates
            .first()
            .map(|c| {
                c.segments
                    .iter()
                    .filter(|seg| {
                        seg.reading.chars().count() >= rescore::LEXICAL_WORD_READING
                            && seg
                                .surface
                                .chars()
                                .filter(|ch| ('一'..='龯').contains(ch))
                                .count()
                                >= 2
                    })
                    .map(|seg| seg.surface.clone())
                    .collect()
            })
            .unwrap_or_default();
        let base_anchor = best_mozc_cost.saturating_sub(16_000);
        let best_lp = neural_cands
            .iter()
            .map(|(_, lp)| *lp)
            .fold(f64::NEG_INFINITY, f64::max);

        let aligner = ReadingAligner::new(&self.dict, self.conn.as_deref(), reading);
        let left_sources = self.trailing_left_context_sources(left_context);
        let right_targets = self.leading_right_context_targets(right_context);

        // Give clean Mozc Viterbi candidates a rescue score band (`base_anchor + 6500 + delta`)
        // so Mozc never overrides a valid neural sentence (even with 1 rare kanji), but cleanly
        // rescues severe neural hallucinations (`unaligned >= 3` or dropped clauses)!
        for cand in candidates.iter_mut() {
            let rel = (cand.score - best_mozc_cost).max(0) / 8;
            cand.score = base_anchor.saturating_add(6_500).saturating_add(rel);
        }

        let mut raw_scored: Vec<(String, i32, Option<i32>, Option<i32>)> =
            Vec::with_capacity(neural_cands.len());
        let mut approx_lp: HashMap<String, f64> = HashMap::with_capacity(neural_cands.len());
        let mut clean: HashSet<String> = HashSet::new();
        let mut lexical_excess_of: HashMap<String, i32> =
            HashMap::with_capacity(neural_cands.len());
        let mut best_lc_trans = i32::MAX;
        let mut best_rc_trans = i32::MAX;

        for (surface, lp) in neural_cands {
            let neural_nll = ((best_lp - lp).max(0.0) * 1000.0).round() as i32;
            approx_lp.entry(surface.clone()).or_insert(lp);
            let (phonetic_pen, mozc_tiebreak, lc_trans, rc_trans) = if let Some(al) =
                aligner.align(&surface)
            {
                if al.unaligned_chars == 0 {
                    clean.insert(surface.clone());
                }
                let p_pen = (al.unaligned_chars as i32) * 2_600
                    + (al.dropped_reading_chars as i32) * 1_200
                    + (al.extra_surface_chars as i32) * 800;
                let m_delta = (al.lattice_cost - best_mozc_cost).max(0);
                // Gentle tie-break, plus an uncapped term when the neural surface breaks up a
                // long word on Mozc's best path (`ば地頭風` for `馬耳東風`) and the gap is large.
                // The gap alone is no evidence: over a long sentence it adds up from ordinary
                // homophone choices.
                let breaks_word = lexical_words.iter().any(|w| !surface.contains(w.as_str()));
                let lexical_excess = if breaks_word {
                    (m_delta - rescore::LEXICAL_GAP).max(0)
                } else {
                    0
                };
                lexical_excess_of
                    .entry(surface.clone())
                    .or_insert(lexical_excess);
                let m_tie =
                    (m_delta / 12).min(1_200).saturating_add(
                        (lexical_excess as f64 * rescore::LEXICAL_SLOPE).round() as i32,
                    );
                let lc =
                    self.best_left_boundary_cost(&left_sources, al.first_pos, al.first_left_id);
                if let Some(lc_val) = lc {
                    best_lc_trans = best_lc_trans.min(lc_val);
                }
                let rc =
                    self.best_right_boundary_cost(al.last_pos, al.last_right_id, &right_targets);
                if let Some(rc_val) = rc {
                    best_rc_trans = best_rc_trans.min(rc_val);
                }
                (p_pen, m_tie, lc, rc)
            } else {
                (0, 0, None, None)
            };
            let fused = base_anchor
                .saturating_add(neural_nll)
                .saturating_add(phonetic_pen)
                .saturating_add(mozc_tiebreak);
            raw_scored.push((surface, fused, lc_trans, rc_trans));
        }

        let mut scored_neural: Vec<(String, i32)> = raw_scored
            .into_iter()
            .map(|(surface, fused, lc_trans, rc_trans)| {
                let lc_pen = match lc_trans {
                    Some(lc) if best_lc_trans < i32::MAX => {
                        ((lc - best_lc_trans).max(0) / 8).min(700)
                    }
                    _ => 0,
                };
                let rc_pen = match rc_trans {
                    Some(rc) if best_rc_trans < i32::MAX => {
                        ((rc - best_rc_trans).max(0) / 6).min(900)
                    }
                    _ => 0,
                };
                (surface, fused.saturating_add(lc_pen).saturating_add(rc_pen))
            })
            .collect();

        // Prefer consistent terminology:
        // 1. Within-sentence: when the best hypothesis already contains a 2-kanji compound and a
        //    close alternative repeats it (e.g. `拡散板...拡散して` vs `各3番...拡散して`).
        // 2. Across context: when a close alternative reuses a 2-kanji compound from nearby
        //    left/right context.
        if let Some((best, _)) = scored_neural.iter().min_by_key(|(_, score)| *score) {
            let terms: HashSet<_> = kanji_pairs(best).collect();
            let ctx_terms: HashSet<_> = kanji_pairs(left_context)
                .chain(kanji_pairs(right_context))
                .collect();
            let count_ctx_matches = |s: &str| -> usize {
                let mut matched = HashSet::new();
                for pair in kanji_pairs(s) {
                    if ctx_terms.contains(&pair) {
                        matched.insert(pair);
                    }
                }
                matched.len()
            };
            let best_ctx_matches = if ctx_terms.is_empty() {
                0
            } else {
                count_ctx_matches(best)
            };
            for (surface, score) in &mut scored_neural {
                let mut seen = HashSet::new();
                if kanji_pairs(surface).any(|pair| terms.contains(&pair) && !seen.insert(pair)) {
                    *score = score.saturating_sub(2_000);
                } else if !ctx_terms.is_empty() && count_ctx_matches(surface) > best_ctx_matches {
                    *score = score.saturating_sub(600);
                }
            }
        }

        crate::collocation::rerank(&mut scored_neural, left_context, right_context, |alt| {
            aligner.align(alt).is_some_and(|a| a.unaligned_chars == 0)
        });
        scored_neural.sort_by_key(|(_, s)| *s);
        let lexical_gap = scored_neural
            .first()
            .and_then(|(surf, _)| lexical_excess_of.get(surf))
            .is_some_and(|excess| *excess > 0);
        self.context_rescore(
            reading,
            left_context,
            right_context,
            lexical_gap,
            &approx_lp,
            best_lp,
            &clean,
            candidates,
            base_anchor.saturating_add(6_500),
            base_anchor,
            &mut scored_neural,
        );

        // Apply word-level learned corrections (`nagamochi-v1`-inspired) on top of the best
        // fused neural surface while preserving the raw surface right behind it. A rewrite
        // leads only if it still reads well in this context; otherwise it comes second.
        if let Some((top_surf, top_score)) = scored_neural.first().cloned()
            && let Some((adapted, probe)) = self.learned_rewrite(reading, &top_surf, memory)
        {
            let score = if self.rewrite_fits(reading, left_context, &top_surf, &adapted, &probe) {
                top_score.saturating_sub(6_000)
            } else {
                top_score.saturating_add(1)
            };
            upsert_candidate(candidates, adapted, score);
        }

        for (surface, score) in scored_neural {
            upsert_candidate(candidates, surface, score);
        }
    }

    /// The learned rewrite of `top` and its probe (see
    /// [`LearningMemory::apply_word_corrections_with_probe`]). A word taught on its own
    /// (`わたなべ` -> `渡部`) also replaces a dictionary homophone of it in a sentence
    /// (`渡辺さんに連絡する` -> `渡部さんに連絡する`).
    fn learned_rewrite(
        &self,
        reading: &str,
        top: &str,
        memory: &LearningMemory,
    ) -> Option<(String, String)> {
        if let Some(found) = memory.apply_word_corrections_with_probe(reading, top) {
            return Some(found);
        }
        for ev in memory.recent_corrections(24) {
            let taught_alone = ev.reading.chars().count() >= 2
                && !ev.accepted.chars().any(|c| ('ぁ'..='ゖ').contains(&c))
                && reading != ev.reading
                && reading.contains(&ev.reading)
                && !top.contains(&ev.accepted);
            if !taught_alone {
                continue;
            }
            let mut homophones: Vec<String> = self
                .dict
                .exact(&ev.reading)
                .into_iter()
                .map(|e| e.surface)
                .filter(|s| *s != ev.accepted && s.chars().any(|c| ('一'..='龯').contains(&c)))
                .collect();
            homophones.sort_by_key(|s| std::cmp::Reverse(s.len()));
            if let Some(word) = homophones.iter().find(|s| top.contains(s.as_str())) {
                let stand_in = crate::learning::stand_in(&ev.reading, &ev.accepted);
                return Some((
                    top.replacen(word.as_str(), &ev.accepted, 1),
                    top.replacen(word.as_str(), &stand_in, 1),
                ));
            }
        }
        None
    }

    /// Whether a learned rewrite of `top` still reads well after `left_context`: its probe may
    /// score at most a margin below `top`. A probe with a katakana stand-in pays for the
    /// unusual spelling too, so it gets a wider margin. Without a scorer, rewrites always lead.
    fn rewrite_fits(
        &self,
        reading: &str,
        left_context: &str,
        top: &str,
        adapted: &str,
        probe: &str,
    ) -> bool {
        if probe == top {
            return true;
        }
        let margin = if probe == adapted {
            rescore::LEARNED_MARGIN
        } else {
            rescore::LEARNED_STAND_IN_MARGIN
        };
        let shared = shared_prefix_chars([top, probe].into_iter());
        let queries: Vec<ScoreQuery> = [top, probe]
            .iter()
            .map(|s| {
                let split = s.char_indices().nth(shared).map_or(s.len(), |(i, _)| i);
                ScoreQuery {
                    reading: reading.to_string(),
                    left_context: left_context.to_string(),
                    prefix: s[..split].to_string(),
                    output: s[split..].to_string(),
                }
            })
            .collect();
        match self.reranker.score_outputs(&queries) {
            Some(v) => v[1] >= v[0] - margin,
            None => true,
        }
    }

    /// Re-score the closest candidates with exact model scores.
    ///
    /// The N-best scores from branched decoding are estimates, branching misses some
    /// readings Mozc knows (`いし` -> `意思`), and the model under-uses the left context on
    /// short homophone choices (`審判の判定に` + `いぎがある` -> `意義`). The pool is the
    /// closest phonetically clean neural candidates plus the best Mozc candidates. Each is
    /// scored with forced decoding:
    /// - `S_ctx`: the exact score given the left context. With a right context, the output is
    ///   scored jointly with the first words that follow, which are added to the input with
    ///   their kanji kept as written (`いし` + `の疎通が難しい` -> `意思の疎通が難しい`).
    /// - context-aware decoding: `S_ctx + λ·(S_ctx − S_noctx)`, which amplifies what the left
    ///   context says about the choice.
    ///
    /// The result replaces the neural evidence for the pool only; the other terms of the
    /// fused score (lattice tie-break, boundaries, collocations) are kept.
    #[allow(clippy::too_many_arguments)]
    fn context_rescore(
        &self,
        reading: &str,
        left_context: &str,
        right_context: &str,
        lexical_gap: bool,
        approx_lp: &HashMap<String, f64>,
        best_lp: f64,
        clean: &HashSet<String>,
        mozc: &[Candidate],
        mozc_band: i32,
        base_anchor: i32,
        scored: &mut Vec<(String, i32)>,
    ) {
        let has_left = !left_context.trim().is_empty();
        let rc = right_context_prefix(right_context, rescore::RIGHT_CONTEXT_CHARS);
        let read_len = reading.chars().count();
        let contextual = (has_left || !rc.is_empty()) && read_len <= rescore::MAX_READING;
        // A large lattice gap means Mozc's best path is worth an exact score even without
        // context; it is rare, so the longer limit costs little.
        let lexical = lexical_gap && read_len <= rescore::LEXICAL_MAX_READING;
        if !contextual && !lexical {
            return;
        }
        let Some(top_score) = scored.first().map(|(_, s)| *s) else {
            return;
        };
        // (surface, score without its neural evidence)
        let mut pool: Vec<(String, i32)> = scored
            .iter()
            .filter(|(surf, score)| {
                *score - top_score <= rescore::WINDOW
                    && clean.contains(surf)
                    && approx_lp.contains_key(surf)
            })
            .take(rescore::NEURAL_POOL)
            .map(|(surf, score)| {
                let nll = ((best_lp - approx_lp[surf]).max(0.0) * 1000.0).round() as i32;
                (surf.clone(), score.saturating_sub(nll))
            })
            .collect();
        if pool.is_empty() {
            return;
        }
        let mut mozc_sorted: Vec<&Candidate> = mozc.iter().collect();
        mozc_sorted.sort_by_key(|c| c.score);
        let mut added = 0;
        for cand in mozc_sorted {
            if added >= rescore::MOZC_POOL {
                break;
            }
            let rel = cand.score - mozc_band;
            if rel > rescore::MOZC_MAX_REL {
                break;
            }
            if cand.surface.is_empty() || pool.iter().any(|(s, _)| *s == cand.surface) {
                continue;
            }
            let m_tie = (rel.max(0) * 8 / 12).min(1_200);
            pool.push((cand.surface.clone(), base_anchor.saturating_add(m_tie)));
            added += 1;
        }
        if pool.len() < 2 {
            return;
        }
        let input = format!("{reading}{rc}");
        let cad = has_left && rescore::CAD_LAMBDA > 0.0;
        // The zenz tokenizer is character-level, so a prefix every candidate shares scores the
        // same for all of them and cancels out of the comparison: keep it in the cached prompt.
        let shared = shared_prefix_chars(pool.iter().map(|(s, _)| s.as_str()));
        let mut queries: Vec<ScoreQuery> = Vec::with_capacity(pool.len() * 2);
        for ctx in [left_context, ""].into_iter().take(if cad { 2 } else { 1 }) {
            for (surf, _) in &pool {
                let split = surf
                    .char_indices()
                    .nth(shared)
                    .map_or(surf.len(), |(i, _)| i);
                queries.push(ScoreQuery {
                    reading: input.clone(),
                    left_context: ctx.to_string(),
                    prefix: surf[..split].to_string(),
                    output: format!("{}{rc}", &surf[split..]),
                });
            }
        }
        let Some(scores) = self.reranker.score_outputs(&queries) else {
            return;
        };
        let (with_ctx, no_ctx) = scores.split_at(pool.len());
        let mut total = with_ctx.to_vec();
        for (t, (c, n)) in total.iter_mut().zip(with_ctx.iter().zip(no_ctx)) {
            *t += rescore::CAD_LAMBDA * (c - n);
        }
        let best_total = total.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        for ((surf, base), t) in pool.into_iter().zip(total) {
            let nll = ((best_total - t) * 1000.0).min(30_000.0).round() as i32;
            let new_score = base.saturating_add(nll);
            if let Some(slot) = scored.iter_mut().find(|(s, _)| *s == surf) {
                slot.1 = new_score;
            } else {
                scored.push((surf, new_score));
            }
        }
        scored.sort_by_key(|(_, s)| *s);
    }

    /// Look up Mozc `(right_id, Pos)` sources for the trailing morpheme of `left_context` in O(1)
    /// (covers trailing kana particles/auxiliaries/punctuation like `を`, `が`, `に`, `の`, `で`, `、`).
    fn trailing_left_context_sources(&self, left_context: &str) -> Vec<(u16, Pos)> {
        let trimmed = left_context.trim_end();
        if trimmed.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let char_starts: Vec<usize> = trimmed.char_indices().map(|(i, _)| i).collect();
        let max_back = char_starts.len().min(4);
        for back in 1..=max_back {
            let slice = &trimmed[char_starts[char_starts.len() - back]..];
            self.dict.common_prefix_visit_full(
                slice,
                8,
                |w_read, w_surf, pos, _lid, rid, _cost| {
                    if w_read == slice
                        && w_surf == w_read
                        && !out.iter().any(|&(r, p)| r == rid && p == pos)
                    {
                        out.push((rid, pos));
                    }
                },
            );
        }
        out
    }

    fn best_left_boundary_cost(
        &self,
        left_sources: &[(u16, Pos)],
        first_pos: Pos,
        first_lid: u16,
    ) -> Option<i32> {
        if left_sources.is_empty() || first_pos == Pos::Bos {
            return None;
        }
        left_sources
            .iter()
            .map(|&(rid, pos)| self.trans_cost(pos, rid, first_pos, first_lid))
            .min()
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
                let mut ctx =
                    String::with_capacity(left_context.len() + left_surf.len() + u_surf.len());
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

        // Store each dictionary edge once. Only survivors of beam pruning
        // need a backpointer in the arena, regardless of how many edges follow.
        #[derive(Clone, Copy)]
        struct Path {
            cost: i32,
            right_id: u16,
            edge: usize,
            parent: Option<usize>,
        }
        let mut edges = Vec::<Segment>::new();
        let mut paths = Vec::<Path>::new();
        let mut states = vec![Vec::<Path>::new(); n + 1];

        let max_per_prefix = if self.conn.is_some() { 24 } else { 16 };
        let bucket_cap = beam * 3;

        // Prune once all incoming paths are known. Stable sorting retains
        // the original beam order for equal scores.
        let prune = |bucket: &mut Vec<Path>| {
            if bucket.len() > bucket_cap {
                bucket.sort_by_key(|p| p.cost);
                bucket.truncate(bucket_cap);
            }
        };

        for i in 0..n {
            let start_byte = boundaries[i];
            let suffix = &reading[start_byte..];

            let mut outgoing = Vec::new();

            // Dictionary entries matching a prefix starting at `start_byte`.
            self.dict.common_prefix_visit_full(
                suffix,
                max_per_prefix,
                |r, s, pos, lid, rid, cost| {
                    let end_byte = start_byte + r.len();
                    if let Ok(end_idx) = boundaries.binary_search(&end_byte) {
                        let adj = memory.cost_adjustment(r, s);
                        outgoing.push((end_idx, lid, rid, edges.len()));
                        edges.push(Segment {
                            reading: r.to_string(),
                            surface: s.to_string(),
                            pos,
                            cost: cost + adj,
                        });
                    }
                },
            );

            // Always allow single-char passthrough fallback (low cost for punctuation/ASCII/digits).
            let end_byte = boundaries[i + 1];
            let ch_str = &reading[start_byte..end_byte];
            let ch = ch_str.chars().next().unwrap();
            let (fallback_pos, fallback_cost) = if is_passthrough_punct_or_ascii(ch) {
                (Pos::Punct, 2500)
            } else {
                (Pos::Other, 11000)
            };
            outgoing.push((i + 1, 0, 0, edges.len()));
            edges.push(Segment {
                reading: ch_str.to_owned(),
                surface: ch_str.to_owned(),
                pos: fallback_pos,
                cost: fallback_cost,
            });

            let mut current = std::mem::take(&mut states[i]);
            prune(&mut current);
            let mut extend = |parent, cost, pos, right_id| {
                for &(end, lid, rid, edge) in &outgoing {
                    let seg = &edges[edge];
                    let transition = self.trans_cost(pos, right_id, seg.pos, lid);
                    states[end].push(Path {
                        cost: cost + transition + seg.cost,
                        right_id: rid,
                        edge,
                        parent,
                    });
                }
            };
            if i == 0 {
                extend(None, 0, Pos::Bos, 0);
            }
            for path in current {
                extend(
                    Some(paths.len()),
                    path.cost,
                    edges[path.edge].pos,
                    path.right_id,
                );
                paths.push(path);
            }
        }

        let mut finals = std::mem::take(&mut states[n]);
        prune(&mut finals);
        let mut results = Vec::with_capacity(finals.len());
        for path in finals {
            let eos = self.trans_cost(edges[path.edge].pos, path.right_id, Pos::Eos, 0);
            let mut segments = vec![edges[path.edge].clone()];
            let mut parent = path.parent;
            while let Some(index) = parent {
                let prev = paths[index];
                segments.push(edges[prev.edge].clone());
                parent = prev.parent;
            }
            segments.reverse();
            results.push(Candidate {
                surface: segments.iter().map(|s| s.surface.as_str()).collect(),
                segments,
                score: path.cost + eos,
            });
        }

        results.sort_by_key(|c| c.score);
        dedup_preserve_order(&mut results);
        results.truncate(beam);
        results
    }
}

/// Characters shared at the start of every surface, leaving at least one character of each.
fn shared_prefix_chars<'a>(mut surfaces: impl Iterator<Item = &'a str>) -> usize {
    let Some(first) = surfaces.next() else {
        return 0;
    };
    let first: Vec<char> = first.chars().collect();
    let mut shared = first.len();
    for s in surfaces {
        let len = s.chars().count();
        let common = s.chars().zip(&first).take_while(|(a, b)| a == *b).count();
        shared = shared.min(common).min(len.saturating_sub(1));
    }
    shared.min(first.len().saturating_sub(1))
}

/// The first words of `right_context` used for joint scoring: up to `max_chars` characters,
/// stopping before sentence punctuation or a line break.
fn right_context_prefix(right_context: &str, max_chars: usize) -> String {
    right_context
        .trim_start()
        .chars()
        .take_while(|c| !matches!(c, '。' | '！' | '？' | '!' | '?' | '\n' | '\r'))
        .take(max_chars)
        .collect()
}

/// Remove duplicate surfaces (even non-adjacent) while preserving rank order.
fn dedup_preserve_order(candidates: &mut Vec<Candidate>) {
    let mut seen = HashSet::with_capacity(candidates.len());
    candidates.retain(|c| seen.insert(c.surface.clone()));
}

fn kanji_pairs(text: &str) -> impl Iterator<Item = (char, char)> + '_ {
    text.chars()
        .zip(text.chars().skip(1))
        .filter(|&(a, b)| ('一'..='龯').contains(&a) && ('一'..='龯').contains(&b) && a != b)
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
            '、' | '。'
                | '，'
                | '．'
                | '・'
                | '（'
                | '）'
                | '「'
                | '」'
                | '『'
                | '』'
                | '【'
                | '】'
                | '！'
                | '？'
                | '：'
                | '；'
                | 'ー'
                | '〜'
                | '　'
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_compound_coherence_and_left_boundary_break_ties() {
        struct TieReranker;
        impl NeuralReranker for TieReranker {
            fn rerank(&self, _: &str, _: &str, _: &str, _: &LearningMemory, _: &mut [Candidate]) {}
            fn generate_neural_candidates(
                &self,
                _: &str,
                _: &str,
                _: &str,
                _: &LearningMemory,
            ) -> Option<Vec<(String, f64)>> {
                Some(vec![
                    ("拡散盤にて".to_string(), -1.0),
                    ("拡散板にて".to_string(), -1.2),
                ])
            }
        }

        let dict = Dictionary::from_tsv_str(
            "かくさんばん\t拡散盤\tnoun\t3000\n\
             かくさんばん\t拡散板\tnoun\t3000\n\
             にて\tにて\tparticle\t1500\n",
        );
        let conv = Converter::new(dict, TieReranker);
        let mem = LearningMemory::default();
        // Left context already contains the compound `拡散板`, gently preferring consistency.
        let cands = conv.convert("かくさんばんにて", "この拡散板を使って", "", &mem, 4);
        assert_eq!(cands[0].surface, "拡散板にて");
    }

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
        assert_eq!(
            conv.split_clauses("はしをわたる", &mem),
            vec!["はしを", "わたる"]
        );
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
    fn contextual_variant_requires_phonetic_coverage_and_respects_learning() {
        let dict = Dictionary::from_tsv_str("かねつ\t加熱\tnoun\t3000\nかねつ\t過熱\tnoun\t3600\n");
        let conv = Converter::new(dict, MockNeural(vec![("加熱".into(), -0.2)]));
        let mut mem = LearningMemory::default();
        let variants = conv.convert("かねつ", "競争の", "", &mem, 5);
        assert_eq!(variants[0].surface, "過熱");
        assert!(variants.iter().any(|c| c.surface == "加熱"));
        assert_eq!(
            conv.convert("かねつ", "材料を", "", &mem, 5)[0].surface,
            "加熱"
        );
        assert!(
            !conv
                .convert("ねつ", "競争の", "", &mem, 5)
                .iter()
                .any(|c| c.surface == "過熱")
        );
        mem.record_correction("かねつ", "過熱", "加熱");
        assert_eq!(
            conv.convert("かねつ", "競争の", "", &mem, 5)[0].surface,
            "加熱"
        );
    }

    #[test]
    fn beam_backtracking_keeps_ties_and_reconstructs_long_segments() {
        let dict =
            Dictionary::from_tsv_str("あ\t亜\tnoun\t100\nあ\t阿\tnoun\t100\nい\t伊\tnoun\t100\n");
        let conv = Converter::new(dict, NoopReranker);
        let input = format!("あ{}。", "い".repeat(72));
        let candidates = conv.convert(&input, "", "", &LearningMemory::default(), 2);
        assert_eq!(candidates.len(), 2);
        for (candidate, initial) in candidates.iter().zip(['亜', '阿']) {
            assert_eq!(candidate.surface, format!("{initial}{}。", "伊".repeat(72)));
            assert_eq!(
                candidate
                    .segments
                    .iter()
                    .map(|s| s.reading.as_str())
                    .collect::<String>(),
                input
            );
        }
    }

    #[test]
    fn consistent_compounds_break_close_homophone_ties() {
        let dict = Dictionary::from_tsv_str(
            "こうしょう\t交渉\tnoun\t3000\nこうしょう\t高尚\tnoun\t3000\nと\tと\tparticle\t1500\n",
        );
        let conv = Converter::new(
            dict,
            MockNeural(vec![
                ("高尚と交渉".into(), -1.0),
                ("交渉と交渉".into(), -1.5),
            ]),
        );
        let cands = conv.convert(
            "こうしょうとこうしょう",
            "",
            "",
            &LearningMemory::default(),
            5,
        );
        assert_eq!(cands[0].surface, "交渉と交渉");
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
        assert_eq!(
            conv.live_draft("ことは", "", &mem).as_deref(),
            Some("Kotoha")
        );
    }

    #[test]
    fn right_context_boundary_breaks_neural_tie() {
        let dict = Dictionary::from_tsv_str(
            "はし\t橋\tnoun\t3000\nはし\t走る\tverb\t3000\nを\tを\tparticle\t1500\n",
        );
        // Tie between Noun (`橋`) and Verb (`走る`) right before particle `を` (`Noun -> Particle` cost 50 vs `Verb -> Particle` cost 200).
        let neural = MockNeural(vec![("走る".to_string(), -2.0), ("橋".to_string(), -2.01)]);
        let conv = Converter::new(dict, neural);
        let mem = LearningMemory::default();
        let cands = conv.convert("はし", "", "を渡る", &mem, 5);
        assert_eq!(cands[0].surface, "橋");
    }

    /// Neural mock with exact scoring: `score(query)` gives the forced log-likelihood of
    /// `prefix + output`, and every query is recorded.
    struct ScoringNeural {
        nbest: Vec<(String, f64)>,
        score: fn(&ScoreQuery) -> f64,
        seen: std::cell::RefCell<Vec<ScoreQuery>>,
    }
    impl ScoringNeural {
        fn new(nbest: &[(&str, f64)], score: fn(&ScoreQuery) -> f64) -> Self {
            Self {
                nbest: nbest.iter().map(|(s, lp)| (s.to_string(), *lp)).collect(),
                score,
                seen: Default::default(),
            }
        }
    }
    impl NeuralReranker for ScoringNeural {
        fn rerank(&self, _: &str, _: &str, _: &str, _: &LearningMemory, _: &mut [Candidate]) {}
        fn generate_neural_candidates(
            &self,
            _: &str,
            _: &str,
            _: &str,
            _: &LearningMemory,
        ) -> Option<Vec<(String, f64)>> {
            Some(self.nbest.clone())
        }
        fn score_outputs(&self, queries: &[ScoreQuery]) -> Option<Vec<f64>> {
            self.seen.borrow_mut().extend(queries.iter().cloned());
            Some(queries.iter().map(self.score).collect())
        }
    }

    fn full(q: &ScoreQuery) -> String {
        format!("{}{}", q.prefix, q.output)
    }

    #[test]
    fn context_aware_rescoring_amplifies_left_context() {
        let dict = Dictionary::from_tsv_str("いぎ\t意義\tnoun\t3000\nいぎ\t異議\tnoun\t3100\n");
        // The model barely uses the context: 異議 gains 2.4 nats from it, 意義 loses 0.15.
        let neural = ScoringNeural::new(&[("意義", -0.2), ("異議", -1.9)], |q| {
            match (full(q).as_str(), q.left_context.is_empty()) {
                ("意義", false) => -0.2,
                ("異議", false) => -1.9,
                ("意義", true) => -0.05,
                (_, _) => -4.3,
            }
        });
        let conv = Converter::new(dict, neural);
        let mem = LearningMemory::default();
        assert_eq!(
            conv.convert("いぎ", "審判の判定に", "", &mem, 5)[0].surface,
            "異議"
        );
        // Without context nothing is re-scored.
        conv.reranker.seen.borrow_mut().clear();
        assert_eq!(conv.convert("いぎ", "", "", &mem, 5)[0].surface, "意義");
        assert!(conv.reranker.seen.borrow().is_empty());
    }

    #[test]
    fn right_context_is_scored_jointly_and_mozc_joins_the_pool() {
        let dict = Dictionary::from_tsv_str("いし\t意思\tnoun\t3000\nいし\t医師\tnoun\t3200\n");
        // Branching never produced 意思; only Mozc has it.
        let neural = ScoringNeural::new(&[("医師", -0.3)], |q| {
            if full(q).starts_with("意思") {
                -0.35
            } else {
                -1.8
            }
        });
        let conv = Converter::new(dict, neural);
        let mem = LearningMemory::default();
        let cands = conv.convert("いし", "", "の疎通が難しい。", &mem, 5);
        assert_eq!(cands[0].surface, "意思");
        let seen = conv.reranker.seen.borrow();
        assert!(!seen.is_empty());
        assert!(seen.iter().all(|q| q.reading == "いしの疎通が難しい"
            && q.output.ends_with("の疎通が難しい")
            && q.left_context.is_empty()));
    }

    #[test]
    fn lexical_gap_brings_back_a_word_mozc_knows() {
        let dict = Dictionary::from_tsv_str(
            "ごりむちゅう\t五里霧中\tnoun\t3000\n\
             ごり\tゴリ\tnoun\t7000\n\
             む\t無\tnoun\t7000\n\
             ちゅう\t中\tnoun\t7000\n",
        );
        let neural = ScoringNeural::new(&[("ゴリ無中", -0.9)], |q| {
            if full(q) == "五里霧中" {
                -2.1
            } else {
                -0.9
            }
        });
        let conv = Converter::new(dict, neural);
        let mem = LearningMemory::default();
        assert_eq!(
            conv.convert("ごりむちゅう", "", "", &mem, 5)[0].surface,
            "五里霧中"
        );
    }

    #[test]
    fn learned_word_leads_only_where_it_reads_as_a_sentence() {
        let dict = Dictionary::from_tsv_str(
            "こと\t事\tnoun\t3000\nこと\tこと\tnoun\t2900\nは\tは\tparticle\t1000\n\
             で\tで\tparticle\t1000\nしっ\t知っ\tverb\t3000\nいる\tいる\tverb\t2000\n\
             にゅうりょく\t入力\tnoun\t3000\nする\tする\tverb\t2000\n",
        );
        let mut mem = LearningMemory::default();
        mem.record_correction("ことは", "ことは", "Kotoha");
        // The probe writes `Kotoha` as `コトハ`; before a verb it no longer reads as Japanese.
        let score: fn(&ScoreQuery) -> f64 = |q| {
            let s = full(q);
            if s.contains("コトハ知") {
                -10.7
            } else if s.contains("コトハ") {
                -6.1
            } else {
                -0.4
            }
        };
        let conv = Converter::new(
            dict.clone(),
            ScoringNeural::new(&[("そのことは知っている", -0.2)], score),
        );
        let cands = conv.convert("そのことはしっている", "", "", &mem, 5);
        assert_eq!(cands[0].surface, "そのことは知っている");
        assert_eq!(cands[1].surface, "そのKotoha知っている");

        let conv = Converter::new(
            dict,
            ScoringNeural::new(&[("ことはで入力する", -0.5)], score),
        );
        let cands = conv.convert("ことはでにゅうりょくする", "", "", &mem, 5);
        assert_eq!(cands[0].surface, "Kotohaで入力する");
    }

    #[test]
    fn word_taught_alone_replaces_its_homophone_in_sentences() {
        let dict = Dictionary::from_tsv_str(
            "わたなべ\t渡辺\tnoun\t3000\nわたなべ\t渡部\tnoun\t3500\nさん\tさん\tsuffix\t1000\n\
             に\tに\tparticle\t1000\nれんらく\t連絡\tnoun\t3000\nする\tする\tverb\t2000\n",
        );
        let mut mem = LearningMemory::default();
        mem.record_correction("わたなべ", "ワタナベ", "渡部");
        let neural = ScoringNeural::new(&[("渡辺さんに連絡する", -0.8)], |q| {
            if full(q).starts_with("渡部") {
                -1.6
            } else {
                -0.8
            }
        });
        let conv = Converter::new(dict, neural);
        let cands = conv.convert("わたなべさんにれんらくする", "", "", &mem, 5);
        assert_eq!(cands[0].surface, "渡部さんに連絡する");
    }

    #[test]
    fn shared_prefix_and_right_context_prefix() {
        assert_eq!(
            shared_prefix_chars(["その事は", "そのことは"].into_iter()),
            2
        );
        // At least one character of each surface stays to be scored.
        assert_eq!(shared_prefix_chars(["彼", "彼は"].into_iter()), 0);
        assert_eq!(shared_prefix_chars(["彼が", "彼は"].into_iter()), 1);
        assert_eq!(
            right_context_prefix("  の疎通が難しい。次の文", 8),
            "の疎通が難しい"
        );
        assert_eq!(right_context_prefix("を読んだ", 2), "を読");
    }
}
