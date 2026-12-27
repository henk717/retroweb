//! Local curated `data/sites/<domain>/` server, `ftp://` Archive Gateway,
//! starter site seeding, and File Manager CRUD helpers for RetroWeb Studio.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::config::{AppState, DomainMode};
use crate::html_retro::{rewrite_archived_html, rewrite_css_urls, LinkMode};
use crate::http_wire::{html_escape, HttpResponse};
use crate::wayback::{guess_mime_from_url, sanitize_domain_dir};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GuestbookEntry {
    pub name: String,
    pub browser: String,
    pub homepage: String,
    pub message: String,
    pub date: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct LocalSiteSummary {
    pub domain: String,
    pub file_count: usize,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct SiteFileEntry {
    pub path: String,
    pub size: u64,
    pub editable: bool,
}

// These are the exact bytes shipped by older releases. Keep them only for
// migration: never create these example files again and never delete a
// user-modified file merely because it has the same name.
const LEGACY_FTP_README: &str = "======================================================================\r\n\
 WELCOME TO FTP.RETROWEB.ORG -- RETROWEB ANONYMOUS FTP ARCHIVE\r\n\
======================================================================\r\n\
\r\n\
Drop any vintage shareware, drivers (.ZIP, .EXE, .HQX, .SIT), or text\r\n\
files into `data/ftp/ftp.retroweb.org/pub/` on your host machine to\r\n\
serve them immediately to vintage PCs & Macs over FTP-over-HTTP proxy!\r\n";
const LEGACY_FTP_SETUP: &str = "CONFIGURING VINTAGE BROWSERS & MAIL CLIENTS FOR RETROWEB\r\n\
--------------------------------------------------------\r\n\
1. Netscape Navigator 2.x / 3.x:\r\n\
   Options -> Network Preferences -> Proxies -> Manual Proxy Configuration\r\n\
   HTTP Proxy: <your-server-ip>   Port: 8080\r\n\
   FTP Proxy:  <your-server-ip>   Port: 8080\r\n\
\r\n\
2. Netscape Communicator 4.x / RetroZilla:\r\n\
   Edit -> Preferences -> Advanced -> Proxies -> Manual Proxy Configuration\r\n\
   HTTP & FTP Proxy: <your-server-ip> : 8080\r\n\
\r\n\
3. Microsoft Internet Explorer 4.0 / 5.0 (Windows 95/98/NT):\r\n\
   View/Tools -> Internet Options -> Connections -> LAN Settings\r\n\
   Check \"Use a proxy server\" -> Advanced -> HTTP & FTP: <your-server-ip> : 8080\r\n\
\r\n\
4. Outlook Express / Eudora / Netscape Mail / Claris Emailer:\r\n\
   Register FREE at http://www.hotmail.com, http://www.aol.com/netmail, or http://www.prodigy.com/mail\r\n\
   SMTP Server : <your-server-ip> (Port 2525 or 25)\r\n\
   POP3 Server : <your-server-ip> (Port 1110 or 110)\r\n\
   IMAP4 Server: <your-server-ip> (Port 1143 or 143)\r\n\
\r\n\
5. Live Browservice Rendering (Proxy-Only Port :88):\r\n\
   Visit http://<any-modern-site>:88/ through the proxy for interactive live rendering!\r\n\
\r\n\
EMULATED STARTPAGES & WEBMAIL INCLUDED OUT OF THE BOX:\r\n\
  * http://www.msn.com/        (MSN Portal + Live RSS News & Weather)\r\n\
  * http://www.hotmail.com/    (MSN Hotmail Free Webmail + Signup)\r\n\
  * http://www.yahoo.com/      (Yahoo! Directory + Headlines)\r\n\
  * http://www.google.com/     (Google! 1998 Search + I'm Feeling Lucky)\r\n\
  * http://www.aol.com/        (AOL.COM Channels + AOL NetMail + Keywords)\r\n\
  * http://www.prodigy.com/    (Prodigy Personal Start Page + Mail + BBS)\r\n\
  * http://www.mindspring.com/ (MindSpring Subscriber Start Page + WebMail)\r\n";

fn remove_legacy_ftp_examples(ftp_pub: &Path) {
    for (name, shipped) in [("README.TXT", LEGACY_FTP_README), ("WIN95_SETUP.TXT", LEGACY_FTP_SETUP)] {
        let path = ftp_pub.join(name);
        let Ok(meta) = std::fs::symlink_metadata(&path) else { continue; };
        if !meta.is_file() || meta.len() != shipped.len() as u64 { continue; }
        if std::fs::read(&path).is_ok_and(|bytes| bytes == shipped.as_bytes()) {
            if let Err(error) = std::fs::remove_file(&path) {
                tracing::warn!(%error, path = %path.display(), "Could not remove old generated FTP example");
            }
        }
    }
}

/// Seed the starter editable local website and keep the FTP upload directory empty by default.
pub fn seed_default_sites_if_missing(data_dir: &Path) -> Result<()> {
    let cyber = data_dir.join("sites").join("www.cybercafe96.org");
    if !cyber.exists() {
        std::fs::create_dir_all(&cyber)?;
        std::fs::write(
            cyber.join("index.html"),
            r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 3.2 Final//EN">
<html>
<head>
<title>CyberCafe '96 -- Personal Homestead &amp; Retro Shrine</title>
</head>
<body bgcolor="#000040" text="#E0E0FF" link="#00FFFF" vlink="#FF80FF">
<center>
<table width="600" border="3" cellpadding="10" cellspacing="0" bgcolor="#000020">
<tr bgcolor="#004080">
<td align="center">
<font face="Arial, Helvetica" size="5" color="#FFFF00"><b>* * * WELCOME TO CYBERCAFE '96 * * *</b></font><br>
<font face="Courier New, Courier" size="2" color="#80FFFF">Serving hot Java (not JavaScript!) on the Information Superhighway</font>
</td>
</tr>
<tr>
<td>
<font face="Times New Roman, Times" size="3">
<p>Greetings, fellow Netizen! You have reached a <b>100% locally hosted editable website</b> inside your self-hosted <b>RetroWeb</b> archive (<code>data/sites/www.cybercafe96.org/index.html</code>).</p>
<p>Open the <b>Site Manager &amp; Editor</b> tab in your RetroWeb Studio to edit this HTML live and reload!</p>
<ul>
<li><a href="specs.html">My 1996 Pentium 166 MMX Workstation Specs</a></li>
<li><a href="http://www.msn.com/">MSN.com Start Page (Live RSS News &amp; Weather)</a></li>
<li><a href="http://www.yahoo.com/">Yahoo! Internet Directory</a> &middot; <a href="http://www.google.com/">Google</a></li>
<li><a href="http://www.aol.com/">AOL.com</a> &middot; <a href="http://www.prodigy.com/">Prodigy Internet</a> &middot; <a href="http://www.mindspring.com/">MindSpring</a> &middot; <a href="http://www.hotmail.com/">Hotmail</a></li>
<li><a href="http://www.retroweb.org/guestbook.html">Sign the Public RetroWeb Guestbook</a></li>
</ul>
<hr size="1">
<center>
<font size="2">Visitors since Nov 1996:</font><br>
<img src="http://www.retroweb.org/cgi-bin/counter.gif?site=cybercafe96" width="86" height="22" alt="[Hit Counter]"><br><br>
<a href="http://www.retroweb.org/status.html"><img src="http://www.retroweb.org/badges/retroweb.gif" width="88" height="31" border="0" alt="RetroWeb"></a>
&nbsp;
<img src="http://www.retroweb.org/badges/netscape.gif" width="88" height="31" border="0" alt="Netscape Now!">
&nbsp;
<img src="http://www.retroweb.org/badges/ape.gif" width="88" height="31" border="0" alt="Rust APE">
&nbsp;
<img src="http://www.retroweb.org/badges/rss.gif" width="88" height="31" border="0" alt="Live RSS">
</center>
</font>
</td>
</tr>
</table>
</center>
</body>
</html>
"##,
        )?;

        std::fs::write(
            cyber.join("specs.html"),
            r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 3.2 Final//EN">
<html>
<head><title>CyberCafe '96 -- Rig Specifications</title></head>
<body bgcolor="#C0C0C0" text="#000000" link="#0000EE" vlink="#551A8B">
<center>
<table width="580" border="2" cellpadding="8" cellspacing="0" bgcolor="#FFFFFF">
<tr bgcolor="#000080"><td><font face="Arial" color="#FFFFFF" size="4"><b>1996 Battlestation Hardware Manifest</b></font></td></tr>
<tr><td>
<table width="100%" border="1" cellpadding="5" cellspacing="0">
<tr bgcolor="#E8E8E8"><td><b>Component</b></td><td><b>Specification</b></td></tr>
<tr><td>CPU</td><td>Intel Pentium 166 MHz MMX</td></tr>
<tr><td>RAM</td><td>32 MB EDO SIMM (4x8MB)</td></tr>
<tr><td>3D Accelerator</td><td>Orchid Righteous 3D (3dfx Voodoo1 4MB)</td></tr>
<tr><td>Sound Card</td><td>Sound Blaster AWE32 PnP</td></tr>
<tr><td>Modem</td><td>U.S. Robotics Sportster 33.6k Faxmodem</td></tr>
<tr><td>Monitor</td><td>Sony Trinitron Multiscan 17sfII (1024x768 @ 75Hz)</td></tr>
<tr><td>OS &amp; Browser</td><td>Windows 95 OSR2 + Netscape Navigator 3.01 Gold</td></tr>
</table>
<p><a href="index.html">&lt;&lt; Return to CyberCafe '96 Main Page</a></p>
</td></tr></table>
</center>
</body>
</html>
"##,
        )?;
    }

    let ftp_pub = data_dir.join("ftp").join("ftp.retroweb.org").join("pub");
    std::fs::create_dir_all(&ftp_pub)?;
    remove_legacy_ftp_examples(&ftp_pub);

    let gb_path = data_dir.join("guestbook.json");
    if !gb_path.exists() {
        let initial = vec![GuestbookEntry {
            name: "SysOp".to_string(),
            browser: "Mozilla/4.08 [en] (Win98; I)".to_string(),
            homepage: "http://www.cybercafe96.org/".to_string(),
            message: "Welcome to RetroWeb! Surf classic emulated startpages powered by live RSS news feeds, or point your Windows 95/98 PC proxy to port 8080.".to_string(),
            date: "1998-11-28".to_string(),
        }];
        std::fs::write(gb_path, serde_json::to_string_pretty(&initial)?)?;
    }

    Ok(())
}

/// In-memory directory names, refreshed away from HTTP worker threads. A
/// page with 50 uncached images must not probe the same absent site 100 times.
pub(crate) struct LocalSiteRegistry {
    root: PathBuf,
    names: std::sync::Arc<std::sync::RwLock<std::collections::HashMap<String, String>>>,
}
impl LocalSiteRegistry {
    pub fn new(data_dir: &Path) -> Self {
        let root = data_dir.join("sites");
        let names = std::sync::Arc::new(std::sync::RwLock::new(Self::scan(&root).unwrap_or_default()));
        let weak = std::sync::Arc::downgrade(&names);
        let scan_root = root.clone();
        let _ = std::thread::Builder::new().name("local-site-discovery".into()).spawn(move || {
            loop {
                std::thread::sleep(std::time::Duration::from_secs(2));
                let Some(names) = weak.upgrade() else { break; };
                if let Some(fresh) = Self::scan(&scan_root) {
                    *names.write().unwrap_or_else(|e| e.into_inner()) = fresh;
                }
            }
        });
        Self { root, names }
    }
    fn scan(root: &Path) -> Option<std::collections::HashMap<String, String>> {
        let mut names = std::collections::HashMap::new();
        for entry in std::fs::read_dir(root).ok()? {
            let entry = entry.ok()?;
            if entry.path().is_dir() {
                if let Some(name) = entry.file_name().to_str() { names.insert(name.to_ascii_lowercase(), name.to_owned()); }
            }
        }
        Some(names)
    }
    pub fn resolve(&self, host: &str) -> Option<PathBuf> {
        let clean = sanitize_domain_dir(host);
        if clean.is_empty() { return None; }
        let names = self.names.read().unwrap_or_else(|e| e.into_inner());
        if let Some(name) = names.get(&clean) { return Some(self.root.join(name)); }
        let alias = clean.strip_prefix("www.").map(str::to_owned).unwrap_or_else(|| format!("www.{clean}"));
        names.get(&alias).map(|name| self.root.join(name))
    }
    // Admin imports and edits are visible immediately, without a new disk
    // scan across unrelated directories.
    pub fn note_site(&self, domain: &str, present: bool) {
        let clean = sanitize_domain_dir(domain);
        if clean.is_empty() { return; }
        let mut names = self.names.write().unwrap_or_else(|e| e.into_inner());
        if present { names.insert(clean.clone(), clean); } else { names.remove(&clean); }
    }
}

/// Serve a static or curated page from `data/sites/<host>/`.
pub async fn serve_local_site(
    state: &AppState,
    site_dir: &Path,
    host: &str,
    path_and_query: &str,
    link_mode: LinkMode,
) -> HttpResponse {
    let raw_path = path_and_query.split('?').next().unwrap_or("/");
    let decoded = percent_encoding::percent_decode_str(raw_path).decode_utf8_lossy();

    let mut target_path = site_dir.to_path_buf();
    for seg in decoded.trim_start_matches('/').split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            continue;
        }
        target_path.push(seg);
    }

    if tokio::fs::metadata(&target_path).await.is_ok_and(|m| m.is_dir()) {
        for index_name in [
            "index.html",
            "index.htm",
            "default.htm",
            "default.html",
            "home.html",
        ] {
            let cand = target_path.join(index_name);
            if tokio::fs::metadata(&cand).await.is_ok_and(|m| m.is_file()) {
                target_path = cand;
                break;
            }
        }
    }

    if tokio::fs::metadata(&target_path).await.is_ok_and(|m| m.is_dir()) {
        let html = render_directory_listing(&target_path, host, &decoded).await;
        let base_url = format!("http://{host}{}", ensure_trailing_slash(&decoded));
        let out = rewrite_archived_html(&html, &base_url, link_mode);
        state.stats.local_hits.fetch_add(1, Ordering::Relaxed);
        return HttpResponse::ok(
            "text/html; charset=iso-8859-1",
            out.into_bytes(),
            "local-archive",
        );
    }

    if !tokio::fs::metadata(&target_path).await.is_ok_and(|m| m.is_file()) {
        let with_html = PathBuf::from(format!("{}.html", target_path.display()));
        if tokio::fs::metadata(&with_html).await.is_ok_and(|m| m.is_file()) {
            target_path = with_html;
        } else {
            return HttpResponse::retro_error(
                404,
                "Not Found",
                "Local Archive File Missing",
                &format!(
                    "<code>http://{host}{}</code> is not present in <code>data/sites/{host}</code>. \
                    Use the <b>Site Manager</b> or <b>Wayback Importer</b> in RetroWeb Studio to add or restore it!",
                    html_escape(&decoded)
                ),
            );
        }
    }

    match tokio::fs::read(&target_path).await {
        Ok(bytes) => {
            state.stats.local_hits.fetch_add(1, Ordering::Relaxed);
            let guessed_mime = guess_mime_from_url(&target_path.to_string_lossy());
            // Even extensionless or misnamed files can be binary. Never feed
            // NUL-containing data through lossy UTF-8 / HTML rewriting.
            let mime = if guessed_mime == "text/html" && bytes.contains(&0) {
                "application/octet-stream"
            } else { guessed_mime };
            let base_url = format!("http://{host}{decoded}");
            if mime == "text/html" {
                let text = String::from_utf8_lossy(&bytes);
                let rewritten = rewrite_archived_html(&text, &base_url, link_mode);
                HttpResponse::ok("text/html", rewritten.into_bytes(), "local-archive")
            } else if mime == "text/css" {
                let text = String::from_utf8_lossy(&bytes);
                let rewritten = rewrite_css_urls(&text, &base_url, link_mode);
                HttpResponse::ok("text/css", rewritten.into_bytes(), "local-archive")
            } else {
                HttpResponse::ok(mime, bytes, "local-archive")
            }
        }
        Err(e) => HttpResponse::retro_error(
            500,
            "Internal Error",
            "Read Failure",
            &html_escape(&e.to_string()),
        ),
    }
}

