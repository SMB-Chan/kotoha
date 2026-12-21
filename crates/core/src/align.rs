//! Forced phonetic lattice alignment between a hiragana `reading` and a neural candidate `surface`
//! using Mozc's 1.26M-entry dictionary and exact `2672×2672` `ConnectionMatrix`.
//!
//! Catches neural hallucinations in `< 0.2 ms` per candidate:
//! - Phonetic mismatches (e.g. `もろく` → `も緑`, `さいさうんどう` → `再左腕`, `だか` → `打開`)
//! - Dropped reading spans (e.g. `（せいさくきょく` → `（`, `法務省令（）`)
//! - Hallucinated trailing words (e.g. extra `である。`)
//! - Computes exact Mozc lattice cost + final morpheme `right_id` for right-context scoring.

use crate::dict::{ConnectionMatrix, Dictionary, Pos, connection_cost};

/// Result of aligning a `reading` to a candidate `surface`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AlignmentScore {
    /// Total unaligned units (dropped reading + extra surface + phonetic mismatches).
    pub unaligned_chars: usize,
    /// Reading characters skipped without matching any surface span.
    pub dropped_reading_chars: usize,
    /// Surface characters present without matching any reading span.
    pub extra_surface_chars: usize,
    /// Exact Mozc word + `2672×2672` connection cost along the best aligned path.
    pub lattice_cost: i32,
    /// First morpheme's Mozc `left_id` (used to score transition from `left_context`).
    pub first_left_id: u16,
    pub first_pos: Pos,
    /// Final morpheme's Mozc `right_id` (used to score transition into `right_context`).
    pub last_right_id: u16,
    pub last_pos: Pos,
}

#[derive(Debug, Clone)]
struct AlignEdge {
    end_r: usize,
    surface: String,
    surface_chars: usize,
    pos: Pos,
    lid: u16,
    rid: u16,
    cost: i32,
    is_rendaku: bool,
}

#[derive(Debug, Clone, Copy)]
struct Cell {
    unaligned: u32,
    dropped_r: u32,
    extra_s: u32,
    cost: i32,
    first_lid: u16,
    first_pos: Pos,
    last_rid: u16,
    last_pos: Pos,
}

impl Cell {
    const INF: Self = Self {
        unaligned: u32::MAX,
        dropped_r: 0,
        extra_s: 0,
        cost: i32::MAX / 4,
        first_lid: 0,
        first_pos: Pos::Bos,
        last_rid: 0,
        last_pos: Pos::Bos,
    };

    #[inline]
    fn is_better_than(&self, other: &Self) -> bool {
        (self.unaligned, self.cost) < (other.unaligned, other.cost)
    }
}

/// Precomputed per-reading dictionary edge cache enabling `< 0.2 ms` alignment
/// across all N-best neural candidates for the same `reading`.
pub struct ReadingAligner<'a> {
    reading: &'a str,
    r_chars: Vec<char>,
    r_bytes: Vec<usize>,
    edges_at: Vec<Vec<AlignEdge>>,
    conn: Option<&'a ConnectionMatrix>,
}

