//! Wayback artifact cleaner and dual-mode URL rewriter for RetroWeb.

use url::Url;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkMode {
    ForwardProxy,
    WebPortal,
}

pub fn strip_wayback_artifacts(html: &str) -> String {
    let mut out = remove_between_ci(
        html,
        "<!-- BEGIN WAYBACK TOOLBAR INSERT -->",
        "<!-- END WAYBACK TOOLBAR INSERT -->",
    );
    out = remove_between_ci(&out, "<!-- End Wayback Rewrite JS Include -->", "<!--");
    out = unwrap_wayback_urls_in_text(&out);
    out
}

pub fn unwrap_single_wayback_url(raw: &str) -> String {
    let trimmed = raw.trim();
    for prefix in [
        "https://web.archive.org/web/",
        "http://web.archive.org/web/",
        "//web.archive.org/web/",
    ] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            if let Some((_ts_part, inner)) = rest.split_once('/') {
                if inner.starts_with("http://")
                    || inner.starts_with("https://")
                    || inner.starts_with("ftp://")
                {
                    return inner.to_string();
                }
                return format!("http://{inner}");
            }
        }
    }
    trimmed.to_string()
}

fn unwrap_wayback_urls_in_text(input: &str) -> String {
    let mut res = String::with_capacity(input.len());
    let mut idx = 0;
    let lower = input.to_ascii_lowercase();
    let needle = "web.archive.org/web/";

    while let Some(rel) = lower[idx..].find(needle) {
        let match_pos = idx + rel;
        let start = if match_pos >= 8 && &lower[match_pos - 8..match_pos] == "https://" {
            match_pos - 8
        } else if match_pos >= 7 && &lower[match_pos - 7..match_pos] == "http://" {
            match_pos - 7
        } else if match_pos >= 2 && &lower[match_pos - 2..match_pos] == "//" {
            match_pos - 2
        } else {
            res.push_str(&input[idx..match_pos + needle.len()]);
            idx = match_pos + needle.len();
            continue;
        };

        res.push_str(&input[idx..start]);
        let after_web = match_pos + needle.len();
        if let Some(slash_off) = input[after_web..].find('/') {
            let inner_start = after_web + slash_off + 1;
            let rem = &input[inner_start..];
            if rem.starts_with("http://") || rem.starts_with("https://") {
                idx = inner_start;
                continue;
            }
        }
        res.push_str(&input[start..after_web]);
        idx = after_web;
    }
    res.push_str(&input[idx..]);
    res
}

pub fn rewrite_archived_html(html: &str, base_url: &str, mode: LinkMode) -> String {
    let cleaned = strip_wayback_artifacts(html);
    let safe_text = sanitize_utf8_for_vintage(&cleaned);
    rewrite_html_attributes(&safe_text, base_url, mode)
}

pub fn sanitize_utf8_for_vintage(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{02BC}' => out.push('\''),
            '\u{201C}' | '\u{201D}' | '\u{201E}' | '\u{00AB}' | '\u{00BB}' => out.push('"'),
            '\u{2014}' => out.push_str("--"),
            '\u{2013}' | '\u{2212}' => out.push('-'),
            '\u{2026}' => out.push_str("..."),
            '\u{2022}' | '\u{00B7}' => out.push_str("&middot;"),
            '\u{2192}' => out.push_str("-&gt;"),
            '\u{2190}' => out.push_str("&lt;-"),
            '\u{2122}' => out.push_str("(TM)"),
            '\u{00A9}' => out.push_str("&copy;"),
            '\u{00AE}' => out.push_str("&reg;"),
            '\u{00A0}' => out.push(' '),
            '\u{FEFF}' | '\u{200B}' | '\u{200C}' | '\u{200D}' => {}
            c if (c as u32) <= 0xFF => out.push(c),
            c => {
                out.push_str(&format!("&#{};", c as u32));
            }
        }
    }
    out
}

pub fn rewrite_html_attributes(html: &str, base_url: &str, mode: LinkMode) -> String {
    rewrite_html_attributes_inner(html, base_url, mode, None)
}

