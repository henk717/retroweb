//! Core configurable pipeline & hybrid proxy router for RetroWeb:
//! Dispatches incoming connections across:
//! 1. HTTP/0.9, HTTP/1.0 & HTTP/1.1 Forward Proxy on `:8080` (`GET http://...`, `POST http://...`, `GET ftp://...`, `CONNECT`)
//! 2. Virtual Proxy-Only Port `:88` -> Browservice live viewport engine (with native browser address-bar redirects)
//! 3. Authentic 1998 Webmail & Signup (`hotmail.com`, `aol.com/netmail`, `prodigy.com/mail`, `mindspring.com/mail`)
//! 4. Dynamic Legacy Website Simulation Framework (`sim.retroweb.org` + `data/dynamic_sites/` + Rust `LegacySiteApp` plugins)
//! 5. Emulated 1990s Startpages (`msn.com`, `yahoo.com`, `google.com`, `prodigy.com`, `aol.com`, `mindspring.com`)
//! 6. Configurable Pipeline Order: `local_cache -> real_protoweb -> archive_org -> browservice -> raw_live`

use std::io;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use openssl::ssl::Ssl;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_openssl::SslStream;

use crate::browservice::is_guest_browser_capable;
use crate::config::{sanitize_era, AppState, BackendAddress, DomainMode, PipelineStage, RoutingMode};
use crate::html_retro::LinkMode;
use crate::http_wire::{
    html_escape, parse_query_params, read_http_request, write_http_response,
    write_http_response_ka, write_http_response_portal, write_http_response_legacy_tls, HttpResponse, ParsedRequest,
    TargetKind,
};
use crate::img_retro::{render_embedded_asset_gif, render_icon_16x16_gif};
use crate::local_sites::{serve_ftp_over_http, serve_local_site};
use crate::mail_server::MailProvider;
use crate::protoweb_upstream::{
    fetch_from_real_protoweb, is_cab_url, load_stale_cab, request_cache_read_safe, request_cache_write_safe, store_protoweb_cache, ProtoWebResult,
};
use crate::startpages::{classify_host, google_path_not_emulated, live_search_path_not_emulated, resolve_active_startpage, serve_emulated_startpage, StartpageKind};
use crate::throttle::ModemProfile;
use crate::wayback::{fetch_wayback_or_cache, WaybackPayload};
use crate::web_ui::handle_web_ui_or_api;
use crate::webmail::{handle_webmail_http, match_webmail_route};

/// Locally generated startpages are the one class of page that never passes
/// through the pipeline's own `/_proxy/` rewriting -- the HTML comes out of this
/// node rather than out of an archive fetch.  In Web Portal mode that left their
/// root-relative and absolute references (`/search?q=`, `images/title.gif`,
/// `<A HREF=http://channels.netscape.com/...>`, `/assets/ch_div.gif`) pointing at
/// our own origin, so a search box or a clicked link escaped the portal and 404'd.
///
/// Rewrite those pages with the very same helper real proxied pages use, so both
/// behave identically.  Only the kinds whose templates still carry period-relative
/// markup are converted; MSN/Yahoo/AOL already build `/_proxy/` URLs themselves and
/// re-running the rewriter over them buys nothing.  Forward-proxy mode is untouched
/// -- clients there resolve those references against the host line themselves.
fn portalize_startpage(
    mut resp: HttpResponse,
    kind: StartpageKind,
    mode: LinkMode,
    page_url: &str,
) -> HttpResponse {
    if mode != LinkMode::WebPortal {
        return resp;
    }
    if !matches!(kind, StartpageKind::Google | StartpageKind::Netscape) {
        return resp;
    }
    if !resp.content_type.contains("text/html") || resp.stream_download.is_some() {
        return resp;
    }
    if let Some(html) = portalize_startpage_html(
        &String::from_utf8_lossy(&resp.body).into_owned(),
        page_url,
        mode,
    ) {
        resp.body = html.into_bytes();
    }
    resp
}

/// Pure part of [`portalize_startpage`]: returns the rewritten document, or `None`
/// when nothing needed changing (the caller then keeps the original bytes).
fn portalize_startpage_html(html: &str, page_url: &str, mode: LinkMode) -> Option<String> {
    if mode != LinkMode::WebPortal {
        return None;
    }
    let out = crate::html_retro::rewrite_html_attributes(html, page_url, mode);
    if out == html { None } else { Some(out) }
}

/// True when the connected socket is on the local network: loopback, the
/// private ranges, link-local and IPv6 unique-local.  This is deliberately the
/// ONLY thing the settings surface uses to decide where a visitor is; forwarded
/// headers are never consulted, because any client can write them.
pub(crate) fn peer_is_lan(peer: &str) -> bool {
    let ip = peer
        .trim()
        .parse::<std::net::SocketAddr>()
        .map(|a| a.ip())
        .or_else(|_| peer.trim().parse::<std::net::IpAddr>());
    match ip.ok() {
        Some(std::net::IpAddr::V4(v4)) => {
            let o = v4.octets();
            o[0] == 127
                || o[0] == 10
                || o[0] == 0
                || (o[0] == 172 && (16..=31).contains(&o[1]))
                || (o[0] == 192 && o[1] == 168)
                || (o[0] == 169 && o[1] == 254)
        }
        Some(std::net::IpAddr::V6(v6)) => {
            if v6.is_loopback() {
                return true;
            }
            // A v4 peer seen through a v6 socket is judged on its v4 address.
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return peer_is_lan(&mapped.to_string());
            }
            let s = v6.segments();
            (s[0] & 0xfe00) == 0xfc00 || s[0] == 0xfe80
        }
        None => false,
    }
}

/// The settings page itself, as opposed to the API routes it calls.
pub(crate) fn is_admin_page(path_and_query: &str) -> bool {
    path_and_query == "/_admin"
        || path_and_query.starts_with("/_admin?")
        || path_and_query.starts_with("/_admin/")
}

/// Flip the studio's LAN flag literal so its script hides the operator tabs.
pub(crate) fn mark_off_lan(body: &[u8]) -> Vec<u8> {
    const ON: &[u8] = b"window.__retroweb_lan = 1;";
    const OFF: &[u8] = b"window.__retroweb_lan = 0;";
    let mut out = Vec::with_capacity(body.len());
    let mut i = 0;
    while i < body.len() {
        if body[i..].starts_with(ON) {
            out.extend_from_slice(OFF);
            i += ON.len();
        } else {
            out.push(body[i]);
            i += 1;
        }
    }
    out
}

trait InterceptStream: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send {}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send> InterceptStream for T {}

const FIRST_ARCHIVE_YEAR_PORT: u16 = 1996;
const LAST_ARCHIVE_YEAR_PORT: u16 = 2026;

fn archive_year_for_port(port: u16) -> Option<String> {
    (FIRST_ARCHIVE_YEAR_PORT..=LAST_ARCHIVE_YEAR_PORT)
        .contains(&port)
        .then(|| port.to_string())
}

// Match the portal dispatcher: archive-year ports take precedence.
fn is_browservice_port_url(raw: &str, enabled: bool, port: u16) -> bool {
    if !enabled || archive_year_for_port(port).is_some() { return false; }
    url::Url::parse(raw).ok().is_some_and(|u| (u.scheme() == "http" || u.scheme() == "https") && u.host_str().is_some() && u.port() == Some(port))
}

fn parse_host_authority(authority: &str) -> Option<(String, Option<u16>)> {
    let parsed = url::Url::parse(&format!("http://{}", authority.trim())).ok()?;
    if !parsed.username().is_empty() || parsed.password().is_some() || parsed.path() != "/" {
        return None;
    }
    Some((parsed.host_str()?.to_ascii_lowercase(), parsed.port()))
}

pub async fn handle_client_connection(stream: TcpStream, peer_addr: String, state: Arc<AppState>) {
    handle_connection_mode(stream, peer_addr, state, false).await;
}

pub async fn handle_transparent_client_connection(
    stream: TcpStream,
    peer_addr: String,
    state: Arc<AppState>,
) {
    handle_connection_mode(stream, peer_addr, state, true).await;
}

tokio::task_local! {
    static REQUEST_EGRESS: serial_nat::egress::EgressPolicy;
}

pub(crate) fn request_egress() -> serial_nat::egress::EgressPolicy {
    REQUEST_EGRESS.try_with(Clone::clone).unwrap_or_default()
}

async fn current_egress(state: &AppState) -> serial_nat::egress::EgressPolicy {
    let retro_only = state.settings.read().await.retro_services_only;
    state.load_egress_policy(retro_only).await
}

fn is_gateway_host(req: &ParsedRequest, gateway_ip: Option<std::net::IpAddr>) -> bool {
    req.host_without_port().is_none_or(|host| {
        host.trim_end_matches('.').eq_ignore_ascii_case("localhost")
            || host.trim_matches(|c| c == '[' || c == ']').parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback() || Some(ip) == gateway_ip)
    })
}

async fn handle_connection_mode(stream: TcpStream, peer_addr: String, state: Arc<AppState>, transparent_http: bool) {
    // A normal HTTP connection has no PPP session binding. Check actual live
    // egress only at the outbound operation, never at accept or for portals.
    let policy = if transparent_http {
        let configured = current_egress(&state).await;
        let tracked = stream.peer_addr().ok().zip(stream.local_addr().ok()).and_then(|(peer, local)| serial_nat::tcp::connection_policy(peer, local));
        match (configured, tracked) {
            (serial_nat::egress::EgressPolicy::RetroOnly, _) => serial_nat::egress::EgressPolicy::RetroOnly,
            (serial_nat::egress::EgressPolicy::Socks5(list), Some(serial_nat::egress::EgressPolicy::Socks5(selected))) if selected.iter().all(|p| list.contains(p)) => serial_nat::egress::EgressPolicy::Socks5(selected),
            (serial_nat::egress::EgressPolicy::Direct, Some(policy)) => policy,
            (serial_nat::egress::EgressPolicy::Direct, None) => serial_nat::egress::EgressPolicy::Direct,
            _ => serial_nat::egress::EgressPolicy::RetroOnly,
        }
    } else { serial_nat::egress::EgressPolicy::Direct };
    REQUEST_EGRESS.scope(policy, handle_connection_with_egress(stream, peer_addr, state, transparent_http)).await;
}

async fn handle_connection_with_egress(
    mut stream: TcpStream,
    peer_addr: String,
    state: Arc<AppState>,
    transparent_http: bool,
) {
    let _ = stream.set_nodelay(true);
    if transparent_http {
        match read_ppp_https_identity(&mut stream).await {
            Ok(Some(mut host)) => {
                // An IP in the private frame means no DNS identity was available.
                // Try SNI first; otherwise use the experimental wildcard fallback.
                let mut unknown_host = host.parse::<std::net::Ipv4Addr>().is_ok();
                if unknown_host {
                    if let Ok(Some(sni)) = peek_transparent_tls_sni(&stream).await {
                        host = sni;
                        unknown_host = false;
                    }
                }
                let settings = state.settings.read().await;
                if !settings.https_interception_enabled {
                    tracing::info!(%peer_addr, "transparent HTTPS rejected: interception disabled");
                    return;
                }
                let allow_sslv3 = settings.https_sslv3_enabled;
                let allow_export40 = settings.https_export40_enabled;
                drop(settings);
                handle_connect_mitm(stream, &host, peer_addr, state, allow_sslv3, allow_export40, unknown_host).await;
                return;
            }
            Ok(None) => {}
            Err(error) => {
                tracing::debug!(%error, %peer_addr, "invalid PPP HTTPS metadata");
                return;
            }
        }
        match read_ppp_ftp_identity(&mut stream).await {
            Ok(Some((host,remote,bridge))) => {crate::ftp_ppp::serve(stream,state,host,remote,bridge).await;return;}
            Ok(None)=>{},
            Err(error)=>{tracing::debug!(%error, %peer_addr, "invalid PPP FTP metadata");return;}
        }
        match peek_transparent_tls_sni(&stream).await {
            Ok(Some(host)) => {
                let settings = state.settings.read().await;
                if !settings.https_interception_enabled { return; }
                let allow_sslv3 = settings.https_sslv3_enabled;
                let allow_export40 = settings.https_export40_enabled;
                drop(settings);
                handle_connect_mitm(stream, &host, peer_addr, state, allow_sslv3, allow_export40, false).await;
                return;
            }
            Ok(None) => {}
            Err(error) => {
                tracing::debug!(%error, %peer_addr, "transparent TLS inspection failed");
                return;
            }
        }
    }
    let ppp_connection = if transparent_http {
        stream.peer_addr().ok().zip(stream.local_addr().ok()).map(|(peer, local)| {
            serial_nat::tcp::track_http_connection(peer, local);
            (peer, local)
        })
    } else { None };
    let gateway_ip = stream.local_addr().ok().map(|addr| addr.ip());
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = tokio::io::BufReader::with_capacity(8192, read_half);

    for req_idx in 0..500usize {
        let Ok(Some(req)) =
            tokio::time::timeout(Duration::from_secs(30), read_http_request(&mut reader))
                .await
                .unwrap_or(Ok(None))
        else {
            return;
        };

        // HTTPS requests are terminated locally, then routed through the same RetroWeb
        // pipeline as ordinary HTTP. No raw CONNECT tunnel bypasses the router.
        if let TargetKind::Connect { authority } = &req.target {
            let (intercept_enabled, allow_sslv3, allow_export40) = {
                let settings = state.settings.read().await;
                (
                    settings.https_interception_enabled,
                    settings.https_sslv3_enabled,
                    settings.https_export40_enabled,
                )
            };
            if intercept_enabled {
                let Some((host, port)) = parse_host_authority(authority) else {
                    let resp = HttpResponse::retro_error(
                        400,
                        "Bad Request",
                        "Invalid CONNECT Authority",
                        "RetroWeb could not parse the requested HTTPS host.",
                    );
                    let _ = write_http_response(
                        &mut write_half,
                        &req.version,
                        &req.method,
                        &resp,
                        ModemProfile::Unlimited,
                    )
                    .await;
                    return;
                };
                if port.unwrap_or(443) != 443 {
                    let resp = HttpResponse::retro_error(
                        403,
                        "Forbidden",
                        "HTTPS Interception Port Restricted",
                        "RetroWeb HTTPS interception is limited to standard HTTPS port 443.",
                    );
                    let _ = write_http_response(
                        &mut write_half,
                        &req.version,
                        &req.method,
                        &resp,
                        ModemProfile::Unlimited,
                    )
                    .await;
                    return;
                }
                tracing::info!(
                    "HTTPS CONNECT accepted for {host}:{port_or_default} from {peer_addr}; interception enabled, SSLv3 enabled={allow_sslv3}",
                    port_or_default = port.unwrap_or(443),
                );
                if write_half
                    .write_all(
                        b"HTTP/1.1 200 Connection Established\r\nProxy-Agent: RetroWeb\r\n\r\n",
                    )
                    .await
                    .is_err()
                {
                    tracing::warn!(
                        "could not send HTTPS CONNECT success to {peer_addr} for {host}"
                    );
                    return;
                }
                let raw_read = reader.into_inner();
                if let Ok(reunited) = raw_read.reunite(write_half) {
                    handle_connect_mitm(
                        reunited,
                        &host,
                        peer_addr.clone(),
                        state.clone(),
                        allow_sslv3,
                        allow_export40,
                        false,
                    )
                    .await;
                }
                return;
            }

            let resp = HttpResponse::retro_error(
                501,
                "Not Implemented",
                "HTTPS Interception Disabled",
                "Enable HTTPS interception in RetroWeb settings and install the RetroWeb CA certificate from <code>http://&lt;proxy&gt;:8080/__retroweb__/ca</code>.",
            );
            let _ = write_http_response(
                &mut write_half,
                &req.version,
                &req.method,
                &resp,
                ModemProfile::Unlimited,
            )
            .await;
            return;
        }

        let keep_alive = req_idx < 499 && req.wants_keep_alive();
        let mut settings_snap = state.settings.read().await.clone();
        if settings_snap.retro_services_only || request_egress().restricted() { settings_snap.browservice_enabled = false; }
        let default_modem = settings_snap.modem_profile;
        let client_modem_override = req
            .cookie("rw_modem")
            .and_then(|s| ModemProfile::from_str_loose(&s));

        let (mut resp, via_label, log_url, effective_modem) = match &req.target {
            TargetKind::ForwardHttp {
                host,
                port,
                path_and_query,
                full_url,
                ..
            } => {
                state
                    .stats
                    .forward_proxy_requests
                    .fetch_add(1, Ordering::Relaxed);

                // Downloadable public HTTPS-interception CA certificate and instructions.
                if let Some(ca_resp) = try_serve_mitm_ca(&state, path_and_query) {
                    (
                        ca_resp,
                        "https-ca-download",
                        full_url.clone(),
                        ModemProfile::Unlimited,
                    )
                }
                // Universal internal `/__retroweb__/asset/*` & `/__retroweb__/icon/*` GIFs
                else if let Some(asset_resp) = try_serve_internal_asset(path_and_query) {
                    (asset_resp, "forward-proxy", full_url.clone(), default_modem)
                }
                // Reserved year ports force a direct Archive.org lookup, bypassing ProtoWeb.
                else if let Some(year) = archive_year_for_port(*port) {
                    let response = route_archive_year(
                        &state,
                        host,
                        path_and_query,
                        &year,
                        LinkMode::ForwardProxy,
                        &req.method,
                    )
                    .await;
                    (
                        response,
                        "archive-year-port",
                        full_url.clone(),
                        default_modem,
                    )
                }
                // Virtual Proxy-Only Port `:88` -> Browservice live interactive viewport!
                else if settings_snap.browservice_enabled
                    && *port == settings_snap.browservice_port
                    && !current_egress(&state).await.restricted()
                {
                    state.stats.browservice_hits.fetch_add(1, Ordering::Relaxed);
                    let r = state
                        .browservice
                        .handle_proxy_request(
                            host,
                            settings_snap.browservice_port,
                            path_and_query,
                            &req,
                            &peer_addr,
                            LinkMode::ForwardProxy,
                            transparent_http,
                        )
                        .await;
                    (r, "browservice-88", full_url.clone(), ModemProfile::Unlimited)
                } else {
                    let r = route_retro_http(
                        &state,
                        host,
                        path_and_query,
                        &req,
                        &peer_addr,
                        LinkMode::ForwardProxy,
                        None,
                        None,
                        Some(full_url.clone()),
                    )
                    .await;
                    (r, "forward-proxy", full_url.clone(), default_modem)
                }
            }
            TargetKind::ForwardFtp {
                host,
                path,
                full_url,
            } => {
                state
                    .stats
                    .forward_proxy_requests
                    .fetch_add(1, Ordering::Relaxed);
                let _ = (host, path);
                let r = route_ftp_over_http(&state, full_url, &req, LinkMode::ForwardProxy).await;
                (r, "ftp-proxy", redact_ftp_url(full_url), default_modem)
            }
            TargetKind::Origin { path_and_query } => {
                // Direct ATA requests are public so remote adapters can resync.
                // Credentialed profiles require an unguessable bearer path,
                // which must never appear in the traffic log. The management
                // API below remains LAN/admin-only. Never expose this endpoint
                // through a guest's private transparent proxy listener.
                if path_and_query.starts_with(crate::ata_provision::PROFILE_PREFIX) {
                    let r = if !transparent_http {
                        crate::ata_provision::serve(&state, path_and_query, &req, gateway_ip).await
                    } else {
                        HttpResponse::error_json(404, "Not Found", "No such resource")
                            .with_header("Cache-Control", "no-store")
                    };
                    (r, "ata-provision", "/_ata/provision/[redacted].xml".into(), ModemProfile::Unlimited)
                }
                // Internal CA download/help is available without a trusted TLS connection.
                else if let Some(ca_resp) = try_serve_mitm_ca(&state, path_and_query) {
                    (
                        ca_resp,
                        "https-ca-download",
                        path_and_query.clone(),
                        ModemProfile::Unlimited,
                    )
                }
                // 0. Internal `/__retroweb__/asset/*`, `/__retroweb__/icon/*`, or `/__retroweb__/webmail/*`
                else if let Some(asset_resp) = try_serve_internal_asset(path_and_query) {
                    (
                        asset_resp,
                        "internal-asset",
                        path_and_query.clone(),
                        ModemProfile::Unlimited,
                    )
                } else if let Some((prov, sub_pq, prefix)) =
                    parse_studio_webmail_path(path_and_query)
                {
                    state.stats.webmail_hits.fetch_add(1, Ordering::Relaxed);
                    let r =
                        handle_webmail_http(prov, &sub_pq, &req, &state.mail_store, Some(&prefix))
                            .await;
                    (r, "webmail-studio", path_and_query.clone(), default_modem)
                }
                // 1a. Web Portal `/_go?_target=...` GET form dispatcher
                else if path_and_query.starts_with("/_go") {
                    let dest = build_web_portal_go_redirect(path_and_query);
                    let r = HttpResponse::redirect(dest.clone(), "portal-form");
                    (r, "web-frame", dest, ModemProfile::Unlimited)
                }
                // 1b. Web Portal `/_proxy/<url>` framed retro navigation
                else if let Some(proxied_raw) =
                    extract_web_proxy_target(&state, path_and_query, &req).await
                {
                    state
                        .stats
                        .web_portal_requests
                        .fetch_add(1, Ordering::Relaxed);
                    let modem = client_modem_override.unwrap_or(default_modem);
                    let era_override = req.cookie("rw_era").filter(|e| !e.eq_ignore_ascii_case("auto")).map(|e| sanitize_era(&e));
                    let mode_override = req
                        .cookie("rw_mode")
                        .and_then(|m| RoutingMode::from_str_loose(&m));
                    let r = dispatch_web_portal_proxy(
                        &state,
                        &proxied_raw,
                        &req,
                        &peer_addr,
                        era_override,
                        mode_override,
                    )
                    .await;
                    let modem = if is_browservice_port_url(&proxied_raw, settings_snap.browservice_enabled, settings_snap.browservice_port) {
                        ModemProfile::Unlimited
                    } else { modem };
                    (r, "web-frame", redact_ftp_url(&proxied_raw), modem)
                }
                // 2. Admin Studio API or Web UI routes (`/_api/...`, `/_admin/...`)
                else if path_and_query.starts_with("/_api/")
                    || path_and_query.starts_with("/_admin")
                {
                    /* The settings surface is an operator tool: it exists only
                     * for a socket that is physically on the local network.  A
                     * visitor from anywhere else is sent on to the game, and the
                     * API simply is not there for them.  Nothing they claim about
                     * their own address is consulted -- X-Forwarded-For,
                     * X-Real-IP and CF-Connecting-IP are client-controlled and a
                     * forwarder such as Cloudflare rewrites them -- so the single
                     * input is the accepted peer address. */
                    let r = if !transparent_http && peer_is_lan(&peer_addr) {
                        handle_web_ui_or_api(&state, path_and_query, &req).await
                    } else if is_admin_page(path_and_query)
                        && (req.method.eq_ignore_ascii_case("GET")
                            || req.method.eq_ignore_ascii_case("HEAD"))
                    {
                        HttpResponse::redirect("/", "admin-off-lan")
                    } else {
                        HttpResponse::error_json(404, "Not Found", "No such resource")
                    };
                    (
                        r,
                        "admin-api",
                        path_and_query.clone(),
                        ModemProfile::Unlimited,
                    )
                }
                // PPP's private listener passes origin-form requests here so arbitrary
                // Host headers use RetroWeb's routing pipeline, not the local admin shell.
                else if transparent_http {
                    if let Some((host, host_port)) =
                        req.header("host").and_then(parse_host_authority)
                    {
                        state
                            .stats
                            .forward_proxy_requests
                            .fetch_add(1, Ordering::Relaxed);
                        let full_url = match host_port {
                            Some(port) => format!("http://{host}:{port}{path_and_query}"),
                            None => format!("http://{host}{path_and_query}"),
                        };
                        let response = if settings_snap.browservice_enabled && host_port == Some(settings_snap.browservice_port) && !current_egress(&state).await.restricted() {
                            state.stats.browservice_hits.fetch_add(1, Ordering::Relaxed);
                            state.browservice.handle_proxy_request(&host, settings_snap.browservice_port,
                                path_and_query, &req, &peer_addr, LinkMode::ForwardProxy, true).await
                        } else if let Some(year) = host_port.and_then(archive_year_for_port)
                        {
                            route_archive_year(
                                &state,
                                &host,
                                path_and_query,
                                &year,
                                LinkMode::ForwardProxy,
                                &req.method,
                            )
                            .await
                        } else {
                            route_retro_http(
                                &state,
                                &host,
                                path_and_query,
                                &req,
                                &peer_addr,
                                LinkMode::ForwardProxy,
                                None,
                                None,
                                Some(full_url.clone()),
                            )
                            .await
                        };
                        (response, "transparent-http", full_url, default_modem)
                    } else {
                        (
                            HttpResponse::retro_error(
                                400,
                                "Bad Request",
                                "Missing Host Header",
                                "Transparent HTTP capture needs a Host header to route this request.",
                            ),
                            "transparent-http",
                            path_and_query.clone(),
                            default_modem,
                        )
                    }
                }
                // 3. Virtual-Host Retro Site if `Host:` header explicitly names an emulated startpage, webmail, dynamic site, or local site
                else if let Some(vhost) = resolve_origin_vhost(&state, &req, path_and_query, gateway_ip).await
                {
                    let r = route_retro_http(
                        &state,
                        &vhost,
                        path_and_query,
                        &req,
                        &peer_addr,
                        LinkMode::ForwardProxy,
                        None,
                        None,
                        None,
                    )
                    .await;
                    (
                        r,
                        "vhost",
                        format!("http://{vhost}{path_and_query}"),
                        default_modem,
                    )
                }
                // 4. Stray root-relative asset inside Web Portal iframe -> recover from `Referer: .../_proxy/<origin>/...`
                else if path_and_query != "/"
                    && !path_and_query.starts_with("/?")
                    && extract_origin_from_web_proxy_referer(&req).is_some()
                {
                    let origin = extract_origin_from_web_proxy_referer(&req).unwrap();
                    let recovered = format!("/_proxy/{origin}{path_and_query}");
                    if req.method.eq_ignore_ascii_case("POST") {
                        let target = format!("{origin}{path_and_query}");
                        let r = dispatch_web_portal_proxy(&state, &target, &req, &peer_addr, None, None).await;
                        let modem = if is_browservice_port_url(&target, settings_snap.browservice_enabled, settings_snap.browservice_port) {
                            ModemProfile::Unlimited
                        } else { client_modem_override.unwrap_or(default_modem) };
                        (r, "web-frame", redact_ftp_url(&target), modem)
                    } else {
                        let r = HttpResponse::redirect(recovered.clone(), "referer-recovery");
                        (r, "web-frame", recovered, ModemProfile::Unlimited)
                    }
                }
                // 5. Modern Browser Navigator & Admin Studio Shell (`/`)
                else {
                    let mut r = handle_web_ui_or_api(&state, path_and_query, &req).await;
                    /* The studio shell doubles as the player browser, so it is
                     * served off-LAN too -- but without the operator tabs.  This
                     * is presentation only; the hard gate is the /_api/ branch
                     * above, which the hidden tabs call into. */
                    if !peer_is_lan(&peer_addr) && r.source_tag == "web-studio" {
                        r.body = mark_off_lan(&r.body);
                    }
                    (
                        r,
                        "web-studio",
                        path_and_query.clone(),
                        ModemProfile::Unlimited,
                    )
                }
            }
            TargetKind::Connect { .. } => unreachable!(),
        };

        if req.method.eq_ignore_ascii_case("GET") && resp.status == 200
            && resp.content_type.to_ascii_lowercase().contains("html")
            && is_likely_document_navigation(&log_url, &req) {
            state.document_sources.record(&peer_addr, req.header("user-agent"), via_label == "web-frame", &log_url,
                resp.source_tag.starts_with("wayback-")).await;
        }

        if !log_url.contains("/__bv__/") || log_url.contains("/__bv__/dl/") {
            state
                .push_log(
                    peer_addr.clone(),
                    via_label,
                    &req.method,
                    log_url,
                    &resp.source_tag,
                    resp.status,
                    resp.body.len(),
                    effective_modem,
                )
                .await;
        }

        resp.ppp_connection = ppp_connection;
        let wire_modem = if transparent_http { ModemProfile::Unlimited } else { effective_modem };
        let result = if via_label == "web-frame" && wire_modem != ModemProfile::Unlimited {
            let peer = peer_addr.parse::<std::net::SocketAddr>().map(|a| a.ip().to_string()).unwrap_or_else(|_| peer_addr.clone());
            let browser = req.cookie("rw_browser").filter(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())).unwrap_or_default();
            let line = crate::throttle::portal_line(format!("{peer}/{browser}"));
            write_http_response_portal(&mut write_half, &req.version, &req.method, &resp, wire_modem, keep_alive, &line).await
        } else {
            write_http_response_ka(&mut write_half, &req.version, &req.method, &resp, wire_modem, keep_alive).await
        };
        match result
        {
            Ok(true) => {}
            _ => return,
        }
    }
}