/// Serve `ftp://<host>/<path>` requests over HTTP proxy.
pub async fn serve_ftp_over_http(
    state: &AppState,
    host: &str,
    path: &str,
    link_mode: LinkMode,
) -> HttpResponse {
    let clean_host = sanitize_domain_dir(host);
    let ftp_root = state.data_dir.join("ftp").join(&clean_host);
    if !tokio::fs::try_exists(&ftp_root).await.unwrap_or(false) {
        return HttpResponse::retro_error(
            404,
            "Not Found",
            "FTP Host Not Archived Locally",
            &format!(
                "No local FTP mirror exists at <code>data/ftp/{clean_host}/</code>.<br>\
                Try the built-in archive at <a href=\"{}\">ftp://ftp.retroweb.org/pub/</a>!",
                match link_mode {
                    LinkMode::ForwardProxy => "ftp://ftp.retroweb.org/pub/",
                    LinkMode::WebPortal => "/_proxy/ftp://ftp.retroweb.org/pub/",
                }
            ),
        );
    }

    let decoded = percent_encoding::percent_decode_str(path).decode_utf8_lossy();
    let mut target = ftp_root;
    for seg in decoded.trim_start_matches('/').split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            continue;
        }
        target.push(seg);
    }

    if decoded.eq_ignore_ascii_case("/pub/bookmark.htm") {
        let bm = render_netscape_bookmarks_file(state).await;
        return HttpResponse::ok("text/html", bm.into_bytes(), "ftp-gateway").with_header(
            "Content-Disposition",
            "attachment; filename=\"BOOKMARK.HTM\"",
        );
    }

    if tokio::fs::metadata(&target).await.is_ok_and(|m| m.is_file()) {
        if let Ok(bytes) = tokio::fs::read(&target).await {
            let mime = guess_mime_from_url(&target.to_string_lossy());
            return HttpResponse::ok(mime, bytes, "ftp-gateway");
        }
    }

    if tokio::fs::metadata(&target).await.is_ok_and(|m| m.is_dir()) {
        let mut rows = String::new();
        let icon_folder = icon_url("folder", link_mode);
        let icon_doc = icon_url("doc", link_mode);

        if decoded != "/" && !decoded.is_empty() {
            let parent_href = match link_mode {
                LinkMode::ForwardProxy => format!("ftp://{clean_host}/"),
                LinkMode::WebPortal => format!("/_proxy/ftp://{clean_host}/"),
            };
            rows.push_str(&format!(
                "<img src=\"{icon_folder}\" width=\"16\" height=\"16\" border=\"0\"> <a href=\"{parent_href}\">[Parent Directory]</a>\r\n"
            ));
        }

        if let Ok(mut rd) = tokio::fs::read_dir(&target).await {
            while let Ok(Some(ent)) = rd.next_entry().await {
                let name = ent.file_name().to_string_lossy().into_owned();
                let md = ent.metadata().await.ok();
                let is_dir = md.as_ref().map(|m| m.is_dir()).unwrap_or(false);
                let size = md.as_ref().map(|m| m.len()).unwrap_or(0);
                let base_p = ensure_trailing_slash(&decoded);
                let raw_u = format!(
                    "ftp://{clean_host}{base_p}{name}{}",
                    if is_dir { "/" } else { "" }
                );
                let href = match link_mode {
                    LinkMode::ForwardProxy => raw_u,
                    LinkMode::WebPortal => format!("/_proxy/{raw_u}"),
                };
                let icon = if is_dir { &icon_folder } else { &icon_doc };
                let label = if is_dir {
                    format!("{name}/")
                } else {
                    name.clone()
                };
                let sz_col = if is_dir {
                    "     <DIR>".to_string()
                } else {
                    format!("{:>8} B", size)
                };
                rows.push_str(&format!(
                    "<img src=\"{icon}\" width=\"16\" height=\"16\" border=\"0\"> <a href=\"{href}\">{label:<28}</a> {sz_col}\r\n"
                ));
            }
        }

        if decoded.trim_end_matches('/') == "/pub" {
            let raw_bm = format!("ftp://{clean_host}/pub/BOOKMARK.HTM");
            let href = match link_mode {
                LinkMode::ForwardProxy => raw_bm,
                LinkMode::WebPortal => format!("/_proxy/{raw_bm}"),
            };
            rows.push_str(&format!(
                "<img src=\"{icon_doc}\" width=\"16\" height=\"16\" border=\"0\"> <a href=\"{href}\">{:<28}</a> {:>8}\r\n",
                "BOOKMARK.HTM",
                "DYNAMIC"
            ));
        }

        let html = format!(
            "<!DOCTYPE HTML PUBLIC \"-//W3C//DTD HTML 3.2 Final//EN\">\r\n\
<html><head><title>FTP Directory: ftp://{clean_host}{decoded}</title></head>\r\n\
<body bgcolor=\"#FFFFFF\" text=\"#000000\" link=\"#0000EE\" vlink=\"#551A8B\">\r\n\
<h2>FTP Directory of <code>ftp://{clean_host}{}</code></h2>\r\n\
<hr size=\"1\" noshade>\r\n\
<pre>\r\n{rows}</pre>\r\n\
<hr size=\"1\" noshade>\r\n\
<font size=\"2\"><i>RetroWeb Anonymous FTP-over-HTTP Gateway &middot; <a href=\"{}\">MSN Start</a></i></font>\r\n\
</body></html>\r\n",
            html_escape(&decoded),
            match link_mode {
                LinkMode::ForwardProxy => "http://www.msn.com/",
                LinkMode::WebPortal => "/_proxy/http://www.msn.com/",
            }
        );
        return HttpResponse::ok("text/html", html.into_bytes(), "ftp-gateway");
    }

    HttpResponse::retro_error(
        404,
        "Not Found",
        "FTP File Not Found",
        "Requested FTP item does not exist.",
    )
}