/// Rewrite archive navigations and embedded resources to the selected virtual year port.
pub(crate) fn rewrite_year_html(html: &str, base_url: &str, mode: LinkMode, year: u16) -> String {
    rewrite_html_attributes_inner(html, base_url, mode, Some(year))
}

fn rewrite_html_attributes_inner(html: &str, base_url: &str, mode: LinkMode, year: Option<u16>) -> String {
    let base = Url::parse(base_url).ok();
    let effective_base = if mode == LinkMode::WebPortal {
        first_base_href(html).and_then(|href| base.as_ref()?.join(href).ok()).or_else(|| base.clone())
    } else { base.clone() };
    let bytes = html.as_bytes();
    let mut out = String::with_capacity(html.len() + html.len() / 8);
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b'<' {
            if html[i..].starts_with("<!--") {
                if let Some(end_rel) = html[i + 4..].find("-->") {
                    let end = i + 4 + end_rel + 3;
                    out.push_str(&html[i..end]);
                    i = end;
                    continue;
                }
            }
            if let Some(tag_end) = find_tag_end(html, i) {
                let tag_slice = &html[i..=tag_end];
                let tag_is_base = tag_slice.as_bytes().get(..5).is_some_and(|s| s.eq_ignore_ascii_case(b"<base")) && tag_slice.as_bytes().get(5).is_some_and(|b| b.is_ascii_whitespace());
                let tag_base = if tag_is_base { base.as_ref() } else { effective_base.as_ref() };
                out.push_str(&rewrite_single_tag(tag_slice, tag_base, mode, year));
                i = tag_end + 1;
                // Script and style contents are raw text, not HTML tags. Never
                // rewrite JavaScript source as though it were markup.
                let lower_tag = tag_slice.to_ascii_lowercase();
                let raw_kind = if lower_tag.starts_with("<script") { Some("script") }
                    else if lower_tag.starts_with("<style") { Some("style") } else { None };
                if let Some(kind) = raw_kind {
                    let needle = format!("</{kind}");
                    if let Some(end) = html[i..].to_ascii_lowercase().find(&needle) {
                        let text = &html[i..i+end];
                        if kind == "style" {
                            let b = effective_base.as_ref().map(Url::as_str).unwrap_or(base_url);
                            out.push_str(&rewrite_css_urls_inner(text, b, mode, year));
                        } else { out.push_str(text); }
                        i += end;
                    }
                }
                continue;
            }
        }
        let ch = html[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

fn first_base_href(html: &str) -> Option<&str> {
    let mut pos = 0;
    while let Some(rel) = html[pos..].find('<') {
        let start = pos + rel;
        if html[start..].starts_with("<!--") {
            pos = start + 4 + html[start + 4..].find("-->")? + 3;
            continue;
        }
        let end = find_tag_end(html, start)?;
        let tag = &html[start..=end];
        if tag.as_bytes().get(..5).is_some_and(|s| s.eq_ignore_ascii_case(b"<base")) && tag.as_bytes().get(5).is_some_and(|b| b.is_ascii_whitespace()) {
            let bytes = tag.as_bytes();
            let mut i = 5;
            while i < bytes.len() {
                if is_attr_boundary(bytes, i) {
                    let end_name = scan_ident(bytes, i);
                    let eq = skip_ws(bytes, end_name);
                    if tag[i..end_name].eq_ignore_ascii_case("href") && bytes.get(eq) == Some(&b'=') {
                        let val = skip_ws(bytes, eq + 1);
                        if val < bytes.len() { return Some(read_attr_value(tag, val).0); }
                    }
                    i = end_name.max(i + 1);
                } else { i += 1; }
            }
        }
        pos = end + 1;
        let lower_tag = tag.to_ascii_lowercase();
        if lower_tag.starts_with("<script") || lower_tag.starts_with("<style") {
            let kind = if lower_tag.starts_with("<script") { "script" } else { "style" };
            let needle = format!("</{kind}");
            if let Some(close) = html[pos..].to_ascii_lowercase().find(&needle) { pos += close; }
        }
    }
    None
}

pub(crate) fn find_tag_end(s: &str, start: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut quote: Option<u8> = None;
    let mut j = start + 1;
    while j < bytes.len() {
        let b = bytes[j];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'>' {
            return Some(j);
        }
        j += 1;
    }
    None
}

fn rewrite_single_tag(tag: &str, base: Option<&Url>, mode: LinkMode, year: Option<u16>) -> String {
    let lower_tag = tag.to_ascii_lowercase();
    let attrs_to_rewrite = ["href", "src", "background", "action", "lowsrc", "poster", "formaction", "cite", "longdesc", "codebase", "manifest"];
    let is_object = lower_tag.starts_with("<object ") || lower_tag.starts_with("<object>");

    let mut result = String::with_capacity(tag.len() + 32);
    let mut pos = 0;
    let bytes = tag.as_bytes();

    if lower_tag.starts_with("<meta") && lower_tag.contains("refresh") {
        return rewrite_meta_refresh(tag, base, mode, year);
    }

    while pos < bytes.len() {
        if is_attr_boundary(bytes, pos) {
            let name_end = scan_ident(bytes, pos);
            if name_end > pos {
                let attr_name = &tag[pos..name_end];
                let attr_lower = attr_name.to_ascii_lowercase();
                let mut eq_pos = skip_ws(bytes, name_end);
                if eq_pos < bytes.len() && bytes[eq_pos] == b'=' {
                    eq_pos = skip_ws(bytes, eq_pos + 1);
                    if eq_pos < bytes.len() {
                        let (val, val_end, quote_char) = read_attr_value(tag, eq_pos);
                        if attrs_to_rewrite.contains(&attr_lower.as_str()) || (is_object && attr_lower == "data") {
                            let rewritten = transform_url_for_year(val, base, mode, year);
                            let q = quote_char.unwrap_or('"');
                            result.push_str(attr_name);
                            result.push('=');
                            result.push(q);
                            result.push_str(&rewritten);
                            result.push(q);
                            pos = val_end;
                            continue;
                        } else if attr_lower == "style" && mode == LinkMode::WebPortal {
                            let b = base.map(Url::as_str).unwrap_or("");
                            let rewritten = rewrite_css_urls_inner(val, b, mode, year);
                            result.push_str(attr_name); result.push_str("=\"");
                            result.push_str(&rewritten.replace('"', "&quot;")); result.push('"');
                            pos = val_end; continue;
                        } else if attr_lower == "srcset" && mode == LinkMode::WebPortal {
                            result.push_str(attr_name); result.push_str("=\"");
                            result.push_str(&rewrite_srcset(val, base, mode, year).replace('"', "&quot;")); result.push('"');
                            pos = val_end; continue;
                        } else if attr_lower == "target" && mode == LinkMode::WebPortal {
                            if val.eq_ignore_ascii_case("_blank")
                                || val.eq_ignore_ascii_case("_top")
                            {
                                result.push_str("target=\"_self\"");
                                pos = val_end;
                                continue;
                            }
                        }
                    }
                }
            }
        }
        let ch = tag[pos..].chars().next().unwrap();
        result.push(ch);
        pos += ch.len_utf8();
    }

    result
}


// The URL token of a srcset candidate ends at whitespace; trailing commas
// delimit candidates. This preserves commas within data: URLs.
fn rewrite_srcset(input: &str, base: Option<&Url>, mode: LinkMode, year: Option<u16>) -> String {
    let mut out = String::new();
    let mut i = 0;
    let b = input.as_bytes();
    while i < b.len() {
        while i < b.len() && (b[i].is_ascii_whitespace() || b[i] == b',') { out.push(b[i] as char); i += 1; }
        let start = i;
        while i < b.len() && !b[i].is_ascii_whitespace() { i += 1; }
        let mut end = i;
        while end > start && b[end-1] == b',' { end -= 1; }
        if end > start { out.push_str(&transform_url_for_year(&input[start..end], base, mode, year)); }
        out.push_str(&input[end..i]);
        if end != i { continue; }
        let desc = i;
        while i < b.len() && b[i] != b',' { i += 1; }
        out.push_str(&input[desc..i]);
    }
    out
}

fn rewrite_meta_refresh(tag: &str, base: Option<&Url>, mode: LinkMode, year: Option<u16>) -> String {
    let lower = tag.to_ascii_lowercase();
    let Some(u_idx) = lower.find("url=") else {
        return tag.to_string();
    };
    let start = u_idx + 4;
    let rem = &tag[start..];
    let end_off = rem.find(['"', '\'', '>', ';', ' ']).unwrap_or(rem.len());
    let raw_url = &rem[..end_off];
    let new_url = transform_url_for_year(raw_url, base, mode, year);
    format!("{}{}{}", &tag[..start], new_url, &rem[end_off..])
}

pub fn transform_url_value(raw: &str, base: Option<&Url>, mode: LinkMode) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('#')
        || trimmed.starts_with("/_proxy/")
        || trimmed.starts_with("/_api/")
    {
        return trimmed.to_string();
    }

    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("javascript:")
        || lower.starts_with("mailto:")
        || lower.starts_with("data:")
        || lower.starts_with("about:")
        || lower.starts_with("telnet:")
        || lower.starts_with("gopher:")
    {
        return trimmed.to_string();
    }

    let unwrapped = unwrap_single_wayback_url(trimmed);

    let resolved = if unwrapped.starts_with("//") {
        format!("http:{unwrapped}")
    } else if unwrapped.starts_with("http://")
        || unwrapped.starts_with("https://")
        || unwrapped.starts_with("ftp://")
    {
        unwrapped
    } else if let Some(b) = base {
        b.join(&unwrapped)
            .map(|u| u.to_string())
            .unwrap_or(unwrapped)
    } else {
        unwrapped
    };

    match mode {
        LinkMode::ForwardProxy => {
            if let Some(rest) = resolved.strip_prefix("https://") {
                format!("http://{rest}")
            } else {
                resolved
            }
        }
        LinkMode::WebPortal => {
            if resolved.starts_with("http://")
                || resolved.starts_with("https://")
                || resolved.starts_with("ftp://")
            {
                let normalized = if let Some(rest) = resolved.strip_prefix("https://") {
                    format!("http://{rest}")
                } else {
                    resolved
                };
                format!("/_proxy/{normalized}")
            } else {
                resolved
            }
        }
    }
}

/// Convert only HTTP(S) destinations to the chosen year; explicit nonstandard
/// ports and non-web schemes retain their original meaning.
pub(crate) fn transform_url_for_year(raw: &str, base: Option<&Url>, mode: LinkMode, year: Option<u16>) -> String {
    let Some(year) = year else { return transform_url_value(raw, base, mode); };
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("/_proxy/") || trimmed.starts_with("/_api/") {
        return trimmed.to_string();
    }
    let lower = trimmed.to_ascii_lowercase();
    if ["javascript:", "mailto:", "data:", "about:", "telnet:", "gopher:", "ftp:"].iter().any(|prefix| lower.starts_with(prefix)) {
        return trimmed.to_string();
    }
    // A browser on the year port already resolves relative links correctly,
    // including against a page's <base href>. Avoid changing those semantics.
    if mode == LinkMode::ForwardProxy && !lower.starts_with("http://") && !lower.starts_with("https://") && !trimmed.starts_with("//") {
        return trimmed.to_string();
    }
    // Resolve references against the selected year port. transform_url_value
    // also unwraps Wayback URLs and normalizes HTTPS for vintage clients.
    let resolved = transform_url_value(trimmed, base, LinkMode::ForwardProxy);
    let Ok(mut url) = Url::parse(&resolved) else { return trimmed.to_string(); };
    // URL schemes are case-insensitive. transform_url_value normally handles
    // lowercase https, but Url also accepts legacy uppercase HTTPS links.
    if url.scheme() == "https" { let _ = url.set_scheme("http"); }
    if url.scheme() != "http" || url.host_str().is_none() || !url.username().is_empty() || url.password().is_some() {
        return trimmed.to_string();
    }
    if url.port().is_none() && url.set_port(Some(year)).is_err() { return trimmed.to_string(); }
    let dest = url.to_string();
    match mode {
        LinkMode::ForwardProxy => dest,
        LinkMode::WebPortal => format!("/_proxy/{dest}"),
    }
}

pub fn rewrite_css_urls(css: &str, base_url: &str, mode: LinkMode) -> String {
    rewrite_css_urls_inner(css, base_url, mode, None)
}

pub(crate) fn rewrite_year_css(css: &str, base_url: &str, mode: LinkMode, year: u16) -> String {
    rewrite_css_urls_inner(css, base_url, mode, Some(year))
}

fn rewrite_css_urls_inner(css: &str, base_url: &str, mode: LinkMode, year: Option<u16>) -> String {
    let base = Url::parse(base_url).ok();
    let lower = css.to_ascii_lowercase();
    let mut out = String::with_capacity(css.len());
    let mut idx = 0;

    while let Some(rel) = lower[idx..].find("url(") {
        let start = idx + rel + 4;
        out.push_str(&css[idx..start]);
        if let Some(close_rel) = css[start..].find(')') {
            let raw_inside = css[start..start + close_rel]
                .trim()
                .trim_matches(|c| c == '"' || c == '\'');
            let rewritten = transform_url_for_year(raw_inside, base.as_ref(), mode, year);
            out.push('"');
            out.push_str(&rewritten);
            out.push_str("\")");
            idx = start + close_rel + 1;
        } else {
            idx = start;
            break;
        }
    }
    out.push_str(&css[idx..]);
    rewrite_css_imports(&out, base.as_ref(), mode, year)
}

fn rewrite_css_imports(css: &str, base: Option<&Url>, mode: LinkMode, year: Option<u16>) -> String {
    let lower = css.to_ascii_lowercase();
    let mut out = String::new(); let mut i = 0;
    while let Some(rel) = lower[i..].find("@import") {
        let start = i + rel + 7;
        out.push_str(&css[i..start]);
        let p = skip_ws(css.as_bytes(), start);
        out.push_str(&css[start..p]);
        if let Some(&q @ (b'\'' | b'"')) = css.as_bytes().get(p) {
            if let Some(end) = css[p+1..].find(q as char) {
                out.push(q as char);
                out.push_str(&transform_url_for_year(&css[p+1..p+1+end], base, mode, year));
                out.push(q as char); i = p+2+end; continue;
            }
        }
        i = p;
    }
    out.push_str(&css[i..]); out
}

fn is_attr_boundary(bytes: &[u8], pos: usize) -> bool {
    pos > 0 && bytes[pos - 1].is_ascii_whitespace() && bytes[pos].is_ascii_alphabetic()
}

fn scan_ident(bytes: &[u8], mut pos: usize) -> usize {
    while pos < bytes.len()
        && (bytes[pos].is_ascii_alphanumeric() || bytes[pos] == b'-' || bytes[pos] == b'_')
    {
        pos += 1;
    }
    pos
}

fn skip_ws(bytes: &[u8], mut pos: usize) -> usize {
    while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
        pos += 1;
    }
    pos
}

