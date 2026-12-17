//! Dynamic 1990s Emulated Startpages & RetroWeb Node Services:
//! - `google.com` / `www.google.com` (period layout: home, results, IE search band)
//! - `yahoo.com` / `www.yahoo.com` / `my.yahoo.com` (Yahoo! 1996/97 Directory + Yahoo! News)
//! - `msn.com` / `www.msn.com` / `home.microsoft.com` (MSN.com 1998/99 Portal + Hotmail + Live RSS News + Weather)
//! - `prodigy.com` / `www.prodigy.com` / `prodigy.net` / `www.prodigy.net` (Prodigy Internet + Personal Mail + Member BBS)
//! - `aol.com` / `www.aol.com` (archived 1999 and 2004 AOL.COM + local Mail and News)
//! - `mindspring.com` / `www.mindspring.com` / `mindspring.net` / `www.mindspring.net` (MindSpring ISP 1998 Startpage)
//! - `retroweb.org` / `www.retroweb.org` / `retroweb.local` (Shared Guestbook, Diagnostics, Badges & Counter)

#[path = "aim_today.rs"]
mod aim_today;
#[path = "google_site.rs"]
mod google_site;
#[path = "xfire_ad.rs"]
mod xfire_ad;

pub(crate) async fn route_aim_today(state: &AppState, host: &str, path: &str, req: &ParsedRequest, mode: LinkMode) -> Option<HttpResponse> {
    aim_today::route(state, host, path, req, mode).await
}
pub(crate) async fn route_xfire_ad(state: &AppState, host: &str, path: &str, req: &ParsedRequest, mode: LinkMode) -> Option<HttpResponse> {
    xfire_ad::route(state, host, path, req, mode).await
}

#[path = "aol_home.rs"]
mod aol_home;
#[path = "aol_sections.rs"]
mod aol_sections;
#[path = "netscape_home.rs"]
mod netscape_home;

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crate::config::{AppState, DomainMode, WeatherSnapshot};
use crate::html_retro::LinkMode;
use crate::http_wire::{html_escape, HttpResponse, ParsedRequest};
use crate::img_retro::{
    render_badge_88x31_gif, render_embedded_asset_gif, render_icon_16x16_gif,
    render_led_counter_gif, render_portal_logo_gif,
};
use crate::local_sites::{list_local_sites, render_netscape_bookmarks_file, GuestbookEntry};
use crate::rss_feeds::{ensure_feeds_fresh, get_or_fetch_article_paragraphs, NewsArticle};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartpageKind {
    Google,
    Yahoo,
    Msn,
    Prodigy,
    Aol,
    MindSpring,
    Netscape,
    RetroWebNode,
}

impl StartpageKind {
    pub fn config_slug(self) -> Option<&'static str> {
        match self {
            Self::Google => Some("google"),
            Self::Yahoo => Some("yahoo"),
            Self::Msn => Some("msn"),
            Self::Prodigy => Some("prodigy"),
            Self::Aol => Some("aol"),
            Self::MindSpring => Some("mindspring"),
            Self::Netscape => Some("netscape"),
            Self::RetroWebNode => None,
        }
    }
}

/// Match a host to one of the 6 emulated startpages (or `retroweb.org` shared utility host).
pub fn classify_host(host: &str) -> Option<StartpageKind> {
    let h = host.trim().to_ascii_lowercase();
    match h.as_str() {
        "google.com" | "www.google.com" => Some(StartpageKind::Google),
        "yahoo.com" | "www.yahoo.com" | "my.yahoo.com" | "news.yahoo.com" => {
            Some(StartpageKind::Yahoo)
        }
        "msn.com" | "www.msn.com" | "home.microsoft.com" | "msnbc.com" | "www.msnbc.com" | "search.msn.com" | "www.search.msn.com" | "auto.search.msn.com" | "ie.search.msn.com" => {
            Some(StartpageKind::Msn)
        }
        "prodigy.com" | "www.prodigy.com" | "prodigy.net" | "www.prodigy.net"
        | "pages.prodigy.net" => Some(StartpageKind::Prodigy),
        "aol.com" | "www.aol.com" => Some(StartpageKind::Aol),
        "mindspring.com" | "www.mindspring.com" | "mindspring.net" | "www.mindspring.net"
        | "mindscape.com" | "www.mindscape.com" => Some(StartpageKind::MindSpring),
        "home.netscape.com" | "www.home.netscape.com" | "netscape.com" | "www.netscape.com"
        | "search.netscape.com" | "directory.netscape.com" | "news.netscape.com"
        | "my.netscape.com" | "webmail.netscape.com" | "dailynews.netscape.com" => {
            Some(StartpageKind::Netscape)
        }
        "retroweb.org" | "www.retroweb.org" | "retroweb.local" | "status.retroweb.org" => {
            Some(StartpageKind::RetroWebNode)
        }
        _ => None,
    }
}

/// Check if `host` should be served by our dynamic 1990s startpage emulator (respecting runtime toggles).
pub async fn resolve_active_startpage(state: &AppState, host: &str) -> Option<StartpageKind> {
    let kind = classify_host(host)?;
    if let Some(slug) = kind.config_slug() {
        let enabled = state.settings.read().await.is_startpage_enabled(slug);
        if !enabled {
            return None;
        }
    }
    Some(kind)
}

/// True when a google.com request is for a page this module does not emulate.
/// Those paths go to the normal pipeline instead of being invented locally, so
/// about.html / advanced_search / help.html come back from the archive.
pub fn google_path_not_emulated(host: &str, path_and_query: &str) -> bool {
    let path = path_and_query.split('?').next().unwrap_or("/");
    matches!(host, "google.com" | "www.google.com") && !google_site::google_serves_path(path)
}

/// Serve an emulated 1990s startpage or shared `retroweb.org` CGI/GIF endpoint.
pub async fn serve_emulated_startpage(
    state: &AppState,
    kind: StartpageKind,
    host: &str,
    req: &ParsedRequest,
    path_and_query: &str,
    client_addr: &str,
    link_mode: LinkMode,
) -> HttpResponse {
    let (raw_path, raw_query) = match path_and_query.split_once('?') {
        Some((p, q)) => (p, q),
        None => (path_and_query, ""),
    };
    let path = if raw_path.is_empty() { "/" } else { raw_path };
    let params = parse_query(raw_query);
    let lower_path = path.to_ascii_lowercase();
    // Search pane URLs are intentionally narrow and independent of the full-width portal.
    if kind == StartpageKind::Msn {
        let pane = (host.eq_ignore_ascii_case("ie.search.msn.com") && (lower_path.ends_with("/srchasst/srchasst.htm") || lower_path.ends_with("/srchasst/")))
            || ((host.eq_ignore_ascii_case("search.msn.com") || host.eq_ignore_ascii_case("www.search.msn.com")) && (lower_path == "/spbasic.htm" || lower_path.contains("/searchpane/")))
            || (host.eq_ignore_ascii_case("home.microsoft.com") && lower_path == "/search/lobby/search.asp");
        if pane { return render_ie_search_pane(state, &params, link_mode, req.header("user-agent")).await; }
        if host.eq_ignore_ascii_case("ie.search.msn.com") && (lower_path.ends_with("/srchasst/srchcust.htm") || lower_path.ends_with("/srchasst/autosrch.htm")) {
            return render_ie_search_settings(link_mode);
        }
        if host.eq_ignore_ascii_case("home.microsoft.com") && (lower_path == "/access/autosearch.asp" || lower_path == "/access/allinone.asp") {
            let mut p = params.clone();
            if let Some((_, q)) = params.iter().find(|(key, _)| key.eq_ignore_ascii_case("p")) { p.insert("q".into(), q.clone()); }
            return if windows_xp_or_newer(req.header("user-agent").unwrap_or("")) { render_msn_search_2003(state, path, &p, link_mode).await } else { render_msn_search(state, path, &p, link_mode).await }.with_header("Vary", "User-Agent");
        }
        if host.eq_ignore_ascii_case("auto.search.msn.com") && params.iter().any(|(k,v)| k.eq_ignore_ascii_case("prov") && v.eq_ignore_ascii_case("gogl")) {
            let q = params.iter().find(|(k,_)| k.eq_ignore_ascii_case("mt")).map(|(_,v)| v.as_str()).unwrap_or("");
            return HttpResponse::redirect(href(&format!("http://www.google.com/search?q={}", url_encode(q)), link_mode), "ie-autosearch-google");
        }
    }

    // Universal GIF/CGI endpoints available on every startpage host AND retroweb.org
    if let Some(asset_name) = path
        .strip_prefix("/assets/")
        .and_then(|s| s.strip_suffix(".gif"))
    {
        if let Some(gif) = render_embedded_asset_gif(asset_name) {
            return HttpResponse::ok("image/gif", gif, "emulated-startpage");
        }
    }
    if let Some(logo_name) = path
        .strip_prefix("/logos/")
        .and_then(|s| s.strip_suffix(".gif"))
    {
        return HttpResponse::ok(
            "image/gif",
            render_portal_logo_gif(logo_name),
            "emulated-startpage",
        );
    }
    if let Some(badge_name) = path
        .strip_prefix("/badges/")
        .and_then(|s| s.strip_suffix(".gif"))
    {
        return HttpResponse::ok(
            "image/gif",
            render_badge_88x31_gif(badge_name),
            "emulated-startpage",
        );
    }
    if let Some(icon_name) = path
        .strip_prefix("/icons/")
        .and_then(|s| s.strip_suffix(".gif"))
    {
        return HttpResponse::ok(
            "image/gif",
            render_icon_16x16_gif(icon_name),
            "emulated-startpage",
        );
    }
    if path == "/cgi-bin/counter.gif" {
        let site = params.get("site").map(|s| s.as_str()).unwrap_or(host);
        let next_val = state.bump_hit_counter(site).await;
        return HttpResponse::ok(
            "image/gif",
            render_led_counter_gif(next_val),
            "emulated-startpage",
        );
    }

    state.stats.startpage_hits.fetch_add(1, Ordering::Relaxed);

    match kind {
        StartpageKind::Google => render_google(state, path, &params, link_mode).await,
        StartpageKind::Yahoo => render_yahoo(state, path, &params, link_mode).await,
        StartpageKind::Msn if host.eq_ignore_ascii_case("search.msn.com") || host.eq_ignore_ascii_case("www.search.msn.com") || host.eq_ignore_ascii_case("auto.search.msn.com") => {
            // IE address-bar AutoSearch supplies its text as MT, not q.
            // Normalize only for this host, leaving regular MSN search unchanged.
            let mut search_params = params;
            if host.eq_ignore_ascii_case("auto.search.msn.com") {
                if let Some((_, value)) = search_params.iter().find(|(key, _)| key.eq_ignore_ascii_case("mt")) {
                    let value = value.clone();
                    search_params.insert("q".to_string(), value);
                }
            }
            let response = if windows_xp_or_newer(req.header("user-agent").unwrap_or("")) {
                render_msn_search_2003(state, path, &search_params, link_mode).await
            } else {
                render_msn_search(state, path, &search_params, link_mode).await
            };
            response.with_header("Vary", "User-Agent")
        },
        StartpageKind::Msn => render_msn(state, path, &params, link_mode, req.header("user-agent")).await,
        StartpageKind::Prodigy => render_prodigy(state, req, path, &params, link_mode).await,
        StartpageKind::Aol => render_aol(state, path, &params, link_mode, req.header("user-agent")).await,
        StartpageKind::MindSpring => render_mindspring(state, path, &params, link_mode).await,
        StartpageKind::Netscape => netscape_home::route(
            state,
            host,
            path,
            &params,
            link_mode,
            req.header("user-agent"),
        )
        .await,
        StartpageKind::RetroWebNode => {
            render_retroweb_node(state, req, path, &params, client_addr, link_mode).await
        }
    }
}

// Lightweight Explorer-bar HTML. Forms and result links remain usable without
// JavaScript in IE 4–6; _main is IE's main browsing pane in forward-proxy mode.
async fn render_ie_search_pane(state: &AppState, params: &HashMap<String,String>, mode: LinkMode, user_agent: Option<&str>) -> HttpResponse {
    let query = params.iter().find(|(k,_)| k.eq_ignore_ascii_case("q") || k.eq_ignore_ascii_case("mt")).map(|(_,v)| v.trim()).unwrap_or("");
    let hits = if query.is_empty() { Vec::new() } else { run_unified_search(state, query, mode).await };
    let (endpoint, name, bg) = ("http://ie.search.msn.com/en-us/srchasst/srchasst.htm", "MSN Search", "#e9f2ff");
    let (action, hidden) = form_target(endpoint, mode);
    let is_ie_mac = user_agent.unwrap_or("").to_ascii_lowercase().contains("mac");
    let target = if mode == LinkMode::ForwardProxy && !is_ie_mac { " target=\"_main\"" } else { "" };
    let mut results = String::new();
    if !query.is_empty() {
        results.push_str(&format!("<hr><b>Results for {}</b>", html_escape(query)));
        for hit in hits.iter().take(20) {
            let source = if hit.badge == "ProtoWeb" { "<br>ProtoWeb" } else { "" };
            results.push_str(&format!("<p><a href=\"{}\"{}>{}</a><br><font size=\"1\">{}{}</font></p>",html_escape(&hit.href),target,html_escape(&hit.title),html_escape(&hit.snippet),source));
        }
        if hits.is_empty() { results.push_str("<p>No results found.</p>"); }
    }
    let settings = format!("<p><a href=\"{}\">Customize search</a></p>",href("http://ie.search.msn.com/en-us/srchasst/srchcust.htm",mode));
    let body = format!(r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 3.2 Final//EN"><html><head><title>{name}</title><meta http-equiv="Content-Type" content="text/html; charset=utf-8"></head><body bgcolor="{bg}" link="#0000cc" text="#000000"><font face="Arial,Helvetica" size="2"><b>{name}</b><hr><form method="GET" action="{action}" target="_self">{hidden}<b>Search the Web:</b><br><input type="text" name="q" size="17" value="{query}"><br><input type="submit" value="Search"></form>{results}{settings}</font></body></html>"##,
        name=name,bg=bg,action=html_escape(&action),hidden=hidden,query=html_escape(query),results=results,settings=settings);
    HttpResponse::ok("text/html; charset=utf-8",body.into_bytes(),"ie-msn-search-pane")
}

// Explicitly initiated client-side setting changes use IE's own Search Assistant
// object. If unavailable/blocked, explain instead of silently pretending to save.
fn render_ie_search_settings(mode: LinkMode) -> HttpResponse {
    let back = href("http://ie.search.msn.com/en-us/srchasst/srchasst.htm",mode);
    let html = format!(r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 3.2 Final//EN"><html><head><title>Customize Internet Search</title><script language="JavaScript">
function loadSettings() {{ try {{ if (saOC.ASProvider == 'gogl') document.settings.provider.selectedIndex=1; }} catch(e) {{}} }}
function saveSettings() {{ try {{ saOC.ASProvider=document.settings.provider.value; alert('Internet Explorer search provider saved.'); }} catch(e) {{ alert('Internet Explorer did not allow access to its search settings. Use Internet Options or your existing search settings instead.'); }} return false; }}
</script></head><body bgcolor="#e9f2ff" onload="loadSettings()"><font face="Arial" size="2"><object id="saOC" classid="clsid:B45FF030-4447-11D2-85DE-00C04FA35C89" width="0" height="0"></object><b>Customize Internet Search</b><p>Select the address-bar search provider:</p><form name="settings" onsubmit="return saveSettings()"><select name="provider"><option value="msn">MSN Search</option><option value="gogl">Google</option></select><br><input type="submit" value="Save"></form><p>Requires Internet Explorer's Search Assistant control and permission to change browser settings.</p><a href="{back}">Back to Search</a></font></body></html>"##,back=html_escape(&back));
    HttpResponse::ok("text/html; charset=utf-8",html.into_bytes(),"ie-search-settings")
}

// ═════════════════════════════════════════════════════════════════════════════
// 1. GOOGLE! BETA (1998) — google.com / www.google.com
// ═════════════════════════════════════════════════════════════════════════════

async fn render_google(
    state: &AppState,
    path: &str,
    params: &HashMap<String, String>,
    mode: LinkMode,
) -> HttpResponse {
    // The period image set, served at the paths the markup already references.
    if let Some(resp) = google_site::google_asset_response(path) {
        return resp;
    }
    // Explorer's search band asks for the same results without a document shell.
    let pane = path == "/ie"
        || (path == "/search"
            && params.get("output").map(|v| v.eq_ignore_ascii_case("ie")).unwrap_or(false));
    if pane {
        return render_google_pane(state, params, mode).await;
    }
    // Classic IE integration also used /keyword/<escaped terms>.
    let query = if let Some(keyword) = path.strip_prefix("/keyword/") {
        let spaced = keyword.replace('+', " ");
        percent_encoding::percent_decode_str(&spaced)
            .decode_utf8_lossy()
            .into_owned()
    } else {
        params.get("q").cloned().unwrap_or_default()
    };
    if query.trim().is_empty() {
        return google_page(google_site::google_home("www.google.com"));
    }
    let started = std::time::Instant::now();
    let hits = run_unified_search(state, &query, mode).await;
    let secs = format!("{:.2}", started.elapsed().as_secs_f64());
    let start = params
        .get("start")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0)
        .min(990)
        / 10
        * 10;
    let total = hits.len();
    let page: Vec<&SearchHit> = hits.iter().skip(start).take(10).collect();
    let lucky = params.contains_key("btnI") || params.get("lucky").map(|v| v == "1").unwrap_or(false);
    if lucky {
        if let Some(first) = page.first() {
            return HttpResponse::redirect(first.href.clone(), "startpage-google-lucky");
        }
    }
    let items: Vec<google_site::GItem> = page
        .iter()
        .map(|h| google_site::GItem {
            url: h.href.clone(), // already mode-aware: the engine applied href(_, mode)
            title: h.title.clone(),
            snippet: h.snippet.clone(),
            display: h.display_url.clone(),
            badge: h.badge.clone(),
        })
        .collect();
    google_page(google_site::google_results(&query, start, &items, total, &secs, true, true))
}

/// These pages are served as ISO-8859-1, as the period page declared.
fn google_page(html: String) -> HttpResponse {
    HttpResponse::ok(
        "text/html; charset=ISO-8859-1",
        html.into_bytes(),
        "startpage-google",
    )
}

/// The IE Search Band: the same fragments without the document shell.
/// Google's result links are taken from SearchHit.href verbatim: run_unified_search
/// resolves each hit for the active link mode already (startpages.rs:2015), so calling
/// href() again here would produce /_proxy//_proxy/... and the click would 502.
async fn render_google_pane(
    state: &AppState,
    params: &HashMap<String, String>,
    mode: LinkMode,
) -> HttpResponse {
    let query = params.get("q").cloned().unwrap_or_default();
    if query.trim().is_empty() {
        return google_page(String::from(
            "<form method=GET action=/search><font face=arial,sans-serif size=-1>Search the web using Google<br>\n<INPUT type=text name=q size=31 maxlength=256 value=\"\">\n<INPUT type=submit name=btnG VALUE=\"Google Search\"></font></form>\n",
        ));
    }
    let started = std::time::Instant::now();
    let hits = run_unified_search(state, &query, mode).await;
    let secs = format!("{:.2}", started.elapsed().as_secs_f64());
    let items: Vec<google_site::GItem> = hits
        .iter()
        .take(10)
        .map(|h| google_site::GItem {
            url: h.href.clone(), // already mode-aware: the engine applied href(_, mode)
            title: h.title.clone(),
            snippet: h.snippet.clone(),
            display: h.display_url.clone(),
            badge: h.badge.clone(),
        })
        .collect();
    let n = items.len();
    google_page(google_site::google_results(&query, 0, &items, n, &secs, false, false))
}

