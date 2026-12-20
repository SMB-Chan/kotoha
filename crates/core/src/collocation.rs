//! Local Japanese collocations for homophones. A cue applies to the
//! disputed span only. Preserve the original spelling as a candidate.

use crate::context::{next_char_boundary, safe_prefix_bytes};

const STRONG: i32 = 2400;

/// A cue must be adjacent to the disputed word (including across the caret).
/// Each pair has a bounded influence, independent of sentence length.
fn preference(word: &str, before: &str, after: &str) -> i32 {
    let object = before.strip_suffix('を').unwrap_or("");
    let has_object = |nouns: &[&str]| nouns.iter().any(|noun| object.ends_with(noun));
    let starts = |forms: &[&str]| forms.iter().any(|form| after.starts_with(form));

    match word {
        "専攻"
            if has_object(&[
                "学",
                "語",
                "歴史",
                "美術",
                "音楽",
                "法律",
                "建築",
                "デザイン",
                "政治",
                "経済",
                "物理",
            ]) =>
        {
            1400
        }
        "選考" if has_object(&["候補", "応募者", "選手", "作品", "受賞者", "委員"]) => {
            1400
        }
        "先行" if before.ends_with('に') && starts(&["し", "す"]) => 800,
        "書" if has_object(&[
            "手紙",
            "文章",
            "記事",
            "本",
            "小説",
            "日記",
            "原稿",
            "脚本",
            "論文",
            "名前",
            "詩",
            "歌詞",
            "コード",
            "メール",
        ]) =>
        {
            1400
        }
        "描" if has_object(&[
            "絵",
            "漫画",
            "風景",
            "人物",
            "イラスト",
            "図",
            "線",
            "円",
            "肖像",
            "夢",
        ]) =>
        {
            1400
        }
        // A narrative can also be illustrated. Only break close ties.
        "書" if has_object(&["物語", "続編", "新作", "短編", "長編", "自伝"]) => 450,
        "履" if has_object(&["靴", "靴下", "サンダル", "ブーツ"]) => 1200,
        "穿" if has_object(&["ズボン", "パンツ", "スカート"]) => 1200,
        "取" if has_object(&["連絡", "休暇", "時間", "資格", "責任"]) => 1200,
        "撮" if has_object(&["写真", "動画", "映像", "映画"]) => 1400,
        "橋" if starts(&["を渡", "を架", "をわた", "が架"]) => 1400,
        "箸" if starts(&["で食", "でつま", "を持", "で挟"]) => 1400,
        "機械" if starts(&["を操作", "を修理", "が故障", "を動か"]) => 1400,
        "機会" if starts(&["を得", "を逃", "を設け", "に恵まれ"]) => 1400,
        "弱冠" if followed_by_age(after) => STRONG,
        "過熱"
            if abstract_heat(before) && !starts(&["式", "器", "装置", "調理", "時間", "温度"]) =>
        {
            STRONG
        }
        "加熱" if has_object(&["鍋", "肉", "水", "食品", "材料", "油", "試料"]) => 1400,
        _ => 0,
    }
}

fn followed_by_age(text: &str) -> bool {
    let rest = text.trim_start_matches(|c: char| {
        c.is_ascii_digit() || ('０'..='９').contains(&c) || "〇零一二三四五六七八九十百".contains(c)
    });
    rest.len() < text.len() && rest.starts_with(['歳', '才'])
}

fn abstract_heat(before: &str) -> bool {
    // A short adjectival modifier may sit between a noun and 過熱.
    // Stay inside the noun phrase and don't cross punctuation or particles.
    let head = before
        .rsplit_once('の')
        .filter(|(_, modifier)| {
            modifier.ends_with('な')
                && modifier.chars().count() <= 5
                && modifier
                    .chars()
                    .all(|c| ('ぁ'..='ん').contains(&c) || ('一'..='龯').contains(&c))
                && !modifier.contains(['を', 'が', 'に', 'は', 'で'])
        })
        .map_or(before, |(noun, _)| noun);
    let head = head.strip_suffix(['の', 'が', 'は']).unwrap_or(head);
    [
        "景気",
        "経済",
        "相場",
        "市場",
        "投資",
        "人気",
        "需要",
        "競争",
        "報道",
        "議論",
        "論争",
        "欲求",
        "ブーム",
        "選挙戦",
    ]
    .iter()
    .any(|noun| head.ends_with(noun))
}

