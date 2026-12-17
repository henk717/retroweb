//! Where a visitor is, and the weather that follows from it.
//!
//! The start pages used to hardcode one weather desk for everybody, which is
//! wrong for a node that people dial into from several places at once. The
//! location now comes from the address the request actually came from:
//!
//!   * a request that arrives through a tunnel -- cloudflared, ngrok, a
//!     reverse proxy in front of the node -- carries the visitor's real address
//!     in `CF-Connecting-IP` (Cloudflare) or the leftmost public entry of
//!     `X-Forwarded-For`, and that address is what gets located;
//!   * a request that arrives from the LAN, loopback or any other
//!     non-routable address tells us nothing about where the *node* is, so the
//!     node's own public address is looked up and used instead;
//!   * an operator who wants one fixed weather desk regardless of who is
//!     dialling in sets `weather_city` (or `weather_lat` / `weather_lon`) in the
//!     config, which outranks the visitor's address.
//!
//! The address -> place lookup is a public geolocation call, so results are
//! cached per address, including the failures: a visitor whose lookup failed
//! must not trigger a fresh outbound query on every page render. Nothing here
//! logs or returns the address itself -- only the resolved place.

use std::net::IpAddr;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::config::AppState;
use crate::http_wire::HttpResponse;

/// How many cached lookups to keep before pruning. A node serves a handful of
/// dial-in visitors, so this is only a guard against a crawler with a large
/// address pool turning the cache into a leak.
const CACHE_MAX: usize = 512;
/// An egress address barely ever changes; the tunnel addresses do.
const EGRESS_TTL: Duration = Duration::from_secs(6 * 3600);

/// A place on earth, resolved well enough to ask for a forecast.
#[derive(Debug, Clone, PartialEq)]
pub struct GeoPoint {
    pub lat: f64,
    pub lon: f64,
    pub city: String,
    pub country: String,
}

impl GeoPoint {
    /// The name the weather desk shows, in the same `City, CC` shape the
    /// open-meteo geocoder produced for configured cities.
    pub fn label(&self) -> String {
        if self.city.is_empty() {
            self.country.clone()
        } else if self.country.is_empty() {
            self.city.clone()
        } else {
            format!("{}, {}", self.city, self.country)
        }
    }

}

/// Which part of the request told us where the visitor is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum IpSource {
    /// nothing usable: no socket peer and no outbound lookup
    #[default]
    Unknown,
    /// `CF-Connecting-IP`, set by Cloudflare's edge for tunnel traffic.
    Cloudflare,
    /// the leftmost routable entry of `X-Forwarded-For`
    Forwarded,
    /// the connected socket, i.e. no tunnel in front
    Socket,
    /// the node's own public address, because the visitor was on the LAN
    Egress,
}

/// What the weather desk should show for one request.
#[derive(Debug, Clone, PartialEq)]
pub enum Choice {
    /// a `?city=` style parameter on this request
    Requested(String),
    /// the operator pinned a city in the config
    ConfigCity(String),
    /// the operator pinned coordinates in the config
    ConfigPoint(GeoPoint),
    /// resolved from the visitor's address
    Visitor(GeoPoint),
    /// no address could be resolved either way
    Fallback(String),
}

/// The address -> place lookup is resolved once per request and carried to the
/// renderers, so a page that shows the desk twice does not look twice.
#[derive(Debug, Clone, Default)]
pub struct Visitor {
    /// Carried for the settings surface and for tests, which assert on them; no
    /// page renders an address, and nothing here logs one.
    #[cfg_attr(not(test), allow(dead_code))]
    pub ip: Option<IpAddr>,
    #[cfg_attr(not(test), allow(dead_code))]
    pub source: IpSource,
    pub point: Option<GeoPoint>,
}