impl<'a> ReadingAligner<'a> {
    pub fn new(dict: &Dictionary, conn: Option<&'a ConnectionMatrix>, reading: &'a str) -> Self {
        let mut r_chars = Vec::new();
        let mut r_bytes = Vec::new();
        for (b, ch) in reading.char_indices() {
            r_bytes.push(b);
            r_chars.push(ch);
        }
        r_bytes.push(reading.len());
        let r_len = r_chars.len();

        let mut edges_at = vec![Vec::new(); r_len];
        for r in 0..r_len {
            let start_b = r_bytes[r];
            let suffix = &reading[start_b..];
            dict.common_prefix_visit_full(suffix, 80, |w_read, w_surf, pos, lid, rid, cost| {
                let end_b = start_b + w_read.len();
                if let Ok(end_r) = r_bytes.binary_search(&end_b) {
                    edges_at[r].push(AlignEdge {
                        end_r,
                        surface: w_surf.to_string(),
                        surface_chars: w_surf.chars().count(),
                        pos,
                        lid,
                        rid,
                        cost,
                        is_rendaku: false,
                    });
                }
            });

            // Handle Japanese compound rendaku (連濁), e.g. `支援試合` (`しえん` + `しあい` -> `じあい`),
            // `朝駆け` (`あさ` + `かけ` -> `がけ`), `花火` (`はな` + `ひ` -> `び`).
            if r > 0 {
                let first_ch = r_chars[r];
                let rest = &suffix[first_ch.len_utf8()..];
                for &base_ch in unvoice_rendaku(first_ch) {
                    let mut unvoiced = String::with_capacity(suffix.len());
                    unvoiced.push(base_ch);
                    unvoiced.push_str(rest);
                    dict.common_prefix_visit_full(
                        &unvoiced,
                        48,
                        |w_read, w_surf, pos, lid, rid, cost| {
                            // Only allow rendaku on kanji-bearing words (never standalone particles).
                            if !w_surf.chars().any(is_kanji) {
                                return;
                            }
                            let end_b = start_b + w_read.len();
                            if let Ok(end_r) = r_bytes.binary_search(&end_b) {
                                edges_at[r].push(AlignEdge {
                                    end_r,
                                    surface: w_surf.to_string(),
                                    surface_chars: w_surf.chars().count(),
                                    pos,
                                    lid,
                                    rid,
                                    cost: cost.saturating_add(600),
                                    is_rendaku: true,
                                });
                            }
                        },
                    );
                }
            }
        }

        Self {
            reading,
            r_chars,
            r_bytes,
            edges_at,
            conn,
        }
    }

    #[inline]
    fn trans_cost(&self, prev_pos: Pos, prev_rid: u16, next_pos: Pos, next_lid: u16) -> i32 {
        if let Some(conn) = self.conn {
            conn.cost(prev_rid, next_lid)
        } else {
            connection_cost(prev_pos, next_pos)
        }
    }

