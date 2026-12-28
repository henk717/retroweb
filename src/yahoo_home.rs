//! Yahoo! startpage layouts adapted from original Wayback captures:
//! - `www.yahoo.com` 13 Oct 1999 directory home (clients before Windows XP)
//! - `www.yahoo.com` 7 Jun 2004 portal (XP and later)
//! - the 1999 `/bin/search` hand-out plus the 1999 and 2004 result pages.
//!
//! The captures are stored verbatim in `assets/yahoo-archive/` (only the declared
//! iso-8859-1 charset is re-encoded to UTF-8), so an asset still diffs against
//! web.archive.org. Everything else happens here at serve time: the archive's
//! executable scripts and `on*` handlers are cut, the click-tracking wrappers
//! (`/homet/?`, `/homer/?`, `rd.yahoo.com/…/*`, `srd.yahoo.com/…/*`) are unwrapped,
//! the artwork is swapped for the byte-identical local copy, and the dated news
//! copy is replaced by this node's own feeds. As on every other startpage the
//! search endpoint is `http://search.yahoo.com/bin/search?p=<terms>` -- that is
//! literally the form the 1999 capture posts -- and mail is this node's mailbox.
//!
//! Yahoo Mail was never archived: `mail.yahoo.com` has no Wayback capture at all,
//! because it sat behind a login. The sign-in pages are therefore the real
//! archived `login.yahoo.com/config/mail`, which is what `mail.yahoo.com`
//! redirected to, and the mailbox is built in `yahoo_mail.rs` / `yahoo_mail_2004.rs`.

use super::{
    visitor_weather, form_target, href, render_portal_article_page, run_unified_search,
    startpage_footer_bar, url_encode, webmail_href, uses_newer_startpage, SearchHit,
};
use crate::config::{AppState, WeatherSnapshot};
use crate::html_retro::{rewrite_archived_html, LinkMode};
use crate::http_wire::{html_escape, HttpResponse};
use crate::rss_feeds::{ensure_feeds_fresh, NewsArticle};
use std::collections::HashMap;

// ---- the captures, verbatim ------------------------------------------------

const Y99_HOME: &str = include_str!("../assets/yahoo-archive/1999_home.html");
const Y04_HOME: &str = include_str!("../assets/yahoo-archive/2004_home.html");
const Y99_SEARCH: &str = include_str!("../assets/yahoo-archive/1999_search.html");
const Y99_RESULTS: &str = include_str!("../assets/yahoo-archive/1999_search_results.html");
const Y04_RESULTS: &str = include_str!("../assets/yahoo-archive/2004_search_results.html");

/// The artwork each capture paints with, mapped from the URL the archived
/// document uses to the byte-identical copy this node serves at
/// `/assets/<name>`. Attribute values are swapped whole (see `swap_value`).
const YCHROME: &[(&str, &str)] = &[
    ("us.yimg.com/i/main33.gif", "/assets/99_nav.gif"),
    ("us.yimg.com/i/new2.gif", "/assets/99_new.gif"),
    ("us.yimg.com/a/ya/yahoopager/messenger/messengerpromo.gif", "/assets/99_messenger.gif"),
    ("us.yimg.com/images/yahoo.gif", "/assets/99_logo.gif"),
    // The search band's own artwork, listed ahead of the keys that are
    // substrings of its URLs: `us.i1.yimg.com/us.yimg.com/i/yahoo.gif`
    // contains `us.yimg.com/i/yahoo.gif`, so the general wordmark mapping below
    // would otherwise win and paint the band with the 1999 portal's logo.
    ("us.yimg.com/i/search/yahoo.gif", "/assets/99_searchbar.gif"),
    ("us.i1.yimg.com/us.yimg.com/i/us/pim/newml_sm.gif", "/assets/04_newml.gif"),
    ("us.i1.yimg.com/us.yimg.com/i/yahoo.gif", "/assets/04_ylogo.gif"),
    ("us.yimg.com/i/yahoo.gif", "/assets/99_logo.gif"),
    ("us.yimg.com/i/ww/m6v8b.gif", "/assets/04_nav.gif"),
    ("us.yimg.com/i/ww/mail.gif", "/assets/04_mail.gif"),
    ("us.yimg.com/i/ww/tri2.gif", "/assets/04_tri.gif"),
    ("us.yimg.com/i/us/nt/tr14x15_1.gif", "/assets/04_bullet.gif"),
    ("us.yimg.com/i/space.gif", "/assets/04_space.gif"),
    ("us.yimg.com/i/mntl/spo/04q2/hdr_nba.gif", "/assets/04_hdr_nba.gif"),
    ("us.yimg.com/i/mntl/spo/04q2/hoop.jpg", "/assets/04_hoop.jpg"),
    ("us.yimg.com/i/mntl/spo/04q2/nba.gif", "/assets/04_nba.gif"),
    ("us.yimg.com/i/mntl/cmp/mglass.gif", "/assets/04_mglass.gif"),
    ("us.yimg.com/i/mntl/crr/04q1/face_e.jpg", "/assets/04_face.jpg"),
    ("us.yimg.com/i/mntl/crr/b/hj_e_1.gif", "/assets/04_hj.gif"),
    ("us.yimg.com/i/mntl/sh/digcam.gif", "/assets/04_digcam.gif"),
    ("us.yimg.com/i/tv/jlowedding50.jpg", "/assets/04_jlo.jpg"),
    ("us.yimg.com/i/mo/harrypotter350.jpg", "/assets/04_hp.jpg"),
    ("us.yimg.com/i/us/pim/b/mailma1.gif", "/assets/04_maillogo.gif"),
    ("us.yimg.com/i/reg/login_blue_horiz.gif", "/assets/04_login_bar.gif"),
    ("us.yimg.com/i/reg/login_divide1.gif", "/assets/04_divide1.gif"),
    ("us.yimg.com/i/reg/login_r1_c1.gif", "/assets/04_r1_c1.gif"),
    ("us.yimg.com/i/reg/login_r1_c7.gif", "/assets/04_r1_c7.gif"),
    ("us.yimg.com/i/reg/login_r2_c4.gif", "/assets/04_r2_c4.gif"),
    ("us.yimg.com/i/reg/login_r2_c6.gif", "/assets/04_r2_c6.gif"),
    ("us.yimg.com/i/reg/login_r8_c4.gif", "/assets/04_r8_c4.gif"),
    ("us.yimg.com/i/reg/login_r8_c6.gif", "/assets/04_r8_c6.gif"),
    ("us.yimg.com/i/reg/login_r9_c1.gif", "/assets/04_r9_c1.gif"),
    ("us.yimg.com/i/reg/login_r9_c7.gif", "/assets/04_r9_c7.gif"),
    ("us.yimg.com/i/reg/login_woman.jpg", "/assets/04_login_woman.jpg"),
    ("us.yimg.com/i/reg/new.jpg", "/assets/04_new.jpg"),
    ("us.yimg.com/i/us/pim/lgn/ntap4.gif", "/assets/04_ntap.gif"),
    ("us.yimg.com/i/mail/ntap2.gif", "/assets/99_ntap.gif"),
    ("us.yimg.com/i/us/pim/lgn/cnet_ed3.gif", "/assets/99_cnet.gif"),
    ("us.yimg.com/i/us/pim/lgn/v4_bul1.gif", "/assets/99_bul.gif"),
    ("us.yimg.com/i/us/pim/lgn/v4_mail1.jpg", "/assets/99_mail.jpg"),
];

/// Tracking beacons and off-site advertising in the captures: pointed at the
/// archived 1x1 spacer instead of the original third-party host.
const YBLANK: &[&str] = &[
    "chart.yahoo.com/",
    "us.yimg.com/a/co/compaq/",
    "us.yimg.com/a/vi/visa/",
];

/// Every image this startpage serves, keyed by its `/assets/<name>` URL.
const YASSETS: &[(&str, &[u8])] = &[
    ("04_bullet.gif", include_bytes!("../assets/yahoo-archive/04_bullet.gif")),
    ("04_digcam.gif", include_bytes!("../assets/yahoo-archive/04_digcam.gif")),
    ("04_divide1.gif", include_bytes!("../assets/yahoo-archive/04_divide1.gif")),
    ("04_face.jpg", include_bytes!("../assets/yahoo-archive/04_face.jpg")),
    ("04_hdr_nba.gif", include_bytes!("../assets/yahoo-archive/04_hdr_nba.gif")),
    ("04_hj.gif", include_bytes!("../assets/yahoo-archive/04_hj.gif")),
    ("04_hoop.jpg", include_bytes!("../assets/yahoo-archive/04_hoop.jpg")),
    ("04_hp.jpg", include_bytes!("../assets/yahoo-archive/04_hp.jpg")),
    ("04_jlo.jpg", include_bytes!("../assets/yahoo-archive/04_jlo.jpg")),
    ("04_login_bar.gif", include_bytes!("../assets/yahoo-archive/04_login_bar.gif")),
    ("04_login_woman.jpg", include_bytes!("../assets/yahoo-archive/04_login_woman.jpg")),
    ("04_mail.gif", include_bytes!("../assets/yahoo-archive/04_mail.gif")),
    ("04_maillogo.gif", include_bytes!("../assets/yahoo-archive/04_maillogo.gif")),
    ("04_mglass.gif", include_bytes!("../assets/yahoo-archive/04_mglass.gif")),
    ("04_nav.gif", include_bytes!("../assets/yahoo-archive/04_nav.gif")),
    ("04_nba.gif", include_bytes!("../assets/yahoo-archive/04_nba.gif")),
    ("04_new.jpg", include_bytes!("../assets/yahoo-archive/04_new.jpg")),
    ("04_ntap.gif", include_bytes!("../assets/yahoo-archive/04_ntap.gif")),
    ("04_r1_c1.gif", include_bytes!("../assets/yahoo-archive/04_r1_c1.gif")),
    ("04_r1_c7.gif", include_bytes!("../assets/yahoo-archive/04_r1_c7.gif")),
    ("04_r2_c4.gif", include_bytes!("../assets/yahoo-archive/04_r2_c4.gif")),
    ("04_r2_c6.gif", include_bytes!("../assets/yahoo-archive/04_r2_c6.gif")),
    ("04_r8_c4.gif", include_bytes!("../assets/yahoo-archive/04_r8_c4.gif")),
    ("04_r8_c6.gif", include_bytes!("../assets/yahoo-archive/04_r8_c6.gif")),
    ("04_r9_c1.gif", include_bytes!("../assets/yahoo-archive/04_r9_c1.gif")),
    ("04_r9_c7.gif", include_bytes!("../assets/yahoo-archive/04_r9_c7.gif")),
    ("04_space.gif", include_bytes!("../assets/yahoo-archive/04_space.gif")),
    ("04_tri.gif", include_bytes!("../assets/yahoo-archive/04_tri.gif")),
    ("99_bul.gif", include_bytes!("../assets/yahoo-archive/99_bul.gif")),
    ("99_cnet.gif", include_bytes!("../assets/yahoo-archive/99_cnet.gif")),
    ("99_logo.gif", include_bytes!("../assets/yahoo-archive/99_logo.gif")),
    ("99_mail.jpg", include_bytes!("../assets/yahoo-archive/99_mail.jpg")),
    ("99_messenger.gif", include_bytes!("../assets/yahoo-archive/99_messenger.gif")),
    ("99_nav.gif", include_bytes!("../assets/yahoo-archive/99_nav.gif")),
    ("99_new.gif", include_bytes!("../assets/yahoo-archive/99_new.gif")),
    ("99_ntap.gif", include_bytes!("../assets/yahoo-archive/99_ntap.gif")),
    ("99_searchbar.gif", include_bytes!("../assets/yahoo-archive/99_searchbar.gif")),
    ("04_ylogo.gif", include_bytes!("../assets/yahoo-archive/04_ylogo.gif")),
    ("04_newml.gif", include_bytes!("../assets/yahoo-archive/04_newml.gif")),
];

