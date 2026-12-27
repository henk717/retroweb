//! Upstream Real ProtoWeb Proxy Client (`wayback.protoweb.org:7851`).
//!
//! Used by the `real_protoweb` stage in the configurable proxy pipeline:
//! `local_cache -> real_protoweb -> archive_org -> browservice -> raw_live`.
//! Automatically detects ProtoWeb's "Host Not Found" / "Page Not Found" / unarchived responses
//! so missing sites seamlessly fall through to `archive.org`!

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::http_wire::ParsedRequest;
use crate::html_retro::LinkMode;

#[derive(Debug, Clone)]
pub struct ProtoWebHit {
    pub status: u16,
    pub content_type: String,
    pub redirect_location: Option<String>,
    pub content_disposition: Option<String>,
    /// End-to-end response headers; repeated Set-Cookie fields must stay separate.
    pub forward_headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

#[derive(Debug)]
pub enum ProtoWebResult { Hit(ProtoWebHit), HostMissing, Unavailable }

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ProtoWebCacheMeta {
    original_url: String,
    user_agent: String,
    status: u16,
    content_type: String,
    redirect_location: Option<String>,
    #[serde(default)]
    content_disposition: Option<String>,
    #[serde(default)]
    forward_headers: Vec<(String, String)>,
    // File modification times can have only one-second resolution in APE.
    #[serde(default)]
    saved_at_unix_nanos: u64,
    #[serde(default)]
    search_public: bool,
    // Older cache files lack this field; retain compatibility with them.
    #[serde(default)]
    body_sha256: Option<String>,
}

const PROTOWEB_RESPONSE_MAX_BYTES: usize = 128 * 1024 * 1024;
pub(crate) const PROTOWEB_CACHE_MAX_BYTES: usize = 16 * 1024 * 1024;

pub(crate) fn cache_paths(data_dir: &Path, full_url: &str, user_agent: Option<&str>) -> (PathBuf, PathBuf) {
    let ua = user_agent
        .filter(|ua| !ua.trim().is_empty())
        .unwrap_or("Mozilla/4.08 [en] (Win98; I)");
    let key = format!("{full_url}\n{ua}");
    let digest = Sha256::digest(key.as_bytes());
    let name = digest
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let host = url::Url::parse(full_url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_string))
        .unwrap_or_else(|| "unknown".to_string());
    let dir = data_dir
        .join("cache")
        .join("protoweb")
        .join(crate::wayback::sanitize_domain_dir(&host));
    (
        dir.join(format!("{name}.body")),
        dir.join(format!("{name}.meta.json")),
    )
}

/// Load a previous successful ProtoWeb response. Call only after attempting the
/// live upstream so cached content never masks a changed/live page.
pub async fn load_protoweb_cache(
    data_dir: &Path,
    full_url: &str,
    user_agent: Option<&str>,
) -> Option<ProtoWebHit> {
    load_cache_variant(data_dir, full_url, user_agent, false).await
}

pub(crate) async fn load_public_protoweb_cache(data_dir: &Path, url: &str, ua: &str) -> Option<ProtoWebHit> {
    load_cache_variant(data_dir, url, Some(ua), true).await
}

fn public_variant(meta: &ProtoWebCacheMeta) -> bool {
    meta.search_public && !meta.original_url.contains('?') &&
        url::Url::parse(&meta.original_url).ok().is_some_and(|u|
            matches!(u.scheme(), "http" | "https") && u.username().is_empty() && u.password().is_none()) &&
        !meta.forward_headers.iter().any(|(k,v)|
            k.eq_ignore_ascii_case("set-cookie") || k.eq_ignore_ascii_case("www-authenticate") ||
            (k.eq_ignore_ascii_case("cache-control") && (has_cache_directive(v,"private") || has_cache_directive(v,"no-store"))) ||
            (k.eq_ignore_ascii_case("vary") && v.split(',').any(|f| !f.trim().eq_ignore_ascii_case("accept-encoding"))))
}

/// Read only small, public metadata, never a body, for the background URL index.
pub(crate) fn public_variant_info(data_dir: &Path, path: &Path, raw: &[u8]) -> Option<(String, String, i64)> {
    let meta: ProtoWebCacheMeta = serde_json::from_slice(raw).ok()?;
    if !public_variant(&meta) || cache_paths(data_dir, &meta.original_url, Some(&meta.user_agent)).1 != path {
        return None;
    }
    Some((meta.original_url, meta.user_agent, meta.saved_at_unix_nanos.min(i64::MAX as u64) as i64))
}