fn read_attr_value(tag: &str, pos: usize) -> (&str, usize, Option<char>) {
    let bytes = tag.as_bytes();
    if bytes[pos] == b'"' || bytes[pos] == b'\'' {
        let q = bytes[pos];
        let start = pos + 1;
        let mut end = start;
        while end < bytes.len() && bytes[end] != q {
            end += 1;
        }
        let next = if end < bytes.len() { end + 1 } else { end };
        (&tag[start..end], next, Some(q as char))
    } else {
        let start = pos;
        let mut end = start;
        while end < bytes.len() && !bytes[end].is_ascii_whitespace() && bytes[end] != b'>' {
            end += 1;
        }
        (&tag[start..end], end, None)
    }
}

pub(crate) fn remove_between_ci(input: &str, open_pat: &str, close_pat: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let op = open_pat.to_ascii_lowercase();
    let cp = close_pat.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut idx = 0;

    while let Some(rel) = lower[idx..].find(&op) {
        let s = idx + rel;
        out.push_str(&input[idx..s]);
        let after = s + op.len();
        if let Some(end_rel) = lower[after..].find(&cp) {
            idx = after + end_rel + cp.len();
        } else {
            idx = input.len();
            break;
        }
    }
    out.push_str(&input[idx..]);
    out
}