/// The 1999 top-level directories as the capture prints them: shortcut code,
/// category name, then the sub-categories it links under it.
const YTOP: &[(&str, &str, &[(&str, &str)])] = &[
    ("ar", "Arts and Humanities", &[("li", "Literature"), ("ph", "Photography")]),
    ("bu", "Business and Economy", &[("co", "Companies"), ("fi", "Finance"), ("jo", "Jobs")]),
    ("ci", "Computers and Internet", &[("in", "Internet"), ("ww", "World Wide Web"), ("sf", "Software"), ("ga", "Games")]),
    ("ed", "Education", &[("un", "College and University"), ("k2", "K-12")]),
    ("en", "Entertainment", &[("cl", "Cool Links"), ("mo", "Entertainment/Movies"), ("hu", "Humor"), ("mu", "Music")]),
    ("go", "Government", &[("el", "Elections"), ("mi", "Military"), ("la", "Law"), ("tx", "Taxes")]),
    ("he", "Health", &[("md", "Medicine"), ("ds", "Diseases"), ("dg", "Drugs"), ("ft", "Fitness")]),
    ("nm", "News and Media", &[("fc", "News and Media/Full Coverage"), ("nw", "Newspapers"), ("tv", "Television")]),
    ("rs", "Recreation and Sports", &[("sp", "Recreation and Sports/Sports"), ("tr", "Travel"), ("au", "Autos"), ("od", "Outdoors")]),
    ("rf", "Reference", &[("lb", "Libraries"), ("dc", "Dictionaries"), ("qt", "Quotations")]),
    ("re", "Regional", &[("ct", "Countries"), ("rg", "Regions"), ("us", "US States")]),
    ("sc", "Science", &[("am", "Animals"), ("as", "Astronomy"), ("eg", "Engineering")]),
    ("ss", "Social Science", &[("ac", "Archaeology"), ("ec", "Economics"), ("lg", "Languages")]),
    ("cu", "Society and Culture", &[("pe", "People"), ("ev", "Environment"), ("rl", "Religion")]),
];

/// Shortcut codes that were Yahoo services rather than directory categories.
/// `mail` and `search` are resolved by the caller because both depend on the
/// link mode; anything starting with `/` is a path on this portal.
const YSERVICE: &[(&str, &str)] = &[
    ("wn", "/bin/top33"),
    ("dn", "/news"),
    ("xn", "/news"),
    ("fc", "/news"),
    ("nw", "/news?cat=World"),
    ("ys", "/news?cat=Sports"),
    ("s2", "/news?cat=Sports"),
    ("sp", "/news?cat=Sports"),
    ("wt", "/weather"),
    ("w2", "/weather"),
    ("sq", "/news?cat=Business"),
    ("f1", "/news?cat=Business"),
    ("f2", "/news?cat=Business"),
    ("i1", "/"),
    ("i2", "/"),
    ("hw", "/help"),
    ("m1", "mail"),
    ("p1", "mail"),
    ("zz", "search"),
    ("so", "search"),
];

// ---- era selection ---------------------------------------------------------

/// True when the client should get the 2004 portal. Same declared-OS rule as MSN,
/// AOL and Netscape: unknown clients keep the older layout.
pub(super) fn yahoo_era_2004(user_agent: &str) -> bool {
    uses_newer_startpage(user_agent)
}

// ---- routing ---------------------------------------------------------------

pub(super) async fn route(
    state: &AppState,
    host: &str,
    path: &str,
    params: &HashMap<String, String>,
    mode: LinkMode,
    user_agent: Option<&str>,
) -> HttpResponse {
    let host = host.split(':').next().unwrap_or("").to_ascii_lowercase();
    let newer = yahoo_era_2004(user_agent.unwrap_or(""));

    if let Some(file) = path.strip_prefix("/assets/") {
        return asset_response(file);
    }
    // Yahoo!'s Internet Explorer search-band panel, `www.yahoo.com/search/ie.html`.
    if matches!(
        path,
        "/search/ie.html" | "/search/iebar.html" | "/search/bar" | "/searchbar"
    ) {
        return sidebar(mode, newer);
    }
    // The panel's "Make Yahoo! your home page" link used IE's #default#homepage
    // behaviour against this path; answer it instead of dead-ending.
    if path == "/bin/set" {
        return HttpResponse::redirect(portal_home(mode), "yahoo-redirect");
    }
    // `search.yahoo.com/bin/search` is the 1999 endpoint, `search.yahoo.com/search`
    // the 2004 one; both are served here from the matching archived layout.
    if host.ends_with("search.yahoo.com")
        || path.starts_with("/bin/search")
        || path == "/search"
        || path.starts_with("/class/")
    {
        return search(state, params, mode, newer).await;
    }
    match path {
        "" | "/" | "/index.html" | "/index.htm" | "/home" | "/global" => {
            return home(state, params, mode, newer).await
        }
        "/news" | "/news/" | "/headlines" => return news_index(state, params, mode).await,
        "/article" => return article(state, params, mode).await,
        "/dir" | "/dir/" | "/categories" => return directory(state, params, mode).await,
        "/bin/top33" | "/bin/top" => return whats_new(state, mode).await,
        "/weather" | "/zipsearch" => return weather_page(state, params, mode).await,
        "/help" => return help_page(mode, newer),
        _ => {}
    }
    if let Some(code) = path.strip_prefix("/r/") {
        if let Some(target) = shortcut(code.trim(), mode) {
            return target;
        }
    }
    home(state, params, mode, newer).await
}

/// Serve one of the archived images, keyed by the file name the capture uses.
fn asset_response(file: &str) -> HttpResponse {
    for (name, bytes) in YASSETS {
        if file.eq_ignore_ascii_case(name) {
            let kind = if name.ends_with(".jpg") { "image/jpeg" } else { "image/gif" };
            return HttpResponse::ok(kind, bytes.to_vec(), "yahoo-archive-asset");
        }
    }
    HttpResponse::ok("text/plain; charset=utf-8", b"no such archived asset\n".to_vec(), "yahoo-archive-asset")
}

// ---- text helpers ----------------------------------------------------------

/// Case-insensitive ASCII find: the captures mix `<FONT>` and `<font>`.
fn ci_find(hay: &str, needle: &str) -> Option<usize> {
    hay.to_ascii_lowercase().find(&needle.to_ascii_lowercase())
}

/// Span of an attribute value containing `idx`, quotes excluded. Handles the
/// unquoted values (`action=http://…`) the 1999 page is full of.
fn value_span(doc: &str, idx: usize) -> Option<(usize, usize)> {
    let bytes = doc.as_bytes();
    let eq = doc[..idx.min(doc.len())].rfind('=')?;
    if doc[eq..idx.min(doc.len())].contains('>') {
        return None; // that '=' belongs to an earlier tag
    }
    let mut start = eq + 1;
    let mut quote = 0u8;
    if start < bytes.len() && (bytes[start] == b'"' || bytes[start] == b'\'') {
        quote = bytes[start];
        start += 1;
    }
    let mut end = idx.max(start);
    while end < bytes.len() {
        let c = bytes[end];
        if c == b'>' {
            break;
        }
        if quote != 0 && c == quote {
            break;
        }
        if quote == 0 && c.is_ascii_whitespace() {
            break;
        }
        end += 1;
    }
    if end < start {
        return None;
    }
    Some((start, end))
}

/// Replace every attribute value mentioning `frag` with `new`, whole.
fn swap_value(doc: &mut String, frag: &str, new: &str) {
    let mut pos = 0usize;
    let mut guard = 0;
    while guard < 2000 {
        guard += 1;
        let Some(rel) = doc[pos..].find(frag) else { break };
        let i = pos + rel;
        let Some((s, e)) = value_span(doc, i) else {
            pos = (i + frag.len()).min(doc.len());
            continue;
        };
        doc.replace_range(s..e, new);
        pos = (s + new.len()).min(doc.len());
        if pos >= doc.len() {
            break;
        }
    }
}

/// Delete every `open … close` block, one at a time.
fn cut_blocks(doc: &mut String, open: &str, close: &str) {
    let mut pos = 0usize;
    let mut guard = 0;
    while guard < 400 {
        guard += 1;
        let low = doc.to_ascii_lowercase();
        let Some(rel) = low[pos..].find(open) else { break };
        let i = pos + rel;
        let Some(rel2) = low[i..].find(close) else {
            pos = (i + open.len()).min(doc.len());
            continue;
        };
        let end = i + rel2 + close.len();
        doc.replace_range(i..end, "");
        pos = i;
    }
}

/// Drop a wrapper tag but keep its contents. A 2004 `<noscript>` block holds the
/// content a scriptless browser is meant to read -- which is every browser this
/// node serves -- so it must not simply be deleted with the scripts.
fn unwrap_tag(doc: &mut String, name: &str) {
    for pattern in [format!("<{name}"), format!("</{name}")] {
        let mut guard = 0;
        while guard < 200 {
            guard += 1;
            let low = doc.to_ascii_lowercase();
            let Some(rel) = low.find(&pattern) else { break };
            let Some(gt) = doc[rel..].find('>') else { break };
            doc.replace_range(rel..rel + gt + 1, "");
        }
    }
}

/// Remove `on*="…"` handlers, tag by tag. Working tag by tag matters: an `on*`
/// substring also occurs inside attribute values and inside text, and a
/// document-wide search would delete from there past the next `>`.
fn cut_handlers(doc: &mut String) {
    const HANDLERS: &[&str] = &[
        "onclick", "ondblclick", "onmouseover", "onmouseout", "onmouseup", "onmousedown",
        "onfocus", "onblur", "onload", "onunload", "onsubmit", "onreset", "onchange",
        "onkeypress", "onkeydown", "onkeyup", "onerror", "onabort",
    ];
    let mut cursor = 0usize;
    let mut guard = 0;
    while guard < 5000 {
        guard += 1;
        let low = doc.to_ascii_lowercase();
        let Some(trel) = low[cursor..].find('<') else { break };
        let tstart = cursor + trel;
        let Some(krel) = low[tstart..].find('>') else { break };
        let tend = tstart + krel;
        let original = doc[tstart..=tend].to_string();
        let mut tag = original.clone();
        let tl = tag.to_ascii_lowercase();
        if tl.starts_with("<link") && tl.contains(".js") {
            doc.replace_range(tstart..=tend, "");
            cursor = tstart;
            continue;
        }
        for h in HANDLERS {
            let mut cut = 0usize;
            loop {
                let rest = tag.to_ascii_lowercase();
                let Some(rel) = rest[cut..].find(h) else { break };
                let at = cut + rel;
                cut = at + h.len();
                // A real attribute must be preceded by whitespace.
                if at > 0 && !tag.as_bytes()[at - 1].is_ascii_whitespace() {
                    continue;
                }
                let bytes = tag.as_bytes();
                let mut k = at + h.len();
                while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                    k += 1;
                }
                if k >= bytes.len() || bytes[k] != b'=' {
                    continue; // an `on*` word inside a value, not a handler
                }
                k += 1;
                while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                    k += 1;
                }
                let end;
                if k < bytes.len() && (bytes[k] == b'"' || bytes[k] == b'\'') {
                    let q = bytes[k];
                    end = bytes[k + 1..].iter().position(|&b| b == q).map(|n| k + 1 + n + 1).unwrap_or(tag.len());
                } else {
                    end = bytes[k..]
                        .iter()
                        .position(|&b| b == b'>' || b.is_ascii_whitespace())
                        .map(|n| k + n)
                        .unwrap_or(tag.len());
                }
                if end <= at {
                    continue;
                }
                tag.replace_range(at..end, "");
                cut = cut.min(tag.len());
            }
        }
        if tag != original {
            doc.replace_range(tstart..=tend, &tag);
        }
        cursor = (tstart + tag.len()).max(tstart + 1);
        if cursor >= doc.len() {
            break;
        }
    }
}