/// Recognize only the Microsoft redirector targets known to lead to MSN.
fn is_ie_msn_home_redirect(host: &str, path_and_query: &str) -> bool {
    let host = host.trim_end_matches('.');
    let (path, query) = path_and_query.split_once('?').unwrap_or((path_and_query, ""));
    if host.eq_ignore_ascii_case("www.microsoft.com") && path.eq_ignore_ascii_case("/isapi/redir.dll") {
        return url::form_urlencoded::parse(query.as_bytes())
            .any(|(key, value)| key.eq_ignore_ascii_case("ar") && value.eq_ignore_ascii_case("msnhome"));
    }
    if host.eq_ignore_ascii_case("go.microsoft.com") && (path.eq_ignore_ascii_case("/fwlink/") || path.eq_ignore_ascii_case("/fwlink")) {
        return url::form_urlencoded::parse(query.as_bytes())
            .any(|(key, value)| key.eq_ignore_ascii_case("linkid") && value == "69157");
    }
    false
}

// Search Companion asks if its *locally installed* UI files changed. Never
// return an archive's HTML or arbitrary remote XML into this native component.
fn is_xp_search_companion_file(host: &str, path_and_query: &str, req: &ParsedRequest) -> bool {
    if !host.trim_end_matches('.').eq_ignore_ascii_case("sa.windows.com")
        || !matches!(req.method.as_str(), "GET" | "HEAD")
        || !req.header("user-agent").is_some_and(|ua| ua.eq_ignore_ascii_case("SCAgent")) { return false; }
    let path = path_and_query.split('?').next().unwrap_or("").to_ascii_lowercase();
    let Some(name) = path.strip_prefix("/sasearch/") else { return false };
    (name.ends_with(".xml") || name.ends_with(".xsl")) && !name.is_empty()
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
}

fn is_ie_search_page_redirect(host: &str, path_and_query: &str) -> bool {
    let host = host.trim_end_matches('.');
    let (path, query) = path_and_query.split_once('?').unwrap_or((path_and_query, ""));
    if host.eq_ignore_ascii_case("www.microsoft.com") && path.eq_ignore_ascii_case("/isapi/redir.dll") {
        return url::form_urlencoded::parse(query.as_bytes()).any(|(k,v)| k.eq_ignore_ascii_case("ar") && v.eq_ignore_ascii_case("iesearch"));
    }
    if host.eq_ignore_ascii_case("go.microsoft.com") && (path.eq_ignore_ascii_case("/fwlink/") || path.eq_ignore_ascii_case("/fwlink")) {
        return url::form_urlencoded::parse(query.as_bytes()).any(|(k,v)| k.eq_ignore_ascii_case("linkid") && v == "54896");
    }
    false
}

async fn resolve_origin_vhost(
    state: &AppState,
    req: &ParsedRequest,
    path_and_query: &str,
    gateway_ip: Option<std::net::IpAddr>,
) -> Option<String> {
    // The local gateway UI must not depend on remote filesystem discovery.
    if is_gateway_host(req, gateway_ip) { return None; }
    let h = req.host_without_port()?;
    if is_ie_msn_home_redirect(&h, path_and_query)
        || is_ie_search_page_redirect(&h, path_and_query)
        || is_xp_search_companion_file(&h, path_and_query, req)
        || classify_host(&h).is_some()
        || match_webmail_route(&h, path_and_query).is_some()
        || state.dynamic_sites.matches_host(&h).await
        || state.local_sites.resolve(&h).is_some()
    {
        Some(h)
    } else {
        None
    }
}

fn try_serve_mitm_ca(state: &AppState, path_and_query: &str) -> Option<HttpResponse> {
    let path = path_and_query.split('?').next().unwrap_or(path_and_query);
    match path {
        "/__retroweb__/ca.cer" => Some(
            HttpResponse::ok(
                "application/x-x509-ca-cert",
                state.mitm_authority.ca_certificate_der().to_vec(),
                "retroweb-https-ca",
            )
            .with_header(
                "Content-Disposition",
                "attachment; filename=\"retroweb-local-ca.cer\"",
            )
            .with_header("Cache-Control", "no-store")
            .with_header(
                "X-RetroWeb-CA-SHA256",
                state.mitm_authority.fingerprint_sha256(),
            ),
        ),
        "/__retroweb__/ca" | "/__retroweb__/ca/" => {
            let fingerprint = state.mitm_authority.fingerprint_sha256();
            let html = format!(
                "<!doctype html><html><head><meta charset=\"windows-1252\"><title>RetroWeb HTTPS CA</title></head><body><h1>RetroWeb HTTPS certificate</h1><p>Download the public CA certificate: <a href=\"/__retroweb__/ca.cer\">retroweb-local-ca.cer</a></p><p>SHA-256 fingerprint: <code>{fingerprint}</code></p><h2>Installing the certificate on Windows</h2><ol><li>Download and save the .cer file to your computer.</li><li>Double-click the downloaded certificate file to open it.</li><li>Click <b>Install Certificate...</b> to open the Certificate Import Wizard.</li><li>If asked to select a store location, choose <b>Local Machine</b> to install the certificate for all users, or <b>Current User</b> to install it for your account only. Click <b>Next</b> and approve any administrator prompt if required.</li><li>Select <b>Place all certificates in the following store</b>.</li><li>Click <b>Browse...</b>, select <b>Trusted Root Certification Authorities</b>, and click <b>OK</b>.</li><li>Click <b>Next</b>, then <b>Finish</b>.</li><li>If a security warning appears, verify that this is the correct RetroWeb CA certificate before confirming.</li><li>Windows should confirm that the certificate was imported successfully.</li><li>Close and restart your browser.</li></ol><p>Depending on your version of Windows, some wizard screens may look slightly different or be skipped.</p><p>Only import this certificate on machines you intend to trust through this proxy. It allows RetroWeb to issue certificates for sites seen by that machine.</p></body></html>"
            );
            Some(
                HttpResponse::ok(
                    "text/html; charset=windows-1252",
                    html.into_bytes(),
                    "retroweb-https-ca",
                )
                .with_header("Cache-Control", "no-store"),
            )
        }
        _ => None,
    }
}

fn try_serve_internal_asset(path_and_query: &str) -> Option<HttpResponse> {
    let path = path_and_query.split('?').next().unwrap_or(path_and_query);
    if let Some(name) = path
        .strip_prefix("/__retroweb__/asset/")
        .and_then(|s| s.strip_suffix(".gif"))
    {
        if let Some(gif) = render_embedded_asset_gif(name) {
            return Some(HttpResponse::ok("image/gif", gif, "retroweb-asset"));
        }
    }
    // Archived artwork from the Yahoo! captures (portal and webmail pages alike).
    if let Some(name) = path.strip_prefix("/__retroweb__/asset/") {
        if let Some(bytes) = crate::startpages::yahoo_asset(name) {
            let ty = if name.ends_with(".jpg") || name.ends_with(".jpeg") {
                "image/jpeg"
            } else {
                "image/gif"
            };
            return Some(HttpResponse::ok(ty, bytes, "yahoo-archive-asset"));
        }
    }
    if let Some(name) = path
        .strip_prefix("/__retroweb__/icon/")
        .and_then(|s| s.strip_suffix(".gif"))
    {
        return Some(HttpResponse::ok(
            "image/gif",
            render_icon_16x16_gif(name),
            "retroweb-icon",
        ));
    }
    None
}

fn parse_studio_webmail_path(path_and_query: &str) -> Option<(MailProvider, String, String)> {
    let rest = path_and_query.strip_prefix("/__retroweb__/webmail/")?;
    let (slug, tail) = match rest.find(['/', '?']) {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    let provider = match slug.to_ascii_lowercase().as_str() {
        "hotmail" | "msn" => MailProvider::Hotmail,
        "aol" | "netmail" => MailProvider::Aol,
        "prodigy" => MailProvider::Prodigy,
        "mindspring" => MailProvider::MindSpring,
        "yahoo" | "ymail" => MailProvider::Yahoo,
        _ => return None,
    };
    let sub_pq = if tail.starts_with('?') {
        format!("/{tail}")
    } else {
        tail.to_string()
    };
    let prefix = format!("/__retroweb__/webmail/{}", slug.to_ascii_lowercase());
    Some((provider, sub_pq, prefix))
}

fn provider_slug(p: MailProvider) -> &'static str {
    match p {
        MailProvider::Hotmail => "hotmail",
        MailProvider::Aol => "aol",
        MailProvider::Prodigy => "prodigy",
        MailProvider::MindSpring => "mindspring",
        MailProvider::Yahoo => "yahoo",
    }
}

fn build_web_portal_go_redirect(path_and_query: &str) -> String {
    let query = path_and_query.split_once('?').map(|(_, q)| q).unwrap_or("");
    let params = parse_query_params(query);
    let target = params
        .get("_target")
        .cloned()
        .unwrap_or_else(|| "http://www.msn.com/".to_string());
    let mut pairs = Vec::new();
    for (k, v) in params {
        if k == "_target" {
            continue;
        }
        let ek: String = url::form_urlencoded::byte_serialize(k.as_bytes()).collect();
        let ev: String = url::form_urlencoded::byte_serialize(v.as_bytes()).collect();
        pairs.push(format!("{ek}={ev}"));
    }
    if pairs.is_empty() {
        format!("/_proxy/{target}")
    } else if target.contains('?') {
        format!("/_proxy/{target}&{}", pairs.join("&"))
    } else {
        format!("/_proxy/{target}?{}", pairs.join("&"))
    }
}

async fn extract_web_proxy_target(
    state: &AppState,
    path_and_query: &str,
    req: &ParsedRequest,
) -> Option<String> {
    let rest = path_and_query.strip_prefix("/_proxy/")?;
    if rest.is_empty() {
        return Some(state.settings.read().await.default_startpage.clone());
    }

    // Some legacy pages emit an already-proxied, root-relative URL such as
    // `/_proxy/filename.php`. Recover its original host from the iframe's
    // Referer rather than treating `filename.php` as a hostname.
    Some(normalize_web_proxy_target(
        rest,
        extract_target_from_web_proxy_referer(req).as_deref(),
    ))
}

fn normalize_web_proxy_target(rest: &str, referer_target: Option<&str>) -> String {
    if let Some(r) = rest.strip_prefix("http:/") {
        format!("http://{}", r.trim_start_matches('/'))
    } else if let Some(r) = rest.strip_prefix("https:/") {
        format!("http://{}", r.trim_start_matches('/'))
    } else if let Some(r) = rest.strip_prefix("ftp:/") {
        format!("ftp://{}", r.trim_start_matches('/'))
    } else if let Some(target) = referer_target {
        url::Url::parse(target)
            .and_then(|base| base.join(rest))
            .map(|url| url.to_string())
            .unwrap_or_else(|_| format!("http://{}", rest.trim_start_matches('/')))
    } else {
        format!("http://{}", rest.trim_start_matches('/'))
    }
}

fn extract_target_from_web_proxy_referer(req: &ParsedRequest) -> Option<String> {
    let referer = req.header("referer")?;
    let idx = referer.find("/_proxy/")?;
    let inner = &referer[idx + 8..];
    let normalized = if let Some(r) = inner.strip_prefix("http:/") {
        format!("http://{}", r.trim_start_matches('/'))
    } else if let Some(r) = inner.strip_prefix("https:/") {
        format!("http://{}", r.trim_start_matches('/'))
    } else {
        inner.to_string()
    };
    let parsed = url::Url::parse(&normalized).ok()?;
    parsed.host_str()?;
    Some(parsed.to_string())
}

fn extract_origin_from_web_proxy_referer(req: &ParsedRequest) -> Option<String> {
    let normalized = extract_target_from_web_proxy_referer(req)?;
    let parsed = url::Url::parse(&normalized).ok()?;
    let host = parsed.host_str()?;
    match parsed.port() {
        Some(p) => Some(format!("{}://{}:{}", parsed.scheme(), host, p)),
        None => Some(format!("{}://{}", parsed.scheme(), host)),
    }
}

// FTP credentials may arrive in URLs; never record them in logs or headers.
fn redact_ftp_url(raw:&str)->String {
    if !raw.to_ascii_lowercase().starts_with("ftp://") {return raw.to_string()}
    match url::Url::parse(raw) {
        Ok(mut u)=>{let _=u.set_password(None);let _=u.set_username("");u.to_string()},
        Err(_)=>"ftp://[invalid]".to_string(),
    }
}

// FTP-over-HTTP only. FTP TLS and nonstandard ports are intentionally out of scope.
pub(crate) async fn route_ftp_over_http(state:&AppState,raw:&str,req:&ParsedRequest,mode:LinkMode)->HttpResponse {
    let Ok(url)=url::Url::parse(raw) else {return HttpResponse::retro_error(400,"Bad Request","Invalid FTP URL","Could not parse the FTP URL.")};
    let Some(host)=url.host_str() else {return HttpResponse::retro_error(400,"Bad Request","Invalid FTP URL","Missing FTP hostname.")};
    if url.scheme()!="ftp" || url.port_or_known_default()!=Some(21) {
        return HttpResponse::retro_error(501,"Not Implemented","FTP Port Not Supported","The FTP-over-HTTP gateway supports plain FTP on port 21 only. Other ports and FTPS are not intercepted.");
    }
    if !req.method.eq_ignore_ascii_case("GET") && !req.method.eq_ignore_ascii_case("HEAD") {
        return HttpResponse::retro_error(405,"Method Not Allowed","FTP Method Not Supported","The FTP gateway supports browsing and downloads only.").with_header("Allow","GET, HEAD");
    }
    let local=state.data_dir.join("ftp").join(crate::wayback::sanitize_domain_dir(host));
    match tokio::fs::metadata(&local).await {
        Ok(_) => return serve_ftp_over_http(state,host,url.path(),mode).await,
        Err(e) if e.kind()==std::io::ErrorKind::NotFound=>{},
        Err(_) => return HttpResponse::retro_error(500,"Internal Server Error","Local FTP Error","The local FTP mirror could not be inspected."),
    }
    let settings=state.settings.read().await.clone();
    if settings.pipeline_order.iter().any(|p| matches!(p,crate::config::PipelineStage::RealProtoweb)) &&
       !state.noproto_index.contains(&state.data_dir,host).await {
        let safe_url=redact_ftp_url(raw);
        // Never share authenticated or credential-bearing FTP requests.
        let anonymous_url=url.username().is_empty() && url.password().is_none();
        let can_read_cache=anonymous_url && request_cache_read_safe(req);
        let can_write_cache=anonymous_url && request_cache_write_safe(req,mode);
        let user_agent=req.header("user-agent");
        let mut safe_req=req.clone();
        for k in ["authorization","proxy-authorization","cookie","referer"] {safe_req.headers.remove(k);}
        match fetch_from_real_protoweb(&settings.protoweb_proxy,&safe_url,host,&safe_req,mode,settings.protoweb_timeout_secs).await {
            // Never send live-server credentials to ProtoWeb. If its anonymous
            // request needs login, attempt the original server instead.
            Ok(ProtoWebResult::Hit(hit)) if hit.status==401 => {},
            Ok(ProtoWebResult::Hit(hit))=>{
                if can_write_cache {
                    schedule_protoweb_cache(state, &safe_url, user_agent, &hit, false).await;
                }
                state.stats.protoweb_hits.fetch_add(1,Ordering::Relaxed);
                return ftp_protoweb_response(hit,&safe_url,mode,"ftp-protoweb")
            },
            Ok(ProtoWebResult::HostMissing)|Ok(ProtoWebResult::Unavailable)|Err(_)=>{
                if can_read_cache {
                    if let Some(hit)=read_protoweb_cache(state,&safe_url,user_agent).await {
                        return ftp_protoweb_response(hit,&safe_url,mode,"ftp-protoweb-cache");
                    }
                }
            },
        }
    }
    if matches!(request_egress(), serial_nat::egress::EgressPolicy::RetroOnly) { return egress_denied(); }
    use serial_nat::egress::EgressPolicy;
    match (request_egress(),current_egress(state).await) {
        (EgressPolicy::Direct,EgressPolicy::Direct)=>{},
        (EgressPolicy::Socks5(p),EgressPolicy::Socks5(a)) if !p.is_empty() && p.iter().all(|proxy| a.contains(proxy))=>{},
        _=>return egress_denied(),
    }
    crate::ftp_live::fetch(&url,req,mode).await
}
async fn schedule_protoweb_cache(state: &AppState, url: &str, ua: Option<&str>, hit: &crate::protoweb_upstream::ProtoWebHit, public: bool) {
    use crate::protoweb_upstream::{cache_paths, response_cache_safe, PROTOWEB_CACHE_MAX_BYTES};
    if !(200..400).contains(&hit.status) || matches!(hit.status, 206 | 304) { return; }
    let (_, meta) = cache_paths(&state.data_dir, url);
    if !response_cache_safe(hit) {
        // Never enqueue a private response body. Invalidation supersedes all
        // earlier queued public copies (and waits only for the same key).
        if !state.cache_writes.submit(&meta, 0, || {
            let (dir, url) = (state.data_dir.clone(), url.to_owned());
            async move { crate::protoweb_upstream::remove_protoweb_cache(&dir, &url).await; }
        }) {
            state.cache_writes.invalidate(&meta, crate::protoweb_upstream::remove_protoweb_cache(&state.data_dir, url)).await;
        }
        return;
    }
    if hit.body.len() > PROTOWEB_CACHE_MAX_BYTES { return; }
    let _ = state.cache_writes.submit(&meta, hit.body.len(), || {
        let dir = state.data_dir.clone();
        let index = state.search_index.clone();
        let (url, ua, hit, meta) = (url.to_owned(), ua.map(str::to_owned), hit.clone(), meta.clone());
        async move {
            if let Err(error) = store_protoweb_cache(&dir, &url, ua.as_deref(), &hit, public).await {
                tracing::warn!("could not update ProtoWeb cache: {error:#}");
            } else { if public { index.note_protoweb_variant(&url, ua.as_deref()); } index.notify(meta); }
        }
    });
}