async fn load_cache_variant(data_dir: &Path, full_url: &str, user_agent: Option<&str>, require_public: bool) -> Option<ProtoWebHit> {
    crate::cache_dedup::note_activity();
    let (body_path, meta_path) = cache_paths(data_dir, full_url, user_agent);
    let meta_raw = tokio::fs::read_to_string(meta_path).await.ok()?;
    let meta: ProtoWebCacheMeta = serde_json::from_str(&meta_raw).ok()?;
    let ua = user_agent
        .filter(|ua| !ua.trim().is_empty())
        .unwrap_or("Mozilla/4.08 [en] (Win98; I)");
    if meta.original_url != full_url || meta.user_agent != ua || (require_public && !public_variant(&meta)) ||
        !(200..400).contains(&meta.status) || matches!(meta.status,206|304) {
        return None;
    }
    // Redirects are synthesized from their saved Location, not their entity.
    // Older entries may have an empty/missing body; no content is fabricated.
    let redirect = matches!(meta.status,301|302|303|307|308) &&
        meta.redirect_location.as_deref().is_some_and(|loc| !loc.trim().is_empty() && valid_header_value(loc));
    let body = if redirect { Vec::new() } else {
        if meta.forward_headers.iter().any(|(k,v)| k.eq_ignore_ascii_case("content-encoding") && !v.trim().eq_ignore_ascii_case("identity")) { return None; }
        let body = tokio::fs::read(body_path).await.ok()?;
        if body.len() > PROTOWEB_CACHE_MAX_BYTES || !cache_body_matches(&meta, &body) { return None; }
        body
    };
    Some(ProtoWebHit {
        status: meta.status,
        content_type: meta.content_type,
        redirect_location: meta.redirect_location,
        content_disposition: meta.content_disposition,
        forward_headers: meta.forward_headers.into_iter().filter(|(k, v)| cache_safe_header(k, v)).collect(),
        body,
    })
}

/// Only CAB paths are eligible for best-effort recovery across query strings.
/// Keep scheme, authority, path and browser identity exact; query parameters may
/// carry versions, so the caller must use this only after the live fetch fails.
pub fn is_cab_url(full_url: &str) -> bool {
    url::Url::parse(full_url).ok().map(|u| {
        matches!(u.scheme(), "http" | "https") && u.host_str().is_some() &&
        u.path().to_ascii_lowercase().ends_with(".cab")
    }).unwrap_or(false)
}

pub async fn load_stale_cab(data_dir: &Path, full_url: &str, user_agent: Option<&str>) -> Option<ProtoWebHit> {
    if !is_cab_url(full_url) { return None; }
    let wanted = url::Url::parse(full_url).ok()?;
    let ua = user_agent.filter(|ua| !ua.trim().is_empty()).unwrap_or("Mozilla/4.08 [en] (Win98; I)");
    let (target, _) = cache_paths(data_dir, full_url, user_agent);
    let mut entries = tokio::fs::read_dir(target.parent()?).await.ok()?;
    let mut candidates = Vec::new();
    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();
        if !path.file_name().and_then(|s| s.to_str()).map(|s| s.ends_with(".meta.json")).unwrap_or(false) { continue; }
        let Ok(raw) = tokio::fs::read(&path).await else { continue; };
        let Ok(meta) = serde_json::from_slice::<ProtoWebCacheMeta>(&raw) else { continue; };
        let Ok(url) = url::Url::parse(&meta.original_url) else { continue; };
        if meta.user_agent != ua || meta.status != 200 || url.scheme() != wanted.scheme() ||
            url.host_str() != wanted.host_str() || url.port_or_known_default() != wanted.port_or_known_default() ||
            url.path() != wanted.path() || url.username() != wanted.username() || url.password() != wanted.password() ||
            meta.forward_headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("content-encoding")) { continue; }
        // Reconstruct the hashed body path; do not trust filenames or arbitrary
        // paths from metadata. Check the metadata really is in its proper slot.
        let (body_path, meta_path) = cache_paths(data_dir, &meta.original_url, Some(ua));
        if meta_path != path { continue; }
        let Ok(info) = entry.metadata().await else { continue; };
        let modified = info.modified().ok().and_then(|v| v.duration_since(std::time::SystemTime::UNIX_EPOCH).ok())
            .map(|v| v.as_nanos()).unwrap_or(0);
        let saved_at = if meta.saved_at_unix_nanos != 0 { meta.saved_at_unix_nanos as u128 } else { modified };
        candidates.push((saved_at, meta.original_url == full_url, body_path, meta));
    }
    // Prefer an exact URL; otherwise use the newest valid saved representation.
    candidates.sort_by(|a,b| b.1.cmp(&a.1).then_with(|| b.0.cmp(&a.0)).then_with(|| a.2.cmp(&b.2)));
    for (_, _, body_path, meta) in candidates {
        let Ok(body) = tokio::fs::read(body_path).await else { continue; };
        if body.len() < 36 || body.len() > PROTOWEB_CACHE_MAX_BYTES || &body[..4] != b"MSCF" || !cache_body_matches(&meta, &body) { continue; }
        let cabinet_size = u32::from_le_bytes([body[8],body[9],body[10],body[11]]) as usize;
        if cabinet_size < 36 || cabinet_size > body.len() { continue; }
        return Some(ProtoWebHit {
            status: 200, content_type: meta.content_type, redirect_location: None,
            content_disposition: meta.content_disposition,
            forward_headers: meta.forward_headers.into_iter().filter(|(k,v)| cache_safe_header(k,v)).collect(), body,
        });
    }
    None
}

