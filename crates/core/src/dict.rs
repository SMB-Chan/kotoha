//! Compact prefix-indexed dictionary and **Mozc connection cost matrix**
//! (`connection_single_column.txt`, 2672×2672 = ~14.3 MB as `Vec<i16>`),
//! plus fast binary cache serialization (`LIMEDIC1` / `LIMECONN`).

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::Path;

/// Coarse part-of-speech tag used when no Mozc `ConnectionMatrix` is loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Pos {
    Bos,
    Eos,
    Noun,
    Verb,
    Particle,
    Aux,
    Adj,
    Adverb,
    Prefix,
    Suffix,
    Conj,
    Punct,
    Other,
}

impl Pos {
    pub fn from_label(label: &str) -> Self {
        let s = label.trim();
        let lower = s.to_ascii_lowercase();
        if lower == "noun" || s.starts_with("名詞") {
            Pos::Noun
        } else if lower == "verb" || s.starts_with("動詞") {
            Pos::Verb
        } else if lower == "particle" || s.starts_with("助詞") {
            Pos::Particle
        } else if lower == "aux" || s.starts_with("助動詞") {
            Pos::Aux
        } else if lower == "adj" || s.starts_with("形容詞") {
            Pos::Adj
        } else if lower == "adverb" || s.starts_with("副詞") {
            Pos::Adverb
        } else if lower == "prefix" || s.starts_with("接頭") {
            Pos::Prefix
        } else if lower == "suffix" || s.starts_with("接尾") {
            Pos::Suffix
        } else if lower == "conj" || s.starts_with("接続詞") {
            Pos::Conj
        } else if lower == "punct" || s.starts_with("記号") {
            Pos::Punct
        } else {
            Pos::Other
        }
    }

    pub fn to_u8(self) -> u8 {
        match self {
            Pos::Bos => 0,
            Pos::Eos => 1,
            Pos::Noun => 2,
            Pos::Verb => 3,
            Pos::Particle => 4,
            Pos::Aux => 5,
            Pos::Adj => 6,
            Pos::Adverb => 7,
            Pos::Prefix => 8,
            Pos::Suffix => 9,
            Pos::Conj => 10,
            Pos::Punct => 11,
            Pos::Other => 12,
        }
    }

    pub fn from_u8(v: u8) -> Self {
        match v {
            0 => Pos::Bos,
            1 => Pos::Eos,
            2 => Pos::Noun,
            3 => Pos::Verb,
            4 => Pos::Particle,
            5 => Pos::Aux,
            6 => Pos::Adj,
            7 => Pos::Adverb,
            8 => Pos::Prefix,
            9 => Pos::Suffix,
            10 => Pos::Conj,
            11 => Pos::Punct,
            _ => Pos::Other,
        }
    }
}

/// Single dictionary entry mapping a hiragana reading to a surface form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DictEntry {
    pub reading: String,
    pub surface: String,
    pub pos: Pos,
    pub left_id: u16,
    pub right_id: u16,
    /// Lower cost means higher prior probability (Mozc/MeCab convention).
    pub cost: i32,
}

/// Compact entry stored inside `Dictionary` without duplicating the reading string.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CompactEntry {
    surface: Box<str>,
    pos: Pos,
    left_id: u16,
    right_id: u16,
    cost: i32,
}

/// Mozc's exact bigram POS connection cost matrix (`connection_single_column.txt`).
///
/// Stored flat as `Vec<i16>` indexed by `right_id * size + left_id` (BOS = 0, EOS = 0).
#[derive(Debug, Clone)]
pub struct ConnectionMatrix {
    size: usize,
    costs: Vec<i16>,
}