async fn read_protoweb_cache(state: &AppState, url: &str, ua: Option<&str>) -> Option<crate::protoweb_upstream::ProtoWebHit> {
    let (_, meta) = crate::protoweb_upstream::cache_paths(&state.data_dir, url);
    if !state.cache_writes.wait_key(&meta).await { return None; }
    let (dir, owned_url, owned_ua) = (state.data_dir.clone(), url.to_owned(), ua.map(str::to_owned));
    let index = state.search_index.clone();
    let (hit, promotion) = state.cache_writes.read_wait(async move {
        crate::protoweb_upstream::load_protoweb_cache_with_index(&dir, &owned_url, owned_ua.as_deref(), Some(&index)).await
    }).await?;
    if let Some(promotion) = promotion {
        let _ = state.cache_writes.submit_if_missing(&meta, hit.body.len(), || {
            let (dir, hit, meta, index) = (state.data_dir.clone(), hit.clone(), meta.clone(), state.search_index.clone());
            async move {
                if let Err(error) = crate::protoweb_upstream::promote_legacy_protoweb_cache(&dir, hit, promotion).await {
                    tracing::warn!("could not promote legacy ProtoWeb cache: {error:#}");
                } else { index.notify(meta); }
            }
        });
    }
    Some(hit)
}

fn ftp_protoweb_response(hit:crate::protoweb_upstream::ProtoWebHit,url:&str,mode:LinkMode,source:&str)->HttpResponse {
    build_protoweb_http_response(hit,mode,source,url)
}

async fn dispatch_web_portal_proxy(
    state: &AppState,
    raw_url: &str,
    req: &ParsedRequest,
    peer_addr: &str,
    era_override: Option<String>,
    mode_override: Option<RoutingMode>,
) -> HttpResponse {
    if raw_url.to_ascii_lowercase().starts_with("ftp://") {
        let safe_url=redact_ftp_url(raw_url);
        return route_ftp_over_http(state,raw_url,req,LinkMode::WebPortal).await
            .with_header("X-RetroWeb-Original-Url", safe_url);
    }

    let Ok(parsed) = url::Url::parse(raw_url) else {
        return HttpResponse::retro_error(
            400,
            "Bad Request",
            "Invalid Retro URL",
            &format!("Could not parse URL <code>{}</code>.", html_escape(raw_url)),
        );
    };
    let Some(host) = parsed.host_str() else {
        return HttpResponse::retro_error(
            400,
            "Bad Request",
            "Missing Host",
            "No hostname in URL.",
        );
    };
    let mut pq = parsed.path().to_string();
    if pq.is_empty() {
        pq.push('/');
    }
    if let Some(q) = parsed.query() {
        pq.push('?');
        pq.push_str(q);
    }

    // A year port forces an Archive.org capture for that exact year.
    let mut settings = state.settings.read().await.clone();
    if settings.retro_services_only || request_egress().restricted() { settings.browservice_enabled = false; }
    if let Some(year) = parsed.port().and_then(archive_year_for_port) {
        return route_archive_year(state, host, &pq, &year, LinkMode::WebPortal, &req.method)
            .await
            .with_header(
                "X-RetroWeb-Original-Url",
                format!("http://{host}:{year}{pq}"),
            );
    }

    // Check if URL inside WebPortal explicitly targets Browservice port `:88`
    if parsed.port() == Some(settings.browservice_port) && (settings.retro_services_only || request_egress().restricted() || current_egress(state).await.restricted()) { return egress_denied(); }
    if settings.browservice_enabled && parsed.port() == Some(settings.browservice_port) {
        state.stats.browservice_hits.fetch_add(1, Ordering::Relaxed);
        return state
            .browservice
            .handle_proxy_request(
                host,
                settings.browservice_port,
                &pq,
                req,
                peer_addr,
                LinkMode::WebPortal,
                false,
            )
            .await
            .with_header(
                "X-RetroWeb-Original-Url",
                format!("http://{host}:{}{pq}", settings.browservice_port),
            );
    }

    route_retro_http(
        state,
        host,
        &pq,
        req,
        peer_addr,
        LinkMode::WebPortal,
        era_override,
        mode_override,
        Some(raw_url.to_string()),
    )
    .await
    .with_header("X-RetroWeb-Original-Url", format!("http://{host}{pq}"))
}

async fn route_archive_year(
    state: &AppState,
    host: &str,
    path_and_query: &str,
    year: &str,
    link_mode: LinkMode,
    method: &str,
) -> HttpResponse {
    if method.eq_ignore_ascii_case("POST") { return archived_post_unavailable(); }
    let host = host.to_ascii_lowercase();
    if state
        .settings
        .read()
        .await
        .find_rule(&host)
        .is_some_and(|rule| rule.mode == DomainMode::Block)
    {
        return HttpResponse::retro_error(
            403,
            "Forbidden",
            "Domain Blocked by Administrator Rule",
            &format!(
                "Access to <code>{}</code> is blocked by a domain rule.",
                html_escape(&host)
            ),
        );
    }

    let full_url = format!("http://{host}{path_and_query}");
    match fetch_wayback_or_cache(state, &full_url, year).await {
        Ok(Some(mut payload)) => {
            // Year ports are virtual proxy routes, not real upstream ports. Keep
            // them on links, embedded assets and redirects so navigation remains
            // in the explicitly selected archive year across domains.
            let year_port = year.parse::<u16>().unwrap_or(1998);
            let mut base = url::Url::parse(&full_url).ok();
            if let Some(ref mut url) = base { let _ = url.set_port(Some(year_port)); }
            if let Some(ref mut location) = payload.meta.redirect_location {
                // Redirects in the portal also need an absolute proxy target;
                // do not rely on a Referer to reconstruct a relative Location.
                let absolute = base.as_ref().and_then(|b| b.join(location).ok()).map(|u| u.to_string()).unwrap_or_else(|| location.clone());
                *location = crate::html_retro::transform_url_for_year(&absolute, base.as_ref(), LinkMode::ForwardProxy, Some(year_port));
            }
            let mime = payload.meta.content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
            let is_attachment = crate::download_headers::is_attachment(payload.meta.content_disposition.as_deref());
            if !is_attachment && (mime == "text/html" || mime == "application/xhtml+xml" || mime == "text/css") {
                if let Some(ref base) = base {
                    // Map each byte through Latin-1 to preserve legacy page encodings.
                    let src: String = payload.body.iter().map(|b| char::from(*b)).collect();
                    let text = if mime == "text/css" {
                        crate::html_retro::rewrite_year_css(&src, base.as_str(), link_mode, year_port)
                    } else {
                        crate::html_retro::rewrite_year_html(&src, base.as_str(), link_mode, year_port)
                    };
                    payload.body = text.chars().map(|c| u8::try_from(c as u32).unwrap_or(b'?')).collect();
                }
            }
            build_wayback_http_response(payload, link_mode)
        },
        Ok(None) | Err(_) => HttpResponse::retro_error(
            404,
            "Not Found",
            "No Archive.org Capture for Requested Year",
            &format!(
                "Archive.org has no usable capture for <code>{}</code> in <b>{}</b>.",
                html_escape(&full_url),
                html_escape(year)
            ),
        ),
    }
}

/// Master configurable routing pipeline:
/// 1. Domain Block Rules
/// 2. Authentic 1998 Webmail (`hotmail.com`, `aol.com/netmail`, `prodigy.com/mail`, `mindspring.com/mail`)
/// 3. Dynamic Legacy Site Framework (`sim.retroweb.org` + `data/dynamic_sites/` + Rust `LegacySiteApp` plugins)
/// 4. Emulated 1990s Startpages (`msn.com`, `yahoo.com`, `google.com`, `prodigy.com`, `aol.com`, `mindspring.com`)
/// 5. Configurable `pipeline_order`:
///    `local_cache -> real_protoweb -> archive_org -> browservice -> raw_live`
#[allow(clippy::too_many_arguments)]
pub async fn route_retro_http(
    state: &AppState,
    host: &str,
    path_and_query: &str,
    req: &ParsedRequest,
    peer_addr: &str,
    link_mode: LinkMode,
    era_override: Option<String>,
    mode_override: Option<RoutingMode>,
    raw_url: Option<String>,
) -> HttpResponse {
    let host_low = host.to_ascii_lowercase();
    let mut settings = state.settings.read().await.clone();
    // Trusted archives, emulated portals, webmail and local sites must not
    // fail merely because the policy file is slow or changed. Every live
    // route separately verifies its current permission before dialing out.
    let restricted = settings.retro_services_only || request_egress().restricted();
    if restricted { settings.browservice_enabled = false; }
    if raw_url.as_deref().is_some_and(|url| is_browservice_port_url(url, true, settings.browservice_port)) && (restricted || current_egress(state).await.restricted()) { return egress_denied(); }
    let rule = settings.find_rule(&host_low).cloned();
    // An explicit mapping overrides built-in Messenger endpoints as well as the
    // usual emulated-site pipeline. Other modes keep their existing precedence.
    if !rule.as_ref().is_some_and(|r| r.mode == DomainMode::Map) {
        if let Some(response) = state.messenger.handle_http(&host_low, path_and_query, req, &state.mail_store).await {
            state.stats.messenger_hits.fetch_add(1, Ordering::Relaxed);
            return response;
        }
    }

    if let Some(r) = &rule {
        if r.mode == DomainMode::Block {
            return HttpResponse::retro_error(
                403,
                "Forbidden",
                "Domain Blocked by Administrator Rule",
                &format!(
                    "Access to <code>{}</code> is blocked in RetroWeb domain rules.",
                    html_escape(&host_low)
                ),
            );
        }
    }

    // A form submitted from an archived document must never be silently sent to
    // another service. The archive is a capture, not the original form handler.
    if req.method.eq_ignore_ascii_case("POST") {
        let portal = link_mode == LinkMode::WebPortal;
        let inner_referer = if portal { extract_target_from_web_proxy_referer(req) } else { None };
        let referer = if portal { inner_referer.as_deref() } else { req.header("referer") };
        if state.document_sources.from_archive(peer_addr, req.header("user-agent"), portal, referer, &host_low).await {
            return archived_post_unavailable();
        }
    }

    // Hardcoded Microsoft MSN home redirects; retain portal navigation in portal mode.
    if is_ie_msn_home_redirect(&host_low, path_and_query) && !rule.as_ref().is_some_and(|r| r.mode == DomainMode::Map) {
        let location = match link_mode {
            LinkMode::ForwardProxy => "http://www.msn.com/",
            LinkMode::WebPortal => "/_proxy/http://www.msn.com/",
        };
        return HttpResponse::redirect(location, "ie-msn-home-redirect");
    }

    if is_ie_search_page_redirect(&host_low, path_and_query) && !rule.as_ref().is_some_and(|r| r.mode == DomainMode::Map) {
        let location = match link_mode { LinkMode::ForwardProxy => "http://search.msn.com/", LinkMode::WebPortal => "/_proxy/http://search.msn.com/" };
        return HttpResponse::redirect(location, "ie-msn-search-redirect");
    }

    // Mapping is a distinct direct route: it must never route through the
    // target domain's emulated, archive, or Docker rules.
    if let Some(r) = rule.as_ref().filter(|r| r.mode == DomainMode::Map) {
        if restricted || current_egress(state).await.restricted() { return egress_denied(); }
        let Some(destination) = r.target_domain.as_ref() else {
            return HttpResponse::retro_error(400, "Bad Request", "Missing Mapping Destination", "Set a target domain for this mapping.");
        };
        if r.domain.parse::<crate::domain_map::DomainName>().is_err() || r.docker_site.as_deref().is_some_and(|s| !s.trim().is_empty()) {
            return HttpResponse::retro_error(400, "Bad Request", "Invalid Domain Mapping", "Mapping requires a valid source domain and no Docker-site override.");
        }
        let url = raw_url.unwrap_or_else(|| format!("http://{host_low}{path_and_query}"));
        return fetch_mapped_domain(state, &url, &host_low, &r.domain, destination.as_str(), r.upstream_ip, req, link_mode).await;
    }

    // A selected managed Compose site (or a same-named site folder) takes precedence over
    // remote/archive routing. Explicit backend-IP rules remain the next routing override.
    let explicit_docker_site = rule.as_ref().and_then(|r| r.docker_site.as_deref());
    let allow_docker_auto_match = rule.as_ref().and_then(|r| r.upstream_ip).is_none();
    match state.docker_sites.resolve_site_for_domain(
        &host_low,
        explicit_docker_site,
        allow_docker_auto_match,
    ) {
        Ok(Some(site_id)) => {
            state.stats.docker_site_hits.fetch_add(1, Ordering::Relaxed);
            return proxy_managed_docker_site(
                state,
                &site_id,
                &host_low,
                path_and_query,
                req,
                link_mode,
            )
            .await;
        }
        Ok(None) => {}
        Err(error) => {
            return HttpResponse::retro_error(
                502,
                "Bad Gateway",
                "Docker Site Configuration Error",
                &html_escape(&error.to_string()),
            );
        }
    }

    // An explicit raw endpoint bypasses emulation, archives and Browservice.
    // Docker routing and block rules above retain their existing precedence.
    if rule.as_ref().is_some_and(|r| r.mode == DomainMode::Raw) {
        let url = raw_url.unwrap_or_else(|| format!("http://{host_low}{path_and_query}"));
        return fetch_direct_raw_endpoint(state, &url, &host_low, rule.as_ref().and_then(|r| r.upstream_ip), req, link_mode).await;
    }

    // Explicit backend IP overrides take priority over emulated sites and the archive pipeline.
    if let Some(ip) = rule.as_ref().and_then(|r| r.upstream_ip) {
        if restricted { return egress_denied(); }
        tracing::debug!(domain = %host_low, %ip, "routing domain directly to configured backend IP");
        return fetch_raw_live_site_ip(state, &host_low, path_and_query, ip, req, link_mode).await;
    }

    if is_xp_search_companion_file(&host_low, path_and_query, req) {
        // Conditional checks mean XP has a local copy. Keep it rather than
        // replacing native data with scraped or guessed protocol files.
        if req.header("if-modified-since").is_some() || req.header("if-none-match").is_some() {
            return HttpResponse { status: 304, reason: "Not Modified", content_type: "application/xml".to_string(), extra_headers: Vec::new(), body: Vec::new(), source_tag: "xp-search-local-files".to_string(), stream_download: None, activity: None, ppp_connection: None };
        }
        return HttpResponse { status: 404, reason: "Not Found", content_type: "text/plain".to_string(), extra_headers: Vec::new(), body: Vec::new(), source_tag: "xp-search-local-files".to_string(), stream_download: None, activity: None, ppp_connection: None };
    }

    // Private and local destinations are always fetched raw. Do not send them to
    // ProtoWeb, Archive.org, or Browservice even when those stages are enabled.
    if must_route_raw_live(&host_low) {
        tracing::debug!(host = %host_low, "routing local destination directly to raw live fetch");
        return fetch_raw_live_site(state, &host_low, path_and_query, req, link_mode).await;
    }

    // AIM's embedded browser requests these exact HTTP URLs. Honor explicit
    // map/block/raw/upstream and live/Wayback overrides; do not claim other
    // paths on either domain. Query parameters are not reflected in the page.
    if !matches!(rule.as_ref().map(|r| r.mode), Some(DomainMode::Wayback | DomainMode::Live)) {
        if let Some(response) = crate::startpages::route_aim_today(state, &host_low, path_and_query, req, &peer_addr, link_mode).await {
            return response;
        }
        if let Some(response) = crate::startpages::route_xfire_ad(state, &host_low, path_and_query, req, link_mode).await {
            return response;
        }
    }

    // 1. Authentic 1998 Emulated Webmail & Account Registration (`hotmail.com`, `aol.com/netmail`, `prodigy.com/mail`)
    if let Some((provider, sub_pq)) = match_webmail_route(&host_low, path_and_query) {
        let slug = provider_slug(provider);
        // Enabled by default if either `hotmail` or the parent ISP startpage is enabled
        if settings.is_startpage_enabled(slug) || provider == MailProvider::Hotmail {
            state.stats.webmail_hits.fetch_add(1, Ordering::Relaxed);
            let studio_prefix = match link_mode {
                LinkMode::ForwardProxy => None,
                LinkMode::WebPortal => Some(format!("/__retroweb__/webmail/{slug}")),
            };
            return handle_webmail_http(
                provider,
                &sub_pq,
                req,
                &state.mail_store,
                studio_prefix.as_deref(),
            )
            .await;
        }
    }

    // 2. Dynamic Legacy Website Simulation Framework (`LegacySiteApp` plugins & `data/dynamic_sites/*/site.toml`)
    if let Some(dyn_resp) = state
        .dynamic_sites
        .try_serve(
            state,
            &host_low,
            path_and_query,
            req,
            link_mode,
        )
        .await
    {
        state
            .stats
            .dynamic_site_hits
            .fetch_add(1, Ordering::Relaxed);
        return dyn_resp;
    }

    // 3. Built-in Emulated 1990s Startpages (`google`, `yahoo`, `msn`, `prodigy`, `aol`, `mindspring`, `retroweb.org`)
    let ie_search_path = path_and_query.split('?').next().unwrap_or("").to_ascii_lowercase();
    let ie_assistant_scope = !host_low.eq_ignore_ascii_case("ie.search.msn.com")
        || ie_search_path.ends_with("/srchasst/srchasst.htm")
        || ie_search_path.ends_with("/srchasst/")
        || ie_search_path.ends_with("/srchasst/srchcust.htm")
        || ie_search_path.ends_with("/srchasst/autosrch.htm");
    if rule.as_ref().map(|r| r.mode) != Some(DomainMode::Wayback)
        && rule.as_ref().map(|r| r.mode) != Some(DomainMode::Live)
        && ie_assistant_scope
    {
        if let Some(kind) = resolve_active_startpage(state, &host_low).await {
            if google_path_not_emulated(&host_low, path_and_query)
                || live_search_path_not_emulated(&host_low, path_and_query) {
                // Non-emulated paths fall through to the usual proxy pipeline.
            } else {
                let page_url = format!(
                    "http://{}{}",
                    host_low,
                    if path_and_query.is_empty() { "/" } else { path_and_query }
                );
                let resp = serve_emulated_startpage(
                    state,
                    kind,
                    &host_low,
                    req,
                    path_and_query,
                    peer_addr,
                    link_mode,
                )
                .await;
                return portalize_startpage(resp, kind, link_mode, &page_url);
            }
        }
    }

    let effective_mode = mode_override.unwrap_or(settings.default_mode);
    let effective_era = era_override
        .or_else(|| rule.as_ref().map(|r| r.era.clone()))
        .or_else(|| if settings.auto_era {
            crate::client_era::windows_archive_year(req.header("user-agent")).map(str::to_string)
        } else { None })
        .unwrap_or_else(|| settings.default_era.clone());
    let full_http_url = format!("http://{host_low}{path_and_query}");

    // Explicit DomainRule overrides (`local`, `live`, `wayback`)
    if let Some(ref r) = rule {
        match r.mode {
            DomainMode::Local => {
                if let Some(site_dir) = state.local_sites.resolve(&host_low) {
                    return serve_local_site(
                        state,
                        &site_dir,
                        &host_low,
                        path_and_query,
                        link_mode,
                    )
                    .await;
                }
            }
            DomainMode::Live => {
                if let Some(response) = try_browservice_redirect(
                    state,
                    &host_low,
                    path_and_query,
                    req,
                    link_mode,
                    settings.browservice_enabled,
                    settings.browservice_port,
                )
                .await
                {
                    return response;
                }
                return fetch_raw_live_site(state, &host_low, path_and_query, req, link_mode).await;
            }
            DomainMode::Wayback | DomainMode::Block | DomainMode::Raw | DomainMode::Map => {}
        }
    }

    // Legacy mode_override shortcuts from Studio toolbar (`local_only`, `live_raw`)
    if effective_mode == RoutingMode::LiveRaw {
        if let Some(response) = try_browservice_redirect(
            state,
            &host_low,
            path_and_query,
            req,
            link_mode,
            settings.browservice_enabled,
            settings.browservice_port,
        )
        .await
        {
            return response;
        }
        return fetch_raw_live_site(state, &host_low, path_and_query, req, link_mode).await;
    }
    if effective_mode == RoutingMode::LocalOnly {
        if let Some(site_dir) = state.local_sites.resolve(&host_low) {
            return serve_local_site(state, &site_dir, &host_low, path_and_query, link_mode).await;
        }
        return HttpResponse::retro_error(
            404,
            "Not Found",
            "Local-Only Archive Mode Active",
            &format!(
                "<code>http://{host_low}{}</code> is not in <code>data/sites/</code> and proxy routing mode is set to <b>Local Only</b>.",
                html_escape(path_and_query)
            ),
        );
    }

    // 4. Execute Configurable `pipeline_order`!
    // Default: `local_cache -> real_protoweb -> archive_org -> browservice -> raw_live`
    for stage in &settings.pipeline_order {
        match stage {
            PipelineStage::LocalCache => {
                // 4a. Locally authored / imported site in `data/sites/<host>`
                if let Some(site_dir) = state.local_sites.resolve(&host_low) {
                    return serve_local_site(
                        state,
                        &site_dir,
                        &host_low,
                        path_and_query,
                        link_mode,
                    )
                    .await;
                }
            }
            PipelineStage::RealProtoweb => {
                if state.noproto_index.contains(&state.data_dir, &host_low).await {
                    continue;
                }
                if req.method.eq_ignore_ascii_case("GET") || req.method.eq_ignore_ascii_case("HEAD") || req.method.eq_ignore_ascii_case("POST") {
                    use crate::protoweb_sessions::Status;
                    let user_agent = req.header("user-agent");
                    let can_read_cache = request_cache_read_safe(req);
                    // Query-string substitution is a separate, deliberately
                    // narrower CAB recovery policy. Do not substitute versions
                    // for session-bearing or conditional requests.
                    let can_read_stale_cab = can_read_cache &&
                        !["cookie", "if-none-match", "if-modified-since"].iter().any(|name| req.header(name).is_some());
                    let can_write_cache = request_cache_write_safe(req, link_mode);
                    let safe_method = req.method.eq_ignore_ascii_case("GET") || req.method.eq_ignore_ascii_case("HEAD");
                    let upstream = &settings.protoweb_proxy;
                    let mut skip = false;
                    let mut gate_guard = None;
                    if safe_method && !upstream.trim().is_empty() {
                        let (mut status,gate)=state.protoweb_sessions.lookup(peer_addr,user_agent,upstream,&host_low).await;
                        if status==Status::Unknown {
                            let guard=gate.lock_owned().await;
                            status=state.protoweb_sessions.lookup(peer_addr,user_agent,upstream,&host_low).await.0;
                            if status==Status::Unknown { gate_guard=Some(guard); }
                        }
                        skip=matches!(status,Status::Missing|Status::ArchiveRedirect);
                    } else if !upstream.trim().is_empty() {
                        let (status, _) = state.protoweb_sessions.lookup(peer_addr,user_agent,upstream,&host_low).await;
                        skip=matches!(status,Status::Missing|Status::ArchiveRedirect);
                    }
                    if skip && !safe_method {
                        return archived_post_unavailable();
                    }
                    if !skip && !upstream.trim().is_empty() {
                        match fetch_from_real_protoweb(upstream, &full_http_url, &host_low, req, link_mode, settings.protoweb_timeout_secs).await {
                            Ok(ProtoWebResult::Hit(pw)) => {
                                if safe_method {state.protoweb_sessions.set(peer_addr,user_agent,upstream,&host_low,Status::Present).await;}
                                drop(gate_guard);
                                if can_read_stale_cab && is_cab_url(&full_http_url) && matches!(pw.status, 404 | 410 | 500 | 502 | 503 | 504) {
                                    if let Some(cached) = load_stale_cab(&state.data_dir, &full_http_url, user_agent).await {
                                        tracing::info!("serving stale cached CAB for {full_http_url} after upstream status {}", pw.status);
                                        return build_protoweb_http_response(cached, link_mode, "protoweb-cache-stale-cab", &full_http_url);
                                    }
                                }
                                state.stats.protoweb_hits.fetch_add(1, Ordering::Relaxed);
                                if can_write_cache {
                                    let search_public_request = req.method.eq_ignore_ascii_case("GET")
                                        && !req.headers.keys().any(|h| h.starts_with("x-") || h == "origin" || h == "proxy-authorization");
                                    schedule_protoweb_cache(state, &full_http_url, user_agent, &pw, search_public_request).await;
                                }
                                return build_protoweb_http_response(pw, link_mode, "real-protoweb", &full_http_url);
                            }
                            Ok(ProtoWebResult::HostMissing) => {
                                if safe_method {state.protoweb_sessions.set(peer_addr,user_agent,upstream,&host_low,Status::Missing).await;}
                                tracing::debug!(host=%host_low, "ProtoWeb confirms host missing for this browser session");
                            }
                            Ok(ProtoWebResult::Unavailable) | Err(_) => {
                                // A page miss or transient failure is not proof
                                // that the entire host is missing. Let waiting
                                // requests proceed concurrently and retry it.
                                if safe_method {state.protoweb_sessions.set(peer_addr,user_agent,upstream,&host_low,Status::Present).await;}
                            }
                        }
                    }
                    drop(gate_guard);
                    if req.method.eq_ignore_ascii_case("POST") {
                        // Never replay a possibly completed state-changing POST.
                        return HttpResponse::retro_error(502, "Bad Gateway", "ProtoWeb Request Unavailable", "ProtoWeb did not return a complete response to this POST. RetroWeb did not retry it against another site.");
                    }
                    // Missing hosts and automatic archive redirects must not
                    // hide an eligible saved ProtoWeb copy. ArchiveRedirect
                    // still suppresses live ProtoWeb; explicit year routing bypasses this stage.
                    if can_read_cache {
                        if let Some(cached) = read_protoweb_cache(state, &full_http_url, user_agent).await {
                            tracing::info!("serving cached ProtoWeb response for {full_http_url}");
                            return build_protoweb_http_response(cached, link_mode, "protoweb-cache", &full_http_url);
                        }
                        if can_read_stale_cab {
                            if let Some(cached) = load_stale_cab(&state.data_dir, &full_http_url, user_agent).await {
                                tracing::info!("serving stale cached CAB for {full_http_url}");
                                return build_protoweb_http_response(cached, link_mode, "protoweb-cache-stale-cab", &full_http_url);
                            }
                        }
                    }
                }
            }
            PipelineStage::ArchiveOrg => {
                if req.method.eq_ignore_ascii_case("POST") { return archived_post_unavailable(); }
                if let Ok(Some(mut wb)) = fetch_wayback_or_cache(state, &full_http_url, &effective_era).await {
                    // Keep the destination of an archived redirect on the same
                    // archive path rather than silently switching to live or
                    // using a different relative-URL base.
                    if matches!(wb.meta.status,301|302|303|307|308) {
                        if let Some(dest)=wb.meta.redirect_location.as_deref().and_then(|s|url::Url::parse(s).ok()).and_then(|u|u.host_str().map(str::to_ascii_lowercase)) {
                            state.protoweb_sessions.set(peer_addr,req.header("user-agent"),&settings.protoweb_proxy,&dest,crate::protoweb_sessions::Status::ArchiveRedirect).await;
                        }
                    }
                    if link_mode == LinkMode::WebPortal && !crate::download_headers::is_attachment(wb.meta.content_disposition.as_deref()) && wb.meta.status != 206 && !(300..400).contains(&wb.meta.status) {
                        wb.body = rewrite_live_web_portal_body(&wb.meta.content_type, wb.body, &wb.meta.original_url);
                    }
                    return build_wayback_http_response(wb, link_mode);
                }
            }
            PipelineStage::Browservice => {
                if effective_mode == RoutingMode::LocalWayback {
                    continue;
                }
                if let Some(response) = try_browservice_redirect(
                    state,
                    &host_low,
                    path_and_query,
                    req,
                    link_mode,
                    settings.browservice_enabled,
                    settings.browservice_port,
                )
                .await
                {
                    return response;
                }
            }
            PipelineStage::RawLive => {
                if effective_mode == RoutingMode::LocalWayback {
                    continue;
                }
                // Keep Browservice ahead of live passthrough even if a custom
                // Studio pipeline was saved with `raw_live` earlier by mistake.
                if let Some(response) = try_browservice_redirect(
                    state,
                    &host_low,
                    path_and_query,
                    req,
                    link_mode,
                    settings.browservice_enabled,
                    settings.browservice_port,
                )
                .await
                {
                    return response;
                }
                return fetch_raw_live_site(state, &host_low, path_and_query, req, link_mode).await;
            }
        }
    }

    HttpResponse::retro_error(
        404,
        "Not Found",
        "No Historical Snapshot or Upstream Route Matched",
        &format!(
            "No route in <code>pipeline_order</code> resolved <code>{}</code> (target era: <b>{}</b>).",
            html_escape(&full_http_url),
            html_escape(&effective_era),
        ),
    )
}

