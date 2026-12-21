//! User configuration (`~/.config/linuxime/config.toml`) with zero external dependencies.

use std::fs;
use std::io;
use std::path::Path;

/// Punctuation mapping style for `,` and `.` in Hiragana mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PunctuationStyle {
    /// Standard Japanese: `,` -> `、`, `.` -> `。`
    #[default]
    Jp,
    /// Technical / academic: `,` -> `，`, `.` -> `．`
    En,
    /// Mixed: `,` -> `、`, `.` -> `．`
    Mixed,
}

/// Space character inserted when pressing Space in Empty Hiragana mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SpaceWidth {
    /// Half-width ASCII space (` `, preferred by developers)
    #[default]
    Half,
    /// Full-width Japanese space (`　`)
    Full,
}

/// Theme preference for the floating candidate popup and mode HUD.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CandidateTheme {
    /// Follow OS Light / Dark theme automatically.
    #[default]
    Auto,
    /// Always use Light appearance.
    Light,
    /// Always use Dark appearance.
    Dark,
}

impl CandidateTheme {
    pub fn as_str(self) -> &'static str {
        match self {
            CandidateTheme::Auto => "auto",
            CandidateTheme::Light => "light",
            CandidateTheme::Dark => "dark",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub live_conversion: bool,
    /// Typing an uppercase ASCII letter (`A`–`Z`) in Empty Hiragana mode starts an inline
    /// English word (`Rust`, `GitHub`, `API`) and returns automatically to Hiragana on Enter.
    pub shift_english_mode: bool,
    /// Append curated emoji candidates after kanji candidates (e.g. `かんりょう` -> `✅`, `ばぐ` -> `🐛`).
    pub emoji_candidates: bool,
    pub punctuation: PunctuationStyle,
    pub space_width: SpaceWidth,
    pub threads: usize,
    pub max_branches: usize,
    pub branch_margin: f64,
    /// Candidate popup & mode HUD color theme (`auto` | `light` | `dark`).
    pub candidate_theme: CandidateTheme,
    /// Candidate popup font size in logical points (`11`–`22`, default `15`).
    pub candidate_font_size: u32,
    /// Number of candidates displayed per page (`5`–`9`, default `9`).
    pub candidate_page_size: usize,
    /// Whether to display the compact footer bar at the bottom of the candidate window.
    pub show_candidate_footer: bool,
    /// Whether to show a transient floating mode HUD (`あ` / `A` / `Live`) on mode switches.
    pub show_mode_indicator: bool,
}

impl Default for Config {
    fn default() -> Self {
        let default_threads = std::thread::available_parallelism()
            .map(|n| (n.get() / 2).clamp(2, 4))
            .unwrap_or(2);
        Self {
            live_conversion: true,
            shift_english_mode: true,
            emoji_candidates: true,
            punctuation: PunctuationStyle::Jp,
            space_width: SpaceWidth::Half,
            threads: default_threads,
            max_branches: 3,
            branch_margin: 2.5,
            candidate_theme: CandidateTheme::Auto,
            candidate_font_size: 15,
            candidate_page_size: 9,
            show_candidate_footer: true,
            show_mode_indicator: true,
        }
    }
}

impl Config {
    /// Parse a simple `key = value` TOML-compatible configuration string.
    pub fn from_toml_str(s: &str) -> Self {
        let mut cfg = Self::default();
        for raw_line in s.lines() {
            let line = raw_line.split('#').next().unwrap_or("").trim();
            if line.is_empty() || line.starts_with('[') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let key = k.trim();
            let val = v.trim().trim_matches('"').trim_matches('\'');
            match key {
                "live_conversion" => {
                    if let Ok(b) = val.parse::<bool>() {
                        cfg.live_conversion = b;
                    }
                }
                "shift_english_mode" => {
                    if let Ok(b) = val.parse::<bool>() {
                        cfg.shift_english_mode = b;
                    }
                }
                "emoji_candidates" => {
                    if let Ok(b) = val.parse::<bool>() {
                        cfg.emoji_candidates = b;
                    }
                }
                "punctuation" | "punctuation_style" => {
                    cfg.punctuation = match val.to_ascii_lowercase().as_str() {
                        "en" | "fullwidth_ascii" | "comma_period" => PunctuationStyle::En,
                        "mixed" => PunctuationStyle::Mixed,
                        _ => PunctuationStyle::Jp,
                    };
                }
                "space_width" => {
                    cfg.space_width = match val.to_ascii_lowercase().as_str() {
                        "full" | "wide" => SpaceWidth::Full,
                        _ => SpaceWidth::Half,
                    };
                }
                "threads" => {
                    if let Ok(n) = val.parse::<usize>() {
                        cfg.threads = n.clamp(1, 16);
                    }
                }
                "max_branches" => {
                    if let Ok(n) = val.parse::<usize>() {
                        cfg.max_branches = n.min(4);
                    }
                }
                "branch_margin" => {
                    if let Ok(m) = val.parse::<f64>() {
                        cfg.branch_margin = m.clamp(0.0, 6.0);
                    }
                }
                "candidate_theme" | "ui_theme" => {
                    cfg.candidate_theme = match val.to_ascii_lowercase().as_str() {
                        "light" => CandidateTheme::Light,
                        "dark" => CandidateTheme::Dark,
                        _ => CandidateTheme::Auto,
                    };
                }
                "candidate_font_size" | "ui_font_size" => {
                    if let Ok(sz) = val.parse::<u32>() {
                        cfg.candidate_font_size = sz.clamp(11, 22);
                    }
                }
                "candidate_page_size" | "ui_page_size" => {
                    if let Ok(n) = val.parse::<usize>() {
                        cfg.candidate_page_size = n.clamp(5, 9);
                    }
                }
                "show_candidate_footer" | "ui_footer" => {
                    if let Ok(b) = val.parse::<bool>() {
                        cfg.show_candidate_footer = b;
                    }
                }
                "show_mode_indicator" | "ui_mode_indicator" => {
                    if let Ok(b) = val.parse::<bool>() {
                        cfg.show_mode_indicator = b;
                    }
                }
                _ => {}
            }
        }
        cfg
    }

