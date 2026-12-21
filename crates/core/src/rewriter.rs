//! Smart candidate rewriter (zero external crate dependencies).
//!
//! Provides dynamic date/time/Japanese-era expansions (`きょう`, `あした`, `きのう`, `いま`,
//! `ことし`, `らいねん`) just like Google Japanese Input / ATOK / azooKey.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::converter::Candidate;

/// Civil calendar date `(year, month, day, weekday_0_sun)` computed via Howard Hinnant's algorithm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CivilDateTime {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub weekday: u32, // 0 = Sun .. 6 = Sat
    pub hour: u32,
    pub minute: u32,
}

impl CivilDateTime {
    /// Convert Unix timestamp (seconds) plus `tz_offset_secs` to civil date-time.
    pub fn from_unix_with_offset(unix_secs: i64, tz_offset_secs: i64) -> Self {
        let local = unix_secs + tz_offset_secs;
        let days = local.div_euclid(86_400);
        let secs_of_day = local.rem_euclid(86_400) as u32;
        let hour = secs_of_day / 3600;
        let minute = (secs_of_day % 3600) / 60;
        let (year, month, day) = civil_from_days(days);
        // 1970-01-01 was Thursday (4).
        let weekday = (days + 4).rem_euclid(7) as u32;
        Self {
            year,
            month,
            day,
            weekday,
            hour,
            minute,
        }
    }

    /// Current local date-time (reads `/etc/localtime` or defaults to JST +09:00 on Linux).
    pub fn now_local() -> Self {
        let unix_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let offset = detect_local_utc_offset_secs().unwrap_or(9 * 3600);
        Self::from_unix_with_offset(unix_secs, offset)
    }

    pub fn add_days(&self, delta_days: i64) -> Self {
        let days = days_from_civil(self.year, self.month, self.day) + delta_days;
        let (year, month, day) = civil_from_days(days);
        let weekday = (days + 4).rem_euclid(7) as u32;
        Self {
            year,
            month,
            day,
            weekday,
            hour: self.hour,
            minute: self.minute,
        }
    }

    pub fn weekday_ja(&self) -> &'static str {
        const NAMES: [&str; 7] = ["日", "月", "火", "水", "木", "金", "土"];
        NAMES[(self.weekday as usize) % 7]
    }

    pub fn reiwa_year(&self) -> Option<i32> {
        if self.year >= 2019 {
            Some(self.year - 2018)
        } else {
            None
        }
    }
}

/// Howard Hinnant's branchless civil-from-days algorithm (days since 1970-01-01).
fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = (y + if m <= 2 { 1 } else { 0 }) as i32;
    (year, m as u32, d as u32)
}

fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = y as i64 - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = m as u64;
    let d = d as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// Detect local UTC offset (Win32 `GetTimeZoneInformation` on Windows, `/etc/localtime` on Unix).
#[cfg(windows)]
fn detect_local_utc_offset_secs() -> Option<i64> {
    #[repr(C)]
    struct SystemTime {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }

    #[repr(C)]
    struct TimeZoneInformation {
        bias: i32,
        standard_name: [u16; 32],
        standard_date: SystemTime,
        standard_bias: i32,
        daylight_name: [u16; 32],
        daylight_date: SystemTime,
        daylight_bias: i32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetTimeZoneInformation(lp_time_zone_information: *mut TimeZoneInformation) -> u32;
    }

    let mut tzi = std::mem::MaybeUninit::<TimeZoneInformation>::zeroed();
    // SAFETY: `tzi` is a properly aligned writable buffer of `TimeZoneInformation`.
    let id = unsafe { GetTimeZoneInformation(tzi.as_mut_ptr()) };
    if id == 0xFFFF_FFFF {
        return None;
    }
    // SAFETY: `GetTimeZoneInformation` initialized `tzi` on non-error return.
    let tzi = unsafe { tzi.assume_init() };
    let total_bias_mins: i64 = match id {
        1 => i64::from(tzi.bias) + i64::from(tzi.standard_bias),
        2 => i64::from(tzi.bias) + i64::from(tzi.daylight_bias),
        _ => i64::from(tzi.bias),
    };
    // Win32 Bias satisfies UTC = local + Bias, so local UTC offset is -Bias.
    Some(-total_bias_mins * 60)
}