fn is_likely_document_navigation(path_and_query: &str, req: &ParsedRequest) -> bool {
    let path_low = path_and_query
        .split('?')
        .next()
        .unwrap_or("/")
        .to_ascii_lowercase();
    for ext in [
        ".gif", ".jpg", ".jpeg", ".png", ".webp", ".ico", ".bmp", ".css", ".js", ".woff", ".ttf",
        ".svg", ".mp3", ".wav", ".mid", ".zip", ".exe",
    ] {
        if path_low.ends_with(ext) {
            return false;
        }
    }
    if let Some(accept) = req.header("accept") {
        let al = accept.to_ascii_lowercase();
        if al.starts_with("image/") || al == "text/css" {
            return false;
        }
    }
    true
}

fn raw_upstream_response(
    status: u16,
    content_type: &str,
    body: Vec<u8>,
    source_tag: &str,
) -> HttpResponse {
    let mut response = HttpResponse::ok(content_type, body, source_tag);
    response.status = status;
    response.reason = match status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        206 => "Partial Content",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        304 => "Not Modified",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        410 => "Gone",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Upstream Response",
    };
    response
}

fn archived_post_unavailable() -> HttpResponse {
    let mut response = HttpResponse::retro_error(405, "Method Not Allowed", "Archived Form Cannot Be Submitted",
        "This page came from an archive, or ProtoWeb is known to be missing the host for this browser session. An archived page cannot run the original site's form handler. RetroWeb did not send your submission to a different source.");
    response.source_tag = "archive-post-unavailable".to_string();
    response
}

// A blank, untyped page is not a binary download. Preserve explicitly
// attached files and named real binary assets, even when they are zero bytes.
fn blank_page_type(url: &str, content_type: &str, disposition: Option<&str>, status: u16, body: &[u8]) -> bool {
    if status != 200 || !body.is_empty() || disposition.is_some() ||
        !matches!(content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase().as_str(), "" | "application/octet-stream" | "binary/octet-stream") {
        return false;
    }
    url::Url::parse(url).ok().is_some_and(|u| {
        if !matches!(u.scheme(), "http" | "https") { return false; }
        let leaf = u.path().rsplit('/').next().unwrap_or("").to_ascii_lowercase();
        !leaf.contains('.') || [".html",".htm",".shtml",".php",".asp",".aspx",".cgi",".jsp"].iter().any(|ext| leaf.ends_with(ext))
    })
}

fn build_protoweb_http_response(
    mut hit: crate::protoweb_upstream::ProtoWebHit,
    link_mode: LinkMode,
    source: &str,
    base_url: &str,
) -> HttpResponse {
    if blank_page_type(base_url, &hit.content_type, hit.content_disposition.as_deref(), hit.status, &hit.body) {
        hit.content_type = "text/html".into();
    }
    let mime = hit.content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    if link_mode == LinkMode::WebPortal && matches!(mime.as_str(), "text/html" | "application/xhtml+xml" | "text/css")
        && !crate::download_headers::is_attachment(hit.content_disposition.as_deref())
        && !hit.forward_headers.iter().any(|(k,v)| k.eq_ignore_ascii_case("content-encoding") && !v.eq_ignore_ascii_case("identity"))
        && hit.status != 206 && !(300..400).contains(&hit.status) {
        hit.body = rewrite_live_web_portal_body(&hit.content_type, hit.body, base_url);
        // Validators and byte-range headers refer to the upstream representation.
        hit.forward_headers.retain(|(k,_)| !["etag", "last-modified", "accept-ranges", "content-range"].iter().any(|n| k.eq_ignore_ascii_case(n)));
    }
    let mut response = if matches!(hit.status, 301 | 302 | 303 | 307 | 308) && hit.redirect_location.is_some() {
        let raw = hit.redirect_location.as_deref().unwrap();
        let location = url::Url::parse(base_url).ok().and_then(|u|u.join(raw).ok()).map(|u|u.to_string()).unwrap_or_else(|| raw.to_string()).replacen("https://", "http://", 1);
        let destination = match link_mode {
            LinkMode::ForwardProxy => location,
            LinkMode::WebPortal => format!("/_proxy/{location}"),
        };
        let mut response = HttpResponse::redirect(destination, format!("{source}-redirect"));
        response.status = hit.status;
        response.reason = match hit.status { 301 => "Moved Permanently", 303 => "See Other", 307 => "Temporary Redirect", 308 => "Permanent Redirect", _ => "Found" };
        response
    } else {
        raw_upstream_response(hit.status, &hit.content_type, hit.body, source)
    };
    if let Some(value) = hit.content_disposition.as_deref().and_then(crate::download_headers::compatible_disposition) {
        response = response.with_header("Content-Disposition", value);
    }
    for (name, value) in hit.forward_headers {
        // Shared portal origin cannot isolate arbitrary destination cookies.
        if link_mode == LinkMode::WebPortal && name.eq_ignore_ascii_case("set-cookie") { continue; }
        // Redirect bodies are generated here, not the upstream encoded entity.
        if matches!(hit.status, 301 | 302 | 303 | 307 | 308) && (name.eq_ignore_ascii_case("content-encoding") || name.eq_ignore_ascii_case("content-range")) { continue; }
        response = response.with_header(name, value);
    }
    response
}

fn build_wayback_http_response(wb: WaybackPayload, link_mode: LinkMode) -> HttpResponse {
    if matches!(wb.meta.status, 301 | 302 | 303 | 307 | 308) {
        if let Some(loc) = wb.meta.redirect_location.as_ref() {
            let absolute = url::Url::parse(&wb.meta.original_url).ok().and_then(|base|base.join(loc).ok()).map(|u|u.to_string()).unwrap_or_else(||loc.clone());
            let clean_loc = absolute.replacen("https://", "http://", 1);
            let dest = match link_mode {
                LinkMode::ForwardProxy => clean_loc,
                LinkMode::WebPortal => format!("/_proxy/{clean_loc}"),
            };
            let mut response = HttpResponse::redirect(dest, "wayback-redirect").with_header("X-RetroWeb-Era", wb.meta.snapshot_ts.clone());
            response.status=wb.meta.status;
            response.reason=match wb.meta.status {301=>"Moved Permanently",303=>"See Other",307=>"Temporary Redirect",308=>"Permanent Redirect",_=>"Found"};
            return response;
        }
    }

    let src_tag = if wb.from_cache {
        format!("wayback-cache ({})", wb.meta.snapshot_ts)
    } else {
        format!("wayback-live ({})", wb.meta.snapshot_ts)
    };

    let content_type = if blank_page_type(&wb.meta.original_url, &wb.meta.content_type, wb.meta.content_disposition.as_deref(), wb.meta.status, &wb.body) { "text/html" } else { &wb.meta.content_type };
    let mut response = raw_upstream_response(wb.meta.status, content_type, wb.body, &src_tag);
    if let Some(value) = wb.meta.content_disposition.as_deref().and_then(crate::download_headers::compatible_disposition) {
        response = response.with_header("Content-Disposition", value);
    }
    response.with_header("X-RetroWeb-Era", wb.meta.snapshot_ts)
}

fn must_route_raw_live(host: &str) -> bool {
    is_lan_or_local_host(host)
}

fn is_lan_or_local_host(host: &str) -> bool {
    let normalized = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.');
    if let Ok(ip) = normalized.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => {
                v4.is_private()
                    || v4.is_loopback()
                    || v4.is_link_local()
                    || v4.is_unspecified()
                    || v4.octets()[0] == 0
                    || (v4.octets()[0] == 100 && (64..=127).contains(&v4.octets()[1]))
            }
            IpAddr::V6(v6) => {
                v6.to_ipv4_mapped().is_some_and(|v4| is_lan_or_local_host(&v4.to_string()))
                    || v6.is_loopback()
                    || v6.is_unspecified()
                    || (v6.segments()[0] & 0xfe00) == 0xfc00
                    || (v6.segments()[0] & 0xffc0) == 0xfe80
            }
        };
    }
    let lower = normalized.to_ascii_lowercase();
    !lower.contains('.')
        || [
            ".lan",
            ".local",
            ".home",
            ".internal",
            ".localhost",
            ".home.arpa",
        ]
        .iter()
        .any(|suffix| lower.ends_with(suffix))
        || matches!(
            lower.as_str(),
            "localhost" | "localhost.localdomain" | "home.arpa"
        )
}

async fn proxy_managed_docker_site(
    state: &AppState,
    site_id: &str,
    host: &str,
    path_and_query: &str,
    req: &ParsedRequest,
    link_mode: LinkMode,
) -> HttpResponse {
    let port = match state.docker_sites.ensure_running(site_id).await {
        Ok(port) => port,
        Err(error) => {
            return HttpResponse::retro_error(
                502,
                "Bad Gateway",
                "Managed Docker Site Failed to Start",
                &html_escape(&error.to_string()),
            );
        }
    };

    let method = match reqwest::Method::from_bytes(req.method.as_bytes()) {
        Ok(method) => method,
        Err(error) => {
            return HttpResponse::retro_error(
                400,
                "Bad Request",
                "Invalid Upstream Method",
                &html_escape(&error.to_string()),
            );
        }
    };
    let local_url = format!("http://127.0.0.1:{port}{path_and_query}");
    let mut request = state
        .docker_sites
        .http_client()
        .request(method, &local_url)
        .header(reqwest::header::HOST, host);

    for (name, value) in &req.headers {
        if matches!(
            name.as_str(),
            "host"
                | "connection"
                | "proxy-connection"
                | "keep-alive"
                | "transfer-encoding"
                | "content-length"
                | "accept-encoding"
                | "expect"
                | "upgrade"
                | "proxy-authorization"
                | "proxy-authenticate"
        ) {
            continue;
        }
        let forwarded = if name == "referer" && link_mode == LinkMode::WebPortal {
            extract_target_from_web_proxy_referer(req).unwrap_or_else(|| value.clone())
        } else if name == "origin" && link_mode == LinkMode::WebPortal {
            format!("http://{host}")
        } else {
            value.clone()
        };
        if let (Ok(header_name), Ok(header_value)) = (
            reqwest::header::HeaderName::from_bytes(name.as_bytes()),
            reqwest::header::HeaderValue::from_str(&forwarded),
        ) {
            request = request.header(header_name, header_value);
        }
    }
    if !req.body.is_empty() && req.method != "GET" && req.method != "HEAD" {
        request = request.body(req.body.clone());
    }

    let upstream = match request.send().await {
        Ok(response) => response,
        Err(error) => {
            return HttpResponse::retro_error(
                502,
                "Bad Gateway",
                "Managed Docker Site Unreachable",
                &format!(
                    "Site <code>{}</code> is running on local port {} but did not accept the request: {}",
                    html_escape(site_id),
                    port,
                    html_escape(&error.to_string())
                ),
            );
        }
    };
    let status = upstream.status();
    let status_code = status.as_u16();
    let reason = status.canonical_reason().unwrap_or("Upstream Response");
    let content_type = upstream
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("application/octet-stream")
        .to_string();
    let location = upstream
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let set_cookies: Vec<String> = upstream
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok().map(str::to_string))
        .collect();
    let content_disposition = upstream.headers().get(reqwest::header::CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .and_then(crate::download_headers::compatible_disposition);
    let mut passthrough_headers = Vec::new();
    for name in [
        "cache-control",
        "expires",
        "last-modified",
        "etag",
        "content-language",
        "vary",
        "allow",
        "www-authenticate",
    ] {
        if let Some(value) = upstream.headers().get(name).and_then(|v| v.to_str().ok()) {
            passthrough_headers.push((name.to_string(), value.to_string()));
        }
    }
    let body = match upstream.bytes().await {
        Ok(body) => body.to_vec(),
        Err(error) => {
            return HttpResponse::retro_error(
                502,
                "Bad Gateway",
                "Managed Docker Site Response Error",
                &html_escape(&error.to_string()),
            );
        }
    };

    state.docker_sites.touch(site_id).await;
    let canonical_url = format!("http://{host}{path_and_query}");
    let body = if link_mode == LinkMode::WebPortal && !crate::download_headers::is_attachment(content_disposition.as_deref()) {
        rewrite_live_web_portal_body(&content_type, body, &canonical_url)
    } else {
        body
    };
    let mut response = HttpResponse::ok(content_type, body, "docker-site");
    if let Some(value) = content_disposition { response = response.with_header("Content-Disposition", value); }
    response.status = status_code;
    response.reason = reason;
    response.extra_headers.extend(passthrough_headers);

    if let Some(location) = location {
        let location = if link_mode == LinkMode::WebPortal {
            rewrite_managed_location(&location, &canonical_url)
        } else {
            location
        };
        response
            .extra_headers
            .push(("Location".to_string(), location));
    }
    for cookie in set_cookies {
        let cookie = if link_mode == LinkMode::WebPortal {
            rewrite_managed_set_cookie(&cookie, host)
        } else {
            cookie
        };
        response
            .extra_headers
            .push(("Set-Cookie".to_string(), cookie));
    }
    response
        .extra_headers
        .push(("X-RetroWeb-Original-Url".to_string(), canonical_url));
    response
}

fn rewrite_managed_location(location: &str, base_url: &str) -> String {
    if location.starts_with("/_proxy/") || location.starts_with("/__retroweb__/") {
        return location.to_string();
    }
    let target = url::Url::parse(base_url)
        .and_then(|base| base.join(location))
        .map(|url| url.to_string())
        .unwrap_or_else(|_| location.to_string());
    let normalized = target
        .strip_prefix("https://")
        .map(|rest| format!("http://{rest}"))
        .unwrap_or(target);
    if normalized.starts_with("http://") || normalized.starts_with("ftp://") {
        format!("/_proxy/{normalized}")
    } else {
        location.to_string()
    }
}

fn rewrite_managed_set_cookie(cookie: &str, host: &str) -> String {
    let portal_prefix = format!("/_proxy/http://{host}/");
    let mut parts = cookie.split(';');
    let Some(name_value) = parts.next() else {
        return cookie.to_string();
    };
    let mut output = vec![name_value.trim().to_string()];
    let mut had_path = false;
    for part in parts {
        let attr = part.trim();
        let lower = attr.to_ascii_lowercase();
        if lower.starts_with("domain=") {
            continue;
        }
        if let Some((_, path)) = attr.split_once('=') {
            if lower.starts_with("path=") {
                had_path = true;
                let path = path.trim().trim_matches('"');
                output.push(format!(
                    "Path={}{}",
                    portal_prefix,
                    path.trim_start_matches('/')
                ));
                continue;
            }
        }
        if !attr.is_empty() {
            output.push(attr.to_string());
        }
    }
    if !had_path {
        output.push(format!("Path={portal_prefix}"));
    }
    output.join("; ")
}