    /// Align `self.reading` to `surface`, returning phonetic mismatch counts and Mozc lattice cost.
    pub fn align(&self, surface: &str) -> Option<AlignmentScore> {
        let r_len = self.r_chars.len();
        let mut s_chars = Vec::new();
        let mut s_bytes = Vec::new();
        for (b, ch) in surface.char_indices() {
            s_bytes.push(b);
            s_chars.push(ch);
        }
        s_bytes.push(surface.len());
        let s_len = s_chars.len();

        // Guard against pathological ultra-long inputs.
        if (r_len + 1) * (s_len + 1) > 48_000 {
            return None;
        }

        let stride = s_len + 1;
        let mut dp = vec![Cell::INF; (r_len + 1) * stride];
        dp[0] = Cell {
            unaligned: 0,
            dropped_r: 0,
            extra_s: 0,
            cost: 0,
            first_lid: 0,
            first_pos: Pos::Bos,
            last_rid: 0,
            last_pos: Pos::Bos,
        };

        for r in 0..=r_len {
            let row = r * stride;
            for s in 0..=s_len {
                let cur = dp[row + s];
                if cur.unaligned == u32::MAX {
                    continue;
                }
                let at_start = r == 0 && s == 0;

                // 1. Exact Mozc dictionary edges matching reading[r..] and surface[s..].
                if r < r_len && s < s_len {
                    let s_tail = &surface[s_bytes[s]..];
                    for edge in &self.edges_at[r] {
                        // Rendaku (連濁) only occurs inside compounds following a content morpheme,
                        // never after particles (`は`, `が`, `を`, `も`) or punctuation (`、`, `「`).
                        if edge.is_rendaku && !allows_following_rendaku(cur.last_pos) {
                            continue;
                        }
                        let next_s = s + edge.surface_chars;
                        if next_s <= s_len && s_tail.starts_with(&edge.surface) {
                            let tc =
                                self.trans_cost(cur.last_pos, cur.last_rid, edge.pos, edge.lid);
                            let (first_lid, first_pos) = if at_start {
                                (edge.lid, edge.pos)
                            } else {
                                (cur.first_lid, cur.first_pos)
                            };
                            let cand = Cell {
                                unaligned: cur.unaligned,
                                dropped_r: cur.dropped_r,
                                extra_s: cur.extra_s,
                                cost: cur.cost.saturating_add(tc).saturating_add(edge.cost),
                                first_lid,
                                first_pos,
                                last_rid: edge.rid,
                                last_pos: edge.pos,
                            };
                            let dst = &mut dp[edge.end_r * stride + next_s];
                            if cand.is_better_than(dst) {
                                *dst = cand;
                            }
                        }
                    }

                    // 2. Direct phonetic character identity (kana/katakana/width/punct).
                    if char_phonetic_eq(self.r_chars[r], s_chars[s]) {
                        let step_cost = if is_punct_or_ascii(s_chars[s]) {
                            2500
                        } else {
                            5200
                        };
                        let next_pos = if is_punct_or_ascii(s_chars[s]) {
                            Pos::Punct
                        } else {
                            Pos::Other
                        };
                        let (first_lid, first_pos) = if at_start {
                            (0, next_pos)
                        } else {
                            (cur.first_lid, cur.first_pos)
                        };
                        let cand = Cell {
                            unaligned: cur.unaligned,
                            dropped_r: cur.dropped_r,
                            extra_s: cur.extra_s,
                            cost: cur.cost.saturating_add(step_cost),
                            first_lid,
                            first_pos,
                            last_rid: 0,
                            last_pos: next_pos,
                        };
                        let dst = &mut dp[(r + 1) * stride + (s + 1)];
                        if cand.is_better_than(dst) {
                            *dst = cand;
                        }
                    }

                    // 3. Arabic / fullwidth numeral span matching spoken Japanese number readings
                    // (e.g. `13` <-> `じゅうさん`, `2` <-> `に`, `6` <-> `しっくす`, `2006` <-> `にせんろく`).
                    if to_ascii_digit(s_chars[s]).is_some() {
                        let mut s_end = s;
                        let mut digits = String::new();
                        while s_end < s_len && digits.len() < 12 {
                            if let Some(d) = to_ascii_digit(s_chars[s_end]) {
                                digits.push(d);
                                s_end += 1;
                            } else {
                                break;
                            }
                        }
                        let r_tail = &self.reading[self.r_bytes[r]..];
                        for dr in match_numeral_reading_chars(r_tail, &digits) {
                            if r + dr <= r_len {
                                let (first_lid, first_pos) = if at_start {
                                    (0, Pos::Noun)
                                } else {
                                    (cur.first_lid, cur.first_pos)
                                };
                                let cand = Cell {
                                    unaligned: cur.unaligned,
                                    dropped_r: cur.dropped_r,
                                    extra_s: cur.extra_s,
                                    cost: cur.cost.saturating_add(4400),
                                    first_lid,
                                    first_pos,
                                    last_rid: 0,
                                    last_pos: Pos::Noun,
                                };
                                let dst = &mut dp[(r + dr) * stride + s_end];
                                if cand.is_better_than(dst) {
                                    *dst = cand;
                                }
                            }
                        }
                    }

                    // 4. ASCII/fullwidth Latin letter spoken acronym match (e.g. `M` <-> `えむ`, `I` <-> `あい`).
                    if let Some(ascii_lo) = to_ascii_lower_letter(s_chars[s]) {
                        let r_tail = &self.reading[self.r_bytes[r]..];
                        for spoken in ascii_letter_readings(ascii_lo) {
                            if r_tail.starts_with(spoken) {
                                let dr = spoken.chars().count();
                                if r + dr <= r_len {
                                    let (first_lid, first_pos) = if at_start {
                                        (0, Pos::Noun)
                                    } else {
                                        (cur.first_lid, cur.first_pos)
                                    };
                                    let cand = Cell {
                                        unaligned: cur.unaligned,
                                        dropped_r: cur.dropped_r,
                                        extra_s: cur.extra_s,
                                        cost: cur.cost.saturating_add(5800),
                                        first_lid,
                                        first_pos,
                                        last_rid: 0,
                                        last_pos: Pos::Noun,
                                    };
                                    let dst = &mut dp[(r + dr) * stride + (s + 1)];
                                    if cand.is_better_than(dst) {
                                        *dst = cand;
                                    }
                                }
                            }
                        }
                    }

                    // 5a. Unaligned substitution (1 reading char <-> 1 surface char).
                    let sub_cand = Cell {
                        unaligned: cur.unaligned + 1,
                        dropped_r: cur.dropped_r,
                        extra_s: cur.extra_s,
                        cost: cur.cost.saturating_add(14_000),
                        first_lid: cur.first_lid,
                        first_pos: cur.first_pos,
                        last_rid: 0,
                        last_pos: Pos::Other,
                    };
                    let dst = &mut dp[(r + 1) * stride + (s + 1)];
                    if sub_cand.is_better_than(dst) {
                        *dst = sub_cand;
                    }
                }

                // 5b. Dropped reading char (reading advanced, surface didn't).
                if r < r_len {
                    let drop_cand = Cell {
                        unaligned: cur.unaligned + 1,
                        dropped_r: cur.dropped_r + 1,
                        extra_s: cur.extra_s,
                        cost: cur.cost.saturating_add(14_000),
                        first_lid: cur.first_lid,
                        first_pos: cur.first_pos,
                        last_rid: cur.last_rid,
                        last_pos: cur.last_pos,
                    };
                    let dst = &mut dp[(r + 1) * stride + s];
                    if drop_cand.is_better_than(dst) {
                        *dst = drop_cand;
                    }
                }

                // 5c. Extra hallucinated surface char (surface advanced, reading didn't).
                if s < s_len {
                    let extra_cand = Cell {
                        unaligned: cur.unaligned + 1,
                        dropped_r: cur.dropped_r,
                        extra_s: cur.extra_s + 1,
                        cost: cur.cost.saturating_add(14_000),
                        first_lid: cur.first_lid,
                        first_pos: cur.first_pos,
                        last_rid: cur.last_rid,
                        last_pos: cur.last_pos,
                    };
                    let dst = &mut dp[row + (s + 1)];
                    if extra_cand.is_better_than(dst) {
                        *dst = extra_cand;
                    }
                }
            }
        }

        let end = dp[r_len * stride + s_len];
        if end.unaligned == u32::MAX {
            return None;
        }
        let eos = self.trans_cost(end.last_pos, end.last_rid, Pos::Eos, 0);
        Some(AlignmentScore {
            unaligned_chars: end.unaligned as usize,
            dropped_reading_chars: end.dropped_r as usize,
            extra_surface_chars: end.extra_s as usize,
            lattice_cost: end.cost.saturating_add(eos),
            first_left_id: end.first_lid,
            first_pos: end.first_pos,
            last_right_id: end.last_rid,
            last_pos: end.last_pos,
        })
    }
}

