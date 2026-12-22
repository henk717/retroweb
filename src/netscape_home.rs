//! Netscape startpage layouts adapted from original Wayback captures:
//! - `home.netscape.com` 1999 Netcenter (clients before Windows XP)
//! - `netscape.com` 2004 "Just the Net You Need" portal (XP and later)
//!
//! The archive's executable scripts, remote forms, popup/peel advertising and
//! dated news copy are deliberately not served; all live content (headlines,
//! weather, search) comes from RetroWeb's own handlers and every link stays
//! inside the node. The GIF artwork is served byte-for-byte from
//! `assets/netscape-archive/`, as captured from web.archive.org.
//!
//! Netscape never ran its own mailbox after the 1998 AOL acquisition: the
//! archived 1999 banner's WebMail region pointed at webmail.netscape.com and
//! the 2004 page's Mail button pointed at my.screenname.aol.com, so both eras
//! hand e-mail to this node's AOL NetMail, exactly as the real sites did.

use super::{
    visitor_weather, form_target, href, run_unified_search, url_encode,
    webmail_href, uses_newer_startpage, SearchHit,
};
use crate::config::AppState;
use crate::html_retro::LinkMode;
use crate::http_wire::{html_escape, HttpResponse};
use crate::rss_feeds::{ensure_feeds_fresh, get_or_fetch_article_paragraphs, NewsArticle};
use std::collections::HashMap;

// ---- archived artwork, each file verbatim from web.archive.org --------------
const NS99_BAR: &[u8] = include_bytes!("../assets/netscape-archive/99_ns_netcenter_bar.gif");
const NS98_AD: &[u8] = include_bytes!("../assets/netscape-archive/98_bonzi_ad.gif");
const NS97_ABC: &[u8] = include_bytes!("../assets/netscape-archive/97_headlines.gif");
const NS04_LOGO: &[u8] = include_bytes!("../assets/netscape-archive/04_netscape_logo.gif");
const NS04_NETCENTER: &[u8] = include_bytes!("../assets/netscape-archive/04_banner600.gif");
const NS04_NEWS: &[u8] = include_bytes!("../assets/netscape-archive/04_banner600_news.gif");
const NS03_BOX: &[u8] = include_bytes!("../assets/netscape-archive/03_netscape_news.gif");
const NS04_AD: &[u8] = include_bytes!("../assets/netscape-archive/04_newstore_ad.gif");


/// The 2004 portal, byte-verbatim from the 12 Jun 2004 Wayback capture. `home_2004`
/// serves this document with its own data substituted into the story slots.
const NS2004_HTML: &str = include_str!("../assets/netscape-archive/2004_home.html");
const NSC_CH_DOT: &[u8] = include_bytes!("../assets/netscape-archive/2004_ch_dot.gif");
const NSC_CH_PX: &[u8] = include_bytes!("../assets/netscape-archive/2004_ch_px.gif");const NSC_CH_DIV: &[u8] = include_bytes!("../assets/netscape-archive/2004_ch_div.gif");const NSC_CH_BILLBOARD: &[u8] = include_bytes!("../assets/netscape-archive/2004_ch_billboard.gif");const NSC_CH_MAIL: &[u8] = include_bytes!("../assets/netscape-archive/2004_ch_mail.gif");const NSC_CH_RADIO: &[u8] = include_bytes!("../assets/netscape-archive/2004_ch_radio.gif");const NSC_CH_MY: &[u8] = include_bytes!("../assets/netscape-archive/2004_ch_my.gif");const NSC_CH_GOOGLE: &[u8] = include_bytes!("../assets/netscape-archive/2004_ch_google.gif");const NSC_CH_YPICON: &[u8] = include_bytes!("../assets/netscape-archive/2004_ch_ypicon.gif");const NSC_CH_LOGO: &[u8] = include_bytes!("../assets/netscape-archive/2004_ch_logo.gif");/* removed */ // wayback returned an HTML stub for this one, nothing points at it
const NSC_CH_DBC1: &[u8] = include_bytes!("../assets/netscape-archive/2004_ch_dbc1.gif");const NSC_CH_OFFERS: &[u8] = include_bytes!("../assets/netscape-archive/2004_ch_offers.gif");const NSC_CH_TEA1: &[u8] = include_bytes!("../assets/netscape-archive/2004_ch_tea1.jpg");const NSC_CH_TEA2: &[u8] = include_bytes!("../assets/netscape-archive/2004_ch_tea2.jpg");const NSC_CH_TEA3: &[u8] = include_bytes!("../assets/netscape-archive/2004_ch_tea3.jpg");const NSC_CH_MNTL: &[u8] = include_bytes!("../assets/netscape-archive/2004_ch_mntl.jpg");const NSC_CH_BACK: &[u8] = include_bytes!("../assets/netscape-archive/2004_ch_back.gif");const NSC_CH_FWD: &[u8] = include_bytes!("../assets/netscape-archive/2004_ch_fwd.gif");const NSC_CH_STEP: &[u8] = include_bytes!("../assets/netscape-archive/2004_ch_step.gif");const NSC_CH_NEWTAB: &[u8] = include_bytes!("../assets/netscape-archive/2004_ch_newtab.gif");const NSC_CH_GRAD: &[u8] = include_bytes!("../assets/netscape-archive/2004_ch_grad.gif");const NSC_CH_SHADOW: &[u8] = include_bytes!("../assets/netscape-archive/2004_ch_shadow.gif");const NSC_CH_OFFER48: &[u8] = include_bytes!("../assets/netscape-archive/2004_ch_offer48.jpg");const NSC_03_ALL: &[u8] = include_bytes!("../assets/netscape-archive/2004_03_all.css");const NSC_ROTATING: &[u8] =
    include_bytes!("../assets/netscape-archive/2004_rotating_noscript.css");
/// Archived chrome this page paints with, keyed by the URL fragment the capture
/// uses, so an in-place rewrite of the document can find it. Served as
/// `/assets/<key>.<ext>`.
const NS2004_CHROME: &[(&str, &str, &[u8])] = &[
    ("__px__", "/assets/ch_px.gif", NSC_CH_PX),
    ("wpton_03/dot_d2c9ab", "/assets/ch_dot.gif", NSC_CH_DOT),
    ("wpton_03/nav2_divider", "/assets/ch_div.gif", NSC_CH_DIV),
    ("wpton_03/ns_billboard_top_2", "/assets/ch_billboard.gif", NSC_CH_BILLBOARD),
    ("wpt_tonr_03/200304101209_tb_h1_i1_1_0", "/assets/ch_mail.gif", NSC_CH_MAIL),
    ("wpt_tonr_03/200304101209_tb_h1_i1_2_0", "/assets/ch_radio.gif", NSC_CH_RADIO),
    ("wpt_tonr_03/200304101209_tb_h1_i1_3_0", "/assets/ch_my.gif", NSC_CH_MY),
    ("wpt_tonr_03/200401051609_tb_h1_i1_4_0", "/assets/ch_google.gif", NSC_CH_GOOGLE),
    ("wpt_tonr_03/200304101341_tb_h1_i1_5_0", "/assets/ch_ypicon.gif", NSC_CH_YPICON),
    ("wpt_tonr_03/200304221104_db_h1_i1_1_0", "/assets/ch_logo.gif", NSC_CH_LOGO),
    // header separator: the archived copy of this image is a 68-byte stub, so the
    // gap is painted with the capture's 1x1 transparent instead
    ("wpt_tonr_03/200306021615_db_c1_i1_2_0", "/assets/ch_px.gif", NSC_CH_PX),
    ("wpt_tonr_03/200304101209_db_c1_i1_1_0", "/assets/ch_dbc1.gif", NSC_CH_DBC1),
    ("wpt_tonr_03/bestweboffers", "/assets/ch_offers.gif", NSC_CH_OFFERS),
    ("wpt_tonr_03/200406120600_mb_hlm1_i1_1_0", "/assets/ch_tea1.jpg", NSC_CH_TEA1),
    ("wpt_tonr_03/200406120600_mb_hlm1_i1_2_0", "/assets/ch_tea2.jpg", NSC_CH_TEA2),
    ("wpt_tonr_03/200406120600_mb_hlm1_i1_3_0", "/assets/ch_tea3.jpg", NSC_CH_TEA3),
    ("wpt_tonr_03/200406120600_mntl_h1_i1_1_0", "/assets/ch_mntl.jpg", NSC_CH_MNTL),
    ("wpton_03/back_button", "/assets/ch_back.gif", NSC_CH_BACK),
    ("wpton_03/forward_button", "/assets/ch_fwd.gif", NSC_CH_FWD),
    ("wpton_03/step", "/assets/ch_step.gif", NSC_CH_STEP),
    ("wpton_03/whatsnewtab_s", "/assets/ch_newtab.gif", NSC_CH_NEWTAB),
    ("wpton_03/gradient", "/assets/ch_grad.gif", NSC_CH_GRAD),
    ("wpton_03/mantle_shadow", "/assets/ch_shadow.gif", NSC_CH_SHADOW),
    ("wp_specialoffer/20040612_48x48_smartbargains_luxurysheets", "/assets/ch_offer48.jpg", NSC_CH_OFFER48),
    ("_media/wpsite/03_all.css", "/assets/03_all.css", NSC_03_ALL),
    ("_media/wpsite/rotating.css", "/assets/rotating.css", NSC_ROTATING),
];


/// The 10 Oct 1999 Netcenter capture, used byte-for-byte as the page template.
const NS1999_HTML: &str = include_str!("../assets/netscape-archive/1999_home.html");
const NS99_PIXEL: &[u8] = include_bytes!("../assets/netscape-archive/1999_pixel.gif");

/// The 1999 page paints only two images, both under home.netscape.com/images/.  Unlike
/// the 2004 table these are complete URL fragments, because the capture mixes absolute
/// and root-relative spellings of the same file.
const NS1999_CHROME: &[(&str, &str, &[u8])] = &[
    (
        "http://home.netscape.com/images/ns_netcenter_bar.gif",
        "/assets/ns_netcenter_bar.gif",
        NS99_BAR,
    ),
    (
        "/images/ns_netcenter_bar.gif",
        "/assets/ns_netcenter_bar.gif",
        NS99_BAR,
    ),
    (
        "http://home.netscape.com/images/pixel.gif",
        "/assets/pixel.gif",
        NS99_PIXEL,
    ),
    ("/images/pixel.gif", "/assets/pixel.gif", NS99_PIXEL),
];

// ═════════════════════════════════════════════════════════════════════════════
// 2004 sub-pages -- the archived search, news and story documents
// ═════════════════════════════════════════════════════════════════════════════

/// The 2004 sub-pages, each archived as it was served: the Net Search landing at
/// channels.netscape.com/ns/search/default.jsp (1 Apr 2004 -- the page
/// search.netscape.com redirected to), a results page at
/// search.netscape.com/ns/search?query=... (25 Mar 2004), the news index at
/// cnn.netscape.cnn.com/news/default.jsp (12 Jun 2004, the same capture day as the
/// startpage) and a story page at cnn.netscape.cnn.com/news/story.jsp (23 Sep 2004).
/// Scripts, inline handlers, ad calls and Wayback's own rewriting are removed from these
/// copies; every table, class, image and word of chrome that survives is the archive's.
const NS2004_SEARCH_HOME: &str = include_str!("../assets/netscape-archive/2004_search_home.html");
const NS2004_SEARCH_RESULTS: &str = include_str!("../assets/netscape-archive/2004_search_results.html");
const NS2004_NEWS: &str = include_str!("../assets/netscape-archive/2004_news.html");
const NS2004_ARTICLE: &str = include_str!("../assets/netscape-archive/2004_article.html");