impl ConnectionMatrix {
    /// Load Mozc's `connection_single_column.txt` using a fast byte-level parser.
    pub fn load_mozc(path: impl AsRef<Path>) -> io::Result<Self> {
        let bytes = fs::read(path)?;
        let mut iter = bytes
            .split(|&b| b == b'\n' || b == b'\r')
            .filter(|s| !s.is_empty());
        let first = iter
            .next()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "empty connection matrix"))?;
        let size = parse_i32_bytes(first)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid matrix size"))?
            as usize;
        let expected = size * size;
        let mut costs = Vec::with_capacity(expected);
        for line in iter {
            if let Some(v) = parse_i32_bytes(line) {
                costs.push(v.clamp(i16::MIN as i32, i16::MAX as i32) as i16);
            }
        }
        if costs.len() < expected {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "expected {expected} connection entries, got {}",
                    costs.len()
                ),
            ));
        }
        Ok(Self { size, costs })
    }

    /// Save raw little-endian binary cache (`LIMECONN` magic + u32 size + raw i16s) for <20ms loads.
    pub fn save_bin(&self, path: impl AsRef<Path>) -> io::Result<()> {
        let mut w = BufWriter::new(File::create(path)?);
        w.write_all(b"LIMECONN")?;
        w.write_all(&(self.size as u32).to_le_bytes())?;
        let mut buf = Vec::with_capacity(65536);
        for &c in &self.costs {
            buf.extend_from_slice(&c.to_le_bytes());
            if buf.len() >= 65536 {
                w.write_all(&buf)?;
                buf.clear();
            }
        }
        if !buf.is_empty() {
            w.write_all(&buf)?;
        }
        w.flush()
    }

    /// Load binary connection matrix saved by `save_bin`.
    pub fn load_bin(path: impl AsRef<Path>) -> io::Result<Self> {
        let bytes = fs::read(path)?;
        if bytes.len() < 12 || &bytes[..8] != b"LIMECONN" {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid conn bin magic",
            ));
        }
        let size = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
        let expected_entries = size * size;
        if bytes.len() < 12 + expected_entries * 2 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "truncated conn bin",
            ));
        }
        let mut costs = Vec::with_capacity(expected_entries);
        for chunk in bytes[12..12 + expected_entries * 2].chunks_exact(2) {
            costs.push(i16::from_le_bytes([chunk[0], chunk[1]]));
        }
        Ok(Self { size, costs })
    }

    pub fn size(&self) -> usize {
        self.size
    }

    /// Return exact bigram connection cost between previous `right_id` and next `left_id`.
    #[inline]
    pub fn cost(&self, prev_right_id: u16, next_left_id: u16) -> i32 {
        let r = prev_right_id as usize;
        let l = next_left_id as usize;
        if r < self.size && l < self.size {
            self.costs[r * self.size + l] as i32
        } else {
            4000
        }
    }
}

#[inline]
fn parse_i32_bytes(s: &[u8]) -> Option<i32> {
    if s.is_empty() {
        return None;
    }
    let (neg, digits) = if s[0] == b'-' {
        (true, &s[1..])
    } else {
        (false, s)
    };
    if digits.is_empty() {
        return None;
    }
    let mut val = 0i32;
    for &b in digits {
        if !b.is_ascii_digit() {
            return None;
        }
        val = val * 10 + (b - b'0') as i32;
    }
    Some(if neg { -val } else { val })
}

/// A borrowed view of one dictionary entry, from [`Dictionary::entries`].
#[derive(Debug, Clone, Copy)]
pub struct EntryRef<'a> {
    pub reading: &'a str,
    pub surface: &'a str,
    pub pos: Pos,
    pub left_id: u16,
    pub right_id: u16,
    pub cost: i32,
}

/// Memory-conscious prefix-indexed dictionary capable of holding the full
/// Mozc OSS lexicon (~1.28M entries) comfortably in RAM, plus a dedicated
/// reloadable user-dictionary layer that fuses directly with neural conversion.
#[derive(Debug, Default, Clone)]
pub struct Dictionary {
    by_reading: HashMap<Box<str>, Vec<CompactEntry>>,
    user_by_reading: HashMap<Box<str>, Vec<CompactEntry>>,
    max_reading_bytes: usize,
    entry_count: usize,
}

impl Dictionary {
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert a single base dictionary entry, keeping the reading's bucket sorted by cost ascending.
    pub fn insert(&mut self, entry: DictEntry) {
        if entry.reading.len() > self.max_reading_bytes {
            self.max_reading_bytes = entry.reading.len();
        }
        let slot = self
            .by_reading
            .entry(entry.reading.into_boxed_str())
            .or_default();
        slot.push(CompactEntry {
            surface: entry.surface.into_boxed_str(),
            pos: entry.pos,
            left_id: entry.left_id,
            right_id: entry.right_id,
            cost: entry.cost,
        });
        slot.sort_unstable_by_key(|e| e.cost);
        self.entry_count += 1;
    }