impl Visitor {
    /// The visitor for one request, given a way to read its headers.
    pub async fn resolve<'a, F>(state: &AppState, header: F, peer: &str) -> Visitor
    where
        F: Fn(&str) -> Option<&'a str>,
    {
        let trust = state.settings.read().await.trust_forwarded_headers;
        let (mut ip, mut source) = client_address(&header, peer, trust);
        if ip.is_none_or(|a| !is_global(a)) {
            // LAN, loopback or an unparseable tunnel header: the visitor's own
            // address says nothing, so fall back to where this node is.
            if let Some(egress) = host_egress_ip(state).await {
                ip = Some(egress);
                source = IpSource::Egress;
            }
        }
        let point = match ip {
            Some(ip) => locate(state, ip).await,
            None => None,
        };
        Visitor { ip, source, point }
    }
}

/// Say in the response which of the visitor's inputs the page was built from.
///
/// These portals were written for a service that showed a whole city the same
/// weather desk, so nothing in them hints that the answer is now per visitor.
/// Without this a cache between the visitor and the tunnel - Cloudflare's edge
/// very much included - is free to hand one visitor's forecast to the next.
/// The two headers named here are ones a tunnel writes itself, so varying on
/// them is safe; they are only listed when the operator said the node sits
/// behind a tunnel that a client cannot write through.
pub(crate) fn vary_by_visitor(mut response: HttpResponse, trust_forwarded: bool) -> HttpResponse {
    if !trust_forwarded {
        return response;
    }
    const FOR: &str = "CF-Connecting-IP, X-Forwarded-For";
    if let Some((_, value)) = response
        .extra_headers
        .iter_mut()
        .find(|(name, _)| name.eq_ignore_ascii_case("vary"))
    {
        if !value.contains("CF-Connecting-IP") {
            value.push_str(", ");
            value.push_str(FOR);
        }
    } else {
        response
            .extra_headers
            .push(("Vary".to_string(), FOR.to_string()));
    }
    response
}

// ---- which address is the visitor's? --------------------------------------

/// True only for addresses that are routed on the public internet. Loopback,
/// the private ranges, link-local, CGNAT, documentation ranges and IPv6
/// unique-local all fail this, and all of them mean "this tells us nothing".
pub fn is_global(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let o = v.octets();
            if o[0] == 0 || o[0] == 10 || o[0] == 127 || o[0] >= 224 {
                return false;
            }
            if o[0] == 169 && o[1] == 254 {
                return false; // link-local
            }
            if o[0] == 100 && (64..=127).contains(&o[1]) {
                return false; // RFC 6598 CGNAT, and most Tailscale pools
            }
            if o[0] == 172 && (16..=31).contains(&o[1]) {
                return false;
            }
            if o[0] == 192 && (o[1] == 168 || (o[1] == 0 && (o[2] == 0 || o[2] == 2))) {
                return false; // RFC1918, IETF protocol assignments, TEST-NET-1
            }
            if o[0] == 198 && (o[1] == 18 || o[1] == 19 || (o[1] == 51 && o[2] == 100)) {
                return false; // benchmarking, TEST-NET-2
            }
            if o[0] == 192 && o[1] == 0 && o[2] == 1 {
                return false; // IPv4-translatable IPv6 prefix
            }
            if o[0] == 203 && o[1] == 0 && o[2] == 113 {
                return false; // TEST-NET-3
            }
            if o[0] == 192 && o[1] == 2 && o[2] == 0 {
                return false; // AS112
            }
            true
        }
        IpAddr::V6(v) => {
            if v.is_loopback() || v.is_unspecified() {
                return false;
            }
            // A v4 peer seen through a v6 socket is judged on its v4 address.
            if let Some(mapped) = v.to_ipv4_mapped() {
                return is_global(IpAddr::V4(mapped));
            }
            let s = v.segments();
            if s[0] & 0xfe00 == 0xfc00 {
                return false; // fc00::/7 unique-local
            }
            if s[0] == 0xfe80 {
                return false; // link-local
            }
            if s[0] == 0x2001 && (s[1] & 0xff00) == 0x0000 {
                return false; // 2001:0000::/32 is not routed as we mean it here
            }
            if s[0] == 0x2001 && s[1] == 0x0db8 {
                return false; // documentation
            }
            if s[0] == 0x3ffe || s[0] == 0x5f00 {
                return false; // obsolete 6bone
            }
            (s[0] & 0xe000) == 0x2000 // 2000::/3 aggregate
        }
    }
}

