//! Zero-dependency GGUF `tokenizer.ggml.pre` patcher for Zenz v3.2 models.
//!
//! Pure-Rust equivalent of `scripts/patch_zenz_gguf.py` so Windows end-users
//! never need Python installed to fetch and prepare Zenz GGUF models.

use std::fs;
use std::io::{self, Write};
use std::path::Path;

fn read_u32_le(data: &[u8], pos: usize) -> io::Result<u32> {
    let bytes: [u8; 4] = data
        .get(pos..pos + 4)
        .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "GGUF truncated u32"))?
        .try_into()
        .unwrap();
    Ok(u32::from_le_bytes(bytes))
}

fn read_u64_le(data: &[u8], pos: usize) -> io::Result<u64> {
    let bytes: [u8; 8] = data
        .get(pos..pos + 8)
        .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "GGUF truncated u64"))?
        .try_into()
        .unwrap();
    Ok(u64::from_le_bytes(bytes))
}

fn read_gguf_str(data: &[u8], pos: usize) -> io::Result<(usize, &[u8])> {
    let len = read_u64_le(data, pos)? as usize;
    let start = pos + 8;
    let end = start
        .checked_add(len)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "GGUF string length overflow"))?;
    let slice = data
        .get(start..end)
        .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "GGUF truncated string"))?;
    Ok((end, slice))
}

fn skip_gguf_value(data: &[u8], mut pos: usize, vt: u32) -> io::Result<usize> {
    match vt {
        0 | 1 | 7 => Ok(pos + 1),
        2 | 3 => Ok(pos + 2),
        4 | 5 | 6 => Ok(pos + 4),
        10 | 11 | 12 => Ok(pos + 8),
        8 => Ok(read_gguf_str(data, pos)?.0),
        9 => {
            let elem_type = read_u32_le(data, pos)?;
            let count = read_u64_le(data, pos + 4)? as usize;
            pos += 12;
            match elem_type {
                0 | 1 | 7 => Ok(pos + count),
                2 | 3 => Ok(pos + 2 * count),
                4 | 5 | 6 => Ok(pos + 4 * count),
                10 | 11 | 12 => Ok(pos + 8 * count),
                8 => {
                    for _ in 0..count {
                        pos = read_gguf_str(data, pos)?.0;
                    }
                    Ok(pos)
                }
                _ => Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("Unsupported GGUF array element type: {elem_type}"),
                )),
            }
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Unsupported GGUF value type: {vt}"),
        )),
    }
}

/// Rewrite `tokenizer.ggml.pre` in a GGUF file and recalculate tensor data alignment padding.
pub fn patch_gguf_pre_bytes(data: &[u8], new_pre: &[u8]) -> io::Result<Vec<u8>> {
    if data.len() < 24 || &data[0..4] != b"GGUF" {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Input is not a valid GGUF file",
        ));
    }
    let _ver = read_u32_le(data, 4)?;
    let n_tensors = read_u64_le(data, 8)?;
    let n_kv = read_u64_le(data, 16)?;

    let mut pos = 24usize;
    let mut alignment = 32usize;
    let mut pre_span: Option<(usize, usize)> = None;

    for _ in 0..n_kv {
        let (next_pos, key) = read_gguf_str(data, pos)?;
        pos = next_pos;
        let vt = read_u32_le(data, pos)?;
        pos += 4;
        if key == b"general.alignment" && vt == 4 {
            alignment = (read_u32_le(data, pos)? as usize).max(1);
        }
        if key == b"tokenizer.ggml.pre" && vt == 8 {
            let (val_end, _old_val) = read_gguf_str(data, pos)?;
            pre_span = Some((pos, val_end));
            pos = val_end;
        } else {
            pos = skip_gguf_value(data, pos, vt)?;
        }
    }

    let (val_start, val_end) = pre_span.ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidData, "tokenizer.ggml.pre not found")
    })?;

    for _ in 0..n_tensors {
        let (next_pos, _name) = read_gguf_str(data, pos)?;
        pos = next_pos;
        let nd = read_u32_le(data, pos)? as usize;
        pos += 4 + 8 * nd + 4 + 8;
    }

    let tensor_info_end = pos;
    let old_data_start = tensor_info_end.div_ceil(alignment) * alignment;
    if old_data_start > data.len() {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "GGUF tensor data offset out of bounds",
        ));
    }

    let mut header = Vec::with_capacity(tensor_info_end + new_pre.len() + alignment);
    header.extend_from_slice(&data[..val_start]);
    header.extend_from_slice(&(new_pre.len() as u64).to_le_bytes());
    header.extend_from_slice(new_pre);
    header.extend_from_slice(&data[val_end..tensor_info_end]);

    let new_data_start = header.len().div_ceil(alignment) * alignment;
    header.resize(new_data_start, 0);

    let mut out = Vec::with_capacity(header.len() + (data.len() - old_data_start));
    out.extend_from_slice(&header);
    out.extend_from_slice(&data[old_data_start..]);
    Ok(out)
}

pub fn patch_gguf_file(src: &Path, dst: &Path, new_pre: &str) -> io::Result<()> {
    let data = fs::read(src)?;
    let patched = patch_gguf_pre_bytes(&data, new_pre.as_bytes())?;
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = dst.with_extension("gguf.part");
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(&patched)?;
        f.flush()?;
    }
    fs::rename(tmp, dst)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_str(buf: &mut Vec<u8>, s: &[u8]) {
        buf.extend_from_slice(&(s.len() as u64).to_le_bytes());
        buf.extend_from_slice(s);
    }

    #[test]
    fn patches_tokenizer_pre_and_preserves_aligned_tensor_payload() {
        let mut raw = Vec::new();
        raw.extend_from_slice(b"GGUF");
        raw.extend_from_slice(&3u32.to_le_bytes()); // version
        raw.extend_from_slice(&1u64.to_le_bytes()); // 1 tensor
        raw.extend_from_slice(&1u64.to_le_bytes()); // 1 kv
        push_str(&mut raw, b"tokenizer.ggml.pre");
        raw.extend_from_slice(&8u32.to_le_bytes()); // string type
        push_str(&mut raw, b"gpt2-small-japanese-char");
        // Tensor info: name, nd=1, dim0=4, type=0, offset=0
        push_str(&mut raw, b"w");
        raw.extend_from_slice(&1u32.to_le_bytes());
        raw.extend_from_slice(&4u64.to_le_bytes());
        raw.extend_from_slice(&0u32.to_le_bytes());
        raw.extend_from_slice(&0u64.to_le_bytes());
        let aligned = raw.len().div_ceil(32) * 32;
        raw.resize(aligned, 0);
        let payload = b"TENSOR_BYTES_OK!";
        raw.extend_from_slice(payload);

        let patched = patch_gguf_pre_bytes(&raw, b"default").expect("patch succeeds");
        assert!(patched.ends_with(payload));
        assert_eq!((patched.len() - payload.len()) % 32, 0);
        assert!(patched.windows(7).any(|w| w == b"default"));
        assert!(!patched.windows(24).any(|w| w == b"gpt2-small-japanese-char"));
    }
}
