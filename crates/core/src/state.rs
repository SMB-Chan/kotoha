//! IME input state machine (`Empty` -> `Composing` -> `Conversion`) with:
//! - Dual-model **Live Conversion** (`xsmall` live draft while typing, `small` on `Space`)
//! - **Clause-by-clause conversion** (`Left`/`Right`) and **clause resizing** (`Shift+Left`/`Shift+Right`)
//! - Automatic **post-commit correction** detection (`nagamochi-v1`-inspired learning loop)
//! - Direct (`A`) / Hiragana (`あ`) mode toggle, `F6`/`F7`/`F10`, and `1`–`9` candidate quick-pick.

use crate::config::{Config, SpaceWidth};
use crate::context::ContextBuffer;
use crate::converter::{Candidate, Converter, NeuralReranker};
use crate::kana::{
    ascii_to_fullwidth, hiragana_to_katakana, katakana_to_hiragana, to_halfwidth_katakana,
};
use crate::learning::LearningMemory;
use crate::rewriter::{CivilDateTime, append_smart_candidates};
use crate::romaji::RomajiConverter;

/// Current composition state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImeMode {
    Empty,
    Composing,
    /// Inline English word started via `Shift+Letter` (e.g. `Rust`, `GitHub`, `API`)
    /// without toggling out of Hiragana mode!
    EnglishWord,
    Conversion,
}

/// Top-level input script mode (Hiragana `あ` vs Direct ASCII `A`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputScriptMode {
    Hiragana,
    Direct,
}

/// Abstract key event decoupled from Wayland/Fcitx5/IBus specifics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyEvent {
    Char(char),
    Special(SpecialKey),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpecialKey {
    Space,
    Enter,
    Backspace,
    Delete,
    Home,
    End,
    Escape,
    Tab,
    Up,
    Down,
    PageUp,
    PageDown,
    Left,
    Right,
    ShiftLeft,
    ShiftRight,
    F6,
    F7,
    F8,
    F9,
    F10,
    ToggleMode,
    SetHiragana,
    SetDirect,
    ToggleLive,
    Reconvert,
}

/// Output produced by handling a key event.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EngineOutput {
    pub consumed: bool,
    pub direct: bool,
    pub live: bool,
    pub preedit: String,
    /// Caret position (in Unicode scalar values) inside `preedit`.
    pub preedit_cursor: usize,
    /// Optional character range `[start, end)` within `preedit` for thick-underline clause focus.
    pub focus_range: Option<(usize, usize)>,
    /// Optional `(offset_chars, n_chars)` telling the frontend to delete surrounding text
    /// (used for `Ctrl+R` reconversion).
    pub delete_surrounding: Option<(i32, u32)>,
    pub commit: Option<String>,
    pub candidates: Vec<String>,
    pub selected_candidate: usize,
}

#[derive(Debug, Clone)]
struct ClauseState {
    reading: String,
    candidates: Vec<Candidate>,
    selected: usize,
}

impl ClauseState {
    fn current_surface(&self) -> &str {
        self.candidates
            .get(self.selected)
            .map(|c| c.surface.as_str())
            .unwrap_or(self.reading.as_str())
    }
}

/// Tracks the most recent commit so an immediate correction can be detected.
#[derive(Debug, Clone)]
struct LastCommit {
    reading: String,
    surface: String,
}

/// Window-local state. Dictionary, learning memory and configuration stay shared.
pub struct InputSession {
    context: ContextBuffer,
    mode: ImeMode,
    script_mode: InputScriptMode,
    raw_romaji: String,
    raw_cursor: usize,
    hiragana: String,
    hiragana_cursor: usize,
    live_kana_len: usize,
    live_preview: String,
    candidates: Vec<Candidate>,
    selected: usize,
    clauses: Vec<ClauseState>,
    focused_clause: usize,
    last_commit: Option<LastCommit>,
    pending_correction: Option<LastCommit>,
}

impl Default for InputSession {
    fn default() -> Self {
        Self {
            context: ContextBuffer::default(),
            mode: ImeMode::Empty,
            script_mode: InputScriptMode::Hiragana,
            raw_romaji: String::new(),
            raw_cursor: 0,
            hiragana: String::new(),
            hiragana_cursor: 0,
            live_kana_len: 0,
            live_preview: String::new(),
            candidates: Vec::new(),
            selected: 0,
            clauses: Vec::new(),
            focused_clause: 0,
            last_commit: None,
            pending_correction: None,
        }
    }
}

/// Full IME engine session wrapping state machine, context, clause editor, and learning memory.
pub struct ImeState<R: NeuralReranker> {
    pub converter: Converter<R>,
    pub context: ContextBuffer,
    pub memory: LearningMemory,
    pub config: Config,
    mode: ImeMode,
    script_mode: InputScriptMode,
    live_conversion: bool,
    raw_romaji: String,
    raw_cursor: usize,
    hiragana: String,
    hiragana_cursor: usize,
    live_kana_len: usize,
    live_preview: String,
    candidates: Vec<Candidate>,
    selected: usize,
    clauses: Vec<ClauseState>,
    focused_clause: usize,
    last_commit: Option<LastCommit>,
    pending_correction: Option<LastCommit>,
}

impl<R: NeuralReranker> ImeState<R> {
    pub fn new(converter: Converter<R>) -> Self {
        Self {
            converter,
            context: ContextBuffer::default(),
            memory: LearningMemory::default(),
            config: Config::default(),
            mode: ImeMode::Empty,
            script_mode: InputScriptMode::Hiragana,
            live_conversion: false,
            raw_romaji: String::new(),
            raw_cursor: 0,
            hiragana: String::new(),
            hiragana_cursor: 0,
            live_kana_len: 0,
            live_preview: String::new(),
            candidates: Vec::new(),
            selected: 0,
            clauses: Vec::new(),
            focused_clause: 0,
            last_commit: None,
            pending_correction: None,
        }
    }

    /// Apply user configuration (punctuation style, space width, live conversion).
    pub fn apply_config(&mut self, config: Config) {
        self.set_live_conversion(config.live_conversion);
        self.config = config;
    }

    /// Enable or disable macOS/azooKey-style live conversion while typing.
    pub fn set_live_conversion(&mut self, enabled: bool) {
        self.live_conversion = enabled;
        self.config.live_conversion = enabled;
        if !enabled {
            self.live_preview.clear();
            self.live_kana_len = 0;
        }
    }

    pub fn live_conversion(&self) -> bool {
        self.live_conversion
    }

    pub fn mode(&self) -> ImeMode {
        self.mode
    }

    pub fn script_mode(&self) -> InputScriptMode {
        self.script_mode
    }

    pub fn set_script_mode(&mut self, mode: InputScriptMode) {
        self.script_mode = mode;
    }

    pub fn exchange_session(&mut self, mut session: InputSession) -> InputSession {
        std::mem::swap(&mut self.context, &mut session.context);
        std::mem::swap(&mut self.mode, &mut session.mode);
        std::mem::swap(&mut self.script_mode, &mut session.script_mode);
        std::mem::swap(&mut self.raw_romaji, &mut session.raw_romaji);
        std::mem::swap(&mut self.raw_cursor, &mut session.raw_cursor);
        std::mem::swap(&mut self.hiragana, &mut session.hiragana);
        std::mem::swap(&mut self.hiragana_cursor, &mut session.hiragana_cursor);
        std::mem::swap(&mut self.live_kana_len, &mut session.live_kana_len);
        std::mem::swap(&mut self.live_preview, &mut session.live_preview);
        std::mem::swap(&mut self.candidates, &mut session.candidates);
        std::mem::swap(&mut self.selected, &mut session.selected);
        std::mem::swap(&mut self.clauses, &mut session.clauses);
        std::mem::swap(&mut self.focused_clause, &mut session.focused_clause);
        std::mem::swap(&mut self.last_commit, &mut session.last_commit);
        std::mem::swap(
            &mut self.pending_correction,
            &mut session.pending_correction,
        );
        if !self.live_conversion {
            self.live_preview.clear();
            self.live_kana_len = 0;
        }
        session
    }

