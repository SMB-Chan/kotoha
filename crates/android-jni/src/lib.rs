//! The editor owns all composition state. Only explicit, opted-in choices
//! reach the persistent learning store. Model decoding happens outside this lock.
pub mod follow;
pub mod predict;
use follow::Follow;
use linuxime_core::{
    Candidate, ConnectionMatrix, ContextHintReranker, Converter, Dictionary, LearningMemory,
    NeuralReranker, RomajiConverter, build_zenz_prompt, hiragana_to_katakana,
    sanitize_neural_output,
};
use predict::Predictor;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

/// Marks a completion line in the candidate list: `\u{1}surface\treading`.
const PREDICTION: char = '\u{1}';
const PREDICTIONS: usize = 3;

/// N-best hypotheses decoded on the device, as `surface\tlogprob` lines.
#[derive(Default)]
struct Mobile(Option<String>);

fn parse_nbest(reading: &str, list: &str) -> Vec<(String, f64)> {
    let mut out: Vec<(String, f64)> = Vec::new();
    for line in list.lines() {
        let (raw, lp) = match line.rsplit_once('\t') {
            Some((raw, lp)) => (raw, lp.parse::<f64>().unwrap_or(f64::NAN)),
            None => (line, 0.0),
        };
        if !lp.is_finite() {
            continue;
        }
        let clean = sanitize_neural_output(reading, raw);
        if clean.is_empty() {
            continue;
        }
        match out.iter_mut().find(|(s, _)| *s == clean) {
            Some(seen) => seen.1 = seen.1.max(lp),
            None => out.push((clean, lp)),
        }
    }
    out.sort_by(|a, b| b.1.total_cmp(&a.1));
    out
}
impl NeuralReranker for Mobile {
    fn rerank(&self, r: &str, l: &str, right: &str, m: &LearningMemory, c: &mut [Candidate]) {
        ContextHintReranker.rerank(r, l, right, m, c);
    }
    fn generate_neural_candidates(
        &self,
        reading: &str,
        _: &str,
        _: &str,
        _: &LearningMemory,
    ) -> Option<Vec<(String, f64)>> {
        let list = parse_nbest(reading, self.0.as_deref()?);
        (!list.is_empty()).then_some(list)
    }
}
struct Engine {
    converter: Converter<Mobile>,
    history: LearningMemory,
    path: PathBuf,
    predictor: Predictor,
    follow: Follow,
    /// Learned word pairs for suggestions after a commit.
    pairs: PathBuf,
}
static ENGINE: Mutex<Option<Engine>> = Mutex::new(None);

fn load(dir: &Path) -> std::io::Result<Engine> {
    let dict = Dictionary::load_bin(dir.join("dict.bin"))?;
    let matrix = ConnectionMatrix::load_bin(dir.join("conn.bin"))?;
    let path = dir.parent().unwrap_or(dir).join("choices.tsv");
    let pairs = path.with_file_name("next.tsv");
    let mut follow = Follow::new(&dict, Some(&matrix));
    follow.load_learned(&pairs);
    Ok(Engine {
        converter: Converter::new(dict, Mobile::default()).with_connection_matrix(Arc::new(matrix)),
        history: LearningMemory::load_tsv(&path).unwrap_or_default(),
        path,
        // Older installs without the index still convert; they only lack completions.
        predictor: Predictor::load(&dir.join("predict.bin")).unwrap_or_default(),
        follow,
        pairs,
    })
}

fn learn(engine: &mut Engine, text: &str) -> Option<String> {
    let mut parts = text.split('\n');
    let (reading, first, chosen) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some()
        || [reading, first, chosen]
            .iter()
            .any(|s| s.is_empty() || s.chars().any(char::is_control) || s.chars().count() > 128)
    {
        return None;
    }
    let mut memory = engine.history.clone();
    if first == chosen {
        memory.record_commit(reading, chosen);
    } else {
        memory.record_correction(reading, first, chosen);
    }
    let tmp = engine.path.with_extension("tmp");
    memory.save_tsv(&tmp).ok()?;
    fs::rename(tmp, &engine.path).ok()?;
    engine.history = memory;
    Some("ok".into())
}

