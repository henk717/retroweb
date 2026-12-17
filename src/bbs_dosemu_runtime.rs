//! Lazy extraction of an embedded, separately executed DOSEMU2 runtime.
//! Never overwrites an existing runtime; extraction is staged and published by
//! rename. The bundle contains the matching modified source ZIP and notices.
use anyhow::{bail, Context, Result};
use flate2::read::GzDecoder;
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const BUNDLE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/dosemu-runtime.gz"));
const ID: &str = env!("RETROWEB_DOSEMU_BUNDLE_ID");
static INSTALL_MUTEX: Mutex<()> = Mutex::new(());
const LIMIT: u64 = 64 * 1024 * 1024;

struct Entry<'a> { name: &'a str, bytes: &'a [u8] }
fn decode() -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    GzDecoder::new(BUNDLE).take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT { bail!("embedded DOS runtime exceeds size limit"); }
    Ok(bytes)
}
fn entries(data: &[u8]) -> Result<Vec<Entry<'_>>> {
    fn take<'a>(data: &mut &'a [u8], n: usize) -> Result<&'a [u8]> {
        if data.len() < n { bail!("truncated DOS runtime bundle"); }
        let (a,b) = data.split_at(n); *data=b; Ok(a)
    }
    let mut d = data;
    if take(&mut d,8)? != b"RWDOS001" { bail!("invalid DOS runtime bundle header"); }
    let count = u32::from_le_bytes(take(&mut d,4)?.try_into()?) as usize;
    if count > 4096 { bail!("too many DOS runtime files"); }
    let mut result=Vec::with_capacity(count); let mut names=HashSet::new();
    for _ in 0..count {
        let n=u16::from_le_bytes(take(&mut d,2)?.try_into()?) as usize;
        let size=u64::from_le_bytes(take(&mut d,8)?.try_into()?);
        let name=std::str::from_utf8(take(&mut d,n)?)?;
        if name.is_empty() || !name.bytes().all(|c| c.is_ascii_alphanumeric() || b"/._-".contains(&c)) ||
            name.split('/').any(|s| s.is_empty() || s=="." || s=="..") || !names.insert(name) {
            bail!("unsafe DOS runtime bundle path");
        }
        let size=usize::try_from(size).context("DOS runtime file too large")?;
        result.push(Entry { name, bytes:take(&mut d,size)? });
    }
    if !d.is_empty() { bail!("trailing bytes in DOS runtime bundle"); }
    Ok(result)
}
fn intact(root: &Path, files: &[Entry<'_>]) -> bool {
    if fs::read_to_string(root.join("RETROWEB-BUNDLE-ID.txt")).ok().as_deref() != Some(ID) { return false; }
    files.iter().all(|entry| {
        let path=root.join(entry.name);
        fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_file() && m.len()==entry.bytes.len() as u64)
            && fs::read(path).is_ok_and(|data| data == entry.bytes)
    })
}
struct TempDir(PathBuf);
impl Drop for TempDir { fn drop(&mut self) { let _=fs::remove_dir_all(&self.0); } }
fn install(parent: &Path) -> Result<PathBuf> {
    let _guard=INSTALL_MUTEX.lock().map_err(|_| anyhow::anyhow!("DOS runtime installer lock poisoned"))?;
    let bytes=decode()?; let files=entries(&bytes)?;
    // Preserve incomplete or modified installations and find (or create) a
    // clean, versioned sibling. Never remove or overwrite operator files.
    let mut vacant=None;
    for n in 0..1000 {
        let name=if n==0 { format!("dosemu-runtime-{}", &ID[..16]) }
                 else { format!("dosemu-runtime-{}-repair-{n}", &ID[..16]) };
        let candidate=parent.join(name);
        match fs::symlink_metadata(&candidate) {
            Ok(m) if m.file_type().is_dir() && intact(&candidate,&files) => return Ok(candidate),
            Ok(_) => (),
            Err(e) if e.kind()==std::io::ErrorKind::NotFound => { vacant=Some(candidate); break; },
            Err(e) => return Err(e.into()),
        }
    }
    let root=vacant.ok_or_else(|| anyhow::anyhow!("no free DOS runtime installation slot"))?;
    let nonce=SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let stage=parent.join(format!(".dosemu-install-{}-{nonce}",std::process::id()));
    fs::create_dir(&stage).with_context(|| format!("create DOS runtime staging directory {}",stage.display()))?;
    let cleanup=TempDir(stage.clone());
    for entry in &files {
        let path=stage.join(entry.name);
        fs::create_dir_all(path.parent().unwrap())?;
        let mut file=OpenOptions::new().write(true).create_new(true).open(&path)?;
        file.write_all(entry.bytes)?;
        if entry.name=="dosemu2.com" && !crate::ape_net::is_windows_host() {
            #[cfg(unix)] {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(fs::Permissions::from_mode(0o755))?;
            }
        }
    }
    fs::write(stage.join("RETROWEB-BUNDLE-ID.txt"),ID)?;
    match fs::rename(&stage,&root) {
        Ok(()) => (),
        Err(_e) if root.exists() && intact(&root,&files) => tracing::info!("another process installed the DOS runtime"),
        Err(e) => return Err(e).with_context(|| format!("publish DOS runtime at {}",root.display())),
    }
    drop(cleanup);
    tracing::info!(path=%root.display(), "extracted separate DOSEMU2 runtime and matching source archive");
    Ok(root)
}
/// Explicit override is operator-managed; the built-in runtime is not written there.
pub(super) fn executable(data: &Path) -> Result<std::ffi::OsString> {
    if let Some(dir)=std::env::var_os("RETROWEB_DOSEMU_DIR") {
        return Ok(PathBuf::from(dir).join("dosemu2.com").into_os_string());
    }
    let root=install(&data.join("bbs"))?;
    Ok(root.join("dosemu2.com").into_os_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn runtime_installs_once_preserves_source_and_refuses_modifications() {
        let parent=std::env::temp_dir().join(format!("retroweb-install-test-{}-{}",std::process::id(),SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir(&parent).unwrap();
        let root=install(&parent).unwrap();
        assert!(root.join("dosemu2.com").is_file());
        assert!(root.join("DOSEMU2-MODIFIED-SOURCE.zip").is_file());
        assert_eq!(install(&parent).unwrap(),root);
        fs::write(root.join("freedos.img"),b"modified").unwrap();
        let replacement=install(&parent).unwrap();
        assert_ne!(replacement,root);
        assert_eq!(fs::read(root.join("freedos.img")).unwrap(),b"modified");
        assert!(replacement.join("DOSEMU2-MODIFIED-SOURCE.zip").is_file());
        assert_eq!(install(&parent).unwrap(),replacement);
        fs::remove_dir_all(parent).unwrap();
    }
    #[test]
    fn rejects_bad_bundle() {
        assert!(entries(b"bad").is_err());
        let mut bad=b"RWDOS001\x01\0\0\0\x04\0\x00\0\0\0\0\0\0\0../x".to_vec();
        assert!(entries(&bad).is_err()); bad.clear();
    }
}
