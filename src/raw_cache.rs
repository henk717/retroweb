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

pub async fn load(dir: &Path, key: &str) -> Option<Entry> {
    let p = path(dir, key);
    if tokio::fs::metadata(&p).await.ok()?.len() > (MAX_BODY + MAX_META + 4) as u64 { return None; }
    let bytes = tokio::fs::read(p).await.ok()?;
    let len = u32::from_be_bytes(bytes.get(..4)?.try_into().ok()?) as usize;
    if len > MAX_META { return None; }
    let meta: Meta = serde_json::from_slice(bytes.get(4..4+len)?).ok()?;
    let body = bytes.get(4+len..)?.to_vec();
    if body.len() > MAX_BODY || hex::encode(Sha256::digest(&body)) != meta.body_sha256 { return None; }
    Some(Entry { content_type: meta.content_type, headers: meta.headers, final_url: meta.final_url, body })
}

pub async fn store(dir: &Path, key: &str, entry: &Entry) -> std::io::Result<()> {
    let _guard = STORE_LOCK.lock().await;
    if entry.body.len() > MAX_BODY { invalidate(dir, key).await; return Ok(()); }
    let meta = Meta { content_type: entry.content_type.clone(), headers: entry.headers.clone(), final_url: entry.final_url.clone(), body_sha256: hex::encode(Sha256::digest(&entry.body)) };
    let meta = serde_json::to_vec(&meta)?;
    if meta.len() > MAX_META { invalidate(dir, key).await; return Ok(()); }
    let mut bytes = Vec::with_capacity(4 + meta.len() + entry.body.len());
    bytes.extend_from_slice(&(meta.len() as u32).to_be_bytes()); bytes.extend_from_slice(&meta); bytes.extend_from_slice(&entry.body);
    let dest = path(dir, key);
    tokio::fs::create_dir_all(dest.parent().unwrap()).await?;
    let tmp = dest.with_extension(format!("tmp-{}-{}", std::process::id(), NEXT_TMP.fetch_add(1, Ordering::Relaxed)));
    tokio::fs::write(&tmp, bytes).await?;
    if let Err(e) = tokio::fs::rename(&tmp, &dest).await {
        if dest.exists() {
            tokio::fs::remove_file(&dest).await?;
            if let Err(e) = tokio::fs::rename(&tmp, &dest).await { let _ = tokio::fs::remove_file(&tmp).await; return Err(e); }
        } else { let _ = tokio::fs::remove_file(&tmp).await; return Err(e); }
    }
    // Bound disk usage; evict least recently written complete entries first.
    // Temp files and unrelated files are never selected for deletion.
    let mut files = Vec::new();
    let mut total = 0u64;
    let mut it = tokio::fs::read_dir(dest.parent().unwrap()).await?;
    while let Some(item) = it.next_entry().await? {
        let p = item.path();
        if p.extension().and_then(|s| s.to_str()) != Some("cache") || !item.file_type().await?.is_file() { continue; }
        let meta = item.metadata().await?;
        total = total.saturating_add(meta.len());
        files.push((meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH), meta.len(), p));
    }
    files.sort_by_key(|(modified, _, _)| *modified);
    let mut count = files.len();
    for (_, len, p) in files {
        if total <= MAX_CACHE && count <= MAX_FILES { break; }
        if p != dest && tokio::fs::remove_file(p).await.is_ok() {
            total = total.saturating_sub(len);
            count -= 1;
        }
    }
    Ok(())
}

pub async fn invalidate(dir: &Path, key: &str) { let _ = tokio::fs::remove_file(path(dir, key)).await; }