fn cache_body_matches(meta: &ProtoWebCacheMeta, body: &[u8]) -> bool {
    meta.body_sha256.as_ref().is_none_or(|digest| *digest == hex::encode(Sha256::digest(body)))
}

// Normalize only the saved copy, never the successful live response. The key
// already includes the exact UA, and identity works for both legacy clients
// and web-portal HTML rewriting. Retain the old cache size limit after decode.
fn cache_representation(hit: &ProtoWebHit) -> Option<(Vec<u8>, Vec<(String, String)>)> {
    let encodings: Vec<_> = hit.forward_headers.iter()
        .filter(|(k, _)| k.eq_ignore_ascii_case("content-encoding"))
        .flat_map(|(_, v)| v.split(',').map(str::trim))
        .filter(|v| !v.eq_ignore_ascii_case("identity"))
        .collect();
    if encodings.len() > 1 { return None; }
    let body = if let Some(encoding) = encodings.first() {
        let mut out = Vec::new();
        let limit = PROTOWEB_CACHE_MAX_BYTES as u64 + 1;
        if encoding.eq_ignore_ascii_case("gzip") || encoding.eq_ignore_ascii_case("x-gzip") {
            flate2::read::MultiGzDecoder::new(hit.body.as_slice()).take(limit).read_to_end(&mut out).ok()?;
        } else if encoding.eq_ignore_ascii_case("deflate") {
            // HTTP deflate denotes a zlib-wrapped stream. Some older servers
            // use raw deflate; support it without accepting partial bodies.
            if flate2::read::ZlibDecoder::new(hit.body.as_slice()).take(limit).read_to_end(&mut out).is_err() {
                out.clear();
                flate2::read::DeflateDecoder::new(hit.body.as_slice()).take(limit).read_to_end(&mut out).ok()?;
            }
        } else { return None; }
        out
    } else {
        hit.body.clone()
    };
    if body.len() > PROTOWEB_CACHE_MAX_BYTES { return None; }
    // An encoded representation's validators and byte offsets do not apply
    // to the decoded bytes. Keep Last-Modified, which describes the resource.
    let headers = hit.forward_headers.iter().filter(|(k, v)| {
        cache_safe_header(k, v) && (encodings.is_empty() ||
            !["content-encoding", "etag", "accept-ranges"].iter().any(|name| k.eq_ignore_ascii_case(name)))
    }).cloned().collect();
    Some((body, headers))
}

/// Remove a previously public entry when an anonymous, complete live reply
/// explicitly becomes private or non-storable. Never call for session requests.
pub(crate) async fn remove_protoweb_cache(data_dir: &Path, full_url: &str, user_agent: Option<&str>) {
    let (body, meta) = cache_paths(data_dir, full_url, user_agent);
    let _ = tokio::fs::remove_file(meta).await;
    crate::cache_dedup::remove_body(data_dir, &body).await;
}