// Include inflecting verb stems so past and non-past forms share cues.
const SPELLINGS: &[&[&str]] = &[
    &["専攻", "選考", "先行", "先攻"],
    &["書", "描"],
    &["履", "穿", "吐"],
    &["取", "撮", "採", "捕"],
    &["橋", "箸", "端"],
    &["機械", "機会", "器械"],
    &["若干", "弱冠"],
    &["加熱", "過熱"],
];

/// Find locally preferred spellings by varying one word at a time.
/// Use the full local phrase for scoring, but return only the edited span.
fn alternatives(surface: &str, left: &str, right: &str) -> Vec<(String, i32)> {
    let left = &left[next_char_boundary(left, left.len().saturating_sub(48))..];
    let right = safe_prefix_bytes(right, 48);
    let phrase = format!("{left}{surface}{right}");
    let mut results = Vec::new();
    for &group in SPELLINGS {
        for &word in group {
            for (idx, _) in surface.match_indices(word) {
                let end = idx + word.len();
                let before = &phrase[..left.len() + idx];
                let after = &phrase[left.len() + end..];
                for &alt in group {
                    if alt == word {
                        continue;
                    }
                    let bonus = preference(alt, before, after);
                    if bonus > 0 {
                        let variant = format!("{}{}{}", &surface[..idx], alt, &surface[end..]);
                        results.push((variant, bonus));
                    }
                }
            }
        }
    }
    results
}

/// Only change rankings between candidates which differ in one spelling.
/// A strong construction can supply one missing variant of the best model
/// hypothesis, subject to complete phonetic verification by the caller.
pub(crate) fn rerank(
    candidates: &mut Vec<(String, i32)>,
    left: &str,
    right: &str,
    aligned: impl Fn(&str) -> bool,
) {
    let Some((best, (_, best_score))) = candidates
        .iter()
        .enumerate()
        .min_by_key(|(_, (_, score))| *score)
    else {
        return;
    };
    let mut bonuses = vec![0; candidates.len()];
    let mut extra = None;
    for (i, (surface, _)) in candidates.iter().enumerate() {
        for (variant, bonus) in alternatives(surface, left, right) {
            if let Some(j) = candidates.iter().position(|(s, _)| *s == variant) {
                bonuses[j] = bonuses[j].max(bonus);
            } else if i == best && bonus == STRONG && extra.is_none() && aligned(&variant) {
                // Prefer the inferred spelling by only a small margin.
                extra = Some((variant, best_score.saturating_sub(200)));
            }
        }
    }
    for ((_, score), bonus) in candidates.iter_mut().zip(bonuses) {
        *score = score.saturating_sub(bonus);
    }
    candidates.extend(extra);
}

#[cfg(test)]
mod tests {
    use super::followed_by_age;

    fn rerank(c: &mut Vec<(String, i32)>, left: &str, right: &str) {
        super::rerank(c, left, right, |_| false);
    }

    #[test]
    fn verb_cue_can_cross_left_boundary() {
        let mut c = vec![("取った".to_string(), 0), ("撮った".to_string(), 300)];
        rerank(&mut c, "旅行先で写真を", "");
        assert!(c[1].1 < c[0].1);
        let mut c = vec![("取った".to_string(), 300), ("撮った".to_string(), 0)];
        rerank(&mut c, "長期休暇を", "");
        assert!(c[0].1 < c[1].1);
    }

    #[test]
    fn right_context_and_numeric_counters() {
        for age in ["二十一歳", "１９才", "18歳"] {
            let mut c = vec![("若干".into(), 0), ("弱冠".into(), 300)];
            rerank(&mut c, "", age);
            assert!(c[1].1 < c[0].1);
        }
        assert!(!followed_by_age("20人"));
        assert!(!followed_by_age("歳月"));
        let mut c = vec![("機会".into(), 0), ("機械".into(), 300)];
        rerank(&mut c, "", "が故障した");
        assert!(c[1].1 < c[0].1);
    }

    #[test]
    fn equipment_and_cooking_are_not_abstract_heat() {
        for noun in ["加熱式", "加熱器", "加熱調理"] {
            assert!(super::alternatives(noun, "人気の", "").is_empty());
        }
    }

    #[test]
    fn requires_local_evidence_and_matching_surroundings() {
        for left in ["市場。食品を", "油を", "市場を歩いた。"] {
            let mut c = vec![("加熱".into(), 0), ("過熱".into(), 100)];
            rerank(&mut c, left, "");
            assert!(c[0].1 < c[1].1);
        }
        let mut c = vec![("写真を取った人".into(), 0), ("写真を撮った".into(), 100)];
        rerank(&mut c, "", "");
        assert_eq!(c[1].1, 100);
    }
}
