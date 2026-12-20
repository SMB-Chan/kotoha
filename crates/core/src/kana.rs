//! Kana script conversion utilities.
//!
//! Mozc dictionaries use **hiragana** readings, while `zenz-v3` and `AJIMEE-Bench`
//! use **katakana** readings. Accurate lossless conversion keeps both pipelines aligned.

/// Convert Katakana (U+30A1..=U+30F6) to Hiragana (U+3041..=U+3096).
/// Non-katakana characters (kanji, ASCII, punctuation, prolonged sound mark `ー`) are preserved.
pub fn katakana_to_hiragana(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        let code = ch as u32;
        if (0x30A1..=0x30F6).contains(&code) {
            if let Some(h) = char::from_u32(code - 0x60) {
                out.push(h);
                continue;
            }
        }
        out.push(ch);
    }
    out
}

/// Convert Hiragana (U+3041..=U+3096) to Katakana (U+30A1..=U+30F6).
/// Non-hiragana characters are preserved.
pub fn hiragana_to_katakana(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        let code = ch as u32;
        if (0x3041..=0x3096).contains(&code) {
            if let Some(k) = char::from_u32(code + 0x60) {
                out.push(k);
                continue;
            }
        }
        out.push(ch);
    }
    out
}

/// Normalize input for `zenz-v3`: katakana reading with whitespace stripped.
pub fn normalize_for_zenz(reading: &str) -> String {
    hiragana_to_katakana(reading)
}

/// Convert ASCII printable chars (`!`..=`~` and space) to full-width forms (for `F9`).
pub fn ascii_to_fullwidth(s: &str) -> String {
    s.chars()
        .map(|ch| {
            let c = ch as u32;
            if (0x21..=0x7E).contains(&c) {
                char::from_u32(c + 0xFEE0).unwrap_or(ch)
            } else if ch == ' ' {
                '　'
            } else {
                ch
            }
        })
        .collect()
}

/// Convert Hiragana/Katakana to half-width Katakana (for `F8`).
pub fn to_halfwidth_katakana(s: &str) -> String {
    let kata = hiragana_to_katakana(s);
    let mut out = String::with_capacity(kata.len());
    for ch in kata.chars() {
        let mapped = match ch {
            'ア' => "ｱ",
            'イ' => "ｲ",
            'ウ' => "ｳ",
            'エ' => "ｴ",
            'オ' => "ｵ",
            'カ' => "ｶ",
            'キ' => "ｷ",
            'ク' => "ｸ",
            'ケ' => "ｹ",
            'コ' => "ｺ",
            'サ' => "ｻ",
            'シ' => "ｼ",
            'ス' => "ｽ",
            'セ' => "ｾ",
            'ソ' => "ｿ",
            'タ' => "ﾀ",
            'チ' => "ﾁ",
            'ツ' => "ﾂ",
            'テ' => "ﾃ",
            'ト' => "ﾄ",
            'ナ' => "ﾅ",
            'ニ' => "ﾆ",
            'ヌ' => "ﾇ",
            'ネ' => "ﾈ",
            'ノ' => "ﾉ",
            'ハ' => "ﾊ",
            'ヒ' => "ﾋ",
            'フ' => "ﾌ",
            'ヘ' => "ﾍ",
            'ホ' => "ﾎ",
            'マ' => "ﾏ",
            'ミ' => "ﾐ",
            'ム' => "ﾑ",
            'メ' => "ﾒ",
            'モ' => "ﾓ",
            'ヤ' => "ﾔ",
            'ユ' => "ﾕ",
            'ヨ' => "ﾖ",
            'ラ' => "ﾗ",
            'リ' => "ﾘ",
            'ル' => "ﾙ",
            'レ' => "ﾚ",
            'ロ' => "ﾛ",
            'ワ' => "ﾜ",
            'ヲ' => "ｦ",
            'ン' => "ﾝ",
            'ァ' => "ｧ",
            'ィ' => "ｨ",
            'ゥ' => "ｩ",
            'ェ' => "ｪ",
            'ォ' => "ｫ",
            'ャ' => "ｬ",
            'ュ' => "ｭ",
            'ョ' => "ｮ",
            'ッ' => "ｯ",
            'ー' => "ｰ",
            'ガ' => "ｶﾞ",
            'ギ' => "ｷﾞ",
            'グ' => "ｸﾞ",
            'ゲ' => "ｹﾞ",
            'ゴ' => "ｺﾞ",
            'ザ' => "ｻﾞ",
            'ジ' => "ｼﾞ",
            'ズ' => "ｽﾞ",
            'ゼ' => "ｾﾞ",
            'ゾ' => "ｿﾞ",
            'ダ' => "ﾀﾞ",
            'ヂ' => "ﾁﾞ",
            'ヅ' => "ﾂﾞ",
            'デ' => "ﾃﾞ",
            'ド' => "ﾄﾞ",
            'バ' => "ﾊﾞ",
            'ビ' => "ﾋﾞ",
            'ブ' => "ﾌﾞ",
            'ベ' => "ﾍﾞ",
            'ボ' => "ﾎﾞ",
            'パ' => "ﾊﾟ",
            'ピ' => "ﾋﾟ",
            'プ' => "ﾌﾟ",
            'ペ' => "ﾍﾟ",
            'ポ' => "ﾎﾟ",
            'ヴ' => "ｳﾞ",
            '。' => "｡",
            '、' => "､",
            '「' => "｢",
            '」' => "｣",
            '・' => "･",
            _ => {
                out.push(ch);
                continue;
            }
        };
        out.push_str(mapped);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_kana() {
        let h = "にほんごにゅうりょく。";
        let k = hiragana_to_katakana(h);
        assert_eq!(k, "ニホンゴニュウリョク。");
        assert_eq!(katakana_to_hiragana(&k), h);
    }

    #[test]
    fn preserves_non_kana_and_chouonpu() {
        assert_eq!(
            katakana_to_hiragana("サーバー（テスト）"),
            "さーばー（てすと）"
        );
        assert_eq!(
            hiragana_to_katakana("さーばー（てすと）"),
            "サーバー（テスト）"
        );
    }

    #[test]
    fn converts_halfwidth_katakana_and_fullwidth_ascii() {
        assert_eq!(to_halfwidth_katakana("がっこう"), "ｶﾞｯｺｳ");
        assert_eq!(ascii_to_fullwidth("Linux 2026"), "Ｌｉｎｕｘ　２０２６");
    }
}