/// The images and stylesheets those four captures ask for, held under the names the
/// captures use.  The startpage keeps its own table because its entries are keyed by cdn
/// URL fragment rather than by file name.
const NSPAGE_ASSETS: &[(&str, &[u8])] = &[
    ("146_bottom.gif", include_bytes!("../assets/netscape-archive/2004a_146_bottom.gif")),
    ("146_sides.gif", include_bytes!("../assets/netscape-archive/2004a_146_sides.gif")),
    ("50.css", include_bytes!("../assets/netscape-archive/2004a_50.css")),
    ("butt_go_tan.gif", include_bytes!("../assets/netscape-archive/2004a_butt_go_tan.gif")),
    ("butt_go_wh.gif", include_bytes!("../assets/netscape-archive/2004a_butt_go_wh.gif")),
    ("butt_vote.gif", include_bytes!("../assets/netscape-archive/2004a_butt_vote.gif")),
    ("checkbox.gif", include_bytes!("../assets/netscape-archive/2004a_checkbox.gif")),
    ("dot_000000.gif", include_bytes!("../assets/netscape-archive/2004a_dot_000000.gif")),
    ("dot_D2C9AB.gif", include_bytes!("../assets/netscape-archive/2004a_dot_D2C9AB.gif")),
    ("favicon.ico", include_bytes!("../assets/netscape-archive/2004a_favicon.ico")),
    ("google.gif", include_bytes!("../assets/netscape-archive/2004a_google.gif")),
    ("google_logo.gif", include_bytes!("../assets/netscape-archive/2004a_google_logo.gif")),
    ("gr_logo_ns40.gif", include_bytes!("../assets/netscape-archive/2004a_gr_logo_ns40.gif")),
    ("gradient_146x31.gif", include_bytes!("../assets/netscape-archive/2004a_gradient_146x31.gif")),
    ("gradient_297x31.gif", include_bytes!("../assets/netscape-archive/2004a_gradient_297x31.gif")),
    ("gradient_449x31_top.gif", include_bytes!("../assets/netscape-archive/2004a_gradient_449x31_top.gif")),
    ("gradient_450x15.gif", include_bytes!("../assets/netscape-archive/2004a_gradient_450x15.gif")),
    ("header_search_index.gif", include_bytes!("../assets/netscape-archive/2004a_header_search_index.gif")),
    ("hotsearches.gif", include_bytes!("../assets/netscape-archive/2004a_hotsearches.gif")),
    ("i_aim2.gif", include_bytes!("../assets/netscape-archive/2004a_i_aim2.gif")),
    ("i_mail2.gif", include_bytes!("../assets/netscape-archive/2004a_i_mail2.gif")),
    ("i_maps2.gif", include_bytes!("../assets/netscape-archive/2004a_i_maps2.gif")),
    ("i_shop2.gif", include_bytes!("../assets/netscape-archive/2004a_i_shop2.gif")),
    ("i_stylesheet_ns.css", include_bytes!("../assets/netscape-archive/2004a_i_stylesheet_ns.css")),
    ("i_travel2.gif", include_bytes!("../assets/netscape-archive/2004a_i_travel2.gif")),
    ("i_x.gif", include_bytes!("../assets/netscape-archive/2004a_i_x.gif")),
    ("i_yellowpages2.gif", include_bytes!("../assets/netscape-archive/2004a_i_yellowpages2.gif")),
    ("icon_1.gif", include_bytes!("../assets/netscape-archive/2004a_icon_1.gif")),
    ("icon_2.gif", include_bytes!("../assets/netscape-archive/2004a_icon_2.gif")),
    ("icon_3.gif", include_bytes!("../assets/netscape-archive/2004a_icon_3.gif")),
    ("icon_4.gif", include_bytes!("../assets/netscape-archive/2004a_icon_4.gif")),
    ("icon_5.gif", include_bytes!("../assets/netscape-archive/2004a_icon_5.gif")),
    ("icon_bag.gif", include_bytes!("../assets/netscape-archive/2004a_icon_bag.gif")),
    ("icon_bottom.gif", include_bytes!("../assets/netscape-archive/2004a_icon_bottom.gif")),
    ("icon_mag.gif", include_bytes!("../assets/netscape-archive/2004a_icon_mag.gif")),
    ("icon_middle.gif", include_bytes!("../assets/netscape-archive/2004a_icon_middle.gif")),
    ("icon_ns72.gif", include_bytes!("../assets/netscape-archive/2004a_icon_ns72.gif")),
    ("icon_top.gif", include_bytes!("../assets/netscape-archive/2004a_icon_top.gif")),
    ("logo_cnn_sm.gif", include_bytes!("../assets/netscape-archive/2004a_logo_cnn_sm.gif")),
    ("logo_ns40.gif", include_bytes!("../assets/netscape-archive/2004a_logo_ns40.gif")),
    ("moresearches.gif", include_bytes!("../assets/netscape-archive/2004a_moresearches.gif")),
    ("ns_dot_D2C9AB.gif", include_bytes!("../assets/netscape-archive/2004a_ns_dot_D2C9AB.gif")),
    ("ns_favicon.ico", include_bytes!("../assets/netscape-archive/2004a_ns_favicon.ico")),
    ("ns_logo.gif", include_bytes!("../assets/netscape-archive/2004a_ns_logo.gif")),
    ("pic_icon.gif", include_bytes!("../assets/netscape-archive/2004a_pic_icon.gif")),
    ("search.css", include_bytes!("../assets/netscape-archive/2004a_search.css")),
    ("search_text.gif", include_bytes!("../assets/netscape-archive/2004a_search_text.gif")),
    ("sm_cursor.gif", include_bytes!("../assets/netscape-archive/2004a_sm_cursor.gif")),
    ("sm_video.gif", include_bytes!("../assets/netscape-archive/2004a_sm_video.gif")),
    ("spacer.gif", include_bytes!("../assets/netscape-archive/2004a_spacer.gif")),
    ("stylesheet_ns.css", include_bytes!("../assets/netscape-archive/2004a_stylesheet_ns.css")),
    ("tb_toolbar.gif", include_bytes!("../assets/netscape-archive/2004a_tb_toolbar.gif")),
    ("title_newsCNN.gif", include_bytes!("../assets/netscape-archive/2004a_title_newsCNN.gif")),
    ("title_search.gif", include_bytes!("../assets/netscape-archive/2004a_title_search.gif")),
    ("today_in_pics.gif", include_bytes!("../assets/netscape-archive/2004a_today_in_pics.gif")),
    ("x.gif", include_bytes!("../assets/netscape-archive/2004a_x.gif")),
];

/// Content type for a page asset, by extension.
fn page_asset_kind(name: &str) -> &'static str {
    if name.ends_with(".css") {
        "text/css; charset=utf-8"
    } else if name.ends_with(".jpg") || name.ends_with(".jpeg") {
        "image/jpeg"
    } else if name.ends_with(".ico") {
        "image/x-icon"
    } else {
        "image/gif"
    }
}

/// Put the visitor's own term where the archived results page carried the term it was
/// built for: percent-encoded inside URLs, escaped in visible text.
fn subst_capture_term(doc: &mut String, term: &str, encoded: &str, escaped: &str) {
    for key in ["query=", "userQuery=", "text="] {
        let from = format!("{}{}", key, term);
        let to = format!("{}{}", key, encoded);
        while let Some(i) = doc.find(&from) {
            doc.replace_range(i..i + from.len(), &to);
        }
    }
    while let Some(i) = doc.find(term) {
        doc.replace_range(i..i + term.len(), escaped);
    }
}

/// Bold the matched term inside an already-escaped string, which is what the archived
/// results page did with the words it had hit on.
fn mark_term(text: &str, term: &str) -> String {
    let needle = term.trim();
    if needle.chars().count() < 3 {
        return text.to_string();
    }
    let low = text.to_ascii_lowercase();
    let want = needle.to_ascii_lowercase();
    let mut out = String::new();
    let mut pos = 0usize;
    while let Some(rel) = low[pos..].find(&want) {
        let i = pos + rel;
        out.push_str(&text[pos..i]);
        out.push_str("<b>");
        out.push_str(&text[i..i + want.len()]);
        out.push_str("</b>");
        pos = i + want.len();
    }
    out.push_str(&text[pos..]);
    out
}

/// The channel nav and the servlets the node does not run.  The nav rows are the capture's
/// own; only their targets move to this node's news categories.
fn retarget_2004_nav(doc: &mut String, mode: LinkMode) {
    for (marker, cat) in [
        ("sumhourly.jsp", ""),
        ("us.jsp", "U.S."),
        ("world.jsp", "World"),
        ("health.jsp", "Health"),
        ("science.jsp", "Sci-Tech"),
        ("entertainment.jsp", "Entertainment"),
        ("election2004.jsp", "Politics"),
        ("more.jsp", ""),
    ] {
        swap_href(doc, marker, &news_url(cat, mode));
    }
    swap_href(doc, "photosearch.jsp", &search_home(mode));
    swap_href(doc, "formsubmit.jsp", &news_url("", mode));
    swap_href(doc, "bigpic.jsp", &news_url("", mode));
    let home = portal_home(mode);
    swap_href(doc, "href=\"default.jsp\"", &home);
}

/// 2004 Net Search.  No query gets the archived landing page; a query gets the archived
/// results page with this node's matches placed in its rows.
fn search_page_2004(q: &str, hits: &[SearchHit], mode: LinkMode) -> HttpResponse {
    let mut doc = if q.is_empty() {
        NS2004_SEARCH_HOME.to_string()
    } else {
        NS2004_SEARCH_RESULTS.to_string()
    };
    // The archived form already posts to search.netscape.com/ns/search with a field named
    // `query`, which is what this node reads, so nothing about the box itself changes.
    let search = search_home(mode);
    let ftp = software_ftp(mode);
    swap_href(&mut doc, "/ns/image", &search);
    swap_href(&mut doc, "hotsearch.jsp", &search);
    swap_href(&mut doc, "install.jsp", &ftp);
    swap_href(&mut doc, "browse?source=", &search);
    swap_href(&mut doc, "href=\"default.jsp\"", &search);
    swap_href(&mut doc, "search_tips.html", &search);
    if !q.is_empty() {
        fill_2004_results(&mut doc, q, hits, mode);
    }
    HttpResponse::ok(
        "text/html; charset=utf-8",
        doc.into_bytes(),
        "startpage-netscape-search",
    )
    .with_header("Vary", "User-Agent")
}

/// Place this node's matches into the archived results document, reusing its row markup.
/// The sponsored block and the banner column addressed ad networks, so they are removed
/// rather than filled: the page keeps its shape and loses the paid listings.
fn fill_2004_results(doc: &mut String, q: &str, hits: &[SearchHit], mode: LinkMode) {
    cut_blocks(doc, "<div id=right>", "</div>");
    cut_blocks(
        doc,
        "<div class=slpad><span class=\"resultHead\">Sponsored Links",
        "</ul>",
    );
    if let Some(start) = ci_find(doc, "<ol start=") {
        if let Some(rel) = doc[start..].find("</ol>") {
            let mut rows = String::new();
            for hit in hits.iter().take(10) {
                rows.push_str(&format!(
                    "<li><a href=\"{u}\" class=size2>{t}</a> <br><div class=size2>{s}</div><span class=url>{d}</span></li>\n<div class=spacer></div>\n",
                    u = html_escape(&hit.href),
                    t = mark_term(&html_escape(&hit.title), q),
                    s = mark_term(&html_escape(&hit.snippet), q),
                    d = html_escape(&hit.display_url)
                ));
            }
            if rows.is_empty() {
                rows.push_str(&format!(
                    "<li><span class=size2>The Netscape index had no documents matching <b>{t}</b>.  Check the spelling, or start from the <a href=\"{s}\">Search Home</a>.</span></li>\n",
                    t = mark_term(&html_escape(q), q),
                    s = search_home(mode)
                ));
            }
            doc.replace_range(start..start + rel + 5, &format!("<ol start=\"1\" class=size2>\n{rows}</ol>", rows = rows));
        }
    }
    // The archived pager linked to a result-set the node does not hold: one page, and the
    // match count in the capture's own heading style.
    cut_blocks(doc, "<div class=\"backnext\">", "</div>");
    if let Some(rel) = ci_find(doc, "</ol>") {
        let at = rel + 5;
        doc.replace_range(
            at..at,
            &format!(
                "\n<div class=\"backnext\">\n<b>Page: 1</b> &nbsp; <span class=size1>{n} matches in the Netscape index</span>\n</div>\n",
                n = hits.len()
            ),
        );
    }
    sub_in(
        doc,
        "<title>Netscape Search: Results for \"Astigmatism\"</title>",
        &format!("<title>Netscape Search: Results for \"{}\"</title>", html_escape(q)),
    );
    subst_capture_term(doc, "Astigmatism", &url_encode(q), &html_escape(q));
}

/// 2004 Netcenter News: the archived channel index, with its headline rows carrying this
/// node's stories.
fn news_page_2004(articles: &[NewsArticle], mode: LinkMode) -> HttpResponse {
    let mut doc = NS2004_NEWS.to_string();
    retarget_2004_nav(&mut doc, mode);
    let pool: Vec<&NewsArticle> = articles.iter().take(40).collect();
    for (marker, window, a, b, min) in [
        ("<div class=header>Breaking News</div>", 4200, 0, 6, 8),
        ("<div class=header>Headlines</div>", 7000, 6, 20, 6),
        ("<div class=header>Latest Interactives</div>", 2600, 20, 26, 5),
        ("<div class=header>Favorite Features</div>", 3200, 26, 34, 5),
    ] {
        let lo = a.min(pool.len());
        let hi = b.min(pool.len());
        if lo < hi {
            fill_region(&mut doc, marker, window, &pool[lo..hi], mode, false, min);
        }
    }
    HttpResponse::ok(
        "text/html; charset=utf-8",
        doc.into_bytes(),
        "startpage-netscape-news",
    )
    .with_header("Vary", "User-Agent")
}

