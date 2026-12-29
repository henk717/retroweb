//! Conservative, persistent fallback for previously fetched raw live GETs.
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use crate::http_wire::ParsedRequest;

pub const MAX_BODY: usize = 16 * 1024 * 1024;
const MAX_CACHE: u64 = 256 * 1024 * 1024;
const MAX_FILES: usize = 4096;
// Cache writes for unrelated URLs must not serialize on a slow share.
fn store_lock(path: &Path) -> std::sync::Arc<tokio::sync::Mutex<()>> {
    use std::sync::{Arc, Mutex, OnceLock, Weak};
    static LOCKS: OnceLock<Mutex<std::collections::HashMap<PathBuf, Weak<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    let mut locks = LOCKS.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    if let Some(lock) = locks.get(path).and_then(Weak::upgrade) { return lock; }
    if locks.len() >= 2048 { locks.retain(|_, lock| lock.strong_count() > 0); }
    let lock = Arc::new(tokio::sync::Mutex::new(()));
    locks.insert(path.to_owned(), Arc::downgrade(&lock));
    lock
}
const MAX_META: usize = 64 * 1024;
static NEXT_TMP: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Serialize, Deserialize)]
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

pub(crate) struct CacheKey {
    pub primary: String,
    pub legacy: Option<String>,
    pub shared: bool,
}

pub fn key(req: &ParsedRequest, url: &str, mode: &str, backend: Option<crate::config::BackendAddress>, link_mode: crate::html_retro::LinkMode) -> Option<CacheKey> {
    // The Navigator's own speed/era cookies are never sent upstream. Do not
    // accidentally disable its anonymous raw cache just by assigning a line ID.
    let has_private_cookie = req.header("cookie").is_some_and(|cookies| {
        link_mode != crate::html_retro::LinkMode::WebPortal ||
        cookies.split(';').any(|part| !matches!(part.trim().split_once('=').map(|p|p.0),
            Some("rw_browser"|"rw_modem"|"rw_mode"|"rw_era")))
    });
    let u = url::Url::parse(url).ok()?;
    if !matches!(u.scheme(), "http" | "https") || u.query().is_some() || !u.username().is_empty() || u.password().is_some()
        || !req.method.eq_ignore_ascii_case("GET") || !req.body.is_empty()
        || has_private_cookie
        || ["authorization", "range", "if-range", "if-modified-since", "if-none-match", "if-match", "if-unmodified-since"]
            .iter().any(|h| req.header(h).is_some())
        || req.headers.keys().any(|h| h.starts_with("x-") || h == "origin")
        || ["cache-control", "pragma"].iter().filter_map(|h| req.header(h)).any(|v| {
            let v = v.to_ascii_lowercase(); v.contains("no-cache") || v.contains("no-store") || v.contains("max-age=0")
        }) { return None; }
    let backend = backend.map(|v| v.to_string()).unwrap_or_default();
    let old_fields = [req.header("user-agent").unwrap_or(""), req.header("accept").unwrap_or(""),
        req.header("accept-language").unwrap_or(""), req.header("accept-encoding").unwrap_or(""),
        req.header("referer").unwrap_or("")];
    let hash_key = |fields: [&str; 5]| {
        let mut hash = Sha256::new();
        for v in [mode, url, backend.as_str()].into_iter().chain(fields) {
            hash.update((v.len() as u64).to_be_bytes()); hash.update(v.as_bytes());
        }
        hex::encode(hash.finalize())
    };
    // Generic raw-live uses RetroWeb's own fixed upstream UA and doesn't
    // forward any of these browser headers. Domain-raw actually forwards them.
    let shared = mode == "live-raw";
    let old = hash_key(old_fields);
    let primary = if shared { hash_key([""; 5]) } else { old.clone() };
    let legacy = (old != primary).then_some(old);
    Some(CacheKey { primary, legacy, shared })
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
    crate::cache_dedup::note_activity();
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
    crate::cache_dedup::remove_body(dir, &body).await;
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
        if tokio::fs::try_exists(&dest).await.unwrap_or(false) {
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
    let lock = store_lock(&path(dir, key));
    let _guard = lock.lock().await;
    if entry.body.len() > MAX_BODY { invalidate(dir, key).await; return Ok(()); }
    write_entry(dir, key, entry).await?;
    drop(_guard);
    schedule_eviction(dir);
    Ok(())
}

// Coalesce many asset writes into a single asynchronous budget scan. Logical
// limits remain the same, but the cache can briefly exceed them during a burst.
fn schedule_eviction(dir: &Path) {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration,Instant};
    struct BudgetJob { running:bool, dirty:bool, next:Instant }
    static PENDING: OnceLock<Mutex<HashMap<PathBuf,BudgetJob>>> = OnceLock::new();
    const MIN_INTERVAL:Duration=Duration::from_secs(30);
    let pending=PENDING.get_or_init(Default::default);
    let mut jobs=pending.lock().unwrap_or_else(|e|e.into_inner());
    let job=jobs.entry(dir.to_owned()).or_insert_with(||BudgetJob{running:false,dirty:false,next:Instant::now()+Duration::from_secs(1)});
    job.dirty=true;
    if job.running{return;}
    job.running=true;
    let dir=dir.to_owned();
    drop(jobs);
    tokio::spawn(async move {
        let mut retries=0;
        loop {
            let next=pending.lock().unwrap_or_else(|e|e.into_inner()).get(&dir).unwrap().next;
            tokio::time::sleep(next.saturating_duration_since(Instant::now())).await;
            while !crate::cache_dedup::idle() {tokio::time::sleep(Duration::from_secs(1)).await;}
            {
                let mut jobs=pending.lock().unwrap_or_else(|e|e.into_inner());
                jobs.get_mut(&dir).unwrap().dirty=false;
            }
            let retry=evict(&dir).await.unwrap_or(false);
            let mut jobs=pending.lock().unwrap_or_else(|e|e.into_inner());
            let job=jobs.get_mut(&dir).unwrap();
            job.next=Instant::now()+MIN_INTERVAL;
            if job.dirty {retries=0;} else if retry {retries+=1;}
            // A temporarily blocked budget pass should not restart a large
            // SMB directory walk every second forever. Fresh writes can
            // request another pass once the cooldown has elapsed.
            if !job.dirty && (!retry || retries>=3) {job.running=false;break;}
        }
    });
}