fn icon_url(kind: &str, mode: LinkMode) -> String {
    let raw = format!("http://www.retroweb.org/icons/{kind}.gif");
    match mode {
        LinkMode::ForwardProxy => raw,
        LinkMode::WebPortal => format!("/_proxy/{raw}"),
    }
}

pub async fn render_netscape_bookmarks_file(state: &AppState) -> String {
    let settings = state.settings.read().await.clone();
    let local_sites = list_local_sites(&state.data_dir).await;

    let mut items = String::new();
    items.push_str("    <DT><H3>Classic Emulated Startpages</H3>\r\n    <DL><p>\r\n");
    for (url, name) in [
        (
            "http://www.msn.com/",
            "MSN.com -- The Microsoft Network (Live RSS News & Weather)",
        ),
        ("http://www.yahoo.com/", "Yahoo! Internet Directory"),
        ("http://www.google.com/", "Google"),
        (
            "http://www.aol.com/",
            "AOL.COM -- America Online on the Web & AOL NetMail",
        ),
        (
            "http://www.prodigy.com/",
            "Prodigy Internet Personal Start Page & Mail",
        ),
        (
            "http://www.mindspring.com/",
            "MindSpring -- 1998 Subscriber Start Page & PostOffice",
        ),
        (
            "http://home.netscape.com/",
            "Netscape Netcenter -- 1999 Netcenter & 2004 Netscape.com Portals",
        ),
        (
            "http://www.hotmail.com/",
            "MSN Hotmail -- Free Web-Based E-Mail",
        ),
        (
            "http://www.retroweb.org/guestbook.html",
            "RetroWeb Public Guestbook",
        ),
        (
            "http://www.retroweb.org/status.html",
            "RetroWeb Proxy Diagnostics & Setup",
        ),
        (
            "ftp://ftp.retroweb.org/pub/",
            "RetroWeb Anonymous FTP Software Pub",
        ),
    ] {
        items.push_str(&format!("        <DT><A HREF=\"{url}\">{name}</A>\r\n"));
    }
    items.push_str("    </DL><p>\r\n");

    if !local_sites.is_empty() {
        items.push_str("    <DT><H3>Locally Hosted Sites</H3>\r\n    <DL><p>\r\n");
        for s in local_sites {
            items.push_str(&format!(
                "        <DT><A HREF=\"http://{0}/\">{0} (Local Archive)</A>\r\n",
                html_escape(&s.domain)
            ));
        }
        items.push_str("    </DL><p>\r\n");
    }

    items.push_str("    <DT><H3>Curated 1990s Archives</H3>\r\n    <DL><p>\r\n");
    for r in &settings.domain_rules {
        if r.mode != DomainMode::Block {
            let label = if r.title.is_empty() {
                &r.domain
            } else {
                &r.title
            };
            items.push_str(&format!(
                "        <DT><A HREF=\"http://{}/\">{} [{}]</A>\r\n",
                html_escape(&r.domain),
                html_escape(label),
                html_escape(&r.era)
            ));
        }
    }
    items.push_str("    </DL><p>\r\n");

    format!(
        "<!DOCTYPE NETSCAPE-Bookmark-file-1>\r\n\
<!-- Automatically generated by RetroWeb -->\r\n\
<TITLE>RetroWeb Bookmarks</TITLE>\r\n\
<H1>RetroWeb Bookmarks</H1>\r\n\
<DL><p>\r\n\
{items}</DL><p>\r\n"
    )
}