// ═════════════════════════════════════════════════════════════════════════════
// 2. YAHOO! (1996/1997) — yahoo.com / www.yahoo.com
// ═════════════════════════════════════════════════════════════════════════════

async fn render_yahoo(
    state: &AppState,
    path: &str,
    params: &HashMap<String, String>,
    mode: LinkMode,
) -> HttpResponse {
    let articles = ensure_feeds_fresh(state).await;

    // Yahoo! Search delegates or renders Yahoo-styled search
    if let Some(q) = params
        .get("p")
        .or_else(|| params.get("q"))
        .filter(|s| !s.trim().is_empty())
    {
        let hits = run_unified_search(state, q, mode).await;
        let mut list = String::new();
        for h in hits.iter().take(20) {
            list.push_str(&format!(
                "<li><a href=\"{href}\"><b>{title}</b></a> -- {desc} <font size=\"1\" color=\"#006600\">[{badge}]</font></li>\r\n",
                href = html_escape(&h.href),
                title = html_escape(&h.title),
                desc = html_escape(&h.snippet),
                badge = html_escape(&h.badge),
            ));
        }
        let (action, hidden) = form_target("http://www.yahoo.com/search", mode);
        let html = format!(
            r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 3.2 Final//EN">
<html><head><title>Yahoo! Search Results for {q_esc}</title></head>
<body bgcolor="#FFFFFF" text="#000000" link="#0000EE" vlink="#551A8B">
<center><a href="{home}"><img src="{logo}" width="256" height="68" border="0" alt="Yahoo!"></a>
<form method="GET" action="{action}">{hidden}
<input type="text" name="p" size="34" value="{q_esc}"> <input type="submit" value="Yahoo! Search">
</form></center>
<hr size="1" noshade>
<font face="Arial, Helvetica" size="3"><b>Yahoo! Matches for "<u>{q_esc}</u>" ({cnt} found):</b></font>
<ul><font face="Times New Roman, Times" size="3">{list}</font></ul>
{bar}
</body></html>"##,
            q_esc = html_escape(q),
            home = href("http://www.yahoo.com/", mode),
            logo = href("http://www.yahoo.com/logos/yahoo.gif", mode),
            action = action,
            hidden = hidden,
            cnt = hits.len(),
            list = list,
            bar = startpage_footer_bar(mode),
        );
        return HttpResponse::ok(
            "text/html; charset=utf-8",
            html.into_bytes(),
            "startpage-yahoo",
        );
    }

    // Yahoo! News Reader (`/news?id=...` or `/news`)
    if path.starts_with("/news") {
        if let Some(id) = params.get("id") {
            if let Some(art) = articles.iter().find(|a| &a.id == id) {
                return render_portal_article_page(
                    state,
                    art,
                    "Yahoo! News",
                    "#990000",
                    "#FFFFCC",
                    "http://www.yahoo.com/",
                    "http://www.yahoo.com/news",
                    "http://www.yahoo.com/logos/yahoo.gif",
                    mode,
                    "startpage-yahoo",
                )
                .await;
            }
        }
        let cat_filter = params.get("cat").map(|s| s.as_str()).unwrap_or("");
        let mut rows = String::new();
        for art in articles
            .iter()
            .filter(|a| cat_filter.is_empty() || a.category.eq_ignore_ascii_case(cat_filter))
            .take(30)
        {
            let art_href = href(&format!("http://www.yahoo.com/news?id={}", art.id), mode);
            rows.push_str(&format!(
                "<p>&bull; <a href=\"{art_href}\"><b>{title}</b></a> <font size=\"2\" color=\"#666666\">({src} - {pubd})</font><br>\r\n\
                <font size=\"2\">{sum}</font></p>\r\n",
                title = html_escape(&art.title),
                src = html_escape(&art.source_name),
                pubd = html_escape(&art.published),
                sum = html_escape(&art.summary),
            ));
        }
        let html = format!(
            r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 3.2 Final//EN">
<html><head><title>Yahoo! News -- Top Headlines</title></head>
<body bgcolor="#FFFFFF" text="#000000" link="#0000EE" vlink="#551A8B">
<center><a href="{home}"><img src="{logo}" width="256" height="68" border="0" alt="Yahoo!"></a><br>
<font face="Arial, Helvetica" size="4" color="#990000"><b>Yahoo! News &amp; Live RSS Wire</b></font></center>
<hr size="1" noshade>
<blockquote><font face="Times New Roman, Times" size="3">{rows}</font></blockquote>
{bar}
</body></html>"##,
            home = href("http://www.yahoo.com/", mode),
            logo = href("http://www.yahoo.com/logos/yahoo.gif", mode),
            rows = rows,
            bar = startpage_footer_bar(mode),
        );
        return HttpResponse::ok(
            "text/html; charset=utf-8",
            html.into_bytes(),
            "startpage-yahoo",
        );
    }

    // Yahoo! Directory Category Drill-Down (`/dir?cat=...`)
    if path == "/dir" {
        let cat = params.get("cat").map(|s| s.as_str()).unwrap_or("Computers");
        let settings = state.settings.read().await.clone();
        let local_sites = list_local_sites(&state.data_dir).await;
        let mut items = String::new();
        for r in &settings.domain_rules {
            if r.mode != DomainMode::Block
                && (cat == "All"
                    || r.category
                        .to_ascii_lowercase()
                        .contains(&cat.to_ascii_lowercase()))
            {
                let u = href(&format!("http://{}/", r.domain), mode);
                let label = if r.title.is_empty() {
                    &r.domain
                } else {
                    &r.title
                };
                items.push_str(&format!(
                    "<li><a href=\"{u}\"><b>{}</b></a> -- <code>http://{}/</code> <i>({} archive)</i></li>\r\n",
                    html_escape(label),
                    html_escape(&r.domain),
                    html_escape(&r.era)
                ));
            }
        }
        if cat == "Homesteads" || cat == "All" {
            for s in &local_sites {
                let u = href(&format!("http://{}/", s.domain), mode);
                items.push_str(&format!(
                    "<li><a href=\"{u}\"><b>{}</b></a> -- Locally hosted site ({} files)</li>\r\n",
                    html_escape(&s.domain),
                    s.file_count
                ));
            }
        }
        if items.is_empty() {
            items.push_str(
                "<li>No sites listed in this subcategory yet. Add one in RetroWeb Studio!</li>",
            );
        }
        let html = format!(
            r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 3.2 Final//EN">
<html><head><title>Yahoo! - {cat}</title></head>
<body bgcolor="#FFFFFF" text="#000000" link="#0000EE" vlink="#551A8B">
<center><a href="{home}"><img src="{logo}" width="256" height="68" border="0" alt="Yahoo!"></a></center>
<hr size="1" noshade>
<font face="Arial, Helvetica" size="3"><a href="{home}">Top</a> : <b>{cat}</b></font>
<ul><font face="Times New Roman, Times" size="3">{items}</font></ul>
{bar}
</body></html>"##,
            cat = html_escape(cat),
            home = href("http://www.yahoo.com/", mode),
            logo = href("http://www.yahoo.com/logos/yahoo.gif", mode),
            items = items,
            bar = startpage_footer_bar(mode),
        );
        return HttpResponse::ok(
            "text/html; charset=utf-8",
            html.into_bytes(),
            "startpage-yahoo",
        );
    }

    // Main 1996/1997 Yahoo! Directory Homepage
    let mut news_bullets = String::new();
    for art in articles.iter().take(6) {
        let u = href(&format!("http://www.yahoo.com/news?id={}", art.id), mode);
        news_bullets.push_str(&format!(
            "&bull; <a href=\"{u}\">{}</a> <font size=\"1\" color=\"#666666\">[{}]</font><br>\r\n",
            html_escape(&art.title),
            html_escape(&art.source_name)
        ));
    }
    let (action, hidden) = form_target("http://www.yahoo.com/search", mode);

    let html = format!(
        r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 3.2 Final//EN">
<html>
<head><title>Yahoo!</title></head>
<body bgcolor="#FFFFFF" text="#000000" link="#0000EE" vlink="#551A8B" alink="#FF0000">
<center>
<img src="{logo}" width="256" height="68" border="0" alt="Yahoo!"><br>
<table width="600" border="0" cellpadding="3" cellspacing="0" bgcolor="#FFEEAA">
<tr><td align="center">
<font face="Arial, Helvetica" size="2">
[ <a href="{whats_new}"><b>What's New</b></a> |
<a href="{cool}"><b>What's Cool</b></a> |
<a href="{news}"><b>Today's News</b></a> |
<a href="{rand}"><b>Random Yahoo! Link</b></a> |
<a href="{gb}"><b>Guestbook</b></a> ]
</font>
</td></tr>
</table>
<form method="GET" action="{action}">
{hidden}
<input type="text" name="p" size="34" value="">
<input type="submit" value="Search">
<font face="Arial, Helvetica" size="2"><a href="{google}">Google! Search</a></font>
</form>
</center>

<center>
<table width="620" border="0" cellpadding="6" cellspacing="0">
<tr valign="top">
<td width="64%">
<table width="100%" border="0" cellpadding="4" cellspacing="0">
<tr valign="top">
<td width="50%">
<font face="Times New Roman, Times" size="3">
<p>&bull; <a href="{c_comp}"><b>Computers and Internet</b></a><br>
<font size="2"><a href="{w3}">W3C</a>, <a href="{slashdot}">Slashdot</a>, <a href="{mozilla}">Mozilla</a>, <a href="{linux}">Linux</a>, <a href="{ftp}">Shareware FTP</a>...</font></p>

<p>&bull; <a href="{c_ent}"><b>Entertainment &amp; Games</b></a><br>
<font size="2"><a href="{idsoft}">id Software</a>, <a href="{bnet}">Battle.net</a>, <a href="{gamespot}">GameSpot</a>, <a href="{spacejam}">Space Jam</a>...</font></p>

<p>&bull; <a href="{c_news}"><b>News and Media</b></a><br>
<font size="2"><a href="{news}">Yahoo! Headlines</a>, <a href="{msn}">MSN News</a>, <a href="{cnn}">CNN '98</a>, <a href="{wired}">Wired</a>...</font></p>

<p>&bull; <a href="{c_portals}"><b>Startpages, ISPs &amp; Free Webmail</b></a><br>
<font size="2"><a href="{msn}">MSN.com</a>, <a href="{hotmail}">Hotmail</a>, <a href="{aol}">AOL.com</a>, <a href="{prodigy}">Prodigy</a>, <a href="{mindspring}">MindSpring</a>...</font></p>
</font>
</td>
<td width="50%">
<font face="Times New Roman, Times" size="3">
<p>&bull; <a href="{c_sci}"><b>Science &amp; Space</b></a><br>
<font size="2"><a href="{nasa}">NASA</a>, <a href="{mind_ref}">Reference Desk</a>, <a href="{wiki}">Encyclopedia</a>...</font></p>

<p>&bull; <a href="{c_home}"><b>Society &amp; Local Homesteads</b></a><br>
<font size="2"><a href="{cyber}">CyberCafe '96</a>, <a href="{geocities}">GeoCities</a>, <a href="{prodigy_bbs}">Prodigy BBS</a>...</font></p>

<p>&bull; <a href="{c_all}"><b>Complete A-Z Retro Directory</b></a><br>
<font size="2">Browse every archived &amp; locally hosted domain...</font></p>

<p>&bull; <a href="{status}"><b>RetroWeb Proxy &amp; Bookmarks</b></a><br>
<font size="2"><a href="{bm}">Download BOOKMARK.HTM</a>, <a href="{status}">Win95 Setup</a>...</font></p>
</font>
</td>
</tr>
</table>
</td>

<td width="36%" bgcolor="#F7F7EE">
<table width="100%" border="1" cellpadding="5" cellspacing="0" bgcolor="#FFFFFF">
<tr bgcolor="#990000"><td><font face="Arial, Helvetica" size="2" color="#FFFFFF"><b>In the News (Live RSS)</b></font></td></tr>
<tr><td>
<font face="Arial, Helvetica" size="2">
{news_bullets}
<hr size="1">
<div align="right"><a href="{news}"><b>More Headlines...</b></a></div>
</font>
</td></tr>
</table>
<br>
<center>
<img src="{counter}" width="86" height="22" alt="[Counter]"><br><br>
<img src="{b_ns}" width="88" height="31" border="0" alt="Netscape">
<img src="{b_rss}" width="88" height="31" border="0" alt="RSS">
</center>
</td>
</tr>
</table>
</center>
{bar}
</body>
</html>
"##,
        logo = href("http://www.yahoo.com/logos/yahoo.gif", mode),
        whats_new = href("http://www.yahoo.com/news", mode),
        cool = href("http://www.mindspring.com/", mode),
        news = href("http://www.yahoo.com/news", mode),
        rand = href("http://www.retroweb.org/random", mode),
        gb = href("http://www.retroweb.org/guestbook.html", mode),
        action = action,
        hidden = hidden,
        google = href("http://www.google.com/", mode),
        c_comp = href("http://www.yahoo.com/dir?cat=Computers", mode),
        w3 = href("http://www.w3.org/", mode),
        slashdot = href("http://slashdot.org/", mode),
        mozilla = href("http://www.mozilla.org/", mode),
        linux = href("http://www.kernel.org/", mode),
        ftp = href("ftp://ftp.retroweb.org/pub/", mode),
        c_ent = href("http://www.yahoo.com/dir?cat=Gaming", mode),
        spacejam = href("http://www.spacejam.com/", mode),
        idsoft = href("http://www.idsoftware.com/", mode),
        bnet = href("http://www.battle.net/", mode),
        gamespot = href("http://www.gamespot.com/", mode),
        c_news = href("http://www.yahoo.com/dir?cat=News", mode),
        msn = href("http://www.msn.com/", mode),
        cnn = href("http://www.cnn.com/", mode),
        wired = href("http://www.wired.com/", mode),
        c_portals = href("http://www.yahoo.com/dir?cat=All", mode),
        hotmail = webmail_href("hotmail", "http://www.hotmail.com/", mode),
        aol = href("http://www.aol.com/", mode),
        prodigy = href("http://www.prodigy.com/", mode),
        mindspring = href("http://www.mindspring.com/", mode),
        c_sci = href("http://www.yahoo.com/dir?cat=Science", mode),
        nasa = href("http://www.nasa.gov/", mode),
        mind_ref = href("http://www.mindspring.com/reference.html", mode),
        wiki = href("http://en.wikipedia.org/wiki/World_Wide_Web", mode),
        c_home = href("http://www.yahoo.com/dir?cat=Homesteads", mode),
        cyber = href("http://www.cybercafe96.org/", mode),
        geocities = href("http://www.geocities.com/", mode),
        prodigy_bbs = href("http://www.prodigy.com/bbs", mode),
        c_all = href("http://www.yahoo.com/dir?cat=All", mode),
        status = href("http://www.retroweb.org/status.html", mode),
        bm = href("http://www.retroweb.org/bookmarks.htm", mode),
        news_bullets = news_bullets,
        counter = href("http://www.yahoo.com/cgi-bin/counter.gif?site=yahoo", mode),
        b_ns = href("http://www.yahoo.com/badges/netscape.gif", mode),
        b_rss = href("http://www.yahoo.com/badges/rss.gif", mode),
        bar = startpage_footer_bar(mode),
    );
    HttpResponse::ok(
        "text/html; charset=utf-8",
        html.into_bytes(),
        "startpage-yahoo",
    )
}

// ═════════════════════════════════════════════════════════════════════════════
// 3. MSN.COM (1998/1999) — msn.com / www.msn.com (Lead RSS News Portal!)
// ═════════════════════════════════════════════════════════════════════════════