/// `::ffff:1.2.3.4` names the same host as `1.2.3.4`, and the geolocation
/// services answer "Reserved range" for the mapped spelling, so every address
/// that leaves this module is in its canonical form.
fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        other => other,
    }
}

/// Read the visitor's address out of a request.
///
/// `CF-Connecting-IP` is Cloudflare's single-value header and is authoritative
/// when it is present, so it wins over `X-Forwarded-For`. For a plain
/// forwarded chain the *leftmost* entry is the original client and the rest are
/// the hops behind it, so we take the first entry that is actually routable and
/// skip junk, blanks and internal hops.
///
/// With `trust_forwarded` off -- or when the request carries neither header --
/// only the connected socket is believed, because any client can write these
/// headers.
pub fn client_address<'a, F>(header: &F, peer: &str, trust_forwarded: bool) -> (Option<IpAddr>, IpSource)
where
    F: Fn(&str) -> Option<&'a str>,
{
    let socket = parse_addr(peer);
    if trust_forwarded {
        if let Some(ip) = header("cf-connecting-ip").and_then(first_token).and_then(parse_addr).map(canonical) {
            if is_global(ip) {
                return (Some(ip), IpSource::Cloudflare);
            }
        }
        if let Some(ip) = header("x-forwarded-for")
            .map(split_chain)
            .unwrap_or_default()
            .into_iter()
            .flatten()
            .map(canonical)
            .find(|ip| is_global(*ip))
        {
            return (Some(ip), IpSource::Forwarded);
        }
    }
    let socket = socket.map(canonical);
    (socket, if socket.is_some() { IpSource::Socket } else { IpSource::Unknown })
}

/// `CF-Connecting-IP`, or the first entry of a chain: no commas, no brackets.
fn first_token(raw: &str) -> Option<&str> {
    let t = raw.trim();
    let t = t.strip_prefix('[').unwrap_or(t);
    let t = t.split(',').next()?.split(']').next()?.trim();
    if t.is_empty() {
        None
    } else {
        Some(t)
    }
}

/// Split `X-Forwarded-For` into parsed hops, in the order the proxies appended
/// them. An entry that is not an address becomes `None` and is skipped.
fn split_chain(raw: &str) -> Vec<Option<IpAddr>> {
    raw.split(',').map(parse_addr).collect()
}

/// Accepts `1.2.3.4`, `[::1]`, `::ffff:1.2.3.4`, `1.2.3.4:5678` and the
/// `for=` parameter form of the `Forwarded` header, with or without quotes.
fn parse_addr(raw: &str) -> Option<IpAddr> {
    let mut t = raw.trim();
    if let Some((_, rest)) = t.split_once("for=") {
        t = rest;
    }
    t = t.trim_matches(|c| c == '"' || c == '\'').trim();
    if t.is_empty() {
        return None;
    }
    if let Some(bracketed) = t.strip_prefix('[') {
        // bracketed IPv6, optionally with a port after it
        let inner = bracketed.split(']').next()?;
        return inner.parse::<IpAddr>().ok().or_else(|| {
            let (a, _) = inner.rsplit_once(':')?;
            a.parse::<IpAddr>().ok()
        });
    }
    if let Ok(ip) = t.parse::<IpAddr>() {
        return Some(ip);
    }
    // `1.2.3.4:5678`; an IPv6 address without brackets has too many colons.
    if t.matches(':').count() == 1 {
        let (host, port) = t.split_once(':')?;
        if port.chars().all(|c| c.is_ascii_digit()) && !port.is_empty() {
            return host.parse::<IpAddr>().ok();
        }
    }
    None
}

// ---- what the operator asked for -----------------------------------------

/// The config's weather fields, flattened so the precedence rule can be tested
/// without a running node.
pub struct WeatherCfg {
    pub from_ip: bool,
    pub city: String,
    pub lat: f64,
    pub lon: f64,
    pub fallback: String,
}

