//! Self-extracting single-file `.exe` payload support (`KOTOHA_SFX_V1`).
//!
//! Layout of `KotohaSetup-x64-full.exe`:
//! `[kotoha-setup.exe PE bytes][standard payload.zip][zip_offset: u64 LE][zip_len: u64 LE][magic: 16B]`
//!
//! When installing to `C:\Program Files\Kotoha\kotoha-uninstall.exe`, only the PE stub
//! (`0..zip_offset`) is copied so the installed uninstaller stays ~800 KB instead of 125 MB.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

pub const SFX_MAGIC: &[u8; 16] = b"KOTOHA_SFX_V1\0\0\0";
pub const SFX_TRAILER_LEN: u64 = 32;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SfxTrailer {
    pub zip_offset: u64,
    pub zip_len: u64,
}

/// Inspect `exe_path` for an appended `KOTOHA_SFX_V1` ZIP payload.
pub fn detect_sfx_trailer(exe_path: &Path) -> Option<SfxTrailer> {
    let mut f = File::open(exe_path).ok()?;
    let file_len = f.metadata().ok()?.len();
    if file_len <= SFX_TRAILER_LEN {
        return None;
    }
    f.seek(SeekFrom::End(-(SFX_TRAILER_LEN as i64))).ok()?;
    let mut buf = [0u8; 32];
    f.read_exact(&mut buf).ok()?;
    if &buf[16..32] != SFX_MAGIC {
        return None;
    }
    let zip_offset = u64::from_le_bytes(buf[0..8].try_into().ok()?);
    let zip_len = u64::from_le_bytes(buf[8..16].try_into().ok()?);
    if zip_offset == 0 || zip_len < 22 || zip_offset.checked_add(zip_len)? + SFX_TRAILER_LEN != file_len {
        return None;
    }
    // Sanity-check ZIP local file header signature ("PK").
    f.seek(SeekFrom::Start(zip_offset)).ok()?;
    let mut pk = [0u8; 2];
    f.read_exact(&mut pk).ok()?;
    if &pk != b"PK" {
        return None;
    }
    Some(SfxTrailer { zip_offset, zip_len })
}

/// Copy only the executable stub (excluding any appended SFX payload) to `dst`.
pub fn copy_exe_stub(exe_path: &Path, dst: &Path) -> io::Result<()> {
    let stub_len = match detect_sfx_trailer(exe_path) {
        Some(t) => t.zip_offset,
        None => fs::metadata(exe_path)?.len(),
    };
    let src = File::open(exe_path)?;
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut out = File::create(dst)?;
    let mut limited = src.take(stub_len);
    io::copy(&mut limited, &mut out)?;
    out.flush()?;
    Ok(())
}

/// Slice the embedded ZIP from `exe_path` into a temp file and extract it into `dest_dir`
/// using Windows' built-in `tar.exe`.
pub fn extract_embedded_sfx(exe_path: &Path, trailer: SfxTrailer, dest_dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dest_dir)?;
    let tmp_zip = std::env::temp_dir().join(format!("kotoha-sfx-{}.zip", std::process::id()));
    {
        let mut src = File::open(exe_path)?;
        src.seek(SeekFrom::Start(trailer.zip_offset))?;
        let mut out = File::create(&tmp_zip)?;
        let mut limited = src.take(trailer.zip_len);
        io::copy(&mut limited, &mut out)?;
        out.flush()?;
    }
    let res = extract_zip_file(&tmp_zip, dest_dir);
    let _ = fs::remove_file(&tmp_zip);
    res
}

/// Extract a standard `.zip` archive into `dest_dir` via built-in Windows `tar.exe`.
pub fn extract_zip_file(zip_path: &Path, dest_dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dest_dir)?;
    let status = Command::new("tar.exe")
        .args(["-xf"])
        .arg(zip_path)
        .arg("-C")
        .arg(dest_dir)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "tar.exe failed with exit code {:?}",
            status.code()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_valid_sfx_trailer_and_strips_stub_cleanly() {
        let dir = std::env::temp_dir().join(format!("kotoha-sfx-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let fake_exe = dir.join("fake_setup.exe");
        let stub_bytes = b"MZ_FAKE_PE_STUB_HEADER_BYTES";
        let fake_zip = b"PK\x03\x04dummy_zip_payload_contents_123456";

        let mut blob = Vec::new();
        blob.extend_from_slice(stub_bytes);
        let offset = blob.len() as u64;
        blob.extend_from_slice(fake_zip);
        let len = fake_zip.len() as u64;
        blob.extend_from_slice(&offset.to_le_bytes());
        blob.extend_from_slice(&len.to_le_bytes());
        blob.extend_from_slice(SFX_MAGIC);
        fs::write(&fake_exe, &blob).unwrap();

        let trailer = detect_sfx_trailer(&fake_exe).expect("must detect trailer");
        assert_eq!(trailer.zip_offset, offset);
        assert_eq!(trailer.zip_len, len);

        let stripped = dir.join("uninst.exe");
        copy_exe_stub(&fake_exe, &stripped).unwrap();
        assert_eq!(fs::read(&stripped).unwrap(), stub_bytes);

        let _ = fs::remove_dir_all(&dir);
    }
}
