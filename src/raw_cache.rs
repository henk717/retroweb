//! Conservative, persistent fallback for previously fetched raw live GETs.
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use crate::http_wire::ParsedRequest;

pub const MAX_BODY: usize = 16 * 1024 * 1024;
const MAX_CACHE: u64 = 256 * 1024 * 1024;
const MAX_FILES: usize = 4096;
static STORE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
const MAX_META: usize = 64 * 1024;
static NEXT_TMP: AtomicU64 = AtomicU64::new(0);

#[derive(Serialize, Deserialize)]
pub struct Entry {
    pub content_type: String,
    pub headers: Vec<(String, String)>,
    pub final_url: String,
    pub body: Vec<u8>,
}
#[derive(Serialize, Deserialize)]
struct Meta {
    content_type: String,
    headers: Vec<(String, String)>,
    final_url: String,
    body_sha256: String,
    #[serde(default)]
    external_body: bool,
}

pub fn key(req: &ParsedRequest, url: &str, mode: &str, backend: Option<crate::config::BackendAddress>) -> Option<String> {
    let u = url::Url::parse(url).ok()?;
    if !matches!(u.scheme(), "http" | "https") || u.query().is_some() || !u.username().is_empty() || u.password().is_some()
        || !req.method.eq_ignore_ascii_case("GET") || !req.body.is_empty()
        || ["cookie", "authorization", "range", "if-range", "if-modified-since", "if-none-match", "if-match", "if-unmodified-since"]
            .iter().any(|h| req.header(h).is_some())
        || req.headers.keys().any(|h| h.starts_with("x-") || h == "origin")
        || ["cache-control", "pragma"].iter().filter_map(|h| req.header(h)).any(|v| {
            let v = v.to_ascii_lowercase(); v.contains("no-cache") || v.contains("no-store") || v.contains("max-age=0")
        }) { return None; }
    let mut hash = Sha256::new();
    for v in [mode, url, &backend.map(|v| v.to_string()).unwrap_or_default(),
        req.header("user-agent").unwrap_or(""), req.header("accept").unwrap_or(""),
        req.header("accept-language").unwrap_or(""), req.header("accept-encoding").unwrap_or(""),
        req.header("referer").unwrap_or("")] {
        hash.update((v.len() as u64).to_be_bytes()); hash.update(v.as_bytes());
    }
    Some(hex::encode(hash.finalize()))
}

pub fn response_safe(status: u16, headers: &reqwest::header::HeaderMap, final_url: &str) -> bool {
    let Ok(u) = url::Url::parse(final_url) else { return false; };
    if status != 200 || u.query().is_some() || !u.username().is_empty() || u.password().is_some() { return false; }
    if headers.contains_key("set-cookie") || headers.contains_key("www-authenticate") { return false; }
    for v in headers.get_all("cache-control").iter().chain(headers.get_all("pragma").iter()) {
        let Ok(v) = v.to_str() else { return false; };
        if v.to_ascii_lowercase().split(',').any(|x| {
            let mut parts = x.trim().splitn(2, '=');
            let name = parts.next().unwrap_or("").trim();
            let value = parts.next().unwrap_or("").trim().trim_matches('"');
            matches!(name, "private" | "no-store" | "no-cache" | "must-revalidate" | "proxy-revalidate")
                || (matches!(name, "max-age" | "s-maxage") && value == "0")
        }) { return false; }
    }
    for v in headers.get_all("vary").iter() {
        let Ok(v) = v.to_str() else { return false; };
        if v.split(',').any(|x| !matches!(x.trim().to_ascii_lowercase().as_str(), "accept" | "accept-language" | "accept-encoding" | "user-agent" | "referer")) { return false; }
    }
    true
}

pub(crate) fn path(dir: &Path, key: &str) -> PathBuf { dir.join("cache").join("raw-live").join(format!("{key}.cache")) }

// The body hash is part of the filename so a new body can be published before
// changing metadata, without invalidating concurrent readers of the old entry.
pub(crate) fn external_path(meta_path: &Path, digest: &str) -> Option<PathBuf> {
    if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) { return None; }
    Some(meta_path.with_extension(format!("{digest}.body")))
}

fn parse_meta(bytes: &[u8]) -> Option<(Meta, usize)> {
    let len = u32::from_be_bytes(bytes.get(..4)?.try_into().ok()?) as usize;
    if len > MAX_META { return None; }
    Some((serde_json::from_slice(bytes.get(4..4+len)?).ok()?, 4+len))
}

async fn read_meta(p: &Path) -> Option<Meta> {
    use tokio::io::AsyncReadExt;
    let mut file = tokio::fs::File::open(p).await.ok()?;
    let len = file.read_u32().await.ok()? as usize;
    if len > MAX_META { return None; }
    let mut body = vec![0; len];
    file.read_exact(&mut body).await.ok()?;
    serde_json::from_slice(&body).ok()
}

async fn external_for(p: &Path) -> Option<PathBuf> {
    let meta = read_meta(p).await?;
    if meta.external_body { external_path(p, &meta.body_sha256) } else { None }
}

pub async fn load(dir: &Path, key: &str) -> Option<Entry> {
    let p = path(dir, key);
    if tokio::fs::metadata(&p).await.ok()?.len() > (MAX_BODY + MAX_META + 4) as u64 { return None; }
    let bytes = tokio::fs::read(&p).await.ok()?;
    let (meta, start) = parse_meta(&bytes)?;
    let body = if meta.external_body {
        let body = external_path(&p, &meta.body_sha256)?;
        if tokio::fs::metadata(&body).await.ok()?.len() > MAX_BODY as u64 { return None; }
        tokio::fs::read(body).await.ok()?
    } else { bytes.get(start..)?.to_vec() };
    if body.len() > MAX_BODY || hex::encode(Sha256::digest(&body)) != meta.body_sha256 { return None; }
    Some(Entry { content_type: meta.content_type, headers: meta.headers, final_url: meta.final_url, body })
}