/// Direct domain-to-domain route. We do not follow redirects or cache mapped
/// responses: each redirect returns to the browser for normal rule enforcement,
/// and sessions and mappings never share a raw-cache entry.
#[allow(clippy::too_many_arguments)]
async fn fetch_mapped_domain(
    state: &AppState, raw_url: &str, host: &str, source_rule: &str, target_rule: &str,
    backend: Option<BackendAddress>, req: &ParsedRequest, link_mode: LinkMode,
) -> HttpResponse {
    use crate::domain_map::{map_host, rewrite_cookie_domain, rewrite_urls};
    let source_lower = source_rule.trim().to_ascii_lowercase();
    // Keep find_rule's long-established www equivalence and suffix matching.
    let source_base = source_lower.strip_prefix("www.").unwrap_or(&source_lower);
    let Some(mapped_host) = map_host(host, source_base, target_rule) else {
        return HttpResponse::retro_error(400, "Bad Request", "Invalid Domain Mapping", "The requested hostname does not match this domain mapping.");
    };
    let original = match url::Url::parse(raw_url) {
        Ok(u) if matches!(u.scheme(), "http" | "https") && u.host_str().is_some_and(|h| h.eq_ignore_ascii_case(host)) && u.username().is_empty() && u.password().is_none() => u,
        _ => return HttpResponse::retro_error(400, "Bad Request", "Invalid Mapping URL", "The mapping requires a valid HTTP(S) URL for this domain."),
    };
    let mut mapped = original.clone();
    if mapped.set_host(Some(&mapped_host)).is_err() {
        return HttpResponse::retro_error(400, "Bad Request", "Invalid Mapping Destination", "Could not construct the target hostname.");
    }
    let method = match reqwest::Method::from_bytes(req.method.as_bytes()) {
        Ok(method) => method,
        Err(_) => return HttpResponse::retro_error(400, "Bad Request", "Invalid Request Method", "The request method could not be forwarded."),
    };
    let mut builder = crate::ape_net::http_client_builder().no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(8)).timeout(Duration::from_secs(45));
    if let Some(b) = backend { builder = builder.resolve(&mapped_host, SocketAddr::new(b.ip, b.port.unwrap_or(0))); }
    let client = match builder.build() {
        Ok(c) => c,
        Err(_) => return HttpResponse::retro_error(502, "Bad Gateway", "Mapping Setup Failed", "Could not initialize the target connection."),
    };
    let authority = mapped[url::Position::BeforeHost..url::Position::AfterPort].to_string();
    let mut connect = mapped.clone();
    if backend.and_then(|b| b.port).is_some() { let _ = connect.set_port(None); }
    let mut upstream = client.request(method, connect).header(reqwest::header::HOST, authority)
        .header(reqwest::header::ACCEPT_ENCODING, "identity");
    let connection_tokens: Vec<String> = req.header("connection").unwrap_or("").split(',').map(|s| s.trim().to_ascii_lowercase()).collect();
    for (name, value) in &req.headers {
        // Ranges and validators describe the unmodified target representation;
        // never use them for the potentially rewritten representation.
        if matches!(name.as_str(), "host" | "connection" | "proxy-connection" | "proxy-authorization" | "proxy-authenticate" | "keep-alive" | "te" | "trailer" | "transfer-encoding" | "upgrade" | "content-length" | "accept-encoding" | "range" | "if-range" | "if-modified-since" | "if-none-match" | "if-match" | "if-unmodified-since") || connection_tokens.contains(name) { continue; }
        if link_mode == LinkMode::WebPortal && matches!(name.as_str(), "cookie" | "authorization" | "referer" | "origin") { continue; }
        let value = if matches!(name.as_str(), "referer" | "origin") {
            String::from_utf8(rewrite_urls(value.as_bytes(), source_base, target_rule)).unwrap_or_else(|_| value.clone())
        } else { value.clone() };
        if let (Ok(k), Ok(v)) = (reqwest::header::HeaderName::from_bytes(name.as_bytes()), reqwest::header::HeaderValue::from_str(&value)) {
            upstream = upstream.header(k, v);
        }
    }
    if !req.body.is_empty() { upstream = upstream.body(req.body.clone()); }
    let mut response = match upstream.send().await {
        Ok(r) => r,
        Err(e) => return HttpResponse::retro_error(502, "Bad Gateway", "Mapped Destination Unreachable", &html_escape(&e.to_string())),
    };
    let status = response.status().as_u16();
    let headers = response.headers().clone();
    let content_type = headers.get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("application/octet-stream").to_string();
    let mime = content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    let attachment = headers.get(reqwest::header::CONTENT_DISPOSITION).and_then(|v| v.to_str().ok()).is_some_and(|v| crate::download_headers::is_attachment(Some(v)));
    let textual = !attachment && (mime.starts_with("text/") || matches!(mime.as_str(), "application/xhtml+xml" | "application/javascript" | "application/x-javascript" | "application/json" | "application/xml" | "image/svg+xml") || mime.ends_with("+json") || mime.ends_with("+xml"));
    if textual && headers.get(reqwest::header::CONTENT_ENCODING).and_then(|v| v.to_str().ok()).is_some_and(|v| !v.eq_ignore_ascii_case("identity")) {
        return HttpResponse::retro_error(502, "Bad Gateway", "Unsupported Mapped Encoding", "The target sent an unsupported compressed text response; links could not safely be translated.");
    }
    let mut body = Vec::new();
    const LIMIT: usize = 128 * 1024 * 1024;
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) if chunk.len() <= LIMIT.saturating_sub(body.len()) => body.extend_from_slice(&chunk),
            Ok(Some(_)) => return HttpResponse::retro_error(502, "Bad Gateway", "Mapped Response Too Large", "The upstream response exceeded the 128 MiB limit."),
            Ok(None) => break,
            Err(_) => return HttpResponse::retro_error(502, "Bad Gateway", "Incomplete Mapped Response", "The target connection ended before the response was complete."),
        }
    }
    // NUL-bearing text may in fact be binary or UTF-16: do not corrupt it.
    let textual = textual && !body.contains(&0);
    if textual { body = rewrite_urls(&body, target_rule, source_base); }
    if link_mode == LinkMode::WebPortal && textual && !(300..400).contains(&status) {
        body = rewrite_live_web_portal_body(&content_type, body, original.as_str());
    }
    let connection_tokens: Vec<String> = headers.get_all(reqwest::header::CONNECTION).iter().filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(',')).map(|v| v.trim().to_ascii_lowercase()).collect();
    state.stats.live_passthroughs.fetch_add(1, Ordering::Relaxed);
    let mut result = raw_upstream_response(status, &content_type, body, "domain-map").with_header("Cache-Control", "no-store");
    for (name, value) in &headers {
        let key = name.as_str();
        if matches!(key, "connection" | "proxy-connection" | "keep-alive" | "proxy-authenticate" | "proxy-authorization" | "te" | "trailer" | "transfer-encoding" | "upgrade" | "content-type" | "content-length" | "server" | "x-retroweb-source" | "etag" | "last-modified" | "content-md5" | "digest" | "accept-ranges" | "cache-control" | "expires") || connection_tokens.iter().any(|v| v == key) { continue; }
        if link_mode == LinkMode::WebPortal && key == "set-cookie" { continue; }
        let Ok(text) = value.to_str() else { continue; };
        if text.chars().any(|c| c.is_control() && c != '\t') { continue; }
        if key == "location" {
            let translated = String::from_utf8(rewrite_urls(text.as_bytes(), target_rule, source_base)).unwrap_or_else(|_| text.to_string());
            if link_mode == LinkMode::WebPortal {
                if let Ok(url) = original.join(&translated) { result = result.with_header("Location", format!("/_proxy/{url}")); }
            } else { result = result.with_header("Location", translated); }
        } else if key == "set-cookie" {
            result = result.with_header("Set-Cookie", rewrite_cookie_domain(text, target_rule, source_base));
        } else if key == "content-disposition" {
            if let Some(v) = crate::download_headers::compatible_disposition(text) { result = result.with_header("Content-Disposition", v); }
        } else if matches!(key, "content-location" | "link" | "refresh" | "access-control-allow-origin" | "content-security-policy" | "content-security-policy-report-only") {
            let translated = String::from_utf8(rewrite_urls(text.as_bytes(), target_rule, source_base)).unwrap_or_else(|_| text.to_string());
            result = result.with_header(key, translated);
        } else { result = result.with_header(key, text); }
    }
    result
}

/// A domain rule for deliberately native, live browsing. Unlike the legacy
/// raw fallback this carries the browser's method, session headers and body.
/// Do not follow redirects here: the browser must choose the next destination,
/// where a different domain rule (including Block) can be enforced.
// Only the destination matters, not the address of the client or of an
// outbound HTTP proxy. Skip both reads and writes for IP literals, configured
// private backends, local naming conventions and names resolving to LAN IPs.
async fn raw_cache_lan_destination(raw_url: &str, backend: Option<BackendAddress>) -> bool {
    if backend.is_some_and(|b| is_lan_or_local_host(&b.ip.to_string())) { return true; }
    let Ok(url) = url::Url::parse(raw_url) else { return false; };
    let Some(host) = url.host_str() else { return false; };
    if is_lan_or_local_host(host) { return true; }
    if backend.is_some() { return false; }
    let port = url.port_or_known_default().unwrap_or(80);
    let is_local = match tokio::time::timeout(Duration::from_secs(2), tokio::net::lookup_host((host, port))).await {
        Ok(Ok(addrs)) => addrs.into_iter().any(|a| is_lan_or_local_host(&a.ip().to_string())),
        _ => false, // A public site's offline cache remains useful on DNS failure.
    };
    is_local
}

async fn fetch_direct_raw_endpoint(
    state: &AppState, raw_url: &str, host: &str, backend: Option<BackendAddress>,
    req: &ParsedRequest, link_mode: LinkMode,
) -> HttpResponse {
    let policy = request_egress();
    let configured = current_egress(state).await;
    use serial_nat::egress::EgressPolicy;
    let proxies = match (&policy,&configured) {
        (EgressPolicy::Direct,EgressPolicy::Direct) => &[][..],
        (EgressPolicy::Socks5(p),EgressPolicy::Socks5(a)) if !p.is_empty() && p.iter().all(|proxy| a.contains(proxy)) && backend.is_none() => p.as_slice(),
        _ => return egress_denied(),
    };
    let mut cache_key = if !proxies.is_empty() { None } else { crate::raw_cache::key(req,raw_url,"domain-raw",backend,link_mode) };
    if cache_key.is_some() && raw_cache_lan_destination(raw_url,backend).await { cache_key=None; }
    let target = match url::Url::parse(raw_url) {
        Ok(u) if matches!(u.scheme(), "http" | "https") && u.host_str().is_some_and(|h| h.eq_ignore_ascii_case(host))
            && u.username().is_empty() && u.password().is_none() => u,
        _ => return HttpResponse::retro_error(400, "Bad Request", "Invalid Raw Endpoint URL", "The raw endpoint requires a valid HTTP(S) URL for this domain."),
    };
    let method = match reqwest::Method::from_bytes(req.method.as_bytes()) {
        Ok(m) => m,
        Err(_) => return HttpResponse::retro_error(400, "Bad Request", "Invalid Request Method", "The request method could not be forwarded."),
    };
    let builder = || {
        let mut builder = crate::ape_net::http_client_builder()
            .no_proxy().no_gzip().redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(8)).timeout(Duration::from_secs(45));
        if let Some(backend) = backend { builder = builder.resolve(host, SocketAddr::new(backend.ip, backend.port.unwrap_or(0))); }
        builder
    };
    let connection_tokens: Vec<String> = req.header("connection").unwrap_or("").split(',').map(|s| s.trim().to_ascii_lowercase()).collect();
    // reqwest gives an explicit URL port precedence over a DNS override. Remove
    // it only from the connection URL so the configured backend port wins;
    // keep the requested authority in Host and the requested name for TLS SNI.
    let mut connect_url = target.clone();
    let original_authority = target[url::Position::BeforeHost..url::Position::AfterPort].to_string();
    if backend.and_then(|b| b.port).is_some() { let _ = connect_url.set_port(None); }
    let request = |client: reqwest::Client| {
        let mut upstream = client.request(method.clone(), connect_url.clone());
        if backend.and_then(|b| b.port).is_some() { upstream = upstream.header(reqwest::header::HOST, original_authority.clone()); }
        for (name, value) in &req.headers {
            if matches!(name.as_str(), "host" | "connection" | "proxy-connection" | "proxy-authorization" | "proxy-authenticate" | "keep-alive" | "te" | "trailer" | "transfer-encoding" | "upgrade" | "content-length") || connection_tokens.contains(name) { continue; }
            // Portal destinations share the Studio origin; never leak its credentials.
            if link_mode == LinkMode::WebPortal && matches!(name.as_str(), "cookie" | "authorization" | "referer") { continue; }
            if let (Ok(k), Ok(v)) = (reqwest::header::HeaderName::from_bytes(name.as_bytes()), reqwest::header::HeaderValue::from_str(value)) {
                upstream = upstream.header(k, v);
            }
        }
        if !req.body.is_empty() { upstream = upstream.body(req.body.clone()); }
        upstream
    };
    let result = if proxies.is_empty() {
        match builder().build() {
            Ok(client) => request(client).send().await,
            Err(error) => Err(error),
        }
    } else {
        send_via_socks(proxies, builder, request).await
    };
    let mut response = match result {
        Ok(response) => response,
        Err(error) => {
            if let Some(cached) = load_raw_fallback(state, cache_key.as_ref(), link_mode).await { return cached; }
            return HttpResponse::retro_error(502, "Bad Gateway", "Raw Endpoint Unreachable", &html_escape(&error.to_string()));
        }
    };
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        if let Some(mut cached) = load_raw_fallback(state, cache_key.as_ref(), link_mode).await {
            cached = cached.with_header("X-RetroWeb-Upstream-Status", status.to_string());
            return cached;
        }
    }
    let headers = response.headers().clone();
    let content_type = headers.get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("application/octet-stream").to_string();
    let connection_tokens: Vec<String> = headers.get_all(reqwest::header::CONNECTION).iter().filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(',')).map(|v| v.trim().to_ascii_lowercase()).collect();
    let mut body = Vec::new();
    const LIMIT: usize = 128 * 1024 * 1024;
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) if chunk.len() <= LIMIT.saturating_sub(body.len()) => body.extend_from_slice(&chunk),
            Ok(Some(_)) => return HttpResponse::retro_error(502, "Bad Gateway", "Raw Response Too Large", "The upstream response exceeded the 128 MiB limit."),
            Ok(None) => break,
            Err(_) => {
                if let Some(cached) = load_raw_fallback(state, cache_key.as_ref(), link_mode).await { return cached; }
                return HttpResponse::retro_error(502, "Bad Gateway", "Incomplete Raw Response", "The upstream connection ended before the response was complete.");
            }
        }
    }
    if let Some(key) = &cache_key {
        if crate::raw_cache::response_safe(status, &headers, target.as_str()) && !raw_cache_lan_destination(target.as_str(), backend).await {
            store_raw_response(state, key, &content_type, &headers, target.as_str(), &body).await;
        } else if !matches!(status, 502 | 503 | 504) {
            invalidate_raw_cache(state, key).await;
        }
    }
    let attachment = headers.get(reqwest::header::CONTENT_DISPOSITION).and_then(|v| v.to_str().ok()).map(|v| crate::download_headers::is_attachment(Some(v))).unwrap_or(false);
    if link_mode == LinkMode::WebPortal && !attachment && !headers.contains_key(reqwest::header::CONTENT_ENCODING) && !(300..400).contains(&status) {
        body = rewrite_live_web_portal_body(&content_type, body, target.as_str());
    }
    state.stats.live_passthroughs.fetch_add(1, Ordering::Relaxed);
    let mut result = raw_upstream_response(status, &content_type, body, "domain-raw");
    for (name, value) in &headers {
        let key = name.as_str();
        if matches!(key, "connection" | "proxy-connection" | "keep-alive" | "proxy-authenticate" | "proxy-authorization" | "te" | "trailer" | "transfer-encoding" | "upgrade" | "content-type" | "server" | "x-retroweb-source") || connection_tokens.iter().any(|v| v == key) { continue; }
        if key == "content-length" && !req.method.eq_ignore_ascii_case("HEAD") { continue; }
        if link_mode == LinkMode::WebPortal && key == "set-cookie" { continue; }
        let Ok(text) = value.to_str() else { continue; };
        if text.chars().any(|c| c.is_control() && c != '\t') { continue; }
        if link_mode == LinkMode::WebPortal && key == "location" {
            if let Ok(url) = target.join(text) {
                result = result.with_header("Location", format!("/_proxy/{url}"));
            }
        } else if key == "content-disposition" {
            if let Some(v) = crate::download_headers::compatible_disposition(text) { result = result.with_header("Content-Disposition", v); }
        } else {
            result = result.with_header(name.as_str(), text);
        }
    }
    result
}

async fn fetch_raw_live_site(
    state: &AppState,
    host: &str,
    path_and_query: &str,
    req: &ParsedRequest,
    link_mode: LinkMode,
) -> HttpResponse {
    fetch_raw_live_site_with_ip(state, host, path_and_query, None, req, link_mode).await
}

async fn fetch_raw_live_site_ip(
    state: &AppState,
    host: &str,
    path_and_query: &str,
    backend: BackendAddress,
    req: &ParsedRequest,
    link_mode: LinkMode,
) -> HttpResponse {
    fetch_raw_live_site_with_ip(state, host, path_and_query, Some(backend), req, link_mode).await
}

fn build_domain_ip_client(host: &str, backend: BackendAddress) -> Result<reqwest::Client, reqwest::Error> {
    crate::ape_net::http_client_builder()
        .timeout(Duration::from_secs(20))
        .connect_timeout(Duration::from_secs(8))
        .no_proxy()
        .redirect(reqwest::redirect::Policy::limited(6))
        // Keep the URL hostname unchanged so HTTP Host and TLS SNI remain the requested domain.
        .resolve(host, SocketAddr::new(backend.ip, backend.port.unwrap_or(0)))
        .build()
}

fn egress_denied() -> HttpResponse {
    HttpResponse::retro_error(403, "Forbidden", "Network Access Restricted", "This destination is unavailable under the current network policy.")
}

fn socks_client_builder(builder: reqwest::ClientBuilder, proxy: std::net::SocketAddrV4) -> Result<reqwest::Client, reqwest::Error> {
    builder.no_proxy().proxy(reqwest::Proxy::all(format!("socks5://{proxy}"))?)
        .dns_resolver(std::sync::Arc::new(serial_nat::secure_dns::DohResolver)).build()
}

/// Retry connection-establishment failures only, never replay a request whose
/// application bytes may already have reached the destination. DNS uses
/// authenticated DoH, and connections always use explicit SOCKS endpoints.
async fn send_via_socks(
    proxies: &[std::net::SocketAddrV4],
    builder: impl Fn() -> reqwest::ClientBuilder,
    request: impl Fn(reqwest::Client) -> reqwest::RequestBuilder,
) -> Result<reqwest::Response, reqwest::Error> {
    assert!(!proxies.is_empty(), "SOCKS transport requires a configured endpoint");
    let mut last_error = None;
    for &proxy in proxies {
            let client = match socks_client_builder(builder(), proxy) {
                Ok(client) => client,
                Err(error) => { last_error = Some(error); continue; }
            };
            match request(client).send().await {
                Ok(response) => return Ok(response),
                Err(error) if error.is_connect() => last_error = Some(error),
                Err(error) => return Err(error),
            }
    }
    Err(last_error.expect("nonempty SOCKS pool"))
}

async fn fetch_raw_live_site_with_ip(
    state: &AppState,
    host: &str,
    path_and_query: &str,
    ip_override: Option<BackendAddress>,
    req: &ParsedRequest,
    link_mode: LinkMode,
) -> HttpResponse {
    let policy = request_egress();
    let configured = current_egress(state).await;
    if !policy.permitted_by(&configured) { return egress_denied(); }
    let restricted = policy.restricted();
    let proxies = match &policy {
        serial_nat::egress::EgressPolicy::Direct => &[][..],
        serial_nat::egress::EgressPolicy::Socks5(list) if !list.is_empty() && ip_override.is_none() => list.as_slice(),
        _ => return egress_denied(),
    };
    let cache_url = format!("http://{host}{path_and_query}");
    let mut cache_key = if restricted { None } else { crate::raw_cache::key(req, &cache_url, "live-raw", ip_override,link_mode) };
    if cache_key.is_some() && raw_cache_lan_destination(&cache_url, ip_override).await { cache_key = None; }
    let client = if let Some(ip) = ip_override {
        match build_domain_ip_client(host, ip) {
            Ok(client) => client,
            Err(error) => {
                return HttpResponse::retro_error(
                    502,
                    "Bad Gateway",
                    "Backend IP Override Setup Failed",
                    &html_escape(&error.to_string()),
                );
            }
        }
    } else {
        state.http_client.clone()
    };

    let https_url = format!("https://{host}{path_and_query}");
    let http_url = format!("http://{host}{path_and_query}");
    let local_target = ip_override
        .map(|backend| is_lan_or_local_host(&backend.ip.to_string()))
        .unwrap_or_else(|| is_lan_or_local_host(host));
    let (primary_url, fallback_url, primary_timeout) = if local_target {
        (&http_url, &https_url, 8)
    } else {
        (&https_url, &http_url, 12)
    };
    let send = |client: reqwest::Client, url: &str, seconds| client
        .get(url).header("User-Agent", concat!("RetroWeb/", env!("CARGO_PKG_VERSION"), " raw live passthrough"))
        .timeout(Duration::from_secs(seconds));
    let builder = || crate::ape_net::http_client_builder()
        .connect_timeout(Duration::from_secs(8))
        .redirect(reqwest::redirect::Policy::limited(6));
    let upstream = if proxies.is_empty() {
        match send(client.clone(), primary_url, primary_timeout).send().await {
            Ok(response) => Ok(response),
            Err(_) => send(client, fallback_url, 10).send().await,
        }
    } else {
        match send_via_socks(proxies, builder, |c| send(c, primary_url, primary_timeout)).await {
            Ok(response) => Ok(response),
            Err(_) => send_via_socks(proxies, builder, |c| send(c, fallback_url, 10)).await,
        }
    };

    let response = match upstream {
        Ok(response) => response,
        Err(error) => {
            if let Some(cached) = load_raw_fallback(state, cache_key.as_ref(), link_mode).await { return cached; }
            let target = ip_override
                .map(|ip| format!("{host} ({ip})"))
                .unwrap_or_else(|| host.to_string());
            return HttpResponse::retro_error(
                502,
                "Bad Gateway",
                "Upstream Host Unreachable",
                &format!(
                    "Could not reach <code>{target}</code> via local archive, ProtoWeb, Wayback Machine, or live HTTP(S): {}",
                    html_escape(&error.to_string())
                ),
            );
        }
    };

    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        if let Some(mut cached) = load_raw_fallback(state, cache_key.as_ref(), link_mode).await {
            cached = cached.with_header("X-RetroWeb-Upstream-Status", status.to_string());
            return cached;
        }
    }
    let response_url = response.url().to_string();
    let response_headers = response.headers().clone();
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("application/octet-stream")
        .to_string();
    let content_disposition = response.headers().get(reqwest::header::CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .and_then(crate::download_headers::compatible_disposition);
    let mut body = match response.bytes().await {
        Ok(bytes) => bytes.to_vec(),
        Err(error) => {
            if let Some(cached) = load_raw_fallback(state, cache_key.as_ref(), link_mode).await { return cached; }
            return HttpResponse::retro_error(
                502,
                "Bad Gateway",
                "Upstream Stream Error",
                &html_escape(&error.to_string()),
            );
        }
    };
    if let Some(key) = &cache_key {
        if crate::raw_cache::response_safe(status, &response_headers, &response_url) &&
            !response_headers.get_all("content-encoding").iter().any(|v| !v.to_str().is_ok_and(|s| s.trim().eq_ignore_ascii_case("identity"))) && !raw_cache_lan_destination(&response_url, ip_override).await {
            store_raw_response(state, key, &content_type, &response_headers, &response_url, &body).await;
        } else if !matches!(status, 502 | 503 | 504) {
            invalidate_raw_cache(state, key).await;
        }
    }
    if link_mode == LinkMode::WebPortal && !crate::download_headers::is_attachment(content_disposition.as_deref()) {
        body = rewrite_live_web_portal_body(&content_type, body, &response_url);
    }

    state
        .stats
        .live_passthroughs
        .fetch_add(1, Ordering::Relaxed);
    let source = if ip_override.is_some() {
        "domain-ip-override"
    } else {
        "live-raw"
    };
    let mut result = raw_upstream_response(status, &content_type, body, source);
    if let Some(value) = content_disposition { result = result.with_header("Content-Disposition", value); }
    result
}

// Cached bodies are always stored before portal URL rewriting so proxy and
// portal clients can each receive the correct representation on replay.
async fn store_raw_response(state: &AppState, key: &crate::raw_cache::CacheKey, content_type: &str, headers: &reqwest::header::HeaderMap, final_url: &str, body: &[u8]) {
    if body.len() > crate::raw_cache::MAX_BODY { invalidate_raw_cache(state, key).await; return; }
    let mut saved = Vec::new();
    for name in ["content-encoding", "content-language", "content-disposition", "x-ua-compatible", "x-robots-tag"] {
        for v in headers.get_all(name).iter() {
            if let Ok(v) = v.to_str() {
                if v.len() <= 8192 && !v.chars().any(|c| c.is_control() && c != '\t') {
                    if name == "content-disposition" {
                        if let Some(v) = crate::download_headers::compatible_disposition(v) { saved.push((name.to_string(), v)); }
                    } else { saved.push((name.to_string(), v.to_string())); }
                }
            }
        }
    }
    let key = &key.primary;
    let meta = crate::raw_cache::path(&state.data_dir, key);
    let _ = state.cache_writes.submit(&meta, body.len(), || {
        let entry = crate::raw_cache::Entry { content_type: content_type.to_string(), headers: saved, final_url: final_url.to_string(), body: body.to_vec() };
        let (dir, key, meta, index) = (state.data_dir.clone(), key.to_owned(), meta.clone(), state.search_index.clone());
        async move {
            if let Err(e) = crate::raw_cache::store(&dir, &key, &entry).await { tracing::warn!("could not store raw live cache: {e}"); } else { index.notify(meta); }
        }
    });
}

async fn invalidate_raw_cache(state: &AppState, key: &crate::raw_cache::CacheKey) {
    let meta = crate::raw_cache::path(&state.data_dir, &key.primary);
    let invalidate = |dir: std::path::PathBuf, key: String, shared: bool| async move {
        if shared { crate::raw_cache::invalidate_shared(&dir, &key).await; }
        else { crate::raw_cache::invalidate(&dir, &key).await; }
    };
    if !state.cache_writes.submit(&meta, 0, || invalidate(state.data_dir.clone(), key.primary.clone(), key.shared)) {
        state.cache_writes.invalidate(&meta, invalidate(state.data_dir.clone(), key.primary.clone(), key.shared)).await;
    }
}