impl WeatherCfg {
    pub fn from_settings(s: &crate::config::RuntimeSettings) -> WeatherCfg {
        WeatherCfg { from_ip: s.weather_from_ip, city: s.weather_city.clone(), lat: s.weather_lat, lon: s.weather_lon, fallback: s.weather_fallback_city.clone() }
    }
}

/// One place, one decision: an explicit `?city=` beats everything, then an
/// operator's pinned city or coordinates, then the visitor's own address, then
/// the last-resort city for a node with nowhere to look.
pub fn choose(requested: Option<&str>, cfg: &WeatherCfg, point: Option<&GeoPoint>) -> Choice {
    if let Some(city) = requested.map(str::trim).filter(|c| !c.is_empty()) {
        return Choice::Requested(city.to_string());
    }
    if cfg.lat != 0.0 || cfg.lon != 0.0 {
        return Choice::ConfigPoint(GeoPoint {
            lat: cfg.lat,
            lon: cfg.lon,
            city: cfg.city.trim().to_string(),
            country: String::new(),
        });
    }
    if !cfg.city.trim().is_empty() {
        return Choice::ConfigCity(cfg.city.trim().to_string());
    }
    if cfg.from_ip {
        if let Some(p) = point {
            return Choice::Visitor(p.clone());
        }
    }
    Choice::Fallback(cfg.fallback.clone())
}

// ---- outbound lookups ----------------------------------------------------

tokio::task_local! {
    /// The visitor of the request currently being served. Bound once, at the
    /// start-page dispatch, so a renderer can ask where its reader is without
    /// every signature in the module carrying the request down to it.
    static VISITOR: Visitor;
}

/// Run `fut` as this visitor's request.
pub fn scope_request<F>(visitor: Visitor, fut: F) -> impl std::future::Future<Output = F::Output>
where
    F: std::future::Future,
{
    VISITOR.scope(visitor, fut)
}

/// The visitor of the request in flight, or a blank one when there is none --
/// a background task, a unit test -- which sends the weather desk to the
/// configured default instead of guessing.
pub fn current() -> Visitor {
    VISITOR.try_with(|v| v.clone()).unwrap_or_default()
}

/// Where this node is, as seen from the internet. Cached, because it is the
/// answer for every LAN visitor at once.
pub async fn host_egress_ip(state: &AppState) -> Option<IpAddr> {
    if let Some((ts, ip)) = *state.egress_cache.read().await {
        if ts.elapsed() < EGRESS_TTL {
            return ip;
        }
    }
    let found = egress_probe(state).await;
    *state.egress_cache.write().await = Some((Instant::now(), found));
    found
}

async fn egress_probe(state: &AppState) -> Option<IpAddr> {
    // Three readers, because a node that is reachable only over its tunnel has
    // no reason to reach any one of them in particular.
    if let Some(ip) = egress_json(state, "https://api.ipify.org?format=json", "ip").await {
        return Some(ip);
    }
    for url in ["https://ipv4.icanhazip.com", "https://checkip.amazonaws.com"] {
        if let Ok(resp) = state.http_client.get(url).timeout(Duration::from_secs(3)).send().await {
            if let Ok(text) = resp.text().await {
                if let Some(ip) = parse_addr(text.trim()) {
                    if is_global(ip) {
                        return Some(ip);
                    }
                }
            }
        }
    }
    None
}

async fn egress_json(state: &AppState, url: &str, field: &str) -> Option<IpAddr> {
    let v = get_json(state, url).await?;
    parse_addr(v.get(field)?.as_str()?)
}

