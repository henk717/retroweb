//! Local stand-in for the 2006 Xfire client ad banner
//! (`http://cs.xfire.com/xf/adserver.php`). The Xfire 1.x client embeds a small
//! ad control in its main window and polls this endpoint for it; the real ad
//! network is long gone, and a RetroWeb build should never ship ads for anyone
//! else. The container mirrors the AIM in-client banner: an inert HTML page
//! with the RetroWeb logo linking to the project homepage, plus the same
//! bundled GIF served from the same host.
use super::{href, parse_query};
use crate::config::AppState;
use crate::html_retro::LinkMode;
use crate::http_wire::{html_escape, HttpResponse, ParsedRequest};

const AD_PATH: &str = "/xf/adserver.php";
const GIF_PATH: &str = "/xf/retroweb-banner.gif";

/// Handle only the known ad routes on `cs.xfire.com`; anything else on the
/// host is left to the normal pipeline, exactly like the AIM banner routes.
/// Query parameters are not reflected in the page.
pub(super) async fn route(state: &AppState, host: &str, path_and_query: &str, req: &ParsedRequest, mode: LinkMode) -> Option<HttpResponse> {
    let _ = state;
    if !host.eq_ignore_ascii_case("cs.xfire.com") { return None; }
    let (path, query) = path_and_query.split_once('?').unwrap_or((path_and_query, ""));
    let path = path.to_ascii_lowercase();
    let is_ad = path == AD_PATH;
    let is_logo = path == GIF_PATH;
    if !is_ad && !is_logo { return None; }
    if !req.method.eq_ignore_ascii_case("GET") && !req.method.eq_ignore_ascii_case("HEAD") {
        return Some(HttpResponse::retro_error(405, "Method Not Allowed", "Method Not Allowed", "This page accepts GET and HEAD requests."));
    }
    if is_logo {
        return Some(HttpResponse::ok("image/gif", include_bytes!("../assets/aim-today/retroweb_banner.gif").to_vec(), "xfire-banner-asset"));
    }
    // The original adserver returned a small HTML ad container. Keep it as
    // HTML, not an image or redirect; the client embeds it as a window control.
    let params = parse_query(query);
    let width = params.iter().find(|(k, _)| k.eq_ignore_ascii_case("width")).and_then(|(_, v)| v.parse::<u32>().ok()).unwrap_or(120).clamp(1, 1024);
    let height = params.iter().find(|(k, _)| k.eq_ignore_ascii_case("height")).and_then(|(_, v)| v.parse::<u32>().ok()).unwrap_or(90).clamp(1, 1024);
    let iw = 120u32.min(width).min(height.saturating_mul(2)).max(1);
    let ih = (iw / 2).max(1);
    let img = html_escape(&href("http://cs.xfire.com/xf/retroweb-banner.gif", mode));
    let link = html_escape(&href("http://www.retroweb.org/", mode));
    let html = format!(r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 4.01 Transitional//EN"><html><head><title>RetroWeb</title></head><body bgcolor="#FFFFFF" topmargin="0" leftmargin="0" marginwidth="0" marginheight="0"><table width="100%" height="100%" border="0" cellspacing="0" cellpadding="0"><tr><td align="center" valign="middle"><a href="{link}" target="_blank"><img src="{img}" width="{iw}" height="{ih}" border="0" alt="RetroWeb"></a></td></tr></table></body></html>"##);
    Some(HttpResponse::ok("text/html; charset=utf-8", html.into_bytes(), "xfire-ad-server"))
}