    pub fn conversion_reading(&self) -> Option<String> {
        (self.mode == ImeMode::Composing
            && !self.raw_romaji.starts_with('=')
            && !self.raw_romaji.ends_with('='))
        .then(|| RomajiConverter::flush(&self.raw_romaji))
    }

    /// Clear active preedit/conversion buffer without wiping `ime_history`.
    pub fn clear_preedit_only(&mut self) {
        self.reset_buffer();
    }

    /// Update surrounding text reported by Wayland/IBus (safe UTF-8 byte offset).
    pub fn set_surrounding_text(&mut self, text: &str, cursor_byte: usize) {
        self.context.update_surrounding(text, cursor_byte);
    }

    /// Update surrounding text with selection anchor (enables `Ctrl+R` reconversion of selected words).
    pub fn set_surrounding_text_with_anchor(
        &mut self,
        text: &str,
        cursor_byte: usize,
        anchor_byte: usize,
    ) {
        self.context
            .update_surrounding_with_anchor(text, cursor_byte, anchor_byte);
    }

    /// Reset active composition state (e.g., on focus_out or IBus reset).
    pub fn reset(&mut self) {
        self.reset_buffer();
        self.context = ContextBuffer::default();
        self.last_commit = None;
        self.pending_correction = None;
    }

    /// Select candidate at `index` (e.g., mouse click or digit key on IBus lookup table).
    pub fn select_candidate(&mut self, index: usize) -> EngineOutput {
        if self.mode != ImeMode::Conversion {
            return self.snapshot(false, None);
        }
        if !self.clauses.is_empty() {
            if let Some(cl) = self.clauses.get_mut(self.focused_clause) {
                if index < cl.candidates.len() {
                    cl.selected = index;
                }
            }
            // Advance focus to next clause or commit if on last clause.
            if self.focused_clause + 1 < self.clauses.len() {
                self.focused_clause += 1;
                return self.snapshot(true, None);
            }
            return self.commit_clauses();
        }
        if index < self.candidates.len() {
            self.selected = index;
            let chosen = self.candidates[self.selected].surface.clone();
            let reading = self.hiragana.clone();
            self.commit_text(reading, chosen)
        } else {
            self.snapshot(false, None)
        }
    }