/// 2004 Netcenter story page: the archived `story.jsp` document, with the headline,
/// picture, body and copyright line replaced by this node's article, and the side rails
/// filled from the same feeds.
fn article_page_2004(
    art: &NewsArticle,
    paragraphs: &[String],
    articles: &[NewsArticle],
    mode: LinkMode,
) -> HttpResponse {
    let mut doc = NS2004_ARTICLE.to_string();
    retarget_2004_nav(&mut doc, mode);
    let url = art_url(&art.id, mode);
    let photo = if art.image_url.is_some() {
        format!(
            "<a href=\"{u}\"><img align=left src=\"{i}\" border=0 hspace=0 vspace=4></a>\n",
            u = url,
            i = story_image(&art.id, mode)
        )
    } else {
        String::new()
    };
    let mut story = format!(
        "{photo}<div class=ffcopy><div class=Atitleb>\n<b>{title}</b></div></font><br>\n</div></div><br>\n",
        photo = photo,
        title = html_escape(&art.title)
    );
    let mut paras: Vec<String> = paragraphs.iter().cloned().collect();
    if paras.is_empty() {
        paras.push(art.summary.clone());
    }
    for (i, p) in paras.iter().take(18).enumerate() {
        let text = html_escape(p.trim());
        if i == 0 {
            story.push_str(&format!(
                "<b>\n<span style=font-size:12px;> {text} </span><br><br>\n</b>\n",
                text = text
            ));
        } else if i % 3 == 0 {
            story.push_str(&format!(
                "<div class=Anorm>\n<span style=font-size:12px;> {text} </span><br><br>\n</div>\n",
                text = text
            ));
        } else {
            story.push_str(&format!(
                "<span style=font-size:12px;> {text} </span><br><br>\n",
                text = text
            ));
        }
    }
    story.push_str(&format!(
        "<div class=Anorm>\n<span style=font-size:12px;>\n<br><font size=1>{date}</font>\n</span><br><br>\n</div>\n",
        date = html_escape(&dateline_2004(&art.published))
    ));
    // Anchored on the story container, not on the bigpic.jsp link: retarget_2004_nav has
    // already rewritten that href by the time this runs.  The photo anchor is the last <a>
    // before <div class=ffcopy>, and the region ends where the capture's copyright row
    // begins, so the archived story text, its dateline and its wire photo all go together.
    let region = (|| -> Option<(usize, usize)> {
        let fc = ci_find(doc.as_str(), "<div class=ffcopy>")?;
        let head = doc[..fc].rfind("<a href=").filter(|k| fc - *k <= 400)?;
        let tail = ci_find(&doc[head..], "<span class=readmore>").map(|k| head + k)?;
        Some((head, tail))
    })();
    if let Some(k) = ci_find(doc.as_str(), "<!--NS2004-STORY-->") {
        doc.replace_range(k..k + "<!--NS2004-STORY-->".len(), &story);
    } else if let Some((start, stop)) = region {
        // an unstripped template: still replace the archived story in place
        doc.replace_range(start..stop, &story);
    }
    // the capture's credit row named its wire service; that name is no longer in the
    // template at all, it is written into the slot from this story's own source
    let src = art.source_name.trim();
    let credit = if src.is_empty() { "Netscape Network" } else { src };
    let mark = "<!--NS2004-SOURCE-->";
    let mut guard = 0;
    while guard < 4 {
        guard += 1;
        // the capture names its wire service twice in that row, so fill them all
        let Some(k) = doc.find(mark) else { break };
        doc.replace_range(k..k + mark.len(), &html_escape(credit));
    }
    let pool: Vec<&NewsArticle> = articles.iter().take(24).collect();
    for (marker, window, a, b) in [
        ("<div class=header>Top News Stories</div>", 3200, 0, 6),
        ("<div class=header>Headlines</div>", 5200, 6, 18),
    ] {
        let lo = a.min(pool.len());
        let hi = b.min(pool.len());
        if lo < hi {
            fill_region(&mut doc, marker, window, &pool[lo..hi], mode, false, 6);
        }
    }
    HttpResponse::ok(
        "text/html; charset=utf-8",
        doc.into_bytes(),
        "startpage-netscape-article",
    )
    .with_header("Vary", "User-Agent")
}

/// Trim to `n` characters the way a 2004 headline would be trimmed: never mid-word,
/// and never leaving a stranded punctuation fragment (a clipped clause used to end in a
/// bare ";", which reads as a broken page rather than as an ellipsis).
fn tidy(text: &str, n: usize) -> String {
    let t = text.trim();
    if t.chars().count() <= n {
        return t.to_string();
    }
    let cut: String = t.chars().take(n).collect();
    let mut out = match cut.rfind(' ') {
        Some(k) if k > n / 2 => cut[..k].to_string(),
        _ => cut,
    };
    while out.ends_with([' ', ',', ';', ':', '-', '.', '"', '\'', '&']) {
        out.pop();
    }
    out
}

/// The capture closes a story with `<font size=1>09/19/04 08:56</font>`.  This node's feed
/// dates arrive as RFC-822 ("Mon, 14 Dec 2026") or plain ISO ("2026-12-14"), so render
/// whichever shape shows up in the archived MM/DD/YY style.
/// Characters of headline the 2004 top-story slot holds on one line; with the
/// three-dot ellipsis this stays inside the 41 the capture itself used.
const HEADLINE_FIT_2004: usize = 36;

/// Trim a headline to the width a 2004 top-story slot can hold, breaking at a word.
/// Portals of the era ran truncated tickers; a wrapped-and-overlapping one did not.
fn fit_headline_2004(title: &str, max: usize) -> String {
    let t = title.trim();
    if t.chars().count() <= max {
        return t.to_string();
    }
    let cut: String = t.chars().take(max).collect();
    let body = match cut.rfind(' ') {
        Some(i) if i > max / 2 => &cut[..i],
        _ => &cut,
    };
    format!("{}...", body.trim_end())
}

fn dateline_2004(published: &str) -> String {
    let p = published.trim();
    let b = p.as_bytes();
    if b.len() >= 10 && b[..10].iter().all(u8::is_ascii) && b[4] == b'-' && b[7] == b'-' {
        return format!("{}/{}/{}", &p[5..7], &p[8..10], &p[2..4]);
    }
    let months = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    for (i, name) in months.iter().enumerate() {
        if p.contains(name) {
            let day = p.split_whitespace().nth(1).unwrap_or("01");
            let year = p.split_whitespace().last().unwrap_or("");
            let yy: String = year
                .chars()
                .skip(year.chars().count().saturating_sub(2))
                .collect();
            return format!("{:02}/{}/{}", i + 1, day, yy);
        }
    }
    p.to_string()
}

/// The rotator's arrows and its 1-2-3 pager were placed and driven by the same timer script
/// that cycled the panels; with scripts gone they overlapped the blurb.  They are removed,
/// and the surviving panel is made one coherent story: picture, headline and blurb all
/// belong to the same article, with the article's own picture where there is one.
fn fix_rotator(doc: &mut String, teasers: &[&NewsArticle], mode: LinkMode) {
    let mut pos = 0usize;
    let mut guard = 0;
    while guard < 12 {
        guard += 1;
        let Some(rel) = ci_find(&doc[pos..], "<div class=controls>") else { break };
        let start = pos + rel;
        let tclose = match ci_find(&doc[start..], "</table>") {
            Some(k) => start + k + "</table>".len(),
            None => break,
        };
        let dclose = match ci_find(&doc[tclose..], "</div>") {
            Some(k) => tclose + k + "</div>".len(),
            None => break,
        };
        doc.replace_range(start..dclose, "");
        pos = start;
    }
    // The live panel always led with a picture, so pick the first story that has one and
    // fall back to the top story only when the whole module is text.
    let lead = teasers
        .iter()
        .copied()
        .find(|a| a.image_url.is_some())
        .or_else(|| teasers.first().copied());
    let Some(art) = lead else { return };
    let Some(start) = ci_find(doc, "<div id=main1") else { return };
    let stop = ci_find(&doc[start..], "<div id=main2")
        .map(|k| start + k)
        .unwrap_or(doc.len());
    let url = art_url(&art.id, mode);
    let mut win = doc[start..stop].to_string();
    // The archived teaser belongs to a story this node does not have.  Swap in the
    // article's own picture; with no picture to show, drop the <img> rather than leave
    // somebody else's photo above a live headline.
    if let Some(rel) = win.find("/assets/ch_tea1.jpg") {
        let img_start = win[..rel].rfind("<img").unwrap_or(rel);
        let img_end = match win[img_start..].find('>') {
            Some(k) => img_start + k + 1,
            None => win.len(),
        };
        let repl = if art.image_url.is_some() {
            format!(
                "<img src=\"{}\" alt=\"{}\" border=0>",
                story_image(&art.id, mode),
                html_escape(&tidy(&art.title, 60))
            )
        } else {
            String::new()
        };
        win.replace_range(img_start..img_end, &repl);
    }
    // the headline row was written from the top teaser, which need not be the story this
    // panel now carries; rewrite it so picture, headline and blurb agree
    if let Some(i) = win.find("<div class=listhead>") {
        let open = i + "<div class=listhead>".len();
        let close = match win[open..].find("</div>") {
            Some(k) => open + k,
            None => win.len(),
        };
        win.replace_range(
            open..close,
            &format!(
                "<a href=\"{u}\">{t}</a>",
                u = url,
                t = html_escape(&tidy(&art.title, 72))
            ),
        );
    }
    // the picture's own anchor is the first href in the panel
    if let Some(i) = win.find("href=\"") {
        let open = i + "href=\"".len();
        if let Some(close) = win[open..].find('"') {
            win.replace_range(open..open + close, &url);
        }
    }
    // the blurb row carries the lead story's own summary, not a second headline
    let summary = art.summary.trim();
    let mut blurb = tidy(summary, 117);
    if blurb.chars().count() < summary.chars().count() {
        blurb.push_str("...");
    }
    if blurb.is_empty() {
        blurb = art.category.clone();
    }
    if let Some(i) = win.find("<div class=btext>") {
        let open = i + "<div class=btext>".len();
        let end = match win[open..].find("</div>") {
            Some(k) => open + k,
            None => win.len(),
        };
        win.replace_range(
            open..end,
            &format!("<a href=\"{u}\">{b}</a>", u = url, b = html_escape(&blurb)),
        );
    }
    doc.replace_range(start..stop, &win);
}

/// Serve the 1999 chrome.  Deliberately separate from localize(): the 2004 helper also
/// carries the cdn.netscape.com spacer and empty-ad-slot rules, and running those
/// against the 1999 document would rewrite nothing while putting the working 2004 path
/// at risk.
fn localize_1999(doc: &mut String) {
    for (frag, url, _) in NS1999_CHROME {
        while let Some(i) = doc.find(frag) {
            doc.replace_range(i..i + frag.len(), url);
        }
    }
}

/// The 1999 capture routes outbound clicks through
/// info.netscape.com/fwd/<slot>/<destination>.  Unwrap it so the browser sees the
/// archived destination itself, which the router intercepts.
fn unwrap_fwd(doc: &mut String) {
    let mut guard = 0;
    while guard < 700 {
        guard += 1;
        let low = doc.to_ascii_lowercase();
        let Some(rel) = low.find("info.netscape.com/fwd/") else { break };
        let start = match low[..rel].rfind("http") {
            Some(x) => x,
            None => break,
        };
        let rest = &doc[rel..];
        let stop = rest
            .find(|c: char| c == '"' || c == '\'' || c == '>' || c.is_whitespace())
            .unwrap_or(rest.len());
        let full = doc[start..rel + stop].to_string();
        let after_fwd = rel - start + "info.netscape.com/fwd/".len();
        if after_fwd >= full.len() {
            break;
        }
        let dest = match full[after_fwd..].find('/') {
            Some(k) => full[after_fwd + k + 1..].to_string(),
            None => break,
        };
        if !dest.to_ascii_lowercase().starts_with("http") {
            break;
        }
        doc.replace_range(start..start + full.len(), &dest);
    }
}

/// Replace one literal if it is present.
fn sub_in(doc: &mut String, from: &str, to: &str) {
    if doc.contains(from) {
        *doc = doc.replace(from, to);
    }
}

/// Rewrite the single anchor that belongs to a 1999 slot, whatever its inner markup:
/// the archived rows wrap the channel name in <B> inside the anchor, so the label is
/// replaced whole and the href is pointed at this node's article.  `forward` picks the
/// anchor after `marker` (the HD=n:START rows) or the one whose href contains it
/// (the hom10flh<n> slot codes).
fn fill_anchor(
    doc: &mut String,
    marker: &str,
    art: Option<&NewsArticle>,
    mode: LinkMode,
    forward: bool,
) {
    let Some(art) = art else { return };
    let Some(i) = ci_find(doc, marker) else { return };
    let low = doc.to_ascii_lowercase();
    let from = i + marker.len();
    let a = if forward {
        match low[from..].find("<a ") {
            Some(k) => from + k,
            None => return,
        }
    } else {
        match low[..i].rfind("<a ") {
            Some(k) => k,
            None => return,
        }
    };
    let gt = match low[a..].find('>') {
        Some(k) => a + k,
        None => return,
    };
    let close = match low[gt..].find("</a>") {
        Some(k) => gt + k,
        None => return,
    };
    let mut label = tidy(&art.title, 72);
    if label.chars().count() < art.title.trim().chars().count() {
        label.push_str("...");
    }
    let rebuilt = format!(
        "<a href=\"{}\">{}</a>",
        art_url(&art.id, mode),
        html_escape(&label)
    );
    doc.replace_range(a..close + 4, &rebuilt);
}

/// One article per rail row, no repeats.  `module_stories` only applies its offset when
/// the keyword filter comes up short, so asking each slot for a single story handed the
/// same lead item to every row of the rail.  Seed the list topically, pad it from the
/// whole feed, and let each slot take its own entry.
fn pick_rails<'a>(articles: &'a [NewsArticle]) -> Vec<&'a NewsArticle> {
    let mut out: Vec<&'a NewsArticle> = Vec::new();
    for keys in [
        &["news", "world", "politic"][..],
        &["business", "money", "econom"][..],
        &["tech", "comput", "internet", "web"][..],
        &["sport", "nfl", "nba", "mlb"][..],
        &["life", "health", "style", "food"][..],
        &[][..],
    ] {
        let before = out.len();
        for a in module_stories(articles, keys, 8, before) {
            if !out.iter().any(|p| p.id == a.id) {
                out.push(a);
            }
            // Cap each group so one feed cannot fill the whole page.
            if out.len() - before >= 3 || out.len() >= 8 {
                break;
            }
        }
        if out.len() >= 8 {
            return out;
        }
    }
    out
}