/// Remove complete case-insensitive element blocks. Shared with RSS/feed cleanup.
pub(crate) fn remove_element_block_ci(input: &str, tag: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let open_prefix = format!("<{tag}");
    let close_tag = format!("</{tag}>");
    let mut out = String::with_capacity(input.len());
    let mut idx = 0;
    while let Some(rel) = lower[idx..].find(&open_prefix) {
        let start = idx + rel;
        let next = lower.as_bytes().get(start + open_prefix.len()).copied();
        if !matches!(next, Some(b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/')) {
            out.push_str(&input[idx..start + open_prefix.len()]);
            idx = start + open_prefix.len();
            continue;
        }
        out.push_str(&input[idx..start]);
        if let Some(open_end) = find_tag_end(input, start) {
            if input[start..=open_end].ends_with("/>") {
                idx = open_end + 1;
                continue;
            }
            if let Some(close_rel) = lower[open_end + 1..].find(&close_tag) {
                idx = open_end + 1 + close_rel + close_tag.len();
                continue;
            }
        }
        idx = input.len();
        break;
    }
    out.push_str(&input[idx..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portal_rewrites_base_styles_and_resources_without_touching_scripts() {
        let html = r#"<script>let example = '<base href="/wrong/">'; let x = '<img src="/not-real">';</script><base href="/assets/"><style>@import 'extra.css'; .x{background:url('../bg.gif')}</style><img src="photo.png" srcset="small.png 1x, large.png 2x" style="background:url(icon.gif)"><object data="movie.swf"></object><video poster="p.jpg"></video><form action="/search"><button formaction="next">ok</button></form>"#;
        let out = rewrite_html_attributes(html, "http://example.test/dir/page.html", LinkMode::WebPortal);
        for expected in [
            r#"<base href="/_proxy/http://example.test/assets/">"#,
            r#"src="/_proxy/http://example.test/assets/photo.png""#,
            r#"/_proxy/http://example.test/assets/small.png 1x, /_proxy/http://example.test/assets/large.png 2x"#,
            r#"@import '/_proxy/http://example.test/assets/extra.css'"#,
            r#"url("/_proxy/http://example.test/bg.gif")"#,
            r#"url(&quot;/_proxy/http://example.test/assets/icon.gif&quot;)"#,
            r#"data="/_proxy/http://example.test/assets/movie.swf""#,
            r#"poster="/_proxy/http://example.test/assets/p.jpg""#,
            r#"action="/_proxy/http://example.test/search""#,
            r#"formaction="/_proxy/http://example.test/assets/next""#,
            r#"let x = '<img src="/not-real">'"#,
        ] { assert!(out.contains(expected), "missing {expected} in {out}"); }
        let forward = rewrite_html_attributes(r#"<base href="/dir/"><img src="a.png">"#, "http://example.test/a", LinkMode::ForwardProxy);
        assert!(forward.contains(r#"src="http://example.test/a.png""#)); // pre-existing forward-proxy behavior
    }

    #[test]
    fn test_web_portal_link_rewriting() {
        let src = r#"<html><body background="/bg/tile.gif"><a href="Arts/">Arts</a><img src="https://example.com/logo.png"></body></html>"#;
        let out =
            rewrite_archived_html(src, "http://www.yahoo.com/index.html", LinkMode::WebPortal);
        assert!(out.contains(r#"background="/_proxy/http://www.yahoo.com/bg/tile.gif""#));
        assert!(out.contains(r#"href="/_proxy/http://www.yahoo.com/Arts/""#));
        assert!(out.contains(r#"src="/_proxy/http://example.com/logo.png""#));
    }
}