    /// Insert an explicit user dictionary entry (takes priority over neural conversion).
    pub fn insert_user_entry(&mut self, entry: DictEntry) {
        if entry.reading.len() > self.max_reading_bytes {
            self.max_reading_bytes = entry.reading.len();
        }
        let slot = self
            .user_by_reading
            .entry(entry.reading.into_boxed_str())
            .or_default();
        if let Some(existing) = slot
            .iter_mut()
            .find(|e| e.surface.as_ref() == entry.surface)
        {
            existing.cost = existing.cost.min(entry.cost);
            existing.pos = entry.pos;
        } else {
            slot.push(CompactEntry {
                surface: entry.surface.into_boxed_str(),
                pos: entry.pos,
                left_id: entry.left_id,
                right_id: entry.right_id,
                cost: entry.cost,
            });
            self.entry_count += 1;
        }
        slot.sort_unstable_by_key(|e| e.cost);
    }

    /// Reload a user TSV dictionary (`reading\tsurface[\tpos[\tcost]]`), replacing any
    /// previous user-layer entries cleanly so deletions in GTK4 Settings take effect immediately.
    pub fn merge_user_tsv(&mut self, path: impl AsRef<Path>) -> io::Result<usize> {
        let content = fs::read_to_string(path)?;
        let prev_user_entries: usize = self.user_by_reading.values().map(Vec::len).sum();
        self.entry_count = self.entry_count.saturating_sub(prev_user_entries);
        self.user_by_reading.clear();

        let mut added = 0usize;
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let mut parts = trimmed.split('\t');
            let Some(reading) = parts.next() else {
                continue;
            };
            let Some(surface) = parts.next() else {
                continue;
            };
            let pos = parts.next().map(Pos::from_label).unwrap_or(Pos::Noun);
            let cost = parts
                .next()
                .and_then(|s| s.parse::<i32>().ok())
                .unwrap_or(1500);
            self.insert_user_entry(DictEntry {
                reading: reading.to_string(),
                surface: surface.to_string(),
                pos,
                left_id: 1851,
                right_id: 1851,
                cost,
            });
            added += 1;
        }
        Ok(added)
    }

    /// Return explicitly user-registered surfaces for exact `reading`, sorted by priority.
    pub fn user_surfaces(&self, reading: &str) -> Vec<&str> {
        self.user_by_reading
            .get(reading)
            .map(|list| list.iter().map(|e| e.surface.as_ref()).collect())
            .unwrap_or_default()
    }

    /// Find the longest user-registered word (`>= 2` chars) occurring inside a longer `reading`,
    /// returning `(byte_start, byte_end, user_reading, user_surface)` for neural sentence fusion.
    pub fn find_user_word_span<'a>(
        &'a self,
        reading: &str,
    ) -> Option<(usize, usize, &'a str, &'a str)> {
        if self.user_by_reading.is_empty() {
            return None;
        }
        let mut best: Option<(usize, usize, &'a str, &'a str)> = None;
        for (u_read, entries) in &self.user_by_reading {
            if u_read.chars().count() < 2 || u_read.len() >= reading.len() {
                continue;
            }
            let Some(top) = entries.first() else { continue };
            if let Some(start) = reading.find(u_read.as_ref()) {
                let end = start + u_read.len();
                let better = match best {
                    None => true,
                    Some((_, _, best_r, _)) => u_read.len() > best_r.len(),
                };
                if better {
                    best = Some((start, end, u_read.as_ref(), top.surface.as_ref()));
                }
            }
        }
        best
    }

    /// Load a custom 4-column TSV dictionary (`reading\tsurface\tpos\tcost`).
    pub fn load_tsv(path: impl AsRef<Path>) -> io::Result<Self> {
        let content = fs::read_to_string(path)?;
        Ok(Self::from_tsv_str(&content))
    }

    /// Parse a custom 4-column TSV dictionary string.
    pub fn from_tsv_str(content: &str) -> Self {
        let mut dict = Self::new();
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let mut parts = trimmed.split('\t');
            let Some(reading) = parts.next() else {
                continue;
            };
            let Some(surface) = parts.next() else {
                continue;
            };
            let pos = parts.next().map(Pos::from_label).unwrap_or(Pos::Other);
            let cost = parts
                .next()
                .and_then(|s| s.parse::<i32>().ok())
                .unwrap_or(4000);
            dict.insert(DictEntry {
                reading: reading.to_string(),
                surface: surface.to_string(),
                pos,
                left_id: 0,
                right_id: 0,
                cost,
            });
        }
        dict
    }

    /// Load Mozc's `id.def` mapping numeric POS IDs to coarse `Pos` categories.
    pub fn load_mozc_id_def(path: impl AsRef<Path>) -> io::Result<HashMap<u16, Pos>> {
        let reader = BufReader::new(File::open(path)?);
        let mut map = HashMap::new();
        for line in reader.lines() {
            let line = line?;
            let mut parts = line.split_whitespace();
            let Some(id_str) = parts.next() else { continue };
            let Some(label) = parts.next() else { continue };
            if let Ok(id) = id_str.parse::<u16>() {
                map.insert(id, Pos::from_label(label));
            }
        }
        Ok(map)
    }

    /// Load all `dictionary*.txt` files from a Mozc `dictionary_oss` directory.
    pub fn load_mozc_dir(
        dir: impl AsRef<Path>,
        max_per_reading: Option<usize>,
    ) -> io::Result<Self> {
        let dir = dir.as_ref();
        let id_def_path = dir.join("id.def");
        let id_map = if id_def_path.exists() {
            Self::load_mozc_id_def(&id_def_path)?
        } else {
            HashMap::new()
        };

        let mut files: Vec<_> = fs::read_dir(dir)?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("dictionary") && n.ends_with(".txt"))
            })
            .collect();
        files.sort();

        let mut dict = Self::new();
        for file_path in files {
            dict.load_mozc_file_into(&file_path, &id_map)?;
        }

        let mut total = 0usize;
        for entries in dict.by_reading.values_mut() {
            entries.sort_unstable_by_key(|e| e.cost);
            if let Some(cap) = max_per_reading {
                if entries.len() > cap {
                    entries.truncate(cap);
                }
            }
            total += entries.len();
        }
        dict.entry_count = total;
        Ok(dict)
    }

    fn load_mozc_file_into(&mut self, path: &Path, id_map: &HashMap<u16, Pos>) -> io::Result<()> {
        let reader = BufReader::new(File::open(path)?);
        for line in reader.lines() {
            let line = line?;
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut parts = line.split('\t');
            let Some(reading) = parts.next() else {
                continue;
            };
            let Some(left_id_str) = parts.next() else {
                continue;
            };
            let Some(right_id_str) = parts.next() else {
                continue;
            };
            let Some(cost_str) = parts.next() else {
                continue;
            };
            let Some(surface) = parts.next() else {
                continue;
            };
            if reading.is_empty() || surface.is_empty() {
                continue;
            }
            let left_id = left_id_str.parse::<u16>().unwrap_or(0);
            let right_id = right_id_str.parse::<u16>().unwrap_or(0);
            let pos = id_map.get(&left_id).copied().unwrap_or(Pos::Other);
            let cost = cost_str.parse::<i32>().unwrap_or(6000);

            if reading.len() > self.max_reading_bytes {
                self.max_reading_bytes = reading.len();
            }
            let slot = self
                .by_reading
                .entry(reading.to_string().into_boxed_str())
                .or_default();
            slot.push(CompactEntry {
                surface: surface.to_string().into_boxed_str(),
                pos,
                left_id,
                right_id,
                cost,
            });
            self.entry_count += 1;
        }
        Ok(())
    }

    /// Save dictionary to a compact binary cache (`LIMEDIC2`) for fast startup.
    pub fn save_bin(&self, path: impl AsRef<Path>) -> io::Result<()> {
        let mut w = BufWriter::with_capacity(256 * 1024, File::create(path)?);
        w.write_all(b"LIMEDIC2")?;
        w.write_all(&(self.max_reading_bytes as u32).to_le_bytes())?;
        w.write_all(&(self.by_reading.len() as u32).to_le_bytes())?;
        for (reading, entries) in &self.by_reading {
            let rb = reading.as_bytes();
            w.write_all(&(rb.len() as u16).to_le_bytes())?;
            w.write_all(rb)?;
            w.write_all(&(entries.len() as u16).to_le_bytes())?;
            for e in entries {
                let sb = e.surface.as_bytes();
                w.write_all(&(sb.len() as u16).to_le_bytes())?;
                w.write_all(sb)?;
                w.write_all(&[e.pos.to_u8()])?;
                w.write_all(&e.left_id.to_le_bytes())?;
                w.write_all(&e.right_id.to_le_bytes())?;
                w.write_all(&e.cost.to_le_bytes())?;
            }
        }
        w.flush()
    }

    /// Load dictionary from binary cache created by `save_bin`.
    pub fn load_bin(path: impl AsRef<Path>) -> io::Result<Self> {
        let mut r = BufReader::with_capacity(256 * 1024, File::open(path)?);
        let mut hdr = [0u8; 16];
        r.read_exact(&mut hdr)?;
        if &hdr[..8] != b"LIMEDIC2" {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid dict bin magic",
            ));
        }
        let max_reading_bytes = u32::from_le_bytes(hdr[8..12].try_into().unwrap()) as usize;
        let num_readings = u32::from_le_bytes(hdr[12..16].try_into().unwrap()) as usize;
        let mut by_reading = HashMap::with_capacity(num_readings);
        let mut total_entries = 0usize;
        let mut str_buf = Vec::with_capacity(128);
        let mut u16_buf = [0u8; 2];
        let mut meta_buf = [0u8; 9];

        for _ in 0..num_readings {
            r.read_exact(&mut u16_buf)?;
            let rlen = u16::from_le_bytes(u16_buf) as usize;
            str_buf.resize(rlen, 0);
            r.read_exact(&mut str_buf)?;
            let reading = String::from_utf8(str_buf.clone())
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid utf8 reading"))?
                .into_boxed_str();

            r.read_exact(&mut u16_buf)?;
            let n_entries = u16::from_le_bytes(u16_buf) as usize;
            let mut entries = Vec::with_capacity(n_entries);
            for _ in 0..n_entries {
                r.read_exact(&mut u16_buf)?;
                let slen = u16::from_le_bytes(u16_buf) as usize;
                str_buf.resize(slen, 0);
                r.read_exact(&mut str_buf)?;
                let surface = String::from_utf8(str_buf.clone())
                    .map_err(|_| {
                        io::Error::new(io::ErrorKind::InvalidData, "invalid utf8 surface")
                    })?
                    .into_boxed_str();
                r.read_exact(&mut meta_buf)?;
                entries.push(CompactEntry {
                    surface,
                    pos: Pos::from_u8(meta_buf[0]),
                    left_id: u16::from_le_bytes([meta_buf[1], meta_buf[2]]),
                    right_id: u16::from_le_bytes([meta_buf[3], meta_buf[4]]),
                    cost: i32::from_le_bytes([meta_buf[5], meta_buf[6], meta_buf[7], meta_buf[8]]),
                });
            }
            total_entries += entries.len();
            by_reading.insert(reading, entries);
        }

        Ok(Self {
            by_reading,
            user_by_reading: HashMap::new(),
            max_reading_bytes,
            entry_count: total_entries,
        })
    }

    /// Return all entries matching exact reading (user dictionary entries first).
    pub fn exact(&self, reading: &str) -> Vec<DictEntry> {
        let mut out = Vec::new();
        if let Some(list) = self.user_by_reading.get(reading) {
            for e in list {
                out.push(DictEntry {
                    reading: reading.to_string(),
                    surface: e.surface.to_string(),
                    pos: e.pos,
                    left_id: e.left_id,
                    right_id: e.right_id,
                    cost: e.cost,
                });
            }
        }
        if let Some(list) = self.by_reading.get(reading) {
            for e in list {
                if !out.iter().any(|x| x.surface == e.surface.as_ref()) {
                    out.push(DictEntry {
                        reading: reading.to_string(),
                        surface: e.surface.to_string(),
                        pos: e.pos,
                        left_id: e.left_id,
                        right_id: e.right_id,
                        cost: e.cost,
                    });
                }
            }
        }
        out
    }

    /// Reverse-lookup the lowest-cost hiragana reading for an exact `surface`
    /// (checking user dictionary entries first).
    pub fn reverse_lookup_reading(&self, surface: &str) -> Option<String> {
        let mut best: Option<(&str, i32)> = None;
        for (reading, entries) in &self.user_by_reading {
            for e in entries {
                if e.surface.as_ref() == surface && best.is_none_or(|(_, bc)| e.cost < bc) {
                    best = Some((reading.as_ref(), e.cost));
                }
            }
        }
        if let Some((r, _)) = best {
            return Some(r.to_string());
        }
        for (reading, entries) in &self.by_reading {
            for e in entries {
                if e.surface.as_ref() == surface && best.is_none_or(|(_, bc)| e.cost < bc) {
                    best = Some((reading.as_ref(), e.cost));
                }
            }
        }
        best.map(|(r, _)| r.to_string())
    }

    /// Visit up to `max_per_prefix` lowest-cost entries matching each prefix of `text`
    /// (visiting user dictionary entries before base entries).
    pub fn common_prefix_visit_full<F>(&self, text: &str, max_per_prefix: usize, mut f: F)
    where
        F: FnMut(&str, &str, Pos, u16, u16, i32),
    {
        let limit = self.max_reading_bytes.min(text.len());
        for (byte_idx, ch) in text.char_indices() {
            let end = byte_idx + ch.len_utf8();
            if end > limit {
                break;
            }
            let prefix = &text[..end];
            let mut emitted = 0usize;
            if let Some(entries) = self.user_by_reading.get(prefix) {
                for entry in entries.iter().take(max_per_prefix) {
                    f(
                        prefix,
                        &entry.surface,
                        entry.pos,
                        entry.left_id,
                        entry.right_id,
                        entry.cost,
                    );
                    emitted += 1;
                }
            }
            if emitted < max_per_prefix {
                if let Some(entries) = self.by_reading.get(prefix) {
                    for entry in entries.iter().take(max_per_prefix - emitted) {
                        f(
                            prefix,
                            &entry.surface,
                            entry.pos,
                            entry.left_id,
                            entry.right_id,
                            entry.cost,
                        );
                    }
                }
            }
        }
    }

    /// Simplified prefix visitor without Mozc IDs.
    pub fn common_prefix_visit<F>(&self, text: &str, max_per_prefix: usize, mut f: F)
    where
        F: FnMut(&str, &str, Pos, i32),
    {
        self.common_prefix_visit_full(text, max_per_prefix, |r, s, pos, _l, _ri, cost| {
            f(r, s, pos, cost);
        });
    }

    /// Visit every base dictionary entry, in no particular order.
    pub fn entries(&self) -> impl Iterator<Item = EntryRef<'_>> {
        self.by_reading.iter().flat_map(|(reading, list)| {
            list.iter().map(move |e| EntryRef {
                reading,
                surface: &e.surface,
                pos: e.pos,
                left_id: e.left_id,
                right_id: e.right_id,
                cost: e.cost,
            })
        })
    }

    /// Number of unique readings loaded.
    pub fn reading_count(&self) -> usize {
        self.by_reading.len()
    }

    /// Total number of surface entries loaded.
    pub fn entry_count(&self) -> usize {
        self.entry_count
    }
}