/// Unwrap a click-tracker, keeping the destination that follows its `*http` /
/// `?http` marker: `rd.yahoo.com/search/navbar/top/*http://…`,
/// `srd.yahoo.com/S=…/CS=…/*http://…`, `/homet/?http://…`.
fn unwrap_trackers(doc: &mut String) {
    // `/homet/`, `/homer/`, `/homea/` and `/homesb/` were Yahoo's click wrappers
    // on the portal, the news rail, the 1999 search bar and the 2004 one; the
    // target always rides at the end of the value after `?` or `*-`.
    for frag in [
        "rd.yahoo.com/",
        "srd.yahoo.com/",
        "/homet/?",
        "/homer/?",
        "/homesb/",
        "/homea/",
    ] {
        let mut pos = 0usize;
        let mut guard = 0;
        while guard < 1200 {
            guard += 1;
            let Some(rel) = doc[pos..].find(frag) else { break };
            let i = pos + rel;
            let Some((s, e)) = value_span(doc, i) else {
                pos = (i + frag.len()).min(doc.len());
                continue;
            };
            let value = doc[s..e].to_string();
            let tail = value
                .rsplit_once("*http")
                .map(|(_, rest)| format!("http{rest}"))
                .or_else(|| value.rsplit_once("?http").map(|(_, rest)| format!("http{rest}")).or_else(|| {
                    value.rfind("http").map(|k| value[k..].to_string())
                }));
            match tail {
                Some(url) if url.starts_with("http") => {
                    doc.replace_range(s..e, &url);
                    pos = (s + url.len()).min(doc.len());
                }
                _ => pos = e.max(i + frag.len()),
            }
            if pos >= doc.len() {
                break;
            }
        }
    }
}

/// The 2004 capture bases its document on a per-view tracking path
/// (`/_ylh=…/`), so relative links resolved under it. Point the base at the host
/// root, which is what the browser's address bar actually showed.
fn normalize_base(doc: &mut String, root: &str) {
    let low = doc.to_ascii_lowercase();
    let Some(rel) = low.find("<base") else { return };
    if doc.len() <= rel + 5 || !doc[rel + 5..].starts_with(|c: char| c.is_whitespace()) {
        return; // `<baseline>` or a truncated tag: not a base element
    }
    let Some(gtrel) = doc[rel..].find('>') else { return };
    let tag_end = rel + gtrel;
    let Some(hrel) = ci_find(&doc[rel..tag_end], "href") else { return };
    let h = rel + hrel;
    let Some(eqrel) = doc[h..tag_end].find('=') else { return };
    let Some((s, e)) = value_span(doc, h + eqrel + 1) else { return };
    if e <= tag_end {
        doc.replace_range(s..e, root);
    }
}

/// Archived artwork URL -> this node's byte-identical copy; beacons and off-site
/// advertising -> the archived 1x1 spacer, so the table geometry survives.
fn localize(doc: &mut String) {
    for frag in YBLANK {
        swap_value(doc, frag, "/assets/04_space.gif");
    }
    for (frag, url) in YCHROME {
        swap_value(doc, frag, url);
    }
}

/// The shared sanitising pass every capture goes through before live content is
/// filled in.
fn sanitize(doc: &mut String, root: &str) {
    cut_blocks(doc, "<script", "</script>");
    unwrap_tag(doc, "noscript");
    unwrap_tag(doc, "noframes");
    cut_handlers(doc);
    unwrap_trackers(doc);
    localize(doc);
    normalize_base(doc, root);
}

/// `[start … end)` between two case-insensitive anchors.
fn region(doc: &str, start_frag: &str, end_frag: &str) -> Option<(usize, usize)> {
    let a = ci_find(doc, start_frag)?;
    let rel = ci_find(&doc[a..], end_frag)?;
    Some((a, a + rel))
}

/// Replace `[start_frag … end_frag)` wholesale; false when the capture changed.
fn replace_region(doc: &mut String, start_frag: &str, end_frag: &str, new: &str) -> bool {
    let Some((a, b)) = region(doc, start_frag, end_frag) else { return false };
    doc.replace_range(a..b, new);
    true
}

/// Locate the first `first_frag` after `skip_frag`, up to the next `end_frag`.
/// Needed because the captures repeat their row markup across unrelated modules.
fn region_between(doc: &str, skip_frag: &str, first_frag: &str, end_frag: &str) -> Option<(usize, usize)> {
    let head = ci_find(doc, skip_frag)?;
    let start = ci_find(&doc[head..], first_frag).map(|k| head + k)?;
    let end = ci_find(&doc[start..], end_frag).map(|k| start + k)?;
    if end <= start {
        return None;
    }
    Some((start, end))
}

fn tidy(text: &str, max: usize) -> String {
    let mut out = String::new();
    let mut space = false;
    for ch in text.trim().chars() {
        if ch.is_whitespace() {
            space = true;
            continue;
        }
        if space && !out.is_empty() {
            out.push(' ');
        }
        space = false;
        out.push(ch);
        if out.chars().count() >= max {
            break;
        }
    }
    out
}

// ---- URL builders ----------------------------------------------------------

fn portal_home(mode: LinkMode) -> String {
    href("http://www.yahoo.com/", mode)
}
fn art_url(id: &str, mode: LinkMode) -> String {
    href(&format!("http://www.yahoo.com/article?id={}", url_encode(id)), mode)
}
fn news_url(cat: &str, mode: LinkMode) -> String {
    href(&format!("http://www.yahoo.com/news?cat={}", url_encode(cat)), mode)
}
fn dir_url(cat: &str, mode: LinkMode) -> String {
    href(&format!("http://www.yahoo.com/dir?cat={}", url_encode(cat)), mode)
}
fn mail_url(mode: LinkMode) -> String {
    webmail_href("yahoo", "http://mail.yahoo.com/", mode)
}
fn search_url(term: &str, mode: LinkMode) -> String {
    href(&format!("http://search.yahoo.com/bin/search?p={}", url_encode(term)), mode)
}
fn weather_url(mode: LinkMode) -> String {
    href("http://www.yahoo.com/weather", mode)
}
fn logo_url(mode: LinkMode) -> String {
    href("http://www.yahoo.com/assets/99_logo.gif", mode)
}

/// Query lookup ignoring parameter case: the 1999 form sends `p`, the 2004 one
/// `p` too, and older bookmarks arrive as `q`.
fn param<'a>(params: &'a HashMap<String, String>, name: &str) -> Option<&'a String> {
    if let Some(v) = params.get(name) {
        return Some(v);
    }
    let lower = name.to_ascii_lowercase();
    params.iter().find(|(k, _)| k.to_ascii_lowercase() == lower).map(|(_, v)| v)
}

// ---- the two portals -------------------------------------------------------

async fn home(
    state: &AppState,
    params: &HashMap<String, String>,
    mode: LinkMode,
    newer: bool,
) -> HttpResponse {
    let articles = ensure_feeds_fresh(state).await;
    let (_city, weather) = visitor_weather(state, params).await;
    let mut doc = if newer {
        build_2004(&articles, &weather, mode)
    } else {
        build_1999(&articles, &weather, mode)
    };
    doc.push_str("\r\n");
    HttpResponse::ok("text/html; charset=utf-8", doc.into_bytes(), "startpage-yahoo")
        .with_header("Vary", "User-Agent")
}

/// 13 Oct 1999: the directory. 600px table grid, `main33.gif` nav strip with an
/// image map, two columns of categories, an `In the News` rail, World Yahoo!s,
/// `Copyright © 1999 Yahoo! Inc.`
fn build_1999(articles: &[NewsArticle], weather: &WeatherSnapshot, mode: LinkMode) -> String {
    let mut doc = Y99_HOME.to_string();
    sanitize(&mut doc, "http://www.yahoo.com/");
    doc = rewrite_archived_html(&doc, "http://www.yahoo.com/", mode);
    // Search keeps the archived field name `p` and the archived endpoint.
    let (action, hidden) = form_target("http://search.yahoo.com/bin/search", mode);
    retarget_forms(&mut doc, "search.yahoo.com/bin/search", &action, &hidden);
    // The archived ZIP box looked up local listings; this node answers it with
    // the live report, which is what it was good for on a dial-up modem.
    let (zaction, zhidden) = form_target("http://www.yahoo.com/zipsearch", mode);
    retarget_forms(&mut doc, "search.local.yahoo.com/zipsearch", &zaction, &zhidden);
    // Four `mail.yahoo.com` targets: the image map, the promo cell, the short list.
    swap_value(&mut doc, "mail.yahoo.com", &mail_url(mode));
    fill_news_1999(&mut doc, articles, mode);
    insert_after_text(
        &mut doc,
        "Weather</a>",
        &format!(
            " - <a href=\"{u}\"><font color=\"#CC0000\"><b>{temp} {cond}</b></font></a>",
            u = weather_url(mode),
            temp = html_escape(&weather.temp_c),
            cond = html_escape(&weather.condition)
        ),
        1,
    );
    doc
}

/// 7 Jun 2004: the wide portal. 740x48 `m6v8b.gif` image-map header, purple
/// `#9b72cf` news frame, `Shop / Connect / Organize / Fun / Info` service
/// columns, sports and entertainment modules, all `arial size=-1`.
fn build_2004(articles: &[NewsArticle], weather: &WeatherSnapshot, mode: LinkMode) -> String {
    let mut doc = Y04_HOME.to_string();
    sanitize(&mut doc, "http://www.yahoo.com/");
    doc = rewrite_archived_html(&doc, "http://www.yahoo.com/", mode);
    let (action, hidden) = form_target("http://search.yahoo.com/bin/search", mode);
    retarget_forms(&mut doc, "r/zz", &action, &hidden);
    fill_news_2004(&mut doc, articles, mode);
    swap_value(&mut doc, "/r/m1", &mail_url(mode));
    insert_after_text(
        &mut doc,
        ">Weather</a>",
        &format!(
            "&nbsp;<font face=arial size=-1>({temp} {cond})</font>",
            temp = html_escape(&weather.temp_c),
            cond = html_escape(&weather.condition)
        ),
        1,
    );
    doc
}

/// Retarget the action of every `<form>` whose tag mentions `frag`, and add the
/// portal-mode hidden target field just inside that tag. Working form by form is
/// what lets the archived `<input name=p>` fields and the link targets survive
/// untouched -- a document-wide value swap would rewrite both.
fn retarget_forms(doc: &mut String, frag: &str, action: &str, hidden: &str) {
    let mut cursor = 0usize;
    let mut guard = 0;
    while guard < 40 {
        guard += 1;
        let low = doc.to_ascii_lowercase();
        let Some(rel) = low[cursor..].find("<form") else { break };
        let tstart = cursor + rel;
        let Some(krel) = doc[tstart..].find('>') else { break };
        let tend = tstart + krel;
        let original = doc[tstart..=tend].to_string();
        let mut tag = original.clone();
        let tl = tag.to_ascii_lowercase();
        if frag.is_empty() || tl.contains(frag) {
            if let Some(arel) = tl.find("action") {
                if let Some((s, e)) = value_span(&tag, arel + "action".len() + 1) {
                    tag.replace_range(s..e, action);
                }
            }
            if !hidden.is_empty() {
                let gt = tag.find('>').unwrap_or(tag.len());
                tag.replace_range(gt + 1..gt + 1, hidden);
            }
        }
        if tag != original {
            doc.replace_range(tstart..=tend, &tag);
        }
        cursor = (tstart + tag.len()).max(tstart + 1);
        if cursor >= doc.len() {
            break;
        }
    }
}

/// Insert `text` after the nth (1-based) occurrence of `needle`.
fn insert_after_text(doc: &mut String, needle: &str, text: &str, nth: usize) {
    let mut pos = 0usize;
    for _ in 0..nth {
        let Some(rel) = doc.find(needle) else { return };
        pos += rel + needle.len();
    }
    doc.replace_range(pos..pos, text);
}

/// Swap the capture's dated `In the News` rail for this node's feeds, in the
/// captured row idiom.
fn fill_news_1999(doc: &mut String, articles: &[NewsArticle], mode: LinkMode) {
    // With no feeds reachable, leave the archived rail up rather than a blank box.
    if articles.is_empty() {
        return;
    }
    let Some((start, end)) = region_between(
        doc,
        "<b>In the News</b>",
        "<tr><td valign=top><b>&#183;</b></td>",
        "<tr><td align=right colspan=2>",
    ) else {
        return;
    };
    let mut rows = String::new();
    for art in pick_rails(articles).into_iter().take(4) {
        rows.push_str(&format!(
            "<tr><td valign=top><b>&#183;</b></td><td><small><a href=\"{u}\">{t}</a> \
             <font color=\"#666666\">({s})</font></small></td></tr>",
            u = art_url(&art.id, mode),
            t = html_escape(&tidy(&art.title, 68)),
            s = html_escape(&tidy(&art.source_name, 18)),
        ));
    }
    doc.replace_range(start..end, &rows);
}