async fn render_msn(
    state: &AppState,
    path: &str,
    params: &HashMap<String, String>,
    mode: LinkMode,
    user_agent: Option<&str>,
) -> HttpResponse {
    let articles = ensure_feeds_fresh(state).await;
    if path == "/news-image.gif" {
        if let Some(art) = params.get("id").and_then(|id| articles.iter().find(|a| &a.id == id)) {
            return crate::news_images::serve(state, art).await;
        }
        return HttpResponse::retro_error(404, "Not Found", "Image unavailable", "The story was not found.");
    }
    if path == "/article" {
        if let Some(art) = params.get("id").and_then(|id| articles.iter().find(|a| &a.id == id)) {
            let response = if windows_xp_or_newer(user_agent.unwrap_or("")) {
                render_msn_article_2003(state, art, mode).await
            } else {
                render_msn_article(state, art, mode).await
            };
            return response.with_header("Vary", "User-Agent");
        }
    }
    if windows_xp_or_newer(user_agent.unwrap_or("")) {
        return render_msn_2003(state, &articles, params, mode).await.with_header("Vary", "User-Agent");
    }
    let selected = params.get("cat").map(|s| s.as_str()).unwrap_or("");
    let city = params.get("city").map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty()).unwrap_or_else(|| "Zurich".to_string());
    let weather = fetch_live_weather(state, &city).await;
    let filtered: Vec<&NewsArticle> = articles.iter()
        .filter(|a| selected.is_empty() || a.category.eq_ignore_ascii_case(selected)).collect();
    let mut categories: Vec<&str> = Vec::new();
    for article in &articles {
        if !categories.iter().any(|c| c.eq_ignore_ascii_case(&article.category)) {
            categories.push(&article.category);
        }
    }
    let mut channel_links=String::new();
    for name in ["Autos", "Business", "Careers", "Computing & Web", "Entertainment", "Games", "Health", "Home & Loans", "Local Guides", "Love & Relationships", "MSN Update", "News", "Politics", "Radio & Video", "Research & School", "Sports", "Travel", "Women"] {
        let dest=if name=="News" { "http://www.msn.com/".to_string() } else { format!("http://search.msn.com/results.asp?q={}",url_encode(name)) };
        channel_links.push_str(&format!("<a href=\"{}\"><b>{}</b></a><br>",href(&dest,mode),html_escape(name)));
    }
    channel_links.push_str("<br><b>Live News Feeds</b><br>");
    for cat in &categories {
        channel_links.push_str(&format!("<a href=\"{}\">{}</a><br>", href(&format!("http://www.msn.com/?cat={}",url_encode(cat)),mode), html_escape(cat)));
    }
    // Show a real feed image where available; never invent an article photo.
    let lead = filtered.iter().take(8).find(|a| a.image_url.is_some()).copied().or_else(|| filtered.first().copied());
    let mut headline_links=String::new(); let mut featured_links=String::new();
    for (n,art) in filtered.iter().filter(|a| lead.is_none_or(|l| l.id != a.id)).take(14).enumerate() {
        let link=href(&format!("http://www.msn.com/article?id={}",url_encode(&art.id)),mode);
        let row=format!("&middot; <a href=\"{}\">{}</a><br>",link,html_escape(&art.title));
        if n<5 { featured_links.push_str(&row); }
        headline_links.push_str(&format!("&middot; <a href=\"{}\">{}</a> <font color=\"#666666\" size=\"1\">({})</font><br>",link,html_escape(&art.title),html_escape(&art.source_name)));
    }
    let lead_html = if let Some(art) = lead {
        let article_link=href(&format!("http://www.msn.com/article?id={}",url_encode(&art.id)),mode);
        let photo=if art.image_url.is_some() { format!("<a href=\"{article_link}\"><img src=\"{}\" border=\"0\" alt=\"Story image\"></a><br>",href(&format!("http://www.msn.com/news-image.gif?id={}",url_encode(&art.id)),mode)) } else { String::new() };
        format!("<font face=\"Arial,Helvetica\" size=\"4\"><a href=\"{article_link}\"><b>{}</b></a></font><hr size=\"1\" noshade><table width=\"100%\" border=\"0\" cellpadding=\"2\" cellspacing=\"0\"><tr valign=\"top\"><td width=\"165\"><font face=\"Arial\" size=\"2\">{photo}{}<br><font size=\"1\">{}</font></font></td><td><font face=\"Arial\" size=\"2\"><b>Today on MSN</b><br>{}</font></td></tr></table>",html_escape(&art.title),html_escape(&art.summary),html_escape(&art.source_name),featured_links)
    } else { "<font face=\"Arial\" size=\"2\"><i>Live headlines are refreshing. Please try again shortly.</i></font>".to_string() };
    let mut forecast=String::new();
    for (day,hi,lo,desc) in weather.forecast.iter().take(3) {
        forecast.push_str(&format!("{}: {}/{} {}<br>",html_escape(day),html_escape(hi),html_escape(lo),html_escape(desc)));
    }
    let mut local_links=String::new();
    for site in list_local_sites(&state.data_dir).await.iter().take(8) {
        local_links.push_str(&format!("<a href=\"{}\">{}</a><br>",href(&format!("http://{}/",site.domain),mode),html_escape(&site.domain)));
    }
    if local_links.is_empty() { local_links.push_str("<i>No local sites yet.</i>"); }
    let (search_action,search_hidden)=form_target("http://search.msn.com/results.asp",mode);
    let (weather_action,weather_hidden)=form_target("http://www.msn.com/",mode);
    let title=if selected.is_empty() {"Today on MSN".to_string()} else {format!("Today on MSN: {}",html_escape(selected))};
    let (month,day)=msn_local_date();
    let html=format!(r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 3.2 Final//EN">
<html><head><title>Welcome to MSN.com</title></head>
<body bgcolor="#FFFFFF" text="#000000" link="#000000" vlink="#000000" alink="#CC0000" topmargin="0" leftmargin="3">
<table width="760" border="0" cellpadding="0" cellspacing="0">
<tr><td rowspan="2" width="192" valign="middle" align="center"><a href="{home}"><img src="{logo}" width="140" height="60" border="0" alt="MSN.com"></a></td>
<td height="43" valign="middle" align="center"><img src="{archived_ad}" width="260" height="45" border="0" alt="Advertisement"></td><td align="right" valign="bottom" nowrap><font face="Arial" size="2"><b>{month}</b></font> <font face="Arial" size="5"><b>{day}</b></font></td></tr>
<tr><td colspan="2"><table width="100%" border="0" cellpadding="0" cellspacing="0"><tr><td width="28" valign="bottom"><img src="{corner}" width="28" height="28" border="0" alt=""></td><td bgcolor="#336699" height="28" valign="middle"><form method="GET" action="{search_action}" style="margin:0">{search_hidden}<font face="Arial,Helvetica" size="2" color="#FFFFFF"><img src="{chevrons}" width="12" height="11" border="0" alt=">>"> <b><u>SEARCH</u></b> the Web </font><input type="text" name="q" size="27"> <input type="submit" value="go"></form></td></tr></table></td></tr>
</table>
<table width="760" border="0" cellpadding="3" cellspacing="1" bgcolor="#336699"><tr align="center">
<td bgcolor="#FFFFCC"><font face="Arial" size="3"><b>Home</b></font></td>
<td bgcolor="#FFFFFF"><font face="Arial" size="3"><a href="{hotmail}"><b>Hotmail</b></a></font></td>
<td bgcolor="#FFFFFF"><font face="Arial" size="3"><a href="{msn_search}"><b>Search</b></a></font></td>
<td bgcolor="#FFFFFF"><font face="Arial" size="3"><a href="{shopping}"><b>Shopping</b></a></font></td>
<td bgcolor="#FFFFFF"><font face="Arial" size="3"><a href="{money}"><b>Money</b></a></font></td>
<td bgcolor="#FFFFFF"><font face="Arial" size="3"><a href="{guestbook}"><b>People &amp; Chat</b></a></font></td>
<td bgcolor="#FFFFFF"><a href="{hotmail}"><img src="{passport}" width="67" height="19" border="0" alt="Passport Sign In"></a></td>
</tr></table>
<table width="760" border="0" cellpadding="4" cellspacing="0" bgcolor="#336699"><tr>
<td width="185"><font face="Arial" size="2"><a href="{hotmail}"><b>Free Hotmail e-mail</b></a><br><a href="{signup}"><b>Sign up today</b></a></font></td>
<td width="185"><font face="Arial" size="2"><a href="{msn_search}"><b>Search the Web</b></a><br><a href="{allnews}"><b>Get the latest news</b></a></font></td>
<td align="center" bgcolor="#FFFFCC"><font face="Arial" size="3" color="#336699"><b>Your world. Your MSN.</b></font><br><font face="Arial" size="1">Live news and classic MSN</font></td>
</tr></table>
<table width="760" border="0" cellpadding="3" cellspacing="3" bgcolor="#336699"><tr valign="top">
<td width="180" bgcolor="#FFFFCC"><font face="Arial,Helvetica" size="2">{channel_links}</font></td>
<td width="372" bgcolor="#FFFFFF"><table width="100%" border="0" cellpadding="1" cellspacing="0"><tr><td><font face="Arial" size="1"><a href="{msn_search}">Web Search</a><br><a href="{allnews}">News</a></font></td><td><font face="Arial" size="1"><a href="{local}">Local Sites</a><br><a href="{ftp}">Downloads</a></font></td><td><font face="Arial" size="1"><a href="{guestbook}">Communities</a><br><a href="{hotmail}">E-mail</a></font></td><td><font face="Arial" size="1"><a href="{status}">Proxy Setup</a><br><a href="{home}">More ...</a></font></td></tr></table><br>
<font face="Arial,Helvetica" size="2"><b>{title}</b></font><br>{lead_html}</td>
<td width="180" bgcolor="#FFFF99"><font face="Arial,Helvetica" size="3"><b>MESSAGE CENTER</b></font><hr size="2" color="#336699">
<font face="Arial,Helvetica" size="2"><b>E-mail</b></font><br>
<form method="POST" action="{login_action}" style="margin:0"><font face="Arial,Helvetica" size="2">Hotmail Member Name:</font><br><input type="text" name="login" size="16"><br><font face="Arial,Helvetica" size="2">Password:</font><br><input type="password" name="passwd" size="16"><br><input type="submit" value="go"></form>
<font face="Arial,Helvetica" size="2"><a href="{signup}">Sign up for free e-mail</a><hr size="2" color="#336699"><b>Communities</b><br><a href="{guestbook}">Visit the Guestbook</a><br><br><b>Chat</b><br><a href="{guestbook}">Meet other members</a></font></td></tr></table>
<table width="760" border="0" cellpadding="3" cellspacing="3"><tr valign="top">
<td width="180"><table width="100%" border="0" cellpadding="3" cellspacing="0"><tr bgcolor="#336699"><td><font face="Verdana,Arial" size="1" color="#FFFFFF"><b>Links &amp; Resources</b></font></td></tr><tr><td><font face="Arial,Helvetica" size="2"><b>From RetroWeb</b><br><a href="{status}">Proxy Setup</a><br><a href="{ftp}">Shareware FTP</a><br><a href="{guestbook}">Guestbook</a><br><br><b>Local Sites</b><br>{local_links}</font></td></tr></table></td>
<td width="372"><table width="100%" border="0" cellpadding="3" cellspacing="0"><tr bgcolor="#336699"><td><font face="Verdana,Arial" size="1" color="#FFFFFF"><b>News</b></font></td></tr><tr><td><font face="Arial,Helvetica" size="2"><b>Live news from our RSS feeds</b><br>{headlines}<br><a href="{allnews}">More headlines...</a></font></td></tr></table></td>
<td width="180"><table width="100%" border="0" cellpadding="3" cellspacing="0"><tr bgcolor="#336699"><td><font face="Verdana,Arial" size="1" color="#FFFFFF"><b>Local Lookups</b></font></td></tr><tr><td><font face="Arial,Helvetica" size="2"><b>Weather</b><br>{w_city}<br><b>{w_temp}</b> {w_cond}<br><font size="1">Wind: {w_wind}<br>{forecast}</font></font><form method="GET" action="{weather_action}">{weather_hidden}<input type="text" name="city" size="10" value="{city}"><input type="submit" value="Go"></form></td></tr></table></td>
</tr></table>
<table width="760" border="0" cellpadding="6" cellspacing="0" bgcolor="#336699"><tr><td align="center"><font face="Verdana,Arial" size="1" color="#FFFFFF">MSN.com &middot; Live RSS headlines &middot; <a href="{home}"><font color="#FFFFFF">Home</font></a> &middot; <a href="{hotmail}"><font color="#FFFFFF">Hotmail</font></a></font></td></tr></table>
</body></html>"##,
        home=href("http://www.msn.com/",mode),logo=href("http://www.msn.com/assets/msn_2000_logo.gif",mode),
        search_action=search_action,search_hidden=search_hidden, weather_action=weather_action,weather_hidden=weather_hidden,
        hotmail=webmail_href("hotmail","http://www.hotmail.com/",mode),signup=webmail_href("hotmail/signup","http://www.hotmail.com/signup",mode),
        msn_search=href("http://search.msn.com/",mode),shopping=href("http://search.msn.com/results.asp?q=shopping",mode),money=href("http://search.msn.com/results.asp?q=finance",mode),allnews=href("http://www.msn.com/",mode),
        login_action=webmail_href("hotmail/login","http://www.hotmail.com/login",mode),
        archived_ad=href("http://www.msn.com/assets/msn_2000_ad.gif",mode), corner=href("http://www.msn.com/assets/msn_corner.gif",mode), chevrons=href("http://www.msn.com/assets/msn_chevrons.gif",mode), passport=href("http://www.msn.com/assets/msn_passport_signin.gif",mode),month=month,day=day,
        local=href("http://www.retroweb.org/",mode),guestbook=href("http://www.retroweb.org/guestbook.html",mode),
        status=href("http://www.retroweb.org/status.html",mode),ftp=href("ftp://ftp.retroweb.org/pub/",mode),
        channel_links=channel_links,lead_html=lead_html,title=title,headlines=headline_links,local_links=local_links,
        w_city=html_escape(&weather.location),w_temp=html_escape(&weather.temp_c),w_cond=html_escape(&weather.condition),w_wind=html_escape(&weather.wind_kmh),forecast=forecast,city=html_escape(&city));
    HttpResponse::ok("text/html; charset=utf-8",html.into_bytes(),"startpage-msn").with_header("Vary", "User-Agent")
}

/// Infer Windows client generation solely from the browser's declared OS.
/// Unknown, non-Windows and pre-XP Windows keep the established 2000 design.
pub(crate) fn windows_xp_or_newer(user_agent: &str) -> bool {
    let ua=user_agent.to_ascii_lowercase();
    if ua.contains("windows xp") || ua.contains("windows vista") { return true; }
    if let Some(pos)=ua.find("windows nt ") {
        let version=ua[pos+11..].split(|c: char| !(c.is_ascii_digit() || c=='.')).next().unwrap_or("");
        let mut parts=version.split('.');
        if let (Some(Ok(major)), Some(Ok(minor)), None) = (parts.next().map(str::parse::<u16>),parts.next().map(str::parse::<u16>),parts.next()) {
            return major>5 || (major==5 && minor>=1);
        }
    }
    // Non-NT explicit version strings are uncommon but unambiguous.
    ["windows 7", "windows 8", "windows 10", "windows 11"].iter().any(|name| ua.contains(name))
}

fn msn_2003_date() -> String {
    let weekdays=["Sunday","Monday","Tuesday","Wednesday","Thursday","Friday","Saturday"];
    let months=["Jan","Feb","Mar","Apr","May","Jun","Jul","Aug","Sep","Oct","Nov","Dec"];
    unsafe {
        let now=libc::time(std::ptr::null_mut());
        let mut t:libc::tm=std::mem::zeroed();
        #[cfg(not(windows))]
        let ok=!libc::localtime_r(&now,&mut t).is_null();
        #[cfg(windows)]
        let ok=libc::localtime_s(&mut t,&now)==0;
        if ok && (0..7).contains(&t.tm_wday) && (0..12).contains(&t.tm_mon) && (1..=31).contains(&t.tm_mday) {
            return format!("{}, {} {}",weekdays[t.tm_wday as usize],months[t.tm_mon as usize],t.tm_mday);
        }
    }
    String::new()
}