    pub fn handle_key(&mut self, event: KeyEvent) -> EngineOutput {
        // Handle global mode toggle keys first.
        match event {
            KeyEvent::Special(SpecialKey::ToggleLive) => {
                self.set_live_conversion(!self.live_conversion);
                if self.live_conversion && self.mode == ImeMode::Composing {
                    self.refresh_composing_buffer();
                }
                return self.snapshot(true, None);
            }
            KeyEvent::Special(SpecialKey::ToggleMode) => {
                let commit = if self.mode != ImeMode::Empty {
                    let text = self.current_composing_or_conversion_text();
                    let r = RomajiConverter::flush(&self.raw_romaji);
                    self.commit_text(r, text).commit
                } else {
                    None
                };
                self.script_mode = match self.script_mode {
                    InputScriptMode::Hiragana => InputScriptMode::Direct,
                    InputScriptMode::Direct => InputScriptMode::Hiragana,
                };
                return self.snapshot(true, commit);
            }
            KeyEvent::Special(SpecialKey::SetHiragana) => {
                self.script_mode = InputScriptMode::Hiragana;
                return self.snapshot(true, None);
            }
            KeyEvent::Special(SpecialKey::SetDirect) => {
                let commit = if self.mode != ImeMode::Empty {
                    let text = self.current_composing_or_conversion_text();
                    let r = RomajiConverter::flush(&self.raw_romaji);
                    self.commit_text(r, text).commit
                } else {
                    None
                };
                self.script_mode = InputScriptMode::Direct;
                return self.snapshot(true, commit);
            }
            _ => {}
        }

        if self.script_mode == InputScriptMode::Direct {
            return EngineOutput {
                consumed: false,
                direct: true,
                live: self.live_conversion,
                ..Default::default()
            };
        }

        match (self.mode, event) {
            (ImeMode::Empty, KeyEvent::Char(ch))
                if self.config.shift_english_mode && ch.is_ascii_uppercase() =>
            {
                self.mode = ImeMode::EnglishWord;
                self.insert_romaji_char(ch);
                self.snapshot(true, None)
            }
            (ImeMode::Empty, KeyEvent::Char(ch)) if is_composing_trigger(ch) => {
                self.mode = ImeMode::Composing;
                self.insert_romaji_char(ch);
                self.refresh_composing_buffer();
                self.snapshot(true, None)
            }
            (ImeMode::EnglishWord, KeyEvent::Char(ch))
                if ch.is_ascii_alphanumeric()
                    || matches!(ch, '_' | '-' | '.' | '/' | ':' | '+' | '#' | '@') =>
            {
                self.insert_romaji_char(ch);
                self.snapshot(true, None)
            }
            // Japanese punctuation after an English word (e.g. `Rust,` or `GitHub[`)
            // auto-commits the English word AND immediately starts composing the punctuation.
            (ImeMode::EnglishWord, KeyEvent::Char(ch @ (',' | '[' | ']'))) => {
                let word = self.raw_romaji.clone();
                let committed = self.commit_text(word.clone(), word).commit;
                self.mode = ImeMode::Composing;
                self.insert_romaji_char(ch);
                self.refresh_composing_buffer();
                self.snapshot(true, committed)
            }
            (ImeMode::EnglishWord, KeyEvent::Special(SpecialKey::Left)) => {
                if self.raw_cursor > 0 {
                    self.raw_cursor -= 1;
                }
                self.snapshot(true, None)
            }
            (ImeMode::EnglishWord, KeyEvent::Special(SpecialKey::Right)) => {
                if self.raw_cursor < self.raw_romaji.chars().count() {
                    self.raw_cursor += 1;
                }
                self.snapshot(true, None)
            }
            (ImeMode::EnglishWord, KeyEvent::Special(SpecialKey::Home)) => {
                self.raw_cursor = 0;
                self.snapshot(true, None)
            }
            (ImeMode::EnglishWord, KeyEvent::Special(SpecialKey::End)) => {
                self.raw_cursor = self.raw_romaji.chars().count();
                self.snapshot(true, None)
            }
            (ImeMode::EnglishWord, KeyEvent::Special(SpecialKey::Backspace)) => {
                if self.raw_cursor > 0 {
                    self.remove_romaji_char_at(self.raw_cursor - 1);
                    self.raw_cursor -= 1;
                }
                if self.raw_romaji.is_empty() {
                    self.reset_buffer();
                }
                self.snapshot(true, None)
            }
            (ImeMode::EnglishWord, KeyEvent::Special(SpecialKey::Delete)) => {
                if self.raw_cursor < self.raw_romaji.chars().count() {
                    self.remove_romaji_char_at(self.raw_cursor);
                }
                if self.raw_romaji.is_empty() {
                    self.reset_buffer();
                }
                self.snapshot(true, None)
            }
            (ImeMode::EnglishWord, KeyEvent::Special(SpecialKey::Escape)) => {
                self.reset_buffer();
                self.snapshot(true, None)
            }
            (ImeMode::EnglishWord, KeyEvent::Special(SpecialKey::Enter | SpecialKey::F10)) => {
                let word = self.raw_romaji.clone();
                self.commit_text(word.clone(), word)
            }
            (ImeMode::EnglishWord, KeyEvent::Special(SpecialKey::F9)) => {
                let word = self.raw_romaji.clone();
                let fw = ascii_to_fullwidth(&word);
                self.commit_text(word, fw)
            }
            (ImeMode::EnglishWord, KeyEvent::Special(SpecialKey::Space)) => {
                // Offer `[Rust, Ｒｕｓｔ, lower, kana...]` on Space or instant commit with Enter!
                let raw = self.raw_romaji.clone();
                let fw = ascii_to_fullwidth(&raw);
                let lower = raw.to_ascii_lowercase();
                let mut cands = vec![
                    Candidate {
                        surface: raw.clone(),
                        segments: Vec::new(),
                        score: 0,
                    },
                    Candidate {
                        surface: fw,
                        segments: Vec::new(),
                        score: 10,
                    },
                ];
                if lower != raw {
                    cands.push(Candidate {
                        surface: lower,
                        segments: Vec::new(),
                        score: 20,
                    });
                }
                self.hiragana = raw;
                self.candidates = cands;
                self.clauses.clear();
                self.focused_clause = 0;
                self.selected = 0;
                self.mode = ImeMode::Conversion;
                self.snapshot(true, None)
            }
            (ImeMode::Empty, KeyEvent::Special(SpecialKey::Space))
                if self.config.space_width == SpaceWidth::Full =>
            {
                self.snapshot(true, Some("　".to_string()))
            }
            (ImeMode::Empty, KeyEvent::Special(SpecialKey::Reconvert)) => self.handle_reconvert(),
            (ImeMode::Empty, KeyEvent::Special(SpecialKey::Backspace)) => {
                if let Some(last) = self.last_commit.take() {
                    self.pending_correction = Some(last);
                    self.context.pop_committed_chars(1);
                }
                EngineOutput {
                    live: self.live_conversion,
                    ..Default::default()
                }
            }
            (ImeMode::Composing, KeyEvent::Char(ch)) => {
                self.insert_romaji_char(ch);
                self.refresh_composing_buffer();
                self.snapshot(true, None)
            }
            (ImeMode::Composing, KeyEvent::Special(SpecialKey::Left)) => {
                if self.raw_cursor > 0 {
                    self.raw_cursor -= 1;
                    self.refresh_composing_buffer();
                }
                self.snapshot(true, None)
            }
            (ImeMode::Composing, KeyEvent::Special(SpecialKey::Right)) => {
                let len = self.raw_romaji.chars().count();
                if self.raw_cursor < len {
                    self.raw_cursor += 1;
                    self.refresh_composing_buffer();
                }
                self.snapshot(true, None)
            }
            (ImeMode::Composing, KeyEvent::Special(SpecialKey::Home)) => {
                self.raw_cursor = 0;
                self.refresh_composing_buffer();
                self.snapshot(true, None)
            }
            (ImeMode::Composing, KeyEvent::Special(SpecialKey::End)) => {
                self.raw_cursor = self.raw_romaji.chars().count();
                self.refresh_composing_buffer();
                self.snapshot(true, None)
            }
            (ImeMode::Composing, KeyEvent::Special(SpecialKey::Backspace)) => {
                if self.raw_cursor > 0 {
                    self.remove_romaji_char_at(self.raw_cursor - 1);
                    self.raw_cursor -= 1;
                }
                if self.raw_romaji.is_empty() {
                    self.reset_buffer();
                    self.snapshot(true, None)
                } else {
                    self.refresh_composing_buffer();
                    self.snapshot(true, None)
                }
            }
            (ImeMode::Composing, KeyEvent::Special(SpecialKey::Delete)) => {
                let len = self.raw_romaji.chars().count();
                if self.raw_cursor < len {
                    self.remove_romaji_char_at(self.raw_cursor);
                }
                if self.raw_romaji.is_empty() {
                    self.reset_buffer();
                    self.snapshot(true, None)
                } else {
                    self.refresh_composing_buffer();
                    self.snapshot(true, None)
                }
            }
            (ImeMode::Composing, KeyEvent::Special(SpecialKey::Escape)) => {
                self.reset_buffer();
                self.snapshot(true, None)
            }
            (ImeMode::Composing, KeyEvent::Special(SpecialKey::Space | SpecialKey::Tab)) => {
                // Keep reading canonical (、。) for Mozc/Zenz; apply punctuation style on output.
                self.hiragana = RomajiConverter::flush(&self.raw_romaji);
                // Bypass expensive neural conversion for pure inline calculator expressions (`=12*34`).
                let is_calc = self.raw_romaji.starts_with('=') || self.raw_romaji.ends_with('=');
                self.candidates = if is_calc {
                    Vec::new()
                } else {
                    self.converter.convert(
                        &self.hiragana,
                        self.context.left_context(),
                        self.context.right_context(),
                        &self.memory,
                        8,
                    )
                };
                append_smart_candidates(
                    &self.hiragana,
                    &self.raw_romaji,
                    &mut self.candidates,
                    CivilDateTime::now_local(),
                    self.config.emoji_candidates,
                );
                // Append predictive history completions when user typed a short prefix.
                if !is_calc {
                    let base = self
                        .candidates
                        .last()
                        .map(|c| c.score + 200)
                        .unwrap_or(9000);
                    for (idx, pred) in self
                        .memory
                        .predict_completions(&self.hiragana, 3)
                        .into_iter()
                        .enumerate()
                    {
                        if !self.candidates.iter().any(|c| c.surface == pred) {
                            self.candidates.push(Candidate {
                                surface: pred,
                                segments: Vec::new(),
                                score: base + idx as i32 * 10,
                            });
                        }
                    }
                }
                for cand in &mut self.candidates {
                    cand.surface = self.config.apply_punctuation(&cand.surface);
                }
                self.clauses.clear();
                self.focused_clause = 0;
                self.selected = 0;
                self.mode = ImeMode::Conversion;
                self.snapshot(true, None)
            }
            (ImeMode::Composing, KeyEvent::Special(SpecialKey::Enter)) => {
                let reading = RomajiConverter::flush(&self.raw_romaji);
                let surface = if self.live_conversion && !self.raw_romaji.starts_with('=') {
                    // WYSIWYG instant commit when live_preview is already synced (< 0.05 ms,
                    // zero extra LLM call, preserves configured punctuation style).
                    if !self.live_preview.is_empty()
                        && self.hiragana == reading
                        && self.live_kana_len == reading.len()
                    {
                        self.live_preview.clone()
                    } else {
                        let draft = self
                            .converter
                            .live_draft(&reading, self.context.left_context(), &self.memory)
                            .unwrap_or_else(|| reading.clone());
                        self.config.apply_punctuation(&draft)
                    }
                } else {
                    self.config.apply_punctuation(&reading)
                };
                self.commit_text(reading, surface)
            }
            (ImeMode::Composing, KeyEvent::Special(SpecialKey::F6)) => {
                let reading = RomajiConverter::flush(&self.raw_romaji);
                let text = self.config.apply_punctuation(&reading);
                self.commit_text(reading, text)
            }
            (ImeMode::Composing, KeyEvent::Special(SpecialKey::F7)) => {
                let reading = RomajiConverter::flush(&self.raw_romaji);
                let kata = hiragana_to_katakana(&reading);
                self.commit_text(reading, kata)
            }
            (ImeMode::Composing, KeyEvent::Special(SpecialKey::F8)) => {
                let reading = RomajiConverter::flush(&self.raw_romaji);
                let half = to_halfwidth_katakana(&reading);
                self.commit_text(reading, half)
            }
            (ImeMode::Composing, KeyEvent::Special(SpecialKey::F9)) => {
                let reading = RomajiConverter::flush(&self.raw_romaji);
                let fw = ascii_to_fullwidth(&self.raw_romaji);
                self.commit_text(reading, fw)
            }
            (ImeMode::Composing, KeyEvent::Special(SpecialKey::F10)) => {
                let reading = RomajiConverter::flush(&self.raw_romaji);
                let raw = self.raw_romaji.clone();
                self.commit_text(reading, raw)
            }
            (ImeMode::Conversion, KeyEvent::Special(SpecialKey::Left)) => {
                if self.clauses.is_empty() {
                    self.enter_clause_mode(0);
                } else if self.focused_clause > 0 {
                    self.focused_clause -= 1;
                }
                self.snapshot(true, None)
            }
            (ImeMode::Conversion, KeyEvent::Special(SpecialKey::Right)) => {
                if self.clauses.is_empty() {
                    self.enter_clause_mode(1);
                } else if self.focused_clause + 1 < self.clauses.len() {
                    self.focused_clause += 1;
                }
                self.snapshot(true, None)
            }
            (ImeMode::Conversion, KeyEvent::Special(SpecialKey::ShiftLeft)) => {
                if self.clauses.is_empty() {
                    self.enter_clause_mode(0);
                }
                self.shrink_focused_clause();
                self.snapshot(true, None)
            }
            (ImeMode::Conversion, KeyEvent::Special(SpecialKey::ShiftRight)) => {
                if self.clauses.is_empty() {
                    self.enter_clause_mode(0);
                }
                self.expand_focused_clause();
                self.snapshot(true, None)
            }
            (ImeMode::Conversion, KeyEvent::Special(SpecialKey::F6)) => {
                if !self.clauses.is_empty() {
                    self.force_focused_clause_surface(|r| r.to_string());
                    self.snapshot(true, None)
                } else {
                    let text = self.hiragana.clone();
                    let reading = text.clone();
                    self.commit_text(reading, text)
                }
            }
            (ImeMode::Conversion, KeyEvent::Special(SpecialKey::F7)) => {
                if !self.clauses.is_empty() {
                    self.force_focused_clause_surface(hiragana_to_katakana);
                    self.snapshot(true, None)
                } else {
                    let reading = self.hiragana.clone();
                    let kata = hiragana_to_katakana(&reading);
                    self.commit_text(reading, kata)
                }
            }
            (ImeMode::Conversion, KeyEvent::Special(SpecialKey::F8)) => {
                if !self.clauses.is_empty() {
                    self.force_focused_clause_surface(to_halfwidth_katakana);
                    self.snapshot(true, None)
                } else {
                    let reading = self.hiragana.clone();
                    let half = to_halfwidth_katakana(&reading);
                    self.commit_text(reading, half)
                }
            }
            (ImeMode::Conversion, KeyEvent::Special(SpecialKey::F9)) => {
                let reading = self.hiragana.clone();
                let fw = ascii_to_fullwidth(&self.raw_romaji);
                self.commit_text(reading, fw)
            }
            (ImeMode::Conversion, KeyEvent::Special(SpecialKey::F10)) => {
                let reading = self.hiragana.clone();
                let raw = self.raw_romaji.clone();
                self.commit_text(reading, raw)
            }
            (ImeMode::Conversion, KeyEvent::Char(ch @ '1'..='9')) => {
                let idx = (ch as u8 - b'1') as usize;
                self.select_candidate(idx)
            }
            // Fast Japanese typing flow: typing a new letter/punctuation while in Conversion
            // auto-commits the active selection AND immediately starts composing the next char.
            (ImeMode::Conversion, KeyEvent::Char(ch))
                if self.config.shift_english_mode && ch.is_ascii_uppercase() =>
            {
                let committed = if !self.clauses.is_empty() {
                    self.commit_clauses().commit
                } else {
                    let chosen = self
                        .candidates
                        .get(self.selected)
                        .map(|c| c.surface.clone())
                        .unwrap_or_else(|| self.hiragana.clone());
                    let reading = self.hiragana.clone();
                    self.commit_text(reading, chosen).commit
                };
                self.mode = ImeMode::EnglishWord;
                self.insert_romaji_char(ch);
                self.snapshot(true, committed)
            }
            (ImeMode::Conversion, KeyEvent::Char(ch)) if is_composing_trigger(ch) => {
                let committed = if !self.clauses.is_empty() {
                    self.commit_clauses().commit
                } else {
                    let chosen = self
                        .candidates
                        .get(self.selected)
                        .map(|c| c.surface.clone())
                        .unwrap_or_else(|| self.hiragana.clone());
                    let reading = self.hiragana.clone();
                    self.commit_text(reading, chosen).commit
                };
                self.mode = ImeMode::Composing;
                self.insert_romaji_char(ch);
                self.refresh_composing_buffer();
                self.snapshot(true, committed)
            }
            (
                ImeMode::Conversion,
                KeyEvent::Special(SpecialKey::Space | SpecialKey::Down | SpecialKey::Tab),
            ) => {
                if !self.clauses.is_empty() {
                    if let Some(cl) = self.clauses.get_mut(self.focused_clause) {
                        if !cl.candidates.is_empty() {
                            cl.selected = (cl.selected + 1) % cl.candidates.len();
                        }
                    }
                } else if !self.candidates.is_empty() {
                    self.selected = (self.selected + 1) % self.candidates.len();
                }
                self.snapshot(true, None)
            }
            (ImeMode::Conversion, KeyEvent::Special(SpecialKey::PageDown)) => {
                if !self.clauses.is_empty() {
                    if let Some(cl) = self.clauses.get_mut(self.focused_clause) {
                        if !cl.candidates.is_empty() {
                            cl.selected = (cl.selected + 9).min(cl.candidates.len() - 1);
                        }
                    }
                } else if !self.candidates.is_empty() {
                    self.selected = (self.selected + 9).min(self.candidates.len() - 1);
                }
                self.snapshot(true, None)
            }
            (ImeMode::Conversion, KeyEvent::Special(SpecialKey::PageUp)) => {
                if !self.clauses.is_empty() {
                    if let Some(cl) = self.clauses.get_mut(self.focused_clause) {
                        cl.selected = cl.selected.saturating_sub(9);
                    }
                } else {
                    self.selected = self.selected.saturating_sub(9);
                }
                self.snapshot(true, None)
            }
            (ImeMode::Conversion, KeyEvent::Special(SpecialKey::Up)) => {
                if !self.clauses.is_empty() {
                    if let Some(cl) = self.clauses.get_mut(self.focused_clause) {
                        if !cl.candidates.is_empty() {
                            cl.selected = if cl.selected == 0 {
                                cl.candidates.len() - 1
                            } else {
                                cl.selected - 1
                            };
                        }
                    }
                } else if !self.candidates.is_empty() {
                    self.selected = if self.selected == 0 {
                        self.candidates.len() - 1
                    } else {
                        self.selected - 1
                    };
                }
                self.snapshot(true, None)
            }
            (ImeMode::Conversion, KeyEvent::Special(SpecialKey::Enter)) => {
                if !self.clauses.is_empty() {
                    self.commit_clauses()
                } else {
                    let chosen = self
                        .candidates
                        .get(self.selected)
                        .map(|c| c.surface.clone())
                        .unwrap_or_else(|| self.hiragana.clone());
                    let reading = self.hiragana.clone();
                    self.commit_text(reading, chosen)
                }
            }
            (
                ImeMode::Conversion,
                KeyEvent::Special(SpecialKey::Escape | SpecialKey::Backspace),
            ) => {
                self.mode = ImeMode::Composing;
                self.candidates.clear();
                self.clauses.clear();
                self.focused_clause = 0;
                self.selected = 0;
                self.snapshot(true, None)
            }
            _ => EngineOutput {
                live: self.live_conversion,
                ..Default::default()
            },
        }
    }