/// Fill live content into the slots the capture left for it, keyed by its own comment
/// markers (<!-- DATE:START -->, <!-- HD=1..4:START -->) and by the per-row fwd slot
/// codes hom10flh1..4 that identify the "Today's Highlights" items.
fn fill_1999_slots(doc: &mut String, articles: &[NewsArticle], mode: LinkMode) {
    if let Some(start) = ci_find(doc, "<!-- DATE:START -->") {
        if let Some(rel) = doc[start..].find("<!-- DATE:END") {
            let open = start + "<!-- DATE:START -->".len();
            doc.replace_range(open..start + rel, &ns_today());
        }
    }
    let rails = pick_rails(articles);
    // "The World Today": the capture leaves its own slot markers here, and the story
    // anchor follows the marker.
    for (i, slot) in [
        "<!-- HD=1:START -->",
        "<!-- HD=2:START -->",
        "<!-- HD=3:START -->",
        "<!-- HD=4:START -->",
    ]
    .iter()
    .enumerate()
    {
        fill_anchor(doc, slot, rails.get(i).copied(), mode, true);
    }
    // "Today's Highlights": the rows are identified by the slot codes in their hrefs,
    // and the anchor contains them.
    for (i, slot) in ["hom10flh1", "hom10flh2", "hom10flh3", "hom10flh4"]
        .iter()
        .enumerate()
    {
        fill_anchor(doc, slot, rails.get(4 + i).copied(), mode, false);
    }
}

/// The 1999 page's service links.  Search and the ZIP box are pointed back at this node
/// so both forms do something; WebMail uses the AOL webmail this node serves; the AIM
/// and banner-map targets are AOL properties.
fn retarget_1999(doc: &mut String, mode: LinkMode) {
    let search = href("http://search.netscape.com/ns/search", mode);
    swap_href(doc, "home_search2.cgi", &search);
    let mail = webmail_href("aol", "http://www.aol.com/netmail", mode);
    swap_href(doc, "webmail.netscape.com", &mail);
    swap_href(doc, "banner1.map", &portal_home(mode));
    let aim = href("http://www.aol.com/", mode);
    swap_href(doc, "/aim/index.html", &aim);
    let home = portal_home(mode);
    swap_href(doc, "hom09wwea", &home);
    swap_href(doc, "hom09wstk", &search);
    // The quote box names its field "search"; this node's search page reads
    // "searchstring" (the name the 1999 search row itself uses), so align them.
    sub_in(
        doc,
        "SIZE=15 NAME=\"search\" MAXLENGTH=30",
        "SIZE=15 NAME=\"searchstring\" MAXLENGTH=30",
    );
}

/// Every GIF this startpage serves, keyed by its `/assets/<name>.gif` URL.
fn asset(name: &str) -> Option<&'static [u8]> {
    Some(match name.trim().to_ascii_lowercase().as_str() {
        "ns99_bar" => NS99_BAR,
        "ns98_ad" => NS98_AD,
        "ns97_abc" => NS97_ABC,
        "ns04_logo" => NS04_LOGO,
        "ns04_netcenter" => NS04_NETCENTER,
        "ns04_news" => NS04_NEWS,
        "ns03_box" => NS03_BOX,
        "ns04_ad" => NS04_AD,
        _ => return None,
    })
}

/// True when the client should get the later (2004) portal. Same declared-OS
/// rule as MSN and AOL: unknown clients keep the older layout.
pub(super) fn netscape_era_2004(user_agent: &str) -> bool {
    uses_newer_startpage(user_agent)
}

// ---- URL builders ----------------------------------------------------------
fn portal_home(mode: LinkMode) -> String {
    href("http://home.netscape.com/", mode)
}
fn art_url(id: &str, mode: LinkMode) -> String {
    href(
        &format!("http://home.netscape.com/article?id={}", url_encode(id)),
        mode,
    )
}
fn news_url(cat: &str, mode: LinkMode) -> String {
    href(
        &format!("http://home.netscape.com/news?cat={}", url_encode(cat)),
        mode,
    )
}
fn story_image(id: &str, mode: LinkMode) -> String {
    href(
        &format!("http://home.netscape.com/news-image.gif?id={}", url_encode(id)),
        mode,
    )
}
/// The canonical Netscape search endpoint. Netscape 6/7/8/9 browsers send
/// toolbar and smart-typing queries to exactly
/// `search.netscape.com/ns/search?fromPage=<slot>&query=<terms>`, so that is
/// the URL every link, form and redirect on this startpage uses.
fn search_home(mode: LinkMode) -> String {
    href("http://search.netscape.com/ns/search?fromPage=NSCPNetcenter", mode)
}
fn search_url(term: &str, mode: LinkMode) -> String {
    href(
        &format!(
            "http://search.netscape.com/ns/search?fromPage=NSCPNetcenter&query={}",
            url_encode(term)
        ),
        mode,
    )
}

/// Query lookup ignoring parameter case: browsers send `fromPage`/`query` while
/// the archived 1999 form hand-out used `searchstring`.
fn param<'a>(params: &'a HashMap<String, String>, name: &str) -> Option<&'a String> {
    if let Some(v) = params.get(name) {
        return Some(v);
    }
    let lower = name.to_ascii_lowercase();
    params
        .iter()
        .find(|(k, _)| k.to_ascii_lowercase() == lower)
        .map(|(_, v)| v)
}

/// Name the entry point the client reported, so a toolbar search is visibly the
/// same service as the portal's own search box.
fn from_page_label(from: &str) -> Option<&'static str> {
    let f = from.trim().to_ascii_uppercase();
    if f.is_empty() {
        return None;
    }
    if f.contains("TOOLBAR") {
        return Some("the Netscape browser search toolbar");
    }
    if f == "NSCPTOP" {
        return Some("the Netscape.com search box");
    }
    if f.starts_with("NSCP") {
        return Some("the Netscape site search");
    }
    None
}
fn asset_url(name: &str, mode: LinkMode) -> String {
    href(&format!("http://home.netscape.com/assets/{name}.gif"), mode)
}
fn mail_url(mode: LinkMode) -> String {
    webmail_href("aol", "http://www.aol.com/netmail", mode)
}
fn signup_url(mode: LinkMode) -> String {
    webmail_href("aol/signup", "http://www.aol.com/netmail/signup", mode)
}
fn guestbook(mode: LinkMode) -> String {
    href("http://www.retroweb.org/guestbook.html", mode)
}
fn software_ftp(mode: LinkMode) -> String {
    href("ftp://ftp.retroweb.org/pub/", mode)
}

/// "Sunday - October 10, 1999" -- the Netcenter dateline style.
fn ns_today() -> String {
    let weekdays = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    let months = [
        "January", "February", "March", "April", "May", "June", "July", "August", "September",
        "October", "November", "December",
    ];
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut t: libc::tm = std::mem::zeroed();
        #[cfg(not(windows))]
        let ok = !libc::localtime_r(&now, &mut t).is_null();
        #[cfg(windows)]
        let ok = libc::localtime_s(&mut t, &now) == 0;
        if ok
            && (0..7).contains(&t.tm_wday)
            && (0..12).contains(&t.tm_mon)
            && (1..=31).contains(&t.tm_mday)
        {
            return format!(
                "{} - {} {}, {}",
                weekdays[t.tm_wday as usize],
                months[t.tm_mon as usize],
                t.tm_mday,
                t.tm_year + 1900
            );
        }
    }
    String::new()
}

/// Stories for a themed module: prefer real category/title matches, then top
/// up from the wire so no panel is ever empty. `offset` keeps neighbouring
/// modules from printing the identical list.
fn module_stories<'a>(
    articles: &'a [NewsArticle],
    keywords: &[&str],
    count: usize,
    offset: usize,
) -> Vec<&'a NewsArticle> {
    let mut picked: Vec<&NewsArticle> = articles
        .iter()
        .filter(|a| {
            let cat = a.category.to_ascii_lowercase();
            let title = a.title.to_ascii_lowercase();
            keywords.iter().any(|k| cat.contains(k) || title.contains(k))
        })
        .collect();
    if picked.len() < count && !articles.is_empty() {
        for a in articles.iter().cycle().skip(offset % articles.len()) {
            if picked.len() >= count {
                break;
            }
            if !picked.iter().any(|p| p.id == a.id) {
                picked.push(a);
            }
        }
    }
    picked.into_iter().take(count).collect()
}

/// The Netcenter channel directory, with its sub-links, from the 10 Oct 1999 capture.
const CHANNELS_1999: &[(&str, &[&str])] = &[
    ("Autos", &["New Cars", "Used Cars", "Car Care"]),
    ("Business", &["Research", "News", "Careers"]),
    ("Computing & Internet", &["Free SW", "News", "Shops", "Solutions"]),
    ("Entertainment", &["Movies", "Music", "TV", "Celebrities"]),
    ("Games", &["Casino", "Online Games"]),
    ("Health", &["Diseases", "Exercise", "Women"]),
    ("Kids & Family", &["KidZone", "Babies", "Menus"]),
    ("Lifestyles", &["Food & Drink", "Relationships"]),
    ("Local", &["Over 50 Cities", "Events", "Dining"]),
    ("Netscape", &["Products", "Company", "DevEdge", "Y2K"]),
    ("News", &["Headlines", "World", "Tech"]),
    ("Personal Finance", &["Investing", "Taxes", "Retirement"]),
    ("Real Estate", &["Find a House", "Remodel"]),
    ("Research & Learn", &["Reference", "Education"]),
    ("Shopping", &["Books", "Music", "Auctions", "PCs"]),
    ("Small Business", &["Get Online", "Add Site"]),
    ("Sports", &["NFL", "NHL", "NBA"]),
    ("Travel", &["Reservations", "Flights"]),
];

/// The Netscape.com channel list from the 12 Jun 2004 capture.
#[cfg(test)]
const CHANNELS_2004: &[&str] = &[
    "Autos", "Careers & Jobs", "Celebrity", "Community", "Create Web Sites", "Education",
    "Fun & Games", "Gadgets & Tech", "Home & Real Estate", "Love & Personals", "Men",
    "Money & Business", "Movies", "Music", "News", "Photography", "Shopping", "Small Business",
    "Sports", "TV", "Travel", "Weather",
];

/// Services list of the 2004 portal.
#[cfg(test)]
const TOOLS_2004: &[&str] = &[
    "Yellow Pages", "White Pages", "What's New", "Photo Center", "Browser Central",
    "Pop-Up Blocker", "Message Boards", "Netscape 7.1", "Maps", "Calendar", "Look for a Job",
    "Local Guide", "AIM", "Rate Your Pix", "Web Hosting", "Find a Home", "Low Fare Finder",
    "More Tools",
];

/// Engines offered by the 1999 Netcenter search row.
const ENGINES_1999: &[&str] = &["AltaVista", "LookSmart", "Netscape", "Excite", "Infoseek", "Lycos"];

/// The Netcenter tools row.
#[cfg(test)]
const FIND_IT_1999: &[&str] = &[
    "Categories",
    "Net Search",
    "Find Web Sites",
    "What's Cool",
    "What's New",
    "People Finder",
    "Yellow Pages",
];

/// Entry point, driven from `serve_emulated_startpage` like `aol_home`.
pub(super) async fn route(
    state: &AppState,
    host: &str,
    path: &str,
    params: &HashMap<String, String>,
    mode: LinkMode,
    user_agent: Option<&str>,
) -> HttpResponse {
    let host = host.split(':').next().unwrap_or("").to_ascii_lowercase();
    let newer = netscape_era_2004(user_agent.unwrap_or(""));

    // Netscape never ran its own mailbox: both eras hand off to AOL NetMail.
    if matches!(
        host.as_str(),
        "webmail.netscape.com" | "mail.netscape.com" | "my.netscape.com"
    ) || matches!(
        path,
        "/mail" | "/webmail" | "/netcenter/personalize/index.html"
    ) {
        return HttpResponse::redirect(mail_url(mode), "netscape-mail-to-aol");
    }
    if matches!(
        path,
        "/download" | "/computing/download/index.html" | "/smartupdate/index.html"
    ) {
        return HttpResponse::redirect(software_ftp(mode), "netscape-download");
    }
    if let Some(file) = path.strip_prefix("/assets/") {
        for (name, bytes) in NSPAGE_ASSETS {
            if file == *name {
                return HttpResponse::ok(
                    page_asset_kind(name),
                    bytes.to_vec(),
                    "netscape-page-asset",
                );
            }
        }
        if let Some(name) = file.strip_suffix(".gif") {
            if let Some(bytes) = asset(name) {
                return HttpResponse::ok("image/gif", bytes.to_vec(), "netscape-asset");
            }
        }
        for (_, url, bytes) in NS2004_CHROME.iter().chain(NS1999_CHROME.iter()) {
            if url.len() > "/assets/".len() && path.ends_with(&url["/assets/".len()..]) {
                let kind = if url.ends_with(".css") {
                    "text/css; charset=utf-8"
                } else if url.ends_with(".jpg") {
                    "image/jpeg"
                } else {
                    "image/gif"
                };
                return HttpResponse::ok(kind, bytes.to_vec(), "netscape-chrome");
            }
        }
    }

    let articles = ensure_feeds_fresh(state).await;
    if path == "/news-image.gif" {
        if let Some(art) = params
            .get("id")
            .and_then(|id| articles.iter().find(|a| &a.id == id))
        {
            return crate::news_images::serve(state, art).await;
        }
        return HttpResponse::retro_error(
            404,
            "Not Found",
            "Image unavailable",
            "The story was not found.",
        );
    }
    if path == "/article" {
        if let Some(art) = params
            .get("id")
            .and_then(|id| articles.iter().find(|a| &a.id == id))
        {
            return article_page(state, art, mode, newer).await;
        }
    }
    let search_host = matches!(
        host.as_str(),
        "search.netscape.com"
            | "directory.netscape.com"
            | "wp.netscape.com"
            | "people.netscape.com"
            | "classifieds.netscape.com"
    );
    let search_path = matches!(
        path,
        "/search" | "/netsearch" | "/query" | "/ns/search" | "/results.asp"
            | "/cgi-bin/search" | "/browse" | "/ns/browse"
    );
    let browse_prefix = path.starts_with("/browse/") || path.starts_with("/ns/browse/");
    if search_host || search_path || browse_prefix {
        return search_page(state, params, mode, newer, host.starts_with("directory")).await;
    }
    if path.starts_with("/news")
        || host.starts_with("news.netscape.com")
        || host.starts_with("dailynews.netscape.com")
    {
        return news_index(state, params, mode, newer, &articles).await;
    }
    home(state, params, mode, newer, &articles).await
}