    pub fn load(path: impl AsRef<Path>) -> io::Result<Self> {
        let content = fs::read_to_string(path)?;
        Ok(Self::from_toml_str(&content))
    }

    pub fn to_toml_string(&self) -> String {
        let punct = match self.punctuation {
            PunctuationStyle::Jp => "jp",
            PunctuationStyle::En => "en",
            PunctuationStyle::Mixed => "mixed",
        };
        let space = match self.space_width {
            SpaceWidth::Half => "half",
            SpaceWidth::Full => "full",
        };
        let theme = self.candidate_theme.as_str();
        format!(
            "# linuxime user configuration\n\
             live_conversion = {}\n\
             shift_english_mode = {}  # Shift+Letter starts inline English word (Rust, GitHub, API)\n\
             emoji_candidates = {}    # Append emoji candidates after kanji (e.g. かんりょう -> ✅)\n\
             punctuation = \"{punct}\"      # jp (、。) | en (，．) | mixed (、．)\n\
             space_width = \"{space}\"      # half ( ) | full (　)\n\
             threads = {}\n\
             max_branches = {}\n\
             branch_margin = {:.1}\n\
             candidate_theme = \"{theme}\"  # auto | light | dark\n\
             candidate_font_size = {}\n\
             candidate_page_size = {}\n\
             show_candidate_footer = {}\n\
             show_mode_indicator = {}\n",
            self.live_conversion,
            self.shift_english_mode,
            self.emoji_candidates,
            self.threads,
            self.max_branches,
            self.branch_margin,
            self.candidate_font_size,
            self.candidate_page_size,
            self.show_candidate_footer,
            self.show_mode_indicator
        )
    }

    /// Apply configured punctuation style to converted hiragana/surface text.
    pub fn apply_punctuation(&self, s: &str) -> String {
        match self.punctuation {
            PunctuationStyle::Jp => s.to_string(),
            PunctuationStyle::En => s.replace('、', "，").replace('。', "．"),
            PunctuationStyle::Mixed => s.replace('。', "．"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_toml_config_and_applies_punctuation() {
        let cfg = Config::from_toml_str(
            r#"
            # comment
            live_conversion = false
            punctuation = "en"
            space_width = "full"
            threads = 3
            max_branches = 1
            branch_margin = 1.8
            candidate_theme = "dark"
            candidate_font_size = 18
            candidate_page_size = 7
            show_candidate_footer = false
            show_mode_indicator = false
            "#,
        );
        assert!(!cfg.live_conversion);
        assert_eq!(cfg.punctuation, PunctuationStyle::En);
        assert_eq!(cfg.space_width, SpaceWidth::Full);
        assert_eq!(cfg.threads, 3);
        assert_eq!(cfg.max_branches, 1);
        assert!((cfg.branch_margin - 1.8).abs() < 1e-6);
        assert_eq!(cfg.candidate_theme, CandidateTheme::Dark);
        assert_eq!(cfg.candidate_font_size, 18);
        assert_eq!(cfg.candidate_page_size, 7);
        assert!(!cfg.show_candidate_footer);
        assert!(!cfg.show_mode_indicator);
        let roundtrip = Config::from_toml_str(&cfg.to_toml_string());
        assert_eq!(roundtrip, cfg);
        assert_eq!(
            cfg.apply_punctuation("これは、テストです。"),
            "これは，テストです．"
        );
    }
}