/// Same for the 2004 purple news frame, keeping the `&#149;` bullet cells.
fn fill_news_2004(doc: &mut String, articles: &[NewsArticle], mode: LinkMode) {
    if articles.is_empty() {
        return;
    }
    let Some((start, end)) = region_between(
        doc,
        "id=news>",
        "<tr><td valign=\"top\"><font size=\"-1\" face=\"arial\"><b>&#149;</b>",
        "<hr noshade size=1 color=d0d3f2>",
    ) else {
        return;
    };
    let mut rows = String::new();
    for art in pick_rails(articles).into_iter().take(6) {
        rows.push_str(&format!(
            "<tr><td valign=\"top\"><font size=\"-1\" face=\"arial\"><b>&#149;</b>&nbsp;</font></td> \
             <td><font size=\"-1\" face=\"arial\"><a href=\"{u}\">{t}</a></font></td></tr>",
            u = art_url(&art.id, mode),
            t = html_escape(&tidy(&art.title, 62)),
        ));
    }
    // The capture closes the box with a blank spacer row and `</table>` before its
    // rule; the region covers them, so they have to come back with the new rows.
    rows.push_str("<tr><td valign=top></td><td></td></tr>\n\n</table>\n");
    doc.replace_range(start..end, &rows);
}

/// One article per rail row, no repeats, so the slots do not all show the lead.
fn pick_rails(articles: &[NewsArticle]) -> Vec<&NewsArticle> {
    let mut out: Vec<&NewsArticle> = Vec::new();
    for keys in [
        &["news", "world", "politic", "election"][..],
        &["business", "money", "econom", "market"][..],
        &["tech", "comput", "internet", "web"][..],
        &["sport", "nfl", "nba", "mlb", "soccer"][..],
        &["health", "life", "style", "movie", "music"][..],
        &[][..],
    ] {
        let before = out.len();
        for a in module_stories(articles, keys, 10, before) {
            if !out.iter().any(|p| p.id == a.id) {
                out.push(a);
            }
            if out.len() - before >= 4 || out.len() >= 12 {
                break;
            }
        }
        if out.len() >= 12 {
            return out;
        }
    }
    out
}

fn module_stories<'a>(
    articles: &'a [NewsArticle],
    keys: &[&str],
    cap: usize,
    offset: usize,
) -> Vec<&'a NewsArticle> {
    let mut hits: Vec<&NewsArticle> = articles
        .iter()
        .filter(|a| {
            let hay = format!("{} {} {}", a.title, a.category, a.source_name).to_ascii_lowercase();
            keys.iter().any(|k| hay.contains(k))
        })
        .collect();
    // Topical filter came up short: pad from the whole feed so a slot is never
    // left showing another slot's story.
    if hits.len() < 2 && !keys.is_empty() {
        hits = articles.iter().skip(offset.min(articles.len())).collect();
    }
    hits.into_iter().take(cap).collect()
}

// ---- Yahoo! Search ---------------------------------------------------------

async fn search(
    state: &AppState,
    params: &HashMap<String, String>,
    mode: LinkMode,
    newer: bool,
) -> HttpResponse {
    let q = param(params, "p")
        .or_else(|| param(params, "q"))
        .or_else(|| param(params, "query"))
        .or_else(|| param(params, "mt"))
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    if q.is_empty() {
        return search_entry(mode);
    }
    let hits = run_unified_search(state, &q, mode).await;
    let articles = ensure_feeds_fresh(state).await;
    let mut doc = if newer {
        results_2004(&q, &hits, &articles, mode)
    } else {
        results_1999(&q, &hits, &articles, mode)
    };
    doc.push_str("\r\n");
    HttpResponse::ok("text/html; charset=utf-8", doc.into_bytes(), "startpage-yahoo-search")
        .with_header("Vary", "User-Agent")
}

/// The archived `search.yahoo.com/bin/search` hand-out: the logo, the box, a
/// column of category shortcuts and nothing else.
fn search_entry(mode: LinkMode) -> HttpResponse {
    let mut doc = Y99_SEARCH.to_string();
    sanitize(&mut doc, "http://search.yahoo.com/");
    doc = rewrite_archived_html(&doc, "http://search.yahoo.com/", mode);
    let (action, hidden) = form_target("http://search.yahoo.com/bin/search", mode);
    retarget_forms(&mut doc, "/search", &action, &hidden);
    swap_value(&mut doc, "mail.yahoo.com", &mail_url(mode));
    swap_value(&mut doc, "www.yahoo.com", &portal_home(mode));
    swap_value(&mut doc, "edit.my.yahoo.com", &portal_home(mode));
    swap_value(&mut doc, "help.yahoo.com", &href("http://www.yahoo.com/help", mode));
    HttpResponse::ok("text/html; charset=utf-8", doc.into_bytes(), "startpage-yahoo-search")
}

/// 1999 results: `Summary | Categories | Web Sites | Web Pages | Related News |
/// Net Events` tabs over `Inside Yahoo! Matches`, `Yahoo! Category Matches`,
/// `Yahoo! Site Matches` and the `Other Search Engines` footer.
fn results_1999(q: &str, hits: &[SearchHit], articles: &[NewsArticle], mode: LinkMode) -> String {
    let mut doc = Y99_RESULTS.to_string();
    sanitize(&mut doc, "http://search.yahoo.com/");
    doc = rewrite_archived_html(&doc, "http://search.yahoo.com/", mode);
    set_search_action(&mut doc, q, mode);
    swap_value(&mut doc, "mail.yahoo.com", &mail_url(mode));
    swap_value(&mut doc, "edit.my.yahoo.com", &portal_home(mode));

    let q_esc = html_escape(q);
    doc = doc.replace("value=\"YAHOO\"", &format!("value=\"{q_esc}\""));
    doc = doc.replace(
        "<title>Yahoo! Search Results</title>",
        &format!("<title>Yahoo! Search Results for {q_esc}</title>"),
    );
    // The archived status line reads `Found <b>18</b> categories and <b>42709</b>
    // sites for <b>YAHOO</b>`; keep its markup, supply this node's numbers.
    replace_region(
        &mut doc,
        "Found <b>18</b>",
        "</font>",
        &format!(
            "Found <b>{c}</b> categories and <b>{s}</b> sites for <b>{q}</b></font>",
            c = match_categories(q).len(),
            s = hits.len(),
            q = html_escape(&q.to_uppercase())
        ),
    );
    fill_category_matches(&mut doc, q, mode, false);
    fill_site_matches(&mut doc, hits, articles, mode, false);
    doc
}

/// 2004 results: the `Summary | Web Sites | Web Pages | News` bar, a two-column
/// `Category Matches` module, `Web Site Matches` as an `<ol>`, and `Related
/// Searches`.
fn results_2004(q: &str, hits: &[SearchHit], articles: &[NewsArticle], mode: LinkMode) -> String {
    let mut doc = Y04_RESULTS.to_string();
    sanitize(&mut doc, "http://search.yahoo.com/");
    doc = rewrite_archived_html(&doc, "http://search.yahoo.com/", mode);
    set_search_action(&mut doc, q, mode);
    swap_value(&mut doc, "mail.yahoo.com", &mail_url(mode));

    let q_esc = html_escape(q);
    for raw in ["value=\"yahoo\"", "value='yahoo'"] {
        doc = doc.replace(raw, &format!("value=\"{q_esc}\""));
    }
    doc = doc.replace("Results for yahoo", &format!("Results for {q_esc}"));
    doc = doc.replace("<i>yahoo</i>", &format!("<i>{q_esc}</i>"));
    replace_region(&mut doc, "Your search: <b>yahoo</b>", "</font>", &format!("Your search: <b>{q_esc}</b>"));
    fill_category_matches(&mut doc, q, mode, true);
    fill_site_matches(&mut doc, hits, articles, mode, true);
    doc
}

/// Keep the archived navigation usable on a new query: the tabs, `Next 20`,
/// related-search and partner-engine links all carry the terms the visitor just
/// typed, and every form posts to the bare `/bin/search` endpoint (a GET appends
/// `p`, so the action itself must not already have one).
fn set_search_action(doc: &mut String, q: &str, mode: LinkMode) {
    let keep = search_url(q, mode);
    for frag in ["search?", "bin/query", "search.yahoo.com/search", "search.yahoo.com/bin/search"] {
        swap_value(doc, frag, &keep);
    }
    let (action, hidden) = form_target("http://search.yahoo.com/bin/search", mode);
    retarget_forms(doc, "search", &action, &hidden);
}

/// Swap the archived category module for this node's own directory, in the
/// captured row idiom. The archived rows named Yahoo! directory paths; these
/// name the same kind of thing, `dir_url`, from `YTOP`.
fn fill_category_matches(doc: &mut String, q: &str, mode: LinkMode, newer: bool) {
    let matched = match_categories(q);
    if matched.is_empty() {
        return;
    }
    let (start_frag, end_frag) = if newer {
        ("<b>Category Matches</b>", "<tr><td><font face=arial size=2>&nbsp;<b>Web Site Matches</b>")
    } else {
        (
            "<CENTER><FONT SIZE=\"+1\"><B>Yahoo! Category Matches",
            "<CENTER><FONT SIZE=\"+1\"><B>Yahoo! Site Matches",
        )
    };
    let Some((a, b)) = region(doc, start_frag, end_frag) else { return };
    let rows = if newer {
        let half = (matched.len() + 1) / 2;
        let cell = |list: &[String]| -> String {
            list.iter()
                .map(|c| {
                    let c = c.as_str();
                    format!(
                        "<tr valign=top><td colspan=2><font face=arial size=3>&#149;&nbsp; \
                         <a href=\"{u}\">{t}</a> </font> </td></tr>",
                        u = dir_url(c, mode),
                        t = html_escape(c)
                    )
                })
                .collect::<Vec<_>>()
                .join("")
        };
        format!(
            "<b>Category Matches</b></font></td><td align=right nowrap> \
             <font face=arial size=-1>1 - {n} of {n}&nbsp;</font></td></tr></table> \
             <table width=100% cellpadding=3 cellspacing=0 border=0><tr><td colspan=2> \
             <table border=0 cellspacing=0 cellpadding=0 width=100%><tr valign=top> \
             <td align=left><table border=0 cellspacing=5 cellpadding=0 width=100%>{left}</table></td> \
             <td width=50% valign=top><table width=100% cellspacing=5 cellpadding=0 border=0>{right}</table></td> \
             </tr></table></td></tr></table> \
             <table><tr><td height=4></td></tr></table> \
             <table width=100% cellpadding=2 cellspacing=0 border=0 bgcolor=e3e9f8>",
            n = matched.len(),
            left = cell(&matched[..half]),
            right = cell(&matched[half..]),
        )
    } else {
        let mut out = format!(
            "<CENTER><FONT SIZE=\"+1\"><B>Yahoo! Category Matches &nbsp; \
             <FONT SIZE=\"-1\">(1&nbsp;-&nbsp;{n}&nbsp;of&nbsp;{n})</FONT></B></FONT></CENTER>",
            n = matched.len()
        );
        for c in matched.iter() {
            out.push_str(&format!("<p><A HREF=\"{}\">{}</A>", dir_url(c, mode), html_escape(c)));
        }
        out.push_str("<p>");
        out
    };
    doc.replace_range(a..b, &rows);
}

