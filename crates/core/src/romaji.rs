//! Stateless romaji-to-hiragana converter.
//!
//! Pure evaluation avoids hidden desync bugs during incremental editing and backspace.

/// Output of converting a romaji string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RomajiResult {
    /// Confirmed hiragana/punctuation text.
    pub kana: String,
    /// Trailing romaji characters that have not yet formed a complete kana syllable.
    pub pending: String,
}

/// Stateless romaji-to-hiragana converter.
#[derive(Debug, Default, Clone, Copy)]
pub struct RomajiConverter;

impl RomajiConverter {
    pub fn convert(input: &str) -> RomajiResult {
        let lower = input.to_ascii_lowercase();
        let bytes = lower.as_bytes();
        let mut kana = String::with_capacity(input.len() * 3);
        let mut i = 0;

        while i < bytes.len() {
            let rem = &lower[i..];

            // Handle double consonants (sokuon: っ), excluding 'n'.
            if bytes.len() - i >= 2 && bytes[i] == bytes[i + 1] && is_sokuon_consonant(bytes[i]) {
                kana.push('っ');
                i += 1;
                continue;
            }

            // Explicit 'nn' -> ん
            if rem.starts_with("nn") {
                kana.push('ん');
                i += 2;
                continue;
            }

            // Single 'n' followed by consonant (not vowel, not 'y', not 'n') -> ん
            if bytes[i] == b'n' && bytes.len() - i >= 2 {
                let next = bytes[i + 1];
                if !matches!(next, b'a' | b'i' | b'u' | b'e' | b'o' | b'y' | b'n' | b'\'') {
                    kana.push('ん');
                    i += 1;
                    continue;
                }
                if next == b'\'' {
                    kana.push('ん');
                    i += 2;
                    continue;
                }
            }

            // Longest-match lookup (4 -> 3 -> 2 -> 1 bytes)
            let mut matched = None;
            for len in (1..=4).rev() {
                if i + len <= lower.len() {
                    if let Some(m) = lookup_romaji(&lower[i..i + len]) {
                        matched = Some((len, m));
                        break;
                    }
                }
            }

            if let Some((len, out)) = matched {
                kana.push_str(out);
                i += len;
                continue;
            }

            // If remaining bytes are a valid prefix of a romaji rule, keep as pending.
            if is_valid_prefix(rem) {
                return RomajiResult {
                    kana,
                    pending: rem.to_string(),
                };
            }

            // Fallback: emit single char verbatim (digits, ASCII symbols, etc.)
            let ch = rem.chars().next().unwrap();
            kana.push(ch);
            i += ch.len_utf8();
        }

        RomajiResult {
            kana,
            pending: String::new(),
        }
    }

    /// Flush trailing single 'n' to 'ん' (used when pressing space/enter to convert).
    pub fn flush(input: &str) -> String {
        let mut res = Self::convert(input);
        if res.pending == "n" {
            res.kana.push('ん');
            res.pending.clear();
        } else {
            res.kana.push_str(&res.pending);
        }
        res.kana
    }
}

fn is_sokuon_consonant(b: u8) -> bool {
    matches!(
        b,
        b'k' | b's'
            | b't'
            | b'h'
            | b'f'
            | b'm'
            | b'y'
            | b'r'
            | b'w'
            | b'g'
            | b'z'
            | b'j'
            | b'd'
            | b'b'
            | b'p'
            | b'c'
            | b'v'
    )
}

fn is_valid_prefix(s: &str) -> bool {
    ROMAJI_TABLE.iter().any(|(k, _)| k.starts_with(s))
        || (s.len() == 1 && is_sokuon_consonant(s.as_bytes()[0]))
}

fn lookup_romaji(s: &str) -> Option<&'static str> {
    ROMAJI_TABLE.iter().find(|(k, _)| *k == s).map(|(_, v)| *v)
}