async fn render_directory_listing(dir: &Path, host: &str, req_path: &str) -> String {
    let mut list = String::new();
    let prefix = ensure_trailing_slash(req_path);
    if let Ok(mut rd) = tokio::fs::read_dir(dir).await {
        while let Ok(Some(ent)) = rd.next_entry().await {
            let name = ent.file_name().to_string_lossy().into_owned();
            let is_dir = ent.metadata().await.map(|m| m.is_dir()).unwrap_or(false);
            let slash = if is_dir { "/" } else { "" };
            list.push_str(&format!(
                "<li><a href=\"http://{host}{prefix}{name}{slash}\">{name}{slash}</a></li>\r\n"
            ));
        }
    }
    format!(
        "<!DOCTYPE HTML PUBLIC \"-//W3C//DTD HTML 3.2 Final//EN\">\r\n\
<html><head><title>Index of {req_path}</title></head>\r\n\
<body bgcolor=\"#FFFFFF\" text=\"#000000\"><h2>Index of http://{host}{req_path}</h2><hr><ul>{list}</ul><hr></body></html>"
    )
}

pub fn ensure_trailing_slash(p: &str) -> String {
    if p.ends_with('/') {
        p.to_string()
    } else {
        format!("{p}/")
    }
}

// ── File Manager CRUD Helpers ────────────────────────────────────────────────

