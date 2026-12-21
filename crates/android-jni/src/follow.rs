//! Suggestions shown right after a commit, before anything new is typed:
//! function words and punctuation that Mozc's connection matrix says fit after
//! the committed word, preceded by the user's own learned word pairs (opt-in).
use linuxime_core::{ConnectionMatrix, Dictionary, Pos, ReadingAligner};
use std::{collections::HashMap, fs, io, path::Path};

/// Learned followers kept per word, and words with followers kept in total.
const PER_WORD: usize = 6;
const WORDS: usize = 4_000;

#[derive(Default)]
pub struct Follow {
    /// Short particles, auxiliaries and punctuation: `(surface, left_id, cost)`.
    pool: Vec<(Box<str>, u16, i32)>,
    learned: HashMap<String, Vec<(String, u32)>>,
}

/// Keys and values are bounded so the file stays small.
fn key(word: &str) -> Option<&str> {
    let n = word.chars().count();
    let ok = (1..=32).contains(&n) && !word.chars().any(|c| c.is_control());
    ok.then_some(word)
}

impl Follow {
    /// Build the pool. With Mozc's matrix, each word also pays for how hard it
    /// is to stop after it (end of sentence, or a noun): conjugation stems such as
    /// ござい or でし must be continued and so sink below complete forms.
    pub fn new(dict: &Dictionary, conn: Option<&ConnectionMatrix>) -> Self {
        let noun = dict
            .exact("ほん")
            .into_iter()
            .filter(|e| e.pos == Pos::Noun)
            .min_by_key(|e| e.cost)
            .map(|e| e.left_id);
        let mut best: HashMap<&str, (u16, i32)> = HashMap::new();
        for e in dict.entries() {
            let fits = match e.pos {
                // Brackets only make sense when the user opens one.
                Pos::Punct => matches!(e.surface, "、" | "。" | "！" | "？"),
                Pos::Particle | Pos::Aux => {
                    (1..=5).contains(&e.reading.chars().count())
                        && (1..=5).contains(&e.surface.chars().count())
                        && !e.surface.chars().any(|c| c.is_ascii() || c.is_control())
                }
                _ => false,
            };
            if !fits {
                continue;
            }
            let stop = match conn {
                Some(conn) => {
                    let end = conn.cost(e.right_id, 0);
                    noun.map_or(end, |lid| end.min(conn.cost(e.right_id, lid)))
                }
                None => 0,
            };
            let cost = e.cost.saturating_add(stop);
            let slot = best.entry(e.surface).or_insert((e.left_id, cost));
            if cost < slot.1 {
                *slot = (e.left_id, cost);
            }
        }
        // Drop conjugation stems that cannot end a phrase: でし(た), なかっ(た), and
        // continuative forms whose polite form is also listed: ござい(ます).
        let stem = |s: &str| {
            let i_row = "いきしちにひみりぎじびぴ";
            s.chars().count() >= 2
                && (s.ends_with(['っ', 'し'])
                    || (s.ends_with(|c| i_row.contains(c))
                        && best.contains_key(format!("{s}ます").as_str())))
        };
        let mut pool: Vec<_> = best
            .iter()
            .filter(|&(&s, _)| !stem(s))
            .map(|(&s, &(lid, cost))| (Box::from(s), lid, cost))
            .collect();
        pool.sort();
        Self {
            pool,
            learned: HashMap::new(),
        }
    }

    pub fn load_learned(&mut self, path: &Path) {
        let Ok(text) = fs::read_to_string(path) else {
            return;
        };
        for line in text.lines() {
            let mut f = line.split('\t');
            if let (Some(a), Some(b), Some(n)) = (f.next(), f.next(), f.next()) {
                if let (Some(a), Some(b), Ok(n)) = (key(a), key(b), n.parse()) {
                    self.learned
                        .entry(a.to_owned())
                        .or_default()
                        .push((b.to_owned(), n));
                }
            }
        }
    }

    fn save(&self, path: &Path) -> io::Result<()> {
        let mut out = String::new();
        let mut words: Vec<_> = self.learned.iter().collect();
        words.sort();
        for (a, list) in words {
            for (b, n) in list {
                out.push_str(&format!("{a}\t{b}\t{n}\n"));
            }
        }
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, out)?;
        fs::rename(tmp, path)
    }

    /// Record that `next` was committed right after `prev`, and persist.
    pub fn learn(&mut self, prev: &str, next: &str, path: &Path) -> Option<()> {
        let (prev, next) = (key(prev)?, key(next)?);
        if !self.learned.contains_key(prev) && self.learned.len() >= WORDS {
            // Forget the word whose followers were used least.
            let weakest = self
                .learned
                .iter()
                .min_by_key(|(w, l)| (l.iter().map(|(_, n)| n).sum::<u32>(), *w))
                .map(|(w, _)| w.clone())?;
            self.learned.remove(&weakest);
        }
        let list = self.learned.entry(prev.to_owned()).or_default();
        match list.iter_mut().find(|(s, _)| s == next) {
            Some(seen) => seen.1 = seen.1.saturating_add(1),
            None => list.push((next.to_owned(), 1)),
        }
        list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        list.truncate(PER_WORD);
        self.save(path).ok()
    }

    pub fn clear(&mut self) {
        self.learned.clear();
    }

    /// Up to `limit` words to offer after committing `surface` (read as `reading`).
    pub fn suggest(
        &self,
        dict: &Dictionary,
        conn: Option<&ConnectionMatrix>,
        reading: &str,
        surface: &str,
        personal: bool,
        grammar: bool,
        limit: usize,
    ) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        if personal {
            if let Some(list) = self.learned.get(surface) {
                out.extend(list.iter().take(2).map(|(s, _)| s.clone()));
            }
        }
        // Only follow a commit we can read back as words; ignore rough alignments.
        let tail = conn.filter(|_| grammar).and_then(|conn| {
            let al = ReadingAligner::new(dict, Some(conn), reading).align(surface)?;
            (al.unaligned_chars == 0 && !matches!(al.last_pos, Pos::Punct))
                .then_some((conn, al.last_right_id))
        });
        if let Some((conn, rid)) = tail {
            let mut scored: Vec<(i32, &str)> = self
                .pool
                .iter()
                .map(|(s, lid, cost)| (conn.cost(rid, *lid).saturating_add(*cost), &**s))
                .collect();
            scored.sort();
            for (_, s) in scored {
                if out.len() >= limit {
                    break;
                }
                if !out.iter().any(|o| o == s) {
                    out.push(s.to_owned());
                }
            }
        }
        out.truncate(limit);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn learned_pairs_round_trip_and_rank() {
        let path = std::env::temp_dir().join(format!("kotoha-follow-{}.tsv", std::process::id()));
        let dict = Dictionary::from_tsv_str("を\tを\tparticle\t100\n");
        let mut f = Follow::new(&dict, None);
        f.learn("日本語", "の", &path).unwrap();
        f.learn("日本語", "を", &path).unwrap();
        f.learn("日本語", "を", &path).unwrap();
        assert!(f.learn("改行\nあり", "を", &path).is_none());
        let mut back = Follow::new(&dict, None);
        back.load_learned(&path);
        fs::remove_file(&path).unwrap();
        assert_eq!(
            back.suggest(&dict, None, "にほんご", "日本語", true, true, 3),
            vec!["を", "の"]
        );
        assert!(
            back.suggest(&dict, None, "にほんご", "日本語", false, true, 3)
                .is_empty()
        );
    }
}
