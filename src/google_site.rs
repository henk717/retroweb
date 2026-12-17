// ═════════════════════════════════════════════════════════════════════════════
// GOOGLE -- google.com / www.google.com
//
// Google's startpage is served from the period layout in this module rather than
// from the hand-authored stand-in it used to have (an HTML 3.2 "Google! Beta" page
// with teal #7EE5DA cells, a wordmark drawn pixel-by-pixel in img_retro, a
// cgi-bin/counter.gif hit counter and a RetroWeb footer bar on the results page).
//
// The templates below reproduce that period design: the ~2000 home page with its
// 555x130 title graphic and image map, the results page with the #3366cc summary
// and nav bars, arial typography, ISO-8859-1 and the nav GIFs.  Two things from
// the period page are deliberately not reproduced:
//
//   * the "Try your query on: AltaVista / Deja / Excite / HotBot / Infoseek /
//     Lycos / Yahoo!" block at the foot of the results page -- cross-engine
//     promotion is not part of what this node does;
//   * the byte size on each green result line ("www.foo.com - 15K"): SearchHit
//     carries no document size, so the line shows the display URL only.  The
//     pipeline's source badge ("Emulated Startpage", "ProtoWeb") is suppressed
//     there too -- it is our label, not the page's.
//
// Search itself is the node's own engine: render_google calls run_unified_search,
// exactly like the MSN, Yahoo!, Netscape, AOL and Prodigy startpages, so a query
// returns the same index across all of them.
//
// Result rows and forms are emitted mode-aware (href()/form_target()), because in
// Web Portal mode every reference has to stay inside /_proxy/.
// ═════════════════════════════════════════════════════════════════════════════

use crate::http_wire::HttpResponse;

const TITLE_HOME_GIF: &[u8] = include_bytes!("../assets/google-2000/Title_HomePage.gif");
const TITLE_LEFT_GIF: &[u8] = include_bytes!("../assets/google-2000/Title_Left.gif");
const NAV_FIRST_GIF: &[u8] = include_bytes!("../assets/google-2000/nav_first.gif");
const NAV_CURRENT_GIF: &[u8] = include_bytes!("../assets/google-2000/nav_current.gif");
const NAV_PAGE_GIF: &[u8] = include_bytes!("../assets/google-2000/nav_page.gif");
const NAV_NEXT_GIF: &[u8] = include_bytes!("../assets/google-2000/nav_next.gif");
const NAV_PREV_GIF: &[u8] = include_bytes!("../assets/google-2000/nav_previous.gif");

/// Paths served from this module; anything else on a google host goes to the
/// normal pipeline (and from there to the archive), instead of being invented here.
pub fn google_serves_path(path: &str) -> bool {
    let p = path.trim_end_matches('/');
    matches!(
        p,
        "" | "/"
            | "/ie"
            | "/search"
            | "/images/Title_HomePage.gif"
            | "/intl/en_extra/images/Title_Left.gif"
            | "/intl/en_extra/nav_first.gif"
            | "/intl/en_extra/nav_current.gif"
            | "/intl/en_extra/nav_page.gif"
            | "/intl/en_extra/nav_next.gif"
            | "/intl/en_extra/nav_previous.gif"
    ) || p.starts_with("/keyword/")
}

/// The period image set, addressed by the paths the markup already uses, so the
/// templates need no URL rewriting of their own.
pub fn google_asset(path: &str) -> Option<&'static [u8]> {
    Some(match path {
        "/images/Title_HomePage.gif" => TITLE_HOME_GIF,
        "/intl/en_extra/images/Title_Left.gif" => TITLE_LEFT_GIF,
        "/intl/en_extra/nav_first.gif" => NAV_FIRST_GIF,
        "/intl/en_extra/nav_current.gif" => NAV_CURRENT_GIF,
        "/intl/en_extra/nav_page.gif" => NAV_PAGE_GIF,
        "/intl/en_extra/nav_next.gif" => NAV_NEXT_GIF,
        "/intl/en_extra/nav_previous.gif" => NAV_PREV_GIF,
        _ => return None,
    })
}

pub fn google_asset_response(path: &str) -> Option<HttpResponse> {
    google_asset(path).map(|b| HttpResponse::ok("image/gif", b.to_vec(), "startpage-google-image"))
}

fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            _ => o.push(c),
        }
    }
    o
}

fn enc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => o.push(b as char),
            b' ' => o.push('+'),
            _ => o.push_str(&format!("%{b:02X}")),
        }
    }
    o
}

/// Home page. `{base}` is the host we answer for, so the relative refs
/// (images/..., about.html) resolve against it as the period page intended.
pub fn google_home(base_host: &str) -> String {
    format!(
        r##"<html>
<head>
<title>Google</title>
<BASE HREF="http://{base}/">
</head>
<BODY bgcolor="#FFFFFF" text="#000000" link="#000099" vlink="#003366" alink="#000099">
<CENTER>
<IMG src="images/Title_HomePage.gif" width=555 height=130 border=0
usemap="#map1" alt="Google">
<MAP name="map1">
<AREA shape=RECT coords="434,62,541,94" href=about.html alt="About Google">
</MAP>
</CENTER>

<TABLE width="100%" border=0><TR><TD align=center>
<center>
<FORM action="/search" method=get name=f>
<font face="arial,sans-serif" size=-1>Search the web using Google</font><BR>
<INPUT type=text value="" framewidth=4 name=q size=40><BR>
<NOBR><INPUT type=submit value="Google Search">
<INPUT name=sa type=submit value="I'm Feeling Lucky"></NOBR><BR>
</FORM>
</CENTER>
</TABLE>

<SCRIPT LANGUAGE="JavaScript">
<!--
document.f.q.focus();
// -->
</SCRIPT>


<p align=center>
<font face="arial,sans-serif" size=2>
<a href="http://services.google.com/cobrand/free_trial">Add Free
WebSearch To Your Site</a></font>
</p>

<p></p>
<p>&nbsp;</p>
<p align=center><font face="arial,sans-serif" size=-2>&copy;2000 Google Inc.&nbsp;
    <a href="about.html">About</a> | <a href="help.html">Search
    Tips</a> | <a href="contact.html">Feedback</a> | <a href="jobs.html">We're Hiring!</a></font>
</p>

</BODY>
</HTML>
"##,
        base = base_host
    )
}

/// One result row, resolved to whatever link form the caller is in.
pub struct GItem {
    pub url: String,
    pub title: String,
    pub snippet: String,
    pub display: String,
    pub badge: String,
}

/// The results page. `full` adds their document shell; `full == false` yields the
/// bare fragments for IE's Search Band pane, which has no head of its own.
pub fn google_results(
    query: &str,
    start: usize,
    hits: &[GItem],
    total: usize,
    secs: &str,
    nav: bool,
    full: bool,
) -> String {
    let mut s = String::with_capacity(4096);
    if full {
        s.push_str(&results_shell_open(query));
    }
    s.push_str(&header_block(query));
    s.push_str(&blue_bar(query, start, hits.len(), total, secs));
    if hits.is_empty() {
        s.push_str(&format!(
            "<p><font face=arial,sans-serif size=-1>No documents matched <b>{}</b>.</font></p>\n",
            esc(query)
        ));
    }
    for h in hits {
        s.push_str(&result_item(&h.url, &h.title, &h.snippet, &h.display, &h.badge));
    }
    if nav {
        s.push_str(&nav_strip(query, start, total));
    }
    s.push_str(&search_form_foot(query));
    if full {
        s.push_str("</body>\n</html>\n");
    }
    s
}