async fn render_msn_2003(state:&AppState, articles:&[NewsArticle], params:&HashMap<String,String>, mode:LinkMode)->HttpResponse {
    let selected=params.get("cat").map(String::as_str).unwrap_or("");
    let city=params.get("city").map(|s|s.trim()).filter(|s|!s.is_empty()).unwrap_or("Zurich");
    let weather=fetch_live_weather(state,city).await;
    let filtered:Vec<&NewsArticle>=articles.iter().filter(|a|selected.is_empty()||a.category.eq_ignore_ascii_case(selected)).collect();
    let lead=filtered.iter().take(8).find(|a|a.image_url.is_some()).copied().or_else(||filtered.first().copied());
    let mut headlines=String::new(); let mut top=String::new(); let mut more=String::new(); let mut side_top=String::new();
    for (n,a) in filtered.iter().filter(|a|lead.is_none_or(|l|l.id!=a.id)).take(18).enumerate() {
        let url=href(&format!("http://www.msn.com/article?id={}",url_encode(&a.id)),mode);
        let row=format!("&bull; <a href=\"{}\">{}</a><br>",url,html_escape(&a.title));
        if n<5 {top.push_str(&row); side_top.push_str(&format!("<a href=\"{}\"><font color=\"#FFFFFF\"><b>{}</b></font></a><hr>",url,html_escape(&a.title)));}
        else if n<10 {more.push_str(&row);}
        headlines.push_str(&format!("{} <font size=\"1\" color=\"#666666\">{}</font><br>",row,html_escape(&a.source_name)));
    }
    let feature=if let Some(a)=lead {
        let url=href(&format!("http://www.msn.com/article?id={}",url_encode(&a.id)),mode);
        let image=if a.image_url.is_some() {format!("<a href=\"{url}\"><img src=\"{}\" border=\"0\" alt=\"Story image\"></a><br>",href(&format!("http://www.msn.com/news-image.gif?id={}",url_encode(&a.id)),mode))} else {String::new()};
        format!("<table width=\"100%\" border=\"0\" cellpadding=\"3\" cellspacing=\"0\"><tr valign=\"top\"><td width=\"150\"><font face=\"Arial\" size=\"2\">{image}<a href=\"{url}\"><b>{}</b></a><br>{}<br><font size=\"1\">{}</font></font></td><td width=\"160\"><font face=\"Arial\" size=\"2\"><b>Today on MSN</b><br>{}</font></td><td bgcolor=\"#fffbee\"><font face=\"Arial\" size=\"2\"><b>More Headlines</b><br>{}</font></td></tr></table>",html_escape(&a.title),html_escape(&a.summary),html_escape(&a.source_name),top,more)
    } else {"<font face=\"Arial\" size=\"2\">Live headlines are refreshing. Please try again shortly.</font>".into()};
    let mut cats=String::new(); let mut names:Vec<&str>=Vec::new();
    for a in articles {if !names.iter().any(|c|c.eq_ignore_ascii_case(&a.category)){names.push(&a.category);}}
    for cat in names {cats.push_str(&format!("<a href=\"{}\"><font color=\"#FFFFFF\">{}</font></a><br>",href(&format!("http://www.msn.com/?cat={}",url_encode(cat)),mode),html_escape(cat)));}
    let mut channels=String::new();
    for label in ["Autos","Business","Careers","City Guides","Entertainment","Family","Games","Health","House & Home","Kids","Learning & Research","Love & Relationships","News","Tech & Gadgets","Travel","Women"] {
        let link=if label=="News" {href("http://www.msn.com/",mode)} else {href(&format!("http://search.msn.com/results.asp?q={}",url_encode(label)),mode)};
        channels.push_str(&format!("<a href=\"{}\"><font color=\"#FFFFFF\">{}</font></a><br>",link,html_escape(label)));
    }
    let mut forecast=String::new();
    for (d,h,l,desc) in weather.forecast.iter().take(3){forecast.push_str(&format!("{}: {}/{} {}<br>",html_escape(d),html_escape(h),html_escape(l),html_escape(desc)));}
    let (search_action,search_hidden)=form_target("http://search.msn.com/results.asp",mode);
    let (weather_action,weather_hidden)=form_target("http://www.msn.com/",mode);
    let asset=|name:&str|href(&format!("http://www.msn.com/assets/{name}.gif"),mode);
    let search=|term:&str|href(&format!("http://search.msn.com/results.asp?q={}",url_encode(term)),mode);
    let headline_bar=lead.map(|a|format!("<a href=\"{}\"><font color=\"#FFFFFF\"><b>{}</b></font></a>",href(&format!("http://www.msn.com/article?id={}",url_encode(&a.id)),mode),html_escape(&a.title))).unwrap_or_else(||"<font color=\"#FFFFFF\"><b>Welcome to MSN.com</b></font>".into());
    let selected_label=if selected.is_empty(){"MSN Top Headlines".into()}else{format!("MSN Top Headlines: {}",html_escape(selected))};
    let html=format!(r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 4.01 Transitional//EN">
<html><head><title>Welcome to MSN.com</title><meta http-equiv="Content-Type" content="text/html; charset=utf-8"><style type="text/css">body,td,input {{ font-family: Arial, sans-serif; font-size: 12px; }} a {{ text-decoration: none; }} a:hover {{ text-decoration: underline; }}</style></head>
<body bgcolor="#264989" text="#000000" link="#000000" vlink="#000000" alink="#CC0000" topmargin="0" leftmargin="4"><a name="top"></a>
<table width="768" border="0" cellpadding="0" cellspacing="0"><tr valign="bottom"><td rowspan="2" width="140" background="{tall}"><a href="{home}"><img src="{logo}" width="140" height="60" border="0" alt="MSN.com"></a></td><td width="52">&nbsp;</td><td width="468"><font face="Arial" size="1" color="#FFFF99"><b>Find the best Deals on Computers and Electronics at uBid.com</b></font></td><td align="right"><font face="Arial" size="1" color="#FFFFFF"><a href="{status}"><font color="#FFFFFF">Help</font></a></font></td></tr>
<tr><td colspan="3" width="628"><table id="msn2003-tabs" width="628" border="0" cellpadding="0" cellspacing="0"><tr valign="middle"><td width="52" height="40"><img src="{front}" width="52" height="40" border="0" alt="" style="display:block"></td><td width="75" height="40" align="center" valign="middle" background="{on}" nowrap><font face="Arial" size="2" color="#FFFFFF"><b>MSN Home</b></font></td><td width="22"><img src="{mid}" width="22" height="40" border="0" alt="" style="display:block"></td><td width="75" height="40" align="center" valign="middle" background="{off}" nowrap><font face="Arial" size="2"><a id="msn2003-hotmail-tab" href="{hotmail}"><font color="#FFFFFF"><b>Hotmail</b></font></a></font></td><td width="8"><img src="{end}" width="8" height="40" border="0" alt="" style="display:block"></td><td width="67" height="40" valign="middle" background="{line}"><a href="{hotmail}"><img src="{signin}" width="66" height="19" border="0" alt="Sign in with your .NET Passport" style="display:block"></a></td><td width="329" height="40" align="right" valign="middle" background="{line}" nowrap><font face="Arial" size="2" color="#FFFFFF"><b>{date}</b></font>&nbsp;</td></tr></table></td></tr></table>
<table width="768" border="0" cellpadding="0" cellspacing="0" bgcolor="#4766A6"><tr><td colspan="2" bgcolor="#4766A6"><font face="Arial" size="2" color="#FFFFFF">&nbsp;<a href="{home}"><font color="#FFFFFF"><b>MSN Home</b></font></a> &nbsp; | &nbsp; <a href="{hotmail}"><font color="#FFFFFF"><b>Hotmail</b></font></a> &nbsp; | &nbsp; <a href="{msnsearch}"><font color="#FFFFFF"><b>Search</b></font></a> &nbsp; | &nbsp; <a href="{shopping}"><font color="#FFFFFF"><b>Shopping</b></font></a> &nbsp; | &nbsp; <a href="{money}"><font color="#FFFFFF"><b>Money</b></font></a> &nbsp; | &nbsp; <a href="{guestbook}"><font color="#FFFFFF"><b>People &amp; Chat</b></font></a></font></td><td width="150" rowspan="3" align="center" valign="middle"><img src="{topad}" width="120" height="90" border="0" alt="Advertisement"></td></tr>
<tr><td colspan="2"><form action="{search_action}" method="GET" style="margin:4px">{search_hidden}<font face="Arial" size="2" color="#FFFFFF"><b>Search the Web:</b></font> <input type="text" name="q" size="23"> <input type="submit" value="Search"></form></td></tr>
<tr><td colspan="2" bgcolor="#1B3069" background="{hero_bg}"><table width="100%" height="37" border="0" cellpadding="3" cellspacing="0"><tr><td><font face="Arial" size="2">{headline_bar}</font></td><td width="230" align="right"><img src="{banner}" width="230" height="33" border="0" alt="Advertisement"></td></tr></table></td></tr>
<tr valign="top"><td width="150" bgcolor="#EEEEE3"><table width="150" border="0" cellpadding="4" cellspacing="0"><tr><td bgcolor="#1B3069" background="{side_bg}"><font face="Arial" size="2" color="#FFFFFF"><b>Today's highlights</b><hr>{side_top}</font></td></tr>
<tr><td bgcolor="#B1B18C"><font face="Arial" size="2" color="#FFFFFF"><b>MSN Internet Services</b></font></td></tr><tr><td><font face="Arial" size="2"><a href="{status}">Proxy Setup</a><br><a href="{hotmail}">Free Hotmail</a></font></td></tr>
<tr><td bgcolor="#B1B18C"><font face="Arial" size="2" color="#FFFFFF"><b>Find</b></font></td></tr><tr><td><font face="Arial" size="2"><a href="{air}">Air Tickets</a><br><a href="{jobs}">Find a Job</a><br><a href="{maps}">Maps &amp; Directions</a><br><a href="#weather">Weather</a><br><a href="{local}">Local Sites</a><br><a href="{msnsearch}">More...</a></font></td></tr>
<tr><td bgcolor="#B1B18C"><font face="Arial" size="2" color="#FFFFFF"><b>Shop</b></font></td></tr><tr><td><font face="Arial" size="2"><a href="{shopping}">Auctions</a><br><a href="{books}">Buy Books</a><br><a href="{music}">Buy New Music</a><br><a href="{shopping}">More...</a></font></td></tr>
<tr><td bgcolor="#B1B18C"><font face="Arial" size="2" color="#FFFFFF"><b>Fun</b></font></td></tr><tr><td><font face="Arial" size="2"><a href="{ftp}">Downloads</a><br><a href="{games}">Games</a><br><a href="{guestbook}">Communities</a><br><a href="{msnsearch}">More...</a></font></td></tr></table></td>
<td width="468" bgcolor="#FFFFFF"><table width="468" border="0" cellpadding="5" cellspacing="0"><tr><td>{feature}</td></tr><tr><td bgcolor="#F1F0FF"><font face="Arial" size="2" color="#66669A"><b>{selected_label}</b></font></td></tr><tr><td><font face="Arial" size="2"><b>Live RSS News</b><br>{headlines}</font></td></tr>
<tr><td bgcolor="#E4F7E4"><font face="Arial" size="2" color="#3F8640"><b>CNBC on MSN Money</b></font></td></tr><tr><td><font face="Arial" size="2"><a href="{money}">Search financial news and resources</a><br><i>Stock quotes are unavailable.</i></font></td></tr>
<tr><td bgcolor="#FFF0E1"><font face="Arial" size="2" color="#DF572D"><b>MSN Shopping</b></font></td></tr><tr><td><font face="Arial" size="2"><a href="{shopping}">Search shopping</a></font></td></tr>
</table></td>
<td width="150" bgcolor="#4766A6"><table width="150" border="0" cellpadding="4" cellspacing="0"><tr><td bgcolor="#7690C3"><font face="Arial" size="2" color="#FFFFFF"><b>MSN Channels</b></font></td></tr><tr><td><font face="Arial" size="2" color="#FFFFFF">{channels}</font></td></tr><tr><td bgcolor="#7690C3"><font face="Arial" size="2" color="#FFFFFF"><b>Live News Feeds</b></font></td></tr><tr><td><font face="Arial" size="2">{cats}</font></td></tr>
<tr><td bgcolor="#7690C3"><font face="Arial" size="2" color="#FFFFFF"><b>Hotmail Sign In</b></font></td></tr><tr><td><form method="POST" action="{login_action}" style="margin:0"><font face="Arial" size="2" color="#FFFFFF">Member Name:</font><br><input name="login" type="text" size="13"><br><font face="Arial" size="2" color="#FFFFFF">Password:</font><br><input name="passwd" type="password" size="13"><br><input type="submit" value="Sign In"></form><font face="Arial" size="1"><a href="{signup}"><font color="#FFFFFF">Sign up for free e-mail</font></a></font></td></tr>
<tr><td bgcolor="#7690C3"><a name="weather"><font face="Arial" size="2" color="#FFFFFF"><b>Weather</b></font></a></td></tr><tr><td><font face="Arial" size="2" color="#FFFFFF"><b>{w_city}</b><br>{w_temp} {w_condition}<br>Wind: {w_wind}<br><font size="1">{forecast}</font></font><form action="{weather_action}" method="GET">{weather_hidden}<input type="text" name="city" size="11" value="{city}"><input type="submit" value="Go"></form></td></tr></table></td></tr></table>
<table width="768" bgcolor="#4766A6" border="0" cellpadding="5"><tr><td><font face="Arial" size="1" color="#FFFFFF"><a href="{home}"><font color="#FFFFFF">MSN Home</font></a> &nbsp; | &nbsp; <a href="{hotmail}"><font color="#FFFFFF">Hotmail</font></a> &nbsp; | &nbsp; <a href="{msnsearch}"><font color="#FFFFFF">Search</font></a> &nbsp; | &nbsp; <a href="#top"><font color="#FFFFFF">Back to top</font></a></font></td></tr></table></body></html>"##,
       home=href("http://www.msn.com/",mode),hotmail=webmail_href("hotmail","http://www.hotmail.com/",mode),signup=webmail_href("hotmail/signup","http://www.hotmail.com/signup",mode),login_action=webmail_href("hotmail/login","http://www.hotmail.com/login",mode),msnsearch=href("http://search.msn.com/",mode),money=search("finance"),shopping=search("shopping"),books=search("books"),music=search("music"),air=search("air tickets"),jobs=search("jobs"),maps=search("maps"),games=search("games"),guestbook=href("http://www.retroweb.org/guestbook.html",mode),status=href("http://www.retroweb.org/status.html",mode),local=href("http://www.retroweb.org/",mode),ftp=href("ftp://ftp.retroweb.org/pub/",mode),
       logo=asset("msn_2003_logo"),signin=asset("msn_2003_signin"),tall=asset("msn2003_tab-back_line_tall"),front=asset("msn2003_tab-front_on"),mid=asset("msn2003_tab-mid_on2"),end=asset("msn2003_tab-end_off"),on=asset("msn2003_tab-bg_line_on"),off=asset("msn2003_tab-bg_line_off"),line=asset("msn2003_tab-back_line"),hero_bg=asset("msn2003_hs1"),side_bg=asset("msn2003_hs2"),banner=asset("msn2003_banner"),topad=asset("msn2003_topad"),date=msn_2003_date(),headline_bar=headline_bar,side_top=side_top,feature=feature,selected_label=selected_label,headlines=headlines,channels=channels,cats=cats,search_action=search_action,search_hidden=search_hidden,weather_action=weather_action,weather_hidden=weather_hidden,w_city=html_escape(&weather.location),w_temp=html_escape(&weather.temp_c),w_condition=html_escape(&weather.condition),w_wind=html_escape(&weather.wind_kmh),forecast=forecast,city=html_escape(city));
    HttpResponse::ok("text/html; charset=utf-8",html.into_bytes(),"startpage-msn-2003")
}

#[cfg(test)]
mod msn_agent_tests {
    use super::windows_xp_or_newer;
    /// A reachable host that is missing from `emulated_startpages` is silently
    /// dead: `resolve_active_startpage` returns None and the request falls through
    /// to the archive/browservice pipeline. `config.example.toml` is not just
    /// documentation -- it is `EMBEDDED_EXAMPLE_CONFIG`, written verbatim on first
    /// run -- so a slug missing there turns every new install off. Catch it here.

    #[test]
    fn every_startpage_is_switchable_in_both_default_lists() {
        use super::StartpageKind;
        use crate::config::{default_emulated_startpages, Config, EMBEDDED_EXAMPLE_CONFIG};

        let kinds = [
            (StartpageKind::Google, "google"),
            (StartpageKind::Yahoo, "yahoo"),
            (StartpageKind::Msn, "msn"),
            (StartpageKind::Prodigy, "prodigy"),
            (StartpageKind::Aol, "aol"),
            (StartpageKind::MindSpring, "mindspring"),
            (StartpageKind::Netscape, "netscape"),
        ];
        let defaults = default_emulated_startpages();
        let seeded: Config = toml::from_str(EMBEDDED_EXAMPLE_CONFIG)
            .expect("config.example.toml must parse");
        for (kind, slug) in kinds {
            assert_eq!(kind.config_slug(), Some(slug), "slug mapping moved for {slug}");
            assert!(
                defaults.iter().any(|s| s == slug),
                "default_emulated_startpages() is missing {slug}"
            );
            assert!(
                seeded.emulated_startpages.iter().any(|s| s == slug),
                "config.example.toml is missing {slug}: first-run installs would never serve it"
            );
        }
        // A domain rule is consulted before the emulator (proxy.rs consults
        // find_rule well before resolve_active_startpage), so an emulated host
        // that also carries a rule is silently shadowed by the Wayback stage.
        let emulated_hosts = [
            "www.msn.com",
            "search.msn.com",
            "www.yahoo.com",
            "search.yahoo.com",
            "www.google.com",
            "www.aol.com",
            "www.prodigy.com",
            "www.mindspring.com",
            "home.netscape.com",
            "www.hotmail.com",
        ];
        for rule in &seeded.domain_rules {
            assert!(
                !emulated_hosts
                    .iter()
                    .any(|h| rule.domain.eq_ignore_ascii_case(h)),
                "config.example.toml gives {} a domain rule, which shadows its emulated startpage",
                rule.domain
            );
        }
    }

    #[test] fn select_xp_and_later_only() {
        for ua in ["Mozilla/4.0 (compatible; MSIE 6.0; Windows NT 5.1)","Mozilla/4.0 (compatible; MSIE 6.0; Windows NT 5.2; Win64; x64)","Mozilla/5.0 (Windows NT 6.0)","Mozilla/5.0 (Windows NT 10.0; Win64; x64)","Mozilla/5.0 (Windows XP)"] {assert!(windows_xp_or_newer(ua),"{ua}");}
        for ua in ["Mozilla/4.0 (compatible; MSIE 5.0; Windows 98)","Mozilla/4.0 (compatible; MSIE 5.5; Windows NT 5.0)","Mozilla/4.0 (Windows NT 4.0)","Mozilla/5.0 (Macintosh; Intel Mac OS X 10.15)","Mozilla/5.0 (X11; Linux x86_64)","Windows NT 5", "Windows NT 5.1.2", ""] {assert!(!windows_xp_or_newer(ua),"{ua}");}
    }
}

