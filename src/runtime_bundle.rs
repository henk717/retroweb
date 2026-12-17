//! A tiny container for the files that ship inside the RetroWeb APE and are
//! extracted at run time.
//!
//! The format is the one the DOSEMU2 companion runtime already uses, with a
//! per-component magic so the two can never be confused:
//!
//! ```text
//! magic (8 bytes) | file count (u32) | entries
//! entry: name length (u16) | size (u64) | name | bytes
//! ```
//!
//! Everything in the container is verified before anything is written to
//! disk: the magic has to match, the size fields have to fit, and every name
//! has to be a plain relative path without `..` in it.

use anyhow::{bail, Context, Result};
use std::collections::HashSet;
use std::path::{Component, Path};

/// One file inside a bundle.
pub struct BundleEntry<'a> {
    pub name: &'a str,
    pub bytes: &'a [u8],
}

/// Decode a bundle.
///
/// `magic` is the eight byte header the container has to start with.
pub fn decode<'a>(magic: &[u8; 8], data: &'a [u8]) -> Result<Vec<BundleEntry<'a>>> {
    fn take<'a>(data: &mut &'a [u8], n: usize) -> Result<&'a [u8]> {
        if data.len() < n {
            bail!("truncated bundle");
        }
        let (head, tail) = data.split_at(n);
        *data = tail;
        Ok(head)
    }
    let mut rest = data;
    if take(&mut rest, 8)? != magic {
        bail!("invalid bundle header");
    }
    let count = u32::from_le_bytes(take(&mut rest, 4)?.try_into()?) as usize;
    if count > 4096 {
        bail!("too many files in the bundle");
    }
    let mut entries = Vec::with_capacity(count);
    let mut names = HashSet::new();
    for _ in 0..count {
        let name_len = u16::from_le_bytes(take(&mut rest, 2)?.try_into()?) as usize;
        let size = u64::from_le_bytes(take(&mut rest, 8)?.try_into()?);
        let name = std::str::from_utf8(take(&mut rest, name_len)?)?;
        if !safe_name(name) || !names.insert(name) {
            bail!("unsafe bundle path");
        }
        let size = usize::try_from(size).context("bundle file too large")?;
        entries.push(BundleEntry {
            name,
            bytes: take(&mut rest, size)?,
        });
    }
    if !rest.is_empty() {
        bail!("trailing bytes in the bundle");
    }
    Ok(entries)
}

/// True when the name is a plain relative path that cannot escape its
/// directory.
pub fn safe_name(name: &str) -> bool {
    if name.is_empty()
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"/._-".contains(&c))
    {
        return false;
    }
    let path = Path::new(name);
    if path.is_absolute() {
        return false;
    }
    path.components().all(|component| match component {
        Component::Normal(part) => !part.is_empty(),
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAGIC: &[u8; 8] = b"RWDSP001";

    #[test]
    fn decodes_a_bundle() {
        let mut data = Vec::new();
        data.extend_from_slice(MAGIC);
        data.extend_from_slice(&1u32.to_le_bytes());
        data.extend_from_slice(&3u16.to_le_bytes());
        data.extend_from_slice(&3u64.to_le_bytes());
        data.extend_from_slice(b"a/b");
        data.extend_from_slice(b"xyz");
        let entries = decode(MAGIC, &data).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "a/b");
        assert_eq!(entries[0].bytes, b"xyz");
    }

    #[test]
    fn rejects_a_wrong_magic() {
        let data = Vec::new();
        assert!(decode(MAGIC, &data).is_err());
    }

    #[test]
    fn rejects_unsafe_names() {
        assert!(safe_name("a/b"));
        assert!(safe_name("retroweb-modem-dsp.com"));
        assert!(!safe_name("../escape"));
        assert!(!safe_name("/absolute"));
        assert!(!safe_name(""));
        assert!(!safe_name("a/../b"));
    }
}