    fn insert_romaji_char(&mut self, ch: char) {
        let byte_idx = self
            .raw_romaji
            .char_indices()
            .nth(self.raw_cursor)
            .map(|(i, _)| i)
            .unwrap_or(self.raw_romaji.len());
        self.raw_romaji.insert(byte_idx, ch);
        self.raw_cursor += 1;
    }

    fn remove_romaji_char_at(&mut self, char_idx: usize) {
        if let Some((byte_idx, _)) = self.raw_romaji.char_indices().nth(char_idx) {
            self.raw_romaji.remove(byte_idx);
        }
    }

    /// Reconvert either the currently selected text in the app or the last committed phrase.
    fn handle_reconvert(&mut self) -> EngineOutput {
        if self.context.selection_too_long() {
            return self.snapshot(true, None);
        }
        // Case A: user highlighted text in the application (cursor != anchor).
        if let Some(selected) = self.context.selected_text().map(str::to_string) {
            let sel_span = self.context.selected_span();
            let reading = self
                .converter
                .dict
                .reverse_lookup_reading(&selected)
                .unwrap_or_else(|| katakana_to_hiragana(&selected));
            if !reading.is_empty() {
                self.pending_correction = Some(LastCommit {
                    reading: reading.clone(),
                    surface: selected.clone(),
                });
                self.hiragana = reading.clone();
                self.raw_romaji = reading.clone();
                self.raw_cursor = self.raw_romaji.chars().count();
                self.candidates = self.converter.convert(
                    &reading,
                    self.context.left_context(),
                    self.context.right_context(),
                    &self.memory,
                    8,
                );
                append_smart_candidates(
                    &reading,
                    &reading,
                    &mut self.candidates,
                    CivilDateTime::now_local(),
                    self.config.emoji_candidates,
                );
                self.clauses.clear();
                self.focused_clause = 0;
                // Jump straight to the next alternative if #1 equals the already-wrong surface.
                self.selected = if self
                    .candidates
                    .first()
                    .is_some_and(|c| c.surface == selected)
                    && self.candidates.len() > 1
                {
                    1
                } else {
                    0
                };
                self.mode = ImeMode::Conversion;
                let mut out = self.snapshot(true, None);
                out.delete_surrounding = sel_span;
                return out;
            }
        }

        // Case B: no selection -> reconvert the most recent committed phrase.
        if let Some(last) = self.last_commit.take() {
            let del_len = last.surface.chars().count() as u32;
            self.context.pop_committed_chars(del_len as usize);
            let reading = last.reading.clone();
            let prev_surface = last.surface.clone();
            self.pending_correction = Some(last);
            self.hiragana = reading.clone();
            self.raw_romaji = reading.clone();
            self.raw_cursor = self.raw_romaji.chars().count();
            self.candidates = self.converter.convert(
                &reading,
                self.context.left_context(),
                self.context.right_context(),
                &self.memory,
                8,
            );
            append_smart_candidates(
                &reading,
                &reading,
                &mut self.candidates,
                CivilDateTime::now_local(),
                self.config.emoji_candidates,
            );
            self.clauses.clear();
            self.focused_clause = 0;
            self.selected = if self
                .candidates
                .first()
                .is_some_and(|c| c.surface == prev_surface)
                && self.candidates.len() > 1
            {
                1
            } else {
                0
            };
            self.mode = ImeMode::Conversion;
            let mut out = self.snapshot(true, None);
            out.delete_surrounding = Some((-(del_len as i32), del_len));
            return out;
        }

        EngineOutput {
            live: self.live_conversion,
            ..Default::default()
        }
    }

