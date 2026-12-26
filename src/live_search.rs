//! Locally rendered Live Search for the Internet Explorer 8 search provider.
//! Original 2007 archived templates and assets; the results are supplied by
//! the same unified search used by MSN Search.
use std::collections::HashMap;
use std::sync::atomic::Ordering;

use super::{form_target, parse_query, run_unified_search, url_encode, SearchHit};
use crate::config::AppState;
use crate::html_retro::LinkMode;
use crate::http_wire::{html_escape, HttpResponse};

const RESULTS: &str = "http://search.live.com/results.aspx";
const ASSET_PATH: &str = "/live-search-assets/";
const ASSET_URL: &str = "http://search.live.com/live-search-assets/";
const HOME_HTML: &str = include_str!("../assets/live-search-2007/home.html");
const RESULTS_HTML: &str = include_str!("../assets/live-search-2007/results.html");
const NO_RESULTS_HTML: &str = include_str!("../assets/live-search-2007/no-results.html");

fn homepage_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("www.live.com") || host.eq_ignore_ascii_case("live.com")
}

pub(super) fn is_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("search.live.com")
        || host.eq_ignore_ascii_case("www.search.live.com")
        || host.eq_ignore_ascii_case("api.search.live.com")
        || homepage_host(host)
}

pub(super) fn serves_path(host: &str, path: &str) -> bool {
    let path = path.split('?').next().unwrap_or("/");
    let path = path.to_ascii_lowercase();
    if host.eq_ignore_ascii_case("api.search.live.com") {
        return path == "/qsmi.aspx";
    }
    if homepage_host(host) {
        return matches!(path.as_str(), "" | "/" | "/default.aspx" | "/live/search/search.xml");
    }
    is_host(host) && (path.starts_with(ASSET_PATH) || matches!(path.as_str(),
        "" | "/" | "/default.aspx" | "/results.aspx" | "/results.asp" |
        "/search" | "/search.aspx" | "/opensearch.xml" | "/favicon.ico" | "/qsmi.aspx"))
}

fn param<'a>(params: &'a HashMap<String, String>, names: &[&str]) -> &'a str {
    // Respect the priority of the canonical q parameter; IE's suggestions
    // request uses query instead. Tracking fields are not search terms.
    names.iter().find_map(|name| {
        params.get(*name).or_else(|| {
            params.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v)
        }).map(|q| q.trim())
    }).unwrap_or("")
}

pub(super) async fn route(state: &AppState, host: &str, path_and_query: &str, mode: LinkMode) -> HttpResponse {
    let (path, query) = path_and_query.split_once('?').unwrap_or((path_and_query, ""));
    let params = parse_query(query);
    let path = path.to_ascii_lowercase();
    match path.as_str() {
        "/opensearch.xml" | "/live/search/search.xml" => description(),
        _ if path.starts_with(ASSET_PATH) => archive_asset(&path[ASSET_PATH.len()..], mode),
        "/favicon.ico" => HttpResponse::ok("image/x-icon", favicon(), "live-search-icon")
            .with_header("Cache-Control", "public, max-age=86400"),
        "/qsmi.aspx" => {
            let query = param(&params, &["query", "q"]);
            // IE8 calls this as the user types. Only consult the local index:
            // never turn autocomplete into a series of live upstream queries.
            let hits = if query.chars().count() >= 2 && query.len() <= 256 {
                state.search_index.search(state, query, mode).await
            } else {
                Vec::new()
            };
            suggestions(query, &hits)
        }
        _ if serves_path(host, &path) => {
            let query = param(&params, &["q", "query"]);
            let hits = if query.is_empty() { Vec::new() } else { run_unified_search(state, query, mode).await };
            state.stats.startpage_hits.fetch_add(1, Ordering::Relaxed);
            render(query, &hits, mode)
        }
        _ => HttpResponse::retro_error(404, "Not Found", "Page not found", "This Live Search endpoint is not emulated."),
    }
}

fn description() -> HttpResponse {
    // IE8's provider expects results.aspx?q=... and qsmI.aspx?query=....
    // Scope discovery is optional: the existing built-in provider works too.
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<OpenSearchDescription xmlns="http://a9.com/-/spec/opensearch/1.1/">
  <ShortName>Live Search</ShortName>
  <Description>Search the web through RetroWeb</Description>
  <InputEncoding>UTF-8</InputEncoding>
  <Image height="16" width="16" type="image/x-icon">http://search.live.com/favicon.ico</Image>
  <Url type="text/html" template="http://search.live.com/results.aspx?q={searchTerms}&amp;Form=IE8SRC&amp;src=IE-SearchBox"/>
  <Url type="application/x-suggestions+xml" template="http://api.search.live.com/qsmI.aspx?query={searchTerms}&amp;FORM=IE8SSC"/>
</OpenSearchDescription>"#;
    HttpResponse::ok("application/opensearchdescription+xml; charset=utf-8", xml, "live-search-provider")
}