/// Reusable early-2003 MSN navigation. Uses local assets and live links only;
/// the period advertisement is a non-interactive historical placeholder.
fn msn_2003_subpage_header(mode: LinkMode) -> String {
    let home=href("http://www.msn.com/",mode);
    let mail=webmail_href("hotmail","http://www.hotmail.com/",mode);
    let search=href("http://search.msn.com/",mode);
    let shopping=href("http://search.msn.com/results.asp?q=shopping",mode);
    let money=href("http://search.msn.com/results.asp?q=finance",mode);
    let chat=href("http://www.retroweb.org/guestbook.html",mode);
    let logo=href("http://www.msn.com/assets/msn_search03_msn.gif",mode);
    let ad=href("http://www.msn.com/assets/msn2003_banner.gif",mode);
    let signin=href("http://www.msn.com/assets/msn_2003_signin.gif",mode);
    format!(r##"<table width="770" border="0" cellpadding="7" cellspacing="0" bgcolor="#003399"><tr><td><font face="Arial" size="2" color="#FFFFFF"><a href="{home}"><font color="#FFFFFF">MSN Home</font></a> &nbsp;|&nbsp; <a href="{mail}"><font color="#FFFFFF">Hotmail</font></a> &nbsp;|&nbsp; <a href="{search}"><font color="#FFFFFF">Search</font></a> &nbsp;|&nbsp; <a href="{shopping}"><font color="#FFFFFF">Shopping</font></a> &nbsp;|&nbsp; <a href="{money}"><font color="#FFFFFF">Money</font></a> &nbsp;|&nbsp; <a href="{chat}"><font color="#FFFFFF">People &amp; Chat</font></a></font></td><td width="70" align="right"><a href="{mail}"><img src="{signin}" width="66" height="19" border="0" alt="Sign in"></a></td></tr></table>
<table width="770" border="0" cellpadding="0" cellspacing="0" bgcolor="#003399"><tr><td width="140"><a href="{home}"><img src="{logo}" width="140" height="60" border="0" alt="MSN.com" style="display:block"></a></td><td align="center"><img src="{ad}" width="230" height="33" border="0" alt="Advertisement"></td></tr></table>"##)
}

/// MSN Search 2003 visual shell, backed by the same real RetroWeb search as
/// the 2000 UI. It does not claim to operate the discontinued MSN index.
async fn render_msn_search_2003(state:&AppState,_path:&str,params:&HashMap<String,String>,mode:LinkMode)->HttpResponse {
    let q=params.get("q").map(|q|q.trim()).unwrap_or("");
    let hits=if q.is_empty(){Vec::new()}else{run_unified_search(state,q,mode).await};
    let mut content=String::new();
    if q.is_empty() {
        content.push_str("<font face=\"Arial\" size=\"3\" color=\"#003399\"><b>Web Directory</b></font><hr size=\"1\"><table width=\"100%\" border=\"0\" cellpadding=\"4\" cellspacing=\"0\">");
        let categories=[("Entertainment","Celebrities, Games, Movies, Music"),("Work & Money","Business, Companies, Jobs, Finance"),("Computing","Hardware, Internet, Software"),("Shopping","Auctions, Gifts, Online Stores"),("People & Chat","Communities, Chat, Homepages"),("Sports","News, Scores, Recreation"),("Lifestyle","Books, Food, Hobbies"),("News","World, Technology, Headlines")];
        for (i,(category,children)) in categories.iter().enumerate() {
            if i%2==0 {content.push_str("<tr valign=\"top\">");}
            let target=href(&format!("http://search.msn.com/results.asp?q={}",url_encode(category)),mode);
            content.push_str(&format!("<td width=\"50%\"><font face=\"Arial\" size=\"2\"><a href=\"{}\"><b>{}</b></a><br>{}</font></td>",target,html_escape(category),html_escape(children)));
            if i%2==1 {content.push_str("</tr>");}
        }
        content.push_str("</table>");
    } else {
        content.push_str(&format!("<font face=\"Arial\" size=\"2\" color=\"#003399\"><b>Search results for: {}</b></font><br><font face=\"Arial\" size=\"1\">{} results</font><hr size=\"1\">",html_escape(q),hits.len()));
        for (i,hit) in hits.iter().enumerate() {
            content.push_str(&format!("<p><font face=\"Arial\" size=\"2\"><font color=\"#999999\">{}.</font> <a href=\"{}\"><b>{}</b></a><br>{}<br><font size=\"1\" color=\"#666666\">{} &nbsp; {}</font></font></p>",i+1,html_escape(&hit.href),html_escape(&hit.title),html_escape(&hit.snippet),html_escape(&hit.display_url),html_escape(&hit.badge)));
        }
        if hits.is_empty(){content.push_str("<font face=\"Arial\" size=\"2\">No results found. Try a different search.</font>");}
    }
    let (action,hidden)=form_target("http://search.msn.com/results.asp",mode);
    let searchhome=href("http://search.msn.com/",mode);
    let asset=|n:&str|href(&format!("http://www.msn.com/assets/msn_search03_{n}.gif"),mode);
    let header=msn_2003_subpage_header(mode);
    let html=format!(r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 4.01 Transitional//EN">
<html><head><title>MSN Search -- More Useful Everyday</title><meta http-equiv="Content-Type" content="text/html; charset=utf-8"><style type="text/css">body,td,input {{ font-family: Arial, Helvetica, sans-serif; font-size:12px; }} a:link {{ color:#0066CC; }} a:visited {{ color:#663399; }}</style></head>
<body bgcolor="#FFFFFF" text="#000000" link="#0066CC" vlink="#663399" topmargin="0" leftmargin="4">{header}
<table width="770" border="0" cellpadding="0" cellspacing="0"><tr valign="top"><td width="610"><table width="610" border="0" cellpadding="0" cellspacing="0"><tr><td width="221"><a href="{searchhome}"><img src="{logo}" width="221" height="47" border="0" alt="MSN Search" style="display:block"></a></td><td width="383"><img src="{fin}" width="383" height="47" border="0" alt="" style="display:block"></td><td width="6"><img src="{end}" width="6" height="47" border="0" alt="" style="display:block"></td></tr></table>
<table width="610" border="0" cellpadding="0" cellspacing="0" bgcolor="#4B6CBE"><tr><td width="22"><img src="{glass}" width="22" height="16" border="0" alt="" style="display:block"></td><td align="right"><font face="Arial" size="1" color="#FFFFFF"><a href="{searchhome}"><font color="#FFFFFF">Home</font></a> &nbsp;|&nbsp; <a href="{searchhome}"><font color="#FFFFFF">Web Directory</font></a> &nbsp;|&nbsp; <a href="{home}"><font color="#FFFFFF">MSN Home</font></a> &nbsp;</font></td></tr></table>
<table width="610" border="0" cellpadding="10" cellspacing="0" bgcolor="#FFFFFF"><tr><td><form method="GET" action="{action}">{hidden}<font face="Arial" size="2"><b>Search the Web for:</b></font><br><input type="text" name="q" size="40" maxlength="150" value="{query}"> <input type="submit" value="Search"></form>{content}<hr size="1"><font face="Arial" size="1" color="#666666">RetroWeb Search: local sites, configured RSS headlines and Wikipedia. The original MSN Search index is no longer available.</font></td></tr></table></td>
<td width="160" bgcolor="#F0F2F9"><table width="160" cellpadding="8" cellspacing="0" border="0"><tr><td><font face="Arial" size="2" color="#003399"><b>Search MSN</b><br><br><a href="{home}">MSN Home</a><br><a href="{hotmail}">Hotmail</a><br><a href="{searchhome}">New Search</a></font></td></tr></table></td></tr></table>
<table width="770" border="0" cellpadding="6" cellspacing="0" bgcolor="#003399"><tr><td><font face="Arial" size="1" color="#FFFFFF"><b>MSN - More Useful Everyday</b> &nbsp; | &nbsp; <a href="{home}"><font color="#FFFFFF">MSN Home</font></a></font></td></tr></table></body></html>"##,
        header=header,home=href("http://www.msn.com/",mode),hotmail=webmail_href("hotmail","http://www.hotmail.com/",mode),searchhome=searchhome,logo=asset("logo"),fin=asset("fin"),end=asset("end"),glass=asset("glass"),action=action,hidden=hidden,query=html_escape(q),content=content);
    HttpResponse::ok("text/html; charset=utf-8",html.into_bytes(),"startpage-msn-search-2003")
}

/// Generic live RSS stories use a 2003 MSN News layout inspired by the
/// archived 2003 channel story page; original publisher attribution remains.
async fn render_msn_article_2003(state:&AppState,art:&NewsArticle,mode:LinkMode)->HttpResponse {
    let paragraphs=get_or_fetch_article_paragraphs(state,art).await;
    let mut body=String::new();
    for p in &paragraphs {body.push_str(&format!("<p>{}</p>",html_escape(p)));}
    if body.is_empty(){body=format!("<p>{}</p>",html_escape(&art.summary));}
    let image=if art.image_url.is_some(){format!("<p><img src=\"{}\" border=\"0\" alt=\"Story image\"><br><font size=\"1\" color=\"#666666\">{}</font></p>",href(&format!("http://www.msn.com/news-image.gif?id={}",url_encode(&art.id)),mode),html_escape(&art.source_name))}else{String::new()};
    let home=href("http://www.msn.com/",mode);
    let cat=href(&format!("http://www.msn.com/?cat={}",url_encode(&art.category)),mode);
    let search=href("http://search.msn.com/",mode);
    let mail=webmail_href("hotmail","http://www.hotmail.com/",mode);
    let orig=html_escape(&href(&art.url,mode));
    let header=msn_2003_subpage_header(mode);
    let html=format!(r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 4.01 Transitional//EN">
<html><head><title>{title} - MSN News</title><meta http-equiv="Content-Type" content="text/html; charset=utf-8"><style type="text/css">body,td,input {{ font-family: Arial, Helvetica, sans-serif; font-size:12px; }} a:link {{ color:#0066CC; }} a:visited {{ color:#663399; }}</style></head>
<body bgcolor="#FFFFFF" text="#000000" link="#0066CC" vlink="#663399" topmargin="0" leftmargin="4">{header}
<table width="770" border="0" cellpadding="0" cellspacing="0" bgcolor="#003399"><tr><td height="47" bgcolor="#003399"><font face="Arial" size="5" color="#FFFFFF">&nbsp; <b>MSN News</b></font></td><td align="right"><font face="Arial" size="1" color="#FFFFFF">{date} &nbsp;</font></td></tr></table>
<table width="770" border="0" cellpadding="5" cellspacing="0" bgcolor="#4B6CBE"><tr><td><font face="Arial" size="2" color="#FFFFFF"><a href="{home}"><font color="#FFFFFF"><b>News Home</b></font></a> &nbsp; | &nbsp; <a href="{category_url}"><font color="#FFFFFF"><b>{category}</b></font></a> &nbsp; | &nbsp; <a href="{search}"><font color="#FFFFFF"><b>Search</b></font></a> &nbsp; | &nbsp; <a href="{hotmail}"><font color="#FFFFFF"><b>Hotmail</b></font></a></font></td></tr></table>
<table width="770" border="0" cellpadding="0" cellspacing="0"><tr><td colspan="3" bgcolor="#E9ECF7"><font face="Arial" size="2" color="#003399">&nbsp; <b>News &gt; {category}</b></font></td></tr><tr valign="top">
<td width="145" bgcolor="#F2F3F8"><table width="145" border="0" cellpadding="7" cellspacing="0"><tr><td><font face="Arial" size="2" color="#003399"><b>MSN News</b><br><br><a href="{home}">Top Headlines</a><br><a href="{category_url}">{category}</a><br><a href="{search}">Search the Web</a><br><a href="{hotmail}">Hotmail</a></font></td></tr></table></td>
<td width="465" bgcolor="#FFFFFF"><table width="100%" border="0" cellpadding="10" cellspacing="0"><tr><td><font face="Arial" size="4"><b>{title}</b></font><br><font face="Arial" size="2"><b>{summary}</b></font><p><font face="Arial" size="1" color="#666666">{source} &nbsp; | &nbsp; {author} &nbsp; | &nbsp; {published}</font></p>{image}<font face="Arial" size="2">{body}</font><hr size="1"><font face="Arial" size="2"><a href="{original}">Read the original article at {source}</a><br><a href="{home}">Return to MSN News</a></font></td></tr></table></td>
<td width="160" bgcolor="#F2F3F8"><table width="160" border="0" cellpadding="7" cellspacing="0"><tr><td><font face="Arial" size="2"><b>Also on MSN</b><hr size="1"><a href="{home}">Today's Headlines</a><br><a href="{category_url}">More {category}</a><br><a href="{search}">Search MSN</a><br><a href="{hotmail}">Check Hotmail</a></font></td></tr></table></td></tr></table>
<table width="770" bgcolor="#003399" border="0" cellpadding="6" cellspacing="0"><tr><td><font face="Arial" size="1" color="#FFFFFF"><b>MSN - More Useful Everyday</b> &nbsp; | &nbsp; <a href="{home}"><font color="#FFFFFF">MSN Home</font></a></font></td></tr></table></body></html>"##,
        title=html_escape(&art.title),summary=html_escape(&art.summary),source=html_escape(&art.source_name),author=html_escape(&art.author),published=html_escape(&art.published),category=html_escape(&art.category),category_url=cat,original=orig,home=home,search=search,hotmail=mail,date=msn_2003_date(),image=image,body=body,header=header);
    HttpResponse::ok("text/html; charset=utf-8",html.into_bytes(),"startpage-msn-article-2003")
}

/// The date reflects the RetroWeb host's local clock and timezone.
fn msn_local_date() -> (&'static str, i32) {
    let names = ["JANUARY", "FEBRUARY", "MARCH", "APRIL", "MAY", "JUNE", "JULY", "AUGUST", "SEPTEMBER", "OCTOBER", "NOVEMBER", "DECEMBER"];
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut parts: libc::tm = std::mem::zeroed();
        #[cfg(not(windows))]
        let ok = !libc::localtime_r(&now, &mut parts).is_null();
        #[cfg(windows)]
        let ok = libc::localtime_s(&mut parts, &now) == 0;
        if ok && (0..12).contains(&parts.tm_mon) && (1..=31).contains(&parts.tm_mday) {
            return (names[parts.tm_mon as usize], parts.tm_mday);
        }
    }
    ("", 0)
}

/// MSN Search is emulated; results are actual RetroWeb local/RSS/Wikipedia
/// results, not a claim that the long-discontinued historical index is live.
async fn render_msn_search(state: &AppState, _path: &str, params: &HashMap<String,String>, mode: LinkMode) -> HttpResponse {
    let q=params.get("q").map(|x| x.as_str()).unwrap_or("").trim();
    let hits=if q.is_empty() { Vec::new() } else { run_unified_search(state,q,mode).await };
    let mut list=String::new();
    if !q.is_empty() {
        list.push_str(&format!("<font face=\"Arial\" size=\"2\"><b>Search results for: {}</b><br>{} results</font><hr size=\"1\">",html_escape(q),hits.len()));
        for hit in &hits {
            list.push_str(&format!("<p><font face=\"Arial\" size=\"2\"><a href=\"{}\"><b>{}</b></a><br>{}<br><font color=\"#008000\" size=\"1\">{} &nbsp; {}</font></font></p>",html_escape(&hit.href),html_escape(&hit.title),html_escape(&hit.snippet),html_escape(&hit.display_url),html_escape(&hit.badge)));
        }
        if hits.is_empty() { list.push_str("<font face=\"Arial\" size=\"2\">No results found. Try a different search.</font>"); }
    } else {
        list.push_str("<font face=\"Arial\" size=\"3\"><b>Web Directory</b></font><hr size=\"1\"><font face=\"Arial\" size=\"2\">Search for news, local sites, and encyclopedia articles.</font>");
    }
    let (action,hidden)=form_target("http://search.msn.com/results.asp",mode);
    let html=format!(r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 3.2 Final//EN">
<html><head><title>MSN Search</title></head><body bgcolor="#FFFFFF" text="#000000" link="#000080" vlink="#663399">
<table width="760" border="0" cellspacing="1" cellpadding="4" bgcolor="#336699"><tr bgcolor="#FFFFFF" align="center"><td><a href="{home}">MSN Home</a></td><td><a href="{mail}">Hotmail</a></td><td><b>Web Search</b></td><td><a href="{shopping}">Shopping</a></td><td><a href="{money}">Money</a></td><td><a href="{chat}">People &amp; Chat</a></td></tr></table>
<table width="760" border="0" cellpadding="5" cellspacing="0"><tr><td width="150"><a href="{home}"><img src="{logo}" width="140" height="60" border="0" alt="MSN"></a></td><td valign="bottom"><font face="Arial" size="5" color="#336699"><b>MSN Search</b></font></td></tr></table>
<table width="760" border="0" cellpadding="5" cellspacing="0" bgcolor="#336699"><tr><td><font face="Arial" size="2" color="#FFFFFF"><b>Search Home &nbsp; | &nbsp; Web Search</b></font></td></tr></table>
<table width="760" border="0" cellpadding="10" cellspacing="0"><tr valign="top"><td width="160" bgcolor="#FFFFCC"><font face="Arial" size="2"><b>Search the Web</b><br><br><a href="{home}">MSN Home</a><br><a href="{searchhome}">New Search</a><br><a href="{mail}">Hotmail</a></font></td><td><form method="GET" action="{action}">{hidden}<font face="Arial" size="2"><b>Search the Web for:</b></font><br><input type="text" name="q" size="35" value="{q}"> <input type="submit" value="Search"></form>{list}<hr size="1"><font face="Arial" size="1">RetroWeb Search: local sites, configured news feeds and Wikipedia. The original MSN Search index is no longer available.</font></td></tr></table></body></html>"##,
      home=href("http://www.msn.com/",mode),mail=webmail_href("hotmail","http://www.hotmail.com/",mode),searchhome=href("http://search.msn.com/",mode),
      shopping=href("http://search.msn.com/results.asp?q=shopping",mode),money=href("http://search.msn.com/results.asp?q=finance",mode),chat=href("http://www.retroweb.org/guestbook.html",mode),logo=href("http://www.msn.com/assets/msn_search_2000.gif",mode),action=action,hidden=hidden,q=html_escape(q),list=list);
    HttpResponse::ok("text/html; charset=utf-8",html.into_bytes(),"startpage-msn-search")
}

/// A dedicated MSN-styled reader, separate from the other portals' generic reader.
async fn render_msn_article(state: &AppState, art: &NewsArticle, mode: LinkMode) -> HttpResponse {
    let paragraphs=get_or_fetch_article_paragraphs(state,art).await;
    let mut body=String::new();
    for p in &paragraphs { body.push_str(&format!("<p><font face=\"Arial,Helvetica\" size=\"2\">{}</font></p>",html_escape(p))); }
    if body.is_empty() { body=format!("<p>{}</p>",html_escape(&art.summary)); }
    let image=if art.image_url.is_some() { format!("<p><img src=\"{}\" border=\"0\" alt=\"Story image\"></p>",href(&format!("http://www.msn.com/news-image.gif?id={}",url_encode(&art.id)),mode)) } else { String::new() };
    let (month,day)=msn_local_date();
    let html=format!(r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 3.2 Final//EN">
<html><head><title>{title} - MSN News</title></head><body bgcolor="#FFFFFF" text="#000000" link="#000080" vlink="#663399" topmargin="0" leftmargin="3">
<table width="760" border="0" cellpadding="0" cellspacing="0"><tr><td width="192"><a href="{home}"><img src="{logo}" width="140" height="60" border="0" alt="MSN"></a></td><td valign="bottom"><font face="Arial" size="5" color="#336699"><b>News</b></font></td><td align="right" valign="bottom"><font face="Arial" size="2"><b>{month}</b></font> <font face="Arial" size="5"><b>{day}</b></font></td></tr></table>
<table width="760" border="0" cellpadding="4" cellspacing="1" bgcolor="#336699"><tr align="center" bgcolor="#FFFFFF"><td><a href="{home}"><b>Home</b></a></td><td><a href="{mail}"><b>Hotmail</b></a></td><td><a href="{search}"><b>Search</b></a></td><td><a href="{home}"><b>News</b></a></td><td><a href="{chat}"><b>People &amp; Chat</b></a></td></tr></table>
<table width="760" border="0" cellpadding="4" cellspacing="3" bgcolor="#336699"><tr valign="top"><td width="160" bgcolor="#FFFFCC"><font face="Arial" size="2"><b>MSN News</b><br><br><a href="{home}">Today's Headlines</a><br><a href="{category}">{cat}</a><br><a href="{search}">Search the Web</a><br><a href="{mail}">Hotmail</a></font></td>
<td width="560" bgcolor="#FFFFFF"><font face="Arial" size="1" color="#336699"><b>MSN NEWS &gt; {cat}</b></font><hr size="1" noshade><font face="Arial" size="5"><b>{title}</b></font><br><font face="Arial" size="2"><b>{summary}</b></font><p><font face="Arial" size="1">{source} &middot; {author} &middot; {published}</font></p>{image}{body}<hr size="1"><font face="Arial" size="2"><a href="{original}">Read the original article at {source}</a><br><a href="{home}">Return to MSN News</a></font></td></tr></table>
<table width="760" bgcolor="#336699" border="0" cellpadding="4"><tr><td><font face="Arial" size="1" color="#FFFFFF">MSN.com &nbsp; | &nbsp; News from {source}</font></td></tr></table></body></html>"##,
      home=href("http://www.msn.com/",mode),logo=href("http://www.msn.com/assets/msn_2000_logo.gif",mode),mail=webmail_href("hotmail","http://www.hotmail.com/",mode),search=href("http://search.msn.com/",mode),chat=href("http://www.retroweb.org/guestbook.html",mode),category=href(&format!("http://www.msn.com/?cat={}",url_encode(&art.category)),mode),cat=html_escape(&art.category),title=html_escape(&art.title),summary=html_escape(&art.summary),source=html_escape(&art.source_name),author=html_escape(&art.author),published=html_escape(&art.published),original=href(&art.url,mode),month=month,day=day,image=image,body=body);
    HttpResponse::ok("text/html; charset=utf-8",html.into_bytes(),"startpage-msn-article")
}

// ═════════════════════════════════════════════════════════════════════════════
// 4. PRODIGY INTERNET (1997/1998) — prodigy.com / prodigy.net
// ═════════════════════════════════════════════════════════════════════════════

async fn render_prodigy(
    state: &AppState,
    req: &ParsedRequest,
    path: &str,
    params: &HashMap<String, String>,
    mode: LinkMode,
) -> HttpResponse {
    let articles = ensure_feeds_fresh(state).await;

    if path == "/news" {
        if let Some(id) = params.get("id") {
            if let Some(art) = articles.iter().find(|a| &a.id == id) {
                return render_portal_article_page(
                    state,
                    art,
                    "Prodigy Internet Personal Wire",
                    "#001F5B",
                    "#FFFBEA",
                    "http://www.prodigy.com/",
                    "http://www.prodigy.com/",
                    "http://www.prodigy.com/logos/prodigy.gif",
                    mode,
                    "startpage-prodigy",
                )
                .await;
            }
        }
    }

    // Prodigy Classic Member Bulletin Board (`/bbs`)
    if path == "/bbs" {
        if req.method == "POST" {
            append_guestbook_post(state, req).await;
            return HttpResponse::redirect(href("http://www.prodigy.com/bbs", mode), "prodigy-bbs");
        }
        let entries = load_guestbook(state).await;
        let mut posts = String::new();
        for e in entries.iter().rev().take(20) {
            posts.push_str(&format!(
                "<table width=\"100%\" border=\"1\" cellpadding=\"5\" cellspacing=\"0\" bgcolor=\"#FFFDF0\">\r\n\
                <tr bgcolor=\"#001F5B\"><td><font face=\"Courier New, Courier\" size=\"2\" color=\"#FFCC00\"><b>FROM: {}</b> &middot; [{}]</font></td>\
                <td align=\"right\"><font face=\"Courier New, Courier\" size=\"2\" color=\"#FFFFFF\">{}</font></td></tr>\r\n\
                <tr><td colspan=\"2\"><font face=\"Courier New, Courier\" size=\"2\">{}</font></td></tr></table><br>\r\n",
                html_escape(&e.name),
                html_escape(&e.browser),
                html_escape(&e.date),
                html_escape(&e.message),
            ));
        }
        let post_action = match mode {
            LinkMode::ForwardProxy => "http://www.prodigy.com/bbs".to_string(),
            LinkMode::WebPortal => "/_proxy/http://www.prodigy.com/bbs".to_string(),
        };
        let html = format!(
            r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 3.2 Final//EN">
<html><head><title>Prodigy Classic Member Bulletin Board</title></head>
<body bgcolor="#001F5B" text="#FFFFCC" link="#FFCC00" vlink="#66CCFF">
<center>
<a href="{home}"><img src="{logo}" width="256" height="68" border="0" alt="Prodigy"></a><br>
<font face="Courier New, Courier" size="4" color="#FFCC00"><b>* * PRODIGY CLASSIC MEMBER BULLETIN BOARD * *</b></font>
<table width="600" border="2" cellpadding="8" cellspacing="0" bgcolor="#FFFFFF">
<tr><td><font color="#000000">
<form method="POST" action="{post_action}">
<font face="Arial, Helvetica" size="2"><b>Post a Bulletin to All Prodigy &amp; RetroWeb Members:</b><br>
Member Handle: <input type="text" name="name" size="18" value="PRODIGY_USER"> &nbsp;
Homepage: <input type="text" name="homepage" size="22" value="http://www.cybercafe96.org/"><br>
Bulletin:<br><textarea name="message" rows="3" cols="58"></textarea><br>
<input type="submit" value="Post Bulletin"></font>
</form>
<hr size="1">
{posts}
</font></td></tr></table>
</center>
{bar}
</body></html>"##,
            home = href("http://www.prodigy.com/", mode),
            logo = href("http://www.prodigy.com/logos/prodigy.gif", mode),
            post_action = post_action,
            posts = posts,
            bar = startpage_footer_bar_without(mode, &["mindspring"]),
        );
        return HttpResponse::ok(
            "text/html; charset=utf-8",
            html.into_bytes(),
            "startpage-prodigy",
        );
    }

    let weather = fetch_live_weather(state, "Zurich").await;
    let local_sites = list_local_sites(&state.data_dir).await;

    let mut wire_html = String::new();
    for art in articles.iter().take(10) {
        let u = href(&format!("http://www.prodigy.com/news?id={}", art.id), mode);
        wire_html.push_str(&format!(
            "<li><a href=\"{u}\"><b>{}</b></a> <font size=\"1\" color=\"#666666\">({} &middot; {})</font><br>\
            <font size=\"2\">{}</font></li>\r\n",
            html_escape(&art.title),
            html_escape(&art.source_name),
            html_escape(&art.category),
            html_escape(&art.summary)
        ));
    }

    let mut homestead_html = String::new();
    for s in &local_sites {
        let u = href(&format!("http://{}/", s.domain), mode);
        homestead_html.push_str(&format!(
            "&bull; <a href=\"{u}\"><b>{}</b></a> ({} files)<br>\r\n",
            html_escape(&s.domain),
            s.file_count
        ));
    }

    let (search_action, search_hidden) = form_target("http://www.google.com/search", mode);
    let html = format!(
        r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 3.2 Final//EN">
<html>
<head><title>Prodigy Internet -- Personal Start Page</title></head>
<body bgcolor="#FFFDF5" text="#000000" link="#001F5B" vlink="#663366" alink="#CC0000">
<center>
<table width="630" border="0" cellpadding="4" cellspacing="0" bgcolor="#001F5B">
<tr>
<td width="265"><a href="{home}"><img src="{logo}" width="256" height="68" border="0" alt="Prodigy"></a></td>
<td align="right" valign="middle">
<font face="Arial, Helvetica" size="2" color="#FFCC00"><b>PRODIGY INTERNET PERSONAL START PAGE</b></font><br>
<font face="Courier New, Courier" size="2" color="#FFFFFF">Weather: {w_city} {w_temp} ({w_cond})</font>
</td>
</tr>
<tr bgcolor="#FFCC00">
<td colspan="2" align="center">
<font face="Arial, Helvetica" size="2" color="#001F5B">
<b>[JUMP]:</b>
<a href="{pmail}"><b>Prodigy Mail (@prodigy.net)</b></a> |
<a href="{bbs}"><b>Classic Bulletin Boards</b></a> |
<a href="{msn}"><b>MSN News</b></a> |
<a href="{yahoo}"><b>Yahoo! Guide</b></a> |
<a href="{aol}"><b>AOL.com</b></a> |
<a href="{ftp}"><b>Member File Lib</b></a>
</font>
</td>
</tr>
</table>

<table width="630" border="1" cellpadding="6" cellspacing="0" bgcolor="#FFFFFF">
<tr>
<td colspan="2" bgcolor="#EAEFF8" align="center">
<form method="GET" action="{search_action}">
{search_hidden}
<font face="Arial, Helvetica" size="2"><b>Excite / Prodigy Net Search:</b></font>
<input type="text" name="q" size="34" value="">
<input type="submit" value="Go Get It!">
</form>
</td>
</tr>
<tr valign="top">
<td width="65%">
<font face="Arial, Helvetica" size="3" color="#001F5B"><b>Prodigy Personal News Wire (Live RSS)</b></font>
<hr size="1">
<ul><font face="Times New Roman, Times" size="3">{wire_html}</font></ul>
</td>
<td width="35%" bgcolor="#F9F5E3">
<table width="100%" border="1" cellpadding="4" cellspacing="0" bgcolor="#FFFFFF">
<tr bgcolor="#CC0000"><td><font face="Arial, Helvetica" size="2" color="#FFFFFF"><b>Prodigy Personal Mail</b></font></td></tr>
<tr><td><font face="Arial, Helvetica" size="2">
<img src="/__retroweb__/icon/mail_unread.gif" width="16" height="16" align="absmiddle" border="0">
<a href="{pmail}"><b>Open Prodigy Mailbox</b></a><br>
<font size="1">Get your free <b>@prodigy.net</b> Webmail + POP3/IMAP4 box: <a href="{pmail_signup}"><b>Enroll Now!</b></a></font>
</font></td></tr>
</table>
<br>
<font face="Arial, Helvetica" size="2" color="#001F5B"><b>Prodigy Classic Communities</b></font>
<hr size="1">
<font face="Arial, Helvetica" size="2">
&bull; <a href="{bbs}"><b>Member Bulletin Board</b></a><br>
&bull; <a href="{gb}"><b>RetroWeb Guestbook</b></a><br>
&bull; <a href="{rand}"><b>Random '90s Time Capsule</b></a><br><br>
<b>Personal Web Pages:</b><br>
{homestead_html}
<br>
<b>Living Digital:</b><br>
&bull; <a href="{slashdot}">Slashdot Computing</a><br>
&bull; <a href="{idsoft}">Quake &amp; Doom Shrine</a><br>
&bull; <a href="{nasa}">NASA Space Watch</a>
</font>
<hr size="1">
<center><img src="{counter}" width="86" height="22" alt="[Counter]"></center>
</td>
</tr>
</table>
{bar}
</center>
</body>
</html>
"##,
        home = href("http://www.prodigy.com/", mode),
        logo = "/__retroweb__/asset/prodigy_logo.gif",
        w_city = html_escape(&weather.location),
        w_temp = html_escape(&weather.temp_c),
        w_cond = html_escape(&weather.condition),
        pmail = webmail_href("prodigy", "http://www.prodigy.com/mail", mode),
        pmail_signup = webmail_href("prodigy/signup", "http://www.prodigy.com/mail/signup", mode),
        bbs = href("http://www.prodigy.com/bbs", mode),
        msn = href("http://www.msn.com/", mode),
        yahoo = href("http://www.yahoo.com/", mode),
        aol = href("http://www.aol.com/", mode),
        ftp = href("ftp://ftp.retroweb.org/pub/", mode),
        search_action = search_action,
        search_hidden = search_hidden,
        wire_html = wire_html,
        gb = href("http://www.retroweb.org/guestbook.html", mode),
        rand = href("http://www.retroweb.org/random", mode),
        homestead_html = homestead_html,
        slashdot = href("http://slashdot.org/", mode),
        idsoft = href("http://www.idsoftware.com/", mode),
        nasa = href("http://www.nasa.gov/", mode),
        counter = href(
            "http://www.prodigy.com/cgi-bin/counter.gif?site=prodigy",
            mode
        ),
        bar = startpage_footer_bar_without(mode, &["mindspring"]),
    );
    HttpResponse::ok(
        "text/html; charset=utf-8",
        html.into_bytes(),
        "startpage-prodigy",
    )
}

// ═════════════════════════════════════════════════════════════════════════════
// 5. AOL.COM (1997/1998) — aol.com / www.aol.com
// ═════════════════════════════════════════════════════════════════════════════

async fn render_aol(
    state: &AppState,
    path: &str,
    params: &HashMap<String, String>,
    mode: LinkMode,
    user_agent: Option<&str>,
) -> HttpResponse {
    if let Some(response) = aol_sections::render(path, mode) { return response; }
    let articles = ensure_feeds_fresh(state).await;
    if path == "/news-image.gif" {
        if let Some(art) = params.get("id").and_then(|id| articles.iter().find(|a| &a.id == id)) {
            return crate::news_images::serve(state, art).await;
        }
        return HttpResponse::retro_error(404, "Not Found", "Image unavailable", "The story was not found.");
    }

    // AOL Keyword Jump (`/keyword?kw=...`)
    if path == "/keyword" {
        let kw = params
            .get("kw")
            .map(|s| s.trim().to_ascii_uppercase())
            .unwrap_or_default();
        let target = match kw.as_str() {
            "MAIL" | "NETMAIL" | "EMAIL" => webmail_href("aol", "http://www.aol.com/netmail", mode),
            "SIGNUP" | "REGISTER" => {
                webmail_href("aol/signup", "http://www.aol.com/netmail/signup", mode)
            }
            "HOTMAIL" => webmail_href("hotmail", "http://www.hotmail.com/", mode),
            "NEWS" | "HEADLINES" => href("http://www.aol.com/news", mode),
            "TECH" | "COMPUTING" => href("http://www.msn.com/?cat=Technology", mode),
            "MINDSPRING" | "ISP" => href("http://www.mindspring.com/", mode),
            "REFERENCE" | "ENCYCLOPEDIA" => href("http://www.mindspring.com/reference.html", mode),
            "FTP" | "DOWNLOAD" | "FILES" | "SOFTWARE" => href("ftp://ftp.retroweb.org/pub/", mode),
            "BBS" | "PRODIGY" => href("http://www.prodigy.com/bbs", mode),
            "GUESTBOOK" | "CHAT" => href("http://www.retroweb.org/guestbook.html", mode),
            "MSN" | "WEATHER" => href("http://www.msn.com/", mode),
            "YAHOO" | "DIRECTORY" => href("http://www.yahoo.com/", mode),
            "GOOGLE" | "SEARCH" => href("http://www.google.com/", mode),
            "RANDOM" | "LUCKY" => href("http://www.retroweb.org/random", mode),
            "STATUS" | "PROXY" | "SETUP" => href("http://www.retroweb.org/status.html", mode),
            _ if !kw.is_empty() => href(
                &format!("http://www.google.com/search?q={}", url_encode(&kw)),
                mode,
            ),
            _ => href("http://www.aol.com/", mode),
        };
        return HttpResponse::redirect(target, "aol-keyword");
    }

    if path == "/news" {
        if let Some(id) = params.get("id") {
            if let Some(art) = articles.iter().find(|a| &a.id == id) {
                return render_portal_article_page(
                    state,
                    art,
                    "AOL Newsstand",
                    "#003366",
                    "#EEF4FA",
                    "http://www.aol.com/",
                    "http://www.aol.com/news",
                    "http://www.aol.com/logos/aol.gif",
                    mode,
                    "startpage-aol",
                )
                .await;
            }
        }
        let mut list = String::new();
        for art in articles.iter().take(25) {
            let u = href(&format!("http://www.aol.com/news?id={}", art.id), mode);
            list.push_str(&format!(
                "<p>&bull; <a href=\"{u}\"><b>{}</b></a> <font size=\"1\" color=\"#003366\">[{}]</font><br><font size=\"2\">{}</font></p>\r\n",
                html_escape(&art.title),
                html_escape(&art.source_name),
                html_escape(&art.summary)
            ));
        }
        let html = format!(
            r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 3.2 Final//EN">
<html><head><title>AOL.COM -- Newsstand</title></head>
<body bgcolor="#FFFFFF" text="#000000" link="#003366" vlink="#663399">
<center><a href="{home}"><img src="{logo}" width="256" height="68" border="0" alt="AOL.com"></a>
<h3>AOL Newsstand -- Live RSS Headlines</h3></center>
<blockquote>{list}</blockquote>
{bar}
</body></html>"##,
            home = href("http://www.aol.com/", mode),
            logo = href("http://www.aol.com/logos/aol.gif", mode),
            list = list,
            bar = startpage_footer_bar(mode),
        );
        return HttpResponse::ok(
            "text/html; charset=utf-8",
            html.into_bytes(),
            "startpage-aol",
        );
    }

    aol_home::render(state, &articles, params, mode, windows_xp_or_newer(user_agent.unwrap_or(""))).await
        .with_header("Vary", "User-Agent")
}

// ═════════════════════════════════════════════════════════════════════════════
// 6. MINDSPRING ENTERPRISES (1998) — mindspring.com / mindspring.net
// ═════════════════════════════════════════════════════════════════════════════

async fn render_mindspring(
    state: &AppState,
    path: &str,
    params: &HashMap<String, String>,
    mode: LinkMode,
) -> HttpResponse {
    let articles = ensure_feeds_fresh(state).await;

    if path == "/news" {
        if let Some(id) = params.get("id") {
            if let Some(art) = articles.iter().find(|a| &a.id == id) {
                return render_portal_article_page(
                    state,
                    art,
                    "MindSpring Subscribers' News Desk",
                    "#000066",
                    "#FFFDF2",
                    "http://www.mindspring.com/",
                    "http://www.mindspring.com/",
                    "http://www.mindspring.com/assets/mindspring_logo.gif",
                    mode,
                    "startpage-mindspring",
                )
                .await;
            }
        }
    }

    if path == "/pop.html" || path == "/access.html" {
        let html = format!(
            r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 3.2 Final//EN">
<html><head><title>MindSpring -- Local 56K V.90 &amp; ISDN Dial-Up Access Numbers</title></head>
<body bgcolor="#FFFFFF" text="#000000" link="#000066" vlink="#660066">
<center>
<table width="620" border="0" cellpadding="8" cellspacing="0" bgcolor="#000066">
  <tr><td><a href="{home}"><img src="/__retroweb__/asset/mindspring_logo.gif" border="0" alt="MindSpring"></a></td>
      <td align="right"><font face="Arial,Helvetica" size="3" color="#FFCC00"><b>Nationwide 56K V.90 &amp; K56flex POP Directory</b></font></td></tr>
</table>
<table width="620" border="1" cellpadding="8" cellspacing="0" bordercolor="#000066">
  <tr bgcolor="#FFCC00"><th>City / Metro POP</th><th>Local Number</th><th>Modem Standards</th><th>Status</th></tr>
  <tr><td>Atlanta, GA (HQ)</td><td><code>(404) 815-0770</code></td><td>V.90 56K / x2 / ISDN</td><td><b>ONLINE</b></td></tr>
  <tr bgcolor="#F7F7F7"><td>Boston, MA</td><td><code>(617) 451-5600</code></td><td>V.90 56K / V.34 33.6K</td><td><b>ONLINE</b></td></tr>
  <tr><td>Chicago, IL</td><td><code>(312) 554-8800</code></td><td>V.90 56K / ISDN 128K</td><td><b>ONLINE</b></td></tr>
  <tr bgcolor="#F7F7F7"><td>New York, NY</td><td><code>(212) 369-5600</code></td><td>V.90 56K / K56flex</td><td><b>ONLINE</b></td></tr>
  <tr><td>San Francisco / San Jose, CA</td><td><code>(415) 908-5600</code></td><td>V.90 56K / ISDN</td><td><b>ONLINE</b></td></tr>
  <tr bgcolor="#F7F7F7"><td>Seattle, WA</td><td><code>(206) 447-5600</code></td><td>V.90 56K / V.34</td><td><b>ONLINE</b></td></tr>
  <tr><td>Zurich / Euro-ISDN Gateway</td><td><code>+41 1 212 5600</code></td><td>Euro-ISDN / V.90</td><td><b>ONLINE</b></td></tr>
</table>
<p><font face="Arial,Helvetica" size="2"><b>RetroWeb LAN Tip:</b> Set your browser HTTP &amp; FTP proxy to port <b>8080</b> — no phone line required!</font></p>
</center>{bar}</body></html>"##,
            home = href("http://www.mindspring.com/", mode),
            bar = startpage_footer_bar_without(mode, &["prodigy"]),
        );
        return HttpResponse::ok(
            "text/html; charset=utf-8",
            html.into_bytes(),
            "startpage-mindspring",
        );
    }

    if path == "/reference.html" {
        let topic = params.get("topic").cloned().unwrap_or_default();
        let mut results_html = String::new();
        if !topic.trim().is_empty() {
            let wiki = search_wikipedia(state, &topic, mode).await;
            for h in wiki {
                results_html.push_str(&format!(
                    "<li><a href=\"{}\"><b>{}</b></a> -- {}</li>\r\n",
                    h.href,
                    html_escape(&h.title),
                    html_escape(&h.snippet)
                ));
            }
        }
        let (action, hidden) = form_target("http://www.mindspring.com/reference.html", mode);
        let html = format!(
            r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 3.2 Final//EN">
<html><head><title>MindSpring Reference &amp; Research Desk</title></head>
<body bgcolor="#FFFFFF" text="#000000" link="#000066" vlink="#660066">
<center>
<table width="620" border="0" cellpadding="8" cellspacing="0" bgcolor="#000066">
  <tr><td><a href="{home}"><img src="/__retroweb__/asset/mindspring_logo.gif" border="0" alt="MindSpring"></a></td>
      <td align="right"><font face="Arial,Helvetica" size="3" color="#FFCC00"><b>MindSpring Subscriber Reference Desk</b></font></td></tr>
</table>
<table width="620" border="1" cellpadding="10" cellspacing="0" bgcolor="#FFFDF4">
<tr><td>
<form method="GET" action="{action}">
{hidden}
<font face="Arial,Helvetica" size="2"><b>Search Wikipedia Articles:</b></font><br>
<input type="text" name="topic" size="36" value="{t_esc}">
<input type="submit" value="Search Reference">
</form>
<ul>{results_html}</ul>
</td></tr></table>
</center>{bar}</body></html>"##,
            home = href("http://www.mindspring.com/", mode),
            action = action,
            hidden = hidden,
            t_esc = html_escape(&topic),
            results_html = results_html,
            bar = startpage_footer_bar_without(mode, &["prodigy"]),
        );
        return HttpResponse::ok(
            "text/html; charset=utf-8",
            html.into_bytes(),
            "startpage-mindspring",
        );
    }

    // Main Authentic December 1998 MindSpring Subscriber Startpage (`mindspring.com` / `mindspring.net`)
    let weather = fetch_live_weather(state, "Zurich").await;
    let (search_action, search_hidden) = form_target("http://www.google.com/search", mode);

    let mut hot_news_html = String::new();
    for art in articles.iter().take(9) {
        let u = href(
            &format!("http://www.mindspring.com/news?id={}", art.id),
            mode,
        );
        hot_news_html.push_str(&format!(
            "<tr><td valign=\"top\">&bull;</td><td><font face=\"Verdana,Arial,Helvetica\" size=\"2\"><a href=\"{u}\"><b>{}</b></a> <font size=\"1\" color=\"#666666\">[{}]</font><br><font size=\"1\">{}</font></font></td></tr>\r\n",
            html_escape(&art.title),
            html_escape(&art.source_name),
            html_escape(&art.summary),
        ));
    }

    let html = format!(
        r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 3.2 Final//EN">
<html>
<head><title>MindSpring.net -- Subscriber Start Page ("Best ISP" -- 1998 PC World)</title></head>
<body bgcolor="#FFFFFF" text="#000000" link="#000066" vlink="#663366" alink="#CC0000" topmargin="0" leftmargin="0" marginwidth="0" marginheight="0">
<center>
<!-- Authentic 1998 MindSpring Deep-Navy Top Banner -->
<table width="635" border="0" cellpadding="6" cellspacing="0" bgcolor="#000066">
<tr>
  <td width="200"><a href="{home}"><img src="/__retroweb__/asset/mindspring_logo.gif" border="0" alt="MindSpring"></a></td>
  <td align="right" valign="middle">
    <font face="Verdana,Arial,Helvetica" size="2" color="#FFCC00"><b>"Best Internet Service Provider" &mdash; 1998 PC World</b></font><br>
    <font face="Verdana,Arial,Helvetica" size="1" color="#FFFFFF">Atlanta, Georgia &middot; Local Weather: <b>{w_city} {w_temp}</b> ({w_cond})</font>
  </td>
</tr>
</table>

<table width="635" border="0" cellpadding="0" cellspacing="0">
<tr valign="top">
  <!-- Authentic 1998 MindSpring Gold Left Navigation Sidebar (#FFCC00) -->
  <td width="165" bgcolor="#FFCC00">
    <table width="165" border="0" cellpadding="6" cellspacing="0">
      <tr><td>
        <center><img src="/__retroweb__/asset/mindspring_conn.gif" border="0" alt="Connection Tool Kit"></center>
        <hr size="1" noshade color="#000066">
        <font face="Verdana,Arial,Helvetica" size="2" color="#000066">
        <b>Subscriber Tools</b><br>
        &bull; <a href="{ms_mail}"><b>Check WebMail</b></a><br>
        &bull; <a href="{ms_signup}"><b>Get @mindspring.com</b></a><br>
        &bull; <a href="{pops}">Access Numbers</a><br>
        &bull; <a href="{ref_p}">Reference Desk</a><br>
        &bull; <a href="{ftp}">TUCOWS / FTP Files</a><br>
        &bull; <a href="{status}">Help Desk &amp; Proxy</a><br>
        <hr size="1" noshade color="#000066">
        <b>Business &amp; Web</b><br>
        &bull; <a href="{msn}">MSN.com</a><br>
        &bull; <a href="{yahoo}">Yahoo! Guide</a><br>
        &bull; <a href="{aol}">AOL.com</a><br>
        &bull; <a href="{hotmail}">MSN Hotmail</a><br>
        &bull; <a href="{gb}">Spring Community</a>
        </font>
        <br><br>
        <center>
          <img src="{counter}" width="86" height="22" alt="[Counter]"><br><br>
          <img src="{b_ns}" width="88" height="31" border="0" alt="Netscape"><br>
          <img src="{b_ie}" width="88" height="31" border="0" alt="Explorer">
        </center>
      </td></tr>
    </table>
  </td>

  <!-- Center & Right News / Search Content -->
  <td width="470" bgcolor="#FFFFFF">
    <table width="100%" border="0" cellpadding="8" cellspacing="0">
      <tr><td bgcolor="#EEF2F9">
        <form method="GET" action="{search_action}">
        {search_hidden}
        <font face="Verdana,Arial,Helvetica" size="2" color="#000066"><b>Spring Search:</b></font>
        <input type="text" name="q" size="28" value="">
        <input type="submit" value="Search the Web">
        </form>
      </td></tr>
      <tr><td>
        <img src="/__retroweb__/asset/mindspring_today.gif" border="0" alt="Today on the Spring"><br>
        <font face="Verdana,Arial,Helvetica" size="1" color="#000066">Core Values &amp; Beliefs: <i>"We respect the individual, and believe that individuals who are treated with respect and given responsibility respond by giving their best."</i></font>
        <hr size="1" noshade color="#000066">
        <img src="/__retroweb__/asset/mindspring_hotnews.gif" border="0" alt="Hot News"><br>
        <table width="100%" border="0" cellpadding="3" cellspacing="0">
          {hot_news_html}
        </table>
      </td></tr>
    </table>
  </td>
</tr>
</table>
{bar}
</center>
</body>
</html>
"##,
        home = href("http://www.mindspring.com/", mode),
        w_city = html_escape(&weather.location),
        w_temp = html_escape(&weather.temp_c),
        w_cond = html_escape(&weather.condition),
        ms_mail = webmail_href("mindspring", "http://www.mindspring.com/mail", mode),
        ms_signup = webmail_href(
            "mindspring/signup",
            "http://www.mindspring.com/mail/signup",
            mode
        ),
        pops = href("http://www.mindspring.com/pop.html", mode),
        ref_p = href("http://www.mindspring.com/reference.html", mode),
        ftp = href("ftp://ftp.retroweb.org/pub/", mode),
        status = href("http://www.retroweb.org/status.html", mode),
        msn = href("http://www.msn.com/", mode),
        yahoo = href("http://www.yahoo.com/", mode),
        aol = href("http://www.aol.com/", mode),
        hotmail = webmail_href("hotmail", "http://www.hotmail.com/", mode),
        gb = href("http://www.retroweb.org/guestbook.html", mode),
        counter = href(
            "http://www.mindspring.com/cgi-bin/counter.gif?site=mindspring",
            mode
        ),
        b_ns = href("http://www.mindspring.com/badges/netscape.gif", mode),
        b_ie = href("http://www.mindspring.com/badges/ie.gif", mode),
        search_action = search_action,
        search_hidden = search_hidden,
        hot_news_html = hot_news_html,
        bar = startpage_footer_bar_without(mode, &["prodigy"]),
    );
    HttpResponse::ok(
        "text/html; charset=utf-8",
        html.into_bytes(),
        "startpage-mindspring",
    )
}

// ═════════════════════════════════════════════════════════════════════════════
// 7. SHARED RETROWEB NODE SERVICES — retroweb.org / www.retroweb.org
// ═════════════════════════════════════════════════════════════════════════════

async fn render_retroweb_node(
    state: &AppState,
    req: &ParsedRequest,
    path: &str,
    _params: &HashMap<String, String>,
    client_addr: &str,
    mode: LinkMode,
) -> HttpResponse {
    match path {
        "/bookmarks.htm" => {
            let bm = render_netscape_bookmarks_file(state).await;
            HttpResponse::ok("text/html", bm.into_bytes(), "retroweb-node").with_header(
                "Content-Disposition",
                "attachment; filename=\"BOOKMARK.HTM\"",
            )
        }
        "/random" => {
            let settings = state.settings.read().await.clone();
            let mut pool = vec![
                "http://www.msn.com/".to_string(),
                "http://www.yahoo.com/".to_string(),
                "http://www.google.com/".to_string(),
                "http://www.aol.com/".to_string(),
                "http://www.prodigy.com/".to_string(),
                "http://www.mindspring.com/".to_string(),
                "http://home.netscape.com/".to_string(),
                "http://www.cybercafe96.org/".to_string(),
            ];
            for r in &settings.domain_rules {
                if r.mode != DomainMode::Block {
                    pool.push(format!("http://{}/", r.domain));
                }
            }
            let idx = (state.stats.total_requests.load(Ordering::Relaxed) as usize) % pool.len();
            HttpResponse::redirect(href(&pool[idx], mode), "retroweb-random")
        }
        "/guestbook.html" => render_guestbook_page(state, mode).await,
        "/cgi-bin/guestbook" if req.method == "POST" => {
            append_guestbook_post(state, req).await;
            HttpResponse::redirect(
                href("http://www.retroweb.org/guestbook.html", mode),
                "retroweb-guestbook",
            )
        }
        "/status.html" | "/" => render_status_page(state, req, client_addr, mode).await,
        _ => render_status_page(state, req, client_addr, mode).await,
    }
}

// ═════════════════════════════════════════════════════════════════════════════
// SHARED FULL-ARTICLE HTML 3.2 READER, SEARCH, WEATHER & GUESTBOOK HELPERS
// ═════════════════════════════════════════════════════════════════════════════

#[allow(clippy::too_many_arguments)]
async fn render_portal_article_page(
    state: &AppState,
    art: &NewsArticle,
    masthead_title: &str,
    banner_bg: &str,
    box_bg: &str,
    portal_home: &str,
    portal_news_index: &str,
    logo_raw_url: &str,
    mode: LinkMode,
    source_tag: &str,
) -> HttpResponse {
    let paragraphs = get_or_fetch_article_paragraphs(state, art).await;
    let mut body_html = String::new();
    for p in &paragraphs {
        body_html.push_str(&format!(
            "<p><font face=\"Times New Roman, Times\" size=\"3\">{}</font></p>\r\n",
            html_escape(p)
        ));
    }
    if body_html.is_empty() {
        body_html.push_str(&format!(
            "<p><font face=\"Times New Roman, Times\" size=\"3\">{}</font></p>\r\n",
            html_escape(&art.summary)
        ));
    }

    let article_image = if source_tag == "startpage-msn" && art.image_url.is_some() {
        let img = href(&format!("http://www.msn.com/news-image.gif?id={}", url_encode(&art.id)), mode);
        format!("<p><img src=\"{}\" border=\"0\" alt=\"Story image\"></p>", img)
    } else { String::new() };
    let html = format!(
        r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 3.2 Final//EN">
<html>
<head><title>{title} -- {masthead}</title></head>
<body bgcolor="#FFFFFF" text="#000000" link="#003399" vlink="#663399">
<center>
<table width="620" border="0" cellpadding="5" cellspacing="0" bgcolor="{banner_bg}">
<tr>
<td width="265"><a href="{home}"><img src="{logo}" width="256" height="68" border="0" alt="Portal"></a></td>
<td align="right" valign="middle">
<font face="Arial, Helvetica" size="3" color="#FFFFFF"><b>{masthead}</b></font><br>
<font face="Arial, Helvetica" size="2"><a href="{back}"><font color="#FFCC00">&lt;&lt; Back to Headlines</font></a></font>
</td>
</tr>
</table>
<table width="620" border="1" cellpadding="12" cellspacing="0" bgcolor="{box_bg}">
<tr><td>
<font face="Arial, Helvetica" size="1" color="#990000"><b>{cat} &middot; {src}</b></font><br>
<font face="Arial, Helvetica" size="5"><b>{title}</b></font><br>
<font face="Arial, Helvetica" size="2" color="#555555">By {author} &middot; Published: {pubd}</font>
<hr size="1" noshade>
<table width="100%" border="0" cellpadding="8" cellspacing="0" bgcolor="#FFFFFF">
<tr><td>
{article_image}
{body_html}
<hr size="1">
<font face="Arial, Helvetica" size="2">
&raquo; <a href="{orig}"><b>Open Original Page via Browservice / Raw Live</b></a><br>
&raquo; <a href="{back}"><b>Return to {masthead}</b></a>
</font>
</td></tr>
</table>
</td></tr>
</table>
{bar}
</center>
</body>
</html>
"##,
        title = html_escape(&art.title),
        masthead = html_escape(masthead_title),
        banner_bg = banner_bg,
        box_bg = box_bg,
        home = href(portal_home, mode),
        logo = href(logo_raw_url, mode),
        back = href(portal_news_index, mode),
        cat = html_escape(&art.category.to_uppercase()),
        src = html_escape(&art.source_name),
        author = html_escape(&art.author),
        pubd = html_escape(&art.published),
        article_image = article_image,
        body_html = body_html,
        orig = href(&art.url, mode),
        bar = startpage_footer_bar(mode),
    );
    HttpResponse::ok("text/html", html.into_bytes(), source_tag)
}

#[derive(Debug, Clone)]
struct SearchHit {
    title: String,
    href: String,
    display_url: String,
    snippet: String,
    badge: String,
}

async fn run_unified_search(state: &AppState, query: &str, mode: LinkMode) -> Vec<SearchHit> {
    let q_low = query.trim().to_ascii_lowercase();
    let mut hits = Vec::new();

    // Actual cached HTML is searched first, entirely locally.
    if !q_low.is_empty() {
        for hit in state.search_index.search(state, query, mode).await {
            hits.push(SearchHit { title: hit.title, href: hit.target_url, display_url: hit.url, snippet: hit.snippet, badge: hit.badge });
        }
    }

    // 1. Match Emulated Startpages
    for (u, title, desc) in [
        ("http://www.msn.com/", "MSN.com -- The Microsoft Network", "Live RSS news portal, MSNBC dispatches, 3-day weather & classic web guide."),
        ("http://www.yahoo.com/", "Yahoo! Internet Directory", "Hierarchical 1996/97 Web directory, Yahoo! News wire, and category guide."),
        ("http://www.google.com/", "Google! Search Engine (1998 Beta)", "Fast retro search across local sites, Wayback rules, RSS stories & Wikipedia."),
        ("http://www.aol.com/", "AOL.COM -- America Online on the Web", "12 AOL channels, AOL NetMail (@aol.com), AOL Keywords, NetFind search & AOL Newsstand."),
        ("http://www.prodigy.com/", "Prodigy Internet Personal Start Page", "Prodigy Personal Mail (@prodigy.net), News Wire, Member Homesteads & Prodigy Classic Bulletin Board."),
        ("http://www.mindspring.com/", "MindSpring Enterprises -- Subscriber Start Page", "1998 PC World Best ISP: Hot News RSS wire, 56K V.90 Access Numbers & MindSpring WebMail."),
        ("http://home.netscape.com/", "Netscape Netcenter -- Netscape Communications", "1999 Netcenter portal and 2004 Netscape.com: live RSS newsreader, Net Search, weather and AOL-powered Mail."),
        ("http://www.hotmail.com/", "MSN Hotmail -- Free Web-Based E-Mail", "Register a free @hotmail.com address with Webmail + SMTP, POP3 & IMAP4 support."),
    ] {
        if q_low.is_empty() || title.to_ascii_lowercase().contains(&q_low) || desc.to_ascii_lowercase().contains(&q_low) {
            hits.push(SearchHit {
                title: title.to_string(),
                href: href(u, mode),
                display_url: u.to_string(),
                snippet: desc.to_string(),
                badge: "Emulated Startpage".to_string(),
            });
        }
    }

    // Match top-level local site names without recursively walking every file
    // on every search. Page contents come from the background index above.
    let settings = state.settings.read().await.clone();
    if let Ok(mut entries) = tokio::fs::read_dir(state.data_dir.join("sites")).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
            let domain = entry.file_name().to_string_lossy().into_owned();
            if (q_low.is_empty() || domain.to_ascii_lowercase().contains(&q_low))
                && !settings.find_rule(&domain).is_some_and(|r| r.mode == DomainMode::Block)
                && entry.file_type().await.is_ok_and(|t| t.is_dir() && !t.is_symlink())
            {
                let raw = format!("http://{domain}/");
                hits.push(SearchHit { title: format!("{domain} (Locally Hosted Retro Site)"), href: href(&raw, mode), display_url: raw, snippet: format!("Hosted locally in data/sites/{domain}."), badge: "Local Archive".to_string() });
            }
        }
    }

    for r in &settings.domain_rules {
        if r.mode != DomainMode::Block
            && (q_low.is_empty()
                || r.domain.to_ascii_lowercase().contains(&q_low)
                || r.title.to_ascii_lowercase().contains(&q_low)
                || r.category.to_ascii_lowercase().contains(&q_low))
        {
            let raw = format!("http://{}/", r.domain);
            hits.push(SearchHit {
                title: if r.title.is_empty() {
                    r.domain.clone()
                } else {
                    r.title.clone()
                },
                href: href(&raw, mode),
                display_url: raw,
                snippet: format!("Curated {} archive in category '{}'.", r.era, r.category),
                badge: format!("Wayback {}", r.era),
            });
        }
    }

    // 3. Match Cached RSS News Articles
    let articles = state.rss_articles.read().await.clone();
    for art in &articles {
        if !q_low.is_empty()
            && (art.title.to_ascii_lowercase().contains(&q_low)
                || art.summary.to_ascii_lowercase().contains(&q_low)
                || art.category.to_ascii_lowercase().contains(&q_low)
                || art.source_name.to_ascii_lowercase().contains(&q_low))
        {
            let reader_raw = format!("http://www.msn.com/article?id={}", art.id);
            hits.push(SearchHit {
                title: art.title.clone(),
                href: href(&reader_raw, mode),
                display_url: art.url.clone(),
                snippet: art.summary.clone(),
                badge: format!("RSS News: {}", art.source_name),
            });
        }
    }

    // The ProtoWeb search is a separate, explicitly controlled source; it does
    // not go through our emulated search hosts or forward browser credentials.
    if settings.protoweb_search_enabled && !q_low.is_empty() && query.len() <= 1024
        && !settings.find_rule("search.inode.com").is_some_and(|r| r.mode == DomainMode::Block)
        && !state.noproto_index.contains(&state.data_dir, "search.inode.com").await
    {
        let candidates = crate::protoweb_upstream::search_comet(&settings.protoweb_proxy, query, settings.protoweb_timeout_secs).await;
        let mut seen: std::collections::HashSet<String> = hits.iter().filter_map(|h| url::Url::parse(&h.display_url).ok()).map(|u| u.to_string()).collect();
        let mut added = Vec::new();
        for item in candidates {
            let Ok(url) = url::Url::parse(&item.url) else { continue };
            if !matches!(url.scheme(), "http" | "https") || !url.username().is_empty() || url.password().is_some() { continue; }
            let Some(host) = url.host_str() else { continue };
            if settings.find_rule(host).is_some_and(|r| r.mode == DomainMode::Block)
                || state.noproto_index.contains(&state.data_dir, host).await { continue; }
            let raw = url.to_string();
            if !seen.insert(raw.clone()) { continue; }
            added.push(SearchHit { title: item.title, href: href(&raw, mode), display_url: raw, snippet: item.snippet, badge: "ProtoWeb".to_string() });
        }
        // Reserve visible space for both local and ProtoWeb results on short
        // Google pages rather than hiding one source behind a long list.
        let pos = hits.len().min(3);
        hits.splice(pos..pos, added);
    }

    // 4. Live Wikipedia OpenSearch
    if !q_low.is_empty() && hits.is_empty() {
        hits.extend(search_wikipedia(state, query, mode).await);
    }

    hits
}

async fn search_wikipedia(state: &AppState, query: &str, mode: LinkMode) -> Vec<SearchHit> {
    let mut out = Vec::new();
    let api_url = format!(
        "https://en.wikipedia.org/w/api.php?action=opensearch&search={}&limit=8&namespace=0&format=json",
        url_encode(query)
    );
    if let Ok(resp) = state
        .http_client
        .get(&api_url)
        .header("User-Agent", "RetroWeb/0.2 (+retro-search)")
        .timeout(Duration::from_secs(5))
        .send()
        .await
    {
        if let Ok(json) = resp.json::<serde_json::Value>().await {
            if let Some(arr) = json.as_array() {
                if arr.len() >= 4 {
                    let titles = arr[1].as_array().cloned().unwrap_or_default();
                    let descs = arr[2].as_array().cloned().unwrap_or_default();
                    let urls = arr[3].as_array().cloned().unwrap_or_default();
                    for i in 0..titles.len() {
                        let t = titles.get(i).and_then(|v| v.as_str()).unwrap_or("");
                        let d = descs.get(i).and_then(|v| v.as_str()).unwrap_or("");
                        let u = urls
                            .get(i)
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .replace("https://", "http://");
                        if !t.is_empty() && !u.is_empty() {
                            out.push(SearchHit {
                                title: format!("{t} -- Encyclopedia"),
                                href: href(&u, mode),
                                display_url: u,
                                snippet: if d.is_empty() {
                                    "Live Wikipedia article (served by Browservice or raw upstream).".to_string()
                                } else {
                                    d.to_string()
                                },
                                badge: "Live Wikipedia".to_string(),
                            });
                        }
                    }
                }
            }
        }
    }
    out
}

async fn fetch_live_weather(state: &AppState, city: &str) -> WeatherSnapshot {
    if let Some((ts, cached)) = state.weather_cache.read().await.clone() {
        if ts.elapsed() < Duration::from_secs(600)
            && cached
                .location
                .to_ascii_lowercase()
                .starts_with(&city.to_ascii_lowercase())
        {
            return cached;
        }
    }

    let fallback = WeatherSnapshot {
        location: city.to_string(),
        temp_c: "--".to_string(),
        condition: "Weather unavailable".to_string(),
        wind_kmh: "--".to_string(),
        forecast: Vec::new(),
    };

    let geo_url = format!(
        "https://geocoding-api.open-meteo.com/v1/search?name={}&count=1&language=en&format=json",
        url_encode(city)
    );
    let Ok(geo_resp) = state
        .http_client
        .get(&geo_url)
        .timeout(Duration::from_secs(4))
        .send()
        .await
    else {
        return fallback;
    };
    let Ok(geo_json) = geo_resp.json::<serde_json::Value>().await else {
        return fallback;
    };
    let Some(first) = geo_json
        .get("results")
        .and_then(|r| r.as_array())
        .and_then(|a| a.first())
    else {
        return fallback;
    };
    let Some(lat) = first.get("latitude").and_then(|v| v.as_f64()) else { return fallback; };
    let Some(lon) = first.get("longitude").and_then(|v| v.as_f64()) else { return fallback; };
    let name = first.get("name").and_then(|v| v.as_str()).unwrap_or(city);
    let country = first
        .get("country_code")
        .and_then(|v| v.as_str())
        .unwrap_or("");

    let wx_url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={lat}&longitude={lon}&current=temperature_2m,weather_code,wind_speed_10m&daily=weather_code,temperature_2m_max,temperature_2m_min&forecast_days=3&timezone=auto"
    );
    let Ok(wx_resp) = state
        .http_client
        .get(&wx_url)
        .timeout(Duration::from_secs(4))
        .send()
        .await
    else {
        return fallback;
    };
    let Ok(wx) = wx_resp.json::<serde_json::Value>().await else {
        return fallback;
    };

    let cur = wx.get("current");
    let Some(temp) = cur.and_then(|c| c.get("temperature_2m")).and_then(|v| v.as_f64()) else { return fallback; };
    let Some(wind) = cur.and_then(|c| c.get("wind_speed_10m")).and_then(|v| v.as_f64()) else { return fallback; };
    let Some(code) = cur.and_then(|c| c.get("weather_code")).and_then(|v| v.as_u64()) else { return fallback; };

    let mut forecast = Vec::new();
    if let Some(daily) = wx.get("daily") {
        let dates = daily
            .get("time")
            .and_then(|x| x.as_array())
            .cloned()
            .unwrap_or_default();
        let maxs = daily
            .get("temperature_2m_max")
            .and_then(|x| x.as_array())
            .cloned()
            .unwrap_or_default();
        let mins = daily
            .get("temperature_2m_min")
            .and_then(|x| x.as_array())
            .cloned()
            .unwrap_or_default();
        let codes = daily
            .get("weather_code")
            .and_then(|x| x.as_array())
            .cloned()
            .unwrap_or_default();
        for i in 0..dates.len().min(3) {
            let d = dates
                .get(i)
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .chars()
                .skip(5)
                .collect::<String>();
            let Some(hi) = maxs.get(i).and_then(|v| v.as_f64()) else { continue; };
            let Some(lo) = mins.get(i).and_then(|v| v.as_f64()) else { continue; };
            let Some(wc) = codes.get(i).and_then(|v| v.as_u64()) else { continue; };
            forecast.push((
                d,
                format!("{hi:.0}C"),
                format!("{lo:.0}C"),
                wmo_desc(wc).to_string(),
            ));
        }
    }

    let snap = WeatherSnapshot {
        location: if country.is_empty() {
            name.to_string()
        } else {
            format!("{name}, {country}")
        },
        temp_c: format!("{temp:.1} C"),
        condition: wmo_desc(code).to_string(),
        wind_kmh: format!("{wind:.0} km/h"),
        forecast,
    };
    *state.weather_cache.write().await = Some((Instant::now(), snap.clone()));
    snap
}

fn wmo_desc(code: u64) -> &'static str {
    match code {
        0 => "Clear",
        1 | 2 => "Partly Cloudy",
        3 => "Overcast",
        45 | 48 => "Fog",
        51..=57 => "Drizzle",
        61..=67 | 80..=82 => "Rain",
        71..=77 | 85 | 86 => "Snow",
        95..=99 => "Storm",
        _ => "Fair",
    }
}

async fn load_guestbook(state: &AppState) -> Vec<GuestbookEntry> {
    let p = state.data_dir.join("guestbook.json");
    tokio::fs::read_to_string(&p)
        .await
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

async fn append_guestbook_post(state: &AppState, req: &ParsedRequest) {
    let form = parse_query(&String::from_utf8_lossy(&req.body));
    let name = form
        .get("name")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("Anonymous Netizen")
        .chars()
        .take(40)
        .collect::<String>();
    let homepage = form
        .get("homepage")
        .map(|s| s.trim())
        .unwrap_or("")
        .chars()
        .take(80)
        .collect::<String>();
    let message = form
        .get("message")
        .map(|s| s.trim())
        .unwrap_or("")
        .chars()
        .take(400)
        .collect::<String>();
    if message.is_empty() {
        return;
    }
    let ua = req
        .header("user-agent")
        .unwrap_or("Retro Browser")
        .chars()
        .take(64)
        .collect::<String>();

    let mut entries = load_guestbook(state).await;
    entries.push(GuestbookEntry {
        name,
        browser: ua,
        homepage,
        message,
        date: "2026-11-28".to_string(),
    });
    if let Ok(js) = serde_json::to_string_pretty(&entries) {
        let _ = tokio::fs::write(state.data_dir.join("guestbook.json"), js).await;
    }
}

async fn render_guestbook_page(state: &AppState, mode: LinkMode) -> HttpResponse {
    let entries = load_guestbook(state).await;
    let mut rows = String::new();
    for e in entries.iter().rev().take(30) {
        let hp = if e.homepage.starts_with("http://") {
            let u = href(&e.homepage, mode);
            format!(" &middot; <a href=\"{u}\">Homepage</a>")
        } else {
            String::new()
        };
        rows.push_str(&format!(
            "<table width=\"100%\" border=\"1\" cellpadding=\"5\" cellspacing=\"0\" bgcolor=\"#FFFFF4\">\r\n\
            <tr bgcolor=\"#E4E9F2\"><td><font face=\"Arial, Helvetica\" size=\"2\"><b>{}</b>{}</font></td>\
            <td align=\"right\"><font face=\"Arial, Helvetica\" size=\"1\">{} &middot; <code>{}</code></font></td></tr>\r\n\
            <tr><td colspan=\"2\"><font face=\"Times New Roman, Times\" size=\"3\">{}</font></td></tr></table><br>\r\n",
            html_escape(&e.name),
            hp,
            html_escape(&e.date),
            html_escape(&e.browser),
            html_escape(&e.message),
        ));
    }
    let post_action = match mode {
        LinkMode::ForwardProxy => "http://www.retroweb.org/cgi-bin/guestbook".to_string(),
        LinkMode::WebPortal => "/_proxy/http://www.retroweb.org/cgi-bin/guestbook".to_string(),
    };
    let html = format!(
        r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 3.2 Final//EN">
<html><head><title>RetroWeb Public Guestbook</title></head>
<body bgcolor="#C0C0C0" text="#000000" link="#000080" vlink="#551A8B">
<center>
<table width="600" border="2" cellpadding="10" cellspacing="0" bgcolor="#FFFFFF">
<tr bgcolor="#000080"><td><font face="Arial, Helvetica" size="4" color="#FFFFFF"><b>RetroWeb Public Netizen Guestbook</b></font></td></tr>
<tr><td>
<form method="POST" action="{post_action}">
<font face="Arial, Helvetica" size="2">
Name / Handle: <input type="text" name="name" size="20"> &nbsp;
Homepage: <input type="text" name="homepage" size="24" value="http://www.cybercafe96.org/"><br>
Message:<br><textarea name="message" rows="3" cols="56"></textarea><br>
<input type="submit" value="Sign Guestbook">
</font>
</form>
<hr size="1">
{rows}
</td></tr></table>
{bar}
</center></body></html>"##,
        post_action = post_action,
        rows = rows,
        bar = startpage_footer_bar(mode),
    );
    HttpResponse::ok("text/html", html.into_bytes(), "retroweb-node")
}

async fn render_status_page(
    state: &AppState,
    req: &ParsedRequest,
    client_addr: &str,
    mode: LinkMode,
) -> HttpResponse {
    let settings = state.settings.read().await.clone();
    let feed_statuses = state.rss_feed_status.read().await.clone();
    let ua = req.header("user-agent").unwrap_or("(unknown)");

    let mut feed_rows = String::new();
    for fs in &feed_statuses {
        feed_rows.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td></tr>\r\n",
            html_escape(&fs.name),
            html_escape(&fs.category),
            html_escape(&fs.message),
        ));
    }

    let wb_total = state.stats.wayback_cache_hits.load(Ordering::Relaxed)
        + state.stats.wayback_fetches.load(Ordering::Relaxed);

    let html = format!(
        r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 3.2 Final//EN">
<html><head><title>RetroWeb Node Status &amp; Vintage Proxy Setup</title></head>
<body bgcolor="#C0C0C0" text="#000000" link="#000080" vlink="#551A8B">
<center>
<table width="620" border="2" cellpadding="8" cellspacing="0" bgcolor="#FFFFFF">
<tr bgcolor="#000080"><td><font face="Arial, Helvetica" size="4" color="#FFFFFF"><b>RetroWeb v0.2 -- Cosmopolitan APE Proxy Diagnostics</b></font></td></tr>
<tr><td>
<font face="Arial, Helvetica" size="2">
<table width="100%" border="1" cellpadding="4" cellspacing="0">
<tr><td width="35%" bgcolor="#EEEEEE"><b>Client Address</b></td><td><code>{client}</code></td></tr>
<tr><td bgcolor="#EEEEEE"><b>Detected Browser</b></td><td><code>{ua}</code></td></tr>
<tr><td bgcolor="#EEEEEE"><b>Modem Speed Profile</b></td><td><code>{modem:?}</code></td></tr>
<tr><td bgcolor="#EEEEEE"><b>Wayback Target Era</b></td><td><code>{era}</code></td></tr>
<tr><td bgcolor="#EEEEEE"><b>Request Telemetry</b></td><td>Total: <b>{tot}</b> &middot; Startpages: <b>{sp}</b> &middot; Local: <b>{loc}</b> &middot; Wayback: <b>{wb}</b> &middot; Live: <b>{lv}</b></td></tr>
</table>
<p><b>Configured RSS News Feeds:</b></p>
<table width="100%" border="1" cellpadding="3" cellspacing="0">
<tr bgcolor="#EEEEEE"><td><b>Feed</b></td><td><b>Category</b></td><td><b>Status</b></td></tr>
{feed_rows}
</table>
<p><b>LAN Proxy Setup for Vintage PCs &amp; Macs:</b> Point HTTP &amp; FTP Manual Proxy to port <b>8080</b>, browse modern sites interactively on virtual port <code>:88</code> (Browservice), and set your Home Page to <code>http://www.msn.com/</code>, <code>http://www.yahoo.com/</code>, <code>http://www.google.com/</code>, <code>http://www.aol.com/</code>, <code>http://www.prodigy.com/</code>, <code>http://www.mindspring.com/</code>, or <code>http://home.netscape.com/</code>!</p>
</font>
</td></tr></table>
{bar}
</center></body></html>"##,
        client = html_escape(client_addr),
        ua = html_escape(ua),
        modem = settings.modem_profile,
        era = html_escape(&settings.default_era),
        tot = state.stats.total_requests.load(Ordering::Relaxed),
        sp = state.stats.startpage_hits.load(Ordering::Relaxed),
        loc = state.stats.local_hits.load(Ordering::Relaxed),
        wb = wb_total,
        lv = state.stats.live_passthroughs.load(Ordering::Relaxed),
        feed_rows = feed_rows,
        bar = startpage_footer_bar(mode),
    );
    HttpResponse::ok("text/html", html.into_bytes(), "retroweb-node")
}