#[inline]
fn normalize_char_for_eq(ch: char) -> char {
    let c = ch as u32;
    if (0x30A1..=0x30F6).contains(&c) {
        // Katakana -> Hiragana
        char::from_u32(c - 0x60).unwrap_or(ch)
    } else if (0xFF01..=0xFF5E).contains(&c) {
        // Fullwidth ASCII -> Halfwidth ASCII lowercase
        char::from_u32(c - 0xFEE0)
            .unwrap_or(ch)
            .to_ascii_lowercase()
    } else if ch == '，' {
        '、'
    } else if ch == '．' {
        '。'
    } else if ch == '　' {
        ' '
    } else if ch == 'ヴ' || ch == 'ゔ' {
        'ぶ'
    } else {
        ch.to_ascii_lowercase()
    }
}

#[inline]
fn char_phonetic_eq(r: char, s: char) -> bool {
    normalize_char_for_eq(r) == normalize_char_for_eq(s)
}

#[inline]
fn allows_following_rendaku(prev_pos: Pos) -> bool {
    matches!(
        prev_pos,
        Pos::Noun | Pos::Verb | Pos::Adj | Pos::Prefix | Pos::Suffix
    )
}

#[inline]
fn is_kanji(ch: char) -> bool {
    let c = ch as u32;
    (0x4E00..=0x9FFF).contains(&c) || (0x3400..=0x4DBF).contains(&c) || ch == '々'
}