// ═════════════════════════════════════════════════════════════════════════════
// 1999 NETSCAPE NETCENTER -- home.netscape.com (10 Oct 1999 capture)
// Teal #99CCCC chrome, 579x42 Netcenter banner with its archived image map,
// "Search the Web with" engine row, channel directory and weather rail.
// ═════════════════════════════════════════════════════════════════════════════

async fn home(
    state: &AppState,
    params: &HashMap<String, String>,
    mode: LinkMode,
    newer: bool,
    articles: &[NewsArticle],
) -> HttpResponse {
    if newer {
        return home_2004(state, params, mode, articles).await;
    }
    let (_city, weather) = visitor_weather(state, params).await;
    let mut doc = NS1999_HTML.to_string();

    // The capture's own slot comments are the anchors for live content, so the
    // headlines and dateline go in before cut_blocks() strips those comments.
    fill_1999_slots(&mut doc, articles, mode);

    // archived document -> served document
    cut_wayback_blob(&mut doc);
    unroll_writes(&mut doc);
    cut_blocks(&mut doc, "<script", "</script>");
    cut_blocks(&mut doc, "<noscript", "</noscript>");
    cut_blocks(&mut doc, "<!--", "-->");
    cut_handlers(&mut doc);
    drop_ad_images(&mut doc);
    unwrap_redir(&mut doc);
    unwrap_fwd(&mut doc);
    retarget_1999(&mut doc, mode);
    localize_1999(&mut doc);

    // The ZIP box keeps its archived purpose (an input); the live reading is printed
    // beside it, in the capture's own red.
    let live = format!(
        "{} {}",
        html_escape(&weather.temp_c),
        html_escape(&weather.condition)
    );
    if let Some(at) = ci_find(&doc, "NAME=\"zipcode\"") {
        let tail = doc[at..].to_ascii_lowercase();
        if let Some(rel) = tail.find("value=\"go\"") {
            let mut ins = at + rel + "value=\"Go\"".len();
            if let Some(k) = doc[ins..].find('>') {
                ins += k + 1;
            }
            doc.replace_range(
                ins..ins,
                &format!("&nbsp;<FONT SIZE=2 COLOR=\"#CC0033\">{live}</FONT>"),
            );
        }
    }
    HttpResponse::ok("text/html; charset=utf-8", doc.into_bytes(), "startpage-netscape")
        .with_header("Vary", "User-Agent")
}

// ═════════════════════════════════════════════════════════════════════════════
// 2004 NETSCAPE.COM -- "Just the Net You Need!" (12 Jun 2004 capture)
// 770px table grid, teal #3b696f with tan #D2C9AB rules, 11px Arial,
// #49A7A6 list heads and #033CA7 sponsored-style links.
// ═════════════════════════════════════════════════════════════════════════════

/// Percent-decode the values Netscape wrapped into `/redir.adp`. The capture encodes
/// dots and underscores as `%2e`/`%5f`, which a plain `url_decode` leaves alone.
fn ns_unescape(v: &str) -> String {
    let b = v.as_bytes();
    let mut out = String::with_capacity(v.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = &v[i + 1..i + 3];
            if let Ok(n) = u8::from_str_radix(hex, 16) {
                out.push(n as char);
                i += 3;
                continue;
            }
        }
        if b[i] == b'+' {
            out.push(' ');
        } else {
            out.push(b[i] as char);
        }
        i += 1;
    }
    out
}

/// Case-insensitive `find`, on the assumption the needle is ASCII: the lowercased
/// mirror has identical byte offsets.
fn ci_find(hay: &str, needle: &str) -> Option<usize> {
    hay.to_ascii_lowercase().find(&needle.to_ascii_lowercase())
}

/// Remove every `open ... close` block (ASCII markers, case-insensitive). A marker
/// with no matching close is skipped rather than truncating the document.
fn cut_blocks(doc: &mut String, open: &str, close: &str) {
    let mut pos = 0usize;
    let mut guard = 0;
    while guard < 300 {
        guard += 1;
        let low = doc.to_ascii_lowercase();
        let Some(rel) = low[pos..].find(open) else { break };
        let i = pos + rel;
        let Some(rel2) = low[i..].find(close) else {
            pos = i + open.len();
            continue;
        };
        let end = i + rel2 + close.len();
        doc.replace_range(i..end, "");
        pos = i;
    }
}

/// Drop inline DHTML handlers and `.js` includes, one tag at a time. Working tag by tag
/// matters: an `on*` substring also occurs inside attribute *values* (the Yellow Pages
/// field tests `this.value=='Find a Business'` in its own onfocus), and a document-wide
/// search deletes from there past the `>` -- which is what removed the search inputs.
fn cut_handlers(doc: &mut String) {
    const HANDLERS: &[&str] = &[
        "onclick", "ondblclick", "onmouseover", "onmouseout", "onmouseup", "onmousedown",
        "onfocus", "onblur", "onload", "onunload", "onsubmit", "onreset", "onchange",
        "onkeypress", "onkeydown", "onkeyup", "onerror", "onabort",
    ];
    let mut cursor = 0usize;
    let mut guard = 0;
    while guard < 4000 {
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
        let mut changed = true;
        while changed {
            changed = false;
            let th = tag.to_ascii_lowercase();
            for name in HANDLERS {
                let Some(p) = th.find(name) else { continue };
                let mut q = p + name.len();
                while tag.as_bytes().get(q).map_or(false, |c| c.is_ascii_whitespace()) {
                    q += 1;
                }
                if tag.as_bytes().get(q) != Some(&b'=') {
                    continue;
                }
                q += 1;
                let quote = tag.as_bytes().get(q).copied();
                let end = match quote {
                    Some(c @ (b'"' | b'\'')) => match tag[q + 1..].find(c as char) {
                        Some(k) => (q + 1 + k + 1).min(tag.len()),
                        None => tag.len(),
                    },
                    _ => match tag[q..].find(' ') {
                        Some(k) => (q + k).min(tag.len()),
                        None => tag.len(),
                    },
                };
                if tag.as_bytes().get(end.wrapping_sub(1)) == Some(&b'>') {
                    continue;
                }
                tag.replace_range(p..end, "");
                changed = true;
                break;
            }
        }
        if tag != original {
            let n = tag.len();
            doc.replace_range(tstart..=tend, &tag);
            cursor = tstart + n;
        } else {
            cursor = tend + 1;
        }
    }
}

/// The capture routes clicks through `/redir.adp?_dci_url=<enc>`; unwrap them to the
/// destination they carried, including the absolute `netscape.com/redir.adp` form.
fn unwrap_redir(doc: &mut String) {
    let mut guard = 0;
    while guard < 800 {
        guard += 1;
        let low = doc.to_ascii_lowercase();
        let Some(rel) = low.find("/redir.adp?") else { break };
        let mut head = rel;
        while head > 0 {
            match doc.as_bytes()[head - 1] {
                b'"' | b'\'' | b'>' | b'<' | b'=' | b' ' | b'\n' | b'\r' | b'\t' => break,
                _ => head -= 1,
            }
        }
        let Some(qrel) = doc[rel..].find('"') else { break };
        let q = rel + qrel;
        let qs = &doc[rel + "/redir.adp?".len()..q];
        let mut target = None;
        for pair in qs.split('&') {
            if let Some(v) = pair.strip_prefix("_dci_url=") {
                target = Some(ns_unescape(v));
            }
        }
        match target {
            Some(url) => doc.replace_range(head..q, &url),
            None => break,
        }
    }
}

/// Every archived form posts to /redir.adp with the destination in a hidden `_url`.
/// Point the action at that destination so the box does the same thing natively.
/// The first hidden `_url` value at or after `from`, else the node's own home page.
fn hidden_url(doc: &str, from: usize) -> String {
    let home = "http://home.netscape.com/".to_string();
    let end = doc.len().min(from + 900);
    let tail = &doc[from..end];
    let tl = tail.to_ascii_lowercase();
    let Some(r) = tl.find("name=_url value=") else {
        return home;
    };
    let os = r + "name=_url value=".len();
    let c = tail.as_bytes().get(os).copied().unwrap_or(b'"');
    if c != b'"' && c != b'\'' {
        return home;
    }
    match tail[os + 1..].find(c as char) {
        Some(k) => tail[os + 1..os + 1 + k].to_string(),
        None => home,
    }
}

fn fix_form_actions(doc: &mut String) {
    let mut pos = 0usize;
    let mut guard = 0;
    while guard < 30 {
        guard += 1;
        let low = doc.to_ascii_lowercase();
        let Some(rel) = low[pos..].find("action=") else { break };
        let ai = pos + rel;
        let vs = ai + "action=".len();
        let (qc, vstart) = match doc.as_bytes().get(vs) {
            Some(b'"') => (b'"', vs + 1),
            Some(b'\'') => (b'\'', vs + 1),
            _ => match doc[vs..].find(|c: char| c == '>' || c.is_whitespace()) {
                Some(k) => (b' ', vs + k),
                None => break,
            },
        };
        if qc == b' ' {
            // unquoted value, e.g. <form method=get action=/redir.adp class=dsplyin>
            if !doc[vs..vstart].to_ascii_lowercase().contains("redir.adp") {
                pos = vstart;
                continue;
            }
            let target = hidden_url(doc, vstart);
            doc.replace_range(vs..vstart, &format!("\"{target}\""));
            pos = vs + target.len() + 2;
            continue;
        }
        let Some(k) = doc[vstart..].find(qc as char) else { break };
        let vend = vstart + k;
        let value = doc[vstart..vend].to_string();
        if !value.to_ascii_lowercase().contains("redir.adp") {
            pos = vend;
            continue;
        }
        let target = hidden_url(doc, vend);
        doc.replace_range(vstart..vend, &target);
        pos = vstart + target.len();
    }
}

/// Wayback injects an invisible div in front of <html> listing the ad slots the page
/// asked for (`#hide_it` plus a `<!-- blob puts: ... -->` comment).  It is retrieval
/// machinery rather than content, and it survives comment-stripping as a bare <br>, so
/// it is removed first.
fn cut_wayback_blob(doc: &mut String) {
    let Some(style) = ci_find(doc, "#hide_it") else { return };
    let Some(open) = doc[..style].rfind("<style") else { return };
    let Some(div) = ci_find(&doc[style..], "<div") else { return };
    let div = style + div;
    let Some(close) = ci_find(&doc[div..], "</div>") else { return };
    doc.replace_range(open..div + close + 6, "");
}

/// The capture builds some of its form controls with `document.write()` inside
/// browser-detection scripts (the search field and the Yellow Pages box are both written
/// this way), so the HTML those calls carry is harvested and emitted in the script's place
/// before the scripts are removed. The non-NS4 branch is what an IE visitor got in 2004.
fn unroll_writes(doc: &mut String) {
    let mut cursor = 0usize;
    let mut guard = 0;
    while guard < 80 {
        guard += 1;
        let low = doc.to_ascii_lowercase();
        let Some(rel) = low[cursor..].find("<script") else { break };
        let start = cursor + rel;
        let Some(rel2) = low[start..].find("</script>") else { break };
        let end = start + rel2;
        let body: Vec<char> = doc[start..end].chars().collect();
        let mut out = String::new();
        let mut i = 0usize;
        while i < body.len() {
            let rest: String = body[i..].iter().collect();
            let Some(p) = rest.to_ascii_lowercase().find("document.write(") else { break };
            let open = i + p + "document.write(".len();
            let mut depth = 1usize;
            let mut q = open;
            while q < body.len() && depth > 0 {
                match body[q] {
                    '(' => depth += 1,
                    ')' => depth -= 1,
                    _ => {}
                }
                q += 1;
            }
            let arg: Vec<char> = body[open..q.saturating_sub(1)].to_vec();
            let mut k = 0usize;
            let mut joined = String::new();
            while k < arg.len() {
                let c = arg[k];
                if c == '\'' || c == '"' {
                    let tail = &arg[k + 1..];
                    let Some(rel3) = tail.iter().position(|&x| x == c) else { break };
                    let lit: String = tail[..rel3].iter().collect();
                    if lit.contains('<') {
                        joined.push_str(&lit);
                    }
                    k += rel3 + 2;
                } else {
                    k += 1;
                }
            }
            let keep = {
                let jl = joined.to_ascii_lowercase();
                jl.contains("<input") || jl.contains("<select") || jl.contains("<textarea")
                    || jl.starts_with("<style") || jl.contains("</style>")
            };
            if keep {
                out.push_str(&joined);
                // one per block: the block's other write() is the Netscape 4 variant
                // of the same field, not an extra field
                break;
            }
            i = q;
        }
        let span = end + "</script>".len();
        let n = out.len();
        doc.replace_range(start..span, &out);
        cursor = start + n;
    }
}

