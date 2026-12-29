//! Vintage-compatible HTTP/0.9, HTTP/1.0 & HTTP/1.1 wire parser and non-chunked response writer.

use std::collections::BTreeMap;

use anyhow::{bail, Result};
use percent_encoding::percent_decode_str;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::throttle::{write_body_throttled_shared, ModemProfile};

const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetKind {
    ForwardHttp {
        scheme: String,
        host: String,
        port: u16,
        path_and_query: String,
        full_url: String,
    },
    ForwardFtp {
        host: String,
        path: String,
        full_url: String,
    },
    Connect {
        authority: String,
    },
    Origin {
        path_and_query: String,
    },
}

#[derive(Debug, Clone)]
pub struct ParsedRequest {
    pub method: String,
    /// The request target exactly as it arrived, before classification.
    /// Production routes on `target`; the wire-format tests read this.
    #[cfg_attr(not(test), allow(dead_code))]
    pub raw_target: String,
    pub version: String,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
    pub target: TargetKind,
}

impl ParsedRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(|s| s.as_str())
    }

    pub fn host_without_port(&self) -> Option<String> {
        let h = self.header("host")?.trim();
        if h.is_empty() {
            return None;
        }
        if let Some(rest) = h.strip_prefix('[') {
            return rest.split(']').next().map(|s| format!("[{s}]"));
        }
        Some(h.split(':').next().unwrap_or(h).to_ascii_lowercase())
    }

    pub fn cookie(&self, key: &str) -> Option<String> {
        let raw = self.header("cookie")?;
        for part in raw.split(';') {
            if let Some((k, v)) = part.trim().split_once('=') {
                if k.trim() == key {
                    return Some(v.trim().to_string());
                }
            }
        }
        None
    }

    pub fn wants_keep_alive(&self) -> bool {
        if let Some(pc) = self.header("proxy-connection") {
            let low = pc.to_ascii_lowercase();
            if low.contains("close") {
                return false;
            }
            if low.contains("keep-alive") {
                return true;
            }
        }
        if let Some(c) = self.header("connection") {
            let low = c.to_ascii_lowercase();
            if low.contains("close") {
                return false;
            }
            if low.contains("keep-alive") {
                return true;
            }
        }
        self.version.starts_with("HTTP/1.1")
    }
}