/// Detect local UTC offset from POSIX `TZ` env or `/etc/localtime` TZif footer (zero deps).
#[cfg(not(windows))]
fn detect_local_utc_offset_secs() -> Option<i64> {
    if let Ok(bytes) = std::fs::read("/etc/localtime") {
        // TZif v2/v3 ends with `\n<POSIX-TZ>\n`, e.g. `JST-9` (sign inverted in POSIX).
        if let Some(last_nl) = bytes.iter().rposition(|&b| b == b'\n') {
            if let Some(prev_nl) = bytes[..last_nl].iter().rposition(|&b| b == b'\n') {
                if let Ok(posix) = std::str::from_utf8(&bytes[prev_nl + 1..last_nl]) {
                    if let Some(off) = parse_posix_tz_offset(posix) {
                        return Some(off);
                    }
                }
            }
        }
    }
    None
}

#[cfg_attr(windows, allow(dead_code))]
fn parse_posix_tz_offset(posix: &str) -> Option<i64> {
    // e.g. "JST-9", "UTC0", "PST8PDT,..."
    let rest = posix.trim_start_matches(|c: char| c.is_ascii_alphabetic());
    if rest.is_empty() {
        return None;
    }
    let (sign, digits) = if let Some(r) = rest.strip_prefix('-') {
        (1i64, r) // POSIX minus means east of UTC (+offset)
    } else if let Some(r) = rest.strip_prefix('+') {
        (-1i64, r)
    } else {
        (-1i64, rest)
    };
    let hours_str: String = digits.chars().take_while(|c| c.is_ascii_digit()).collect();
    let hours: i64 = hours_str.parse().ok()?;
    Some(sign * hours * 3600)
}

/// Produce dynamic smart candidates (dates, times, Japanese eras, inline math, symbols)
/// for `reading` (and optional `raw_romaji` for calculator expressions like `=12*(34+56)`).
pub fn dynamic_candidates_with_raw(
    reading: &str,
    raw_romaji: &str,
    now: CivilDateTime,
) -> Vec<String> {
    // 1. Inline calculator: `=12*(34+56)` or `1200*1.1=`
    let expr_src = if let Some(e) = raw_romaji.strip_prefix('=') {
        Some(e)
    } else if let Some(e) = raw_romaji.strip_suffix('=') {
        Some(e)
    } else if let Some(e) = reading.strip_prefix('=') {
        Some(e)
    } else {
        None
    };
    if let Some(expr) = expr_src {
        if let Some(val) = eval_math_expr(expr) {
            return format_math_results(val);
        }
    }

    // 2. 4-digit year -> Japanese era (e.g. `2026` -> `2026年`, `令和8年`)
    if raw_romaji.len() == 4 && raw_romaji.bytes().all(|b| b.is_ascii_digit()) {
        if let Ok(year) = raw_romaji.parse::<i32>() {
            let mut v = vec![format!("{year}年")];
            if year >= 2019 {
                v.push(format!("令和{}年", year - 2018));
            } else if year >= 1989 {
                v.push(format!("平成{}年", year - 1988));
            } else if year >= 1926 {
                v.push(format!("昭和{}年", year - 1925));
            }
            return v;
        }
    }

    dynamic_candidates(reading, now)
}

/// Produce dynamic smart candidates (dates, times, Japanese eras, symbols) for `reading`.
pub fn dynamic_candidates(reading: &str, now: CivilDateTime) -> Vec<String> {
    match reading {
        "きょう" | "ほんじつ" => format_date_variants(now),
        "あした" | "あす" => format_date_variants(now.add_days(1)),
        "きのう" | "さくじつ" => format_date_variants(now.add_days(-1)),
        "いま" | "げんざい" => vec![
            format!("{:02}:{:02}", now.hour, now.minute),
            format!("{}時{:02}分", now.hour, now.minute),
        ],
        "ことし" | "こんねん" => {
            let mut v = vec![format!("{}年", now.year)];
            if let Some(r) = now.reiwa_year() {
                v.push(format!("令和{r}年"));
            }
            v
        }
        "らいねん" => {
            let mut v = vec![format!("{}年", now.year + 1)];
            if let Some(r) = now.reiwa_year() {
                v.push(format!("令和{}年", r + 1));
            }
            v
        }
        "やじるし" => vec!["→", "←", "↑", "↓", "⇒", "⇔"]
            .into_iter()
            .map(String::from)
            .collect(),
        "かっこ" => vec!["「」", "（）", "【】", "『』", "〈〉", "《》"]
            .into_iter()
            .map(String::from)
            .collect(),
        "ちぇっく" => vec!["✓", "✔", "☑", "✗", "✕"]
            .into_iter()
            .map(String::from)
            .collect(),
        "ゆうびん" => vec!["〒".to_string()],
        "きごう" => vec!["※", "・", "〜", "…", "☆", "★", "○", "◎", "×"]
            .into_iter()
            .map(String::from)
            .collect(),
        _ => Vec::new(),
    }
}