pub async fn list_local_sites(data_dir: &Path) -> Vec<LocalSiteSummary> {
    let data_dir = data_dir.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let sites_root = data_dir.join("sites");
        let mut out = Vec::new();
        let Ok(rd) = std::fs::read_dir(sites_root) else { return out; };
        for ent in rd.flatten() {
            if ent.metadata().map(|m| m.is_dir()).unwrap_or(false) {
                let domain = ent.file_name().to_string_lossy().into_owned();
                let files = collect_files_recursive(&ent.path());
                out.push(LocalSiteSummary { domain, file_count: files.len(), total_bytes: files.iter().map(|f| f.1).sum() });
            }
        }
        out.sort_by(|a, b| a.domain.cmp(&b.domain));
        out
    }).await.unwrap_or_default()
}

pub fn list_site_files(data_dir: &Path, domain: &str) -> Result<Vec<SiteFileEntry>> {
    let clean = sanitize_domain_dir(domain);
    if clean.is_empty() {
        bail!("invalid domain");
    }
    let root = data_dir.join("sites").join(&clean);
    if !root.exists() {
        return Ok(Vec::new());
    }
    let raw = collect_files_recursive(&root);
    let mut entries: Vec<SiteFileEntry> = raw
        .into_iter()
        .filter_map(|(full, size)| {
            let rel = full
                .strip_prefix(&root)
                .ok()?
                .to_string_lossy()
                .replace('\\', "/");
            let editable = is_text_editable(&rel);
            Some(SiteFileEntry {
                path: rel,
                size,
                editable,
            })
        })
        .collect();
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(entries)
}