/// Persist a successful live ProtoWeb reply for use only when ProtoWeb is unreachable.
pub async fn store_protoweb_cache(
    data_dir: &Path,
    full_url: &str,
    user_agent: Option<&str>,
    hit: &ProtoWebHit,
    search_public_request: bool,
) -> Result<()> {
    if !(200..400).contains(&hit.status) || hit.status == 206 || hit.status == 304 {
        return Ok(());
    }
    if !response_cache_safe(hit) {
        remove_protoweb_cache(data_dir, full_url, user_agent).await;
        return Ok(());
    }
    if hit.body.len() > PROTOWEB_CACHE_MAX_BYTES { return Ok(()); }
    let Some((body, headers)) = cache_representation(hit) else { return Ok(()); };
    let ua = user_agent
        .filter(|ua| !ua.trim().is_empty())
        .unwrap_or("Mozilla/4.08 [en] (Win98; I)");
    let (body_path, meta_path) = cache_paths(data_dir, full_url, user_agent);
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let meta = ProtoWebCacheMeta {
        original_url: full_url.to_string(),
        user_agent: ua.to_string(),
        status: hit.status,
        content_type: hit.content_type.clone(),
        redirect_location: hit.redirect_location.clone(),
        content_disposition: hit.content_disposition.clone(),
        forward_headers: headers,
        saved_at_unix_nanos: u64::try_from(nonce).unwrap_or(u64::MAX),
        search_public: search_public_request && !full_url.contains('?') && !hit.forward_headers.iter().any(|(k,v)| k.eq_ignore_ascii_case("www-authenticate") || (k.eq_ignore_ascii_case("x-robots-tag") && v.to_ascii_lowercase().contains("noindex"))),
        body_sha256: Some(hex::encode(Sha256::digest(&body))),
    };
    let meta_tmp = crate::cache_dedup::stage_cache_file(&meta_path,serde_json::to_vec(&meta)?).await.context("stage ProtoWeb metadata")?;
    if let Err(e) = crate::cache_dedup::write_body(data_dir, &body_path, body).await {
        let _ = tokio::fs::remove_file(&meta_tmp).await;
        return Err(e).context("store ProtoWeb body");
    }
    crate::cache_dedup::publish_cache_file(meta_tmp, &meta_path).await.context("publish ProtoWeb metadata")?;
    Ok(())
}

fn valid_header_value(value: &str) -> bool {
    value.len() <= 8192 && !value.chars().any(|c| c.is_control() && c != '\t')
}

// An unencoded representation is acceptable by default even when gzip is
// advertised, unless identity or the wildcard is explicitly disabled.
fn accepts_identity(value: &str) -> bool {
    let mut identity = None;
    let mut wildcard = None;
    for item in value.split(',') {
        let mut parts = item.trim().split(';');
        let name = parts.next().unwrap_or("").trim();
        let mut q = 1.0f32;
        for param in parts {
            if let Some((k,v)) = param.trim().split_once('=') {
                if k.trim().eq_ignore_ascii_case("q") { q = v.trim().parse().unwrap_or(0.0); }
            }
        }
        if name.eq_ignore_ascii_case("identity") { identity=Some(q>0.0); }
        if name=="*" { wildcard=Some(q>0.0); }
    }
    identity.or(wildcard).unwrap_or(true)
}

fn has_cache_directive(value: &str, directive: &str) -> bool {
    value.split(',').any(|part| part.trim().split('=').next().unwrap_or("").trim().eq_ignore_ascii_case(directive))
}

/// The cache contains only anonymous complete representations. Refresh and
/// ordinary conditional GETs may use them as a last resort after live fails;
/// do not claim a stale copy was revalidated. Range and strong preconditions
/// are deliberately excluded rather than fabricating a partial response.
pub fn request_cache_read_safe(req: &ParsedRequest) -> bool {
    (req.method.eq_ignore_ascii_case("GET") || req.method.eq_ignore_ascii_case("HEAD")) &&
        req.header("accept-encoding").map(accepts_identity).unwrap_or(true) &&
        !["authorization", "range", "if-range", "if-match", "if-unmodified-since"]
            .iter().any(|k| req.header(k).is_some()) &&
        !["cache-control", "pragma"].iter().filter_map(|k| req.header(k))
            .any(|v| has_cache_directive(v, "no-store"))
}

/// A cookie-bearing forward-proxy request might return private content even
/// when no response header says so. Never store it. Portal-origin cookies are
/// stripped before contacting ProtoWeb, so they cannot affect the response.
/// Offline only, a cookie-bearing browser can read a previously anonymous
/// copy; no personal/session-specific response is ever saved or replayed.
pub fn request_cache_write_safe(req: &ParsedRequest, mode: LinkMode) -> bool {
    request_cache_read_safe(req) &&
        (mode == LinkMode::WebPortal || req.header("cookie").is_none())
}

fn cache_safe_header(name: &str, value: &str) -> bool {
    valid_header_value(value) && matches!(name.to_ascii_lowercase().as_str(),
        "content-encoding" | "content-language" | "cache-control" | "expires" | "last-modified" | "etag" | "accept-ranges" | "x-ua-compatible" | "x-robots-tag" | "vary")
}