/// Curated Japanese emoji suggestions placed cleanly after kanji candidates.
pub fn emoji_candidates_for(reading: &str) -> &'static [&'static str] {
    match reading {
        "えがお" | "にこ" | "わらう" => &["😊", "😄", "😆"],
        "ありがとう" | "かんしゃ" | "おねがい" => &["🙏", "🙇"],
        "かんりょう" | "おっけー" | "いいね" => &["✅", "👍", "🆗"],
        "ちゅうい" | "けいこく" => &["⚠️", "❗"],
        "ひ" | "もえる" | "ほのお" => &["🔥"],
        "ろけっと" | "りりーす" => &["🚀"],
        "ほし" | "きらきら" => &["⭐", "✨"],
        "はーと" => &["❤️", "💙", "💚"],
        "めも" | "のーと" => &["📝"],
        "ばぐ" | "むし" => &["🐛"],
        "はくしゅ" => &["👏"],
        "おいわい" | "めでたい" => &["🎉", "🎊"],
        "なき" | "かなしい" => &["😢", "😭"],
        "かんがえる" | "うーん" => &["🤔"],
        "あせ" => &["😅", "💦"],
        "でんきゅう" | "ひらめき" => &["💡"],
        "かぎ" | "ろっく" => &["🔒", "🔑"],
        "めーる" => &["📧", "✉️"],
        "とけい" | "じかん" => &["⏰", "🕒"],
        "こーひー" => &["☕"],
        _ => &[],
    }
}

/// Evaluate a basic arithmetic expression (`+`, `-`, `*`, `/`, parentheses, decimals).
pub fn eval_math_expr(expr: &str) -> Option<f64> {
    let bytes: Vec<u8> = expr.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if bytes.is_empty() {
        return None;
    }
    let mut pos = 0usize;
    let val = parse_add_sub(&bytes, &mut pos)?;
    if pos != bytes.len() || !val.is_finite() {
        return None;
    }
    Some(val)
}

fn parse_add_sub(b: &[u8], pos: &mut usize) -> Option<f64> {
    let mut acc = parse_mul_div(b, pos)?;
    while *pos < b.len() {
        match b[*pos] {
            b'+' => {
                *pos += 1;
                acc += parse_mul_div(b, pos)?;
            }
            b'-' => {
                *pos += 1;
                acc -= parse_mul_div(b, pos)?;
            }
            _ => break,
        }
    }
    Some(acc)
}

fn parse_mul_div(b: &[u8], pos: &mut usize) -> Option<f64> {
    let mut acc = parse_unary(b, pos)?;
    while *pos < b.len() {
        match b[*pos] {
            b'*' => {
                *pos += 1;
                acc *= parse_unary(b, pos)?;
            }
            b'/' => {
                *pos += 1;
                let rhs = parse_unary(b, pos)?;
                if rhs == 0.0 {
                    return None;
                }
                acc /= rhs;
            }
            _ => break,
        }
    }
    Some(acc)
}

fn parse_unary(b: &[u8], pos: &mut usize) -> Option<f64> {
    if *pos < b.len() && b[*pos] == b'-' {
        *pos += 1;
        return Some(-parse_unary(b, pos)?);
    }
    if *pos < b.len() && b[*pos] == b'+' {
        *pos += 1;
        return parse_unary(b, pos);
    }
    parse_primary(b, pos)
}

fn parse_primary(b: &[u8], pos: &mut usize) -> Option<f64> {
    if *pos >= b.len() {
        return None;
    }
    if b[*pos] == b'(' {
        *pos += 1;
        let val = parse_add_sub(b, pos)?;
        if *pos >= b.len() || b[*pos] != b')' {
            return None;
        }
        *pos += 1;
        return Some(val);
    }
    let start = *pos;
    let mut seen_dot = false;
    while *pos < b.len() {
        if b[*pos].is_ascii_digit() {
            *pos += 1;
        } else if b[*pos] == b'.' && !seen_dot {
            seen_dot = true;
            *pos += 1;
        } else {
            break;
        }
    }
    if *pos == start {
        return None;
    }
    std::str::from_utf8(&b[start..*pos])
        .ok()?
        .parse::<f64>()
        .ok()
}

fn format_math_results(val: f64) -> Vec<String> {
    let rounded = val.round();
    if (val - rounded).abs() < 1e-9 && rounded.abs() < 1e15 {
        let int_val = rounded as i64;
        let plain = int_val.to_string();
        let with_commas = format_with_commas(int_val);
        if plain != with_commas {
            vec![plain, with_commas]
        } else {
            vec![plain]
        }
    } else {
        let s = format!("{val:.6}");
        let trimmed = s.trim_end_matches('0').trim_end_matches('.').to_string();
        vec![trimmed]
    }
}