/// Directory categories whose names share a word with the query, else the
/// top-level list -- what Yahoo's engine returned for a term it could not place.
fn match_categories(q: &str) -> Vec<String> {
    let words: Vec<String> = q
        .to_ascii_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() > 2)
        .map(str::to_string)
        .collect();
    let hits = |name: &str| {
        let flat = name.rsplit('/').next().unwrap_or(name).to_ascii_lowercase();
        words.iter().any(|w| flat.contains(w.as_str()))
    };
    // Yahoo led with the deepest categories it could place, so a sub-category
    // match wins over its own parent; the address has to be the full path
    // (`Computers and Internet/Software`) for this node's directory to resolve it.
    let mut out: Vec<String> = Vec::new();
    for (_, top, subs) in YTOP {
        for (_, name) in subs.iter() {
            if hits(name) {
                let full = full_category(top, name);
                if !out.contains(&full) {
                    out.push(full);
                }
            }
        }
        if hits(top) && !out.iter().any(|c| c == top) {
            out.push((*top).to_string());
        }
    }
    if out.is_empty() {
        out.extend(YTOP.iter().map(|(_, top, _)| top.to_string()));
    }
    out.into_iter().take(12).collect()
}

/// The web results, in each era's own row markup.
fn fill_site_matches(
    doc: &mut String,
    hits: &[SearchHit],
    articles: &[NewsArticle],
    mode: LinkMode,
    newer: bool,
) {
    let total = hits.len();
    if newer {
        let Some(rel) = ci_find(doc, "<b>Web Site Matches</b>") else { return };
        let Some(ol_rel) = ci_find(&doc[rel..], "<ol") else { return };
        let start = rel + ol_rel;
        let Some(close_rel) = ci_find(&doc[start..], "</ol>") else { return };
        let end = start + close_rel + "</ol>".len();
        let mut rows = String::from("<ol>");
        for h in hits.iter().take(20) {
            rows.push_str(&format!(
                " <li> <big> <a href=\"{u}\">{t}</a> </big> &nbsp;- {s} \
                 <br><font color=006600>{d}</font> <p>",
                u = h.href,
                t = html_escape(&tidy(&h.title, 90)),
                s = html_escape(&tidy(&h.snippet, 190)),
                d = html_escape(&h.display_url),
            ));
        }
        if rows == "<ol>" {
            rows.push_str("<li><i>No sites found.</i>");
        }
        rows.push_str("</ol>");
        doc.replace_range(start..end, &rows);
        // Pager: the capture reads `1 - 20 of 3195` twice (the section header and
        // the bottom bar), where 3195 was Yahoo's own hit count. Take each number
        // run by scanning rather than by an end fragment, so whatever punctuation
        // follows cannot make the region ambiguous.
        let mut pos = 0usize;
        let mut guard = 0;
        while guard < 8 {
            guard += 1;
            let Some(rel) = ci_find(&doc[pos..], "1 - 20 of ") else { break };
            let at = pos + rel + "1 - 20 of ".len();
            let mut end = at;
            while end < doc.len() && doc.as_bytes()[end].is_ascii_digit() {
                end += 1;
            }
            let line = format!("1 - {} of {}", total.min(20), total);
            doc.replace_range(at..end, &line);
            pos = (at + line.len()).min(doc.len());
        }
        if total <= 20 {
            let mut pos = 0usize;
            let mut guard = 0;
            while guard < 4 {
                guard += 1;
                let Some(rel) = ci_find(&doc[pos..], "|&nbsp;<b><a") else { break };
                let start = pos + rel;
                let Some(close_rel) = ci_find(&doc[start..], "</b>") else { break };
                let stop = start + close_rel + "</b>".len();
                if !doc[start..stop].contains("Next") {
                    pos = stop;
                    continue;
                }
                doc.replace_range(start..stop, "");
                pos = start;
            }
        }
        return;
    }
    let Some((a, b)) = region(
        doc,
        "<CENTER><FONT SIZE=\"+1\"><B>Yahoo! Site Matches",
        // End *before* the `<p><center>` that opens the next block: stopping at the
        // `<table` swallowed that `<center>` (and a `<FONT>`), leaving the page with
        // closing tags nothing had opened, which is what shifted the result columns.
        "<p><center><table bgcolor=\"black\" border=0 cellpadding=0 cellspacing=0>",
    ) else {
        return;
    };
    let mut out = format!(
        "<CENTER><FONT SIZE=\"+1\"><B>Yahoo! Site Matches &nbsp; \
         <FONT SIZE=\"-1\">(1&nbsp;-&nbsp;{n}&nbsp;of&nbsp;{t})</FONT></B></FONT></CENTER>",
        n = total.min(20),
        t = total
    );
    for h in hits.iter().take(20) {
        out.push_str(&format!(
            "<p><UL TYPE=disc><LI><A HREF=\"{u}\"><b>{t}</b></A> - {s} \
             <BR><FONT SIZE=-1 COLOR=\"#006600\">{d}</FONT></UL>",
            u = h.href,
            t = html_escape(&tidy(&h.title, 90)),
            s = html_escape(&tidy(&h.snippet, 180)),
            d = html_escape(&h.display_url),
        ));
    }
    if out.matches("<LI>").count() == 0 {
        out.push_str("<p><i>No sites were found for that query.</i>");
    }
    if let Some(lead) = articles.first() {
        out.push_str(&format!(
            "<p><b>Related News:</b> <a href=\"{u}\">{t}</a>",
            u = art_url(&lead.id, mode),
            t = html_escape(&tidy(&lead.title, 70))
        ));
    }
    out.push_str("<p>");
    doc.replace_range(a..b, &out);
}

// ---- shortcuts, directory, news, weather -----------------------------------

