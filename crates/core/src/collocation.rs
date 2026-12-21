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
        "解放"
            if has_object(&["人質", "捕虜", "奴隷", "市民", "民衆", "精神"])
                || starts(&["を勝ち取", "を求め", "され", "運動", "軍"])
                || before.ends_with("から")
                || contains_any(before, &["釈放", "監禁", "拘束", "束縛", "抑圧", "死刑", "冤罪"]) =>
        {
            1400
        }
        "開放"
            if has_object(&["窓", "扉", "ドア", "門", "会場", "施設", "公園", "市場"])
                || before.ends_with("一般")
                || before.ends_with("無料")
                || starts(&["感", "的", "弦"]) =>
        {
            1400
        }
        "追究"
            if has_object(&[
                "責任", "原因", "真相", "本質", "問題", "疑問", "理由", "根拠", "のか",
            ]) =>
        {
            1400
        }
        "追求"
            if has_object(&[
                "利益", "理想", "効率", "品質", "美", "幸福", "快適", "合理", "勝利",
            ]) =>
        {
            1400
        }
        "要因"
            if starts(&["を含む", "となる", "になる", "として", "の一つ", "を分析", "を特定"])
                || before.ends_with("主義")
                || before.ends_with("主要")
                || before.ends_with("最大")
                || before.ends_with("重要") =>
        {
            STRONG
        }
        "要員"
            if starts(&["を確保", "を配置", "を派遣", "が不足", "の確保", "の配置", "として"])
                && contains_any(before, &["警備", "保安", "整備", "運転", "開発", "担当", "派遣"]) =>
        {
            1400
        }
        "三十" if starts(&["も半ば", "歳", "才", "代", "年", "日", "分", "秒", "人", "万"]) => {
            1600
        }
        "三重" if starts(&["県", "塔", "苦", "奏", "構造", "殺", "丸"]) => 1400,
        "遮光下" if !starts(&["し", "す", "装置", "処理"]) => 1200,
        "方"
            if (before.ends_with("男性") || before.ends_with("女性"))
                && starts(&["の土蔵", "の自宅", "の宅", "の家", "の庭"]) =>
        {
            1200
        }
        "造" if has_object(&["城", "船", "橋", "酒", "庭園", "ダム", "建物", "館"])
            || starts(&["った城", "られた城", "った船", "った酒"]) =>
        {
            1200
        }
        "移行"
            if contains_any(before, &["システム", "サーバー", "データ", "計画", "体制"])
                || starts(&["し", "す", "期間", "作業", "計画"]) =>
        {
            1200
        }
        "以降" if ends_with_time_or_digit(before) => 1400,
        "回答" if has_object(&["質問", "アンケート", "問い合わせ", "取材"]) || before.ends_with("への") => {
            1200
        }
        "解答" if has_object(&["問題", "試験", "テスト", "設問"]) || starts(&["用紙", "欄", "例"]) => {
            1200
        }
        "保障" if contains_any(before, &["安全", "社会", "生活", "人権", "権利", "身分"]) => 1400,
        "補償" if contains_any(before, &["損害", "被害", "賠償", "休業", "労災"]) => 1400,
        "保証" if contains_any(before, &["品質", "製品", "債務", "動作"]) || starts(&["書", "期間", "人"]) => {
            1200
        }
        "有性" if starts(&["世代", "生殖", "胞子"]) => 1600,
        "優生" if starts(&["学", "思想", "保護", "法"]) => 1400,
        "城"
            if contains_any(before, &["宿所", "居城", "築い", "造っ", "建て", "攻め", "落とし"])
                || starts(&["を築", "を造", "を攻", "を落", "跡", "下町", "主"]) =>
        {
            1400
        }
        "養成"
            if contains_any(
                before,
                &["人材", "経営者", "技術者", "選手", "教師", "教員", "医師", "職人", "後継"],
            ) || starts(&["所", "講座", "学校", "課程", "コース"]) =>
        {
            1400
        }
        "要請"
            if contains_any(before, &["協力", "支援", "派遣", "出動", "避難", "自粛", "緊急"])
                || starts(&["に応", "を受け", "を出"]) =>
        {
            1400
        }
        _ => 0,
    }
}

fn contains_any(text: &str, cues: &[&str]) -> bool {
    cues.iter().any(|c| text.contains(c))
}

fn ends_with_time_or_digit(text: &str) -> bool {
    text.chars().last().is_some_and(|c| {
        c.is_ascii_digit()
            || ('０'..='９').contains(&c)
            || matches!(c, '年' | '月' | '日' | '時' | '紀' | '代' | '期' | '回' | '話' | '巻')
    })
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
    &["開放", "解放"],
    &["追求", "追究"],
    &["要因", "要員"],
    &["三十", "三重", "三銃"],
    &["遮光化", "遮光下"],
    &["形", "方", "型"],
    &["作", "造", "創"],
    &["移行", "以降"],
    &["回答", "解答"],
    &["保証", "保障", "補償"],
    &["有性", "優生", "優勢"],
    &["城", "白"],
    &["養成", "要請", "妖精"],
];

/// Find locally preferred spellings by varying one word at a time.
/// Returns `(edited_span_start, variant_surface, bonus)` so independent collocations
/// at different positions in the same sentence can both contribute without double-counting
/// the same position.
fn alternatives(surface: &str, left: &str, right: &str) -> Vec<(usize, String, i32)> {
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
                        results.push((idx, variant, bonus));
                    }
                }
            }
        }
    }
    results
}

/// Only change rankings between candidates which differ in one spelling per cue.
/// Independent cues at distinct spans in a long sentence accumulate (capped) without
/// double-counting the same span. A strong construction can supply one missing variant
/// of the best model hypothesis, subject to complete phonetic verification by the caller.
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
    let mut span_bonuses: Vec<std::collections::HashMap<usize, i32>> =
        vec![std::collections::HashMap::new(); candidates.len()];
    let mut extra = None;
    for (i, (surface, _)) in candidates.iter().enumerate() {
        for (span_idx, variant, bonus) in alternatives(surface, left, right) {
            if let Some(j) = candidates.iter().position(|(s, _)| *s == variant) {
                let entry = span_bonuses[j].entry(span_idx).or_insert(0);
                *entry = (*entry).max(bonus);
            } else if i == best && bonus == STRONG && extra.is_none() && aligned(&variant) {
                // Prefer the inferred spelling by only a small margin.
                extra = Some((variant, best_score.saturating_sub(200)));
            }
        }
    }
    for ((_, score), spans) in candidates.iter_mut().zip(span_bonuses) {
        let total: i32 = spans.into_values().sum::<i32>().min(3_600);
        *score = score.saturating_sub(total);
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
    fn disambiguates_everyday_homophones_with_local_cues() {
        let mut c = vec![("開放を勝ち取った".to_string(), 0), ("解放を勝ち取った".to_string(), 400)];
        rerank(&mut c, "釈放運動を行い、", "");
        assert!(c[1].1 < c[0].1);

        let mut c = vec![("追求し".to_string(), 0), ("追究し".to_string(), 400)];
        rerank(&mut c, "真相を", "");
        assert!(c[1].1 < c[0].1);

        let mut c = vec![("三重も半ば".to_string(), 0), ("三十も半ば".to_string(), 600)];
        rerank(&mut c, "有名で", "にして");
        assert!(c[1].1 < c[0].1);

        let mut c = vec![("民主主義要員を含む".to_string(), 0)];
        super::rerank(&mut c, "", "", |_| true);
        assert!(c.iter().any(|(s, _)| s == "民主主義要因を含む"));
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