fn unvoice_rendaku(ch: char) -> &'static [char] {
    match ch {
        'が' => &['か'],
        'ぎ' => &['き'],
        'ぐ' => &['く'],
        'げ' => &['け'],
        'ご' => &['こ'],
        'ざ' => &['さ'],
        'じ' => &['し', 'ち'],
        'ず' => &['す', 'つ'],
        'ぜ' => &['せ'],
        'ぞ' => &['そ'],
        'だ' => &['た'],
        'ぢ' => &['ち'],
        'づ' => &['つ'],
        'で' => &['て'],
        'ど' => &['と'],
        'ば' | 'ぱ' => &['は'],
        'び' | 'ぴ' => &['ひ'],
        'ぶ' | 'ぷ' => &['ふ'],
        'べ' | 'ぺ' => &['へ'],
        'ぼ' | 'ぽ' => &['ほ'],
        _ => &[],
    }
}

#[inline]
fn is_punct_or_ascii(ch: char) -> bool {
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
                | '…'
        )
}

#[inline]
fn to_ascii_digit(ch: char) -> Option<char> {
    if ch.is_ascii_digit() {
        Some(ch)
    } else if ('０'..='９').contains(&ch) {
        char::from_u32(ch as u32 - 0xFEE0)
    } else {
        None
    }
}

#[inline]
fn to_ascii_lower_letter(ch: char) -> Option<char> {
    if ch.is_ascii_alphabetic() {
        Some(ch.to_ascii_lowercase())
    } else if ('Ａ'..='Ｚ').contains(&ch) || ('ａ'..='ｚ').contains(&ch) {
        char::from_u32(ch as u32 - 0xFEE0).map(|c| c.to_ascii_lowercase())
    } else {
        None
    }
}

fn ascii_letter_readings(ch: char) -> &'static [&'static str] {
    match ch {
        'a' => &["えー", "えい", "あ"],
        'b' => &["びー"],
        'c' => &["しー"],
        'd' => &["でぃー", "でー"],
        'e' => &["いー"],
        'f' => &["えふ"],
        'g' => &["じー"],
        'h' => &["えいち", "えっち"],
        'i' => &["あい"],
        'j' => &["じぇー", "じぇい"],
        'k' => &["けー", "けい"],
        'l' => &["える"],
        'm' => &["えむ"],
        'n' => &["えぬ"],
        'o' => &["おー"],
        'p' => &["ぴー"],
        'q' => &["きゅー"],
        'r' => &["あーる"],
        's' => &["えす"],
        't' => &["てぃー", "てー"],
        'u' => &["ゆー"],
        'v' => &["ぶい", "ヴぃー"],
        'w' => &["だぶりゅー", "だぶる"],
        'x' => &["えっくす"],
        'y' => &["わい"],
        'z' => &["ぜっと", "ずぃー"],
        _ => &[],
    }
}

fn single_digit_readings(d: char) -> &'static [&'static str] {
    match d {
        '0' => &["ぜろ", "れい", "まる", "おー"],
        '1' => &["いち", "いっ", "ひと", "わん"],
        '2' => &["に", "ふた", "ふ", "つー"],
        '3' => &["さん", "みっ", "み", "すりー"],
        '4' => &["よん", "し", "よっ", "よ", "ふぉー"],
        '5' => &["ご", "いつ", "ふぁいぶ"],
        '6' => &["ろく", "ろっ", "むっ", "む", "しっくす"],
        '7' => &["なな", "しち", "なの", "せぶん"],
        '8' => &["はち", "はっ", "やっ", "や", "えいと"],
        '9' => &["きゅう", "く", "ここの", "ないん"],
        _ => &[],
    }
}