/// One entry of the node-wide switchboard bar, as (key, rendered link HTML).
/// Keys are what `startpage_footer_bar_without` filters on.
fn startpage_bar_links(mode: LinkMode) -> Vec<(&'static str, String)> {
    vec![
        ("msn", format!("<a href=\"{}\">MSN.com</a>", href("http://www.msn.com/", mode))),
        ("hotmail", format!("<a href=\"{}\">Hotmail</a>", webmail_href("hotmail", "http://www.hotmail.com/", mode))),
        ("yahoo", format!("<a href=\"{}\">Yahoo!</a>", href("http://www.yahoo.com/", mode))),
        ("google", format!("<a href=\"{}\">Google!</a>", href("http://www.google.com/", mode))),
        ("aol", format!("<a href=\"{}\">AOL.com</a>", href("http://www.aol.com/", mode))),
        ("prodigy", format!("<a href=\"{}\">Prodigy</a>", href("http://www.prodigy.com/", mode))),
        ("mindspring", format!("<a href=\"{}\">MindSpring</a>", href("http://www.mindspring.com/", mode))),
        ("netscape", format!("<a href=\"{}\">Netscape</a>", href("http://home.netscape.com/", mode))),
        ("gb", format!("<a href=\"{}\">Guestbook</a>", href("http://www.retroweb.org/guestbook.html", mode))),
        ("status", format!("<a href=\"{}\">Proxy Status</a>", href("http://www.retroweb.org/status.html", mode))),
    ]
}