async fn remove_body(dir: &Path, body: PathBuf) {
    if tokio::fs::remove_file(&body).await.is_ok() { crate::cache_dedup::forget_body(dir, &body).await; }
}

async fn write_entry(dir: &Path, key: &str, entry: &Entry) -> std::io::Result<()> {
    let dest = path(dir, key);
    let meta = Meta { content_type: entry.content_type.clone(), headers: entry.headers.clone(), final_url: entry.final_url.clone(), body_sha256: hex::encode(Sha256::digest(&entry.body)), external_body: true };
    let body = external_path(&dest, &meta.body_sha256).unwrap();
    let meta = serde_json::to_vec(&meta)?;
    if meta.len() > MAX_META { return Ok(()); }
    let old_body = external_for(&dest).await;
    let mut bytes = Vec::with_capacity(4 + meta.len());
    bytes.extend_from_slice(&(meta.len() as u32).to_be_bytes()); bytes.extend_from_slice(&meta);
    let tmp = dest.with_extension(format!("tmp-{}-{}", std::process::id(), NEXT_TMP.fetch_add(1, Ordering::Relaxed)));
    crate::cache_dedup::write_body(dir, &body, entry.body.clone()).await?;
    if let Err(e) = tokio::fs::write(&tmp, bytes).await {
        if old_body.as_ref() != Some(&body) { remove_body(dir, body).await; }
        return Err(e);
    }
    if let Err(e) = tokio::fs::rename(&tmp, &dest).await {
        if dest.exists() {
            tokio::fs::remove_file(&dest).await?;
            if let Err(e) = tokio::fs::rename(&tmp, &dest).await {
                let _ = tokio::fs::remove_file(&tmp).await;
                return Err(e);
            }
        } else { let _ = tokio::fs::remove_file(&tmp).await; return Err(e); }
    }
    if let Some(old) = old_body.filter(|p| *p != body) { remove_body(dir, old).await; }
    Ok(())
}

pub async fn store(dir: &Path, key: &str, entry: &Entry) -> std::io::Result<()> {
    let _guard = STORE_LOCK.lock().await;
    if entry.body.len() > MAX_BODY { invalidate(dir, key).await; return Ok(()); }
    write_entry(dir, key, entry).await?;
    let dest = path(dir, key);
    // Keep the existing logical per-cache budget even if some bytes are shared
    // with other sources; account for external bodies exactly once per entry.
    let mut files = Vec::new();
    let mut body_sizes = std::collections::HashMap::<String, u64>::new();
    let mut total = 0u64;
    let mut it = tokio::fs::read_dir(dest.parent().unwrap()).await?;
    while let Some(item) = it.next_entry().await? {
        let p = item.path();
        if !item.file_type().await?.is_file() { continue; }
        let meta = item.metadata().await?;
        match p.extension().and_then(|s| s.to_str()) {
            Some("cache") => files.push((meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH), meta.len(), p)),
            Some("body") => {
                if let Some((key, digest)) = p.file_stem().and_then(|s| s.to_str()).and_then(|s| s.split_once('.')) {
                    if key.len()==64 && digest.len()==64 && key.bytes().chain(digest.bytes()).all(|b| b.is_ascii_hexdigit()) {
                        let size = body_sizes.entry(key.to_string()).or_default();
                        *size = size.saturating_add(meta.len());
                    }
                }
            },
            _ => {},
        }
    }
    for (_, size, p) in &mut files {
        if let Some(body_size)=p.file_stem().and_then(|s| s.to_str()).and_then(|key| body_sizes.get(key)) {
            *size=size.saturating_add(*body_size);
        }
        total=total.saturating_add(*size);
    }
    files.sort_by_key(|(modified, _, _)| *modified);
    let mut count = files.len();
    for (_, len, p) in files {
        if total <= MAX_CACHE && count <= MAX_FILES { break; }
        if p != dest {
            let body = external_for(&p).await;
            if tokio::fs::remove_file(p).await.is_ok() {
                if let Some(body) = body { remove_body(dir, body).await; }
                total = total.saturating_sub(len);
                count -= 1;
            }
        }
    }
    Ok(())
}

pub async fn invalidate(dir: &Path, key: &str) {
    let p = path(dir, key);
    let body = external_for(&p).await;
    if tokio::fs::remove_file(p).await.is_ok() {
        if let Some(body) = body { remove_body(dir, body).await; }
    }
}

/// Convert the original inline entries without eviction. Run only offline.
pub(crate) async fn migrate_legacy(dir: &Path) -> std::io::Result<()> {
    let _guard = STORE_LOCK.lock().await;
    let root = dir.join("cache").join("raw-live");
    let mut entries = match tokio::fs::read_dir(root).await {
        Ok(v) => v,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    while let Some(e) = entries.next_entry().await? {
        let p = e.path();
        if !e.file_type().await?.is_file() || p.extension().and_then(|s| s.to_str()) != Some("cache") { continue; }
        let Some(key) = p.file_stem().and_then(|s| s.to_str()) else { continue; };
        if read_meta(&p).await.is_some_and(|m| !m.external_body) {
            if let Some(entry) = load(dir, key).await { write_entry(dir, key, &entry).await?; }
        }
    }
    Ok(())
}