fn xml_escape(s: &str) -> String {
    // XML 1.0 does not permit arbitrary ASCII controls in text nodes.
    html_escape(&s.chars().filter(|&c| !c.is_control() || matches!(c, '\t' | '\r' | '\n')).collect::<String>())
}

fn suggestions(query: &str, hits: &[crate::search_index::Hit]) -> HttpResponse {
    let mut xml = format!(r#"<?xml version="1.0" encoding="UTF-8"?><SearchSuggestion xmlns="http://schemas.microsoft.com/Search/2008/suggestions"><Query>{}</Query><Section>"#, xml_escape(query));
    for hit in hits.iter().take(5) {
        xml.push_str(&format!("<Item><Text>{}</Text><Description>{}</Description><Url>{}</Url></Item>",
            xml_escape(&hit.title), xml_escape(&hit.snippet), xml_escape(&hit.target_url)));
    }
    xml.push_str("</Section></SearchSuggestion>");
    HttpResponse::ok("application/x-suggestions+xml; charset=utf-8", xml, "live-search-suggestions")
        .with_header("Cache-Control", "no-store")
}

// Replace template tokens in a single pass so user-entered search terms cannot
// themselves be interpreted as template directives.
fn fill_template(template: &str, values: &[(&str, &str)]) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some((before, after)) = rest.split_once("@@") {
        out.push_str(before);
        let Some((key, tail)) = after.split_once("@@") else {
            out.push_str("@@");
            out.push_str(after);
            return out;
        };
        if let Some((_, value)) = values.iter().find(|(k, _)| *k == key) {
            out.push_str(value);
        } else {
            out.push_str("@@");
            out.push_str(key);
            out.push_str("@@");
        }
        rest = tail;
    }
    out.push_str(rest);
    out
}

fn prefix(mode: LinkMode) -> &'static str {
    match mode {
        LinkMode::ForwardProxy => "",
        LinkMode::WebPortal => "/_proxy/",
    }
}