fn startpage_footer_bar(mode: LinkMode) -> String {
    startpage_footer_bar_without(mode, &[])
}

/// The switchbar with `drop`ped entries. An ISP's own pages must not advertise a
/// rival provider, so the Prodigy pages pass ["mindspring"] and the MindSpring
/// pages pass ["prodigy"]. With an empty list the output is byte-identical to
/// `startpage_footer_bar`, which is what every other startpage keeps using.
fn startpage_footer_bar_without(mode: LinkMode, drop: &[&str]) -> String {
    let links = startpage_bar_links(mode)
        .into_iter()
        .filter(|(key, _)| !drop.contains(key))
        .map(|(_, html)| html)
        .collect::<Vec<_>>()
        .join(" &middot; ");
    format!(
        "<hr size=\"1\" noshade>\r\n<center><font face=\"Arial, Helvetica\" size=\"1\">\r\n<b>RetroWeb Emulated Startpages &amp; Webmail:</b> {links}\r\n</font></center>",
        links = links,
    )
}

fn webmail_href(studio_slug_and_sub: &str, forward_url: &str, mode: LinkMode) -> String {
    match mode {
        LinkMode::ForwardProxy => forward_url.to_string(),
        LinkMode::WebPortal => format!("/__retroweb__/webmail/{studio_slug_and_sub}"),
    }
}