pub(crate) fn response_cache_safe(hit: &ProtoWebHit) -> bool {
    !hit.forward_headers.iter().any(|(k,v)| {
        k.eq_ignore_ascii_case("set-cookie") || k.eq_ignore_ascii_case("www-authenticate") ||
        // Identity normalization covers Accept-Encoding; exact UA is already
        // part of the cache key. Other Vary fields may change the content.
        (k.eq_ignore_ascii_case("vary") && v.split(',').any(|field| {
            let field = field.trim();
            !field.eq_ignore_ascii_case("accept-encoding") && !field.eq_ignore_ascii_case("user-agent")
        })) ||
        (k.eq_ignore_ascii_case("cache-control") &&
            (has_cache_directive(v, "private") || has_cache_directive(v, "no-store")))
    })
}

fn is_forward_header(name: &str) -> bool {
    matches!(name, "set-cookie" | "content-encoding" | "content-language" | "content-range" |
        "accept-ranges" | "cache-control" | "expires" | "last-modified" | "etag" | "vary" |
        "www-authenticate" | "retry-after" | "x-ua-compatible" | "x-robots-tag")
}

fn decode_chunked(mut data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let nl = data.iter().position(|b| *b == b'\n')?;
        let line = std::str::from_utf8(&data[..nl]).ok()?.trim();
        let size = usize::from_str_radix(line.split(';').next()?.trim(), 16).ok()?;
        data = &data[nl+1..];
        if size == 0 {
            // Require at least a terminating empty line or complete trailer block.
            return if data.starts_with(b"\r\n") || data.starts_with(b"\n") || split_http_response(data).is_some() { Some(out) } else { None };
        }
        if size > PROTOWEB_RESPONSE_MAX_BYTES.saturating_sub(out.len()) || data.len() < size { return None; }
        out.extend_from_slice(&data[..size]); data = &data[size..];
        if data.starts_with(b"\r\n") { data = &data[2..]; }
        else if data.starts_with(b"\n") { data = &data[1..]; }
        else { return None; }
    }
}