/// Point every cdn.netscape.com reference at the copy embedded in this crate.
/// Replace the value of the href/src/action attribute that contains `marker`
/// (lowercase ASCII).  The enclosing tag is located first, so quoted and bare
/// values both work and a value carrying a query string is replaced whole.
fn swap_href(doc: &mut String, marker: &str, target: &str) {
    let mut pos = 0usize;
    let mut guard = 0;
    while guard < 60 {
        guard += 1;
        let low = doc.to_ascii_lowercase();
        let Some(rel) = low[pos..].find(marker) else { break };
        let i = pos + rel;
        let head = &low[..i];
        let tag = head
            .rfind("<a ")
            .or_else(|| head.rfind("<link"))
            .or_else(|| head.rfind("<form"))
            .unwrap_or(0);
        let attr = ["href=", "src=", "action="]
            .iter()
            .filter_map(|a| head[tag..].rfind(a).map(|x| tag + x + a.len()))
            .max();
        let Some(a) = attr else {
            pos = i + marker.len();
            continue;
        };
        let vs = match doc.as_bytes().get(a) {
            Some(b'"') | Some(b'\'') => a + 1,
            _ => a,
        };
        let rest = &doc[vs..];
        let stop = rest
            .find(|c: char| c == '"' || c == '\'' || c == '>' || c.is_whitespace())
            .unwrap_or(rest.len());
        let vend = vs + stop;
        doc.replace_range(vs..vend, target);
        pos = vs + target.len();
    }
}

/// Service links the portal took with it.  Mail uses this node's AOL webmail, Radio
/// goes to Shoutcast (the upstream proxy resolves it), and the Netscape ISP banner is
/// an AOL property, so it lands on aol.com rather than a mock signup page.  Everything
/// else keeps its archived URL, which the router intercepts.
fn retarget_links(doc: &mut String, mode: LinkMode) {
    let mail = webmail_href("aol", "http://www.aol.com/netmail", mode);
    swap_href(doc, "my.screenname.aol.com", &mail);
    let radio = href("http://www.shoutcast.com/", mode);
    swap_href(doc, "radio.netscape.com", &radio);
    let isp = href("http://www.aol.com/", mode);
    swap_href(doc, "getnetscape.com", &isp);
    swap_href(doc, "www.getnetscape", &isp);
}

/// The portal's ad traffic ran through atwola and ru4.  Their 1x1 promo impressions
/// and script-built banners are long dead, and left in they paint broken-image icons
/// on the page, so every <img> pointing at them is removed.  The archived creative
/// slots themselves are untouched.
fn drop_ad_images(doc: &mut String) {
    const DEAD: [&str; 7] = [
        "atwola.com", "ru4.com", "doubleclick", "bluestreak", "adlog.com", "imgis.com",
        "adforce",
    ];
    let mut guard = 0;
    while guard < 400 {
        guard += 1;
        let low = doc.to_ascii_lowercase();
        let mut target: Option<(usize, usize)> = None;
        for h in DEAD.iter() {
            let mut from = 0usize;
            while let Some(rel) = low[from..].find(h) {
                let i = from + rel;
                from = i + h.len();
                let Some(s) = low[..i].rfind("<img") else { continue };
                let Some(k) = low[s..].find('>') else { continue };
                let e = s + k + 1;
                if i < e {
                    target = Some((s, e));
                    break;
                }
            }
            if target.is_some() {
                break;
            }
        }
        let Some((s, e)) = target else { break };
        doc.replace_range(s..e, "");
    }

    // The What's New tab was positioned and its menu filled by script.  Without the
    // script the menu is an empty 285x160 frame at the foot of the page, so only the
    // tab image itself is kept.
    // the tab is dropped as well: it was positioned by the script we removed, so in
    // the static page it is a dead button lying at the foot of the document
    for id in ["whatsnewMenuDiv", "whatsnewStoryDiv", "whatsnewtab"] {
        let mut guard = 0;
        while guard < 8 {
            guard += 1;
            let low = doc.to_ascii_lowercase();
            let needle_a = format!("<div id={}{}", '"' , id).to_ascii_lowercase();
            let needle_b = format!("<div id={}", id).to_ascii_lowercase();
            let rel = match low.find(&needle_a).or_else(|| low.find(&needle_b)) {
                Some(x) => x,
                None => break,
            };
            let close = match low[rel..].find("</div>") {
                Some(k) => rel + k + "</div>".len(),
                None => break,
            };
            doc.replace_range(rel..close, "");
        }
    }

    // A stray closer survives where its opener sat inside a conditional comment.
    let mut guard = 0;
    while guard < 20 {
        guard += 1;
        let low = doc.to_ascii_lowercase();
        let Some(o) = low.find("</script>") else { break };
        if low[..o].rfind("<script").is_some() {
            break;
        }
        doc.replace_range(o..o + "</script>".len(), "");
    }
}

fn localize(doc: &mut String) {
    for (frag, url, _) in NS2004_CHROME {
        let full = format!("http://cdn.netscape.com/{frag}");
        while let Some(i) = doc.find(&full) {
            doc.replace_range(i..i + full.len(), url);
        }
    }
    // /a/a is the capture's 1x1 transparent, not a rule: it must not become
    // dot_d2c9ab (210x1), which smears across every spacer cell in the layout.
    while let Some(i) = ci_find(doc, "http://cdn.netscape.com/a/a") {
        doc.replace_range(i..i + "http://cdn.netscape.com/a/a".len(), "/assets/ch_px.gif");
    }
    let mut guard = 0;
    while guard < 200 {
        guard += 1;
        let Some(i) = ci_find(doc, "http://cdn.netscape.com/") else { break };
        let rest = &doc[i..];
        let stop = rest
            .find(|c: char| c == '"' || c == '\'' || c == '>' || c.is_whitespace())
            .unwrap_or(rest.len());
        let prefix = doc[..i].to_ascii_lowercase();
        if let Some(ls) = prefix.rfind("<link") {
            if ls > prefix.rfind("<img").unwrap_or(0) {
                let gt = doc[ls..].find('>').map(|x| ls + x + 1).unwrap_or(i + stop);
                doc.replace_range(ls..gt, "");
                continue;
            }
        }
        let seg = doc[i..i + stop].to_ascii_lowercase();
        let fallback = if seg.contains("ad") || seg.contains("atwola") || seg.contains("ru4") {
            "/assets/ns04_ad.gif"
        } else {
            "/assets/ch_px.gif"
        };
        doc.replace_range(i..i + stop, fallback);
    }
}

/// Pick the phrase form of a hot search: the capture's entries are two short words
/// ("American Flags"), so take the first two substantive words of a headline.
fn short_phrase(title: &str) -> String {
    let mut words: Vec<String> = Vec::new();
    for w in title.split(|c: char| !c.is_alphanumeric()) {
        if w.chars().count() < 4 {
            continue;
        }
        let low = w.to_ascii_lowercase();
        if matches!(
            low.as_str(),
            "with" | "from" | "their" | "after" | "before" | "have" | "been" | "would" | "could"
                | "about" | "into" | "over" | "than" | "then" | "that" | "this" | "what" | "when"
                | "where" | "which" | "while" | "will" | "says" | "said" | "here" | "there"
        ) {
            continue;
        }
        let mut ch = w.chars();
        let cap = match ch.next() {
            Some(c) => c.to_uppercase().collect::<String>() + ch.as_str(),
            None => String::new(),
        };
        words.push(cap);
        if words.len() == 2 {
            break;
        }
    }
    if words.is_empty() {
        return "Free Games".to_string();
    }
    words.join(" ")
}

/// Replace the text of up to `count` story anchors inside one region of the document,
/// in place, and repoint them at the node. Regions are found by a marker unique to the
/// capture so the element structure is never moved or rewritten.
fn fill_region(
    doc: &mut String,
    marker: &str,
    window: usize,
    stories: &[&NewsArticle],
    mode: LinkMode,
    numbered: bool,
    min_len: usize,
) -> usize {
    let Some(at) = ci_find(doc, marker) else {
        return 0;
    };
    let mut done = 0usize;
    let mut off = at;
    for art in stories.iter().take(32) {
        let seg_start = off;
        if seg_start >= doc.len().min(at + window) {
            break;
        }
        let seg = &doc[seg_start..doc.len().min(at + window)];
        let Some(a) = ci_find(seg, "<a ") else { break };
        let gt = match seg[a..].find('>') {
            Some(k) => a + k,
            None => break,
        };
        let close = match ci_find(&seg[gt..], "</a>") {
            Some(k) => gt + k,
            None => break,
        };
        let text = &seg[gt + 1..close];
        let plain = text.trim();
        if ci_find(&seg[a..gt], "listhead").is_some() {
            // a section heading, not a list item: keep it and move on
            off = seg_start + close + 4;
            continue;
        }
        if plain.len() >= min_len && plain.len() <= 220 && !plain.contains('<') {
            let label = if numbered {
                format!("{}. {}", done + 1, short_phrase(&art.title))
            } else if art.title.chars().count() > 78 {
                let t: String = art.title.chars().take(75).collect();
                t + "..."
            } else {
                art.title.clone()
            };
            let href = art_url(&art.id, mode);
            let attrs = &seg[a + 3..gt];
            let rebuilt = match ci_find(attrs, "href=") {
                Some(_) => {
                    let _pre = &attrs[..ci_find(attrs, "href=").unwrap()];
                    let after = &attrs[ci_find(attrs, "href=").unwrap()..];
                    let cut = match after.find('"') {
                        Some(k) => match after[k + 1..].find('"') {
                            Some(m) => k + 2 + m,
                            None => after.len(),
                        },
                        None => match after.find(char::is_whitespace) {
                            Some(k) => k,
                            None => after.len(),
                        },
                    };
                    format!("href=\"{href}\" {}", &after[cut..])
                }
                None => format!("href=\"{href}\" {attrs}"),
            };
            let abs = seg_start + a;
            let abs_end = seg_start + close + 4;
            doc.replace_range(
                abs..abs_end,
                &format!("<a {}>{}</a>", rebuilt.trim(), html_escape(&label)),
            );
            done += 1;
            if done >= stories.len() {
                break;
            }
            off = abs + 3;
            continue;
        }
        off = seg_start + close + 4;
    }
    done
}

// IE6 must lay out the static story inside its cell, not at archived page coordinates.
fn fix_ie6_rotator(doc: &mut String) {
    let css = "<!--[if IE 6]><style type=text/css>#main1 { position:static; width:205px; height:auto; visibility:visible; } #main2, #main3, #rwRotatorSpacer { display:none; }</style><![endif]-->";
    if let Some(at) = ci_find(doc, "</head>") {
        doc.insert_str(at, css);
    }
}

async fn home_2004(
    state: &AppState,
    params: &HashMap<String, String>,
    mode: LinkMode,
    articles: &[NewsArticle],
) -> HttpResponse {
    let (_city, weather) = visitor_weather(state, params).await;
    let mut doc = NS2004_HTML.to_string();

    // archived document -> served document
    cut_wayback_blob(&mut doc);
    unroll_writes(&mut doc);
    cut_blocks(&mut doc, "<script", "</script>");
    cut_blocks(&mut doc, "<noscript", "</noscript>");
    cut_blocks(&mut doc, "<!--", "-->");
    cut_handlers(&mut doc);
    doc = doc.replace("href=\"#\"", "href=\"http://home.netscape.com/\"");
    drop_ad_images(&mut doc);
    unwrap_redir(&mut doc);
    fix_form_actions(&mut doc);
    retarget_links(&mut doc, mode);

    // the teaser module is anchored by its archived image name, so it is filled
    // before those URLs are localized
    let teasers: Vec<&NewsArticle> = module_stories(articles, &["tech", "life", "money"], 3, 3);
    fill_region(&mut doc, "200406120600_mb_hlm1", 4600, &teasers, mode, false, 10);
    localize(&mut doc);
    // the rotator is left as one static panel: its arrows were script-positioned
    fix_rotator(&mut doc, &teasers, mode);

    // live wire into the story slots, inside the existing elements
    let hot: Vec<&NewsArticle> = module_stories(articles, &[], 5, 0);
    fill_region(&mut doc, "<b>Hot Searches:</b>", 2600, &hot, mode, true, 6);
    // The slot holds one line of ~41 characters (the capture's own headline is exactly
    // that).  A wrapped headline pushes table[name=maincener] down while the boxes above
    // it stay put -- that is the front-page misalignment -- so take the shortest lead
    // that fits on one line and truncate only when none of the candidates does.
    let lead_pool: Vec<&NewsArticle> = module_stories(articles, &["news", "world", "politic"], 5, 0);
    let lead_pick: Option<&NewsArticle> = lead_pool
        .iter()
        .find(|a| a.title.trim().chars().count() <= HEADLINE_FIT_2004)
        .or_else(|| lead_pool.iter().min_by_key(|a| a.title.trim().chars().count()))
        .copied();
    let lead_fitted: Vec<NewsArticle> = lead_pick
        .into_iter()
        .map(|a| {
            let mut b = (*a).clone();
            b.title = fit_headline_2004(&b.title, HEADLINE_FIT_2004);
            b
        })
        .collect();
    let lead_ref: Vec<&NewsArticle> = lead_fitted.iter().collect();
    fill_region(&mut doc, "<span id=headline>", 900, &lead_ref, mode, false, 12);
    let need: Vec<&NewsArticle> = module_stories(articles, &["health", "life", "food", "style"], 4, 5);
    fill_region(&mut doc, "<div class=listhead>Need To Know</div>", 3000, &need, mode, false, 8);
    let today: Vec<&NewsArticle> = module_stories(articles, &[], 10, 8);
    fill_region(&mut doc, "<div class=listhead>Today on Netscape</div>", 5200, &today, mode, false, 8);
    for (head, keys, n, offset) in [
        ("class=listhead>News</a>", &["news", "world", "politic"][..], 6usize, 0usize),
        ("class=listhead>Sports</a>", &["sport", "nfl", "nba", "mlb"][..], 5, 6),
        ("class=listhead>Entertainment</a>", &["entertain", "movie", "music", "celeb"][..], 5, 4),
        ("class=listhead>Money</a>", &["business", "money", "market", "econom"][..], 5, 2),
        ("class=listhead>Travel", &["travel"][..], 4, 9),
    ] {
        let set = module_stories(articles, keys, n, offset);
        fill_region(&mut doc, head, 3600, &set, mode, false, 8);
    }

    // the archived header prints the current conditions beside the label and leaves
    // the ZIP box empty for input; the field keeps its archived name, and Go submits
    // it back to this page as the city.
    let live = format!(
        "{} {}",
        html_escape(&weather.temp_c),
        html_escape(&weather.condition)
    );
    // the label cell is only as wide as its own text, so the reading is printed after
    // the Go button instead of into the label, which forced the row to four lines.
    if let Some(at) = ci_find(&doc, "name=weatherzip") {
        let tail = doc[at..].to_ascii_lowercase();
        if let Some(rel) = tail.find("</td>") {
            let ins = at + rel;
            doc.replace_range(ins..ins, &format!("&nbsp;<span class=dstext>{live}</span>"));
        }
    }

    // the ISP creative under the banner, in the right-hand column: the archived page
    // painted it from a script
    // that walked a stepped image sequence, so it is placed here directly, still
    // linking out to AOL as the ISP.
    let anchor = "<td name=right rowspan=2 valign=top>";
    if let Some(at) = ci_find(&doc, anchor) {
        let ins = at + anchor.len();
        let promo = format!(
            "\n<a href=\"{}\"><img src=\"/assets/ch_step.gif\" width=\"212\" height=\"142\" border=\"0\" alt=\"Netscape Internet Service\"></a><br>",
            href("http://www.aol.com/", mode)
        );
        doc.replace_range(ins..ins, &promo);
    }
    fix_ie6_rotator(&mut doc);
    let html = doc;
    HttpResponse::ok("text/html; charset=utf-8", html.into_bytes(), "startpage-netscape")
        .with_header("Vary", "User-Agent")
}