fn candidates(engine: &mut Engine, text: &str, personalized: bool) -> String {
    let mut fields = text.splitn(4, '\n');
    let reading = fields.next().unwrap_or_default();
    if reading.is_empty() || reading.chars().count() > 128 {
        return String::new();
    }
    let left = fields.next().unwrap_or_default();
    let right = fields.next().unwrap_or_default();
    let empty = LearningMemory::default();
    let memory = if personalized {
        &engine.history
    } else {
        &empty
    };
    engine.converter.reranker.0 = fields.next().map(str::to_owned);
    let mut list: Vec<_> = engine
        .converter
        .convert(reading, left, right, memory, 8)
        .into_iter()
        .map(|c| c.surface)
        .collect();
    engine.converter.reranker.0 = None;
    for literal in [reading.to_owned(), hiragana_to_katakana(reading)] {
        if !list.contains(&literal) {
            list.push(literal);
        }
    }
    // Completions go right after the best conversion: personal history first.
    let mut completions = if personalized {
        engine.history.predict_entries(reading, PREDICTIONS)
    } else {
        Vec::new()
    };
    let head = list.first().cloned().unwrap_or_default();
    for found in engine.predictor.complete(reading, &head, PREDICTIONS * 2) {
        if completions.len() == PREDICTIONS {
            break;
        }
        if !completions.iter().any(|(_, s)| *s == found.1) {
            completions.push(found);
        }
    }
    let at = list.len().min(1);
    let lines: Vec<String> = completions
        .into_iter()
        .filter(|(r, s)| {
            !list.contains(s) && ![r, s].iter().any(|t| t.contains(['\n', '\t', PREDICTION]))
        })
        .map(|(r, s)| format!("{PREDICTION}{s}\t{r}"))
        .collect();
    list.splice(at..at, lines);
    list.join("\n")
}

/// Candidates for the first clause only, so a long reading can be committed
/// piece by piece. The first line is the clause reading; empty when the
/// reading is a single clause.
fn clause(engine: &mut Engine, text: &str, personalized: bool) -> String {
    let mut fields = text.splitn(4, '\n');
    let reading = fields.next().unwrap_or_default();
    if reading.is_empty() || reading.chars().count() > 128 {
        return String::new();
    }
    let left = fields.next().unwrap_or_default();
    let empty = LearningMemory::default();
    let memory = if personalized {
        &engine.history
    } else {
        &empty
    };
    let clauses = engine.converter.split_clauses(reading, memory);
    let Some(first) = clauses
        .first()
        .filter(|c| clauses.len() > 1 && !c.is_empty())
    else {
        return String::new();
    };
    let rest = &reading[first.len()..];
    let mut list = vec![first.clone()];
    for c in engine.converter.convert(first, left, rest, memory, 6) {
        if !list[1..].contains(&c.surface) {
            list.push(c.surface);
        }
    }
    for literal in [first.clone(), hiragana_to_katakana(first)] {
        if !list[1..].contains(&literal) {
            list.push(literal);
        }
    }
    list.join("\n")
}

/// Romaji input may follow kana left over from a partial commit.
fn split_romaji(text: &str) -> Option<(&str, &str)> {
    let at = text.find(|c: char| c.is_ascii()).unwrap_or(text.len());
    let (kana, romaji) = text.split_at(at);
    let is_kana = |c: char| ('\u{3041}'..='\u{3096}').contains(&c) || c == 'ー';
    (kana.chars().all(is_kana) && romaji.is_ascii()).then_some((kana, romaji))
}