    // Long readings refresh at clause boundaries and every other kana.
    fn should_refresh_draft(&self, kana: &str, pending: &str) -> bool {
        let n = kana.chars().count();
        n >= 2
            && (pending.is_empty() || kana.len() != self.live_kana_len)
            && (n <= 24
                || n.is_multiple_of(2)
                || kana.ends_with(['は', 'が', 'を', 'に', 'で', 'と', 'の', '、', '。']))
    }

    /// Predict the next tail edit without mutating the session, so the daemon
    /// can release its shared lock during live inference.
    pub fn next_draft_reading(&self, ch: char) -> Option<String> {
        if !self.live_conversion
            || self.mode != ImeMode::Composing
            || self.script_mode == InputScriptMode::Direct
            || self.raw_cursor != self.raw_romaji.chars().count()
            || self.raw_romaji.starts_with('=')
        {
            return None;
        }
        let mut raw = self.raw_romaji.clone();
        raw.push(ch);
        let res = RomajiConverter::convert(&raw);
        (self.should_refresh_draft(&res.kana, &res.pending)
            && self.converter.dict.find_user_word_span(&res.kana).is_none())
        .then_some(res.kana)
    }

    fn refresh_composing_buffer(&mut self) {
        let total_raw = self.raw_romaji.chars().count();
        self.raw_cursor = self.raw_cursor.min(total_raw);
        let at_tail = self.raw_cursor == total_raw;

        let previous = std::mem::take(&mut self.hiragana);
        let res = RomajiConverter::convert(&self.raw_romaji);
        // Keep canonical (、。) for neural/dictionary lookup; style display output separately.
        let kana = res.kana;
        self.hiragana = format!("{kana}{}", res.pending);

        // Compute exact hiragana cursor position corresponding to `raw_cursor`.
        if at_tail {
            self.hiragana_cursor = self.hiragana.chars().count();
        } else {
            let byte_pos = self
                .raw_romaji
                .char_indices()
                .nth(self.raw_cursor)
                .map(|(i, _)| i)
                .unwrap_or(self.raw_romaji.len());
            let left_res = RomajiConverter::convert(&self.raw_romaji[..byte_pos]);
            self.hiragana_cursor = left_res.kana.chars().count() + left_res.pending.chars().count();
        }

        if !self.live_conversion || !at_tail || self.raw_romaji.starts_with('=') {
            self.live_preview.clear();
            self.live_kana_len = 0;
            return;
        }
        if kana.chars().count() < 2 {
            self.live_preview = self.config.apply_punctuation(&self.hiragana);
            self.live_kana_len = kana.len();
            return;
        }
        if self.should_refresh_draft(&kana, &res.pending) {
            if let Some(draft) =
                self.converter
                    .live_draft(&kana, self.context.left_context(), &self.memory)
            {
                let styled = self.config.apply_punctuation(&draft);
                self.live_preview = format!("{styled}{}", res.pending);
                self.live_kana_len = kana.len();
                return;
            }
        }
        // Reuse only the prefix whose reading still matches after an edit.
        let prefix_len = self.live_kana_len;
        let prefix = previous.get(..prefix_len).unwrap_or("");
        if prefix_len > 0 && !prefix.is_empty() && kana.starts_with(prefix) {
            let pending_len = previous.len() - prefix_len;
            let retained = self.live_preview.len().saturating_sub(pending_len);
            if self.live_preview.is_char_boundary(retained) {
                self.live_preview.truncate(retained);
                self.live_preview
                    .push_str(&self.config.apply_punctuation(&self.hiragana[prefix_len..]));
                return;
            }
        }
        self.live_preview = self.config.apply_punctuation(&self.hiragana);
        self.live_kana_len = 0;
    }