async fn evict(dir: &Path) -> std::io::Result<bool> {
    let directory = dir.join("cache").join("raw-live");
    // Keep the existing logical per-cache budget even if some bytes are shared
    // with other sources; account for external bodies exactly once per entry.
    let mut files = Vec::new();
    let mut body_sizes = std::collections::HashMap::<String, u64>::new();
    let mut total = 0u64;
    let mut it = tokio::fs::read_dir(&directory).await?;
    while let Some(item) = it.next_entry().await? {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        if !crate::cache_dedup::idle() { return Ok(true); }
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
    for (modified, len, p) in files {
        if !crate::cache_dedup::idle() { return Ok(true); }
        if total <= MAX_CACHE && count <= MAX_FILES { break; }
        // The scan itself holds no writer lock. Only claim an individual
        // eviction if serving is not currently storing a response.
        let lock = store_lock(&p);
        let Ok(_guard)=lock.try_lock() else { return Ok(true); };
        if let Ok(meta)=tokio::fs::metadata(&p).await {
            if meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH)!=modified {continue;}
            let body=external_for(&p).await;
            if tokio::fs::remove_file(&p).await.is_ok() {
                crate::cache_dedup::forget_raw_meta(dir,&p);
                if let Some(body)=body {remove_body(dir,body).await;}
                total=total.saturating_sub(len);
                count-=1;
            }
        }
    }
    Ok(total > MAX_CACHE || count > MAX_FILES)
}

pub async fn invalidate(dir: &Path, key: &str) {
    let p = path(dir, key);
    let body = external_for(&p).await;
    if tokio::fs::remove_file(p).await.is_ok() {
        if let Some(body) = body { remove_body(dir, body).await; }
    }
}

/// Keep a marker at the shared key after an invalidation, so a previously
/// anonymous but now private/non-storable URL cannot resurrect a legacy key.
pub(crate) async fn invalidate_shared(dir: &Path, key: &str) {
    let dest = path(dir, key);
    let lock = store_lock(&dest);
    let _guard = lock.lock().await;
    let body = external_for(&dest).await;
    let result = async {
        let tmp = crate::cache_dedup::stage_cache_file(&dest, Vec::new()).await?;
        crate::cache_dedup::publish_cache_file(tmp, &dest).await
    }.await;
    match result {
        Ok(()) => if let Some(body) = body { remove_body(dir, body).await; },
        Err(error) => {
            tracing::warn!("could not mark raw-live cache invalidated: {error}");
            if let Some(body) = body { remove_body(dir, body).await; }
        }
    }
}

/// Migrate one legacy inline entry opportunistically during idle backfill.
pub(crate) async fn migrate_legacy_idle(dir:&Path,p:&Path) -> bool {
    if !crate::cache_dedup::idle() {return false;}
    let lock = store_lock(p);
    let Ok(_guard)=lock.try_lock() else {return false;};
    let Some(key)=p.file_stem().and_then(|s|s.to_str()) else {return true;};
    if key.len()!=64 || !key.bytes().all(|b|b.is_ascii_hexdigit()) || p!=path(dir,key) {return true;}
    let Some(meta)=read_meta(p).await else {return tokio::fs::metadata(p).await.is_ok_and(|m| m.len()==0);};
    if meta.external_body {return true;}
    let Some(entry)=load(dir,key).await else {return false;};
    if write_entry(dir,key,&entry).await.is_err() {return false;}
    read_meta(p).await.is_some_and(|m|m.external_body)
}

/// Convert the original inline entries without eviction. Run only offline.
pub(crate) async fn migrate_legacy(dir: &Path) -> std::io::Result<()> {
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