/// Resolve one address to a place. Negative results are cached too, so a
/// visitor whose lookup failed does not pay for it on every page.
pub async fn locate(state: &AppState, ip: IpAddr) -> Option<GeoPoint> {
    let ip = canonical(ip);
    let ttl = Duration::from_secs(state.settings.read().await.geo_cache_secs.max(60));
    let key = ip.to_string();
    if let Some((ts, hit)) = state.geo_cache.read().await.get(&key).cloned() {
        if ts.elapsed() < ttl {
            return hit;
        }
    }
    let found = locate_probe(state, ip).await;
    let mut cache = state.geo_cache.write().await;
    if cache.len() >= CACHE_MAX {
        cache.retain(|_, (ts, _)| ts.elapsed() < ttl);
        if cache.len() >= CACHE_MAX {
            cache.clear();
        }
    }
    cache.insert(key, (Instant::now(), found.clone()));
    found
}

async fn locate_probe(state: &AppState, ip: IpAddr) -> Option<GeoPoint> {
    // ipwho.is: numbers, `city`, `country_code`.
    let url = format!("https://ipwho.is/{ip}");
    if let Some(v) = get_json(state, &url).await {
        if v.get("success").and_then(Value::as_bool).unwrap_or(true) {
            if let (Some(lat), Some(lon)) = (num(&v, "latitude"), num(&v, "longitude")) {
                return Some(GeoPoint {
                    lat,
                    lon,
                    city: text(&v, "city"),
                    country: text(&v, "country_code"),
                });
            }
        }
    }
    // geojs.io: the same answers as strings.
    let url = format!("https://get.geojs.io/v1/ip/geo/{ip}.json");
    if let Some(v) = get_json(state, &url).await {
        if let (Some(lat), Some(lon)) = (num(&v, "latitude"), num(&v, "longitude")) {
            let cc = text(&v, "country_code");
            let country = if cc.is_empty() { text(&v, "country") } else { cc };
            return Some(GeoPoint { lat, lon, city: text(&v, "city"), country });
        }
    }
    None
}

async fn get_json(state: &AppState, url: &str) -> Option<Value> {
    let secs = state.settings.read().await.geo_timeout_secs.max(1);
    state
        .http_client
        .get(url)
        .timeout(Duration::from_secs(secs))
        .send()
        .await
        .ok()?
        .json::<Value>()
        .await
        .ok()
}