fn render(query: &str, hits: &[SearchHit], mode: LinkMode) -> HttpResponse {
    let (action, hidden) = form_target(RESULTS, mode);
    let query_html = html_escape(query);
    let encoded = url_encode(query);
    let action = html_escape(&action);
    let mut results = String::new();
    if !query.is_empty() {
        if hits.is_empty() {
            results = fill_template(NO_RESULTS_HTML, &[("PREFIX", prefix(mode)), ("QUERY", &query_html)]);
        } else {
            // The archive preserved a 2007 no-results page; use its own
            // stylesheet's result, firstResult, metaData and dispUrl selectors
            // for the new entries, rather than inventing a visual treatment.
            results.push_str(&format!("<div id=\"search_header\"><h1>Web</h1> &nbsp; {} results</div><ul>", hits.len()));
            for (i, hit) in hits.iter().enumerate() {
                results.push_str(&format!(r#"<li{}><h3><a href="{}">{}</a></h3><p>{}</p><ul class="metaData"><li class="dispUrl">{}</li></ul></li>"#,
                    if i == 0 { r#" class="firstResult""# } else { "" },
                    html_escape(&hit.href), html_escape(&hit.title), html_escape(&hit.snippet),
                    html_escape(&hit.display_url)));
            }
            results.push_str("</ul>");
        }
    }
    let html = fill_template(if query.is_empty() { HOME_HTML } else { RESULTS_HTML }, &[
        ("PREFIX", prefix(mode)), ("ACTION", &action), ("HIDDEN", &hidden),
        ("QUERY", &query_html), ("URL_QUERY", &encoded), ("RESULTS", &results),
        ("CONTENT_CLASS", if hits.is_empty() { "content_no_results" } else { "" }),
        ("AREA_CLASS", if hits.is_empty() { "results_area_no_results" } else { "results_area" }),
    ]);
    HttpResponse::ok("text/html; charset=utf-8", html, "startpage-live-search-2007")
}

fn archive_asset(name: &str, mode: LinkMode) -> HttpResponse {
    let css = match name {
        "home.css" => Some(include_str!("../assets/live-search-2007/home.css")),
        "results.css" => Some(include_str!("../assets/live-search-2007/results.css")),
        _ => None,
    };
    if let Some(css) = css {
        let css = match mode {
            LinkMode::ForwardProxy => css.to_string(),
            LinkMode::WebPortal => css.replace(ASSET_URL, &format!("/_proxy/{ASSET_URL}")),
        };
        return HttpResponse::ok("text/css; charset=utf-8", css, "live-search-archive-asset")
            .with_header("Cache-Control", "public, max-age=86400");
    }
    let (mime, bytes): (&str, &[u8]) = match name {
        "headergradientimage.gif" => ("image/gif", include_bytes!("../assets/live-search-2007/HeaderGradientImage.gif")),
        "headergradientimage.png" => ("image/png", include_bytes!("../assets/live-search-2007/HeaderGradientImage.png")),
        "sbbgl.gif" => ("image/gif", include_bytes!("../assets/live-search-2007/SbBgL.gif")),
        "sbbgr.gif" => ("image/gif", include_bytes!("../assets/live-search-2007/SbBgR.gif")),
        "srchbtn.gif" => ("image/gif", include_bytes!("../assets/live-search-2007/SrchBtn.gif")),
        "brand_prodigy.png" => ("image/png", include_bytes!("../assets/live-search-2007/brand_prodigy.png")),
        "btn_domcol_less.gif" => ("image/gif", include_bytes!("../assets/live-search-2007/btn_domcol_less.gif")),
        "btn_domcol_more.gif" => ("image/gif", include_bytes!("../assets/live-search-2007/btn_domcol_more.gif")),
        "bullet.gif" => ("image/gif", include_bytes!("../assets/live-search-2007/bullet.gif")),
        "dom_col_bkgnd.gif" => ("image/gif", include_bytes!("../assets/live-search-2007/dom_col_bkgnd.gif")),
        "ico_notify.gif" => ("image/gif", include_bytes!("../assets/live-search-2007/ico_notify.gif")),
        "ico_qna_32x32.png" => ("image/png", include_bytes!("../assets/live-search-2007/ico_qna_32x32.png")),
        "jewel.png" => ("image/png", include_bytes!("../assets/live-search-2007/jewel.png")),
        "myzoo_ninemsn.gif" => ("image/gif", include_bytes!("../assets/live-search-2007/myzoo_ninemsn.gif")),
        "passport.gif" => ("image/gif", include_bytes!("../assets/live-search-2007/passport.gif")),
        "pp.gif" => ("image/gif", include_bytes!("../assets/live-search-2007/pp.gif")),
        "prodigy_header_bg.png" => ("image/png", include_bytes!("../assets/live-search-2007/prodigy_header_bg.png")),
        "refine_bkgrnd.gif" => ("image/gif", include_bytes!("../assets/live-search-2007/refine_bkgrnd.gif")),
        "search_go.gif" => ("image/gif", include_bytes!("../assets/live-search-2007/search_go.gif")),
        "wl_jewel.gif" => ("image/gif", include_bytes!("../assets/live-search-2007/wl_jewel.gif")),
        "wlflag.ico" => ("image/x-icon", include_bytes!("../assets/live-search-2007/wlflag.ico")),
        _ => return HttpResponse::retro_error(404, "Not Found", "Page not found", "This archived asset does not exist."),
    };
    HttpResponse::ok(mime, bytes.to_vec(), "live-search-archive-asset")
        .with_header("Cache-Control", "public, max-age=86400")
}

fn favicon() -> Vec<u8> {
    include_bytes!("../assets/live-search-2007/wlflag.ico").to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::Config, http_wire::{ParsedRequest, TargetKind}, startpages::{classify_host, StartpageKind}};
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn host_scope_and_provider_urls() {
        for host in ["search.live.com", "www.search.live.com", "api.search.live.com"] {
            assert_eq!(classify_host(host), Some(StartpageKind::Msn));
        }
        assert_eq!(classify_host("www.live.com"), Some(StartpageKind::Msn));
        assert!(serves_path("www.live.com", "/"));
        assert!(!serves_path("www.live.com", "/login.aspx"));
        assert!(serves_path("search.live.com", "/results.aspx?q=hello&Form=IE8SRC"));
        assert!(serves_path("api.search.live.com", "/qsmI.aspx?query=hello"));
        assert!(!serves_path("api.search.live.com", "/webservice"));
        assert!(!serves_path("search.live.com", "/images/search"));
        let xml = String::from_utf8(description().body).unwrap();
        assert!(xml.contains("http://search.live.com/results.aspx?q={searchTerms}&amp;Form=IE8SRC"));
        assert!(xml.contains("http://api.search.live.com/qsmI.aspx?query={searchTerms}"));
        let ico = favicon();
        assert_eq!(ico.len(), 1150);
        assert_eq!(&ico[..6], &[0,0,1,0,1,0]);
    }

    #[test]
    fn search_and_suggestion_strings_are_escaped() {
        let q = "<script>&\"";
        let html = String::from_utf8(render(q, &[], LinkMode::ForwardProxy).body).unwrap();
        assert!(html.contains("&lt;script&gt;&amp;&quot;"));
        assert!(!html.contains("<script>"));
        let xml = String::from_utf8(suggestions(q, &[]).body).unwrap();
        assert!(xml.contains("<Query>&lt;script&gt;&amp;&quot;</Query>"));
    }

    #[test]
    fn archived_pages_and_stylesheets_have_only_local_embedded_assets() {
        for mode in [LinkMode::ForwardProxy, LinkMode::WebPortal] {
            for q in ["", "nothing", "@@PREFIX@@"] {
                let body = String::from_utf8(render(q, &[], mode).body).unwrap();
                assert!(!body.contains("web.archive.org"));
                assert!(!body.contains("c.live.com/c.gif"));
                assert!(!body.contains("<script"));
                assert!(body.contains(&format!("{}http://search.live.com/live-search-assets/", prefix(mode))));
                for link in body.split(ASSET_URL).skip(1) {
                    let name = link.split('"').next().unwrap();
                    assert_eq!(archive_asset(&name.to_ascii_lowercase(), mode).status, 200, "{name}");
                }
            }
            for name in ["home.css", "results.css"] {
                let css = archive_asset(name, mode);
                assert_eq!(css.status, 200);
                let css = String::from_utf8(css.body).unwrap();
                assert!(css.contains(&format!("{}{}", prefix(mode), ASSET_URL)));
                for link in css.split(ASSET_URL).skip(1) {
                    let name = link.split('"').next().unwrap();
                    let img = archive_asset(&name.to_ascii_lowercase(), mode);
                    assert_eq!(img.status, 200, "{name}");
                    assert!(!img.body.is_empty());
                }
            }
        }
        let html = String::from_utf8(render("@@PREFIX@@", &[], LinkMode::WebPortal).body).unwrap();
        assert!(html.contains("value=\"@@PREFIX@@\""));
    }

    #[tokio::test]
    async fn ie8_routes_use_the_msn_search_backend_without_live_assets() {
        let dir = std::env::temp_dir().join(format!("retroweb-live-search-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        let mut cfg = Config::default();
        cfg.data_dir = dir.to_string_lossy().into_owned();
        cfg.protoweb_search_enabled = false;
        let state = AppState::new(&cfg, reqwest::Client::new()).unwrap();
        let request = |path: &str| ParsedRequest {
            method: "GET".into(), raw_target: path.into(), version: "HTTP/1.1".into(),
            headers: [("user-agent".into(), "Mozilla/4.0 (compatible; MSIE 8.0; Windows NT 6.0)".into())].into_iter().collect(),
            body: Vec::new(), target: TargetKind::Origin { path_and_query: path.into() },
        };
        let path = "/results.aspx?q=MSN&Form=IE8SRC&src=IE-SearchBox";
        for mode in [LinkMode::ForwardProxy, LinkMode::WebPortal] {
            let req = request(path);
            let hits = run_unified_search(&state, "MSN", mode).await;
            assert!(!hits.is_empty());
            let response = crate::proxy::route_retro_http(&state, "search.live.com", path, &req, "127.0.0.1:1234", mode, None, None, None).await;
            assert_eq!(response.status, 200);
            assert_eq!(response.source_tag, "startpage-live-search-2007");
            let html = String::from_utf8(response.body).unwrap();
            assert!(html.contains("Live Search"));
            assert!(html.contains("name=\"q\""));
            assert!(html.contains("http://search.live.com/results.aspx"));
            if mode == LinkMode::WebPortal {
                assert!(html.contains("action=\"/_go\""));
                assert!(html.contains("name=\"_target\""));
            } else {
                assert!(html.contains("action=\"http://search.live.com/results.aspx\""));
            }
            for hit in hits {
                assert!(html.contains(&html_escape(&hit.href)));
                assert!(html.contains(&html_escape(&hit.title)));
                assert!(html.contains(&html_escape(&hit.snippet)));
            }
            let msn = super::super::render_msn_search_2003(&state, "/results.asp", &parse_query("q=MSN"), mode).await;
            assert!(String::from_utf8(msn.body).unwrap().contains("MSN Search"));
        }
        let path = "/qsmI.aspx?query=MSN&MARKET=en-US&FORM=IE8SSC";
        let response = crate::proxy::route_retro_http(&state, "api.search.live.com", path, &request(path), "127.0.0.1:1234", LinkMode::ForwardProxy, None, None, None).await;
        assert_eq!(response.source_tag, "live-search-suggestions");
        assert!(String::from_utf8(response.body).unwrap().contains("<Query>MSN</Query>"));
        let home = route(&state, "search.live.com", "/", LinkMode::ForwardProxy).await;
        assert!(String::from_utf8(home.body).unwrap().contains("id=\"searchLandingTitle\""));
        let _ = std::fs::remove_dir_all(dir);
    }
}