pub async fn read_site_text_file(data_dir: &Path, domain: &str, rel_path: &str) -> Result<String> {
    let full = safe_site_file_path(data_dir, domain, rel_path)?;
    let bytes = tokio::fs::read(&full)
        .await
        .with_context(|| format!("could not read {}", full.display()))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub async fn write_site_file_bytes(
    data_dir: &Path,
    domain: &str,
    rel_path: &str,
    content: &[u8],
) -> Result<String> {
    let full = safe_site_file_path(data_dir, domain, rel_path)?;
    if let Some(parent) = full.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    tokio::fs::write(&full, content).await?;
    let root = data_dir.join("sites").join(sanitize_domain_dir(domain));
    Ok(full
        .strip_prefix(&root)
        .unwrap_or(&full)
        .to_string_lossy()
        .replace('\\', "/"))
}

pub async fn delete_site_file(data_dir: &Path, domain: &str, rel_path: &str) -> Result<()> {
    let full = safe_site_file_path(data_dir, domain, rel_path)?;
    if full.is_file() {
        tokio::fs::remove_file(&full).await?;
    }
    Ok(())
}

pub async fn delete_entire_site(data_dir: &Path, domain: &str) -> Result<()> {
    let clean = sanitize_domain_dir(domain);
    if clean.is_empty() {
        bail!("invalid domain");
    }
    let root = data_dir.join("sites").join(&clean);
    if root.is_dir() {
        tokio::fs::remove_dir_all(&root).await?;
    }
    Ok(())
}

pub(crate) fn safe_site_file_path(data_dir: &Path, domain: &str, rel_path: &str) -> Result<PathBuf> {
    let clean_domain = sanitize_domain_dir(domain);
    if clean_domain.is_empty() {
        bail!("invalid domain name");
    }
    let mut out = data_dir.join("sites").join(&clean_domain);
    let mut added = 0usize;
    for seg in rel_path.replace('\\', "/").split('/') {
        let s = seg.trim();
        if s.is_empty() || s == "." {
            continue;
        }
        if s == ".." || s.contains('\0') {
            bail!("path traversal not allowed");
        }
        out.push(s);
        added += 1;
    }
    if added == 0 {
        out.push("index.html");
    }
    Ok(out)
}

fn collect_files_recursive(dir: &Path) -> Vec<(PathBuf, u64)> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return out;
    };
    for ent in rd.flatten() {
        let p = ent.path();
        if let Ok(md) = ent.metadata() {
            if md.is_dir() {
                out.extend(collect_files_recursive(&p));
            } else if md.is_file() {
                out.push((p, md.len()));
            }
        }
    }
    out
}