/// Match Japanese spoken reading lengths (in Unicode chars) at the start of `r_tail`
/// for an ASCII digit sequence `digits` (e.g. `"13"` -> `"じゅうさん"`, `"2006"` -> `"にせんろく"`).
fn match_numeral_reading_chars(r_tail: &str, digits: &str) -> Vec<usize> {
    let mut out = Vec::new();
    // Direct digit-for-digit match (e.g. `13` == `13` or `１３`)
    if r_tail.starts_with(digits) {
        out.push(digits.chars().count());
    }

    // Single-digit readings (on-yomi, kun-yomi, English)
    if digits.len() == 1 {
        let d = digits.chars().next().unwrap();
        for reading in single_digit_readings(d) {
            if r_tail.starts_with(reading) {
                let n = reading.chars().count();
                if !out.contains(&n) {
                    out.push(n);
                }
            }
        }
        return out;
    }

    // Multi-digit Japanese positional numeral matcher (up to 99,999,999).
    if let Ok(val) = digits.parse::<u64>() {
        let mut candidates = Vec::new();
        generate_jp_number_readings(val, &mut candidates);
        for cand in candidates {
            if r_tail.starts_with(&cand) {
                let n = cand.chars().count();
                if !out.contains(&n) {
                    out.push(n);
                }
            }
        }
    }

    // Digit-by-digit spoken sequence (e.g. `2006` -> `にぜろぜろろく`).
    let mut consumed_bytes = 0usize;
    let mut matched_all = true;
    for d in digits.chars() {
        let rest = &r_tail[consumed_bytes..];
        if let Some(m) = single_digit_readings(d)
            .iter()
            .find(|&&r| rest.starts_with(r))
        {
            consumed_bytes += m.len();
        } else {
            matched_all = false;
            break;
        }
    }
    if matched_all && consumed_bytes > 0 {
        let n = r_tail[..consumed_bytes].chars().count();
        if !out.contains(&n) {
            out.push(n);
        }
    }

    out
}

fn generate_jp_number_readings(val: u64, out: &mut Vec<String>) {
    if val == 0 {
        out.push("ぜろ".to_string());
        out.push("れい".to_string());
        return;
    }
    if val >= 100_000_000 {
        return;
    }
    let mut prefixes = vec![String::new()];
    let man = val / 10_000;
    let rem = val % 10_000;

    if man > 0 {
        let mut man_parts = Vec::new();
        generate_under_10000(man, &mut man_parts);
        let mut next = Vec::new();
        for p in &prefixes {
            for m in &man_parts {
                next.push(format!("{p}{m}まん"));
            }
        }
        prefixes = next;
    }
    if rem > 0 {
        let mut rem_parts = Vec::new();
        generate_under_10000(rem, &mut rem_parts);
        let mut next = Vec::new();
        for p in &prefixes {
            for r in &rem_parts {
                next.push(format!("{p}{r}"));
            }
        }
        prefixes = next;
    }
    out.extend(prefixes);
}