async fn load_raw_fallback(state: &AppState, key: Option<&crate::raw_cache::CacheKey>, link_mode: LinkMode) -> Option<HttpResponse> {
    let key = key?;
    let meta = crate::raw_cache::path(&state.data_dir, &key.primary);
    if !state.cache_writes.wait_key(&meta).await { return None; }
    let (dir, primary, legacy, path) = (state.data_dir.clone(), key.primary.clone(), key.legacy.clone(), meta.clone());
    let (mut entry, from_legacy) = state.cache_writes.read(async move {
        if let Some(entry) = crate::raw_cache::load(&dir, &primary).await { return Some((entry, false)); }
        // A corrupt/currently invalidated primary must not resurrect old data.
        if !matches!(tokio::fs::try_exists(path).await, Ok(false)) { return None; }
        crate::raw_cache::load(&dir, &legacy?).await.map(|entry| (entry, true))
    }).await?;
    // Reject old cache entries whose redirect target is now local as well.
    if raw_cache_lan_destination(&entry.final_url, None).await { return None; }
    // Legacy raw metadata stores only the final URL, not the original
    // request URL/backend. An exact old request key is the only safe way to
    // identify it. Once found, promote the unencoded representation for all
    // browsers without disturbing a newer response or invalidation.
    if from_legacy && !entry.headers.iter().any(|(k, v)| k.eq_ignore_ascii_case("content-encoding") && !v.trim().eq_ignore_ascii_case("identity")) {
        let _ = state.cache_writes.submit_if_missing(&meta, entry.body.len(), || {
            let (dir, primary, entry, path, index) = (state.data_dir.clone(), key.primary.clone(), entry.clone(), meta.clone(), state.search_index.clone());
            async move {
                if let Err(error) = crate::raw_cache::store(&dir, &primary, &entry).await {
                    tracing::warn!("could not promote raw-live cache: {error}");
                } else { index.notify(path); }
            }
        });
    }
    let attachment = entry.headers.iter().find(|(k,_)| k == "content-disposition").map(|(_,v)| v.as_str());
    let encoded = entry.headers.iter().any(|(k,_)| k == "content-encoding");
    if link_mode == LinkMode::WebPortal && !encoded && !crate::download_headers::is_attachment(attachment) {
        entry.body = rewrite_live_web_portal_body(&entry.content_type, entry.body, &entry.final_url);
    }
    let mut response = raw_upstream_response(200, &entry.content_type, entry.body, "raw-live-cache");
    response.extra_headers.extend(entry.headers);
    // Ask clients to recheck next time; the saved bytes themselves remain on disk.
    response = response.with_header("Cache-Control", "no-store");
    response = response.with_header("Warning", "110 RetroWeb \"Response is stale\"");
    Some(response)
}

fn rewrite_live_web_portal_body(content_type: &str, body: Vec<u8>, base_url: &str) -> Vec<u8> {
    let mime = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if mime != "text/html" && mime != "application/xhtml+xml" && mime != "text/css" {
        return body;
    }

    // Preserve the original byte stream for legacy single-byte pages while letting
    // the ASCII HTML/CSS URL rewriter inspect delimiters and attributes safely.
    let source: String = body.iter().map(|byte| char::from(*byte)).collect();
    let rewritten = if mime == "text/css" {
        crate::html_retro::rewrite_css_urls(&source, base_url, LinkMode::WebPortal)
    } else {
        crate::html_retro::rewrite_html_attributes(&source, base_url, LinkMode::WebPortal)
    };
    rewritten
        .chars()
        .map(|ch| u8::try_from(ch as u32).unwrap_or(b'?'))
        .collect()
}

async fn try_browservice_redirect(
    state: &AppState,
    host: &str,
    path_and_query: &str,
    req: &ParsedRequest,
    link_mode: LinkMode,
    enabled: bool,
    port: u16,
) -> Option<HttpResponse> {
    if request_egress().restricted() || must_route_raw_live(host)
        || !enabled
        || !state.browservice.is_available()
        || !is_guest_browser_capable(req.header("user-agent"))
        || !is_likely_document_navigation(path_and_query, req)
    {
        return None;
    }
    if current_egress(state).await.restricted() { return None; }
    if !state.browservice.ensure_runtime_ready().await {
        return None;
    }

    state.stats.browservice_hits.fetch_add(1, Ordering::Relaxed);
    let url = format!("http://{host}:{port}{path_and_query}");
    let destination = match link_mode {
        LinkMode::ForwardProxy => url,
        LinkMode::WebPortal => format!("/_proxy/{url}"),
    };
    Some(HttpResponse::redirect(
        destination,
        "browservice-88-redirect",
    ))
}

#[derive(Debug)]
enum ClientHelloInspection {
    NativeTls { sslv3: bool, prefix: Vec<u8> },
    Sslv2CompatSsl3 { record: Vec<u8> },
    Other { prefix: Vec<u8> },
}

async fn peek_at_least(
    client: &TcpStream,
    buffer: &mut [u8],
    needed: usize,
    deadline: tokio::time::Instant,
) -> io::Result<usize> {
    loop {
        let n = tokio::time::timeout_at(deadline, client.peek(buffer)).await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "TLS inspection timed out"))??;
        if n >= needed || n == 0 || tokio::time::Instant::now() >= deadline {
            return Ok(n);
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

// Only the loopback-only transparent listener accepts this private framing.
// It is prepended by serial-nat, not by the PPP browser.
async fn read_ppp_https_identity(client: &mut TcpStream) -> io::Result<Option<String>> {
    const PREFIX: &[u8] = b"RETROWEB-PPP-HTTPS ";
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut first = [0u8; 1];
        if client.peek(&mut first).await? == 0 || first[0] != PREFIX[0] {
            return Ok(None);
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut peeked = [0u8; 19];
        let n = peek_at_least(client, &mut peeked, PREFIX.len(), deadline).await?;
        if n < PREFIX.len() || &peeked[..PREFIX.len()] != PREFIX { return Ok(None); }
        let mut line = Vec::new();
        loop {
            let byte = client.read_u8().await?;
            line.push(byte);
            if line.len() > PREFIX.len() + 255 {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "PPP HTTPS identity too long"));
            }
            if byte == b'\n' { break; }
        }
        if !line.ends_with(b"\r\n") {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid PPP HTTPS identity"));
        }
        let host = std::str::from_utf8(&line[PREFIX.len()..line.len()-2])
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "non-ASCII PPP HTTPS identity"))?;
        if host.is_empty() || host.len() > 253 || !host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-') {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid PPP HTTPS hostname"));
        }
        Ok(Some(host.to_ascii_lowercase()))
    }).await.map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "PPP HTTPS identity timeout"))?
}

async fn read_ppp_ftp_identity(client:&mut TcpStream)->io::Result<Option<(String,std::net::Ipv4Addr,u64)>> {
    const PREFIX:&[u8]=b"RETROWEB-PPP-FTP ";
    tokio::time::timeout(Duration::from_secs(10),async {
        let mut first=[0u8;1];if client.peek(&mut first).await?==0 || first[0]!=PREFIX[0] {return Ok(None)}
        let mut peeked=[0u8;17];let n=peek_at_least(client,&mut peeked,PREFIX.len(),tokio::time::Instant::now()+Duration::from_secs(5)).await?;
        if n<PREFIX.len() || &peeked[..PREFIX.len()]!=PREFIX{return Ok(None)}
        let mut line=Vec::new();loop {let b=client.read_u8().await?;line.push(b);if line.len()>340{return Err(io::Error::new(io::ErrorKind::InvalidData,"FTP identity too long"))}if b==b'\n'{break}}
        let raw=std::str::from_utf8(&line[PREFIX.len()..]).map_err(|_|io::Error::new(io::ErrorKind::InvalidData,"bad FTP identity"))?;
        let v:Vec<&str>=raw.trim_end_matches([ '\r','\n']).split(' ').collect();
        if v.len()!=3 || v[0].is_empty() || v[0].len()>253 || !v[0].bytes().all(|b|b.is_ascii_alphanumeric()||b==b'.'||b==b'-') {return Err(io::Error::new(io::ErrorKind::InvalidData,"bad FTP identity"))}
        let remote=v[1].parse().map_err(|_|io::Error::new(io::ErrorKind::InvalidData,"bad FTP address"))?;
        let bridge=v[2].parse().map_err(|_|io::Error::new(io::ErrorKind::InvalidData,"bad FTP bridge"))?;
        Ok(Some((v[0].to_ascii_lowercase(),remote,bridge)))
    }).await.map_err(|_|io::Error::new(io::ErrorKind::TimedOut,"FTP identity timeout"))?
}

async fn peek_transparent_tls_sni(client: &TcpStream) -> io::Result<Option<String>> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut header = [0u8; 5];
    let header_len = header.len();
    let n = peek_at_least(client, &mut header, header_len, deadline).await?;
    if n < header.len() || header[0] != 0x16 || header[1] != 0x03 {
        return Ok(None);
    }
    let record_len = u16::from_be_bytes([header[3], header[4]]) as usize;
    if !(4..=18_432).contains(&record_len) {
        return Ok(None);
    }
    let mut record = vec![0u8; record_len + 5];
    let record_len = record.len();
    let n = peek_at_least(client, &mut record, record_len, deadline).await?;
    if n < record.len() {
        return Ok(None);
    }
    record.truncate(n);
    Ok(tls_client_hello_sni(&record))
}

fn tls_client_hello_sni(record: &[u8]) -> Option<String> {
    if record.len() < 9 || record[0] != 0x16 || record[5] != 0x01 {
        return None;
    }
    let hs_len = ((record[6] as usize) << 16) | ((record[7] as usize) << 8) | record[8] as usize;
    let end = (9 + hs_len).min(record.len());
    let mut p = 9 + 2 + 32;
    let session_len = *record.get(p)? as usize;
    p = p.checked_add(1 + session_len)?;
    let cipher_len = u16::from_be_bytes([*record.get(p)?, *record.get(p + 1)?]) as usize;
    p = p.checked_add(2 + cipher_len)?;
    let compression_len = *record.get(p)? as usize;
    p = p.checked_add(1 + compression_len)?;
    let extensions_len = u16::from_be_bytes([*record.get(p)?, *record.get(p + 1)?]) as usize;
    p += 2;
    let ext_end = p.checked_add(extensions_len)?.min(end);
    while p + 4 <= ext_end {
        let kind = u16::from_be_bytes([record[p], record[p + 1]]);
        let len = u16::from_be_bytes([record[p + 2], record[p + 3]]) as usize;
        p += 4;
        let next = p.checked_add(len)?;
        if next > ext_end {
            return None;
        }
        if kind == 0 && len >= 5 {
            let list_len = u16::from_be_bytes([record[p], record[p + 1]]) as usize;
            let mut q = p + 2;
            let list_end = (q + list_len).min(next);
            while q + 3 <= list_end {
                let name_type = record[q];
                let name_len = u16::from_be_bytes([record[q + 1], record[q + 2]]) as usize;
                q += 3;
                if q + name_len > list_end {
                    return None;
                }
                if name_type == 0 {
                    return std::str::from_utf8(&record[q..q + name_len])
                        .ok()
                        .filter(|host| !host.is_empty() && host.is_ascii())
                        .map(|host| host.to_ascii_lowercase());
                }
                q += name_len;
            }
        }
        p = next;
    }
    None
}

async fn inspect_client_hello(client: &TcpStream) -> io::Result<ClientHelloInspection> {
    // Give old Winsock/IE stacks a short window to deliver a complete initial record.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut first = [0u8; 2];
    let n = peek_at_least(client, &mut first, 2, deadline).await?;
    if n < 2 {
        return Ok(ClientHelloInspection::Other {
            prefix: first[..n].to_vec(),
        });
    }

    // IE 5/6 may send the SSLv2-compatible ClientHello record format while
    // advertising SSLv3 (0x0300). This is only a legacy hello envelope, not
    // negotiation of the obsolete SSLv2 protocol itself.
    if first[0] & 0x80 != 0 {
        let body_len = (((first[0] & 0x7f) as usize) << 8) | first[1] as usize;
        if !(9..=0x7fff).contains(&body_len) {
            return Ok(ClientHelloInspection::Other {
                prefix: first.to_vec(),
            });
        }
        let mut record = vec![0u8; body_len + 2];
        let record_len = record.len();
        let n = peek_at_least(client, &mut record, record_len, deadline).await?;
        if n < record.len() {
            record.truncate(n);
            return Ok(ClientHelloInspection::Other { prefix: record });
        }
        if is_sslv2_compatible_sslv3_hello(&record) {
            return Ok(ClientHelloInspection::Sslv2CompatSsl3 { record });
        }
        return Ok(ClientHelloInspection::Other { prefix: record });
    }

    let mut prefix = [0u8; 11];
    let prefix_len = prefix.len();
    let n = peek_at_least(client, &mut prefix, prefix_len, deadline).await?;
    let bytes = prefix[..n].to_vec();
    let native_client_hello = n >= 11 && prefix[0] == 0x16 && prefix[5] == 0x01;
    let sslv3 = native_client_hello && prefix[9] == 0x03 && prefix[10] == 0x00;
    if native_client_hello {
        // The export suite decision requires the full SSLv3 ClientHello cipher
        // list, even when its record arrives fragmented across TCP packets. For
        // modern TLS this is diagnostic only, so do not delay its handshake.
        let length = u16::from_be_bytes([prefix[3], prefix[4]]) as usize;
        let record = if length <= 18_432 {
            let mut buf = vec![0; length.saturating_add(5).max(n)];
            let needed = buf.len();
            let got = if sslv3 {
                peek_at_least(client, &mut buf, needed, deadline).await?
            } else {
                client.peek(&mut buf).await?
            };
            buf.truncate(got);
            buf
        } else { bytes };
        Ok(ClientHelloInspection::NativeTls { sslv3, prefix: record })
    } else {
        Ok(ClientHelloInspection::Other { prefix: bytes })
    }
}

fn is_sslv2_compatible_sslv3_hello(record: &[u8]) -> bool {
    if record.len() < 11 || record[0] & 0x80 == 0 {
        return false;
    }
    let body_len = (((record[0] & 0x7f) as usize) << 8) | record[1] as usize;
    if body_len + 2 != record.len() {
        return false;
    }
    let hello = &record[2..];
    if hello[0] != 0x01 || hello[1..3] != [0x03, 0x00] {
        return false;
    }
    let cipher_len = u16::from_be_bytes([hello[3], hello[4]]) as usize;
    let session_len = u16::from_be_bytes([hello[5], hello[6]]) as usize;
    let challenge_len = u16::from_be_bytes([hello[7], hello[8]]) as usize;
    if cipher_len == 0
        || cipher_len % 3 != 0
        || session_len != 0
        || !(16..=32).contains(&challenge_len)
    {
        return false;
    }
    let Some(end) = 9usize
        .checked_add(cipher_len)
        .and_then(|end| end.checked_add(session_len))
        .and_then(|end| end.checked_add(challenge_len))
    else {
        return false;
    };
    end == hello.len()
        && hello[9..9 + cipher_len]
            .chunks_exact(3)
            .any(|cipher| cipher[0] == 0)
}

// Return only public cipher suite identifiers, never the client's random or session bytes.
fn client_hello_suites(record: &[u8]) -> Option<Vec<String>> {
    if record.first()? & 0x80 != 0 {
        if record.len() < 11 || record[2] != 1 { return None; }
        let len = u16::from_be_bytes([record[5], record[6]]) as usize;
        if len == 0 || len % 3 != 0 || 11usize.checked_add(len)? > record.len() { return None; }
        Some(record[11..11+len].chunks_exact(3).take(64).map(|v| {
            if v[0] == 0 { format!("0x{:02X}{:02X}", v[1], v[2]) }
            else { format!("sslv2:0x{:02X}{:02X}{:02X}", v[0], v[1], v[2]) }
        }).collect())
    } else {
        if record.len() < 44 || record[0] != 0x16 || record[5] != 1 { return None; }
        let session_len = *record.get(43)? as usize;
        let pos = 44usize.checked_add(session_len)?;
        let len = u16::from_be_bytes([*record.get(pos)?, *record.get(pos+1)?]) as usize;
        if len == 0 || len % 2 != 0 { return None; }
        let ciphers = record.get(pos+2..pos.checked_add(2)?.checked_add(len)?)?;
        Some(ciphers.chunks_exact(2).take(64).map(|v| format!("0x{:02X}{:02X}", v[0], v[1])).collect())
    }
}

async fn handle_connect_mitm(
    client: TcpStream,
    connect_host: &str,
    peer_addr: String,
    state: Arc<AppState>,
    allow_sslv3: bool,
    allow_export40: bool,
    unknown_host: bool,
) {
    let inspection = match inspect_client_hello(&client).await {
        Ok(inspection) => inspection,
        Err(error) => {
            tracing::warn!(
                "could not inspect HTTPS ClientHello for {connect_host} from {peer_addr}: {error}"
            );
            return;
        }
    };
    let (sslv3_hello, hello_style, initial_prefix) = match inspection {
        ClientHelloInspection::NativeTls { sslv3, prefix } => (sslv3, "TLS-record", prefix),
        ClientHelloInspection::Sslv2CompatSsl3 { record } => {
            (true, "SSLv2-compatible SSLv3", record)
        }
        ClientHelloInspection::Other { prefix } => (false, "unrecognized", prefix),
    };
    let sslv3_only = allow_sslv3 && sslv3_hello;
    let suites = client_hello_suites(&initial_prefix);
    let offered_suites = suites.as_ref().map(|s| s.join(",")).unwrap_or_else(|| "unavailable (partial or unrecognized hello)".into());
    // Only fall back to the isolated old library if the SSLv3 hello offers
    // an export suite but none of the normal supported RSA suites.
    let needs_export = sslv3_only && suites.as_ref().is_some_and(|s| {
        s.iter().any(|x| matches!(x.as_str(), "0x0003" | "0x0006" | "0x0008")) &&
        !s.iter().any(|x| matches!(x.as_str(), "0x0004" | "0x0005" | "0x000A" | "0x002F" | "0x0035"))
    });
    tracing::info!(
        "HTTPS MITM ClientHello for {connect_host} from {peer_addr}: format={hello_style}, sslv3_hello={sslv3_hello}, sslv3_enabled={allow_sslv3}, selected_method={}, offered_suites={offered_suites}",
        if needs_export { "SSLv3-export" } else if sslv3_only { "SSLv3-only" } else { "TLS" },
    );
    if needs_export && !allow_export40 {
        tracing::warn!("HTTPS MITM rejected 40-bit SSLv3 for {connect_host} from {peer_addr}: export compatibility disabled; enable only on an isolated network");
        return;
    }
    if unknown_host {
        tracing::warn!("HTTPS MITM has no DNS or SNI hostname for {connect_host}; trying experimental wildcard certificate; browser may reject it");
    }

    let (tls, tls_version, tls_cipher, tls_session_reused, export_bridge): (Box<dyn InterceptStream>, String, String, bool, Option<tokio::task::JoinHandle<io::Result<()>>>) = if needs_export {
        #[cfg(feature = "ssl40")]
        {
            let (cert, key) = match state.mitm_authority.export_identity(connect_host, unknown_host) {
                Ok(identity) => identity,
                Err(error) => { tracing::warn!("could not issue export SSL certificate for {connect_host}: {error:#}"); return; }
            };
            match tokio::time::timeout(Duration::from_secs(25), crate::ssl40::accept(client, &cert, &key)).await {
                Ok(Ok((stream, cipher, task))) => (Box::new(stream), "SSLv3".to_string(), cipher, false, Some(task)),
                Ok(Err(error)) => { tracing::warn!("HTTPS MITM 40-bit SSLv3 handshake failed for {connect_host} from {peer_addr}: {error}"); return; }
                Err(_) => { tracing::warn!("HTTPS MITM 40-bit SSLv3 handshake timed out for {connect_host} from {peer_addr}"); return; }
            }
        }
        #[cfg(not(feature = "ssl40"))]
        { tracing::warn!("40-bit SSLv3 export support was not compiled into this build"); return; }
    } else {
        let acceptor_result = if unknown_host {
            state.mitm_authority.acceptor_for_unknown_host(connect_host, allow_sslv3, sslv3_only)
        } else {
            state.mitm_authority.acceptor_for_host(connect_host, allow_sslv3, sslv3_only)
        };
        let acceptor = match acceptor_result {
            Ok(acceptor) => acceptor,
            Err(error) => { tracing::warn!("could not issue HTTPS interception certificate for {connect_host}: {error:#}"); return; }
        };
        let ssl = match Ssl::new(acceptor.context()) {
            Ok(ssl) => ssl,
            Err(error) => { tracing::warn!("could not initialize HTTPS interception for {connect_host}: {error}"); return; }
        };
        let mut tls = match SslStream::new(ssl, client) {
            Ok(tls) => tls,
            Err(error) => { tracing::warn!("could not create TLS stream for {connect_host}: {error}"); return; }
        };
        match tokio::time::timeout(Duration::from_secs(25), Pin::new(&mut tls).accept()).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => { tracing::warn!("HTTPS MITM TLS handshake failed for {connect_host} from {peer_addr}: {error}"); return; }
            Err(_) => { tracing::warn!("HTTPS MITM TLS handshake timed out for {connect_host} from {peer_addr}"); return; }
        }
        let version = tls.ssl().version_str().to_string();
        let cipher = tls.ssl().current_cipher().map(|c| c.name().to_string()).unwrap_or_else(|| "unknown".to_string());
        let reused = tls.ssl().session_reused();
        (Box::new(tls), version, cipher, reused, None)
    };
    tracing::info!("HTTPS MITM TLS established for {connect_host} from {peer_addr}: {tls_version} / {tls_cipher}, session_reused={tls_session_reused}");

    let mut reader = tokio::io::BufReader::with_capacity(8192, tls);
    for _req_idx in 0..500usize {
        let request =
            tokio::time::timeout(Duration::from_secs(60), read_http_request(&mut reader)).await;
        let req = match request {
            Ok(Ok(Some(req))) => req,
            Ok(Ok(None)) => {
                tracing::warn!(
                    "HTTPS MITM client {peer_addr} closed TLS before sending an HTTP request to {connect_host}"
                );
                return;
            }
            Ok(Err(error)) => {
                tracing::warn!(
                    "HTTPS MITM could not parse/read the first HTTP request from {peer_addr} for {connect_host} over {tls_version} / {tls_cipher}: {error}"
                );
                return;
            }
            Err(_) => {
                tracing::warn!(
                    "HTTPS MITM timed out waiting for an HTTP request from {peer_addr} for {connect_host} over {tls_version} / {tls_cipher}"
                );
                return;
            }
        };
        let target_host = req
            .header("host")
            .and_then(parse_host_authority)
            .map(|(host, _)| host)
            .unwrap_or_else(|| connect_host.to_ascii_lowercase());
        if !unknown_host && !target_host.eq_ignore_ascii_case(connect_host) {
            let response = HttpResponse::retro_error(
                421,
                "Misdirected Request",
                "HTTPS Host Does Not Match CONNECT Target",
                "The encrypted request Host header did not match the hostname used for CONNECT.",
            );
            let _ = write_http_response(
                reader.get_mut(),
                &req.version,
                &req.method,
                &response,
                ModemProfile::Unlimited,
            )
            .await;
            return;
        }

        let path_and_query = match &req.target {
            TargetKind::Origin { path_and_query } => path_and_query.clone(),
            TargetKind::ForwardHttp {
                host,
                path_and_query,
                ..
            } if host.eq_ignore_ascii_case(&target_host) => path_and_query.clone(),
            _ => {
                let response = HttpResponse::retro_error(
                    400,
                    "Bad Request",
                    "Unsupported Request Target inside HTTPS",
                    "The HTTPS proxy expects an origin-form path such as <code>/index.html</code>.",
                );
                let _ = write_http_response(
                    reader.get_mut(),
                    &req.version,
                    &req.method,
                    &response,
                    ModemProfile::Unlimited,
                )
                .await;
                return;
            }
        };
        state
            .stats
            .forward_proxy_requests
            .fetch_add(1, Ordering::Relaxed);
        let response = if let Some(ca_response) = try_serve_mitm_ca(&state, &path_and_query) {
            ca_response
        } else if let Some(asset_response) = try_serve_internal_asset(&path_and_query) {
            asset_response
        } else {
            route_retro_http(
                &state,
                &target_host,
                &path_and_query,
                &req,
                &peer_addr,
                LinkMode::ForwardProxy,
                None,
                None,
                Some(format!("https://{target_host}{path_and_query}")),
            )
            .await
        };
        if req.method.eq_ignore_ascii_case("GET") && response.status == 200
            && response.content_type.to_ascii_lowercase().contains("html")
            && is_likely_document_navigation(&path_and_query, &req) {
            state.document_sources.record(&peer_addr, req.header("user-agent"), false,
                &format!("https://{target_host}{path_and_query}"), response.source_tag.starts_with("wayback-")).await;
        }
        let response_status = response.status;
        let response_size = response.body.len();
        let response_source = response.source_tag.clone();
        let response_url = format!("https://{target_host}{path_and_query}");
        let write_result = write_http_response_legacy_tls(
            reader.get_mut(),
            &req.method,
            &response,
            ModemProfile::Unlimited,
        )
        .await;
        match write_result {
            Ok(()) => {}
            Err(error) => {
                tracing::warn!(
                    "HTTPS MITM response write failed for {response_url} to {peer_addr} over {tls_version} / {tls_cipher}: {error}"
                );
                state
                    .push_log(
                        peer_addr.clone(),
                        "https-intercept",
                        &req.method,
                        response_url,
                        "https-response-write-error",
                        0,
                        0,
                        ModemProfile::Unlimited,
                    )
                    .await;
                return;
            }
        };
        // The export bridge uses an in-memory duplex stream: its flush does not
        // mean the encrypted bytes have reached the socket. Close the application
        // side and wait for the bridge to finish before logging delivery.
        drop(reader);
        if let Some(mut bridge) = export_bridge {
            match tokio::time::timeout(Duration::from_secs(30), &mut bridge).await {
                Ok(Ok(Ok(()))) => {},
                Ok(Ok(Err(error))) => {
                    tracing::warn!("HTTPS MITM export response delivery failed for {response_url} to {peer_addr}: {error}");
                    return;
                },
                Ok(Err(error)) => {
                    tracing::warn!("HTTPS MITM export bridge failed for {response_url} to {peer_addr}: {error}");
                    return;
                },
                Err(_) => {
                    bridge.abort();
                    tracing::warn!("HTTPS MITM export response delivery timed out for {response_url} to {peer_addr}");
                    return;
                }
            }
        }
        // Log only after the complete response has been flushed through the TLS stream.
        state
            .push_log(
                peer_addr.clone(),
                "https-intercept",
                &req.method,
                response_url,
                &response_source,
                response_status,
                response_size,
                ModemProfile::Unlimited,
            )
            .await;
        // Legacy Internet Explorer versions have known TLS shutdown interoperability
        // problems with a server-sent close_notify. The HTTP response has an exact
        // Content-Length and the connection is not reused, so close the underlying
        // socket without an additional TLS shutdown alert for this client-facing leg.
        tracing::info!(
            "HTTPS MITM closing legacy TLS socket without close_notify for {peer_addr} after {response_source} response"
        );
        return;
    }
}