/// Where one `/r/<code>` shortcut from the captures actually leads.
#[derive(Debug, Clone, PartialEq)]
enum Shortcut {
    /// This node's mailbox, because Yahoo Mail needs a mode-aware webmail URL.
    Mail,
    /// Yahoo! Search, same reason.
    Search,
    /// A path on this portal.
    Path(&'static str),
    /// A `YTOP` category, as a `Top/Sub` path.
    Category(String),
}

/// Resolve a shortcut code. Kept free of `LinkMode` so the table is unit-testable.
fn shortcut_target(code: &str) -> Option<Shortcut> {
    let c = code.trim().to_ascii_lowercase();
    if c.is_empty() {
        return None;
    }
    if let Some((_, dest)) = YSERVICE.iter().find(|(k, _)| *k == c) {
        return Some(match *dest {
            "mail" => Shortcut::Mail,
            "search" => Shortcut::Search,
            other => Shortcut::Path(other),
        });
    }
    for (k, top, subs) in YTOP {
        if *k == c {
            return Some(Shortcut::Category((*top).to_string()));
        }
        for (sk, name) in subs.iter() {
            if *sk == c {
                return Some(Shortcut::Category(full_category(top, name)));
            }
        }
    }
    // Unknown shortcut: the directory index. Every `r/` code in the captures
    // addressed either a category or a Yahoo service, and both live here.
    Some(Shortcut::Path("/dir"))
}

fn shortcut(code: &str, mode: LinkMode) -> Option<HttpResponse> {
    let target = shortcut_target(code)?;
    let url = match target {
        Shortcut::Mail => return Some(HttpResponse::redirect(mail_url(mode), "yahoo-shortcut-mail")),
        Shortcut::Search => {
            return Some(HttpResponse::redirect(
                href("http://search.yahoo.com/bin/search", mode),
                "yahoo-shortcut-search",
            ))
        }
        Shortcut::Path(p) => format!("http://www.yahoo.com{p}"),
        Shortcut::Category(c) => {
            return Some(HttpResponse::redirect(dir_url(&c, mode), "yahoo-shortcut-dir"))
        }
    };
    Some(HttpResponse::redirect(href(&url, mode), "yahoo-shortcut"))
}

/// `YTOP` sub-entries are either bare names (under their parent) or already
/// qualified paths; flatten that into one `Top/Sub` string.
fn full_category(top: &str, name: &str) -> String {
    if name.contains('/') {
        name.to_string()
    } else {
        format!("{top}/{name}")
    }
}

async fn directory(
    state: &AppState,
    params: &HashMap<String, String>,
    mode: LinkMode,
) -> HttpResponse {
    let articles = ensure_feeds_fresh(state).await;
    let cat = param(params, "cat").cloned().unwrap_or_default();
    let top = cat.split('/').next().unwrap_or("").trim().to_string();
    let mut rows = String::new();
    let mut sites = String::new();
    if top.is_empty() {
        for (_, name, subs) in YTOP {
            rows.push_str(&format!(
                "<p><font size=3 face=arial><a href=\"{u}\"><b>{n}</b></a></font><br><small>",
                u = dir_url(name, mode),
                n = html_escape(name)
            ));
            for (_, sub) in subs.iter() {
                let full = full_category(name, sub);
                rows.push_str(&format!(
                    "<a href=\"{u}\">{s}</a> &nbsp;",
                    u = dir_url(&full, mode),
                    s = html_escape(sub.rsplit('/').next().unwrap_or(sub))
                ));
            }
            rows.push_str("</small>");
        }
    } else {
        let entry = YTOP.iter().find(|(_, t, _)| t.eq_ignore_ascii_case(&top));
        rows.push_str(&format!(
            "<font size=3 face=arial><b>{}</b></font><p>",
            html_escape(&cat)
        ));
        if let Some((_, name, subs)) = entry {
            for (_, sub) in subs.iter() {
                let full = full_category(name, sub);
                rows.push_str(&format!(
                    "<p><A HREF=\"{u}\">{n} &gt; <b>{s}</b></A>",
                    u = dir_url(&full, mode),
                    n = html_escape(name),
                    s = html_escape(sub.rsplit('/').next().unwrap_or(sub))
                ));
            }
            let word = cat.rsplit('/').next().unwrap_or(&top).to_ascii_lowercase();
            for a in module_stories(&articles, &[word.as_str()], 8, 0).into_iter().take(6) {
                sites.push_str(&format!(
                    "<UL TYPE=disc><LI><A HREF=\"{u}\"><b>{t}</b></A> - {s} <i>({src})</i></UL>",
                    u = art_url(&a.id, mode),
                    t = html_escape(&tidy(&a.title, 80)),
                    s = html_escape(&tidy(&a.summary, 140)),
                    src = html_escape(&a.source_name),
                ));
            }
        } else {
            rows.push_str("<p><i>Yahoo! has no such category. Browse the top-level categories instead.</i>");
        }
    }
    let side = if sites.is_empty() {
        String::new()
    } else {
        format!("<font size=3 face=arial><b>Sites</b></font>{sites}")
    };
    let (action, hidden) = form_target("http://search.yahoo.com/bin/search", mode);
    let html = format!(
        "<!doctype html public \"-//W3C//DTD HTML 3.2 Final//EN\">\r\n\
<html><head><title>{title}</title><base href=http://www.yahoo.com/></head>\r\n\
<body bgcolor=\"#FFFFFF\"><center>\r\n\
<table border=0 cellspacing=0 cellpadding=4 width=600><tr>\r\n\
<td align=center width=160><a href=\"{home}\"><img width=147 height=31 border=0 src=\"{logo}\" alt=Yahoo!></a></td>\r\n\
<td align=center><form action=\"{action}\">{hidden}<input size=30 name=p>\r\n\
<input type=submit value=Search> <a href=\"{adv}\">advanced search</a></form></td>\r\n\
<td align=center width=160><a href=\"{mail}\"><b>Yahoo! Mail</b></a><br>free email for life</td></tr></table>\r\n\
<table border=0 cellspacing=0 width=600><tr><td bgcolor=6699cc><table border=0 cellspacing=0 cellpadding=0><tr><td height=2></td></tr></table></td></tr></table>\r\n\
<table border=0 cellspacing=7 cellpadding=2><tr><td valign=top><font size=3 face=arial><b>{head}</b></font>\r\n\
{rows}</td><td align=right valign=top bgcolor=dcdcdc width=155><table border=0 cellspacing=1 cellpadding=1 width=\"100%\">\r\n\
<tr><td align=center bgcolor=ffffcc colspan=2><font face=arial size=2><b>{sidehead}</b></font></td></tr>\r\n\
<tr><td colspan=2>{side}</td></tr></table></td></tr></table>\r\n\
<table border=0 cellspacing=0 width=600><tr><td bgcolor=6699cc><table border=0 cellspacing=0 cellpadding=0><tr><td height=2></td></tr></table></td></tr></table>\r\n\
<small><a href=\"{home}\">Back to Yahoo! home</a> - <a href=\"{news}\">News</a> - \
<a href=\"{top_dir}\">Top-Level Categories</a></small>{bar}\r\n\
</center></body></html>\r\n",
        title = if cat.is_empty() { "Yahoo! Directory".to_string() } else { format!("Yahoo! Directory: {cat}") },
        head = html_escape(if cat.is_empty() { "Top-Level Categories" } else { &cat }),
        sidehead = if sites.is_empty() { "Yahoo! Directory" } else { "Sites" },
        home = portal_home(mode),
        logo = logo_url(mode),
        action = action,
        hidden = hidden,
        adv = href("http://search.yahoo.com/bin/search", mode),
        mail = mail_url(mode),
        rows = rows,
        side = side,
        news = news_url("", mode),
        top_dir = dir_url("", mode),
        bar = startpage_footer_bar(mode),
    );
    HttpResponse::ok("text/html; charset=utf-8", html.into_bytes(), "startpage-yahoo-dir")
}

async fn whats_new(state: &AppState, mode: LinkMode) -> HttpResponse {
    let articles = ensure_feeds_fresh(state).await;
    let mut rows = String::new();
    for (_, top, subs) in YTOP {
        rows.push_str(&format!(
            "<p><font size=3 face=arial><a href=\"{u}\"><b>{t}</b></a></font><br><small>{} &nbsp;</small>",
            subs.iter()
                .map(|(_, n)| format!(
                    "<a href=\"{u}\">{t}</a>",
                    u = dir_url(&full_category(top, n), mode),
                    t = html_escape(n.rsplit('/').next().unwrap_or(n))
                ))
                .collect::<Vec<_>>()
                .join(" - "),
            t = html_escape(top),
            u = dir_url(top, mode),
        ));
    }
    let mut news = String::new();
    for a in pick_rails(&articles).into_iter().take(8) {
        news.push_str(&format!(
            "<tr><td valign=top><b>&#183;</b></td><td><small><a href=\"{u}\">{t}</a></small></td></tr>",
            u = art_url(&a.id, mode),
            t = html_escape(&tidy(&a.title, 72)),
        ));
    }
    let (action, hidden) = form_target("http://search.yahoo.com/bin/search", mode);
    let html = format!(
        "<!doctype html public \"-//W3C//DTD HTML 3.2 Final//EN\">\r\n\
<html><head><title>Yahoo! - What's New</title><base href=http://www.yahoo.com/></head>\r\n\
<body bgcolor=\"#FFFFFF\"><center>\r\n\
<table border=0 cellspacing=0 cellpadding=4 width=600><tr>\r\n\
<td align=center width=160><a href=\"{home}\"><img width=147 height=31 border=0 src=\"{logo}\" alt=Yahoo!></a></td>\r\n\
<td align=center><form action=\"{action}\">{hidden}<input size=30 name=p>\r\n\
<input type=submit value=Search> <a href=\"{s}\">advanced search</a></form></td>\r\n\
<td align=center width=160><a href=\"{mail}\"><b>Yahoo! Mail</b></a><br>free email for life</td></tr></table>\r\n\
<table border=0 cellspacing=0 width=600><tr><td bgcolor=6699cc><table border=0 cellspacing=0 cellpadding=0><tr><td height=2></td></tr></table></td></tr></table>\r\n\
<table border=0 cellspacing=7 cellpadding=2><tr><td valign=top><font size=3 face=arial><b>New Categories</b></font>{rows}</td>\r\n\
<td align=right valign=top bgcolor=dcdcdc width=155><table border=0 cellspacing=1 cellpadding=1 width=\"100%\">\r\n\
<tr><td align=center bgcolor=ffffcc nowrap colspan=2><font face=arial size=2><b>In the News</b></font></td></tr>\r\n\
{news}<tr><td align=right colspan=2><a href=\"{newsurl}\"><small>more...</small></a></td></tr></table></td></tr></table>\r\n\
{bar}</center></body></html>\r\n",
        home = portal_home(mode),
        logo = logo_url(mode),
        action = action,
        hidden = hidden,
        s = href("http://search.yahoo.com/bin/search", mode),
        mail = mail_url(mode),
        rows = rows,
        news = news,
        newsurl = news_url("", mode),
        bar = startpage_footer_bar(mode),
    );
    HttpResponse::ok("text/html; charset=utf-8", html.into_bytes(), "startpage-yahoo-new")
}

async fn news_index(state: &AppState, params: &HashMap<String, String>, mode: LinkMode) -> HttpResponse {
    let articles = ensure_feeds_fresh(state).await;
    let selected = param(params, "cat").cloned().unwrap_or_default();
    let mut categories: Vec<&str> = Vec::new();
    for a in &articles {
        if !a.category.is_empty() && !categories.iter().any(|c| c.eq_ignore_ascii_case(&a.category)) {
            categories.push(a.category.as_str());
        }
    }
    let nav = categories
        .iter()
        .take(12)
        .map(|c| format!("<a href=\"{u}\">{t}</a>", u = news_url(c, mode), t = html_escape(c)))
        .collect::<Vec<_>>()
        .join(" - ");
    let mut rows = String::new();
    for a in articles
        .iter()
        .filter(|a| selected.is_empty() || a.category.eq_ignore_ascii_case(&selected))
        .take(24)
    {
        rows.push_str(&format!(
            "<tr><td valign=top><b>&#183;</b></td><td><a href=\"{u}\"><b>{t}</b></a><br>\
             <small>{s} <i>({src})</i></small></td></tr><tr><td colspan=2 height=4></td></tr>",
            u = art_url(&a.id, mode),
            t = html_escape(&tidy(&a.title, 96)),
            s = html_escape(&tidy(&a.summary, 220)),
            src = html_escape(&a.source_name),
        ));
    }
    if rows.is_empty() {
        rows.push_str("<tr><td><i>No headlines in that category right now.</i></td></tr>");
    }
    let (action, hidden) = form_target("http://search.yahoo.com/bin/search", mode);
    let html = format!(
        "<!doctype html public \"-//W3C//DTD HTML 3.2 Final//EN\">\r\n\
<html><head><title>Yahoo! News{sel}</title><base href=http://www.yahoo.com/></head>\r\n\
<body bgcolor=\"#FFFFFF\"><center>\r\n\
<table border=0 cellspacing=0 cellpadding=4 width=600><tr>\r\n\
<td align=center width=160><a href=\"{home}\"><img width=147 height=31 border=0 src=\"{logo}\" alt=Yahoo!></a></td>\r\n\
<td align=center><form action=\"{action}\">{hidden}<input size=30 name=p><input type=submit value=Search></form></td>\r\n\
<td align=center width=160><a href=\"{mail}\"><b>Yahoo! Mail</b></a><br>free email for life</td></tr></table>\r\n\
<table border=0 cellspacing=0 width=600><tr><td bgcolor=6699cc><table border=0 cellspacing=0 cellpadding=0><tr><td height=2></td></tr></table></td></tr></table>\r\n\
<table border=0 cellspacing=7 cellpadding=2 width=600><tr><td><small><b>{nav}</b></small></td></tr>\r\n\
<tr><td valign=top>{rows}</td></tr></table>\r\n\
{bar}</center></body></html>\r\n",
        sel = if selected.is_empty() { String::new() } else { format!(" - {selected}") },
        home = portal_home(mode),
        logo = logo_url(mode),
        action = action,
        hidden = hidden,
        mail = mail_url(mode),
        nav = nav,
        rows = rows,
        bar = startpage_footer_bar(mode),
    );
    HttpResponse::ok("text/html; charset=utf-8", html.into_bytes(), "startpage-yahoo-news")
}

async fn article(state: &AppState, params: &HashMap<String, String>, mode: LinkMode) -> HttpResponse {
    let articles = ensure_feeds_fresh(state).await;
    let Some(id) = param(params, "id") else {
        return HttpResponse::redirect(news_url("", mode), "yahoo-article");
    };
    let Some(art) = articles.iter().find(|a| &a.id == id) else {
        return HttpResponse::redirect(news_url("", mode), "yahoo-article");
    };
    render_portal_article_page(
        state,
        art,
        "Yahoo! News",
        "#6699CC",
        "#FFFFCC",
        "http://www.yahoo.com/",
        "http://www.yahoo.com/news",
        "http://www.yahoo.com/assets/99_logo.gif",
        mode,
        "startpage-yahoo",
    )
    .await
}

async fn weather_page(state: &AppState, params: &HashMap<String, String>, mode: LinkMode) -> HttpResponse {
    let (city, w) = visitor_weather(state, params).await;
    let mut days = String::new();
    for (day, hi, lo, cond) in w.forecast.iter().take(5) {
        days.push_str(&format!(
            "<tr><td><b>{d}</b></td><td>{c}</td><td align=right>High {h}</td><td align=right>Low {l}</td></tr>",
            d = html_escape(day),
            c = html_escape(cond),
            h = html_escape(hi),
            l = html_escape(lo),
        ));
    }
    let (action, hidden) = form_target("http://www.yahoo.com/weather", mode);
    let html = format!(
        "<!doctype html public \"-//W3C//DTD HTML 3.2 Final//EN\">\r\n\
<html><head><title>Yahoo! Weather - {loc}</title><base href=http://www.yahoo.com/></head>\r\n\
<body bgcolor=\"#FFFFFF\"><center>\r\n\
<table border=0 cellspacing=0 cellpadding=4 width=600><tr>\r\n\
<td align=center width=160><a href=\"{home}\"><img width=147 height=31 border=0 src=\"{logo}\" alt=Yahoo!></a></td>\r\n\
<td align=center><form action=\"{action}\">{hidden}<input size=20 name=q value=\"{city_esc}\">\r\n\
<input type=submit value=\"Enter City or ZIP Code\"></form></td>\r\n\
<td align=center width=160><a href=\"{mail}\"><b>Yahoo! Mail</b></a><br>free email for life</td></tr></table>\r\n\
<table border=0 cellspacing=0 width=600><tr><td bgcolor=6699cc><table border=0 cellspacing=0 cellpadding=0><tr><td height=2></td></tr></table></td></tr></table>\r\n\
<table border=0 cellspacing=7 cellpadding=6 width=600><tr><td valign=top>\r\n\
<font size=3 face=arial><b>Weather for {loc}</b></font><br>\
<font size=5 face=arial><b>{temp} &deg;C</b></font> <font face=arial>{cond}</font><br>\
<small>Wind {wind} km/h</small>\r\n\
<table border=0 cellspacing=2 cellpadding=3 width=100%>{days}</table>\r\n\
</td></tr></table>\r\n\
{bar}</center></body></html>\r\n",
        loc = html_escape(&w.location),
        temp = html_escape(&w.temp_c),
        cond = html_escape(&w.condition),
        wind = html_escape(&w.wind_kmh),
        city_esc = html_escape(&city),
        home = portal_home(mode),
        logo = logo_url(mode),
        action = action,
        hidden = hidden,
        mail = mail_url(mode),
        days = days,
        bar = startpage_footer_bar(mode),
    );
    HttpResponse::ok("text/html; charset=utf-8", html.into_bytes(), "startpage-yahoo-weather")
}

fn help_page(mode: LinkMode, newer: bool) -> HttpResponse {
    let era = if newer {
        "the 7 Jun 2004 portal"
    } else {
        "the 13 Oct 1999 directory"
    };
    let html = format!(
        "<!doctype html public \"-//W3C//DTD HTML 3.2 Final//EN\">\r\n\
<html><head><title>Yahoo! Help</title><base href=http://www.yahoo.com/></head>\r\n\
<body bgcolor=\"#FFFFFF\"><center>\r\n\
<table border=0 cellspacing=0 cellpadding=4 width=600><tr><td>\r\n\
<a href=\"{home}\"><img width=147 height=31 border=0 src=\"{logo}\" alt=Yahoo!></a>\r\n\
<font size=3 face=arial><b>Yahoo! Help</b></font><hr size=1>\r\n\
<small>This node serves {era}, captured from web.archive.org. Search uses Yahoo!'s own\r\n\
<tt>/bin/search?p=</tt> endpoint, mail is this RetroWeb node's own mailbox, and the\r\n\
category links come from the archived directory.<br><br>\r\n\
<a href=\"{home}\">Back to Yahoo! home</a> - <a href=\"{mail}\">Yahoo! Mail</a> - \
<a href=\"{news}\">News</a> - <a href=\"{dir}\">Directory</a> - \
<a href=\"{searchbar}\">Get the Yahoo! Search Bar</a></small>\r\n\
</td></tr></table>\r\n\
{bar}</center></body></html>\r\n",
        era = era,
        home = portal_home(mode),
        logo = logo_url(mode),
        mail = mail_url(mode),
        news = news_url("", mode),
        dir = dir_url("", mode),
        searchbar = href("http://www.yahoo.com/search/ie.html", mode),
        bar = startpage_footer_bar(mode),
    );
    HttpResponse::ok("text/html; charset=utf-8", html.into_bytes(), "startpage-yahoo-help")
        .with_header("Vary", "User-Agent")
}

// ---- the Internet Explorer search-band panel --------------------------------

const Y99_SIDEBAR: &str = include_str!("../assets/yahoo-archive/1999_sidebar.html");
const Y04_SIDEBAR: &str = include_str!("../assets/yahoo-archive/2004_sidebar.html");

/// Yahoo!'s own search panel for the Internet Explorer 4/5 search band.
///
/// IE put a Search box in the toolbar and in the companion bar, and Yahoo! was
/// the default provider, so this page -- a 147- or 200-pixel logo, a fifteen-
/// character box and a list of services -- was what a lot of people searched from
/// without ever loading the portal. Both captures are served verbatim through the
/// same sanitation the portal uses: the `/homesb/` and `/homea/` click wrappers
/// unwrapped, the `Make Yahoo! your home page` conditional comment (which could
/// only ever run against real Yahoo!) dropped, artwork localised, and the form
/// still posting the archived field name `p` with Yahoo!'s own hidden band
/// parameters `o=1 m=i a=fd` to the search endpoint this node answers.
fn sidebar(mode: LinkMode, newer: bool) -> HttpResponse {
    let mut doc = if newer {
        Y04_SIDEBAR.to_string()
    } else {
        Y99_SIDEBAR.to_string()
    };
    // IE-only installer script, kept in a downlevel-hidden conditional comment.
    cut_blocks(&mut doc, "<!--[if IE]", "<![endif]-->");
    sanitize(&mut doc, "http://www.yahoo.com/");
    // The band loaded this with the browser window as `_main`; standalone that
    // target matches no frame, so links look dead. `_top` is the same intent.
    swap_value(&mut doc, "_main", "_top");
    let (action, hidden) = form_target("http://search.yahoo.com/search", mode);
    retarget_forms(&mut doc, "search.yahoo.com/search", &action, &hidden);
    swap_value(&mut doc, "mail.yahoo.com", &mail_url(mode));
    swap_value(&mut doc, "www.yahoo.com", &portal_home(mode));
    swap_value(&mut doc, "dir.yahoo.com", &href("http://www.yahoo.com/dir", mode));
    HttpResponse::ok(
        "text/html; charset=utf-8",
        doc.into_bytes(),
        "startpage-yahoo-searchbar",
    )
    .with_header("Vary", "User-Agent")
}

// ---- the Yahoo! Mail sign-in page ------------------------------------------

const Y99_MAIL_LOGIN: &str = include_str!("../assets/yahoo-archive/1999_mail_login.html");
const Y04_MAIL_LOGIN: &str = include_str!("../assets/yahoo-archive/2004_mail_login.html");

/// Look up one archived image, with or without its extension. Called for
/// `/assets/<name>` on the portal host and for `/__retroweb__/asset/<name>` by
/// the webmail pages, so the capture's artwork exists in exactly one copy.
pub(crate) fn asset(name: &str) -> Option<&'static [u8]> {
    let n = name.trim().to_ascii_lowercase();
    if n.is_empty() {
        return None;
    }
    YASSETS
        .iter()
        .find(|(f, _)| *f == n)
        .or_else(|| {
            YASSETS
                .iter()
                .find(|(f, _)| f == &format!("{n}.gif") || f == &format!("{n}.jpg"))
        })
        .map(|(_, bytes)| *bytes)
}