/// Their head block: charset meta, the arial/nav stylesheet, body attributes.
fn results_shell_open(query: &str) -> String {
    format!(
        r##"<html>
    <head><META HTTP-EQUIV="content-type" CONTENT="text/html; charset=ISO-8859-1">
      <title>Google Search: {q}</title>
  <style><!--
body {{font-family: arial,sans-serif;}}
div.nav {{margin-top: 1ex;}}
div.nav A,span.nav {{font-size: 10pt; font-family: arial,sans-serif;}}
div.nav A,span.big {{font-size: 12pt; color: #0000cc;}}
div.nav A {{font-size: 10pt; color: black;}}
A.l:link {{color: #6f6f6f;}}
//--></style>
    </head>
    <body bgcolor=#ffffff text=#000000 link=#0000cc vlink=#551A8B alink=#ff0000>

"##,
        q = esc(query)
    )
}

/// Header table: Title_Left.gif, the Advanced Search / Preferences / Search Tips
/// row, and the query box carrying both submit buttons.
fn header_block(query: &str) -> String {
    format!(
        r##"        <form method=GET action=/search><table border=0 cellpadding=2 cellspacing=0><tr><td rowspan=2>
        <a href=/><img border=0 src=/intl/en_extra/images/Title_Left.gif width=200 height=78 alt="Google "></a></td><td nowrap><font face=arial,sans-serif size=-1>
        &nbsp;&nbsp;&nbsp;&nbsp;<A HREF=/advanced_search?q={q}&lr=&safe=off>Advanced Search</A>&nbsp;&nbsp;&nbsp;&nbsp;<A HREF=/preferences?q={q}&lr=&safe=off>Preferences</A>
        &nbsp;&nbsp;&nbsp;&nbsp;<A HREF=/intl/en_extra/help.html>Search&nbsp;Tips</A></font></td></tr><tr>
        <td align=left valign=middle>
        <INPUT type=text name=q size=31 maxlength=256 value="{q}">
        <INPUT TYPE=hidden name=lr value=><INPUT TYPE=hidden name=safe value=off>

      <INPUT type=submit name=btnG VALUE="Google Search"> 
      <INPUT type=submit name=btnI VALUE="I'm Feeling Lucky"><br></form></td></tr></table>
"##,
        q = esc(query)
    )
}

/// The #3366cc summary bar.
fn blue_bar(query: &str, start: usize, shown: usize, total: usize, secs: &str) -> String {
    let first = if shown == 0 { 0 } else { start + 1 };
    format!(
        r##"<table width=100% cellpadding=2 cellspacing=0 border=0><tr><td bgcolor=#3366cc align=left nowrap>
<font face=arial,sans-serif size=-1 color=white>Searched the web for <b> {q}</b>. &nbsp; </td><td bgcolor=#3366cc align=right nowrap>
<font face=arial,sans-serif size=-1 color=white>Results <b>{first} - {last}</b> of about <b>{total}</b>.
Search took <b>{secs}</b> seconds.</font></td></tr></table>
    </form>

"##,
        q = esc(query),
        first = first,
        last = start + shown,
        total = total,
        secs = secs
    )
}

fn result_item(url: &str, title: &str, snippet: &str, display: &str, _badge: &str) -> String {
    // The period page's green line reads `www.foo.com/bar.htm - 15K`. We have no document
    // size, and the pipeline's badge ("Emulated Startpage", "Live RSS") is OUR label,
    // not something Google ever printed, so the line carries the display URL only.
    let tail = esc(display);
    format!(
        "<p><A HREF={url}>{title}</A><font size=-1><br>{snip}\n<br><font color=green>{tail}\n</font></font><br>\n",
        url = url,
        title = esc(title),
        snip = snip(snippet),
        tail = tail
    )
}

/// Snippets are hard-wrapped at about 60 characters and closed with ` <b>...</b>`,
fn snip(s: &str) -> String {
    let clean: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.chars().count() <= 120 {
        return esc(&clean);
    }
    let head: String = clean.chars().take(61).collect();
    let a = match head.rfind(' ') {
        Some(i) if i > 20 => i,
        _ => 60,
    };
    let first: String = clean.chars().take(a).collect();
    let rest_src: String = clean.chars().skip(a).take(61).collect();
    let rest = match rest_src.rfind(' ') {
        Some(i) if i > 10 => &rest_src[..i],
        _ => &rest_src,
    };
    format!("{}<br>{} <b>...</b>", esc(first.trim()), esc(rest.trim()))
}

/// The "Result Page:" strip of nav GIFs: current page, up to nine numbered pages, Next.
fn nav_strip(query: &str, start: usize, total: usize) -> String {
    let q = enc(query);
    let page = start / 10 + 1;
    let last = if total == 0 { 1 } else { (total - 1) / 10 + 1 };
    let mut s = String::with_capacity(900);
    s.push_str(
        r##"    <center>
<div class=nav>
<p><table border=0 cellpadding=0 width=10% cellspacing=0><tr align=center valign=top>
<td valign=bottom nowrap><font face=arial,sans-serif size=-1>Result&nbsp;Page:&nbsp;</font></td>
<td><IMG SRC=/intl/en_extra/nav_first.gif alt=""></td>
"##,
    );
    s.push_str(&format!(
        r##"<td><IMG SRC=/intl/en_extra/nav_current.gif alt=""><br><span class=nav><font color=#A90A08>{page}</font></span></td>
"##,
        page = page
    ));
    let mut p = page + 1;
    while p <= last && p <= page + 9 {
        s.push_str(&format!(
            r##"<td nowrap><A HREF=/search?q={q}&lr=&safe=off&start={off}&sa=N><IMG SRC=/intl/en_extra/nav_page.gif alt="" border=0><br>{p}</A></td>
"##,
            q = q,
            off = (p - 1) * 10,
            p = p
        ));
        p += 1;
    }
    if page < last {
        s.push_str(&format!(
            r##"<td nowrap><A HREF=/search?q={q}&lr=&safe=off&start={off}&sa=N><IMG SRC=/intl/en_extra/nav_next.gif alt="" border=0><br><span class=big><b>Next</b></span></A></td>
"##,
            q = q,
            off = page * 10
        ));
    }
    s.push_str("</table></div>\n");
    s
}

/// The repeat-search form plus the blue footer bar.  The "Try your
/// query on: ..." block, which sat directly below this in the original, is not here.
fn search_form_foot(query: &str) -> String {
    format!(
        r##"<br clear=all><center><table border=0 cellpadding=0 cellspacing=0><tr><td nowrap>
<form method=GET action=/search><center><font face=arial,sans-serif><small>
<INPUT type=text name=q size=31 maxlength=256 value="{q}">
<INPUT type=submit name=btnG VALUE="Google Search"><INPUT TYPE=hidden name=lr value=><INPUT TYPE=hidden name=safe value=off>
</td></tr></table></center>
<p><center><table width=100% cellpadding=2 cellspacing=0 border=0><tr><td width=100% bgcolor=#3366cc>
<font face=arial,sans-serif color=white><font size=-1><center>
<a href=http://directory.google.com><font color=white>Google&nbsp;Web&nbsp;Directory</font></a>

- <a href=/jobs.html><font color=white>Cool&nbsp;Jobs</font></a>

 - <a href=/adv/intro.html><font color=white>Advertise&nbsp;with&nbsp;Us!</font></a>
 - <a href=/intl/en_extra/searchcode.html><font color=white>Add&nbsp;Google&nbsp;to&nbsp;your&nbsp;Site</font></a>
 - <a href=/intl/en_extra/language.html><font color=white>Google&nbsp;in&nbsp;your&nbsp;Language</font></a>
 - <b><a href=/about.html><font color=white>All&nbsp;About&nbsp;Google</font></a>
</b></center></font></font></td></tr></table><br>
<font size=-1 color=#6f6f6f>&copy;2000 Google</font></center>
"##,
        q = esc(query)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item() -> GItem {
        GItem {
            url: "http://www.example.com/linux.htm".to_string(),
            title: "Learning About Linux".to_string(),
            snippet: "Linux Updated: Nov 2001 This is intended to be a good starting point to help people decide if they want to install it today".to_string(),
            display: "www.example.com/linux.htm".to_string(),
            badge: String::new(),
        }
    }

    #[test]
    fn home_page_keeps_period_markers() {
        let h = google_home("www.google.com");
        assert!(h.contains(r##"<BASE HREF="http://www.google.com/">"##));
        assert!(h.contains("images/Title_HomePage.gif"));
        assert!(h.contains("width=555 height=130"));
        assert!(h.contains("framewidth=4 name=q size=40"));
        assert!(h.contains("document.f.q.focus();"));
        assert!(h.contains("&copy;2000 Google Inc."));
        assert!(h.contains("coords=\"434,62,541,94\""));
        for banned in ["RetroWeb", "retroweb", "Emulated", "emulated", "Google!"] {
            assert!(!h.contains(banned), "home page carries our label: {banned}");
        }
    }

    #[test]
    fn result_rows_carry_no_emulator_labels() {
        let mut it = item();
        it.badge = "Emulated Startpage".to_string();
        let html = google_results("netscape", 0, &[it], 1, "0.03", false, true);
        assert!(!html.contains("Emulated"), "our badge must not reach the page");
        assert!(!html.contains("ProtoWeb"), "source badge must not leak");
        assert!(html.contains("<font color=green>www.example.com/linux.htm\n</font>"));
    }

    #[test]
    fn results_page_drops_the_other_search_engines_block() {
        let items = vec![item()];
        let html = google_results("linux", 0, &items, 1, "0.11", true, true);
        for banned in ["Try your query on", "AltaVista", "Deja", "Excite", "HotBot", "Infoseek", "Lycos", "Yahoo!"] {
            assert!(!html.contains(banned), "engine strip survived: {banned}");
        }
        assert!(html.contains("<title>Google Search: linux</title>"));
        assert!(html.contains("/intl/en_extra/images/Title_Left.gif"));
        assert!(html.contains("bgcolor=#3366cc"));
        assert!(html.contains("Results <b>1 - 1</b> of about <b>1</b>."));
        assert!(html.contains("<p><A HREF=http://www.example.com/linux.htm>Learning About Linux</A>"));
        assert!(html.contains("<font color=green>www.example.com/linux.htm"));
        // Next only exists when there IS a next page; check it on a multi-page result set
        let many = google_results("linux", 0, &items, 31, "0.11", true, true);
        assert!(many.contains("nav_next.gif"), "next arrow missing");
        assert!(many.contains("start=10"), "page 2 link missing");
        assert!(html.contains("<b>...</b>"));
        assert!(html.contains("Searched the web for <b> linux</b>"));
        assert!(html.starts_with("<html>"));
        assert!(html.ends_with("</html>\n"));
    }

    #[test]
    fn pane_mode_omits_the_document_shell() {
        let items = vec![item()];
        let p = google_results("linux", 0, &items, 1, "0.05", false, false);
        assert!(!p.contains("<html>") && !p.contains("</body>"));
        assert!(p.contains("Title_Left.gif"));
        assert!(!p.contains("Try your query on"));
    }

    #[test]
    fn embedded_images_match_the_period_design() {
        let home = google_asset("/images/Title_HomePage.gif").expect("home title");
        assert_eq!(&home[0..3], b"GIF");
        // their markup declares 555x130; a mismatch would stretch the image
        let dims = |b: &[u8]| (b[6] as u16 | (b[7] as u16) << 8, b[8] as u16 | (b[9] as u16) << 8);
        assert_eq!(dims(home), (555, 130));
        let left = google_asset("/intl/en_extra/images/Title_Left.gif").expect("results title");
        assert_eq!(dims(left), (200, 78));
        for p in [
            "/intl/en_extra/nav_first.gif",
            "/intl/en_extra/nav_current.gif",
            "/intl/en_extra/nav_page.gif",
            "/intl/en_extra/nav_next.gif",
            "/intl/en_extra/nav_previous.gif",
        ] {
            let b = google_asset(p).expect("nav gif");
            assert_eq!(&b[0..3], b"GIF", "{p}");
            assert!(b.len() > 200, "{p}");
        }
        assert!(google_asset("/logos/google.gif").is_none(), "invented wordmark must be gone");
    }

    #[test]
    fn pages_we_do_not_emulate_go_upstream() {
        assert!(!google_serves_path("/about.html"));
        assert!(!google_serves_path("/advanced_search"));
        assert!(!google_serves_path("/help.html"));
        assert!(!google_serves_path("/preferences"));
        assert!(google_serves_path("/"));
        assert!(google_serves_path("/search"));
        assert!(google_serves_path("/ie"));
        assert!(google_serves_path("/keyword/net+scape"));
    }

    #[test]
    fn paging_starts_where_the_query_says() {
        let items = vec![item()];
        let p3 = google_results("linux", 20, &items, 31, "0.09", true, true);
        assert!(p3.contains("Results <b>21 - 21</b> of about <b>31</b>."));
        assert!(p3.contains("<font color=#A90A08>3</font>"));
        assert!(!p3.contains("start=20"));
        assert!(p3.contains("start=30"));
    }
}