fn num(v: &Value, key: &str) -> Option<f64> {
    match v.get(key)? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn text(v: &Value, key: &str) -> String {
    match v.get(key) {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A header set, as a request would carry it.
    fn hdr<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<&'a str> + 'a {
        move |name: &str| pairs.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| *v)
    }

    fn cfg(city: &str, lat: f64, lon: f64, from_ip: bool) -> WeatherCfg {
        WeatherCfg { from_ip, city: city.to_string(), lat, lon, fallback: "Zurich".to_string() }
    }

    fn point(lat: f64, lon: f64, city: &str, cc: &str) -> GeoPoint {
        GeoPoint { lat, lon, city: city.to_string(), country: cc.to_string() }
    }

    #[test]
    fn cloudflared_tunnel_address_wins() {
        // Cloudflare's edge sets both; its own single-value header is authoritative.
        let (ip, src) = client_address(
            &hdr(&[("cf-connecting-ip", "1.1.1.1"), ("x-forwarded-for", "4.2.2.1")]),
            "127.0.0.1:52000",
            true,
        );
        assert_eq!(ip.map(|a| a.to_string()).as_deref(), Some("1.1.1.1"));
        assert_eq!(src, IpSource::Cloudflare);
    }

    #[test]
    fn forwarded_chain_gives_the_original_client_not_the_last_hop() {
        // `[visitor, ...interior hops]`: the leftmost routable entry is the visitor.
        let (ip, src) = client_address(
            &hdr(&[("x-forwarded-for", "8.8.4.4, 10.0.0.4, 172.16.0.9")]),
            "10.8.0.2:1",
            true,
        );
        assert_eq!(ip.map(|a| a.to_string()).as_deref(), Some("8.8.4.4"));
        assert_eq!(src, IpSource::Forwarded);
    }

    #[test]
    fn junk_and_internal_entries_in_a_chain_are_skipped() {
        let (ip, _) = client_address(
            &hdr(&[("x-forwarded-for", "unknown, 192.168.1.5, [::1], , 203.0.113.9, 93.184.216.34")]),
            "127.0.0.1:2",
            true,
        );
        assert_eq!(ip.map(|a| a.to_string()).as_deref(), Some("93.184.216.34"));
    }

    #[test]
    fn a_chain_of_only_internal_addresses_is_not_a_visitor() {
        // LAN client behind a LAN proxy: no usable address, so the caller falls
        // back to the node's own public IP.
        let (ip, src) = client_address(
            &hdr(&[("x-forwarded-for", "192.168.1.55, 10.0.0.4"), ("cf-connecting-ip", "127.0.0.1")]),
            "[::1]:43210",
            true,
        );
        assert!(!ip.is_some_and(is_global), "a private address must not be located");
        assert_eq!(src, IpSource::Socket);
    }

    #[test]
    fn untrusted_tunnels_are_not_believed() {
        let (ip, src) = client_address(
            &hdr(&[("cf-connecting-ip", "1.1.1.1"), ("x-forwarded-for", "8.8.8.8")]),
            "203.0.113.77:9",
            false,
        );
        assert_eq!(ip.map(|a| a.to_string()).as_deref(), Some("203.0.113.77"));
        assert_eq!(src, IpSource::Socket);
    }

    #[test]
    fn no_tunnel_information_uses_the_socket() {
        let (ip, src) = client_address(&hdr(&[("user-agent", "Mozilla/4.0")]), "93.184.216.34:55314", true);
        assert_eq!(ip.map(|a| a.to_string()).as_deref(), Some("93.184.216.34"));
        assert_eq!(src, IpSource::Socket);
        let (none, src) = client_address(&hdr(&[]), "", true);
        assert_eq!(none, None);
        assert_eq!(src, IpSource::Unknown);
    }

    #[test]
    fn address_syntax_seen_in_the_wild_parses() {
        for (raw, want) in [
            ("93.184.216.34", "93.184.216.34"),
            ("93.184.216.34:8080", "93.184.216.34"),
            ("[2001:4860:4860::8888]", "2001:4860:4860::8888"),
            ("[2001:4860:4860::8888]:443", "2001:4860:4860::8888"),
            ("2001:4860:4860::8888", "2001:4860:4860::8888"),
            ("::ffff:8.8.8.8", "::ffff:8.8.8.8"),
            ("for=\"[2001:db8::1]:8080\"", "2001:db8::1"),
            ("for=192.0.2.43", "192.0.2.43"),
            ("  8.8.8.8  ", "8.8.8.8"),
        ] {
            assert_eq!(parse_addr(raw).map(|a| a.to_string()).as_deref(), Some(want), "parse {raw}");
        }
        for junk in ["", "not-an-ip", "999.1.1.1", "1.2.3.4.5", "for=banana", "8.8.8.8:port"] {
            assert_eq!(parse_addr(junk), None, "reject {junk}");
        }
    }

    #[test]
    fn only_routable_addresses_can_be_located() {
        // documentation ranges are not routable either, so they are not here
        let global = ["8.8.8.8", "93.184.216.34", "151.101.1.69", "2001:4860:4860::8888"];
        let local = [
            "127.0.0.1", "10.1.2.3", "172.16.5.6", "192.168.0.9", "169.254.1.1", "0.0.0.0",
            "100.64.0.1", "100.127.255.255", "192.0.0.1", "192.0.2.1", "198.18.0.1",
            "198.51.100.4", "203.0.113.9", "224.0.0.1", "::1", "fe80::1", "fc00::1", "fd12::34",
            "2001:db8::1", "::ffff:10.0.0.1", "::ffff:192.168.1.1",
        ];
        for a in global {
            assert!(is_global(a.parse().unwrap()), "{a} should be routable");
        }
        for a in local {
            assert!(!is_global(a.parse().unwrap()), "{a} should not be routable");
        }
    }

    #[test]
    fn a_mapped_v4_address_is_asked_about_as_v4() {
        // ipwho.is answers "Reserved range" for ::ffff:93.184.216.34 and a normal
        // record for 93.184.216.34, so the spelling decides whether the visitor
        // gets a forecast at all.
        let (ip, _) = client_address(&hdr(&[("x-forwarded-for", "::ffff:93.184.216.34")]), "127.0.0.1:1", true);
        assert_eq!(ip.map(|a| a.to_string()).as_deref(), Some("93.184.216.34"));
        let (ip, _) = client_address(&hdr(&[("cf-connecting-ip", "[::ffff:8.8.8.8]")]), "127.0.0.1:1", true);
        assert_eq!(ip.map(|a| a.to_string()).as_deref(), Some("8.8.8.8"));
        assert_eq!(canonical("2001:4860:4860::8888".parse().unwrap()).to_string(), "2001:4860:4860::8888");
    }

    #[test]
    fn a_request_beats_a_pinned_city_beats_the_visitors_address() {
        let visitor = point(47.37, 8.54, "Zurich", "CH");
        // nothing pinned: the visitor decides
        assert_eq!(
            choose(None, &cfg("", 0.0, 0.0, true), Some(&visitor)),
            Choice::Visitor(visitor.clone())
        );
        // operator pinned a city: it outranks the visitor
        assert_eq!(choose(None, &cfg("Bern", 0.0, 0.0, true), Some(&visitor)), Choice::ConfigCity("Bern".into()));
        // ... and coordinates outrank the city name
        assert_eq!(
            choose(None, &cfg("Bern", 46.95, 7.44, true), Some(&visitor)),
            Choice::ConfigPoint(point(46.95, 7.44, "Bern", ""))
        );
        // the visitor's own box still wins over both
        assert_eq!(
            choose(Some("Geneva"), &cfg("Bern", 46.95, 7.44, true), Some(&visitor)),
            Choice::Requested("Geneva".into())
        );
        assert_eq!(choose(Some("   "), &cfg("", 0.0, 0.0, true), Some(&visitor)), Choice::Visitor(visitor.clone()));
    }

    #[test]
    fn turning_the_feature_off_falls_back_without_a_lookup() {
        // weather_from_ip = false and no city pinned: the last-resort desk.
        assert_eq!(choose(None, &cfg("", 0.0, 0.0, false), None), Choice::Fallback("Zurich".into()));
        // lookups enabled but this address could not be placed: same answer.
        assert_eq!(choose(None, &cfg("", 0.0, 0.0, true), None), Choice::Fallback("Zurich".into()));
    }

    #[test]
    fn a_lan_visitor_uses_the_nodes_public_address() {
        // cloudflared talking to us on loopback with no tunnel headers at all.
        let (ip, src) = client_address(&hdr(&[]), "127.0.0.1:51000", true);
        assert_eq!(src, IpSource::Socket);
        assert!(!ip.is_some_and(is_global));
        // which is exactly the condition Visitor::resolve treats as "ask the
        // internet where we are" instead of locating 127.0.0.1.
        let lan_needs_egress = ip.is_none_or(|a| !is_global(a));
        assert!(lan_needs_egress);
    }

    #[test]
    fn labels_and_cache_keys_are_stable() {
        assert_eq!(point(47.37, 8.54, "Zurich", "CH").label(), "Zurich, CH");
        assert_eq!(point(47.37, 8.54, "Zurich", "").label(), "Zurich");
        assert_eq!(point(47.37, 8.54, "", "CH").label(), "CH");
    }

    #[test]
    fn the_resolution_basis_is_recorded() {
        // the same helper the settings surface reads, so a visitor can be told
        // "you were placed by the tunnel header" rather than by guesswork
        let (ip, src) = client_address(&hdr(&[("cf-connecting-ip", "1.1.1.1")]), "127.0.0.1:1", true);
        let v = Visitor { ip, source: src, point: Some(point(47.37, 8.54, "Zurich", "CH")) };
        assert_eq!(v.source, IpSource::Cloudflare);
        assert_eq!(v.ip.map(|a| a.to_string()).as_deref(), Some("1.1.1.1"));
        assert_eq!(v.point.as_ref().unwrap().label(), "Zurich, CH");
    }
}