/// Coarse bigram POS transition cost matrix used when no Mozc `ConnectionMatrix` is loaded.
pub fn connection_cost(prev: Pos, next: Pos) -> i32 {
    match (prev, next) {
        (Pos::Bos, Pos::Noun | Pos::Prefix | Pos::Adverb | Pos::Conj | Pos::Other) => 100,
        (Pos::Bos, Pos::Verb | Pos::Adj) => 300,
        (Pos::Bos, Pos::Particle | Pos::Aux | Pos::Suffix | Pos::Punct) => 1200,
        (Pos::Prefix, Pos::Noun) => 50,
        (Pos::Noun, Pos::Suffix) => 80,
        (Pos::Noun, Pos::Particle) => 50,
        (Pos::Noun, Pos::Aux) => 200,
        (Pos::Noun, Pos::Verb | Pos::Adj) => 550,
        (Pos::Noun, Pos::Noun) => 320,
        (Pos::Suffix, Pos::Particle) => 60,
        (Pos::Particle, Pos::Noun | Pos::Prefix | Pos::Adverb) => 100,
        (Pos::Particle, Pos::Verb | Pos::Adj) => 120,
        (Pos::Particle, Pos::Particle) => 750,
        (Pos::Verb | Pos::Adj, Pos::Aux) => 80,
        (Pos::Verb | Pos::Adj, Pos::Particle) => 200,
        (Pos::Verb | Pos::Adj, Pos::Noun) => 220,
        (Pos::Verb | Pos::Adj, Pos::Punct | Pos::Eos) => 100,
        (Pos::Aux, Pos::Punct | Pos::Eos) => 80,
        (Pos::Aux, Pos::Noun | Pos::Particle) => 180,
        (Pos::Noun | Pos::Suffix | Pos::Punct, Pos::Eos) => 120,
        (Pos::Adverb, Pos::Verb | Pos::Adj) => 100,
        (Pos::Conj, Pos::Noun | Pos::Adverb | Pos::Verb) => 120,
        _ => 420,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_prefix_visit_finds_entries() {
        let dict = Dictionary::from_tsv_str(
            "は\tは\tparticle\t1800\nはし\t橋\tnoun\t3600\nはし\t箸\tnoun\t3700\n",
        );
        let mut count = 0;
        dict.common_prefix_visit("はしをわたる", 8, |_, _, _, _| count += 1);
        assert_eq!(count, 3);
    }

    #[test]
    fn parses_signed_bytes_fast() {
        assert_eq!(parse_i32_bytes(b"2672"), Some(2672));
        assert_eq!(parse_i32_bytes(b"-450"), Some(-450));
        assert_eq!(parse_i32_bytes(b"0"), Some(0));
    }

    #[test]
    fn binary_cache_roundtrip_preserves_dict_and_conn() {
        let dict = Dictionary::from_tsv_str("はし\t橋\tnoun\t3600\nはし\t箸\tnoun\t3700\n");
        let tmp_d = std::env::temp_dir().join("linuxime_dict_test.bin");
        dict.save_bin(&tmp_d).expect("save dict bin");
        let loaded_d = Dictionary::load_bin(&tmp_d).expect("load dict bin");
        let _ = fs::remove_file(&tmp_d);
        assert_eq!(loaded_d.entry_count(), 2);
        assert_eq!(loaded_d.exact("はし")[0].surface, "橋");

        let conn = ConnectionMatrix {
            size: 2,
            costs: vec![10, -20, 30, 40],
        };
        let tmp_c = std::env::temp_dir().join("linuxime_conn_test.bin");
        conn.save_bin(&tmp_c).expect("save conn bin");
        let loaded_c = ConnectionMatrix::load_bin(&tmp_c).expect("load conn bin");
        let _ = fs::remove_file(&tmp_c);
        assert_eq!(loaded_c.size(), 2);
        assert_eq!(loaded_c.cost(0, 1), -20);
        assert_eq!(loaded_c.cost(1, 1), 40);
    }

    #[test]
    fn reload_user_tsv_replaces_deleted_entries_cleanly() {
        let mut dict = Dictionary::from_tsv_str("ことは\t事は\tnoun\t3000\n");
        let tmp = std::env::temp_dir().join("linuxime_user_dict_reload_test.tsv");
        fs::write(&tmp, "ことは\tKotoha\tnoun\t1500\n").unwrap();
        assert_eq!(dict.merge_user_tsv(&tmp).unwrap(), 1);
        assert_eq!(dict.user_surfaces("ことは"), vec!["Kotoha"]);

        // Now remove entry from TSV and reload -> ghost entry must be gone.
        fs::write(&tmp, "# empty\n").unwrap();
        assert_eq!(dict.merge_user_tsv(&tmp).unwrap(), 0);
        assert!(dict.user_surfaces("ことは").is_empty());
        let _ = fs::remove_file(&tmp);
    }
}