fn request(op: i32, text: &str) -> Option<String> {
    match op {
        0 => {
            let mut engine = ENGINE.lock().ok()?;
            if engine.is_none() {
                *engine = Some(load(Path::new(text)).ok()?);
            }
            Some("ok".into())
        }
        1 | 2 => {
            let (kana, romaji) = split_romaji(text)?;
            if op == 2 {
                return Some(format!("{kana}{}", RomajiConverter::flush(romaji)));
            }
            let res = RomajiConverter::convert(romaji);
            Some(format!("{kana}{}{}", res.kana, res.pending))
        }
        3 | 5 => Some(candidates(ENGINE.lock().ok()?.as_mut()?, text, op == 5)),
        4 => {
            let mut parts = text.split('\n');
            let reading = parts.next()?;
            let left = parts.next()?;
            if left
                .chars()
                .chain(reading.chars())
                .any(|c| ('\u{E000}'..='\u{F8FF}').contains(&c))
            {
                return None;
            }
            Some(build_zenz_prompt(reading, left))
        }
        8 | 9 => Some(clause(ENGINE.lock().ok()?.as_mut()?, text, op == 9)),
        6 => learn(ENGINE.lock().ok()?.as_mut()?, text),
        10 => {
            // reading, committed surface, flags: p = learned pairs, g = grammar
            let mut f = text.split('\n');
            let (reading, surface, flags) = (f.next()?, f.next()?, f.next()?);
            let (personal, grammar) = (flags.contains('p'), flags.contains('g'));
            let guard = ENGINE.lock().ok()?;
            let engine = guard.as_ref()?;
            let conv = &engine.converter;
            let list = engine.follow.suggest(
                &conv.dict,
                conv.conn.as_deref(),
                reading,
                surface,
                personal,
                grammar,
                5,
            );
            Some(list.join("\n"))
        }
        11 => {
            let (prev, next) = text.split_once('\n')?;
            let mut guard = ENGINE.lock().ok()?;
            let engine = guard.as_mut()?;
            let pairs = engine.pairs.clone();
            engine.follow.learn(prev, next, &pairs)?;
            Some("ok".into())
        }
        7 => {
            let mut guard = ENGINE.lock().ok()?;
            let path = Path::new(text).join("choices.tsv");
            let pairs = path.with_file_name("next.tsv");
            for file in [
                path.with_extension("tmp"),
                path,
                pairs.with_extension("tmp"),
                pairs,
            ] {
                match fs::remove_file(file) {
                    Ok(()) => (),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                    Err(_) => return None,
                }
            }
            if let Some(engine) = guard.as_mut() {
                engine.history.clear();
                engine.follow.clear();
            }
            Some("ok".into())
        }
        _ => None,
    }
}

/// UTF-16 avoids JNI modified UTF-8 ambiguities for supplementary characters.
/// # Safety
/// The caller supplies readable input and writable output of the declared
/// lengths, in 16-bit code units. Buffers remain valid for this call only.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kotoha_request(
    op: i32,
    input: *const u16,
    len: usize,
    output: *mut u16,
    cap: usize,
) -> i32 {
    if input.is_null() || output.is_null() || len > 4096 {
        return -1;
    }
    std::panic::catch_unwind(|| {
        let s = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(input, len) });
        let result = request(op, &s)?;
        let units: Vec<_> = result.encode_utf16().collect();
        if units.len() > cap {
            return None;
        }
        unsafe { std::ptr::copy_nonoverlapping(units.as_ptr(), output, units.len()) };
        Some(units.len() as i32)
    })
    .ok()
    .flatten()
    .unwrap_or(-1)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pending_and_final_n() {
        assert_eq!(request(1, "nihon").unwrap(), "にほn");
        assert_eq!(request(2, "nihon").unwrap(), "にほん");
        assert!(request(1, "日本").is_none());
        assert_eq!(request(1, "きょうha").unwrap(), "きょうは");
        assert_eq!(request(2, "きょうn").unwrap(), "きょうん");
        assert!(request(1, "aきょう").is_none());
    }
    #[test]
    fn nbest_lines() {
        let list = parse_nbest("はし", "箸\t-1.5\n橋\t-0.2\n箸\t-0.9\nx\tnan");
        assert_eq!(list[0], ("橋".to_owned(), -0.2));
        assert_eq!(list[1], ("箸".to_owned(), -0.9));
        assert_eq!(parse_nbest("はし", "橋"), vec![("橋".to_owned(), 0.0)]);
    }

    #[test]
    fn kana_candidates_and_context() {
        let converter = Converter::new(
            Dictionary::from_tsv_str("はし\t箸\tnoun\t3000\nはし\t橋\tnoun\t3100\n"),
            Mobile::default(),
        );
        let mut engine = Engine {
            converter,
            history: LearningMemory::default(),
            path: PathBuf::new(),
            predictor: Predictor::default(),
            follow: Follow::default(),
            pairs: PathBuf::new(),
        };
        assert_eq!(
            candidates(&mut engine, "はし\n川\n", false).lines().next(),
            Some("橋")
        );
        assert!(candidates(&mut engine, "はし\n🍚食事\n", false).ends_with("ハシ"));
        assert_eq!(clause(&mut engine, "はし\n\n", false), "");
    }
}