pub async fn read_http_request<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> Result<Option<ParsedRequest>> {
    let mut buf = Vec::with_capacity(2048);
    let mut byte = [0u8; 1];

    let header_end = loop {
        let n = reader.read(&mut byte).await?;
        if n == 0 {
            if buf.is_empty() {
                return Ok(None);
            }
            break buf.len();
        }
        buf.push(byte[0]);
        if buf.len() > MAX_HEADER_BYTES {
            bail!("HTTP request header exceeded maximum size");
        }
        if buf.ends_with(b"\r\n\r\n") || buf.ends_with(b"\n\n") {
            break buf.len();
        }
        if buf.ends_with(b"\r\n") && !buf[..buf.len() - 2].contains(&b'\n') {
            let line = String::from_utf8_lossy(&buf[..buf.len() - 2]);
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() == 2 && parts[0].eq_ignore_ascii_case("GET") {
                break buf.len();
            }
        }
    };

    let header_text = String::from_utf8_lossy(&buf[..header_end]);
    let mut lines = header_text.lines();
    let req_line = match lines.next() {
        Some(l) if !l.trim().is_empty() => l.trim(),
        _ => return Ok(None),
    };

    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_ascii_uppercase();
    let raw_target = parts.next().unwrap_or("/").to_string();
    let version = parts.next().unwrap_or("HTTP/1.0").to_ascii_uppercase();

    let mut headers = BTreeMap::new();
    for line in lines {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let content_len = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    if content_len > MAX_BODY_BYTES {
        bail!("HTTP request body too large ({content_len} bytes)");
    }

    let mut body = vec![0u8; content_len];
    if content_len > 0 {
        reader.read_exact(&mut body).await?;
    }

    let target = classify_target(&method, &raw_target);

    Ok(Some(ParsedRequest {
        method,
        raw_target,
        version,
        headers,
        body,
        target,
    }))
}

pub fn classify_target(method: &str, raw_target: &str) -> TargetKind {
    if method.eq_ignore_ascii_case("CONNECT") {
        return TargetKind::Connect {
            authority: raw_target.to_string(),
        };
    }

    let lower = raw_target.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        if let Ok(parsed) = url::Url::parse(raw_target) {
            if let Some(host) = parsed.host_str() {
                let scheme = parsed.scheme().to_ascii_lowercase();
                let port = parsed.port_or_known_default().unwrap_or(80);
                let mut pq = parsed.path().to_string();
                if pq.is_empty() {
                    pq.push('/');
                }
                if let Some(q) = parsed.query() {
                    pq.push('?');
                    pq.push_str(q);
                }
                return TargetKind::ForwardHttp {
                    scheme,
                    host: host.to_ascii_lowercase(),
                    port,
                    path_and_query: pq,
                    full_url: parsed.to_string(),
                };
            }
        }
    }

    if lower.starts_with("ftp://") {
        if let Ok(parsed) = url::Url::parse(raw_target) {
            if let Some(host) = parsed.host_str() {
                let path = if parsed.path().is_empty() {
                    "/".to_string()
                } else {
                    parsed.path().to_string()
                };
                return TargetKind::ForwardFtp {
                    host: host.to_ascii_lowercase(),
                    path,
                    full_url: parsed.to_string(),
                };
            }
        }
    }

    let pq = if raw_target.starts_with('/') {
        raw_target.to_string()
    } else {
        format!("/{raw_target}")
    };
    TargetKind::Origin { path_and_query: pq }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StreamDlState {
    InProgress,
    Completed,
    Canceled,
}

#[derive(Clone, Debug)]
pub struct StreamDlProgress {
    pub total_bytes: u64,
    pub received_bytes: u64,
    pub state: StreamDlState,
}

pub struct StreamingDownload {
    pub file_path: std::sync::Arc<std::sync::RwLock<std::path::PathBuf>>,
    pub progress_rx: tokio::sync::watch::Receiver<StreamDlProgress>,
}

pub struct HttpResponse {
    pub status: u16,
    pub reason: &'static str,
    pub content_type: String,
    pub extra_headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub source_tag: String,
    pub stream_download: Option<StreamingDownload>,
    pub activity: Option<std::sync::Arc<std::sync::Mutex<std::time::Instant>>>,
    pub ppp_connection: Option<(std::net::SocketAddr, std::net::SocketAddr)>,
}

impl HttpResponse {
    pub fn ok(
        content_type: impl Into<String>,
        body: impl Into<Vec<u8>>,
        source_tag: impl Into<String>,
    ) -> Self {
        Self {
            status: 200,
            reason: "OK",
            content_type: content_type.into(),
            extra_headers: Vec::new(),
            body: body.into(),
            source_tag: source_tag.into(),
            stream_download: None,
            activity: None,
            ppp_connection: None,
        }
    }

    pub fn streaming_download(
        content_type: impl Into<String>,
        attachment_filename: &str,
        dl: StreamingDownload,
        source_tag: impl Into<String>,
    ) -> Self {
        let safe_name: String = attachment_filename
            .chars()
            .map(|c| {
                if c.is_control()
                    || matches!(c, '"' | '\\' | '/' | ':' | '*' | '?' | '<' | '>' | '|')
                {
                    '_'
                } else {
                    c
                }
            })
            .collect();
        let disp_name = if safe_name.trim().is_empty() {
            "download.bin".to_string()
        } else {
            safe_name
        };
        Self {
            status: 200,
            reason: "OK",
            content_type: content_type.into(),
            extra_headers: vec![
                (
                    "Content-Disposition".to_string(),
                    format!("attachment; filename=\"{disp_name}\""),
                ),
                ("Cache-Control".to_string(), "no-store".to_string()),
            ],
            body: Vec::new(),
            source_tag: source_tag.into(),
            stream_download: Some(dl),
            activity: None,
            ppp_connection: None,
        }
    }

    pub fn redirect(location: impl Into<String>, source_tag: impl Into<String>) -> Self {
        let loc = location.into();
        let html = format!(
            "<html><head><title>302 Moved</title></head><body>Moved to <a href=\"{loc}\">{loc}</a></body></html>"
        );
        Self {
            status: 302,
            reason: "Moved Temporarily",
            content_type: "text/html; charset=iso-8859-1".to_string(),
            extra_headers: vec![("Location".to_string(), loc)],
            body: html.into_bytes(),
            source_tag: source_tag.into(),
            stream_download: None,
            activity: None,
            ppp_connection: None,
        }
    }

    pub fn json<T: serde::Serialize>(val: &T) -> Self {
        let body = serde_json::to_vec(val).unwrap_or_else(|_| b"{}".to_vec());
        Self {
            status: 200,
            reason: "OK",
            content_type: "application/json; charset=utf-8".to_string(),
            extra_headers: vec![("Cache-Control".to_string(), "no-store".to_string())],
            body,
            source_tag: "admin-api".to_string(),
            stream_download: None,
            activity: None,
            ppp_connection: None,
        }
    }

    pub fn error_json(status: u16, reason: &'static str, message: impl Into<String>) -> Self {
        let payload = serde_json::json!({
            "ok": false,
            "error": message.into(),
        });
        Self {
            status,
            reason,
            content_type: "application/json; charset=utf-8".to_string(),
            extra_headers: vec![("Cache-Control".to_string(), "no-store".to_string())],
            body: serde_json::to_vec(&payload).unwrap_or_default(),
            source_tag: "admin-api".to_string(),
            stream_download: None,
            activity: None,
            ppp_connection: None,
        }
    }

    pub fn retro_error(status: u16, reason: &'static str, title: &str, detail: &str) -> Self {
        let html = format!(
            "<!DOCTYPE HTML PUBLIC \"-//W3C//DTD HTML 3.2 Final//EN\">\r\n\
<html><head><title>{status} {reason}</title></head>\r\n\
<body bgcolor=\"#C0C0C0\" text=\"#000000\" link=\"#0000EE\" vlink=\"#551A8B\">\r\n\
<table width=\"100%\" border=\"2\" cellpadding=\"8\" cellspacing=\"0\" bgcolor=\"#FFFFFF\">\r\n\
<tr bgcolor=\"#000080\"><td><font face=\"Arial, Helvetica\" color=\"#FFFFFF\" size=\"4\"><b>RetroWeb Proxy Error: {status} {reason}</b></font></td></tr>\r\n\
<tr><td><font face=\"Times New Roman, Times\" size=\"3\">\r\n\
<p><b>{title}</b></p>\r\n\
<p>{detail}</p>\r\n\
<hr size=\"1\" noshade>\r\n\
<font size=\"2\"><i>RetroWeb Gateway &middot; Startpages: \
<a href=\"http://www.msn.com/\">MSN</a> | \
<a href=\"http://www.yahoo.com/\">Yahoo!</a> | \
<a href=\"http://www.google.com/\">Google</a> | \
<a href=\"http://www.aol.com/\">AOL</a> | \
<a href=\"http://www.prodigy.com/\">Prodigy</a> | \
<a href=\"http://www.mindspring.com/\">MindSpring</a> | \
<a href=\"http://www.hotmail.com/\">Hotmail</a></i></font>\r\n\
</font></td></tr></table></body></html>\r\n"
        );
        Self {
            status,
            reason,
            content_type: "text/html".to_string(),
            extra_headers: Vec::new(),
            body: html.into_bytes(),
            source_tag: "error".to_string(),
            stream_download: None,
            activity: None,
            ppp_connection: None,
        }
    }

    pub fn with_header(mut self, k: impl Into<String>, v: impl Into<String>) -> Self {
        self.extra_headers.push((k.into(), v.into()));
        self
    }

    pub fn no_content(source_tag: impl Into<String>) -> Self {
        Self {
            status: 204,
            reason: "No Content",
            content_type: "text/plain".to_string(),
            extra_headers: vec![("Cache-Control".to_string(), "no-store".to_string())],
            body: Vec::new(),
            source_tag: source_tag.into(),
            stream_download: None,
            activity: None,
            ppp_connection: None,
        }
    }
}

fn streaming_download_path(dl: &StreamingDownload) -> std::path::PathBuf {
    let path = dl.file_path.read().map(|path| path.clone()).unwrap_or_default();
    if path.exists() { return path; }
    // Chromium's allowAndName writes GUID.crdownload until it renames the
    // completed file to GUID. Read the growing file while the client waits.
    let mut partial = path.as_os_str().to_os_string();
    partial.push(".crdownload");
    let partial = std::path::PathBuf::from(partial);
    if partial.exists() { partial } else { path }
}

pub async fn write_http_response<W: AsyncWrite + Unpin>(
    writer: &mut W,
    req_version: &str,
    method: &str,
    resp: &HttpResponse,
    modem: ModemProfile,
) -> std::io::Result<()> {
    let _ = write_http_response_ka(writer, req_version, method, resp, modem, false).await?;
    Ok(())
}

pub async fn write_http_response_ka<W: AsyncWrite + Unpin>(
    writer: &mut W,
    req_version: &str,
    method: &str,
    resp: &HttpResponse,
    modem: ModemProfile,
    keep_alive: bool,
) -> std::io::Result<bool> {
    write_http_response_impl(
        writer,
        req_version,
        method,
        resp,
        modem,
        keep_alive,
        false,
        false,
        None,
    )
    .await
}

pub async fn write_http_response_portal<W: AsyncWrite + Unpin>(
    writer: &mut W, req_version: &str, method: &str, resp: &HttpResponse,
    modem: ModemProfile, keep_alive: bool, line: &tokio::sync::Mutex<()>,
) -> std::io::Result<bool> {
    write_http_response_impl(writer, req_version, method, resp, modem, keep_alive, false, false, Some(line)).await
}

/// Write an intercepted HTTPS response in the conservative IE-era wire format:
/// HTTP/1.0, known Content-Length, close after each response, and no proxy-only
/// Connection headers inside the decrypted origin response.
pub async fn write_http_response_legacy_tls<W: AsyncWrite + Unpin>(
    writer: &mut W,
    method: &str,
    resp: &HttpResponse,
    modem: ModemProfile,
) -> std::io::Result<()> {
    let _ = write_http_response_impl(writer, "HTTP/1.0", method, resp, modem, false, true, true, None)
        .await?;
    Ok(())
}

// Update only when bytes actually enter the downstream socket; stalled writes do not
// retain a tab indefinitely. The request timestamp covers the initial wait.
struct ActivityWriter<'a, W> {
    inner: &'a mut W,
    activity: Option<&'a std::sync::Arc<std::sync::Mutex<std::time::Instant>>>,
    ppp_connection: Option<(std::net::SocketAddr, std::net::SocketAddr)>,
}
impl<W: AsyncWrite + Unpin> AsyncWrite for ActivityWriter<'_, W> {
    fn poll_write(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>, buf: &[u8]) -> std::task::Poll<std::io::Result<usize>> {
        let result = std::pin::Pin::new(&mut *self.inner).poll_write(cx, buf);
        if let std::task::Poll::Ready(Ok(n)) = result {
          if n > 0 {
            if let Some((peer, local)) = self.ppp_connection { serial_nat::tcp::note_http_write(peer, local, n, self.activity); }
            if let Some(a) = self.activity { if let Ok(mut t) = a.lock() { *t = std::time::Instant::now(); } }
          }
        }
        result
    }
    fn poll_flush(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut *self.inner).poll_flush(cx)
    }
    fn poll_shutdown(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut *self.inner).poll_shutdown(cx)
    }
}