    fn enter_clause_mode(&mut self, initial_focus: usize) {
        // Remember the active whole-sentence surface (e.g. "橋を渡る") so entering clause
        // mode preserves already-correct kanji instead of reverting clauses to hiragana.
        let whole_surface = self
            .candidates
            .get(self.selected)
            .map(|c| c.surface.clone())
            .unwrap_or_default();
        let mut remaining_whole = whole_surface.as_str();

        let readings = self.converter.split_clauses(&self.hiragana, &self.memory);
        self.clauses.clear();
        let mut running_ctx = self.context.left_context().to_string();
        for r in readings {
            let cands = self
                .converter
                .convert(&r, &running_ctx, "", &self.memory, 8);
            let mut selected = 0usize;
            if !remaining_whole.is_empty() {
                if let Some((idx, matched)) = cands
                    .iter()
                    .enumerate()
                    .filter(|(_, c)| {
                        !c.surface.is_empty() && remaining_whole.starts_with(&c.surface)
                    })
                    .max_by_key(|(_, c)| c.surface.len())
                {
                    selected = idx;
                    remaining_whole = &remaining_whole[matched.surface.len()..];
                }
            }
            let chosen = cands
                .get(selected)
                .map(|c| c.surface.as_str())
                .unwrap_or(r.as_str());
            running_ctx.push_str(chosen);
            self.clauses.push(ClauseState {
                reading: r,
                candidates: cands,
                selected,
            });
        }
        self.focused_clause = initial_focus.min(self.clauses.len().saturating_sub(1));
    }

    fn reconvert_clause_at(&mut self, idx: usize) {
        if idx >= self.clauses.len() {
            return;
        }
        let mut left = self.context.left_context().to_string();
        for prev in &self.clauses[..idx] {
            left.push_str(prev.current_surface());
        }
        let reading = self.clauses[idx].reading.clone();
        let cands = self.converter.convert(&reading, &left, "", &self.memory, 8);
        self.clauses[idx].candidates = cands;
        self.clauses[idx].selected = 0;
    }

    fn shrink_focused_clause(&mut self) {
        let i = self.focused_clause;
        if i >= self.clauses.len() {
            return;
        }
        let char_count = self.clauses[i].reading.chars().count();
        if char_count <= 1 {
            return;
        }
        let moved = self.clauses[i].reading.pop().unwrap();
        if i + 1 < self.clauses.len() {
            self.clauses[i + 1].reading.insert(0, moved);
        } else {
            self.clauses.push(ClauseState {
                reading: moved.to_string(),
                candidates: Vec::new(),
                selected: 0,
            });
        }
        self.reconvert_clause_at(i);
        self.reconvert_clause_at(i + 1);
    }

    fn expand_focused_clause(&mut self) {
        let i = self.focused_clause;
        if i + 1 >= self.clauses.len() {
            return;
        }
        let mut next_chars = self.clauses[i + 1].reading.chars();
        let Some(moved) = next_chars.next() else {
            return;
        };
        let rest: String = next_chars.collect();
        self.clauses[i].reading.push(moved);
        if rest.is_empty() {
            self.clauses.remove(i + 1);
            self.reconvert_clause_at(i);
        } else {
            self.clauses[i + 1].reading = rest;
            self.reconvert_clause_at(i);
            self.reconvert_clause_at(i + 1);
        }
    }

    fn force_focused_clause_surface<F: FnOnce(&str) -> String>(&mut self, f: F) {
        if let Some(cl) = self.clauses.get_mut(self.focused_clause) {
            let forced = f(&cl.reading);
            if let Some(pos) = cl.candidates.iter().position(|c| c.surface == forced) {
                cl.selected = pos;
            } else {
                cl.candidates.insert(
                    0,
                    Candidate {
                        surface: forced,
                        segments: Vec::new(),
                        score: i32::MIN / 2,
                    },
                );
                cl.selected = 0;
            }
        }
    }

    fn commit_clauses(&mut self) -> EngineOutput {
        let mut full_surface = String::new();
        let mut full_reading = String::new();
        for cl in &self.clauses {
            let surf = cl.current_surface().to_string();
            self.memory.record_commit(&cl.reading, &surf);
            full_reading.push_str(&cl.reading);
            full_surface.push_str(&surf);
        }
        self.commit_text(full_reading, full_surface)
    }

    fn current_composing_or_conversion_text(&self) -> String {
        match self.mode {
            ImeMode::Empty => String::new(),
            ImeMode::EnglishWord => self.raw_romaji.clone(),
            ImeMode::Composing => {
                if self.live_conversion && !self.live_preview.is_empty() {
                    self.live_preview.clone()
                } else {
                    self.config
                        .apply_punctuation(&RomajiConverter::flush(&self.raw_romaji))
                }
            }
            ImeMode::Conversion => {
                if !self.clauses.is_empty() {
                    self.clauses
                        .iter()
                        .map(ClauseState::current_surface)
                        .collect()
                } else {
                    self.candidates
                        .get(self.selected)
                        .map(|c| c.surface.clone())
                        .unwrap_or_else(|| self.hiragana.clone())
                }
            }
        }
    }

    fn commit_text(&mut self, reading: String, surface: String) -> EngineOutput {
        if let Some(prev) = self.pending_correction.take() {
            if prev.reading == reading && prev.surface != surface {
                self.memory
                    .record_correction(&reading, &prev.surface, &surface);
            } else {
                self.memory.record_commit(&reading, &surface);
            }
        } else {
            self.memory.record_commit(&reading, &surface);
        }

        self.context.push_committed(&surface);
        self.last_commit = Some(LastCommit {
            reading,
            surface: surface.clone(),
        });
        self.reset_buffer();
        self.snapshot(true, Some(surface))
    }

    fn reset_buffer(&mut self) {
        self.mode = ImeMode::Empty;
        self.raw_romaji.clear();
        self.raw_cursor = 0;
        self.hiragana.clear();
        self.hiragana_cursor = 0;
        self.live_preview.clear();
        self.live_kana_len = 0;
        self.candidates.clear();
        self.clauses.clear();
        self.focused_clause = 0;
        self.selected = 0;
    }

    fn snapshot(&self, consumed: bool, commit: Option<String>) -> EngineOutput {
        let (preedit, preedit_cursor, focus_range, candidates, selected_candidate) = match self.mode
        {
            ImeMode::Empty => (String::new(), 0, None, Vec::new(), 0),
            ImeMode::EnglishWord => (
                self.raw_romaji.clone(),
                self.raw_cursor.min(self.raw_romaji.chars().count()),
                None,
                Vec::new(),
                0,
            ),
            ImeMode::Composing => {
                if self.live_conversion && !self.live_preview.is_empty() {
                    let len = self.live_preview.chars().count();
                    (self.live_preview.clone(), len, None, Vec::new(), 0)
                } else {
                    let styled = self.config.apply_punctuation(&self.hiragana);
                    (
                        styled.clone(),
                        self.hiragana_cursor.min(styled.chars().count()),
                        None,
                        Vec::new(),
                        0,
                    )
                }
            }
            ImeMode::Conversion if !self.clauses.is_empty() => {
                let mut text = String::new();
                let mut start_chars = 0usize;
                let mut end_chars = 0usize;
                let mut cursor_chars = 0usize;
                for (i, cl) in self.clauses.iter().enumerate() {
                    let s = cl.current_surface();
                    let len = s.chars().count();
                    if i == self.focused_clause {
                        start_chars = cursor_chars;
                        end_chars = cursor_chars + len;
                    }
                    text.push_str(s);
                    cursor_chars += len;
                }
                let focused = &self.clauses[self.focused_clause];
                (
                    text,
                    end_chars,
                    Some((start_chars, end_chars)),
                    focused
                        .candidates
                        .iter()
                        .map(|c| c.surface.clone())
                        .collect(),
                    focused.selected,
                )
            }
            ImeMode::Conversion => {
                let text = self
                    .candidates
                    .get(self.selected)
                    .map(|c| c.surface.clone())
                    .unwrap_or_else(|| self.hiragana.clone());
                let len = text.chars().count();
                (
                    text,
                    len,
                    Some((0, len)),
                    self.candidates.iter().map(|c| c.surface.clone()).collect(),
                    self.selected,
                )
            }
        };

        EngineOutput {
            consumed,
            direct: self.script_mode == InputScriptMode::Direct,
            live: self.live_conversion,
            preedit,
            preedit_cursor,
            focus_range,
            delete_surrounding: None,
            commit,
            candidates,
            selected_candidate,
        }
    }
}

