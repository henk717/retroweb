//! Local AIM Today and in-client promotional banner.
//! Layout and the cropped masthead are based on the 2001 archived Today page.
use super::{fetch_live_weather, form_target, href, msn_2003_date, parse_query, url_encode, webmail_href};
use crate::config::AppState;
use crate::html_retro::LinkMode;
use crate::http_wire::{html_escape, HttpResponse, ParsedRequest};
use crate::rss_feeds::ensure_feeds_fresh;

const TODAY: &str = "http://aimtoday.aol.com/today/aimtoday.adp";

/// Handle only the known AIM routes, leaving unrelated AOL/AIM URLs alone.
pub(super) async fn route(state: &AppState, host: &str, path_and_query: &str, req: &ParsedRequest, mode: LinkMode) -> Option<HttpResponse> {
    let (path, query) = path_and_query.split_once('?').unwrap_or((path_and_query, ""));
    let path = path.to_ascii_lowercase();
    let today_host = host.eq_ignore_ascii_case("aimtoday.aol.com");
    let banner_host = host.eq_ignore_ascii_case("www.aim.com") || host.eq_ignore_ascii_case("aim.com");
    let is_today = today_host && path == "/today/aimtoday.adp";
    let is_banner = banner_host && path == "/redirects/inclient/aim_uac.adp";
    let is_header = today_host && path == "/today/retroweb/today-header.gif";
    let is_logo = banner_host && path == "/redirects/inclient/retroweb-banner.gif";
    if !(is_today || is_banner || is_header || is_logo) { return None; }
    if !req.method.eq_ignore_ascii_case("GET") && !req.method.eq_ignore_ascii_case("HEAD") {
        return Some(HttpResponse::retro_error(405,"Method Not Allowed","Method Not Allowed","This page accepts GET and HEAD requests."));
    }
    if is_header { return Some(HttpResponse::ok("image/gif", include_bytes!("../assets/aim-today/today_header.gif").to_vec(), "aim-today-asset")); }
    if is_logo { return Some(HttpResponse::ok("image/gif", include_bytes!("../assets/aim-today/retroweb_banner.gif").to_vec(), "aim-banner-asset")); }
    let params = parse_query(query);
    if is_banner {
        // The original .adp returned an HTML ad container. Keep this as HTML,
        // not an image or redirect; AIM embeds it as a small browser control.
        let width = params.iter().find(|(k,_)| k.eq_ignore_ascii_case("width")).and_then(|(_,v)|v.parse::<u32>().ok()).unwrap_or(120).clamp(1, 1024);
        let height = params.iter().find(|(k,_)| k.eq_ignore_ascii_case("height")).and_then(|(_,v)|v.parse::<u32>().ok()).unwrap_or(90).clamp(1, 1024);
        let iw = 120u32.min(width).min(height.saturating_mul(2)).max(1);
        let ih = (iw / 2).max(1);
        let img = html_escape(&href("http://www.aim.com/redirects/inclient/retroweb-banner.gif",mode));
        let link = html_escape(&href("http://www.retroweb.org/",mode));
        let html = format!(r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 4.01 Transitional//EN"><html><head><title>RetroWeb</title></head><body bgcolor="#FFFFFF" topmargin="0" leftmargin="0" marginwidth="0" marginheight="0"><table width="100%" height="100%" border="0" cellspacing="0" cellpadding="0"><tr><td align="center" valign="middle"><a href="{link}" target="_blank"><img src="{img}" width="{iw}" height="{ih}" border="0" alt="RetroWeb"></a></td></tr></table></body></html>"##);
        return Some(HttpResponse::ok("text/html; charset=utf-8",html.into_bytes(),"aim-inclient-banner"));
    }
    let city: String = params.get("city").map(|s|s.trim()).filter(|s|!s.is_empty()).unwrap_or("Zurich").chars().filter(|c| !c.is_control()).take(100).collect();
    let articles = ensure_feeds_fresh(state).await;
    let weather = fetch_live_weather(state, &city).await;
    let mut headlines = String::new();
    for a in articles.iter().take(4) {
        let url = href(&format!("http://www.aol.com/news?id={}",url_encode(&a.id)),mode);
        headlines.push_str(&format!("&bull; <a href=\"{}\" target=\"_blank\">{}</a><br>",html_escape(&url),html_escape(&a.title)));
    }
    if headlines.is_empty() { headlines.push_str("Headlines are temporarily unavailable."); }
    let (weather_action, weather_hidden)=form_target(TODAY,mode);
    let header=html_escape(&href("http://aimtoday.aol.com/today/retroweb/today-header.gif",mode));
    let news=html_escape(&href("http://www.aol.com/news",mode));
    let mail=html_escape(&webmail_href("aol","http://www.aol.com/netmail",mode));
    let search=html_escape(&href("http://www.google.com/",mode));
    let community=html_escape(&href("http://www.retroweb.org/guestbook.html",mode));
    let home=html_escape(&href("http://www.aol.com/",mode));
    let html=format!(r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 4.01 Transitional//EN">
<html><head><title>AIM Today</title><meta http-equiv="Content-Type" content="text/html; charset=utf-8"></head>
<body bgcolor="#FFE5D2" text="#000000" link="#003399" vlink="#663399" topmargin="0" leftmargin="0" marginwidth="0" marginheight="0">
<table width="500" cellspacing="0" cellpadding="0" border="0" bgcolor="#FFE5D2"><tr><td colspan="2"><table width="500" cellspacing="0" cellpadding="0" border="0"><tr><td><img src="{header}" width="106" height="40" alt="AIM Today" border="0"></td><td align="right"><font face="Arial" size="2" color="#7E007E"><b>{date}</b>&nbsp;&nbsp;</font></td></tr></table></td></tr><tr><td colspan="2" bgcolor="#AE4E12" height="2"></td></tr>
<tr valign="top"><td width="316"><table width="100%" cellpadding="6" cellspacing="4" border="0"><tr><td bgcolor="#FFFCE5"><font face="Arial" size="2" color="#7E007E"><b>What's New Today</b></font><br><font face="Arial" size="2">{headlines}<a href="{news}" target="_blank">More news &raquo;</a></font></td></tr><tr><td><font face="Arial" size="2"><b>Stay in touch</b><br><a href="{mail}" target="_blank">Check AOL Mail</a> &nbsp; | &nbsp; <a href="{community}" target="_blank">Visit the Guestbook</a><br><a href="{search}" target="_blank">Search the Web</a> &nbsp; | &nbsp; <a href="{home}" target="_blank">AOL.com</a></font></td></tr></table></td>
<td width="184"><table width="100%" cellpadding="5" cellspacing="4" border="0"><tr><td bgcolor="#DCFF4A"><font face="Arial" size="2" color="#990000"><b>Weather</b></font><br><font face="Arial" size="1"><b>{location}</b><br>{temperature} &deg;C &nbsp; {condition}</font><form action="{weather_action}" method="GET">{weather_hidden}<input type="text" name="city" size="12" value="{city}"><input type="submit" value="Go"></form></td></tr><tr><td bgcolor="#DCFF4A"><font face="Arial" size="2" color="#990000"><b>Explore</b></font><br><font face="Arial" size="1"><a href="{news}" target="_blank">News</a> &nbsp; <a href="{mail}" target="_blank">Mail</a><br><a href="{search}" target="_blank">Search</a> &nbsp; <a href="{community}" target="_blank">People</a></font></td></tr></table></td></tr></table></body></html>"##,
        date=html_escape(&msn_2003_date()),location=html_escape(&weather.location),temperature=html_escape(&weather.temp_c),condition=html_escape(&weather.condition),city=html_escape(&city),weather_action=html_escape(&weather_action));
    Some(HttpResponse::ok("text/html; charset=utf-8",html.into_bytes(),"aim-today"))
}
