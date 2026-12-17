//! Inspect, never execute, a user-supplied Messenger self-extracting installer.
//! Supported auto-detection: one MSI in an embedded CAB, MSI ProductName and
//! ProductVersion in its Property table. Other formats use version.txt.
use std::io::{Cursor, Read};

const MAX_MSI: usize = 16 * 1024 * 1024;
const MAX_CAB_CANDIDATES: usize = 8;

pub(crate) fn valid_version(v: &str) -> bool {
    let parts: Vec<_> = v.split('.').collect();
    (3..=4).contains(&parts.len()) && parts.iter().all(|p| !p.is_empty() && p.len() <= 5 && p.bytes().all(|c| c.is_ascii_digit()))
}
fn le16(b: &[u8], i: usize) -> Option<usize> { Some(u16::from_le_bytes(b.get(i..i+2)?.try_into().ok()?) as usize) }
fn le32(b: &[u8], i: usize) -> Option<usize> { Some(u32::from_le_bytes(b.get(i..i+4)?.try_into().ok()?) as usize) }

/// Validate a CAB file directory before allowing decompression. A strict cap
/// on an MSI's folder offset bounds work even for a malicious solid archive.
fn msi_in_cab(bytes: &[u8]) -> Option<(String, usize)> {
    if bytes.get(..4)? != b"MSCF" || le32(bytes,4)? != 0 || le32(bytes,12)? != 0 || le32(bytes,20)? != 0 { return None; }
    if le32(bytes,8)? != bytes.len() || bytes.get(24..26)? != [3, 1] { return None; }
    let folders = le16(bytes,26)?; let count = le16(bytes,28)?;
    if folders == 0 || folders > 64 || count == 0 || count > 256 || le16(bytes,30)? & 3 != 0 { return None; }
    let mut pos = le32(bytes,16)?;
    let mut candidates = Vec::new();
    for _ in 0..count {
        let len = le32(bytes,pos)?; let offset = le32(bytes,pos+4)?; let folder = le16(bytes,pos+8)?;
        pos = pos.checked_add(16)?;
        let rest = bytes.get(pos..)?; let end = rest.iter().take(257).position(|&x| x == 0)?;
        let name = std::str::from_utf8(&rest[..end]).ok()?;
        pos = pos.checked_add(end+1)?;
        if name.to_ascii_lowercase().ends_with(".msi") {
            if len == 0 || len > MAX_MSI || offset > MAX_MSI || offset.checked_add(len)? > MAX_MSI || folder >= folders { return None; }
            candidates.push((name.to_string(), len));
        }
    }
    if candidates.len() == 1 { candidates.pop() } else { None }
}

pub(crate) fn detect_installer_version(exe: &[u8]) -> Option<String> {
    if !exe.starts_with(b"MZ") { return None; }
    let mut results = Vec::new();
    let mut examined = 0;
    for (offset, _) in exe.windows(4).enumerate().filter(|(_, x)| *x == b"MSCF") {
        if offset.checked_add(36)? > exe.len() { break; }
        let Some(size) = le32(exe, offset+8) else { continue };
        let Some(end) = offset.checked_add(size) else { continue };
        let Some(bytes) = exe.get(offset..end).filter(|_| size >= 36) else { continue };
        let Some((name, expected)) = msi_in_cab(bytes) else { continue };
        examined += 1;
        if examined > MAX_CAB_CANDIDATES { return None; }
        let Ok(mut cab) = cab::Cabinet::new(Cursor::new(bytes)) else { continue };
        let Ok(reader) = cab.read_file(&name) else { continue };
        let mut msi_bytes = Vec::with_capacity(expected);
        if reader.take((MAX_MSI+1) as u64).read_to_end(&mut msi_bytes).is_err() || msi_bytes.len() != expected { continue; }
        let Ok(mut msi) = msi::Package::open(Cursor::new(msi_bytes)) else { continue };
        if !msi.has_table("Property") { continue; }
        let query = msi::Select::table("Property");
        let Ok(rows) = msi.select_rows(query) else { continue };
        let mut product = None; let mut version = None;
        for row in rows {
            match (&row["Property"], &row["Value"]) {
                (msi::Value::Str(k), msi::Value::Str(v)) if k == "ProductName" => product = Some(v.clone()),
                (msi::Value::Str(k), msi::Value::Str(v)) if k == "ProductVersion" => version = Some(v.clone()),
                _ => {}
            }
        }
        if product.is_some_and(|v| v.to_ascii_lowercase().contains("messenger")) {
            if let Some(version) = version.filter(|v| valid_version(v)) { results.push(version); }
        }
    }
    if results.len() == 1 { results.pop() } else { None }
}
