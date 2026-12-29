//! Internet Archive Wayback Machine raw `id_` engine, persistent disk cache,
//! CDX snapshot scanner, and one-click local archive importer.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::Url;

use crate::config::{sanitize_era, AppState};
use crate::html_retro::unwrap_single_wayback_url;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedSnapshotMeta {
    pub original_url: String,
    #[serde(default)]
    pub routing_version: u8,
    pub host: String,
    pub requested_era: String,
    pub snapshot_ts: String,
    pub status: u16,
    pub content_type: String,
    pub redirect_location: Option<String>,
    #[serde(default)]
    pub content_disposition: Option<String>,
    pub cached_unix: u64,
}

#[derive(Debug, Clone)]
pub struct WaybackPayload {
    pub meta: CachedSnapshotMeta,
    pub body: Vec<u8>,
    pub from_cache: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CdxRecord {
    pub timestamp: String,
    pub original: String,
    pub mimetype: String,
    pub statuscode: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CacheSummary {
    pub total_files: usize,
    pub total_bytes: u64,
    pub domains: Vec<CachedDomainInfo>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CachedDomainInfo {
    pub domain: String,
    pub era: String,
    pub snapshots: usize,
    pub bytes: u64,
}

/// Fetch a URL from the Wayback Machine (`id_` raw original bytes), reading/writing the local disk cache.
pub async fn fetch_wayback_or_cache(
    state: &AppState,
    target_url: &str,
    era: &str,
) -> Result<Option<WaybackPayload>> {
    crate::cache_dedup::note_activity();
    let parsed = Url::parse(target_url).context("invalid target URL")?;
    let host = parsed.host_str().unwrap_or("unknown").to_ascii_lowercase();
    let clean_era = sanitize_era(era);
    let era_ts = pad_era_timestamp(&clean_era);

    let (body_path, meta_path) = cache_paths(&state.data_dir, &clean_era, &host, target_url);
    let mut legacy = None;
    let cache_ready = state.cache_writes.wait_key(&meta_path).await;
    let (read_meta, read_body) = (meta_path.clone(), body_path.clone());
    if let Some((meta, body)) = if cache_ready { state.cache_writes.read(async move {
        // A missing metadata file short-circuits the body read (one disk hit).
        let meta = serde_json::from_str::<CachedSnapshotMeta>(&tokio::fs::read_to_string(read_meta).await.ok()?).ok()?;
        let body = tokio::fs::read(read_body).await.ok()?;
        Some((meta, body))
    }).await } else { None } {
                let payload=WaybackPayload{meta,body,from_cache:true};
                // Older releases could cache the archive's own error page as a
                // capture. Leave files untouched, but never serve or import it.
                if is_wayback_exclusion(payload.meta.status, &payload.meta.content_type, &payload.body) {
                    tracing::info!("ignoring cached Wayback exclusion response");
                } else {
                    // Legacy asset and deep-page cache entries remain immediately
                    // usable offline. Refresh legacy root pages once online, where
                    // cross-host capture selection most often changed their base.
                    if payload.meta.routing_version >= 2 || parsed.path() != "/" {
                        state.stats.wayback_cache_hits.fetch_add(1, Ordering::Relaxed);
                        return Ok(Some(payload));
                    }
                    // Old entries could contain a different host's page after an
                    // automatically followed redirect. Prefer correcting them online;
                    // keep them available when the archive is unreachable.
                    legacy=Some(payload);
                }
    }
    let base=wayback_origin();
    let result=fetch_replay(&state.wayback_client,&base,target_url,&era_ts,&clean_era).await;
    let payload=match result {
        Ok(Some(p))=>p,
        Ok(None) if legacy.is_none()=>return Ok(None),
        Err(e) if legacy.is_none()=>return Err(e),
        _=>{state.stats.wayback_cache_hits.fetch_add(1,Ordering::Relaxed);return Ok(legacy);}
    };
    state.stats.wayback_fetches.fetch_add(1,Ordering::Relaxed);
    if matches!(payload.meta.status,200|301|302|303|307|308) {
        let _ = state.cache_writes.submit(&meta_path, payload.body.len(), || {
            let (dir, index, payload, body_path, meta_path) = (state.data_dir.clone(), state.search_index.clone(), payload.clone(), body_path.clone(), meta_path.clone());
            async move {
                if let Ok(meta_json) = serde_json::to_string_pretty(&payload.meta) {
                    if crate::cache_dedup::write_body(&dir, &body_path, payload.body).await.is_ok() &&
                        tokio::fs::write(&meta_path, meta_json).await.is_ok() {
                        index.notify(meta_path);
                    }
                }
            }
        });
    }
    Ok(Some(payload))
}

// An explicitly configured loopback-only override lets offline integration tests
// supply a fake Wayback server; the normal endpoint cannot be redirected to an
// arbitrary remote server through this hook.
fn wayback_origin()->String {
    if let Ok(s)=std::env::var("RETROWEB_TEST_WAYBACK_ORIGIN") {
        if let Ok(u)=Url::parse(&s) {
            if u.scheme()=="http" && u.host_str().and_then(|h|h.parse::<std::net::IpAddr>().ok()).is_some_and(|ip|ip.is_loopback()) && u.path()=="/" && u.query().is_none() && u.fragment().is_none() && u.username().is_empty() && u.password().is_none() {
                return u.as_str().trim_end_matches('/').to_string();
            }
        }
    }
    "https://web.archive.org".to_string()
}
fn replay_target(replay:&Url,base:&Url)->Option<Url> {
    if replay.origin()!=base.origin(){return None;}
    let s=replay.as_str();let pos=s.find("/web/")?;let rest=&s[pos+5..];let (_,original)=rest.split_once('/')?;
    Url::parse(original).ok().filter(|u|matches!(u.scheme(),"http"|"https"))
}
fn same_original(a:&Url,b:&Url)->bool {
    a.host_str().map(str::to_ascii_lowercase)==b.host_str().map(str::to_ascii_lowercase)
      && a.port().unwrap_or(80)==b.port().unwrap_or(80) && a.path()==b.path() && a.query()==b.query()
}
// Only treat the exclusion message as an Archive error when its context
// identifies it as such. A normal archived article may quote the same words,
// and a binary download must never be inspected or altered as text.
pub(crate) fn is_wayback_exclusion(_status: u16, content_type: &str, body: &[u8]) -> bool {
    let mime = content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    if !matches!(mime.as_str(), "text/html" | "application/xhtml+xml" | "text/plain") || body.contains(&0) {
        return false;
    }
    // Most captures are not exclusions: avoid allocating a normalized copy.
    if !body.windows(8).any(|part| part.eq_ignore_ascii_case(b"excluded")) {
        return false;
    }
    // Collapse ASCII whitespace and case throughout the complete response: real
    // Wayback error pages can put a very large donation banner before the error.
    let mut normalized = Vec::with_capacity(body.len());
    for &byte in body {
        if byte.is_ascii_whitespace() {
            if normalized.last().is_some_and(|last| *last != b' ') { normalized.push(b' '); }
        } else { normalized.push(byte.to_ascii_lowercase()); }
    }
    let text = String::from_utf8_lossy(&normalized);
    const MESSAGE: &str = "this url has been excluded from the wayback machine";
    if mime == "text/plain" {
        let plain = text.trim().strip_prefix("sorry. ").unwrap_or(text.trim());
        return plain.trim_end_matches('.').trim() == MESSAGE;
    }
    // Require the Wayback title AND the message as the error-text element's
    // content, even for HTTP 403. An archived 403 can quote the message too.
    let title_ok = text.split_once("<title>").and_then(|(_, tail)| tail.split_once("</title>"))
        .is_some_and(|(title, _)| title.trim() == "wayback machine");
    if !title_ok { return false; }
    for part in text.split("<div").skip(1) {
        let Some((tag, content)) = part.split_once('>') else { continue };
        if tag.len() > 512 { continue; }
        let compact: String = tag.chars().filter(|c| !c.is_ascii_whitespace()).collect();
        if !(compact.contains("class=\"error-text\"") || compact.contains("class='error-text'")) { continue; }
        let Some((inner, _)) = content.split_once("</div>") else { continue };
        if inner.trim().trim_end_matches('.').trim() == MESSAGE { return true; }
    }
    false
}

async fn fetch_replay(client:&reqwest::Client,origin:&str,target_url:&str,era_ts:&str,era:&str)->Result<Option<WaybackPayload>> {
    let archive=Url::parse(origin)?;let original=Url::parse(target_url)?;
    let mut next=format!("{origin}/web/{era_ts}id_/{target_url}");
    let mut visited=std::collections::HashSet::new();
    for _ in 0..10 {
        if !visited.insert(next.clone()) {anyhow::bail!("Wayback redirect loop");}
        let resp=client.get(&next).header("User-Agent",concat!("RetroWeb/", env!("CARGO_PKG_VERSION"), " (+self-hosted-retro-archive)")).send().await?;
        let status=resp.status().as_u16();
        if status==404 || status==429 || status>=500 {return Ok(None);}
        let response_url=resp.url().clone();
        let snapshot_ts=extract_ts_from_wayback_url(response_url.as_str()).unwrap_or_else(||era.to_string());
        let location=resp.headers().get(reqwest::header::LOCATION).and_then(|v|v.to_str().ok());
        let mut redirect_location=None;
        if matches!(status,301|302|303|307|308) {
            if let Some(location)=location {
                let archive_loc=response_url.join(location).ok();
                if let Some(ref replay)=archive_loc {
                    if let Some(inner)=replay_target(replay,&archive) {
                        if same_original(&original,&inner) {next=replay.to_string();continue;}
                        redirect_location=Some(inner.to_string());
                    }
                }
                if redirect_location.is_none() {
                    if archive_loc.as_ref().is_some_and(|u|u.origin()==archive.origin()) && (location.starts_with("http://") || location.starts_with("https://") || location.starts_with("//")) {
                        return Ok(None); // Never redirect the client into Wayback's UI.
                    }
                    // Relative original-site redirects must resolve against the
                    // original URL, never against web.archive.org.
                    let clean=unwrap_single_wayback_url(location);
                    if let Ok(dest)=original.join(&clean) {
                        if matches!(dest.scheme(),"http"|"https") && dest.host_str().is_some() && dest.username().is_empty() && dest.password().is_none() {
                            redirect_location=Some(dest.to_string());
                        }
                    }
                }
            }
            if redirect_location.is_none(){return Ok(None);}
        }
        let content_type=resp.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v|v.to_str().ok()).unwrap_or_else(||guess_mime_from_url(target_url)).to_string();
        let content_disposition=resp.headers().get(reqwest::header::CONTENT_DISPOSITION).and_then(|v|v.to_str().ok()).and_then(crate::download_headers::compatible_disposition);
        let body=resp.bytes().await?.to_vec();
        if is_wayback_exclusion(status, &content_type, &body) {
            tracing::info!("Wayback reports the requested URL is excluded; continuing the configured pipeline");
            return Ok(None);
        }
        let meta=CachedSnapshotMeta{original_url:target_url.to_string(),routing_version:2,host:original.host_str().unwrap_or("unknown").to_ascii_lowercase(),requested_era:era.to_string(),snapshot_ts,status,content_type,redirect_location,content_disposition,cached_unix:std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d|d.as_secs()).unwrap_or(0)};
        return Ok(Some(WaybackPayload{meta,body,from_cache:false}));
    }
    anyhow::bail!("Wayback redirect limit exceeded")
}

/// Query the Internet Archive CDX API for historical URLs belonging to `domain` around `era`.
pub async fn scan_cdx_snapshots(
    state: &AppState,
    domain: &str,
    era: &str,
    limit: usize,
) -> Result<Vec<CdxRecord>> {
    let clean_domain = domain
        .trim()
        .trim_start_matches("http://")
        .trim_start_matches("https://")
        .trim_end_matches('/');
    let year: i32 = sanitize_era(era)[..4].parse().unwrap_or(1997);
    let from_y = (year - 1).max(1994);
    let to_y = (year + 1).min(2026);
    let capped = limit.clamp(1, 100);

    let cdx_url = format!(
        "https://web.archive.org/cdx/search/cdx?url={clean_domain}/*&from={from_y}&to={to_y}&collapse=urlkey&filter=statuscode:200&limit={capped}&output=json"
    );

    let resp = state
        .http_client
        .get(&cdx_url)
        .header("User-Agent", concat!("RetroWeb/", env!("CARGO_PKG_VERSION"), " (+self-hosted-retro-archive)"))
        .send()
        .await?;

    if !resp.status().is_success() {
        anyhow::bail!("Wayback CDX API returned HTTP {}", resp.status());
    }

    let rows: Vec<Vec<String>> = resp.json().await.unwrap_or_default();
    let mut out = Vec::new();
    for (idx, row) in rows.into_iter().enumerate() {
        if idx == 0 && row.first().map(|s| s.as_str()) == Some("urlkey") {
            continue;
        }
        if row.len() >= 5 {
            out.push(CdxRecord {
                timestamp: row[1].clone(),
                original: row[2].clone(),
                mimetype: row[3].clone(),
                statuscode: row[4].clone(),
            });
        }
    }
    Ok(out)
}

/// Import historical pages & assets for `domain` from Wayback directly into editable `data/sites/<domain>/`.
pub async fn import_domain_from_wayback(
    state: &AppState,
    domain: &str,
    era: &str,
    max_pages: usize,
) -> Result<Vec<String>> {
    let clean_domain = sanitize_domain_dir(domain);
    if clean_domain.is_empty() {
        anyhow::bail!("invalid domain name");
    }

    let capped = max_pages.clamp(1, 50);
    let mut urls_to_fetch = vec![format!("http://{clean_domain}/")];

    if capped > 1 {
        if let Ok(records) = scan_cdx_snapshots(state, &clean_domain, era, capped).await {
            for rec in records {
                let u = normalize_archived_origin_url(&rec.original);
                if !urls_to_fetch.contains(&u) && urls_to_fetch.len() < capped {
                    urls_to_fetch.push(u);
                }
            }
        }
    }

    let site_root = state.data_dir.join("sites").join(&clean_domain);
    tokio::fs::create_dir_all(&site_root).await?;

    let mut saved_files = Vec::new();
    for u in urls_to_fetch {
        let Ok(Some(payload)) = fetch_wayback_or_cache(state, &u, era).await else {
            continue;
        };
        if payload.meta.status != 200 || payload.body.is_empty() {
            continue;
        }
        let Some(rel_path) = url_to_local_site_path(&u, &payload.meta.content_type) else {
            continue;
        };
        let dest = site_root.join(&rel_path);
        if let Some(parent) = dest.parent() {
            let _ = tokio::fs::create_dir_all(parent).await;
        }
        let bytes = if payload
            .meta
            .content_type
            .to_ascii_lowercase()
            .contains("html")
        {
            let s = String::from_utf8_lossy(&payload.body);
            crate::html_retro::strip_wayback_artifacts(&s).into_bytes()
        } else {
            payload.body
        };
        if tokio::fs::write(&dest, bytes).await.is_ok() {
            state.search_index.notify(dest);
            saved_files.push(rel_path.to_string_lossy().replace('\\', "/"));
        }
    }

    Ok(saved_files)
}

/// Promote all already-cached Wayback snapshots for `domain` into editable files under `data/sites/<domain>/`.
pub async fn fork_cached_domain_to_local(state: &AppState, domain: &str) -> Result<Vec<String>> {
    let clean_domain = sanitize_domain_dir(domain);
    let wb_root = state.data_dir.join("cache").join("wayback");
    let site_root = state.data_dir.join("sites").join(&clean_domain);
    let mut forked = Vec::new();

    let Ok(mut eras) = tokio::fs::read_dir(&wb_root).await else {
        return Ok(forked);
    };

    while let Ok(Some(era_ent)) = eras.next_entry().await {
        let host_dir = era_ent.path().join(&clean_domain);
        let Ok(mut files) = tokio::fs::read_dir(&host_dir).await else {
            continue;
        };
        while let Ok(Some(f)) = files.next_entry().await {
            let path = f.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Ok(meta_raw) = tokio::fs::read_to_string(&path).await else {
                continue;
            };
            let Ok(meta) = serde_json::from_str::<CachedSnapshotMeta>(&meta_raw) else {
                continue;
            };
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
            let body_key = stem.strip_suffix(".meta").unwrap_or(stem);
            let body_path = host_dir.join(format!("{body_key}.body"));
            let Ok(body) = tokio::fs::read(&body_path).await else {
                continue;
            };
            if is_wayback_exclusion(meta.status, &meta.content_type, &body) { continue; }
            let Some(rel) = url_to_local_site_path(&meta.original_url, &meta.content_type) else {
                continue;
            };
            let dest = site_root.join(&rel);
            if let Some(p) = dest.parent() {
                let _ = tokio::fs::create_dir_all(p).await;
            }
            let data = if meta.content_type.to_ascii_lowercase().contains("html") {
                crate::html_retro::strip_wayback_artifacts(&String::from_utf8_lossy(&body))
                    .into_bytes()
            } else {
                body
            };
            if tokio::fs::write(&dest, data).await.is_ok() {
                state.search_index.notify(dest);
                forked.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }

    Ok(forked)
}

pub async fn summarize_cache(data_dir: &Path) -> CacheSummary {
    let wb_root = data_dir.join("cache").join("wayback");
    let mut total_files = 0usize;
    let mut total_bytes = 0u64;
    let mut domains = Vec::new();

    if let Ok(mut eras) = tokio::fs::read_dir(&wb_root).await {
        while let Ok(Some(era_entry)) = eras.next_entry().await {
            let era_name = era_entry.file_name().to_string_lossy().into_owned();
            if let Ok(mut hosts) = tokio::fs::read_dir(era_entry.path()).await {
                while let Ok(Some(host_entry)) = hosts.next_entry().await {
                    let domain = host_entry.file_name().to_string_lossy().into_owned();
                    let mut snaps = 0usize;
                    let mut d_bytes = 0u64;
                    if let Ok(mut entries) = tokio::fs::read_dir(host_entry.path()).await {
                        while let Ok(Some(f)) = entries.next_entry().await {
                            let p = f.path();
                            if p.extension().and_then(|e| e.to_str()) == Some("body") {
                                if let Ok(md) = f.metadata().await {
                                    snaps += 1;
                                    d_bytes += md.len();
                                }
                            }
                        }
                    }
                    if snaps > 0 {
                        total_files += snaps;
                        total_bytes += d_bytes;
                        domains.push(CachedDomainInfo {
                            domain,
                            era: era_name.clone(),
                            snapshots: snaps,
                            bytes: d_bytes,
                        });
                    }
                }
            }
        }
    }

    domains.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    CacheSummary {
        total_files,
        total_bytes,
        domains,
    }
}

// Studio's periodic totals are independent of the explicit CLI inventory.
// A persistent per-host checkpoint prevents a status poll from scanning tens
// of thousands of cached bodies on an SMB share just to count them again.
fn summary_dir_stamp(path:&Path)->Option<String> {
    let meta=std::fs::symlink_metadata(path).ok()?;
    if !meta.is_dir() || meta.file_type().is_symlink(){return None;}
    Some(meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos().to_string())
}
fn summary_index(data_dir:&Path)->Option<rusqlite::Connection> {
    let db=rusqlite::Connection::open(data_dir.join("cache/.wayback-summary.sqlite3")).ok()?;
    db.busy_timeout(std::time::Duration::from_secs(2)).ok()?;
    db.execute_batch("PRAGMA journal_mode=DELETE; PRAGMA synchronous=NORMAL; PRAGMA cache_size=-4096; PRAGMA cache_spill=OFF;
        CREATE TABLE IF NOT EXISTS hosts(era TEXT NOT NULL, host TEXT NOT NULL, stamp TEXT NOT NULL, snapshots INTEGER NOT NULL, bytes INTEGER NOT NULL, PRIMARY KEY(era,host));").ok()?;
    Some(db)
}
fn cached_host_summary(db:&rusqlite::Connection,era:&str,host:&str,stamp:&str)->Option<(usize,u64)> {
    db.prepare_cached("SELECT snapshots,bytes FROM hosts WHERE era=?1 AND host=?2 AND stamp=?3").ok()?
        .query_row(rusqlite::params![era,host,stamp],|row|Ok((row.get(0)?,row.get(1)?))).ok()
}
fn count_host_summary(path:&Path)->Option<(usize,u64)> {
    let mut files=0usize;let mut bytes=0u64;
    let mut entries=std::fs::read_dir(path).ok()?;
    // Read one bounded batch at a time; even a 50k-file domain cannot flood
    // the share, and live cache traffic always gets priority between batches.
    loop {
        std::thread::sleep(std::time::Duration::from_millis(25));
        while !crate::cache_dedup::idle(){std::thread::sleep(std::time::Duration::from_millis(100));}
        for _ in 0..32 {
            let Some(entry)=entries.next() else {return Some((files,bytes));};
            let entry=entry.ok()?;
            if entry.path().extension().and_then(|v|v.to_str())==Some("body") {
                let m=entry.metadata().ok()?;
                if m.is_file(){files+=1;bytes=bytes.saturating_add(m.len());}
            }
        }
    }
}
// Host summaries are computed before taking the SQLite writer lock.
// Repeated directory counts are published together, not one fsync per host.
type HostSummaryRow=(String,String,String,usize,u64);
fn flush_host_summaries(db:&rusqlite::Connection,root:&Path,pending:&mut Vec<HostSummaryRow>)->rusqlite::Result<()>{
    if pending.is_empty(){return Ok(())}
    pending.retain(|(era,host,stamp,_,_)|crate::cache_dedup::checkpoint_safe(stamp)&&summary_dir_stamp(&root.join(era).join(host)).as_deref()==Some(stamp));
    if pending.is_empty(){return Ok(())}
    let tx=db.unchecked_transaction()?;
    {
        let mut q=tx.prepare_cached("INSERT INTO hosts(era,host,stamp,snapshots,bytes) VALUES(?1,?2,?3,?4,?5) ON CONFLICT(era,host) DO UPDATE SET stamp=excluded.stamp,snapshots=excluded.snapshots,bytes=excluded.bytes")?;
        for (era,host,stamp,files,bytes) in pending.iter(){q.execute(rusqlite::params![era,host,stamp,files,bytes])?;}
    }
    tx.commit()?;
    pending.clear();
    Ok(())
}
fn summarize_cache_checkpointed(data_dir:&Path)->CacheSummary {
    let mut summary=CacheSummary{total_files:0,total_bytes:0,domains:Vec::new()};
    let root=data_dir.join("cache/wayback");
    let db=summary_index(data_dir);
    let mut pending=Vec::<HostSummaryRow>::new();
    let mut last_flush=std::time::Instant::now();
    let mut save_failed=false;
    if let Ok(eras)=std::fs::read_dir(&root) {
        for era in eras.flatten() {
            let era_name=era.file_name().to_string_lossy().into_owned();
            if !era.file_type().is_ok_and(|t|t.is_dir()){continue;}
            let Ok(hosts)=std::fs::read_dir(era.path()) else {continue;};
            for host in hosts.flatten() {
                let domain=host.file_name().to_string_lossy().into_owned();
                let path=host.path();
                // A short yield between hosts keeps even large directory
                // inventories from crowding out the live writers.
                while !crate::cache_dedup::idle(){std::thread::sleep(std::time::Duration::from_millis(100));}
                let Some(stamp)=summary_dir_stamp(&path) else {continue;};
                let result=db.as_ref().and_then(|db|cached_host_summary(db,&era_name,&domain,&stamp));
                let (snapshots,bytes)=if let Some(result)=result {result} else {
                    let Some(result)=count_host_summary(&path) else {continue;};
                    if summary_dir_stamp(&path).as_deref()==Some(&stamp) {
                        if let Some(db)=&db {
                            if !save_failed {
                                pending.push((era_name.clone(),domain.clone(),stamp,result.0,result.1));
                                if pending.len()>=64 || last_flush.elapsed()>=std::time::Duration::from_secs(5){
                                    if let Err(e)=flush_host_summaries(db,&root,&mut pending){
                                        tracing::debug!("Wayback summary writeback failed: {e}");
                                        // Do not hammer an unavailable share or grow the batch.
                                        save_failed=true;pending.clear();
                                    }
                                    last_flush=std::time::Instant::now();
                                }
                            }
                        }
                    }
                    result
                };
                if snapshots>0 {
                    summary.total_files+=snapshots;summary.total_bytes=summary.total_bytes.saturating_add(bytes);
                    summary.domains.push(CachedDomainInfo{domain,era:era_name.clone(),snapshots,bytes});
                }
            }
        }
    }
    if let Some(db)=&db {if !save_failed {let _=flush_host_summaries(db,&root,&mut pending);}}
    summary.domains.sort_by(|a,b|b.bytes.cmp(&a.bytes));summary
}
pub(crate) async fn summarize_cache_for_status(data_dir:&Path)->CacheSummary {
    let dir=data_dir.to_owned();
    tokio::task::spawn_blocking(move||summarize_cache_checkpointed(&dir)).await.unwrap_or(CacheSummary{total_files:0,total_bytes:0,domains:Vec::new()})
}

pub async fn clear_wayback_cache(data_dir: &Path) -> Result<()> {
    crate::cache_dedup::clear_wayback(data_dir).await?;
    Ok(())
}

pub fn sanitize_domain_dir(raw: &str) -> String {
    let trimmed = raw
        .trim()
        .to_ascii_lowercase()
        .trim_start_matches("http://")
        .trim_start_matches("https://")
        .split('/')
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("")
        .to_string();
    trimmed
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-')
        .collect::<String>()
        .trim_matches('.')
        .to_string()
}

pub fn url_to_local_site_path(raw_url: &str, content_type: &str) -> Option<PathBuf> {
    let parsed = Url::parse(raw_url).ok()?;
    let raw_path = parsed.path().trim_start_matches('/');
    let mut parts: Vec<String> = Vec::new();

    for seg in raw_path.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            continue;
        }
        let clean: String = seg
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        if !clean.is_empty() {
            parts.push(clean);
        }
    }

    let is_html = content_type.to_ascii_lowercase().contains("html");
    if parts.is_empty() || raw_url.ends_with('/') {
        parts.push("index.html".to_string());
    } else if let Some(last) = parts.last_mut() {
        if !last.contains('.') && is_html {
            *last = format!("{last}.html");
        }
    }

    let mut rel = PathBuf::new();
    for p in parts {
        rel.push(p);
    }
    Some(rel)
}

fn normalize_archived_origin_url(raw: &str) -> String {
    if let Ok(mut u) = Url::parse(raw) {
        if u.port() == Some(80) {
            let _ = u.set_port(None);
        }
        if u.scheme() == "https" {
            let _ = u.set_scheme("http");
        }
        return u.to_string();
    }
    raw.to_string()
}

fn pad_era_timestamp(era: &str) -> String {
    let mut s = sanitize_era(era);
    // Default mid-year June 15 when only a 4-digit year is given (avoids Jan 1 holiday splash pages)
    if s.len() == 4 {
        s.push_str("0615120000");
    } else {
        while s.len() < 14 {
            s.push('0');
        }
    }
    s
}

fn extract_ts_from_wayback_url(url: &str) -> Option<String> {
    let idx = url.find("/web/")?;
    let rest = &url[idx + 5..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.len() >= 8 {
        Some(format!(
            "{}-{}-{}",
            &digits[0..4],
            &digits[4..6],
            &digits[6..8]
        ))
    } else if digits.len() >= 4 {
        Some(digits)
    } else {
        None
    }
}

fn cache_paths(data_dir: &Path, era: &str, host: &str, url: &str) -> (PathBuf, PathBuf) {
    let mut hasher = Sha256::new();
    hasher.update(url.as_bytes());
    let hex_key = hex::encode(hasher.finalize());
    let dir = data_dir
        .join("cache")
        .join("wayback")
        .join(era)
        .join(sanitize_domain_dir(host));
    (
        dir.join(format!("{hex_key}.body")),
        dir.join(format!("{hex_key}.meta.json")),
    )
}

pub fn guess_mime_from_url(url_or_path: &str) -> &'static str {
    let clean = url_or_path.split(['?', '#']).next().unwrap_or(url_or_path).to_ascii_lowercase();
    let path = Url::parse(&clean).ok()
        .filter(|u| matches!(u.scheme(), "http" | "https"))
        .map(|u| u.path().to_string()).unwrap_or_else(|| clean.clone());
    let name = path.rsplit(['/', '\\']).next().unwrap_or("");
    let ext = name.rsplit_once('.').map(|(_, ext)| ext);
    match ext {
        Some("html" | "htm" | "shtml" | "shtm" | "xhtml" | "php" | "php3" | "php4" | "asp" | "aspx" | "jsp" | "cgi" | "pl") | None => "text/html",
        Some("gif") => "image/gif",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        Some("bmp") => "image/bmp",
        Some("ico") => "image/x-icon",
        Some("svg") => "image/svg+xml",
        Some("css") => "text/css",
        Some("js") => "application/javascript",
        Some("txt" | "diz" | "nfo") => "text/plain",
        Some("mid" | "midi") => "audio/midi",
        Some("wav") => "audio/wav",
        Some("mp3") => "audio/mpeg",
        Some("zip") => "application/zip",
        Some("cab") => "application/vnd.ms-cab-compressed",
        Some("jar") => "application/java-archive",
        Some("class") => "application/java-vm",
        Some("swf") => "application/x-shockwave-flash",
        Some("pdf") => "application/pdf",
        // Unknown extensions must not go through an HTML text transformation.
        _ => "application/octet-stream",
    }
}
