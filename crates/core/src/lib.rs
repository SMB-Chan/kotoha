//! Core Japanese kana-kanji conversion engine for `linuxime`.
//!
//! Architecture focuses on **conversion accuracy** through:
//! 1. Stateless romaji-to-hiragana evaluation (`romaji`)
//! 2. Safe UTF-8 context tracking with Wayland 4000-byte handling + IME-side fallback buffer (`context`)
//! 3. Fast prefix-indexed dictionary lookup & TSV loader (`dict`)
//! 4. Post-commit correction memory inspired by `nagamochi-v1` (`learning`)
//! 5. Lattice Viterbi draft generation + pluggable `NeuralReranker` trait (Zenzai-style draft-and-rerank) (`converter`)
//! 6. Clean input state machine (`state`)

pub mod align;
mod collocation;
pub mod config;
pub mod context;
pub mod converter;
pub mod dict;
pub mod kana;
pub mod learning;
pub mod rewriter;
pub mod romaji;
pub mod state;
pub mod zenz;

pub use align::{AlignmentScore, ReadingAligner};
pub use config::{CandidateTheme, Config, PunctuationStyle, SpaceWidth};
pub use context::ContextBuffer;
pub use converter::{
    Candidate, ContextHintReranker, Converter, NeuralReranker, NoopReranker, ScoreQuery, Segment,
};
pub use dict::{ConnectionMatrix, DictEntry, Dictionary, EntryRef, Pos};
pub use kana::{
    ascii_to_fullwidth, hiragana_to_katakana, katakana_to_hiragana, to_halfwidth_katakana,
};
pub use learning::{CorrectionEvent, LearningMemory};
pub use rewriter::{
    CivilDateTime, append_smart_candidates, dynamic_candidates, dynamic_candidates_with_raw,
    eval_math_expr,
};
pub use romaji::RomajiConverter;
pub use state::{EngineOutput, ImeMode, ImeState, InputScriptMode, KeyEvent, SpecialKey};
pub use zenz::{
    CascadeZenz, ZenzClient, ZenzConfig, ZenzServer, build_zenz_prompt, sanitize_neural_output,
};