/// The archived Yahoo! Mail sign-in page, retargeted onto this node's mailbox.
///
/// This is the one Yahoo Mail page that exists in the archive, and it is the page
/// `mail.yahoo.com` actually served: the capture's own form posts to
/// `login.yahoo.com/config/login` with fields named `login` and `passwd`, which
/// are the same names this node's webmail handler reads. `base` is that
/// handler's root (`http://mail.yahoo.com` through the proxy, or
/// `/__retroweb__/webmail/yahoo` in the studio preview), and `flash_html` is the
/// already-rendered notice from `webmail::build_flash_banner`.
pub(crate) fn mail_login(base: &str, flash_html: &str, newer: bool) -> HttpResponse {
    let mut doc = if newer {
        Y04_MAIL_LOGIN.to_string()
    } else {
        Y99_MAIL_LOGIN.to_string()
    };
    if newer {
        // The archived external stylesheet is unavailable. Supply local,
        // IE-compatible class colors so the purple sign-in panel stays readable.
        doc = doc.replace(
            r#"<link type="text/css" rel="stylesheet" href="http://us.i1.yimg.com/us.yimg.com/i/reg/mail_style.css">"#,
            r#"<style type="text/css"><!--
.bodywhite, .bodywhite b, .bodywhite span {color:#ffffff;font-family:Arial,Helvetica,sans-serif;font-size:13px}
.bodywhite span {font-size:15px}
.bodywhite a, .bodywhite a:visited {color:#7ae8ff}
.bodyblue, .headlineblue {color:#000066;font-family:Arial,Helvetica,sans-serif;font-size:13px;line-height:17px}
.headlineblue {font-size:16px}
.buttonwhite, .buttonpurple {font-family:Arial,Helvetica,sans-serif;font-size:12px}
--></style>"#,
        );
    }
    sanitize(&mut doc, "http://login.yahoo.com/");
    let hidden = "<input type=\"hidden\" name=\"action\" value=\"login\">";
    retarget_forms(&mut doc, "login.yahoo.com/config/login", &format!("{base}/login"), hidden);
    // Everything the archived page advertised now lives on this node: signup goes
    // to the mailbox registration, help and the portal link stay in the emulated
    // sites. `rd.yahoo.com` wrappers were already unwrapped by `sanitize`.
    let portal = if base.starts_with('/') {
        "/_proxy/http://www.yahoo.com/".to_string()
    } else {
        "http://www.yahoo.com/".to_string()
    };
    for frag in [
        "billing.mail.yahoo.com",
        "mailplus.yahoo.com",
        "mailplus.mail.yahoo.com",
        "us.info.mail.yahoo.com",
    ] {
        swap_value(&mut doc, frag, &format!("{base}/signup"));
    }
    for frag in ["edit.yahoo.com/config/pass", "help.yahoo.com"] {
        swap_value(&mut doc, frag, &format!("{base}/help"));
    }
    swap_value(&mut doc, "www.yahoo.com", &portal);
    // The Sign Up button was JavaScript-only (`onClick="window.location.href=…"`,
    // which this node does not serve); it becomes a plain link.
    if let Some(rel) = ci_find(&doc, "<input name=\"signup\"") {
        if let Some(gt) = doc[rel..].find('>') {
            doc.replace_range(
                rel..rel + gt + 1,
                &format!(
                    "<a href=\"{base}/signup\"><font face=arial size=2><b>Sign Up Now</b></font></a>"
                ),
            );
        }
    }
    // The mail host is routed by `webmail`, not by the portal, so the artwork has
    // to come from the node-wide asset endpoint rather than `/assets/`.
    doc = doc.replace("/assets/", "/__retroweb__/asset/");
    if !flash_html.is_empty() {
        if let Some(rel) = ci_find(&doc, "<body") {
            if let Some(gt) = doc[rel..].find('>') {
                let ins = rel + gt + 1;
                doc.replace_range(ins..ins, flash_html);
            }
        }
    }
    HttpResponse::ok("text/html; charset=utf-8", doc.into_bytes(), "yahoo-mail-login")
        .with_header("Vary", "User-Agent")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html_retro::LinkMode;

    fn art(id: &str, title: &str, cat: &str) -> NewsArticle {
        NewsArticle {
            id: id.into(),
            title: title.into(),
            url: format!("http://example.test/{id}"),
            source_name: "Retro Test".into(),
            category: cat.into(),
            author: String::new(),
            published: String::new(),
            summary: format!("The summary of {title}."),
            body_paragraphs: vec![format!("The summary of {title}."), "More text follows.".into()],
            image_url: None,
        }
    }

    fn articles() -> Vec<NewsArticle> {
        vec![
            art("a1", "World leaders meet on the record", "World"),
            art("a2", "Markets rally after the vote", "Business"),
            art("a3", "New internet protocol ships", "Technology"),
            art("a4", "Season opens with a win", "Sports"),
            art("a5", "A guide to better sleep", "Health"),
        ]
    }

    fn weather() -> WeatherSnapshot {
        WeatherSnapshot {
            location: "Zurich".into(),
            temp_c: "7".into(),
            condition: "Cloudy".into(),
            wind_kmh: "12".into(),
            forecast: vec![("Today".into(), "9".into(), "2".into(), "Sun".into())],
        }
    }

    #[test]
    fn new_mail_login_supplies_missing_local_stylesheet() {
        let modern = String::from_utf8_lossy(&mail_login("http://mail.yahoo.com", "", true).body).into_owned();
        assert!(modern.contains(".bodywhite, .bodywhite b, .bodywhite span {color:#ffffff"));
        assert!(!modern.contains("mail_style.css"));
        assert!(modern.contains("http://mail.yahoo.com/login"));
        let classic = String::from_utf8_lossy(&mail_login("http://mail.yahoo.com", "", false).body).into_owned();
        assert!(!classic.contains(".bodywhite, .bodywhite b"));
    }

    #[test]
    fn era_follows_the_declared_windows_version() {
        assert!(yahoo_era_2004("Mozilla/4.0 (compatible; MSIE 6.0; Windows NT 5.1)"));
        assert!(yahoo_era_2004("Mozilla/5.0 (X11; Linux i686)"));
        assert!(!yahoo_era_2004("Mozilla/4.0 (compatible; MSIE 5.5; Windows 98)"));
        assert!(!yahoo_era_2004("Mozilla/4.0 (compatible; MSIE 5.0; Win32)"));
    }

    #[test]
    fn captures_are_shipped_verbatim() {
        // Provenance: the embedded assets must still be the archived documents.
        assert!(Y99_HOME.contains("<form action=http://search.yahoo.com/bin/search>"));
        assert!(Y99_HOME.contains("<input size=30 name=p>"));
        assert!(Y99_HOME.contains("main33.gif"));
        assert!(Y99_HOME.contains("Copyright &copy; 1999 Yahoo! Inc."));
        assert!(Y04_HOME.contains("m6v8b.gif"));
        assert!(Y04_HOME.contains("id=news"));
        assert!(Y99_RESULTS.contains("Yahoo! Site Matches"));
        assert!(Y04_RESULTS.contains("Web Site Matches"));
    }

    #[test]
    fn sanitize_removes_scripts_handlers_and_trackers() {
        let mut doc = Y99_HOME.to_string();
        sanitize(&mut doc, "http://www.yahoo.com/");
        assert!(!doc.contains("<script"), "scripts survived");
        assert!(!doc.contains("onclick"), "handlers survived");
        assert!(!doc.contains("/homet/?"), "click tracker survived");
        assert!(doc.contains("/assets/99_nav.gif"), "nav art not localized");
        assert!(!doc.contains("yimg.com/i/main33.gif"), "archive art URL survived");
        // Visa and Messenger promos are not this node's business.
        assert!(!doc.contains("a/vi/visa/sm.gif"));
        let mut d4 = Y04_HOME.to_string();
        sanitize(&mut d4, "http://www.yahoo.com/");
        assert!(!d4.contains("_ylh="), "tracking base path survived");
        assert!(!d4.contains("chart.yahoo.com"), "beacon survived");
        assert!(d4.contains("/assets/04_nav.gif"));
    }

    #[test]
    fn swap_value_replaces_quoted_and_unquoted_values_whole() {
        let mut doc = "<a href=http://mail.yahoo.com>x</a> <area href=\"http://mail.yahoo.com/\">".to_string();
        swap_value(&mut doc, "mail.yahoo.com", "/mail");
        assert_eq!(doc, "<a href=/mail>x</a> <area href=\"/mail\">");
    }

    #[test]
    fn swap_value_leaves_lookalikes_alone() {
        // `=` from an earlier tag must not make the whole tail one value.
        let mut doc = "<p width=10>see mail.yahoo.com in prose</p>".to_string();
        swap_value(&mut doc, "mail.yahoo.com", "/mail");
        assert_eq!(doc, "<p width=10>see mail.yahoo.com in prose</p>");
    }

    #[test]
    fn value_span_stops_at_the_tag_end() {
        let doc = "<form action=http://x.test/bin/search><input name=p>".to_string();
        let i = doc.find("x.test").unwrap();
        let (s, e) = value_span(&doc, i).unwrap();
        assert_eq!(&doc[s..e], "http://x.test/bin/search");
    }

    #[test]
    fn news_rails_take_live_headlines() {
        let arts = articles();
        let doc = build_1999(&arts, &weather(), LinkMode::ForwardProxy);
        for a in arts.iter().take(4) {
            assert!(doc.contains(&tidy(&a.title, 68)), "1999 rail lost {}", a.title);
        }
        assert!(!doc.contains("Military seizes power in Pakistan"), "dated story survived");
        assert!(doc.contains("7 Cloudy"), "live weather missing");
        let d4 = build_2004(&arts, &weather(), LinkMode::ForwardProxy);
        for a in arts.iter().take(4) {
            assert!(d4.contains(&tidy(&a.title, 62)), "2004 frame lost {}", a.title);
        }
        assert!(!d4.contains("Reagan to be honored"), "dated story survived");
    }

    #[test]
    fn search_form_posts_to_the_bin_search_endpoint() {
        let fwd = build_1999(&[], &weather(), LinkMode::ForwardProxy);
        assert!(
            fwd.contains("action=\"http://search.yahoo.com/bin/search\""),
            "proxy action wrong"
        );
        assert!(fwd.contains("<input size=30 name=p>"), "archived field name changed");
        let portal = build_1999(&[], &weather(), LinkMode::WebPortal);
        assert!(
            portal.contains("action=\"/_go\""),
            "portal action should use this node's form relay"
        );
        assert!(portal.contains("name=\"_target\" value=\"http://search.yahoo.com/bin/search\""), "hidden target missing");
        let p4 = build_2004(&[], &weather(), LinkMode::WebPortal);
        assert!(p4.contains("name=p"), "2004 field name changed");
        assert!(p4.contains("_target"), "2004 hidden target missing");
    }

    #[test]
    fn the_ie_search_band_panel_is_served_for_both_eras() {
        let proxy99 = String::from_utf8_lossy(&sidebar(LinkMode::ForwardProxy, false).body)
            .to_string();
        let proxy04 = String::from_utf8_lossy(&sidebar(LinkMode::ForwardProxy, true).body)
            .to_string();
        let portal99 = String::from_utf8_lossy(&sidebar(LinkMode::WebPortal, false).body)
            .to_string();
        let portal04 = String::from_utf8_lossy(&sidebar(LinkMode::WebPortal, true).body)
            .to_string();

        // What both bands must keep, and what must never reach a browser.
        for (era, body) in [("1999", &proxy99), ("2004", &proxy04)] {
            let low = body.to_ascii_lowercase();
            assert!(
                body.contains("SearchBar Home Page"),
                "{era}: the panel's own title was lost"
            );
            assert!(
                low.contains("name=p"),
                "{era}: the archived search field name was changed"
            );
            assert!(
                low.contains("name=o") && low.contains("name=m") && low.contains("name=a"),
                "{era}: Yahoo's hidden band parameters were dropped"
            );
            assert!(
                !body.contains("yimg.com"),
                "{era}: an archive artwork URL survived"
            );
            assert!(
                !body.contains("/homea/?") && !body.contains("/homesb/?"),
                "{era}: a band click-tracking wrapper survived"
            );
            assert!(
                !body.contains("_main"),
                "{era}: the band's `_main` frame target was left dangling"
            );
            assert!(!low.contains("<script"), "{era}: the installer script survived");
            assert!(
                !low.contains("default#homepage"),
                "{era}: the IE homepage takeover behaviour survived"
            );
            assert!(
                low.contains("action=\"http://search.yahoo.com/search\""),
                "{era}: through the proxy the band must reach the search endpoint \
                 this node answers"
            );
        }
        // Each band paints itself with its own capture's artwork.
        assert!(
            proxy99.contains("99_searchbar.gif") && proxy99.contains("width=200 height=51"),
            "1999 band logo not localised"
        );
        assert!(
            proxy04.contains("04_ylogo.gif") && proxy04.contains("04_newml.gif"),
            "2004 band artwork not localised"
        );
        assert!(
            !proxy04.contains("99_logo.gif"),
            "2004 band painted with the 1999 portal's wordmark"
        );
        // On the portal transport the same markup relays through the node, and
        // Email points at this node's mailbox rather than the real Yahoo!.
        for body in [&portal99, &portal04] {
            let low = body.to_ascii_lowercase();
            assert!(low.contains("action=\"/_go\""), "portal band form must use the relay");
            assert!(
                low.contains("name=\"_target\""),
                "portal band relay target missing"
            );
        }
        assert!(
            portal04.contains("/__retroweb__/webmail/yahoo"),
            "2004 band Email link does not reach this node's mailbox"
        );
        assert!(
            !portal99.contains("/homea/?") && !portal04.contains("/homesb/?"),
            "portal band kept a tracking wrapper"
        );
    }

    #[test]
    fn mail_links_point_at_this_nodes_mailbox() {
        // Proxy mode keeps Yahoo's own host name (the node intercepts it); portal
        // mode must not send the preview browser out to the real internet.
        let fwd = build_1999(&articles(), &weather(), LinkMode::ForwardProxy);
        assert!(fwd.contains("http://mail.yahoo.com"), "proxy mail link missing");
        let portal = build_1999(&articles(), &weather(), LinkMode::WebPortal);
        assert!(portal.contains("/__retroweb__/webmail/yahoo"), "portal mail link missing");
        assert!(!portal.contains("href=\"http://mail.yahoo.com\""), "raw host leaked into portal");
        let p4 = build_2004(&articles(), &weather(), LinkMode::WebPortal);
        assert!(p4.contains("/__retroweb__/webmail/yahoo"), "2004 Email map region not retargeted");
    }

    #[test]
    fn every_shortcut_code_resolves() {
        // Codes the two captures actually link, checked against the table.
        for (code, expect) in [
            ("ci", Shortcut::Category("Computers and Internet".into())),
            ("sf", Shortcut::Category("Computers and Internet/Software".into())),
            ("cu", Shortcut::Category("Society and Culture".into())),
            ("m1", Shortcut::Mail),
            ("wn", Shortcut::Path("/bin/top33")),
            ("wt", Shortcut::Path("/weather")),
            ("zz", Shortcut::Search),
            ("nosuchcode", Shortcut::Path("/dir")),
        ] {
            let got = shortcut_target(code).unwrap_or_else(|| panic!("{code} unresolved"));
            match (got, expect) {
                (Shortcut::Category(a), Shortcut::Category(b)) => assert_eq!(a, b, "{code}"),
                (Shortcut::Path(a), Shortcut::Path(b)) => assert_eq!(a, b, "{code}"),
                (Shortcut::Mail, Shortcut::Mail) => {}
                (Shortcut::Search, Shortcut::Search) => {}
                (got, expect) => panic!("{code}: {got:?} vs {expect:?}"),
            }
        }
    }

    #[test]
    fn urls_are_built_for_the_active_link_mode() {
        let fwd = format!("{}|{}", dir_url("Science", LinkMode::ForwardProxy), search_url("net", LinkMode::ForwardProxy));
        assert!(fwd.contains("http://www.yahoo.com/dir?cat=Science"), "{fwd}");
        assert!(fwd.contains("http://search.yahoo.com/bin/search?p=net"), "{fwd}");
        let portal = dir_url("Science", LinkMode::WebPortal);
        assert!(portal.starts_with("/_proxy/"), "{portal}");
    }

    #[test]
    fn category_matches_are_this_nodes_directory() {
        let arts = articles();
        let hits = vec![SearchHit {
            title: "The Internet Archive".into(),
            href: "https://archive.org/".into(),
            display_url: "archive.org".into(),
            snippet: "A library of the web.".into(),
            badge: "web".into(),
        }];
        let doc = results_1999("software", &hits, &arts, LinkMode::ForwardProxy);
        assert!(doc.contains("dir?cat=Computers+and+Internet%2FSoftware"), "1999 category match missing");
        assert!(doc.contains("The Internet Archive"), "1999 web result missing");
        assert!(doc.contains("Yahoo! Site Matches"), "1999 section heading lost");
        assert!(doc.contains("value=\"software\""), "query not echoed into the box");
        let d4 = results_2004("software", &hits, &arts, LinkMode::ForwardProxy);
        assert!(d4.contains("dir?cat=Computers+and+Internet%2FSoftware"), "2004 category match missing");
        assert!(d4.contains("The Internet Archive"), "2004 web result missing");
        assert!(d4.contains("Your search: <b>software</b>"), "2004 query echo wrong");
        // The archived hit count is gone from the visible pager, and the pager
        // now reports this node's own result set. `3195` still turns up inside
        // Yahoo's own tracking tokens in URLs (`TR=3195`), which is why the
        // assertion is on the rendered line rather than the whole document.
        assert!(!d4.contains("1 - 20 of 3195"), "archived result count survived");
        assert!(
            d4.contains("1 - 1 of 1"),
            "pager not rebuilt from this node's hits"
        );
    }

    #[test]
    fn pick_rails_does_not_repeat_a_story() {
        let arts = articles();
        let picked = pick_rails(&arts);
        let mut ids: Vec<&str> = picked.iter().map(|a| a.id.as_str()).collect();
        ids.sort_unstable();
        let n = ids.len();
        ids.dedup();
        assert_eq!(ids.len(), n, "rails repeated a headline: {ids:?}");
    }

    #[test]
    fn every_embedded_asset_is_routable() {
        // An asset that no route serves is a dead <img>; the map and the table
        // must cover each other exactly.
        for (frag, url) in YCHROME {
            let name = url.strip_prefix("/assets/").unwrap_or(url);
            assert!(
                YASSETS.iter().any(|(n, _)| *n == name),
                "chrome {frag} points at unserved {url}"
            );
        }
        for (name, bytes) in YASSETS {
            assert!(!bytes.is_empty(), "empty asset {name}");
        }
    }

    #[test]
    fn no_served_page_keeps_an_archive_toolbar() {
        for doc in [
            build_1999(&articles(), &weather(), LinkMode::ForwardProxy),
            build_2004(&articles(), &weather(), LinkMode::ForwardProxy),
            // The search-band panels are cut from captures on the same host, so
            // they inherit the same promise.
            String::from_utf8_lossy(&sidebar(LinkMode::ForwardProxy, false).body).to_string(),
            String::from_utf8_lossy(&sidebar(LinkMode::ForwardProxy, true).body).to_string(),
            String::from_utf8_lossy(&sidebar(LinkMode::WebPortal, true).body).to_string(),
        ] {
            assert!(!doc.contains("web.archive.org"), "archive host in served page");
            assert!(!doc.contains("wayback"), "wayback wording in served page");
        }
    }
}