#[cfg(test)]
mod archive_year_port_tests {
    use super::{
        archive_year_for_port, build_domain_ip_client, BackendAddress, is_lan_or_local_host, must_route_raw_live,
        normalize_web_proxy_target, parse_host_authority, raw_upstream_response, read_ppp_https_identity,
        rewrite_live_web_portal_body, rewrite_managed_location, rewrite_managed_set_cookie,
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use std::time::Duration;

    #[test]
    fn viewport_speed_bypass_matches_only_enabled_http_virtual_port() {
        assert!(super::is_browservice_port_url("http://example.test:88/__bv__/act?x=1",true,88));
        assert!(super::is_browservice_port_url("http://example.test:18888/",true,18888));
        assert!(!super::is_browservice_port_url("http://example.test:88/",false,88));
        assert!(!super::is_browservice_port_url("http://example.test/",true,88));
        assert!(!super::is_browservice_port_url("ftp://example.test:88/",true,88));
        assert!(super::is_browservice_port_url("https://example.test:88/",true,88));
        assert!(!super::is_browservice_port_url("http://example.test:1999/",true,1999));
    }

    #[test]
    fn raw_portal_html_resolves_parent_relative_assets_against_upstream_url() {
        let html = br#"<table background="../img/index02/TopBanner.gif"><img src="../img/index02/Banner_NAV/Banner_Nav_04.gif">"#;
        let rewritten = rewrite_live_web_portal_body(
            "text/html; charset=windows-1252",
            html.to_vec(),
            "http://10.0.0.4/index02/page.html",
        );
        let rewritten = String::from_utf8(rewritten).unwrap();
        assert!(
            rewritten.contains(r#"background="/_proxy/http://10.0.0.4/img/index02/TopBanner.gif""#)
        );
        assert!(rewritten
            .contains(r#"src="/_proxy/http://10.0.0.4/img/index02/Banner_NAV/Banner_Nav_04.gif""#));
    }

    #[test]
    fn managed_site_portal_redirects_and_cookies_stay_under_site_prefix() {
        assert_eq!(
            rewrite_managed_location(
                "../login.php?op=enter",
                "http://legacy.example/admin/index.php"
            ),
            "/_proxy/http://legacy.example/login.php?op=enter"
        );
        assert_eq!(
            rewrite_managed_set_cookie(
                "PHPSESSID=abc; Path=/; Domain=.legacy.example; HttpOnly",
                "legacy.example"
            ),
            "PHPSESSID=abc; Path=/_proxy/http://legacy.example/; HttpOnly"
        );
    }

    #[test]
    fn web_proxy_relative_filename_uses_referer_domain_and_path() {
        assert_eq!(
            normalize_web_proxy_target(
                "filename.php",
                Some("http://example.test/account/page.html")
            ),
            "http://example.test/account/filename.php"
        );
        assert_eq!(
            normalize_web_proxy_target(
                "/account/filename.php?x=1",
                Some("http://example.test/dir/page.html")
            ),
            "http://example.test/account/filename.php?x=1"
        );
        assert_eq!(
            normalize_web_proxy_target(
                "http:/example.test/account/filename.php",
                Some("http://other.test")
            ),
            "http://example.test/account/filename.php"
        );
    }

    async fn inspect_hello(record: Vec<u8>) -> super::ClientHelloInspection {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            super::inspect_client_hello(&stream).await.unwrap()
        });
        let mut client = TcpStream::connect(addr).await.unwrap();
        client.write_all(&record).await.unwrap();
        server.await.unwrap()
    }

    fn sslv2_compatible_hello() -> Vec<u8> {
        let ciphers = [
            0x00, 0x00, 0x0a, // TLS_RSA_WITH_3DES_EDE_CBC_SHA
            0x00, 0x00, 0x04, // TLS_RSA_WITH_RC4_128_MD5
            0x07, 0x00, 0xc0, // SSL2 3DES alias
            0x00, 0x00, 0xff, // renegotiation SCSV
        ];
        let mut body = vec![
            0x01,
            0x03,
            0x00,
            0x00,
            ciphers.len() as u8,
            0x00,
            0x00,
            0x00,
            0x10,
        ];
        body.extend_from_slice(&ciphers);
        body.extend(0u8..16);
        let len = body.len();
        let mut record = vec![0x80 | ((len >> 8) as u8), len as u8];
        record.extend_from_slice(&body);
        record
    }

    #[tokio::test]
    async fn detects_native_sslv3_client_hello_without_consuming_it() {
        let record = [
            0x16, 0x03, 0x00, 0x00, 0x06, 0x01, 0x00, 0x00, 0x02, 0x03, 0x00,
        ];
        assert!(matches!(
            inspect_hello(record.to_vec()).await,
            super::ClientHelloInspection::NativeTls { sslv3: true, .. }
        ));
    }

    #[tokio::test]
    async fn keeps_native_tls_client_hello_on_tls_method() {
        let record = [
            0x16, 0x03, 0x01, 0x00, 0x06, 0x01, 0x00, 0x00, 0x02, 0x03, 0x01,
        ];
        assert!(matches!(
            inspect_hello(record.to_vec()).await,
            super::ClientHelloInspection::NativeTls { sslv3: false, .. }
        ));
    }

    #[tokio::test]
    async fn recognizes_ie_style_sslv2_compatible_sslv3_hello_without_consuming_it() {
        let hello = sslv2_compatible_hello();
        let inspection = inspect_hello(hello.clone()).await;
        assert!(matches!(
            inspection,
            super::ClientHelloInspection::Sslv2CompatSsl3 { record } if record == hello
        ));
    }

    #[tokio::test]
    async fn fragmented_native_sslv3_hello_retains_export_cipher_list() {
        use tokio::io::AsyncWriteExt;
        let mut hello = vec![0x16, 3, 0, 0, 45, 1, 0, 0, 41, 3, 0];
        hello.extend([0; 32]); hello.push(0); hello.extend([0, 4, 0, 3, 0, 8]);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            super::inspect_client_hello(&stream).await.unwrap()
        });
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream.write_all(&hello[..11]).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        stream.write_all(&hello[11..]).await.unwrap();
        match task.await.unwrap() {
            super::ClientHelloInspection::NativeTls { sslv3: true, prefix } =>
                assert_eq!(super::client_hello_suites(&prefix).unwrap(), vec!["0x0003", "0x0008"]),
            _ => panic!("did not inspect native SSLv3"),
        }
    }

    #[test]
    fn records_only_public_cipher_ids_from_client_hello() {
        let hello = sslv2_compatible_hello();
        assert_eq!(super::client_hello_suites(&hello).unwrap(), vec!["0x000A", "0x0004", "sslv2:0x0700C0", "0x00FF"]);
        assert!(super::client_hello_suites(&hello[..12]).is_none());
        let mut native = vec![0x16,3,0,0,45, 1,0,0,41, 3,0];
        native.extend([0;32]); native.push(0); native.extend([0,4,0,4,0,5]);
        assert_eq!(super::client_hello_suites(&native).unwrap(), vec!["0x0004", "0x0005"]);
        assert!(super::client_hello_suites(&native[..45]).is_none());
    }

    #[test]
    fn rejects_malformed_sslv2_compatible_client_hello() {
        let mut hello = sslv2_compatible_hello();
        hello[2] = 0x02; // not a ClientHello
        assert!(!super::is_sslv2_compatible_sslv3_hello(&hello));
    }

    #[tokio::test]
    async fn openssl_sslv3_acceptor_accepts_raw_ie_hello() {
        use crate::mitm::MitmAuthority;
        use openssl::ssl::Ssl;
        use std::sync::Arc;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::time::{timeout, Duration};
        use tokio_openssl::SslStream;

        let dir = std::env::temp_dir().join(format!(
            "retroweb-legacy-hello-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let ca = Arc::new(MitmAuthority::load_or_create(&dir).unwrap());
        let acceptor = ca.acceptor_for_host("ie6.test", true, true).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let ssl = Ssl::new(acceptor.context()).unwrap();
            let mut tls = SslStream::new(ssl, socket).unwrap();
            let _ = timeout(
                Duration::from_secs(5),
                std::pin::Pin::new(&mut tls).accept(),
            )
            .await;
        });

        let mut client = TcpStream::connect(addr).await.unwrap();
        client.write_all(&sslv2_compatible_hello()).await.unwrap();
        let mut record_header = [0u8; 5];
        timeout(
            Duration::from_secs(3),
            client.read_exact(&mut record_header),
        )
        .await
        .expect("server did not start its SSLv3 flight")
        .expect("failed reading server record header");
        assert_eq!(&record_header[..3], &[0x16, 0x03, 0x00]);
        drop(client);
        let _ = server.await;
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn sslv2_compatible_ie_hello_offering_only_rc4_md5_selects_rc4_md5() {
        use crate::mitm::MitmAuthority;
        use openssl::ssl::Ssl;
        use std::sync::Arc;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::time::{timeout, Duration};
        use tokio_openssl::SslStream;
        let dir = std::env::temp_dir().join(format!("retroweb-ie5-rc4-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let ca = Arc::new(MitmAuthority::load_or_create(&dir).unwrap());
        let acceptor = ca.acceptor_for_host("ie5.test", true, true).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let ssl = Ssl::new(acceptor.context()).unwrap();
            let mut tls = SslStream::new(ssl, socket).unwrap();
            let _ = timeout(Duration::from_secs(5), std::pin::Pin::new(&mut tls).accept()).await;
        });
        let mut body = vec![1,3,0,0,3,0,0,0,16,0,0,4];
        body.extend(0u8..16);
        let mut hello = vec![0x80 | ((body.len() >> 8) as u8),body.len() as u8]; hello.extend(body);
        let mut client = TcpStream::connect(addr).await.unwrap();
        client.write_all(&hello).await.unwrap();
        let mut head = [0u8;5]; timeout(Duration::from_secs(3),client.read_exact(&mut head)).await.unwrap().unwrap();
        assert_eq!(&head[..3], &[0x16,3,0]);
        let n = u16::from_be_bytes([head[3],head[4]]) as usize;
        let mut server_hello = vec![0;n]; client.read_exact(&mut server_hello).await.unwrap();
        assert_eq!(server_hello[0],2);
        let session_length = server_hello[38] as usize;
        let cipher_offset = 39 + session_length;
        assert_eq!(&server_hello[cipher_offset..cipher_offset+2], &[0,4]);
        drop(client); let _ = server.await; let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn recognizes_archive_year_ports_only() {
        assert_eq!(archive_year_for_port(1996).as_deref(), Some("1996"));
        assert_eq!(archive_year_for_port(2001).as_deref(), Some("2001"));
        assert_eq!(archive_year_for_port(2026).as_deref(), Some("2026"));
        assert!(archive_year_for_port(1995).is_none());
        assert!(archive_year_for_port(2027).is_none());
        assert!(archive_year_for_port(8080).is_none());
    }

    #[tokio::test]
    async fn domain_ip_override_connects_to_ip_and_preserves_host_header() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0u8; 2048];
            let n = stream.read(&mut request).await.unwrap();
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK")
                .await
                .unwrap();
            String::from_utf8_lossy(&request[..n]).to_string()
        });

        let client = build_domain_ip_client("dialupfans.test", "127.0.0.1".parse::<BackendAddress>().unwrap())
            .expect("build IP-pinned raw client");
        let response = client
            .get(format!("http://dialupfans.test:{}/thread", addr.port()))
            .send()
            .await
            .expect("request should reach the local backend IP");
        assert_eq!(response.text().await.unwrap(), "OK");

        let received = server.await.unwrap();
        assert!(received.starts_with("GET /thread HTTP/1.1\r\n"));
        assert!(
            received
                .to_ascii_lowercase()
                .contains(&format!("host: dialupfans.test:{}", addr.port())),
            "domain Host header was not preserved: {received:?}"
        );
    }

    #[test]
    fn empty_page_is_not_an_unrequested_download() {
        for url in ["http://example.test/","http://example.test/index.php","http://example.test/empty.htm"] {
            assert!(super::blank_page_type(url,"application/octet-stream",None,200,b""));
        }
        assert!(!super::blank_page_type("http://example.test/file.zip","application/octet-stream",None,200,b""));
        assert!(!super::blank_page_type("http://example.test/","application/octet-stream",Some("attachment"),200,b""));
        assert!(!super::blank_page_type("http://example.test/","application/octet-stream",None,200,b"content"));
    }

    #[test]
    fn raw_upstream_response_preserves_body_type_and_status() {
        let response = raw_upstream_response(
            404,
            "text/html; charset=windows-1252",
            b"<html>upstream</html>".to_vec(),
            "archive-raw",
        );
        assert_eq!(response.status, 404);
        assert_eq!(response.reason, "Not Found");
        assert_eq!(response.content_type, "text/html; charset=windows-1252");
        assert_eq!(response.body, b"<html>upstream</html>");
        assert_eq!(response.source_tag, "archive-raw");
    }

    #[tokio::test]
    async fn raw_cache_lan_detection_checks_destination_and_overrides() {
        use super::raw_cache_lan_destination;
        for url in ["http://10.0.0.3/", "http://192.168.1.1/", "http://172.16.1.2/", "http://127.0.0.1/", "http://[::1]/", "http://[fd00::1]/", "http://[::ffff:192.168.1.2]/", "http://device.local/", "http://printer/"] {
            assert!(raw_cache_lan_destination(url, None).await, "{url}");
        }
        let local: BackendAddress = "192.168.1.23:1234".parse().unwrap();
        let public: BackendAddress = "9.9.9.9".parse().unwrap();
        assert!(raw_cache_lan_destination("http://www.example.com/", Some(local)).await);
        assert!(!raw_cache_lan_destination("http://www.example.com/", Some(public)).await);
        assert!(!raw_cache_lan_destination("http://9.9.9.9/", None).await);
    }

    #[test]
    fn identifies_local_and_private_targets_for_raw_passthrough() {
        for host in [
            "192.168.1.12",
            "10.3.3.7",
            "127.0.0.1",
            "[fe80::1]",
            "printer.lan",
            "nas.home",
            "server.local",
            "localhost",
        ] {
            assert!(is_lan_or_local_host(host), "expected local: {host}");
        }
        for host in ["en.wikipedia.org", "example.com", "198.51.100.7"] {
            assert!(!is_lan_or_local_host(host), "expected public: {host}");
        }
        for host in ["192.168.1.12", "10.3.3.7", "printer.lan", "localhost"] {
            assert!(
                must_route_raw_live(host),
                "local target must bypass proxy stages: {host}"
            );
        }
        assert!(!must_route_raw_live("example.com"));
    }

    #[test]
    fn parses_transparent_host_authority_and_year_port() {
        assert_eq!(
            parse_host_authority("www.example.com:1998"),
            Some(("www.example.com".into(), Some(1998)))
        );
        assert_eq!(
            parse_host_authority("Example.COM"),
            Some(("example.com".into(), None))
        );
        assert!(parse_host_authority("user@example.com").is_none());
    }
    #[tokio::test]
    async fn ppp_https_metadata_is_removed_without_consuming_client_hello() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let writer = tokio::spawn(async move {
            let mut stream = TcpStream::connect(addr).await.unwrap();
            stream.write_all(b"RETROWEB-PPP-").await.unwrap();
            tokio::time::sleep(Duration::from_millis(10)).await;
            stream.write_all(b"HTTPS Example.COM\r\n\x16\x03\x01").await.unwrap();
        });
        let (mut stream, _) = listener.accept().await.unwrap();
        assert_eq!(read_ppp_https_identity(&mut stream).await.unwrap().as_deref(), Some("example.com"));
        let mut hello = [0; 3];
        stream.read_exact(&mut hello).await.unwrap();
        assert_eq!(&hello, b"\x16\x03\x01");
        writer.await.unwrap();
    }

    #[tokio::test]
    async fn transparent_http_is_not_consumed_as_metadata() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut sender = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
        sender.write_all(b"GET / HTTP/1.0\r\n\r\n").await.unwrap();
        let (mut receiver, _) = listener.accept().await.unwrap();
        assert!(read_ppp_https_identity(&mut receiver).await.unwrap().is_none());
        let mut first = [0; 3];
        receiver.read_exact(&mut first).await.unwrap();
        assert_eq!(&first, b"GET");
    }

    #[tokio::test]
    async fn unknown_dns_identity_tries_star_certificate_and_routes_by_http_host() {
        use openssl::ssl::{SslConnector, SslMethod, SslVerifyMode, SslVersion};
        use openssl::nid::Nid;
        use std::pin::Pin;
        use tokio_openssl::SslStream;
        let dir = std::env::temp_dir().join(format!("retroweb-unknown-tls-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut cfg = crate::config::Config::default();
        cfg.data_dir = dir.to_string_lossy().to_string(); cfg.https_interception_enabled = true;
        let state = crate::config::AppState::new(&cfg, reqwest::Client::new()).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, peer) = listener.accept().await.unwrap();
            super::handle_transparent_client_connection(stream, peer.to_string(), state).await;
        });
        let mut socket = TcpStream::connect(addr).await.unwrap();
        socket.write_all(b"RETROWEB-PPP-HTTPS 192.0.2.10\r\n").await.unwrap();
        let mut builder = SslConnector::builder(SslMethod::tls_client()).unwrap();
        builder.set_security_level(0); builder.set_verify(SslVerifyMode::NONE);
        builder.set_min_proto_version(Some(SslVersion::TLS1)).unwrap();
        builder.set_max_proto_version(Some(SslVersion::TLS1)).unwrap();
        builder.set_cipher_list("RC4-SHA:@SECLEVEL=0").unwrap();
        let connector = builder.build(); let mut config = connector.configure().unwrap();
        config.set_use_server_name_indication(false);
        let ssl = config.into_ssl("unknown.test").unwrap();
        let mut tls = SslStream::new(ssl, socket).unwrap();
        Pin::new(&mut tls).connect().await.unwrap();
        let cert = tls.ssl().peer_certificate().unwrap();
        let cn = cert.subject_name().entries_by_nid(Nid::COMMONNAME).next().unwrap().data().to_string().unwrap();
        assert_eq!(cn, "*");
        let alt_names = cert.subject_alt_names().unwrap();
        assert!(alt_names.iter().any(|name| name.ipaddress() == Some(&[192, 0, 2, 10][..])));
        for expected in ["*.com", "*.net", "*.org", "*.msn.com", "login.passport.com"] {
            assert!(alt_names.iter().any(|name| name.dnsname() == Some(expected)), "missing {expected}");
        }
        tls.write_all(b"GET /__retroweb__/ca.cer HTTP/1.0\r\nHost: unknown.test\r\n\r\n").await.unwrap();
        let mut response = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(10), tls.read_to_end(&mut response)).await.unwrap();
        assert!(response.starts_with(b"HTTP/1.0 200"), "{}", String::from_utf8_lossy(&response));
        drop(tls); let _ = server.await; let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn transparent_https_accepts_tls10_without_sni_and_serves_ca() {
        use openssl::ssl::{SslConnector, SslMethod, SslVersion};
        use openssl::x509::X509;
        use std::pin::Pin;
        use tokio_openssl::SslStream;
        let dir = std::env::temp_dir().join(format!("retroweb-ppp-tls-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut cfg = crate::config::Config::default();
        cfg.data_dir = dir.to_string_lossy().to_string();
        cfg.https_interception_enabled = true;
        let state = crate::config::AppState::new(&cfg, reqwest::Client::new()).unwrap();
        let ca = X509::from_der(state.mitm_authority.ca_certificate_der()).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, peer) = listener.accept().await.unwrap();
            super::handle_transparent_client_connection(stream, peer.to_string(), state).await;
        });
        let mut socket = TcpStream::connect(addr).await.unwrap();
        socket.write_all(b"RETROWEB-PPP-HTTPS ie6.test\r\n").await.unwrap();
        let mut builder = SslConnector::builder(SslMethod::tls_client()).unwrap();
        builder.set_security_level(0);
        builder.cert_store_mut().add_cert(ca).unwrap();
        builder.set_min_proto_version(Some(SslVersion::TLS1)).unwrap();
        builder.set_max_proto_version(Some(SslVersion::TLS1)).unwrap();
        builder.set_cipher_list("AES128-SHA:DES-CBC3-SHA:RC4-SHA:@SECLEVEL=0").unwrap();
        let connector = builder.build();
        let mut config = connector.configure().unwrap();
        config.set_use_server_name_indication(false);
        let ssl = config.into_ssl("ie6.test").unwrap();
        let mut tls = SslStream::new(ssl, socket).unwrap();
        Pin::new(&mut tls).connect().await.unwrap();
        assert_eq!(tls.ssl().version_str(), "TLSv1");
        tls.write_all(b"GET /__retroweb__/ca.cer HTTP/1.0\r\nHost: ie6.test\r\nConnection: close\r\n\r\n").await.unwrap();
        let mut response = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(10), tls.read_to_end(&mut response)).await.unwrap();
        assert!(response.starts_with(b"HTTP/1.0 200"), "{}", String::from_utf8_lossy(&response));
        drop(tls);
        let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
        let _ = std::fs::remove_dir_all(dir);
    }

}