// ═════════════════════════════════════════════════════════════════════════════
// Netscape Net Search -- the same unified index as the other startpages,
// dressed as the 1999 Netcenter search row / the 2004 search band.
// ═════════════════════════════════════════════════════════════════════════════

/// The 1999 startpage wraps its 600px tables in `<CENTER>`, which is what keeps the page
/// in the middle of the window.  The search, news and article pages are built to that same
/// width, so they need the same wrapper or the chrome jumps to the left edge as soon as a
/// visitor searches.  The 2004 capture is deliberately full-width (`leftmargin=0
/// marginwidth=0`, no body-level `<CENTER>`), so `newer` pages are returned untouched.
fn center_1999(html: String, newer: bool) -> String {
    if newer {
        return html;
    }
    let Some(body) = ci_find(&html, "<BODY") else {
        return html;
    };
    let Some(open) = html[body..].find('>') else {
        return html;
    };
    let open = body + open + 1;
    let Some(close) = ci_find(&html[open..], "</BODY>") else {
        return html;
    };
    let close = open + close;
    let mut out = String::with_capacity(html.len() + 18);
    out.push_str(&html[..open]);
    out.push_str("<CENTER>");
    out.push_str(&html[open..close]);
    out.push_str("</CENTER>");
    out.push_str(&html[close..]);
    out
}

async fn search_page(
    state: &AppState,
    params: &HashMap<String, String>,
    mode: LinkMode,
    newer: bool,
    directory: bool,
) -> HttpResponse {
    // `query` is what Netscape's own browsers send; `q`, `searchstring` (the
    // 1999 Netcenter box) and `MT` (address-bar auto-search) are aliases.
    let q = ["query", "q", "searchstring", "MT", "p"]
        .iter()
        .filter_map(|k| param(params, k))
        .map(|s| s.trim().to_string())
        .find(|s| !s.is_empty())
        .unwrap_or_default();
    let entry = from_page_label(param(params, "fromPage").map(|s| s.as_str()).unwrap_or(""));
    let hits: Vec<SearchHit> = if q.is_empty() {
        Vec::new()
    } else {
        run_unified_search(state, &q, mode).await
    };
    if newer {
        return search_page_2004(&q, &hits, mode);
    }
    let mut list = String::new();
    if !q.is_empty() {
        list.push_str(&format!(
            "<font face=Arial size=2><b>Results for {q}</b> &nbsp; <font size=1 color=#666666>{n} matches from the Netscape index</font></font><br>",
            q = html_escape(&q),
            n = hits.len()
        ));
        if let Some(l) = entry {
            list.push_str(&format!(
                "<font face=Arial size=1 color=#666666>Searched from {l} &middot; <code>{raw}</code></font>",
                l = l,
                raw = html_escape(param(params, "fromPage").map(|s| s.as_str()).unwrap_or(""))
            ));
        }
        list.push_str("<hr size=1 noshade>");
        for hit in &hits {
            list.push_str(&format!(
                "<p><font face=Arial size=2><a href=\"{u}\"><b>{t}</b></a><br>{s}<br><font size=1 color=#008000>{d} &nbsp; [{b}]</font></font></p>",
                u = html_escape(&hit.href),
                t = html_escape(&hit.title),
                s = html_escape(&hit.snippet),
                d = html_escape(&hit.display_url),
                b = html_escape(&hit.badge)
            ));
        }
        if hits.is_empty() {
            list.push_str(&format!(
                "<font face=Arial size=2>No results. Try <a href=\"{n}\">Netscape News</a> or the <a href=\"{g}\">Guestbook</a>.</font>",
                n = href("http://home.netscape.com/news", mode),
                g = guestbook(mode)
            ));
        }
    } else if directory {
        list.push_str(&format!(
            "<font face=Arial size=3><b>Netscape Web Directory</b></font><hr size=1 noshade><font face=Arial size=2>Category listings from the Netscape Review Team's directory: reviewed sites, the Netscape web index and the reference collection.</font><ul>"
        ));
        for (name, _) in CHANNELS_1999 {
            list.push_str(&format!(
                "<li><a href=\"{u}\">{n}</a></li>",
                u = search_url(name, mode),
                n = html_escape(name)
            ));
        }
        list.push_str("</ul>");
    } else {
        list.push_str(&format!(
            "<font face=Arial size=3><b>Netscape Net Search</b></font><hr size=1 noshade><font face=Arial size=2>Search the category tree, the Netscape web index, today's headlines and Wikipedia from any browser. <a href=\"{n}\">Or read today's headlines.</a></font>",
            n = href("http://home.netscape.com/news", mode)
        ));
    }
    let (action, hidden) = form_target("http://search.netscape.com/ns/search", mode);
    let mut engine_bar = String::new();
    for (i, e) in ENGINES_1999.iter().enumerate() {
        if i > 0 {
            engine_bar.push_str(" | ");
        }
        engine_bar.push_str(&format!(
            "<a href=\"{u}\">{e}</a>",
            u = search_url(&format!("{e} {q}"), mode),
            e = html_escape(e)
        ));
    }
    let chrome = format!(r##"<table width=600 cellpadding=0 cellspacing=0 border=0><tr><td><a href="{home}"><img src="{bar}" WIDTH=579 HEIGHT=42 BORDER=0 ALT=Netcenter></a></td></tr></table>
<table width=600 cellpadding=3 cellspacing=0 border=0 bgcolor="#99CCCC"><tr><td><font face="Arial,Helvetica" size=2><b>Search the Web with</b> {engines}</font><br>
<form action="{action}" method=GET>{hidden}<input type=hidden name=fromPage value="NSCPNetcenter"><input SIZE=30 NAME=searchstring value="{q_in}"> <input TYPE=submit VALUE=Search></form></td></tr></table>"##,
            home = portal_home(mode),
            bar = asset_url("ns99_bar", mode),
            engines = engine_bar,
            action = action,
            hidden = hidden,
            q_in = html_escape(&q)
        );
    let width = 600;
    let html = format!(r##"<HTML><HEAD><TITLE>Netscape Search</TITLE></HEAD>
<BODY BGCOLOR="#ffffff" LINK="#000099" VLINK="#660066" TEXT="#000000" topmargin=0 leftmargin=0>
{chrome}
<table width={width} cellpadding=6 cellspacing=0 border=0><tr><td valign=top><font face=Arial size=2>{results}</font><hr size=1 noshade><font face=Arial size=1>Search: category tree, the Netscape web index, today's headlines and Wikipedia. <a href="{home}">Back to Netscape</a>.</font></td>
<td width=150 valign=top bgcolor=#99CCCC><font face=Arial size=2><b>Netcenter</b><br><a href="{home}">Home</a><br><a href="{news}">News</a><br><a href="{mail}">WebMail</a><br><a href="{dir}">Categories</a><br><a href="{people}">People Finder</a><br><a href="{yp}">Yellow Pages</a><br><a href="{download}">Downloads</a></font></td></tr></table>
{footer}
</BODY></HTML>"##,
        chrome = chrome,
        width = width,
        results = list,
        home = portal_home(mode),
        news = href("http://home.netscape.com/news", mode),
        mail = mail_url(mode),
        dir = href("http://directory.netscape.com/", mode),
        people = search_url("People Finder", mode),
        yp = search_url("Yellow Pages", mode),
        download = software_ftp(mode),
        footer = String::new(),
    );
    let html = center_1999(html, newer);
    HttpResponse::ok(
        "text/html; charset=utf-8",
        html.into_bytes(),
        "startpage-netscape-search",
    )
    .with_header("Vary", "User-Agent")
}

// ═════════════════════════════════════════════════════════════════════════════
// Netscape newsreader -- live RSS wire in Netcenter / Netscape.com chrome
// ═════════════════════════════════════════════════════════════════════════════

async fn news_index(
    _state: &AppState,
    params: &HashMap<String, String>,
    mode: LinkMode,
    newer: bool,
    articles: &[NewsArticle],
) -> HttpResponse {
    let selected = params.get("cat").map(|s| s.as_str()).unwrap_or("");
    let mut cats: Vec<&str> = Vec::new();
    for a in articles {
        if !cats.iter().any(|c| c.eq_ignore_ascii_case(&a.category)) {
            cats.push(&a.category);
        }
    }
    let filtered: Vec<&NewsArticle> = articles
        .iter()
        .filter(|a| selected.is_empty() || a.category.eq_ignore_ascii_case(selected))
        .collect();
    let mut rail = String::new();
    for c in cats.iter().take(14) {
        rail.push_str(&format!(
            "<a href=\"{u}\">{c}</a><br>",
            u = news_url(c, mode),
            c = html_escape(c)
        ));
    }
    if rail.is_empty() {
        rail.push_str("<i>No feeds configured.</i>");
    }
    if newer {
        return news_page_2004(articles, mode);
    }
    let lead = filtered.first().copied();
    let lead_html = lead
        .map(|a| {
            let photo = if a.image_url.is_some() {
                format!(
                    "<a href=\"{u}\"><img src=\"{i}\" border=0 width=150 alt=\"Story photo\"></a><br>",
                    u = art_url(&a.id, mode),
                    i = story_image(&a.id, mode)
                )
            } else {
                String::new()
            };
            format!(
                "<table width=\"100%\" border=0 cellpadding=3 cellspacing=0><tr valign=top><td width=160>{photo}</td><td><font face=Arial size=4><b><a href=\"{u}\">{t}</a></b></font><br><font face=Arial size=2>{s}<br><font size=1 color=#666666>{src} &middot; {pubd}</font></font></td></tr></table><hr size=1 noshade>",
                photo = photo,
                u = art_url(&a.id, mode),
                t = html_escape(&a.title),
                s = html_escape(&a.summary),
                src = html_escape(&a.source_name),
                pubd = html_escape(&a.published)
            )
        })
        .unwrap_or_default();
    let mut rows = String::new();
    for a in filtered
        .iter()
        .filter(|a| lead.is_none_or(|l| l.id != a.id))
        .take(30)
    {
        rows.push_str(&format!(
            "<p><font face=Arial size=2><b><a href=\"{u}\">{t}</a></b> <font size=1 color=#666666>[{c} &middot; {s}]</font><br>{sm}</font></p>",
            u = art_url(&a.id, mode),
            t = html_escape(&a.title),
            c = html_escape(&a.category),
            s = html_escape(&a.source_name),
            sm = html_escape(&a.summary)
        ));
    }
    if rows.is_empty() && lead.is_none() {
        rows.push_str("<font face=Arial size=2>Headlines are refreshing. Please try again shortly.</font>");
    }
    let masthead = format!(r##"<table width=600 cellpadding=0 cellspacing=0 border=0><tr><td><a href="{home}"><img src="{bar}" WIDTH=579 HEIGHT=42 BORDER=0 ALT=Netcenter></a></td><td align=right valign=bottom><img src="{abc}" WIDTH=280 HEIGHT=30 BORDER=0 ALT="ABC NEWS.com"></td></tr></table>
<table width=600 cellpadding=3 cellspacing=0 border=0 bgcolor="#99CCCC"><tr><td><font face="Arial,Helvetica" size=4><b>The World Today</b></font> &nbsp; <font face="Arial,Helvetica" size=1>{date}</font></td><td align=right><font face=Arial size=1><a href="{home}">Home</a> | <a href="{search}">Net Search</a> | <a href="{mail}">WebMail</a></font></td></tr></table>"##,
            home = portal_home(mode),
            bar = asset_url("ns99_bar", mode),
            abc = asset_url("ns97_abc", mode),
            date = html_escape(&ns_today()),
            search = search_home(mode),
            mail = mail_url(mode)
        );
    let width = 600;
    let html = format!(r##"<HTML><HEAD><TITLE>Netscape News</TITLE></HEAD>
<BODY BGCOLOR="#ffffff" LINK="#000099" VLINK="#660066" TEXT="#000000" topmargin=0 leftmargin=0>
{masthead}
<table width={width} cellpadding=6 cellspacing=0 border=0><tr valign=top>
<td><font face=Arial size=2>{lead}{rows}</font><hr size=1 noshade><font face=Arial size=1>Today's headlines from the Netscape newswire. <a href="{home}">Back to Netcenter</a>.</font></td>
<td width=150 bgcolor=#99CCCC><font face="Arial,Helvetica" size=2><b>Sections</b><br>{rail}<hr size=1><b>Front Page</b><br><a href="{news}">All Sections</a><br><br><b>E-mail</b><br><a href="{mail}">Check WebMail</a><br><a href="{signup}">Sign up</a><br><br><b>Software</b><br><a href="{download}">Browsers &amp; Shareware</a></font></td></tr></table>
{footer}
</BODY></HTML>"##,
        masthead = masthead,
        width = width,
        lead = lead_html,
        rows = rows,
        rail = rail,
        home = portal_home(mode),
        news = href("http://home.netscape.com/news", mode),
        mail = mail_url(mode),
        signup = signup_url(mode),
        download = software_ftp(mode),
        footer = String::new(),
    );
    let html = center_1999(html, newer);
    HttpResponse::ok(
        "text/html; charset=utf-8",
        html.into_bytes(),
        "startpage-netscape-news",
    )
    .with_header("Vary", "User-Agent")
}

