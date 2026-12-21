//! Prefix completion over a reading-sorted index of common words, built once
//! from the public Mozc dictionary when the APK is packaged (`predict.bin`).
use linuxime_core::{Dictionary, Pos};
use std::{
    collections::HashSet,
    fs::File,
    io::{self, BufReader, BufWriter, Read, Write},
    path::Path,
};

const MAGIC: &[u8; 8] = b"KTPRED01";
/// Words kept in the index: enough for everyday vocabulary, small enough for a phone.
const KEEP: usize = 240_000;
/// Readings scanned per query, so short prefixes stay fast.
const SCAN: usize = 30_000;

pub struct Entry {
    pub reading: Box<str>,
    pub surface: Box<str>,
    pub cost: i32,
}

#[derive(Default)]
pub struct Predictor(Vec<Entry>);

impl Predictor {
    /// Keep the cheapest (most common) content words of 3 to 16 characters.
    /// Mozc lists every conjugation; only dictionary forms make useful completions,
    /// and a hiragana-only noun is usually a variant of a written form.
    pub fn build(dict: &Dictionary) -> Self {
        let hiragana = |s: &str| s.chars().all(|c| ('ぁ'..='ゖ').contains(&c) || c == 'ー');
        let mut all: Vec<_> = dict
            .entries()
            .map(|e| (e.reading, e.surface, e.pos, e.cost))
            .filter(|&(reading, surface, pos, _)| {
                let n = reading.chars().count();
                let last = reading.chars().last().unwrap_or_default();
                (3..=16).contains(&n)
                    && !surface.chars().any(char::is_control)
                    && match pos {
                        Pos::Particle | Pos::Aux | Pos::Suffix | Pos::Prefix | Pos::Punct => false,
                        Pos::Verb => "うくぐすつぬぶむる".contains(last),
                        Pos::Adj => last == 'い',
                        Pos::Noun => !hiragana(surface),
                        _ => true,
                    }
            })
            .collect();
        all.sort_by_key(|&(_, _, _, cost)| cost);
        let mut seen = HashSet::new();
        let mut list: Vec<Entry> = all
            .into_iter()
            .filter(|&(r, s, _, _)| seen.insert((r, s)))
            .take(KEEP)
            .map(|(r, s, _, cost)| Entry {
                reading: r.into(),
                surface: s.into(),
                cost,
            })
            .collect();
        list.sort_by(|a, b| a.reading.cmp(&b.reading).then(a.cost.cmp(&b.cost)));
        Self(list)
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let mut w = BufWriter::new(File::create(path)?);
        w.write_all(MAGIC)?;
        w.write_all(&(self.0.len() as u32).to_le_bytes())?;
        for e in &self.0 {
            for text in [&e.reading, &e.surface] {
                let bytes = text.as_bytes();
                w.write_all(&[u8::try_from(bytes.len()).map_err(io::Error::other)?])?;
                w.write_all(bytes)?;
            }
            w.write_all(&e.cost.to_le_bytes())?;
        }
        w.flush()
    }

    pub fn load(path: &Path) -> io::Result<Self> {
        let mut r = BufReader::new(File::open(path)?);
        let mut head = [0u8; 12];
        r.read_exact(&mut head)?;
        if &head[..8] != MAGIC {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "predict magic"));
        }
        let count = u32::from_le_bytes(head[8..].try_into().unwrap()) as usize;
        let mut list = Vec::with_capacity(count.min(1 << 20));
        fn text(r: &mut impl Read) -> io::Result<Box<str>> {
            let mut len = [0u8; 1];
            r.read_exact(&mut len)?;
            let mut buf = vec![0; len[0] as usize];
            r.read_exact(&mut buf)?;
            String::from_utf8(buf)
                .map(String::into_boxed_str)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "predict utf8"))
        }
        for _ in 0..count {
            let reading = text(&mut r)?;
            let surface = text(&mut r)?;
            let mut cost = [0u8; 4];
            r.read_exact(&mut cost)?;
            list.push(Entry {
                reading,
                surface,
                cost: i32::from_le_bytes(cost),
            });
        }
        Ok(Self(list))
    }

    /// Up to `limit` `(reading, surface)` completions strictly longer than `prefix`
    /// by at most 8 characters, cheapest first. Each extra character costs a little,
    /// and words that extend the current conversion `head` (日本語 → 日本語訳) are favoured.
    pub fn complete(&self, prefix: &str, head: &str, limit: usize) -> Vec<(String, String)> {
        if prefix.chars().count() < 2 || limit == 0 {
            return Vec::new();
        }
        let start = self.0.partition_point(|e| &*e.reading < prefix);
        let mut hits: Vec<(i32, &Entry)> = self.0[start..]
            .iter()
            .take(SCAN)
            .take_while(|e| e.reading.starts_with(prefix))
            .filter_map(|e| {
                let extra = e.reading[prefix.len()..].chars().count() as i32;
                let extends =
                    !head.is_empty() && e.surface.len() > head.len() && e.surface.starts_with(head);
                (1..=8)
                    .contains(&extra)
                    .then(|| (e.cost + 300 * extra - if extends { 1500 } else { 0 }, e))
            })
            .collect();
        hits.sort_by_key(|&(score, _)| score);
        let mut out: Vec<(String, String)> = Vec::new();
        for (_, e) in hits {
            if !out.iter().any(|(_, s)| **s == *e.surface) {
                out.push((e.reading.to_string(), e.surface.to_string()));
                if out.len() == limit {
                    break;
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completes_by_cost_and_round_trips() {
        let dict = Dictionary::from_tsv_str(
            "ありがとう\t有難う\tnoun\t3000\nありがとう\tありがとう\tother\t2000\n\
             ありがたい\t有り難い\tadj\t4000\nありがたけれ\t有り難けれ\tadj\t10\n\
             ありが\t有りが\tnoun\t100\nは\tは\tparticle\t1\n\
             にほんごう\t日本号\tnoun\t3000\nにほんごやく\t日本語訳\tnoun\t3500\n",
        );
        let p = Predictor::build(&dict);
        let got = p.complete("ありが", "", 3);
        assert_eq!(got[0], ("ありがとう".into(), "ありがとう".into()));
        assert_eq!(got.len(), 3);
        assert!(!got.iter().any(|(_, s)| s == "有り難けれ"));
        assert!(p.complete("あ", "", 3).is_empty());
        assert_eq!(p.complete("にほんご", "日本語", 1)[0].1, "日本語訳");
        let path = std::env::temp_dir().join(format!("kotoha-predict-{}.bin", std::process::id()));
        p.save(&path).unwrap();
        let back = Predictor::load(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(back.complete("ありが", "", 3), got);
    }
}