#[cfg(test)]
mod ie_msn_home_redirect_tests {
    use super::is_ie_msn_home_redirect as matches;
    #[test]
    fn only_the_microsoft_msn_home_redirect_is_intercepted() {
        assert!(matches("www.microsoft.com", "/isapi/redir.dll?prd=ie&pver=6&ar=msnhome"));
        assert!(matches("WWW.MICROSOFT.COM.", "/ISAPI/REDIR.DLL?ar=msnhome&prd=ie"));
        assert!(matches("www.microsoft.com", "/isapi/redir.dll?ar=msn%68ome"));
        for (host, path) in [("microsoft.com", "/isapi/redir.dll?ar=msnhome"), ("evil.com", "/isapi/redir.dll?ar=msnhome"), ("www.microsoft.com", "/isapi/other.dll?ar=msnhome"), ("www.microsoft.com", "/isapi/redir.dll?ar=other"), ("www.microsoft.com", "/isapi/redir.dll?foo=ar%3Dmsnhome"), ("www.microsoft.com", "/isapi/redir.dll")] { assert!(!matches(host, path), "{host} {path}"); }
    }
}

#[cfg(test)]
mod lan_gate_tests {
    use super::{is_admin_page, mark_off_lan, peer_is_lan};

    #[test]
    fn private_and_loopback_sockets_are_lan() {
        for peer in [
            "127.0.0.1:4000",
            "127.0.0.53:53",
            "10.1.2.3:52000",
            "172.16.0.1:8080",
            "172.31.255.255:8080",
            "192.168.10.5:8080",
            "169.254.1.1:8080",
            "0.0.0.0:8080",
            "[::1]:8080",
            "fd12:3456::9:8080",
            "[fe80::1]:8080",
            "[::ffff:192.168.1.2]:8080",
        ] {
            assert!(peer_is_lan(peer), "should be LAN: {peer}");
        }
    }

    #[test]
    fn public_sockets_are_not_lan_even_when_the_client_claims_otherwise() {
        for peer in [
            "9.9.9.9:53",
            "172.32.0.1:8080",
            "192.169.1.1:8080",
            "169.253.0.1:8080",
            "100.64.1.1:9",
            "203.0.113.9:80",
            "[2620:fe::fe]:80",
            "[::ffff:9.9.9.9]:80",
            "",
            "garbage",
            "300.1.1.1:80",
        ] {
            assert!(!peer_is_lan(peer), "should NOT be LAN: {peer}");
        }
    }

    #[tokio::test]
    async fn ata_profiles_are_public_but_management_is_not() {
        use super::*;
        let dir = std::env::temp_dir().join(format!("retroweb-ata-public-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.data_dir = dir.to_string_lossy().into_owned();
        cfg.sip_server.accounts.clear();
        let state = AppState::new(&cfg, reqwest::Client::new()).unwrap();

        async fn external(state: &Arc<AppState>, request: &str) -> String {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let state = state.clone();
            let server = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                // Exercise the real public-socket route without exposing a test
                // listener to the Internet or needing another physical host.
                handle_client_connection(stream, "203.0.113.42:12345".into(), state).await;
            });
            let mut client = TcpStream::connect(addr).await.unwrap();
            client.write_all(request.as_bytes()).await.unwrap();
            let mut response = Vec::new();
            tokio::time::timeout(std::time::Duration::from_secs(5), client.read_to_end(&mut response)).await.unwrap().unwrap();
            server.await.unwrap();
            String::from_utf8_lossy(&response).into_owned()
        }
        let get = |path: &str| format!("GET {path} HTTP/1.0\r\nHost: ata.example.test:8080\r\nConnection: close\r\n\r\n");
        let generic = crate::ata_provision::GENERIC_PROFILE;
        let response = external(&state, &get(generic)).await;
        assert!(response.starts_with("HTTP/1.0 200") && response.contains("<Proxy_1_ ua=\"na\">ata.example.test</Proxy_1_>"));
        let token = crate::ata_provision::new_token().unwrap();
        let private = format!("{}{token}.xml", crate::ata_provision::PROFILE_PREFIX);
        {
            let mut settings = state.settings.write().await;
            settings.sip_server.accounts.push(crate::config::SipAccount { username: "test-ata".into(), password: "test-password".into(), realm: String::new() });
            settings.ata_provision_tokens.insert("test-ata".into(), token.clone());
        }
        let response = external(&state, &get(&private)).await;
        assert!(response.starts_with("HTTP/1.0 200") && response.contains("<Password_1_ ua=\"na\">test-password</Password_1_>"));
        assert!(external(&state, &get(generic)).await.starts_with("HTTP/1.0 404"));
        assert!(external(&state, &get(&format!("{}{}.xml", crate::ata_provision::PROFILE_PREFIX, "0".repeat(64)))).await.starts_with("HTTP/1.0 404"));
        assert!(external(&state, "POST /_api/ata-provision HTTP/1.0\r\nHost: ata.example.test\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.starts_with("HTTP/1.0 404"));
        assert!(state.recent_logs.read().await.iter().all(|entry| !entry.url.contains(&token)));
        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn only_the_settings_page_is_treated_as_a_page() {
        assert!(is_admin_page("/_admin"));
        assert!(is_admin_page("/_admin?"));
        assert!(is_admin_page("/_admin/x"));
        assert!(!is_admin_page("/_administrivia"));
        assert!(!is_admin_page("/_api/status"));
    }

    #[test]
    fn the_shell_flag_is_flipped_and_nothing_else_moves() {
        let body = b"<script>window.__retroweb_lan = 1;</script>".to_vec();
        let out = mark_off_lan(&body);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("window.__retroweb_lan = 0;"), "{text}");
        // Already-flipped or absent markers stay byte-identical.
        assert_eq!(mark_off_lan(b"no marker here"), b"no marker here".to_vec());
        assert_eq!(
            mark_off_lan(b"window.__retroweb_lan = 0;"),
            b"window.__retroweb_lan = 0;".to_vec()
        );
    }
}

#[cfg(test)]
mod startpage_portal_tests {
    use super::*;

    const SAMPLE: &str = r#"<html>
<head><BASE HREF="http://www.google.com/"></head>
<body><FORM action="/search" method=get name=f>
<INPUT type=text name=q size=40>
</FORM>
<IMG src="images/Title_HomePage.gif" width=555 height=130>
<A HREF=/search?q=linux&lr=&safe=off&start=10&sa=N>Next</A>
<A href="about.html">About</a>
<A HREF=http://www.geocities.com/Heartland/Plains/3959/linux.htm>hit</A>
<A HREF=/_proxy/http://home.netscape.com/article?id=cb17588a086b>already</A>
<A HREF=/assets/ch_div.gif>stripe</A>
</body></html>"#;

    #[test]
    fn web_portal_references_stay_inside_the_proxy() {
        let out = portalize_startpage_html(SAMPLE, "http://www.google.com/", LinkMode::WebPortal)
            .expect("rewritten");
        assert!(out.contains(r##"action="/_proxy/http://www.google.com/search""##));
        assert!(out.contains("/_proxy/http://www.google.com/images/Title_HomePage.gif"));
        // unquoted attribute values must survive the rewrite
        assert!(out.contains("/_proxy/http://www.google.com/search?q=linux&lr=&safe=off&start=10&sa=N"));
        assert!(out.contains("/_proxy/http://www.google.com/about.html"));
        assert!(out.contains("/_proxy/http://www.geocities.com/Heartland/Plains/3959/linux.htm"));
        // root-relative refs resolve against the page (via its <base>), not our origin
        assert!(out.contains("/_proxy/http://www.google.com/assets/ch_div.gif"));
        // the base tag itself must not keep pointing at the open internet
        assert!(!out.contains(r##"<BASE HREF="http://www.google.com/">"##));
    }

    #[test]
    fn already_proxied_urls_are_left_alone() {
        let out = portalize_startpage_html(SAMPLE, "http://www.google.com/", LinkMode::WebPortal)
            .expect("rewritten");
        assert_eq!(
            out.matches("/_proxy/http://home.netscape.com/article?id=cb17588a086b").count(),
            1,
            "double-prefixing would nest /_proxy/ inside /_proxy/"
        );
        assert!(!out.contains("/_proxy//_proxy/"), "prefix must never nest: {}", out);
        assert!(!out.contains("/_proxy/_proxy"));
    }

    #[test]
    fn forward_proxy_markup_is_not_touched() {
        assert!(portalize_startpage_html(SAMPLE, "http://www.google.com/", LinkMode::ForwardProxy).is_none());
    }
}

#[cfg(test)]
mod egress_transport_tests {
    use super::*;
    use tokio::io::{AsyncReadExt,AsyncWriteExt};
    #[tokio::test]
    async fn socks_http_pool_roundtrip() {
        let listener=tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let selected=match listener.local_addr().unwrap(){std::net::SocketAddr::V4(a)=>a,_=>unreachable!()};
        let server=tokio::spawn(async move {
            let (mut stream,_)=listener.accept().await.unwrap();
            let mut greeting=[0u8;3];
            stream.read_exact(&mut greeting).await.unwrap();
            assert_eq!(greeting,[5,1,0]);
            stream.write_all(&[5,0]).await.unwrap();
            let mut header=[0u8;10];
            stream.read_exact(&mut header).await.unwrap();
            assert_eq!(header,[5,1,0,1,192,0,2,42,0,80]);
            stream.write_all(&[5,0,0,1,127,0,0,1,0,80]).await.unwrap();
            let mut request=Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(stream.read_u8().await.unwrap());
                assert!(request.len()<8192);
            }
            assert!(request.starts_with(b"GET /test HTTP/1.1"));
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\nretro-ok").await.unwrap();
        });
        let unavailable = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dead = match unavailable.local_addr().unwrap(){std::net::SocketAddr::V4(a)=>a,_=>unreachable!()};
        drop(unavailable);
        let dir = std::env::temp_dir().join(format!("retroweb-socks-http-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("proxylist.txt"), format!("{dead}\n{selected}\n")).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.data_dir = dir.to_string_lossy().into_owned();
        let state = AppState::new(&cfg, reqwest::Client::new()).unwrap();
        let req = ParsedRequest { method: "GET".into(), raw_target: "/test".into(), version: "HTTP/1.0".into(),
            headers: Default::default(), body: Vec::new(), target: TargetKind::Origin { path_and_query: "/test".into() } };
        let response = REQUEST_EGRESS.scope(serial_nat::egress::EgressPolicy::Socks5(vec![dead, selected]),
            fetch_direct_raw_endpoint(&state, "http://192.0.2.42/test", "192.0.2.42", None, &req, LinkMode::ForwardProxy)).await;
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"retro-ok");
        // Removal or an empty list must not allow a stale pool or direct egress.
        std::fs::write(dir.join("proxylist.txt"), "").unwrap();
        for policy in [serial_nat::egress::EgressPolicy::Direct, serial_nat::egress::EgressPolicy::Socks5(vec![dead, selected])] {
            let response = REQUEST_EGRESS.scope(policy, fetch_direct_raw_endpoint(&state, "http://192.0.2.42/test",
                "192.0.2.42", None, &req, LinkMode::ForwardProxy)).await;
            assert_eq!(response.status, 403);
        }
        let _ = std::fs::remove_dir_all(dir);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn socks_http_resolved_address_still_tunnels() {
        let proxy = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let selected = match proxy.local_addr().unwrap() { std::net::SocketAddr::V4(a) => a, _ => unreachable!() };
        let canary = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = canary.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (mut stream, _) = proxy.accept().await.unwrap();
            let mut greeting = [0; 3];
            stream.read_exact(&mut greeting).await.unwrap();
            assert_eq!(greeting, [5,1,0]);
            stream.write_all(&[5,0]).await.unwrap();
            let mut hdr = [0; 8];
            stream.read_exact(&mut hdr).await.unwrap();
            assert_eq!(hdr, [5,1,0,1,127,0,0,1]);
            assert_eq!(stream.read_u16().await.unwrap(), port);
            stream.write_all(&[5,0,0,1,127,0,0,1,0,80]).await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(stream.read_u8().await.unwrap());
                assert!(request.len() < 8192);
            }
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok").await.unwrap();
        });
        let result = tokio::time::timeout(Duration::from_secs(5), send_via_socks(&[selected],
            || crate::ape_net::http_client_builder().connect_timeout(Duration::from_secs(2))
                .resolve("localhost", "127.0.0.1:0".parse().unwrap()),
            |c| c.get(format!("http://localhost:{port}/test")))).await.unwrap().unwrap();
        assert_eq!(result.text().await.unwrap(), "ok");
        server.await.unwrap();
        assert!(tokio::time::timeout(Duration::from_millis(100), canary.accept()).await.is_err());
    }

}

#[cfg(test)]
#[tokio::test]
async fn socks_http_failure_never_connects_directly() {
    let canary=tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let unavailable=tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let selected=match unavailable.local_addr().unwrap(){std::net::SocketAddr::V4(a)=>a,_=>unreachable!()};
    drop(unavailable);
    let url=format!("http://{}/test",canary.local_addr().unwrap());
    assert!(send_via_socks(&[selected], || crate::ape_net::http_client_builder()
        .connect_timeout(Duration::from_secs(2)), |c| c.get(&url)).await.is_err());
    assert!(tokio::time::timeout(std::time::Duration::from_millis(100),canary.accept()).await.is_err());
}

#[cfg(test)]
#[tokio::test]
async fn egress_application_isolation() {
    use tokio::net::TcpListener;
    let dir=std::env::temp_dir().join(format!("retroweb-egress-test-{}",std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut cfg=crate::config::Config::default();
    cfg.data_dir=dir.to_string_lossy().into_owned();
    cfg.retro_services_only=true;
    let state=crate::config::AppState::new(&cfg,reqwest::Client::new()).unwrap();
    let canary=TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target=canary.local_addr().unwrap();
    for path in [format!("http://{target}/"),"/_api/settings".to_string()] {
        let listener=TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr=listener.local_addr().unwrap();
        let state=state.clone();
        let server=tokio::spawn(async move {let (stream,peer)=listener.accept().await.unwrap();handle_transparent_client_connection(stream,peer.to_string(),state).await;});
        let mut client=TcpStream::connect(addr).await.unwrap();
        client.write_all(format!("GET {path} HTTP/1.0\r\nHost: {target}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
        let mut response=vec![0;4096];
        let n=tokio::time::timeout(std::time::Duration::from_secs(5),client.read(&mut response)).await.unwrap().unwrap();
        let text=String::from_utf8_lossy(&response[..n]);
        assert!(text.starts_with("HTTP/1.0 403")||text.starts_with("HTTP/1.1 403")||text.starts_with("HTTP/1.0 404")||text.starts_with("HTTP/1.1 404"),"unexpected response status");
        server.abort();
    }
    assert!(tokio::time::timeout(std::time::Duration::from_millis(100),canary.accept()).await.is_err());
    let _=std::fs::remove_dir_all(dir);
}

#[cfg(test)]
mod protoweb_offline_cache_tests {
    use super::*;
    use crate::{config::{Config, PipelineStage}, http_wire::TargetKind};
    use std::io::Write;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn protoweb_offline_cache_serves_public_copies_and_prefers_live() {
        let dir = std::env::temp_dir().join(format!("retroweb-offline-cache-{}-{}", std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut cfg = Config::default();
        cfg.data_dir = dir.to_string_lossy().to_string();
        cfg.pipeline_order = vec![PipelineStage::RealProtoweb];
        cfg.protoweb_timeout_secs = 2;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        cfg.protoweb_proxy = listener.local_addr().unwrap().to_string();
        let state = AppState::new(&cfg, reqwest::Client::new()).unwrap();
        let host = "cache-diagnostic.example";
        let peer = "127.0.0.1:1234";
        let mkreq = |path: &str, headers: &[(&str,&str)]| {
            let mut req = ParsedRequest {method:"GET".into(),raw_target:path.into(),version:"HTTP/1.0".into(),headers: [("user-agent".into(),"RetroWeb diagnostic 1".into())].into_iter().collect(),body:vec![],target:TargetKind::Origin{path_and_query:path.into()}};
            for (k,v) in headers {req.headers.insert(k.to_string(),v.to_string());}
            req
        };
        let scenarios: &[(&str,&str,bool)] = &[
            ("/plain","",true), ("/vary","Vary: Accept-Encoding, User-Agent\r\n",true),
            ("/nocache","Cache-Control: no-cache\r\n",true), ("/setcookie","Set-Cookie: test=1\r\n",false),
            ("/private","Cache-Control: private\r\n",false), ("/nostore","Cache-Control: no-store\r\n",false),
            ("/vary-cookie","Vary: Cookie\r\n",false),
        ];
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(b"TEST").unwrap();
        let compressed = encoder.finish().unwrap();
        let wire_compressed = compressed.clone();
        let worker=tokio::spawn(async move {
            for (_, extra, _) in scenarios {
                let (mut sock,_)=listener.accept().await.unwrap();
                let mut buf=vec![0;16384]; let _ = sock.read(&mut buf).await.unwrap();
                sock.write_all(format!("HTTP/1.0 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 4\r\n{extra}\r\nTEST").as_bytes()).await.unwrap();
            }
            let (mut sock,_)=listener.accept().await.unwrap();
            let mut buf=vec![0;16384]; let _=sock.read(&mut buf).await.unwrap();
            sock.write_all(format!("HTTP/1.0 200 OK\r\nContent-Type: text/plain\r\nContent-Encoding: gzip\r\nVary: Accept-Encoding\r\nETag: \"encoded\"\r\nContent-Length: {}\r\n\r\n",wire_compressed.len()).as_bytes()).await.unwrap();
            sock.write_all(&wire_compressed).await.unwrap();
            drop(sock);
            let (mut sock,_)=listener.accept().await.unwrap();
            let mut buf=vec![0;16384]; let _=sock.read(&mut buf).await.unwrap();
            sock.write_all(b"HTTP/1.0 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 7\r\n\r\nSESSION").await.unwrap();
        });
        for (path, _, expected) in scenarios {
            let req=mkreq(path,&[]);
            let response=route_retro_http(&state,host,path,&req,peer,LinkMode::ForwardProxy,None,None,None).await;
            assert_eq!(response.source_tag,"real-protoweb");
            let cached=read_protoweb_cache(&state,&format!("http://{host}{path}"),req.header("user-agent")).await.is_some();
            assert_eq!(cached,*expected,"{path}");
        }
        let req=mkreq("/gzip",&[("accept-encoding","gzip")]);
        let response=route_retro_http(&state,host,"/gzip",&req,peer,LinkMode::ForwardProxy,None,None,None).await;
        assert_eq!(response.body,compressed,"live response must remain encoded");
        assert!(response.extra_headers.iter().any(|(k,v)| k.eq_ignore_ascii_case("content-encoding") && v=="gzip"));
        let req=mkreq("/plain",&[("cookie","test=1")]);
        let response=route_retro_http(&state,host,"/plain",&req,peer,LinkMode::ForwardProxy,None,None,None).await;
        assert_eq!(response.body,b"SESSION","live cookie request still goes upstream");
        worker.await.unwrap();
        // An invalid endpoint should not change the cache key or disable fallback.
        for upstream in ["not-a-proxy-address", "", "127.0.0.1:1"] {
            state.settings.write().await.protoweb_proxy=upstream.into();
            for (path, _, expected) in scenarios {
                let req=mkreq(path,&[]);
                let response=route_retro_http(&state,host,path,&req,peer,LinkMode::ForwardProxy,None,None,None).await;
                assert_eq!(response.source_tag=="protoweb-cache",*expected,"{upstream} {path}");
                if *expected {assert_eq!(response.body,b"TEST");}
            }
        }
        let req=mkreq("/gzip",&[]);
        let response=route_retro_http(&state,host,"/gzip",&req,peer,LinkMode::ForwardProxy,None,None,None).await;
        assert_eq!(response.body,b"TEST");
        assert!(!response.extra_headers.iter().any(|(k,_)| k.eq_ignore_ascii_case("content-encoding")||k.eq_ignore_ascii_case("etag")));
        for (k,v) in [("pragma","no-cache"),("cache-control","no-cache"),("cookie","test=1"),("if-modified-since","Mon, 01 Jan 2001 00:00:00 GMT"),("if-none-match","\"old\""),("accept-encoding","gzip")] {
            let req=mkreq("/plain",&[(k,v)]);
            let response=route_retro_http(&state,host,"/plain",&req,peer,LinkMode::ForwardProxy,None,None,None).await;
            assert_eq!(response.source_tag,"protoweb-cache","{k}");
            assert_eq!(response.body,b"TEST","must not replay the logged-in response");
        }
        for (k,v) in [("authorization","Basic test"),("range","bytes=0-1"),("if-match","\"different\""),("cache-control","no-store"),("accept-encoding","gzip, identity;q=0")] {
            let req=mkreq("/plain",&[(k,v)]);
            let response=route_retro_http(&state,host,"/plain",&req,peer,LinkMode::ForwardProxy,None,None,None).await;
            assert_ne!(response.source_tag,"protoweb-cache","{k}");
        }
        let req=mkreq("/plain",&[("user-agent","different browser")]);
        let response=route_retro_http(&state,host,"/plain",&req,peer,LinkMode::ForwardProxy,None,None,None).await;
        assert_eq!(response.source_tag,"protoweb-cache");
        assert_eq!(response.body,b"TEST");
        let req=mkreq("/vary",&[("user-agent","different browser")]);
        let response=route_retro_http(&state,host,"/vary",&req,peer,LinkMode::ForwardProxy,None,None,None).await;
        assert_eq!(response.source_tag,"protoweb-cache","ProtoWeb archives share even Vary: User-Agent");
        assert_eq!(response.body,b"TEST");
        // A newly configured live endpoint must override and refresh a cached copy.
        let listener=tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        state.settings.write().await.protoweb_proxy=listener.local_addr().unwrap().to_string();
        let worker=tokio::spawn(async move {
            let (mut sock,_)=listener.accept().await.unwrap();
            let mut buf=vec![0;16384]; let _=sock.read(&mut buf).await.unwrap();
            sock.write_all(b"HTTP/1.0 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 3\r\n\r\nNEW").await.unwrap();
        });
        let req=mkreq("/plain",&[("pragma","no-cache")]);
        let response=route_retro_http(&state,host,"/plain",&req,peer,LinkMode::ForwardProxy,None,None,None).await;
        assert_eq!(response.source_tag,"real-protoweb");
        assert_eq!(response.body,b"NEW");
        worker.await.unwrap();
        state.settings.write().await.protoweb_proxy="".into();
        let response=route_retro_http(&state,host,"/plain",&req,peer,LinkMode::ForwardProxy,None,None,None).await;
        assert_eq!(response.body,b"NEW","a live refresh must update disk");
        let _=std::fs::remove_dir_all(dir);
    }
}