async fn article_page(
    state: &AppState,
    art: &NewsArticle,
    mode: LinkMode,
    newer: bool,
) -> HttpResponse {
    let paragraphs = get_or_fetch_article_paragraphs(state, art).await;
    if newer {
        let all = ensure_feeds_fresh(state).await;
        return article_page_2004(art, &paragraphs, &all, mode);
    }
    let mut body = String::new();
    for p in &paragraphs {
        body.push_str(&format!(
            "<p><font face=\"Times New Roman, Times\" size=3>{p}</font></p>\r\n",
            p = html_escape(p)
        ));
    }
    if body.is_empty() {
        body.push_str(&format!(
            "<p><font face=\"Times New Roman, Times\" size=3>{s}</font></p>",
            s = html_escape(&art.summary)
        ));
    }
    let photo = if art.image_url.is_some() {
        format!(
            "<p><img src=\"{i}\" border=0 alt=\"Story photo\"></p>",
            i = story_image(&art.id, mode)
        )
    } else {
        String::new()
    };
    let masthead = format!(r##"<table width=600 cellpadding=0 cellspacing=0 border=0><tr><td><a href="{home}"><img src="{bar}" WIDTH=579 HEIGHT=42 BORDER=0 ALT=Netcenter></a></td></tr></table>
<table width=600 cellpadding=3 cellspacing=0 border=0 bgcolor="#99CCCC"><tr><td><font face="Arial,Helvetica" size=4><b>Netcenter News</b></font></td><td align=right><font face=Arial size=1><a href="{back}">&lt;&lt; Back to Headlines</a> | <a href="{search}">Net Search</a> | <a href="{mail}">WebMail</a></font></td></tr></table>"##,
            home = portal_home(mode),
            bar = asset_url("ns99_bar", mode),
            back = news_url("", mode),
            search = search_home(mode),
            mail = mail_url(mode)
        );
    let width = 600;
    let panel = "#FFFFFF";
    let html = format!(r##"<HTML><HEAD><TITLE>{title}</TITLE></HEAD>
<BODY BGCOLOR="#ffffff" LINK="#000099" VLINK="#660066" TEXT="#000000" topmargin=0 leftmargin=0>
{masthead}
<table width={width} cellpadding=8 cellspacing=0 border=0 bgcolor={panel}><tr><td>
<font face=Arial size=1 color=#990000><b>{cat} &middot; {src}</b></font><br>
<font face=Arial size=5><b>{title}</b></font><br>
<font face=Arial size=2 color=#555555>{author} &middot; {pubd}</font>
<hr size=1 noshade>{photo}{body}
<hr size=1 noshade>
<font face=Arial size=2>&raquo; <a href="{orig}"><b>Read the original page (Raw Live / Browservice)</b></a><br>
&raquo; <a href="{back}"><b>Return to Netscape News</b></a> &middot; <a href="{search}"><b>Net Search</b></a></font>
</td></tr></table>
{footer}
</BODY></HTML>"##,
        title = html_escape(&art.title),
        masthead = masthead,
        width = width,
        panel = panel,
        cat = html_escape(&art.category),
        src = html_escape(&art.source_name),
        author = html_escape(&art.author),
        pubd = html_escape(&art.published),
        photo = photo,
        body = body,
        orig = href(&art.url, mode),
        back = news_url("", mode),
        search = search_home(mode),
        footer = String::new(),
    );
    let html = center_1999(html, newer);
    HttpResponse::ok(
        "text/html; charset=utf-8",
        html.into_bytes(),
        "startpage-netscape-article",
    )
    .with_header("Vary", "User-Agent")
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Neither era's page may explain itself: served copy must not admit that the site
    /// is a reconstruction. Phrases are joined at run time so this test cannot match its
    /// own source, and comment lines are exempt because they are not page copy.
    #[test]
    fn top_story_headline_fits_the_slot() {
        assert_eq!(fit_headline_2004("Short title", HEADLINE_FIT_2004), "Short title");
        let long = "China earthquake kills 61 as rescuers search for survivors in freezing weather";
        let f = fit_headline_2004(long, HEADLINE_FIT_2004);
        assert!(f.chars().count() <= HEADLINE_FIT_2004 + 3, "{f}");
    assert!(HEADLINE_FIT_2004 + 3 <= 41, "must fit the line the capture used");
        assert!(f.ends_with("...") && f.starts_with("China earthquake"), "{f}");
        assert!(!fit_headline_2004(long, HEADLINE_FIT_2004).contains(" rescuers"), "cut at a word");
    }
    #[test]
    fn served_copy_never_breaks_the_fourth_wall() {
        let src = include_str!("netscape_home.rs");
        let banned: Vec<String> = [
            ("Period ", "advertisement"),
            ("Period ", "promotion"),
            ("from the ", "archive"),
            ("Layout ", "adapted"),
            ("as archived ", "12 June"),
            ("emulated ", "startpage"),
            ("live ", "RSS"),
            ("period ", "layout"),
            ("feed ", "settings"),
            ("this ", "node"),
        ]
        .iter()
        .map(|(a, b)| a.to_string() + b)
        .collect();
        let mut hits: Vec<(usize, String)> = Vec::new();
        for (n, line) in src.lines().enumerate() {
            let st = line.trim_start();
            if st.starts_with("//") {
                continue;
            }
            let low = st.to_ascii_lowercase();
            for phrase in &banned {
                if low.contains(&phrase.to_ascii_lowercase()) {
                    hits.push((n + 1, phrase.clone()));
                }
            }
        }
        assert!(
            hits.is_empty(),
            "served copy reveals the reconstruction at lines {:?} of this file",
            hits
        );
    }


    #[test]
    fn archived_assets_are_gifs() {
        for name in [
            "ns99_bar",
            "ns98_ad",
            "ns97_abc",
            "ns04_logo",
            "ns04_netcenter",
            "ns04_news",
            "ns03_box",
            "ns04_ad",
        ] {
            let bytes = asset(name).unwrap_or_else(|| panic!("missing asset {name}"));
            assert!(
                bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
                "{name} is not a GIF"
            );
            assert!(bytes.len() > 1000, "{name} looks truncated");
        }
        assert!(asset("nope").is_none());
        assert!(asset("").is_none());
    }

    #[test]
    fn ie6_rotator_uses_normal_flow() {
        let mut doc = NS2004_HTML.to_string();
        fix_ie6_rotator(&mut doc);
        assert!(doc.contains("<!--[if IE 6]>"));
        assert!(doc.contains("#main1 { position:static;"));
        assert!(doc.contains("id=rwRotatorSpacer"));
    }

    #[test]
    fn era_follows_the_declared_os_generation() {
        assert!(!netscape_era_2004("Mozilla/4.0 (compatible; MSIE 5.0; Windows 98)"));
        assert!(!netscape_era_2004("Mozilla/4.0 (compatible; MSIE 5.5; Windows NT 4.0)"));
        assert!(!netscape_era_2004(
            "Mozilla/4.0 [en] (X11; U; OpenDarwin 1.3.1; PPC)"
        ));
        assert!(!netscape_era_2004(""));
        assert!(netscape_era_2004("Mozilla/4.0 (compatible; MSIE 6.0; Windows NT 5.1)"));
        assert!(netscape_era_2004("Mozilla/5.0 (Windows NT 10.0; Win64; x64)"));
        assert!(netscape_era_2004("Mozilla/5.0 (X11; Linux i686)"));
    }

    #[test]
    fn dateline_carries_a_full_year() {
        let d = ns_today();
        let year: String = d.chars().rev().take_while(|c| c.is_ascii_digit()).collect();
        assert!(year.len() == 4, "{d}");
        assert!(year.parse::<i32>().unwrap() > 1995, "{d}");
        assert!(d.contains(" - "), "{d}");
    }

    #[test]
    fn module_stories_survive_an_empty_wire() {
        let none: Vec<NewsArticle> = Vec::new();
        assert!(module_stories(&none, &["news"], 3, 0).is_empty());
    }

    #[test]
    fn urls_are_escaped_and_stay_on_the_node() {
        let q = search_url("a b\"c", LinkMode::ForwardProxy);
        assert!(
            q.starts_with("http://search.netscape.com/ns/search?fromPage="),
            "{q}"
        );
        assert!(q.contains("&query=a+b%22c"), "{q}");
        assert!(!q.contains(' '), "{q}");
        assert!(!q.contains('"'), "{q}");
        let a = art_url("x/y", LinkMode::WebPortal);
        assert!(a.starts_with("/_proxy/http://home.netscape.com/article?id="), "{a}");
        assert!(a.contains("x%2Fy"), "{a}");
        assert_eq!(mail_url(LinkMode::ForwardProxy), "http://www.aol.com/netmail");
        assert_eq!(mail_url(LinkMode::WebPortal), "/__retroweb__/webmail/aol");
        assert_eq!(
            signup_url(LinkMode::WebPortal),
            "/__retroweb__/webmail/aol/signup"
        );
    }

    #[test]
    fn channel_lists_are_the_archived_ones() {
        assert!(CHANNELS_1999.iter().any(|(n, _)| *n == "Netscape"));
        assert!(CHANNELS_1999.iter().any(|(n, _)| *n == "News"));
        assert!(CHANNELS_1999
            .iter()
            .any(|(n, _)| *n == "Computing & Internet"));
        assert!(CHANNELS_2004.contains(&"Gadgets & Tech"));
        assert!(CHANNELS_2004.contains(&"Love & Personals"));
        assert!(TOOLS_2004.contains(&"Browser Central"));
        assert!(FIND_IT_1999.contains(&"Yellow Pages"));
        assert!(ENGINES_1999.contains(&"AltaVista"));
    }

    #[test]
    fn the_browsers_own_search_url_is_canonical() {
        let u = search_url("Netscape 7.1", LinkMode::ForwardProxy);
        assert!(u.starts_with("http://search.netscape.com/ns/search?fromPage="), "{u}");
        assert!(u.contains("&query=Netscape+7.1"), "{u}");
        assert!(
            search_home(LinkMode::ForwardProxy).contains("/ns/search"),
            "search_home must use the browser endpoint path"
        );
        let portal = search_url("", LinkMode::WebPortal);
        assert!(portal.contains("/ns/search"), "{portal}");
        assert!(portal.contains("query="), "{portal}");
    }

    #[test]
    fn parameters_and_slots_are_read_case_insensitively() {
        let mut p = HashMap::new();
        p.insert("fromPage".to_string(), "NSCPToolbarNS".to_string());
        p.insert("QUERY".to_string(), "netscape 8".to_string());
        assert_eq!(param(&p, "frompage").map(|s| s.as_str()), Some("NSCPToolbarNS"));
        assert_eq!(param(&p, "query").map(|s| s.as_str()), Some("netscape 8"));
        assert_eq!(param(&p, "searchstring"), None);
        assert_eq!(
            from_page_label("NSCPToolbarNS"),
            Some("the Netscape browser search toolbar")
        );
        assert_eq!(from_page_label("NSCPTop"), Some("the Netscape.com search box"));
        assert_eq!(from_page_label("NSCPNetcenter"), Some("the Netscape site search"));
        assert_eq!(from_page_label(""), None);
        assert_eq!(from_page_label("google"), None);
    }
}