fn format_with_commas(n: i64) -> String {
    let neg = n < 0;
    let digits: Vec<char> = n.unsigned_abs().to_string().chars().collect();
    let mut out = String::new();
    if neg {
        out.push('-');
    }
    for (i, ch) in digits.iter().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(*ch);
    }
    out
}

fn format_date_variants(dt: CivilDateTime) -> Vec<String> {
    let mut out = vec![
        format!("{}年{}月{}日", dt.year, dt.month, dt.day),
        format!("{}/{:02}/{:02}", dt.year, dt.month, dt.day),
        format!("{}-{:02}-{:02}", dt.year, dt.month, dt.day),
        format!(
            "{}年{}月{}日({})",
            dt.year,
            dt.month,
            dt.day,
            dt.weekday_ja()
        ),
    ];
    if let Some(r) = dt.reiwa_year() {
        out.push(format!("令和{r}年{}月{}日", dt.month, dt.day));
    }
    out
}

/// Append deduplicated smart rewriter candidates (dates, times, calculator, symbols, optional emoji).
/// Calculator results (`=expr`) are placed at rank #1; date/symbol/emoji helpers follow top candidates.
pub fn append_smart_candidates(
    reading: &str,
    raw_romaji: &str,
    candidates: &mut Vec<Candidate>,
    now: CivilDateTime,
    include_emoji: bool,
) {
    let is_calc =
        raw_romaji.starts_with('=') || raw_romaji.ends_with('=') || reading.starts_with('=');
    let mut extras = dynamic_candidates_with_raw(reading, raw_romaji, now);
    if include_emoji && !is_calc {
        for &em in emoji_candidates_for(reading) {
            extras.push(em.to_string());
        }
    }
    if extras.is_empty() {
        return;
    }
    if is_calc {
        let top_score = candidates
            .first()
            .map(|c| c.score - 50_000)
            .unwrap_or(-50_000);
        for (idx, surface) in extras.into_iter().enumerate() {
            if !candidates.iter().any(|c| c.surface == surface) {
                candidates.insert(
                    idx,
                    Candidate {
                        surface,
                        segments: Vec::new(),
                        score: top_score + idx as i32 * 10,
                    },
                );
            }
        }
        return;
    }

    let base_score = candidates.last().map(|c| c.score + 50).unwrap_or(5000);
    for (idx, surface) in extras.into_iter().enumerate() {
        if !candidates.iter().any(|c| c.surface == surface) {
            candidates.push(Candidate {
                surface,
                segments: Vec::new(),
                score: base_score + idx as i32 * 10,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_jst_dates_and_reiwa_correctly() {
        let dt = CivilDateTime {
            year: 2026,
            month: 12,
            day: 21,
            weekday: 1,
            hour: 6,
            minute: 42,
        };
        let cands = dynamic_candidates("きょう", dt);
        assert!(cands.contains(&"2026年12月21日".to_string()));
        assert!(cands.contains(&"2026/12/21".to_string()));
        assert!(cands.contains(&"令和8年12月21日".to_string()));
        assert!(cands.contains(&"2026年12月21日(月)".to_string()));

        let time_cands = dynamic_candidates("いま", dt);
        assert_eq!(time_cands[0], "06:42");
        assert_eq!(time_cands[1], "6時42分");
    }

    #[test]
    fn evaluates_inline_math_and_symbols() {
        let dt = CivilDateTime::now_local();
        assert_eq!(
            dynamic_candidates_with_raw("=12*(34+56)", "=12*(34+56)", dt),
            vec!["1080", "1,080"]
        );
        assert_eq!(
            dynamic_candidates_with_raw("1200*1.1=", "1200*1.1=", dt),
            vec!["1320", "1,320"]
        );
        assert!(dynamic_candidates("やじるし", dt).contains(&"→".to_string()));
        assert!(dynamic_candidates_with_raw("2026", "2026", dt).contains(&"令和8年".to_string()));
        assert!(emoji_candidates_for("かんりょう").contains(&"✅"));
        assert!(emoji_candidates_for("ばぐ").contains(&"🐛"));
    }

    #[test]
    fn parses_posix_jst_offset() {
        assert_eq!(parse_posix_tz_offset("JST-9"), Some(9 * 3600));
        assert_eq!(parse_posix_tz_offset("UTC0"), Some(0));
    }

    #[cfg(windows)]
    #[test]
    fn detects_windows_local_utc_offset() {
        let off = detect_local_utc_offset_secs().expect("Win32 GetTimeZoneInformation offset");
        assert!((-12 * 3600..=14 * 3600).contains(&off));
    }
}
