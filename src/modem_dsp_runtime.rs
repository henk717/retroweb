//! Lazy extraction of the embedded modem DSP sidecar.
//!
//! RetroWeb ships as a single Cosmopolitan APE, and so does its modem DSP.
//! The DSP is a separate program because libv90modem is GPL-2.0-or-later
//! while RetroWeb is MIT/Apache-2.0; keeping it in its own executable keeps
//! the two licences apart.
//!
//! The sidecar is embedded in the RetroWeb APE and written to a versioned
//! directory the first time a call needs it. An existing installation is
//! never overwritten, extraction is staged and published by rename, and an
//! operator can point `RETROWEB_MODEM_DSP` at their own build instead.

use anyhow::{bail, Context, Result};
use flate2::read::GzDecoder;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::runtime_bundle::decode;

const MAGIC: &[u8; 8] = b"RWDSP001";
const BUNDLE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/modem-dsp-runtime.gz"));
const ID: &str = env!("RETROWEB_MODEM_DSP_BUNDLE_ID");
const LIMIT: u64 = 64 * 1024 * 1024;

static INSTALL_MUTEX: Mutex<()> = Mutex::new(());

/// The name of the sidecar inside the bundle.
pub const SIDECAR_NAME: &str = "retroweb-modem-dsp.com";

fn bundle_bytes() -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    GzDecoder::new(BUNDLE).take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        bail!("the embedded modem DSP exceeds the size limit");
    }
    Ok(bytes)
}

fn intact(root: &Path, entries: &[crate::runtime_bundle::BundleEntry<'_>]) -> bool {
    if fs::read_to_string(root.join("RETROWEB-BUNDLE-ID.txt")).ok().as_deref() != Some(ID) {
        return false;
    }
    entries.iter().all(|entry| {
        let path = root.join(entry.name);
        fs::symlink_metadata(&path)
            .is_ok_and(|meta| meta.file_type().is_file() && meta.len() == entry.bytes.len() as u64)
            && fs::read(path).is_ok_and(|data| data == entry.bytes)
    })
}

struct TempDir(PathBuf);
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Write the bundle to `parent` and return the directory it landed in.
fn install(parent: &Path) -> Result<PathBuf> {
    let _guard = INSTALL_MUTEX
        .lock()
        .map_err(|_| anyhow::anyhow!("the modem DSP installer lock is poisoned"))?;
    let bytes = bundle_bytes()?;
    let entries = decode(MAGIC, &bytes)?;

    // Preserve incomplete or modified installations and find (or create) a
    // clean, versioned sibling. Never remove or overwrite operator files.
    let mut vacant = None;
    for n in 0..1000 {
        let name = if n == 0 {
            format!("modem-dsp-{}", &ID[..16])
        } else {
            format!("modem-dsp-{}-repair-{n}", &ID[..16])
        };
        let candidate = parent.join(name);
        match fs::symlink_metadata(&candidate) {
            Ok(meta) if meta.file_type().is_dir() && intact(&candidate, &entries) => {
                return Ok(candidate)
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                vacant = Some(candidate);
                break;
            }
            Err(err) => return Err(err.into()),
        }
    }
    let root = vacant.ok_or_else(|| anyhow::anyhow!("no free modem DSP installation slot"))?;

    let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let stage = parent.join(format!(".modem-dsp-install-{}-{nonce}", std::process::id()));
    // The parent (`data/modem/`) is ours alone: create it before staging.
    // (The DOSEMU2 runtime lands in `data/bbs/`, which other BBS code has
    // already created; nothing else creates the modem directory.)
    fs::create_dir_all(parent).with_context(|| {
        format!(
            "create the modem DSP directory {}",
            parent.display()
        )
    })?;
    fs::create_dir(&stage).with_context(|| {
        format!(
            "create the modem DSP staging directory {}",
            stage.display()
        )
    })?;
    let cleanup = TempDir(stage.clone());
    for entry in &entries {
        let path = stage.join(entry.name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        file.write_all(entry.bytes)?;
        // The sidecar is a Cosmopolitan APE: a native executable on Linux and
        // macOS, and a PE executable on Windows.
        if entry.name == SIDECAR_NAME && !crate::ape_net::is_windows_host() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(fs::Permissions::from_mode(0o755))?;
            }
        }
    }
    fs::write(stage.join("RETROWEB-BUNDLE-ID.txt"), ID)?;
    match fs::rename(&stage, &root) {
        Ok(()) => {}
        Err(_) if root.exists() && intact(&root, &entries) => {
            tracing::info!("another process installed the modem DSP")
        }
        Err(err) => {
            return Err(err).with_context(|| {
                format!("publish the modem DSP at {}", root.display())
            })
        }
    }
    drop(cleanup);
    tracing::info!(
        path = %root.display(),
        "extracted the separate modem DSP sidecar"
    );
    Ok(root)
}

/// The path of the sidecar to run.
///
/// `RETROWEB_MODEM_DSP` wins, so an operator can use their own build. When
/// it is not set the embedded copy is extracted on first use.
pub fn executable(data_dir: &Path) -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("RETROWEB_MODEM_DSP") {
        let path = PathBuf::from(path);
        if !path.is_file() {
            bail!(
                "RETROWEB_MODEM_DSP points at {}, which is not a file",
                path.display()
            );
        }
        return Ok(path);
    }
    let root = install(&data_dir.join("modem"))?;
    Ok(root.join(SIDECAR_NAME))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installs_once_and_preserves_modifications() {
        let parent = std::env::temp_dir().join(format!(
            "retroweb-modem-dsp-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&parent).unwrap();
        let root = install(&parent).unwrap();
        assert!(root.join(SIDECAR_NAME).is_file());
        // Installing again reuses the same directory.
        assert_eq!(install(&parent).unwrap(), root);
        // A modified installation is left alone and a fresh one is used.
        fs::write(root.join(SIDECAR_NAME), b"modified").unwrap();
        let replacement = install(&parent).unwrap();
        assert_ne!(replacement, root);
        assert_eq!(fs::read(root.join(SIDECAR_NAME)).unwrap(), b"modified");
        fs::remove_dir_all(parent).unwrap();
    }

    #[test]
    fn the_embedded_bundle_decodes() {
        let bytes = bundle_bytes().unwrap();
        let entries = decode(MAGIC, &bytes).unwrap();
        assert!(entries.iter().any(|entry| entry.name == SIDECAR_NAME));
    }
}