fn generate_under_10000(val: u64, out: &mut Vec<String>) {
    if val == 0 {
        return;
    }
    let mut cur = vec![String::new()];
    let sen = (val / 1000) % 10;
    let hyaku = (val / 100) % 10;
    let juu = (val / 10) % 10;
    let ichi = val % 10;

    let append_opts = |cur: &mut Vec<String>, opts: &[&str]| {
        let mut next = Vec::with_capacity(cur.len() * opts.len());
        for p in cur.iter() {
            for &o in opts {
                next.push(format!("{p}{o}"));
            }
        }
        if next.len() > 24 {
            next.truncate(24);
        }
        *cur = next;
    };

    if sen > 0 {
        let opts: &[&str] = match sen {
            1 => &["せん", "いっせん"],
            2 => &["にせん"],
            3 => &["さんぜん"],
            4 => &["よんせん"],
            5 => &["ごせん"],
            6 => &["ろくせん"],
            7 => &["ななせん", "しちせん"],
            8 => &["はっせん"],
            9 => &["きゅうせん"],
            _ => &[],
        };
        append_opts(&mut cur, opts);
    }
    if hyaku > 0 {
        let opts: &[&str] = match hyaku {
            1 => &["ひゃく"],
            2 => &["にひゃく"],
            3 => &["さんびゃく"],
            4 => &["よんひゃく"],
            5 => &["ごひゃく"],
            6 => &["ろっぴゃく"],
            7 => &["ななひゃく"],
            8 => &["はっぴゃく"],
            9 => &["きゅうひゃく"],
            _ => &[],
        };
        append_opts(&mut cur, opts);
    }
    if juu > 0 {
        let opts: &[&str] = match juu {
            1 => &["じゅう", "じゅっ", "じっ"],
            2 => &["にじゅう", "にじゅっ", "はた"],
            3 => &["さんじゅう", "さんじゅっ"],
            4 => &["よんじゅう", "よんじゅっ", "しじゅう"],
            5 => &["ごじゅう", "ごじゅっ"],
            6 => &["ろくじゅう", "ろくじゅっ"],
            7 => &["ななじゅう", "しちじゅう"],
            8 => &["はちじゅう", "はちじゅっ"],
            9 => &["きゅうじゅう", "きゅうじゅっ"],
            _ => &[],
        };
        append_opts(&mut cur, opts);
    }
    if ichi > 0 {
        let opts: &[&str] = match ichi {
            1 => &["いち", "いっ"],
            2 => &["に"],
            3 => &["さん"],
            4 => &["よん", "し", "よ"],
            5 => &["ご"],
            6 => &["ろく", "ろっ"],
            7 => &["なな", "しち"],
            8 => &["はち", "はっ"],
            9 => &["きゅう", "く"],
            _ => &[],
        };
        append_opts(&mut cur, opts);
    }
    out.extend(cur);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_phonetic_hallucination_from_valid_kanji() {
        let dict = Dictionary::from_tsv_str(
            "しろ\t白\tnoun\t3200\n\
             に\tに\tparticle\t1500\n\
             ちかい\t近い\tadj\t3000\n\
             いろ\t色\tnoun\t3000\n\
             で\tで\tparticle\t1500\n\
             も\tも\tparticle\t1500\n\
             もろく\t脆く\tadj\t4200\n\
             みどり\t緑\tnoun\t3100\n",
        );
        let aligner = ReadingAligner::new(&dict, None, "しろにちかいいろでもろく");
        let valid = aligner.align("白に近い色で脆く").unwrap();
        let halluc = aligner.align("白に近い色でも緑").unwrap();
        assert_eq!(valid.unaligned_chars, 0);
        assert!(halluc.unaligned_chars >= 2);
    }

    #[test]
    fn catches_dropped_reading_and_aligns_numerals_and_acronyms() {
        let dict = Dictionary::from_tsv_str(
            "せいさくきょく\t制作局\tnoun\t4000\n\
             じゃっかん\t弱冠\tnoun\t4000\n\
             さい\t歳\tsuffix\t3000\n",
        );
        let a1 = ReadingAligner::new(&dict, None, "（せいさくきょく");
        let truncated = a1.align("（").unwrap();
        let full = a1.align("（制作局").unwrap();
        assert_eq!(full.unaligned_chars, 0);
        assert!(truncated.dropped_reading_chars >= 6);

        let a2 = ReadingAligner::new(&dict, None, "じゃっかんじゅうさんさい");
        assert_eq!(a2.align("弱冠13歳").unwrap().unaligned_chars, 0);

        let a3 = ReadingAligner::new(&dict, None, "えむあいしっくす");
        assert_eq!(a3.align("MI6").unwrap().unaligned_chars, 0);
        assert!(a3.align("MISIX").unwrap().unaligned_chars >= 1);

        let dict_r = Dictionary::from_tsv_str(
            "しえん\t支援\tnoun\t3000\n\
             しあい\t試合\tnoun\t3000\n\
             せんご\t戦後\tnoun\t3000\n\
             は\tは\tparticle\t1500\n\
             たか\t高\tnoun\t3000\n\
             はだか\t裸\tnoun\t3000\n\
             いっかん\t一貫\tnoun\t3000\n",
        );
        let a4 = ReadingAligner::new(&dict_r, None, "しえんじあい");
        assert_eq!(a4.align("支援試合").unwrap().unaligned_chars, 0);

        // Rendaku must NEVER fire across a particle (`は` + `高` cannot align to `はだか`).
        let a5 = ReadingAligner::new(&dict_r, None, "せんごはだかいっかん");
        assert_eq!(a5.align("戦後裸一貫").unwrap().unaligned_chars, 0);
        assert!(a5.align("戦後は高一貫").unwrap().unaligned_chars >= 2);
    }
}