fn is_text_editable(path: &str) -> bool {
    let low = path.to_ascii_lowercase();
    [
        ".html", ".htm", ".txt", ".css", ".js", ".xml", ".json", ".cgi", ".pl", ".shtml", ".nfo",
        ".diz",
    ]
    .iter()
    .any(|ext| low.ends_with(ext))
}


#[cfg(test)]
mod ftp_seed_tests {
    use super::*;
    #[test]
    fn only_unchanged_generated_ftp_examples_are_removed() {
        let dir = std::env::temp_dir().join(format!("retroweb-ftp-seed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        seed_default_sites_if_missing(&dir).unwrap();
        let ftp = dir.join("ftp/ftp.retroweb.org/pub");
        assert_eq!(std::fs::read_dir(&ftp).unwrap().count(), 0);
        std::fs::write(ftp.join("README.TXT"), LEGACY_FTP_README).unwrap();
        std::fs::write(ftp.join("WIN95_SETUP.TXT"), "My own settings").unwrap();
        std::fs::write(ftp.join("my-file.txt"), "Keep this").unwrap();
        seed_default_sites_if_missing(&dir).unwrap();
        assert!(!ftp.join("README.TXT").exists());
        assert_eq!(std::fs::read_to_string(ftp.join("WIN95_SETUP.TXT")).unwrap(), "My own settings");
        assert_eq!(std::fs::read_to_string(ftp.join("my-file.txt")).unwrap(), "Keep this");
        std::fs::write(ftp.join("WIN95_SETUP.TXT"), LEGACY_FTP_SETUP).unwrap();
        seed_default_sites_if_missing(&dir).unwrap();
        assert!(!ftp.join("WIN95_SETUP.TXT").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