fn href(raw_url: &str, mode: LinkMode) -> String {
    match mode {
        LinkMode::ForwardProxy => raw_url.to_string(),
        LinkMode::WebPortal => format!("/_proxy/{raw_url}"),
    }
}

fn form_target(action_url: &str, mode: LinkMode) -> (String, String) {
    match mode {
        LinkMode::ForwardProxy => (action_url.to_string(), String::new()),
        LinkMode::WebPortal => (
            "/_go".to_string(),
            format!(
                "<input type=\"hidden\" name=\"_target\" value=\"{}\">",
                html_escape(action_url)
            ),
        ),
    }
}

fn parse_query(q: &str) -> HashMap<String, String> {
    url::form_urlencoded::parse(q.as_bytes())
        .into_owned()
        .collect()
}

fn url_encode(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

#[cfg(test)]
mod isp_switchbar_tests {
    use super::*;

    /// Prodigy and MindSpring were competing ISPs; neither's own pages should
    /// advertise the other. The node-wide switchbar therefore takes a drop list,
    /// and with an empty list it must still produce the original bytes so no other
    /// startpage's archived markup moves.
    #[test]
    fn isp_switchbars_do_not_advertise_a_rival() {
        let all = startpage_footer_bar(LinkMode::ForwardProxy);
        let prodigy = startpage_footer_bar_without(LinkMode::ForwardProxy, &["mindspring"]);
        let mindspring = startpage_footer_bar_without(LinkMode::ForwardProxy, &["prodigy"]);

        assert!(all.contains(">Prodigy</a>") && all.contains(">MindSpring</a>"));
        assert!(prodigy.contains(">Prodigy</a>"), "prodigy bar lost its own entry");
        assert!(!prodigy.contains("MindSpring"), "Prodigy must not advertise MindSpring");
        assert!(mindspring.contains(">MindSpring</a>"), "mindspring bar lost its own entry");
        assert!(!mindspring.contains("Prodigy"), "MindSpring must not advertise Prodigy");

        assert_eq!(all, startpage_footer_bar_without(LinkMode::ForwardProxy, &[]));
        assert_eq!(all.matches("&middot;").count(), 9, "switchbar lost an entry");
        assert!(all.starts_with("<hr size=\"1\" noshade>\r\n<center>"), "bar prefix moved");
        assert!(all.ends_with("Proxy Status</a>\r\n</font></center>"), "bar suffix moved");

        // portal mode keeps the same behaviour and stays inside /_proxy/
        let pweb = startpage_footer_bar_without(LinkMode::WebPortal, &["mindspring"]);
        assert!(!pweb.contains("MindSpring"), "portal mode leak");
        assert!(pweb.contains("/_proxy/http://www.prodigy.com/"), "portal mode prodigy link");
    }
}