/// Query ProtoWeb using the incoming method and end-to-end request headers.
/// HEAD intentionally fetches GET as before so our wire layer can report its size.
pub async fn fetch_from_real_protoweb(
    proxy_addr: &str,
    full_url: &str,
    host: &str,
    req: &ParsedRequest,
    link_mode: LinkMode,
    timeout_secs: u64,
) -> Result<ProtoWebResult> {
    let addr = proxy_addr.trim();
    if addr.is_empty() { return Ok(ProtoWebResult::Unavailable); }
    let timeout_dur = Duration::from_secs(timeout_secs.clamp(2, 20));
    let Ok(Ok(mut stream)) = tokio::time::timeout(timeout_dur, TcpStream::connect(addr)).await else { return Ok(ProtoWebResult::Unavailable); };
    let _ = stream.set_nodelay(true);
    let method = if req.method.eq_ignore_ascii_case("POST") { "POST" } else { "GET" };
    let mut request = format!("{method} {full_url} HTTP/1.0\r\nHost: {host}\r\n");
    let ua = req.header("user-agent").filter(|s| !s.trim().is_empty() && valid_header_value(s))
        .unwrap_or("Mozilla/4.08 [en] (Win98; I)");
    request.push_str(&format!("User-Agent: {ua}\r\n"));
    let mut has_accept = false;
    for (name, pretty) in [
        ("accept", "Accept"), ("accept-language", "Accept-Language"), ("accept-charset", "Accept-Charset"),
        ("accept-encoding", "Accept-Encoding"), ("content-type", "Content-Type"), ("range", "Range"),
        ("if-range", "If-Range"), ("if-modified-since", "If-Modified-Since"), ("if-none-match", "If-None-Match"),
        ("if-match", "If-Match"), ("if-unmodified-since", "If-Unmodified-Since"),
        ("cache-control", "Cache-Control"), ("pragma", "Pragma"), ("soapaction", "SOAPAction"),
        ("cookie", "Cookie"), ("authorization", "Authorization"), ("referer", "Referer"),
    ] {
        // Portal visitors share the RetroWeb origin, so its cookies, credentials
        // and Referer cannot safely be treated as belonging to arbitrary sites.
        if link_mode == LinkMode::WebPortal && matches!(name, "cookie" | "authorization" | "referer" | "accept-encoding") { continue; }
        if let Some(value) = req.header(name).filter(|v| valid_header_value(v)) {
            if name == "accept" { has_accept = true; }
            request.push_str(&format!("{pretty}: {value}\r\n"));
        }
    }
    if !has_accept { request.push_str("Accept: */*\r\n"); }
    if link_mode == LinkMode::WebPortal { request.push_str("Accept-Encoding: identity\r\n"); }
    if method == "POST" { request.push_str(&format!("Content-Length: {}\r\n", req.body.len())); }
    request.push_str("Connection: close\r\n\r\n");
    if !matches!(tokio::time::timeout(timeout_dur, stream.write_all(request.as_bytes())).await, Ok(Ok(()))) { return Ok(ProtoWebResult::Unavailable); }
    if method == "POST" && !matches!(tokio::time::timeout(timeout_dur, stream.write_all(&req.body)).await, Ok(Ok(()))) { return Ok(ProtoWebResult::Unavailable); }

    let mut raw = Vec::with_capacity(16 * 1024);
    let mut chunk = [0u8; 8192];
    loop {
        // Idle timeout, not a deadline for the whole file: slow downloads can
        // complete as long as data keeps arriving. Never return partial bytes.
        let n = match tokio::time::timeout(timeout_dur, stream.read(&mut chunk)).await {
            Ok(Ok(n)) => n,
            _ => return Ok(ProtoWebResult::Unavailable),
        };
        if n == 0 { break; }
        raw.extend_from_slice(&chunk[..n]);
        if raw.len() > PROTOWEB_RESPONSE_MAX_BYTES + 65536 { return Ok(ProtoWebResult::Unavailable); }
    }
    let Some((header_bytes, body_bytes)) = split_http_response(&raw) else { return Ok(ProtoWebResult::Unavailable); };
    let header_str = String::from_utf8_lossy(header_bytes);
    let mut lines = header_str.lines();
    let status_line = lines.next().unwrap_or("");
    let status: u16 = status_line.split_whitespace().nth(1).and_then(|s| s.parse().ok()).unwrap_or(502);
    let mut content_type = if full_url.to_ascii_lowercase().starts_with("ftp://") {
        let path=url::Url::parse(full_url).ok().map(|u|u.path().to_string()).unwrap_or_default();
        if path.ends_with('/') {"text/html"} else {crate::ftp_live::ftp_file_mime(&path)}
    } else {"text/html"}.to_string();
    let mut redirect_location = None;
    let mut content_disposition = None;
    let mut forward_headers = Vec::new();
    let mut content_length = None;
    let mut transfer_encoding = None;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let k_low = k.trim().to_ascii_lowercase();
            let v_trim = v.trim();
            if !valid_header_value(v_trim) { continue; }
            match k_low.as_str() {
                "content-type" => content_type = v_trim.to_string(),
                "location" => redirect_location = Some(v_trim.to_string()),
                "content-disposition" if content_disposition.is_none() => content_disposition = crate::download_headers::compatible_disposition(v_trim),
                "content-length" => content_length = v_trim.parse::<usize>().ok(),
                "transfer-encoding" => transfer_encoding = Some(v_trim.to_ascii_lowercase()),
                name if is_forward_header(name) => forward_headers.push((k.trim().to_string(), v_trim.to_string())),
                _ => {}
            }
        }
    }
    let body = if let Some(enc) = transfer_encoding {
        if !enc.trim().eq_ignore_ascii_case("chunked") { return Ok(ProtoWebResult::Unavailable); }
        let Some(decoded) = decode_chunked(body_bytes) else { return Ok(ProtoWebResult::Unavailable); }; decoded
    } else {
        if body_bytes.len() > PROTOWEB_RESPONSE_MAX_BYTES { return Ok(ProtoWebResult::Unavailable); }
        if let Some(expected) = content_length {
            if expected != body_bytes.len() && !matches!(status, 204 | 304) { return Ok(ProtoWebResult::Unavailable); }
        }
        body_bytes.to_vec()
    };
    // A failed state-changing request must never be silently retried through a
    // different source. Windows Update uses real 404/4xx responses as part of
    // its protocol too; don't replace those with unrelated Wayback/live pages.
    // Recognizable ProtoWeb "not restored" pages still fall through as before.
    let update_host = host.eq_ignore_ascii_case("windowsupdaterestored.com") || host.to_ascii_lowercase().ends_with(".windowsupdaterestored.com");
    if method != "POST" && status == 407 { return Ok(ProtoWebResult::Unavailable); }
    let missing_status = if method == "POST" || update_host { 200 } else { status };
    // Only a clear "host not restored" page proves the entire host is
    // absent. A single 404, page-not-found, 503 or network error does not.
    if method != "POST" && !update_host && is_protoweb_host_missing(&content_type, &body) {
        return Ok(ProtoWebResult::HostMissing);
    }
    if is_protoweb_missing_page(missing_status, &content_type, &body) { return Ok(ProtoWebResult::Unavailable); }
    Ok(ProtoWebResult::Hit(ProtoWebHit { status, content_type, redirect_location, content_disposition, forward_headers, body }))
}