async fn write_http_response_impl<W: AsyncWrite + Unpin>(
    writer: &mut W,
    req_version: &str,
    method: &str,
    resp: &HttpResponse,
    modem: ModemProfile,
    keep_alive: bool,
    force_http10: bool,
    omit_proxy_connection: bool,
    line: Option<&tokio::sync::Mutex<()>>,
) -> std::io::Result<bool> {
    let mut activity_writer = ActivityWriter { inner: writer, activity: resp.activity.as_ref(), ppp_connection: resp.ppp_connection };
    let writer = &mut activity_writer;
    let proto = if force_http10 {
        "HTTP/1.0"
    } else if req_version.starts_with("HTTP/1.1") {
        "HTTP/1.1"
    } else {
        "HTTP/1.0"
    };

    if let Some(dl) = &resp.stream_download {
        let mut rx = dl.progress_rx.clone();
        // Wait briefly if total_bytes isn't populated yet so IE6 gets Content-Length when available
        let wait_deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(250);
        while rx.borrow().state == StreamDlState::InProgress
            && rx.borrow().total_bytes == 0
            && !streaming_download_path(dl).exists()
            && tokio::time::Instant::now() < wait_deadline
        {
            let rem = wait_deadline.saturating_duration_since(tokio::time::Instant::now());
            if tokio::time::timeout(rem, rx.changed()).await.is_err() {
                break;
            }
        }

        let snap = rx.borrow().clone();
        let exact_len = if snap.state == StreamDlState::Completed {
            let reported_len = snap.total_bytes.max(snap.received_bytes);
            std::fs::metadata(streaming_download_path(dl))
                .ok()
                .map(|m| m.len())
                .or_else(|| (reported_len > 0).then_some(reported_len))
        } else if snap.total_bytes > 0 {
            Some(snap.total_bytes)
        } else {
            None
        };

        let proxy_connection = if omit_proxy_connection {
            ""
        } else {
            "Proxy-Connection: close\r\n"
        };
        let mut head = format!(
            "{proto} {} {}\r\n\
Server: RetroWeb/{version} (Cosmopolitan-APE)\r\n\
Content-Type: {}\r\n\
Connection: close\r\n{proxy_connection}\
X-RetroWeb-Source: {}\r\n",
            resp.status, resp.reason, resp.content_type, resp.source_tag,
            version = env!("CARGO_PKG_VERSION"),
        );
        if let Some(cl) = exact_len {
            head.push_str(&format!("Content-Length: {cl}\r\n"));
        }
        for (k, v) in &resp.extra_headers {
            let clean_v = v.replace(['\r', '\n'], " ");
            head.push_str(&format!("{k}: {clean_v}\r\n"));
        }
        head.push_str("\r\n");
        writer.write_all(head.as_bytes()).await?;
        if method.eq_ignore_ascii_case("HEAD") {
            writer.flush().await?;
            return Ok(false);
        }

        let mut offset: u64 = 0;
        let mut first_modem_chunk = true;
        let mut terminal_wait_deadline = None;
        let buf = vec![0u8; 65536];
        let idle_timeout = std::time::Duration::from_secs(300);
        loop {
            let cur_state = rx.borrow_and_update().state.clone();
            let current_path = streaming_download_path(dl);
            let file_len = std::fs::metadata(&current_path)
                .ok()
                .map(|m| m.len())
                .unwrap_or(0);
            let reported_len = rx.borrow().received_bytes;
            let avail_len = if reported_len > 0 {
                file_len.min(reported_len)
            } else {
                file_len
            };

            if offset < avail_len {
                use std::io::{Read, Seek, SeekFrom};
                let to_read = ((avail_len - offset) as usize).min(buf.len());
                let path_clone = current_path.clone();
                let cur_off = offset;
                let chunk_res = tokio::task::spawn_blocking(move || -> std::io::Result<Vec<u8>> {
                    let mut f = std::fs::File::open(&path_clone)?;
                    f.seek(SeekFrom::Start(cur_off))?;
                    let mut tmp = vec![0u8; to_read];
                    let n = f.read(&mut tmp)?;
                    tmp.truncate(n);
                    Ok(tmp)
                })
                .await
                .unwrap_or_else(|e| Err(std::io::Error::other(e.to_string())));

                match chunk_res {
                    Ok(chunk) if !chunk.is_empty() => {
                        offset += chunk.len() as u64;
                        write_body_throttled_shared(writer, &chunk, modem, first_modem_chunk, line).await?;
                        first_modem_chunk = false;
                        writer.flush().await?;
                        continue;
                    }
                    _ => {}
                }
            }

            if cur_state != StreamDlState::InProgress {
                // A completed event can race the final file flush. Wait only for a
                // completed download's reported bytes; canceled downloads retain the
                // old terminal behavior and their original Content-Length semantics.
                let current_path = streaming_download_path(dl);
                let final_len = std::fs::metadata(&current_path)
                    .ok()
                    .map(|m| m.len())
                    .unwrap_or(0);
                if cur_state != StreamDlState::Completed {
                    if offset >= final_len {
                        break;
                    }
                    continue;
                }

                let progress = rx.borrow().clone();
                let expected_len = progress.total_bytes.max(progress.received_bytes);
                if offset >= final_len && offset >= expected_len {
                    break;
                }

                let deadline = *terminal_wait_deadline.get_or_insert_with(|| {
                    tokio::time::Instant::now() + std::time::Duration::from_secs(10)
                });
                if tokio::time::Instant::now() >= deadline {
                    tracing::warn!(
                        "Completed download file is short: {} (sent {}, file {}, expected {})",
                        current_path.display(),
                        offset,
                        final_len,
                        expected_len
                    );
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                continue;
            }

            match tokio::time::timeout(idle_timeout, rx.changed()).await {
                Ok(Ok(())) => {}
                _ => break,
            }
        }
        writer.flush().await?;
        return Ok(false);
    }

    let conn_hdr = if keep_alive {
        if omit_proxy_connection {
            "Connection: keep-alive\r\nKeep-Alive: timeout=30, max=500\r\n"
        } else {
            "Connection: keep-alive\r\nProxy-Connection: keep-alive\r\nKeep-Alive: timeout=30, max=500\r\n"
        }
    } else if omit_proxy_connection {
        "Connection: close\r\n"
    } else {
        "Connection: close\r\nProxy-Connection: close\r\n"
    };

    // A proxied HEAD has no body but may carry the origin's representation length.
    let wire_length = if method.eq_ignore_ascii_case("HEAD") {
        resp.extra_headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
            .and_then(|(_, v)| v.parse::<u64>().ok())
            .unwrap_or(resp.body.len() as u64)
    } else { resp.body.len() as u64 };

    let mut head = format!(
        "{proto} {} {}\r\n\
Server: RetroWeb/{version} (Cosmopolitan-APE)\r\n\
Content-Type: {}\r\n\
Content-Length: {}\r\n\
{conn_hdr}\
X-RetroWeb-Source: {}\r\n",
        resp.status,
        resp.reason,
        resp.content_type,
        wire_length,
        resp.source_tag,
        version = env!("CARGO_PKG_VERSION"),
    );

    for (k, v) in &resp.extra_headers {
        if k.eq_ignore_ascii_case("content-length") { continue; }
        let clean_v = v.replace(['\r', '\n'], " ");
        head.push_str(&format!("{k}: {clean_v}\r\n"));
    }
    head.push_str("\r\n");

    writer.write_all(head.as_bytes()).await?;
    if method.eq_ignore_ascii_case("HEAD") || resp.body.is_empty() || resp.status == 204 {
        writer.flush().await?;
        return Ok(keep_alive);
    }

    write_body_throttled_shared(writer, &resp.body, modem, true, line).await?;
    writer.flush().await?;
    Ok(keep_alive)
}

pub fn parse_query_params(query: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for pair in query.trim_start_matches('?').split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let dk = decode_form_component(k);
        let dv = decode_form_component(v);
        map.insert(dk, dv);
    }
    map
}