const ROMAJI_TABLE: &[(&str, &str)] = &[
    // Vowels & small kana
    ("a", "あ"),
    ("i", "い"),
    ("u", "う"),
    ("e", "え"),
    ("o", "お"),
    ("la", "ぁ"),
    ("li", "ぃ"),
    ("lu", "ぅ"),
    ("le", "ぇ"),
    ("lo", "ぉ"),
    ("xa", "ぁ"),
    ("xi", "ぃ"),
    ("xu", "ぅ"),
    ("xe", "ぇ"),
    ("xo", "ぉ"),
    ("ltu", "っ"),
    ("xtu", "っ"),
    ("ltsu", "っ"),
    ("xtsu", "っ"),
    ("lya", "ゃ"),
    ("lyi", "ぃ"),
    ("lyu", "ゅ"),
    ("lye", "ぇ"),
    ("lyo", "ょ"),
    ("xya", "ゃ"),
    ("xyi", "ぃ"),
    ("xyu", "ゅ"),
    ("xye", "ぇ"),
    ("xyo", "ょ"),
    ("lwa", "ゎ"),
    ("xwa", "ゎ"),
    ("lka", "ヵ"),
    ("xka", "ヵ"),
    ("lke", "ヶ"),
    ("xke", "ヶ"),
    ("xn", "ん"),
    // K / Q / C
    ("ka", "か"),
    ("ki", "き"),
    ("ku", "く"),
    ("ke", "け"),
    ("ko", "こ"),
    ("kya", "きゃ"),
    ("kyi", "きぃ"),
    ("kyu", "きゅ"),
    ("kye", "きぇ"),
    ("kyo", "きょ"),
    ("kwa", "くぁ"),
    ("qa", "くぁ"),
    ("qi", "くぃ"),
    ("qu", "くぅ"),
    ("qe", "くぇ"),
    ("qo", "くぉ"),
    ("ca", "か"),
    ("ci", "し"),
    ("cu", "く"),
    ("ce", "せ"),
    ("co", "こ"),
    // G
    ("ga", "が"),
    ("gi", "ぎ"),
    ("gu", "ぐ"),
    ("ge", "げ"),
    ("go", "ご"),
    ("gya", "ぎゃ"),
    ("gyi", "ぎぃ"),
    ("gyu", "ぎゅ"),
    ("gye", "ぎぇ"),
    ("gyo", "ぎょ"),
    ("gwa", "ぐぁ"),
    // S
    ("sa", "さ"),
    ("si", "し"),
    ("shi", "し"),
    ("su", "す"),
    ("se", "せ"),
    ("so", "そ"),
    ("sha", "しゃ"),
    ("shu", "しゅ"),
    ("sho", "しょ"),
    ("she", "しぇ"),
    ("sya", "しゃ"),
    ("syi", "しぃ"),
    ("syu", "しゅ"),
    ("sye", "しぇ"),
    ("syo", "しょ"),
    ("swa", "すぁ"),
    ("swi", "すぃ"),
    ("swu", "すぅ"),
    ("swe", "すぇ"),
    ("swo", "すぉ"),
    // Z / J
    ("za", "ざ"),
    ("zi", "じ"),
    ("ji", "じ"),
    ("zu", "ず"),
    ("ze", "ぜ"),
    ("zo", "ぞ"),
    ("ja", "じゃ"),
    ("ju", "じゅ"),
    ("jo", "じょ"),
    ("je", "じぇ"),
    ("jya", "じゃ"),
    ("jyi", "じぃ"),
    ("jyu", "じゅ"),
    ("jye", "じぇ"),
    ("jyo", "じょ"),
    ("zya", "じゃ"),
    ("zyi", "じぃ"),
    ("zyu", "じゅ"),
    ("zye", "じぇ"),
    ("zyo", "じょ"),
    // T
    ("ta", "た"),
    ("ti", "ち"),
    ("chi", "ち"),
    ("tu", "つ"),
    ("tsu", "つ"),
    ("te", "て"),
    ("to", "と"),
    ("cha", "ちゃ"),
    ("chu", "ちゅ"),
    ("cho", "ちょ"),
    ("che", "ちぇ"),
    ("tya", "ちゃ"),
    ("tyi", "ちぃ"),
    ("tyu", "ちゅ"),
    ("tye", "ちぇ"),
    ("tyo", "ちょ"),
    ("tsa", "つぁ"),
    ("tsi", "つぃ"),
    ("tse", "つぇ"),
    ("tso", "つぉ"),
    ("tha", "てゃ"),
    ("thi", "てぃ"),
    ("thu", "てゅ"),
    ("the", "てぇ"),
    ("tho", "てょ"),
    ("twa", "とぁ"),
    ("twi", "とぃ"),
    ("twu", "とぅ"),
    ("twe", "とぇ"),
    ("two", "とぉ"),
    // D
    ("da", "だ"),
    ("di", "ぢ"),
    ("du", "づ"),
    ("de", "で"),
    ("do", "ど"),
    ("dya", "ぢゃ"),
    ("dyi", "ぢぃ"),
    ("dyu", "ぢゅ"),
    ("dye", "ぢぇ"),
    ("dyo", "ぢょ"),
    ("dha", "でゃ"),
    ("dhi", "でぃ"),
    ("dhu", "でゅ"),
    ("dhe", "でぇ"),
    ("dho", "でょ"),
    ("dwa", "どぁ"),
    ("dwi", "どぃ"),
    ("dwu", "どぅ"),
    ("dwe", "どぇ"),
    ("dwo", "どぉ"),
    // N
    ("na", "な"),
    ("ni", "に"),
    ("nu", "ぬ"),
    ("ne", "ね"),
    ("no", "の"),
    ("nya", "にゃ"),
    ("nyi", "にぃ"),
    ("nyu", "にゅ"),
    ("nye", "にぇ"),
    ("nyo", "にょ"),
    // H / F
    ("ha", "は"),
    ("hi", "ひ"),
    ("hu", "ふ"),
    ("fu", "ふ"),
    ("he", "へ"),
    ("ho", "ほ"),
    ("hya", "ひゃ"),
    ("hyi", "ひぃ"),
    ("hyu", "ひゅ"),
    ("hye", "ひぇ"),
    ("hyo", "ひょ"),
    ("fa", "ふぁ"),
    ("fi", "ふぃ"),
    ("fe", "ふぇ"),
    ("fo", "ふぉ"),
    ("fya", "ふゃ"),
    ("fyu", "ふゅ"),
    ("fyo", "ふょ"),
    // B
    ("ba", "ば"),
    ("bi", "び"),
    ("bu", "ぶ"),
    ("be", "べ"),
    ("bo", "ぼ"),
    ("bya", "びゃ"),
    ("byi", "びぃ"),
    ("byu", "びゅ"),
    ("bye", "びぇ"),
    ("byo", "びょ"),
    // P
    ("pa", "ぱ"),
    ("pi", "ぴ"),
    ("pu", "ぷ"),
    ("pe", "ぺ"),
    ("po", "ぽ"),
    ("pya", "ぴゃ"),
    ("pyi", "ぴぃ"),
    ("pyu", "ぴゅ"),
    ("pye", "ぴぇ"),
    ("pyo", "ぴょ"),
    // M
    ("ma", "ま"),
    ("mi", "み"),
    ("mu", "む"),
    ("me", "め"),
    ("mo", "も"),
    ("mya", "みゃ"),
    ("myi", "みぃ"),
    ("myu", "みゅ"),
    ("mye", "みぇ"),
    ("myo", "みょ"),
    // Y
    ("ya", "や"),
    ("yi", "い"),
    ("yu", "ゆ"),
    ("ye", "いぇ"),
    ("yo", "よ"),
    // R
    ("ra", "ら"),
    ("ri", "り"),
    ("ru", "る"),
    ("re", "れ"),
    ("ro", "ろ"),
    ("rya", "りゃ"),
    ("ryi", "りぃ"),
    ("ryu", "りゅ"),
    ("rye", "りぇ"),
    ("ryo", "りょ"),
    // W / V
    ("wa", "わ"),
    ("wi", "うぃ"),
    ("we", "うぇ"),
    ("wo", "を"),
    ("wyi", "ゐ"),
    ("wye", "ゑ"),
    ("wha", "うぁ"),
    ("whi", "うぃ"),
    ("whu", "う"),
    ("whe", "うぇ"),
    ("who", "うぉ"),
    ("va", "ゔぁ"),
    ("vi", "ゔぃ"),
    ("vu", "ゔ"),
    ("ve", "ゔぇ"),
    ("vo", "ゔぉ"),
    // Punctuation
    ("-", "ー"),
    (",", "、"),
    (".", "。"),
    ("[", "「"),
    ("]", "」"),
    ("/", "・"),
    ("~", "〜"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_basic_sentence() {
        let r = RomajiConverter::convert("nihongonyuuryoku");
        assert_eq!(r.kana, "にほんごにゅうりょく");
        assert_eq!(r.pending, "");
    }

    #[test]
    fn handles_sokuon_and_n() {
        assert_eq!(RomajiConverter::flush("gakkou"), "がっこう");
        assert_eq!(RomajiConverter::flush("konnnichiha"), "こんにちは");
        assert_eq!(RomajiConverter::flush("henkan"), "へんかん");
        assert_eq!(RomajiConverter::flush("kan'i"), "かんい");
    }

    #[test]
    fn preserves_pending_tail() {
        let r = RomajiConverter::convert("sh");
        assert_eq!(r.kana, "");
        assert_eq!(r.pending, "sh");
    }

    #[test]
    fn converts_japanese_brackets_and_punctuation() {
        assert_eq!(
            RomajiConverter::flush("[nihongo/nyuuryoku]"),
            "「にほんご・にゅうりょく」"
        );
    }

    #[test]
    fn converts_modern_loanword_sequences() {
        assert_eq!(RomajiConverter::flush("dhuaru"), "でゅある");
        assert_eq!(RomajiConverter::flush("whikipedhia"), "うぃきぺでぃあ");
        assert_eq!(RomajiConverter::flush("qorithi"), "くぉりてぃ");
        assert_eq!(RomajiConverter::flush("tsaitogaisuto"), "つぁいとがいすと");
    }
}