fn is_composing_trigger(ch: char) -> bool {
    ch.is_ascii_alphabetic() || matches!(ch, '-' | ',' | '.' | '[' | ']' | '/' | '~' | '=')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::converter::NoopReranker;
    use crate::dict::Dictionary;

    #[test]
    fn skipped_live_refresh_keeps_new_kana_and_pending_tail() {
        let mut ime = ImeState::new(Converter::new(Dictionary::new(), NoopReranker));
        ime.set_live_conversion(true);
        for _ in 0..24 {
            ime.handle_key(KeyEvent::Char('a'));
        }
        assert_eq!(ime.next_draft_reading('a'), None);
        assert_eq!(ime.handle_key(KeyEvent::Char('a')).preedit, "あ".repeat(25));
        assert_eq!(
            ime.handle_key(KeyEvent::Char('k')).preedit,
            format!("{}k", "あ".repeat(25))
        );
        assert_eq!(
            ime.handle_key(KeyEvent::Special(SpecialKey::Backspace))
                .preedit,
            "あ".repeat(25)
        );
        assert_eq!(
            ime.handle_key(KeyEvent::Special(SpecialKey::Enter)).commit,
            Some("あ".repeat(25))
        );
    }

    #[test]
    fn detects_post_commit_correction_loop() {
        let dict = Dictionary::from_tsv_str("はし\t端\tnoun\t3500\nはし\t橋\tnoun\t3600\n");
        let mut ime = ImeState::new(Converter::new(dict, NoopReranker));

        for ch in "hashi".chars() {
            ime.handle_key(KeyEvent::Char(ch));
        }
        ime.handle_key(KeyEvent::Special(SpecialKey::Space));
        let first = ime.handle_key(KeyEvent::Special(SpecialKey::Enter));
        assert_eq!(first.commit.as_deref(), Some("端"));

        ime.handle_key(KeyEvent::Special(SpecialKey::Backspace));
        for ch in "hashi".chars() {
            ime.handle_key(KeyEvent::Char(ch));
        }
        ime.handle_key(KeyEvent::Special(SpecialKey::Space));
        ime.handle_key(KeyEvent::Special(SpecialKey::Down));
        let second = ime.handle_key(KeyEvent::Special(SpecialKey::Enter));
        assert_eq!(second.commit.as_deref(), Some("橋"));

        assert_eq!(ime.memory.recent_corrections(1).len(), 1);
    }

    #[test]
    fn toggles_direct_mode_and_script_keys() {
        let dict = Dictionary::from_tsv_str("てすと\tテスト\tnoun\t2000\n");
        let mut ime = ImeState::new(Converter::new(dict, NoopReranker));

        let t = ime.handle_key(KeyEvent::Special(SpecialKey::ToggleMode));
        assert!(t.direct);
        assert!(!ime.handle_key(KeyEvent::Char('a')).consumed);

        ime.handle_key(KeyEvent::Special(SpecialKey::SetHiragana));
        for ch in "tesuto".chars() {
            ime.handle_key(KeyEvent::Char(ch));
        }
        let kata = ime.handle_key(KeyEvent::Special(SpecialKey::F7));
        assert_eq!(kata.commit.as_deref(), Some("テスト"));

        for ch in "linux".chars() {
            ime.handle_key(KeyEvent::Char(ch));
        }
        let raw = ime.handle_key(KeyEvent::Special(SpecialKey::F10));
        assert_eq!(raw.commit.as_deref(), Some("linux"));
    }

    #[test]
    fn selects_candidate_with_digit_key() {
        let dict = Dictionary::from_tsv_str("はし\t端\tnoun\t3500\nはし\t橋\tnoun\t3600\n");
        let mut ime = ImeState::new(Converter::new(dict, NoopReranker));
        for ch in "hashi".chars() {
            ime.handle_key(KeyEvent::Char(ch));
        }
        ime.handle_key(KeyEvent::Special(SpecialKey::Space));
        let pick = ime.handle_key(KeyEvent::Char('2'));
        assert_eq!(pick.commit.as_deref(), Some("橋"));
    }

    #[test]
    fn navigates_and_resizes_clauses() {
        let dict = Dictionary::from_tsv_str(
            "はし\t端\tnoun\t3500\nはし\t橋\tnoun\t3600\nを\tを\tparticle\t1800\nわたる\t渡る\tverb\t3000\n",
        );
        let mut ime = ImeState::new(Converter::new(dict, NoopReranker));
        for ch in "hashiwowataru".chars() {
            ime.handle_key(KeyEvent::Char(ch));
        }
        ime.handle_key(KeyEvent::Special(SpecialKey::Space));
        // Enter clause mode on clause 0 ("はしを")
        let cl0 = ime.handle_key(KeyEvent::Special(SpecialKey::Left));
        assert_eq!(cl0.focus_range, Some((0, 2))); // "端を"
        // Pick "橋を" on clause 0
        let cl0_alt = ime.handle_key(KeyEvent::Special(SpecialKey::Down));
        assert!(cl0_alt.preedit.starts_with("橋を"));
        // Shrink clause 0 ("はしを" -> "はし" + "をわたる")
        let shrunk = ime.handle_key(KeyEvent::Special(SpecialKey::ShiftLeft));
        assert_eq!(shrunk.focus_range, Some((0, 1)));
        // Expand back ("はしを" + "わたる")
        let expanded = ime.handle_key(KeyEvent::Special(SpecialKey::ShiftRight));
        assert_eq!(expanded.focus_range, Some((0, 2)));
        // Move focus to clause 1 ("わたる") and commit
        let cl1 = ime.handle_key(KeyEvent::Special(SpecialKey::Right));
        assert_eq!(cl1.focus_range, Some((2, 4)));
        let done = ime.handle_key(KeyEvent::Special(SpecialKey::Enter));
        assert!(done.commit.as_deref().unwrap().ends_with("渡る"));
    }

    #[test]
    fn live_conversion_previews_and_commits_without_space() {
        let dict = Dictionary::from_tsv_str(
            "はし\t橋\tnoun\t3500\nを\tを\tparticle\t1800\nわたる\t渡る\tverb\t3000\n",
        );
        let mut ime = ImeState::new(Converter::new(dict, NoopReranker));
        ime.set_live_conversion(true);

        let mut last = EngineOutput::default();
        for ch in "hashiwowataru".chars() {
            last = ime.handle_key(KeyEvent::Char(ch));
        }
        assert!(last.live);
        assert_eq!(last.preedit, "橋を渡る");
        let done = ime.handle_key(KeyEvent::Special(SpecialKey::Enter));
        assert_eq!(done.commit.as_deref(), Some("橋を渡る"));
    }

    #[test]
    fn auto_commits_on_next_char_during_conversion_and_supports_f8_f9() {
        let dict = Dictionary::from_tsv_str("はし\t橋\tnoun\t3500\n");
        let mut ime = ImeState::new(Converter::new(dict, NoopReranker));

        for ch in "hashi".chars() {
            ime.handle_key(KeyEvent::Char(ch));
        }
        ime.handle_key(KeyEvent::Special(SpecialKey::Space));
        // Type 'a' directly without pressing Enter -> auto-commits "橋" and starts "あ".
        let next = ime.handle_key(KeyEvent::Char('a'));
        assert_eq!(next.commit.as_deref(), Some("橋"));
        assert_eq!(next.preedit, "あ");
        assert_eq!(ime.mode(), ImeMode::Composing);

        // F8 -> halfwidth katakana
        let f8 = ime.handle_key(KeyEvent::Special(SpecialKey::F8));
        assert_eq!(f8.commit.as_deref(), Some("ｱ"));

        // F9 -> fullwidth ASCII
        for ch in "ab".chars() {
            ime.handle_key(KeyEvent::Char(ch));
        }
        let f9 = ime.handle_key(KeyEvent::Special(SpecialKey::F9));
        assert_eq!(f9.commit.as_deref(), Some("ａｂ"));
    }

    #[test]
    fn edits_mid_preedit_with_cursor_and_reconverts_with_ctrl_r() {
        let dict = Dictionary::from_tsv_str(
            "はし\t端\tnoun\t3500\nはし\t橋\tnoun\t3600\nせんこう\t先行\tnoun\t3200\nせんこう\t専攻\tnoun\t3400\n",
        );
        let mut ime = ImeState::new(Converter::new(dict, NoopReranker));

        // Type "hshi" (missing 'a'), move left 3 chars, insert 'a' -> "はし"
        for ch in "hshi".chars() {
            ime.handle_key(KeyEvent::Char(ch));
        }
        ime.handle_key(KeyEvent::Special(SpecialKey::Left));
        ime.handle_key(KeyEvent::Special(SpecialKey::Left));
        ime.handle_key(KeyEvent::Special(SpecialKey::Left));
        let fixed = ime.handle_key(KeyEvent::Char('a'));
        assert_eq!(fixed.preedit, "はし");
        assert_eq!(fixed.preedit_cursor, 1);

        // Commit "端", then press Reconvert (Ctrl+R) -> deletes 1 char and picks "橋" automatically!
        ime.handle_key(KeyEvent::Special(SpecialKey::Space));
        let c1 = ime.handle_key(KeyEvent::Special(SpecialKey::Enter));
        assert_eq!(c1.commit.as_deref(), Some("端"));

        let rec = ime.handle_key(KeyEvent::Special(SpecialKey::Reconvert));
        assert_eq!(rec.delete_surrounding, Some((-1, 1)));
        assert_eq!(rec.preedit, "橋");
        let c2 = ime.handle_key(KeyEvent::Special(SpecialKey::Enter));
        assert_eq!(c2.commit.as_deref(), Some("橋"));
        assert_eq!(ime.memory.recent_corrections(1)[0].accepted, "橋");

        // Oversized selections must not trigger partial or last-commit deletion.
        let long = "あ".repeat(1500);
        ime.set_surrounding_text_with_anchor(&long, long.len(), 0);
        let skipped = ime.handle_key(KeyEvent::Special(SpecialKey::Reconvert));
        assert_eq!(skipped.delete_surrounding, None);
        assert!(skipped.preedit.is_empty());

        // Reconvert selected text in surrounding_text ("先行" -> jumps to "専攻")
        let s = "歴史を先行";
        ime.set_surrounding_text_with_anchor(s, "歴史を".len(), s.len());
        let rec_sel = ime.handle_key(KeyEvent::Special(SpecialKey::Reconvert));
        assert_eq!(rec_sel.preedit, "専攻");
        assert_eq!(rec_sel.delete_surrounding, Some((0, 2)));
    }

    #[test]
    fn supports_inline_calculator_config_punctuation_and_predictive_history() {
        let dict = Dictionary::from_tsv_str("にほんご\t日本語\tnoun\t2200\n");
        let mut ime = ImeState::new(Converter::new(dict, NoopReranker));
        ime.apply_config(Config::from_toml_str(
            "punctuation = \"en\"\nspace_width = \"full\"\n",
        ));

        // Fullwidth space on empty buffer
        let sp = ime.handle_key(KeyEvent::Special(SpecialKey::Space));
        assert_eq!(sp.commit.as_deref(), Some("　"));

        // Inline calculator: `=12*(34+56)` + Space -> 1080 / 1,080
        for ch in "=12*(34+56)".chars() {
            ime.handle_key(KeyEvent::Char(ch));
        }
        let calc = ime.handle_key(KeyEvent::Special(SpecialKey::Space));
        assert_eq!(calc.candidates[0], "1080");
        assert_eq!(calc.candidates[1], "1,080");
        ime.handle_key(KeyEvent::Special(SpecialKey::Escape));
        ime.handle_key(KeyEvent::Special(SpecialKey::Escape));

        // Predictive history completion
        ime.memory
            .record_commit("にほんごにゅうりょく", "日本語入力");
        for ch in "nihongo".chars() {
            ime.handle_key(KeyEvent::Char(ch));
        }
        let pred = ime.handle_key(KeyEvent::Special(SpecialKey::Space));
        assert!(pred.candidates.contains(&"日本語入力".to_string()));
    }

    #[test]
    fn shift_letter_enters_inline_english_word_without_switching_mode() {
        let dict = Dictionary::from_tsv_str("で\tで\tparticle\t1800\n");
        let mut ime = ImeState::new(Converter::new(dict, NoopReranker));

        for ch in "Rust".chars() {
            ime.handle_key(KeyEvent::Char(ch));
        }
        assert_eq!(ime.mode(), ImeMode::EnglishWord);
        let committed = ime.handle_key(KeyEvent::Special(SpecialKey::Enter));
        assert_eq!(committed.commit.as_deref(), Some("Rust"));
        assert_eq!(ime.script_mode(), InputScriptMode::Hiragana);

        // Immediately continue typing Japanese without toggling!
        let mut last = EngineOutput::default();
        for ch in "de".chars() {
            last = ime.handle_key(KeyEvent::Char(ch));
        }
        assert_eq!(last.preedit, "で");

        // Seamless flow: Rust + Space + 'd' -> auto-commits "Rust" and starts composing 'd'
        ime.reset();
        for ch in "Rust".chars() {
            ime.handle_key(KeyEvent::Char(ch));
        }
        ime.handle_key(KeyEvent::Special(SpecialKey::Space));
        let auto = ime.handle_key(KeyEvent::Char('d'));
        assert_eq!(auto.commit.as_deref(), Some("Rust"));
        assert_eq!(auto.preedit, "d");
    }

    #[test]
    fn supports_tab_conversion_paging_and_emoji_toggle() {
        let dict = Dictionary::from_tsv_str("かんりょう\t完了\tnoun\t2500\n");
        let mut ime = ImeState::new(Converter::new(dict, NoopReranker));
        for ch in "kannryou".chars() {
            ime.handle_key(KeyEvent::Char(ch));
        }
        let tab = ime.handle_key(KeyEvent::Special(SpecialKey::Tab));
        assert_eq!(tab.candidates[0], "完了");
        assert!(tab.candidates.contains(&"✅".to_string()));
        let pg_dn = ime.handle_key(KeyEvent::Special(SpecialKey::PageDown));
        assert!(pg_dn.selected_candidate >= 1);
        let pg_up = ime.handle_key(KeyEvent::Special(SpecialKey::PageUp));
        assert_eq!(pg_up.selected_candidate, 0);

        // Disable emoji candidates via config
        ime.reset();
        ime.apply_config(Config::from_toml_str("emoji_candidates = false\n"));
        for ch in "kannryou".chars() {
            ime.handle_key(KeyEvent::Char(ch));
        }
        let no_em = ime.handle_key(KeyEvent::Special(SpecialKey::Space));
        assert!(!no_em.candidates.contains(&"✅".to_string()));
    }

    #[test]
    fn live_conversion_enter_preserves_punctuation_style() {
        let dict = Dictionary::from_tsv_str("てすと\tテスト\tnoun\t2500\n。\t。\tpunct\t1000\n");
        let mut ime = ImeState::new(Converter::new(dict, NoopReranker));
        ime.apply_config(Config::from_toml_str(
            "live_conversion = true\npunctuation = \"comma_period\"\n",
        ));
        for ch in "tesuto.".chars() {
            ime.handle_key(KeyEvent::Char(ch));
        }
        let out = ime.handle_key(KeyEvent::Special(SpecialKey::Enter));
        assert_eq!(out.commit.as_deref(), Some("テスト．"));
    }
}