pub fn decode_form_component(s: &str) -> String {
    let plus_as_space = s.replace('+', " ");
    percent_decode_str(&plus_as_space)
        .decode_utf8_lossy()
        .into_owned()
}

pub fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn legacy_tls_response_uses_http10_close_without_proxy_headers() {
        let response = HttpResponse::ok(
            "text/html; charset=windows-1252",
            b"<html>ok</html>".to_vec(),
            "legacy-test",
        );
        let (mut client, mut server) = tokio::io::duplex(2048);
        write_http_response_legacy_tls(&mut server, "GET", &response, ModemProfile::Unlimited)
            .await
            .unwrap();
        server.shutdown().await.unwrap();

        let mut bytes = Vec::new();
        client.read_to_end(&mut bytes).await.unwrap();
        let response = String::from_utf8(bytes).unwrap();
        let (headers, body) = response.split_once("\r\n\r\n").unwrap();
        assert!(headers.starts_with("HTTP/1.0 200 OK\r\n"));
        assert!(headers.contains("Connection: close\r\n"));
        assert!(!headers.contains("Proxy-Connection:"));
        assert!(!headers.contains("Keep-Alive:"));
        assert!(body.ends_with("<html>ok</html>"));
    }

    #[tokio::test]
    async fn test_streaming_download_uses_final_reported_path_and_size() {
        use std::time::{SystemTime, UNIX_EPOCH};

        let stem = format!(
            "retroweb-download-path-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let missing_path = std::env::temp_dir().join(format!("{stem}-pending.bin"));
        let actual_path = std::env::temp_dir().join(format!("{stem}-actual.bin"));
        let shared_path = std::sync::Arc::new(std::sync::RwLock::new(missing_path));
        let (progress_tx, progress_rx) = tokio::sync::watch::channel(StreamDlProgress {
            total_bytes: 6,
            received_bytes: 0,
            state: StreamDlState::InProgress,
        });
        let response = HttpResponse::streaming_download(
            "application/octet-stream",
            "probe.bin",
            StreamingDownload {
                file_path: shared_path.clone(),
                progress_rx,
            },
            "test-download",
        );

        let writer_task = tokio::spawn(async move {
            let (mut client, mut server) = tokio::io::duplex(4096);
            let write_task = tokio::spawn(async move {
                write_http_response_ka(
                    &mut server,
                    "HTTP/1.1",
                    "GET",
                    &response,
                    ModemProfile::Unlimited,
                    false,
                )
                .await
                .unwrap();
            });
            let mut bytes = Vec::new();
            client.read_to_end(&mut bytes).await.unwrap();
            write_task.await.unwrap();
            bytes
        });

        progress_tx
            .send(StreamDlProgress {
                total_bytes: 6,
                received_bytes: 6,
                state: StreamDlState::Completed,
            })
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(75)).await;
        tokio::fs::write(&actual_path, b"hello!").await.unwrap();
        *shared_path.write().unwrap() = actual_path.clone();

        let response_bytes = tokio::time::timeout(std::time::Duration::from_secs(2), writer_task)
            .await
            .unwrap()
            .unwrap();
        let _ = std::fs::remove_file(actual_path);

        let body_start = response_bytes
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("response headers end")
            + 4;
        let headers = String::from_utf8_lossy(&response_bytes[..body_start]);
        assert!(headers.contains("Content-Length: 6\r\n"));
        assert_eq!(&response_bytes[body_start..], b"hello!");
    }

    #[tokio::test]
    async fn test_parse_forward_proxy_http10() {
        let raw = b"GET http://www.msn.com/index.html?era=1998 HTTP/1.0\r\nUser-Agent: Mozilla/3.0Gold (Win95; I)\r\nProxy-Connection: Keep-Alive\r\n\r\n";
        let mut cursor = &raw[..];
        let req = read_http_request(&mut cursor).await.unwrap().unwrap();
        assert_eq!(req.method, "GET");
        assert_eq!(req.version, "HTTP/1.0");
        assert_eq!(
            req.target,
            TargetKind::ForwardHttp {
                scheme: "http".to_string(),
                host: "www.msn.com".to_string(),
                port: 80,
                path_and_query: "/index.html?era=1998".to_string(),
                full_url: "http://www.msn.com/index.html?era=1998".to_string(),
            }
        );
    }

    #[tokio::test]
    async fn test_parse_ftp_over_http_proxy() {
        let raw = b"GET ftp://ftp.retroweb.org/pub/README.TXT HTTP/1.0\r\n\r\n";
        let mut cursor = &raw[..];
        let req = read_http_request(&mut cursor).await.unwrap().unwrap();
        assert_eq!(
            req.target,
            TargetKind::ForwardFtp {
                host: "ftp.retroweb.org".to_string(),
                path: "/pub/README.TXT".to_string(),
                full_url: "ftp://ftp.retroweb.org/pub/README.TXT".to_string(),
            }
        );
    }
}