pub fn is_protoweb_host_missing(content_type: &str, body: &[u8]) -> bool {
    if !(content_type.to_ascii_lowercase().contains("text/html") || body.starts_with(b"<")) { return false; }
    let preview=String::from_utf8_lossy(&body[..body.len().min(8192)]).to_ascii_lowercase();
    preview.contains("<title>protoweb - host not found</title>") ||
      preview.contains("the host you have tried to access does not exist on protoweb")
}

/// Detect ProtoWeb's "Host Not Found" (503), "Page Not Found" (404), and blocked/error responses.
pub fn is_protoweb_missing_page(status: u16, content_type: &str, body: &[u8]) -> bool {
    if matches!(status, 400 | 403 | 404 | 500 | 502 | 503 | 504) {
        return true;
    }
    if content_type.to_ascii_lowercase().contains("text/html") || body.starts_with(b"<") {
        let preview_len = body.len().min(4096);
        let preview = String::from_utf8_lossy(&body[..preview_len]).to_ascii_lowercase();
        for needle in [
            "<title>protoweb - host not found</title>",
            "<title>protoweb - page not found</title>",
            "you've found a website we haven't restored yet",
            "the host you have tried to access does not exist on protoweb",
            "the page you were looking for could not be found.",
        ] {
            if preview.contains(needle) {
                return true;
            }
        }
    }
    false
}

fn split_http_response(raw: &[u8]) -> Option<(&[u8], &[u8])> {
    // ProtoWeb sometimes uses LF-only headers even when the response body
    // contains CRLF blank lines (including in HTML, CSS, and binary data).
    // Whichever terminator occurs first belongs to the header; looking for
    // CRLF first over the whole response can silently discard part of the body.
    let crlf = raw.windows(4).position(|w| w == b"\r\n\r\n");
    let lf = raw.windows(2).position(|w| w == b"\n\n");
    let (pos, len) = match (crlf, lf) {
        (Some(a), Some(b)) if a <= b => (a, 4),
        (Some(_), Some(b)) => (b, 2),
        (Some(a), None) => (a, 4),
        (None, Some(b)) => (b, 2),
        (None, None) => return None,
    };
    Some((&raw[..pos], &raw[pos + len..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn response_split_uses_earliest_header_terminator_not_body_blank_lines() {
        let cases: &[(&[u8], &[u8], &[u8])] = &[
            (b"HTTP/1.1 200 OK\nContent-Type: text/css\n\na {color:red}\r\n\r\nb {color:blue}", b"HTTP/1.1 200 OK\nContent-Type: text/css", b"a {color:red}\r\n\r\nb {color:blue}"),
            (b"HTTP/1.0 200 OK\r\nContent-Type: image/gif\r\n\r\nGIF\x00\n\n\r\n\r\nrest", b"HTTP/1.0 200 OK\r\nContent-Type: image/gif", b"GIF\x00\n\n\r\n\r\nrest"),
            (b"HTTP/1.0 200 OK\n\nbody without another separator", b"HTTP/1.0 200 OK", b"body without another separator"),
        ];
        for (raw, header, body) in cases {
            assert_eq!(split_http_response(raw), Some((*header, *body)));
        }
        assert_eq!(split_http_response(b"no complete headers"), None);
    }

    #[tokio::test]
    async fn protoweb_cache_falls_back_and_refreshes_from_live_data() {
        let dir = std::env::temp_dir().join(format!(
            "retroweb-protoweb-cache-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let url = "http://example.test/live.html";
        let ua = Some("IE6 test agent");
        let first = ProtoWebHit {
            status: 200,
            content_type: "text/html".to_string(),
            redirect_location: None,
            content_disposition: Some("attachment; filename=\"name.zip\"".into()),
            forward_headers: Vec::new(),
            body: b"live version one".to_vec(),
        };
        assert!(load_protoweb_cache(&dir, url, ua).await.is_none());
        store_protoweb_cache(&dir, url, ua, &first, true).await.unwrap();
        let (body_path, _) = cache_paths(&dir, url, ua);
        assert!(body_path.parent().unwrap().ends_with("example.test"));
        let fallback = load_protoweb_cache(&dir, url, ua).await.unwrap();
        assert_eq!(fallback.body, b"live version one");
        assert_eq!(fallback.content_disposition.as_deref(), Some("attachment; filename=\"name.zip\""));

        // A new successful upstream response replaces the stale disk entry.
        let updated = ProtoWebHit {
            body: b"live version two".to_vec(),
            ..first
        };
        store_protoweb_cache(&dir, url, ua, &updated, true).await.unwrap();
        let refreshed = load_protoweb_cache(&dir, url, ua).await.unwrap();
        assert_eq!(refreshed.body, b"live version two");
        assert!(load_protoweb_cache(&dir, url, Some("different UA"))
            .await
            .is_none());
        let _ = tokio::fs::remove_dir_all(dir).await;
    }

    #[test]
    fn test_detects_protoweb_not_restored_signatures() {
        let host_missing = b"<html><head><title>Protoweb - Host Not Found</title></head><body><h3>You've found a website we haven't restored yet</h3></body></html>";
        assert!(is_protoweb_missing_page(503, "text/html", host_missing));
        assert!(is_protoweb_missing_page(200, "text/html", host_missing));

        let page_missing = b"<html><head><title>Protoweb - Page Not Found</title></head><body>The page you were looking for could not be found.</body></html>";
        assert!(is_protoweb_missing_page(404, "text/html", page_missing));

        let real_restored = b"<html><head><title>Welcome to 3dfx Interactive!</title></head><body>Voodoo2</body></html>";
        assert!(!is_protoweb_missing_page(200, "text/html", real_restored));
    }
}

/// One result from ProtoWeb Comet's plain-text format, never trusted as HTML.
pub(crate) struct CometSearchHit { pub title: String, pub snippet: String, pub url: String }

/// Query the actual Comet service over the configured HTTP proxy, not the
/// emulated search router. No client headers or credentials are propagated.
/// Keep this separate from page fetching: search is time and memory bounded.
pub(crate) async fn search_comet(proxy: &str, query: &str, timeout_secs: u64) -> Vec<CometSearchHit> {
    if proxy.trim().is_empty() || query.trim().is_empty() || query.len() > 1024 { return Vec::new(); }
    let work = async {
        let mut socket = TcpStream::connect(proxy.trim()).await.ok()?;
        let q: String = url::form_urlencoded::byte_serialize(query.as_bytes()).collect();
        let req = format!("GET http://search.inode.com/cgi-bin/search.cgi?q={q}&r=20&f=tf HTTP/1.0\r\nHost: search.inode.com\r\nUser-Agent: RetroWeb/0.2\r\nAccept: text/plain\r\nConnection: close\r\n\r\n");
        socket.write_all(req.as_bytes()).await.ok()?;
        let mut raw = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            let n = socket.read(&mut buf).await.ok()?;
            if n == 0 { break; }
            if raw.len() + n > 256 * 1024 { return None; }
            raw.extend_from_slice(&buf[..n]);
        }
        let (headers, body) = split_http_response(&raw)?;
        let headers = std::str::from_utf8(headers).ok()?;
        if headers.lines().next()?.split_whitespace().nth(1)? != "200" { return None; }
        let mut length = None;
        let mut chunked = false;
        let mut is_text = false;
        for line in headers.lines().skip(1) {
            if let Some((name, value)) = line.split_once(':') {
                if name.eq_ignore_ascii_case("content-length") { length = Some(value.trim().parse::<usize>().ok()?); }
                if name.eq_ignore_ascii_case("content-type") { is_text = value.trim().to_ascii_lowercase().starts_with("text/plain"); }
                if name.eq_ignore_ascii_case("transfer-encoding") {
                    if !value.trim().eq_ignore_ascii_case("chunked") { return None; }
                    chunked = true;
                }
                if name.eq_ignore_ascii_case("content-encoding") && !value.trim().eq_ignore_ascii_case("identity") { return None; }
            }
        }
        if !is_text { return None; }
        let decoded = if chunked { decode_chunked(body)? } else {
            if length.is_some_and(|n| n != body.len()) { return None; }
            body.to_vec()
        };
        Some(parse_comet(&String::from_utf8_lossy(&decoded)))
    };
    tokio::time::timeout(Duration::from_secs(timeout_secs.clamp(2, 6)), work).await.ok().flatten().unwrap_or_default()
}

fn parse_comet(text: &str) -> Vec<CometSearchHit> {
    let mut hits = Vec::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let Some(n) = line.trim().strip_prefix("Result ") else { continue };
        if n.parse::<u32>().is_err() { continue; }
        let (Some(title), Some(snippet), Some(url_line)) = (lines.next(), lines.next(), lines.next()) else { break };
        // Comet adds " (size, ranking n)" after each URL.
        let Some((raw_url, _)) = url_line.trim().rsplit_once(" (") else { continue };
        if raw_url.len() > 4096 || title.len() > 4096 || snippet.len() > 8192 { continue; }
        let title = title.trim().replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'");
        if title.is_empty() { continue; }
        hits.push(CometSearchHit { title, snippet: snippet.trim().to_string(), url: raw_url.to_string() });
        if hits.len() == 20 { break; }
    }
    hits
}
