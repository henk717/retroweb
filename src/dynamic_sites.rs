//! Dynamic Legacy Website & CGI/PHTML/ASP Simulation Framework (`src/dynamic_sites.rs`).
//!
//! Designed to make remaking data-driven 1990s websites (such as `shoutcast.com` with live
//! modern internet radio streams & `.pls` Winamp playlists, stock tickers, WebRings, TOP-100
//! directories, or legacy `.phtml` / `.cgi` / `.asp` endpoints) effortless.
//!
//! Two ways to build a dynamic legacy site:
//! 1. **Compiled Rust `LegacySiteApp` trait**: Register a struct in `DynamicSiteRegistry::with_builtin_apps()`
//!    with full access to `DynamicRequestContext`, TTL-cached HTTPS JSON/XML feeds (`fetch_json_cached`),
//!    vintage HTML 3.2 helpers, and Winamp `.pls` / `.m3u` response builders.
//! 2. **Hot-Reloaded Declarative `data/dynamic/<site>/site.toml` + Templates**: Drop a `site.toml`
//!    and `.html` / `.phtml` / `.pls` templates into `data/dynamic/<site>/` with `{{field}}`,
//!    `{{#each items}}...{{/each}}`, and `{{#if field}}...{{/if}}` bindings backed by live JSON APIs.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::RwLock;

use crate::html_retro::{rewrite_archived_html, sanitize_utf8_for_vintage, LinkMode};
use crate::http_wire::{html_escape, parse_query_params, HttpResponse, ParsedRequest};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Trait for compiled dynamic legacy web applications (e.g. a future `ShoutcastApp`).
pub trait LegacySiteApp: Send + Sync {
    /// Human-readable name shown in RetroWeb Studio.
    fn name(&self) -> &'static str;

    /// Exact domains or `*.domain.com` wildcards handled by this legacy app.
    fn domains(&self) -> &'static [&'static str];

    /// Handle an incoming request; return `None` to fall through to the rest of the pipeline.
    fn handle<'a>(
        &'a self,
        ctx: &'a DynamicRequestContext<'a>,
    ) -> BoxFuture<'a, Option<HttpResponse>>;
}

/// Request & helper context passed to every dynamic legacy route handler.
pub struct DynamicRequestContext<'a> {
    pub host: &'a str,
    pub path: &'a str,
    pub query: HashMap<String, String>,
    pub form: HashMap<String, String>,
    pub link_mode: LinkMode,
    pub http_client: &'a reqwest::Client,
    pub feed_cache: &'a DataFeedCache,
}

impl<'a> DynamicRequestContext<'a> {
    /// Get a parameter from query string first, then POST form body.
    pub fn param(&self, key: &str) -> Option<&str> {
        self.query
            .get(key)
            .or_else(|| self.form.get(key))
            .map(|s| s.as_str())
    }

    /// Fetch and parse a modern HTTPS JSON endpoint with memory + disk TTL caching.
    pub async fn fetch_json_cached(
        &self,
        cache_key: &str,
        url: &str,
        ttl_secs: u64,
    ) -> Result<serde_json::Value> {
        self.feed_cache
            .fetch_json_cached(self.http_client, cache_key, url, ttl_secs)
            .await
    }

}

/// Builders for legacy 1990s payloads (HTML 3.2, Winamp `.pls` SHOUTcast playlists, `.m3u`, XML).
pub struct LegacyResponse;

impl LegacyResponse {
    /// Build a vintage-safe HTML 3.2 response and rewrite links if running inside WebPortal frame.
    pub fn html(html: &str, base_url: &str, mode: LinkMode, source_tag: &str) -> HttpResponse {
        let clean = sanitize_utf8_for_vintage(html);
        let out = match mode {
            LinkMode::ForwardProxy => clean,
            LinkMode::WebPortal => rewrite_archived_html(&clean, base_url, LinkMode::WebPortal),
        };
        HttpResponse::ok(
            "text/html; charset=iso-8859-1",
            out.into_bytes(),
            source_tag,
        )
    }

    /// Build a downloadable Winamp 2.x SHOUTcast `.pls` (`audio/x-scpls`) playlist!
    /// Each entry is `(station_title, stream_url)`.
    pub fn pls_playlist(filename: &str, entries: &[(String, String)]) -> HttpResponse {
        let mut body = format!("[playlist]\r\nnumberofentries={}\r\n", entries.len());
        for (idx, (title, stream_url)) in entries.iter().enumerate() {
            let n = idx + 1;
            let clean_title = sanitize_utf8_for_vintage(title);
            body.push_str(&format!(
                "File{n}={stream_url}\r\nTitle{n}={clean_title}\r\nLength{n}=-1\r\n"
            ));
        }
        body.push_str("Version=2\r\n");
        HttpResponse::ok("audio/x-scpls", body.into_bytes(), "dynamic-pls").with_header(
            "Content-Disposition",
            format!("inline; filename=\"{filename}\""),
        )
    }

    /// Build a classic `.m3u` (`audio/x-mpegurl`) stream playlist.
    pub fn m3u_playlist(filename: &str, entries: &[(String, String)]) -> HttpResponse {
        let mut body = String::from("#EXTM3U\r\n");
        for (title, stream_url) in entries {
            body.push_str(&format!(
                "#EXTINF:-1,{}\r\n{}\r\n",
                sanitize_utf8_for_vintage(title),
                stream_url
            ));
        }
        HttpResponse::ok("audio/x-mpegurl", body.into_bytes(), "dynamic-m3u").with_header(
            "Content-Disposition",
            format!("inline; filename=\"{filename}\""),
        )
    }
}

/// Memory + disk TTL cache for upstream JSON/XML/REST data feeds powering dynamic legacy sites.
pub struct DataFeedCache {
    cache_dir: PathBuf,
    mem: RwLock<HashMap<String, (Instant, String)>>,
}

impl DataFeedCache {
    pub fn new(data_dir: &Path) -> Self {
        let cache_dir = data_dir.join("cache").join("dynamic");
        let _ = std::fs::create_dir_all(&cache_dir);
        Self {
            cache_dir,
            mem: RwLock::new(HashMap::new()),
        }
    }

    pub async fn fetch_text_cached(
        &self,
        client: &reqwest::Client,
        cache_key: &str,
        url: &str,
        ttl_secs: u64,
    ) -> Result<String> {
        let ttl = Duration::from_secs(ttl_secs.max(5));
        if let Some((ts, val)) = self.mem.read().await.get(cache_key).cloned() {
            if ts.elapsed() < ttl {
                return Ok(val);
            }
        }

        let disk_path = self.disk_file_for(cache_key);
        match client
            .get(url)
            .header("User-Agent", "RetroWeb/0.3 (+dynamic-legacy-adapter)")
            .timeout(Duration::from_secs(8))
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => {
                let text = resp.text().await?;
                self.mem
                    .write()
                    .await
                    .insert(cache_key.to_string(), (Instant::now(), text.clone()));
                let _ = tokio::fs::write(&disk_path, &text).await;
                Ok(text)
            }
            Ok(resp) => {
                if let Ok(stale) = tokio::fs::read_to_string(&disk_path).await {
                    return Ok(stale);
                }
                anyhow::bail!("upstream {} returned HTTP {}", url, resp.status())
            }
            Err(e) => {
                if let Ok(stale) = tokio::fs::read_to_string(&disk_path).await {
                    return Ok(stale);
                }
                Err(e).with_context(|| format!("failed fetching dynamic feed {url}"))
            }
        }
    }

    pub async fn fetch_json_cached(
        &self,
        client: &reqwest::Client,
        cache_key: &str,
        url: &str,
        ttl_secs: u64,
    ) -> Result<serde_json::Value> {
        let raw = self
            .fetch_text_cached(client, cache_key, url, ttl_secs)
            .await?;
        let parsed: serde_json::Value =
            serde_json::from_str(&raw).with_context(|| format!("invalid JSON from {url}"))?;
        Ok(parsed)
    }

    fn disk_file_for(&self, key: &str) -> PathBuf {
        let mut hasher = Sha256::new();
        hasher.update(key.as_bytes());
        let hex_id = hex::encode(&hasher.finalize()[..10]);
        let clean: String = key
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .take(32)
            .collect();
        self.cache_dir.join(format!("{clean}_{hex_id}.cache"))
    }
}

// ── Declarative Disk-Backed Dynamic Site Manifest (`data/dynamic/<slug>/site.toml`) ──

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeclarativeSiteManifest {
    pub name: String,
    pub domains: Vec<String>,
    #[serde(default)]
    pub sources: Vec<DeclarativeDataSource>,
    #[serde(default)]
    pub routes: Vec<DeclarativeRoute>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeclarativeDataSource {
    pub name: String,
    pub url: String,
    #[serde(default = "default_ttl")]
    pub ttl_secs: u64,
    #[serde(default)]
    pub json_pointer: String,
    #[serde(default = "default_limit")]
    pub limit: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeclarativeRoute {
    pub path: String,
    pub template: String,
    #[serde(default = "default_html_ct")]
    pub content_type: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DynamicSiteInfo {
    pub name: String,
    pub kind: String,
    pub domains: Vec<String>,
    pub route_count: usize,
}

fn default_ttl() -> u64 {
    300
}
fn default_limit() -> usize {
    50
}
fn default_html_ct() -> String {
    "text/html".to_string()
}

/// Central registry holding both compiled Rust `LegacySiteApp`s and disk-backed `data/dynamic/*` manifests.
pub struct DynamicSiteRegistry {
    data_dir: PathBuf,
    pub feed_cache: DataFeedCache,
    apps: Vec<Arc<dyn LegacySiteApp>>,
}

impl DynamicSiteRegistry {
    pub fn new(data_dir: &Path) -> Self {
        let dyn_dir = data_dir.join("dynamic");
        let _ = std::fs::create_dir_all(&dyn_dir);
        let _ = seed_dynamic_readme(&dyn_dir);
        Self {
            data_dir: data_dir.to_path_buf(),
            feed_cache: DataFeedCache::new(data_dir),
            apps: vec![Arc::new(SimShowcaseApp)],
        }
    }

    /// List all active compiled & declarative dynamic sites for RetroWeb Studio.
    pub async fn list_sites(&self) -> Vec<DynamicSiteInfo> {
        let mut out = Vec::new();
        for app in &self.apps {
            out.push(DynamicSiteInfo {
                name: app.name().to_string(),
                kind: "rust-app".to_string(),
                domains: app.domains().iter().map(|s| s.to_string()).collect(),
                route_count: 1,
            });
        }
        for (_dir, manifest) in self.load_declarative_manifests().await {
            out.push(DynamicSiteInfo {
                name: manifest.name,
                kind: "declarative-toml".to_string(),
                domains: manifest.domains,
                route_count: manifest.routes.len(),
            });
        }
        out
    }

    /// Quick check if `host` matches any registered dynamic legacy site.
    pub async fn matches_host(&self, host: &str) -> bool {
        let h = host.trim().to_ascii_lowercase();
        if self
            .apps
            .iter()
            .any(|a| a.domains().iter().any(|pat| domain_matches(pat, &h)))
        {
            return true;
        }
        for (_dir, manifest) in self.load_declarative_manifests().await {
            if manifest.domains.iter().any(|pat| domain_matches(pat, &h)) {
                return true;
            }
        }
        false
    }

    /// Attempt to serve `http://<host><path_and_query>` from a dynamic legacy app or manifest.
    pub async fn try_serve(
        &self,
        http_client: &reqwest::Client,
        host: &str,
        path_and_query: &str,
        req: &ParsedRequest,
        link_mode: LinkMode,
    ) -> Option<HttpResponse> {
        let h = host.trim().to_ascii_lowercase();
        let (raw_path, raw_query) = path_and_query
            .split_once('?')
            .unwrap_or((path_and_query, ""));
        let path = if raw_path.is_empty() { "/" } else { raw_path };

        let query: HashMap<String, String> = parse_query_params(raw_query).into_iter().collect();
        let form: HashMap<String, String> = if req.method == "POST" {
            parse_query_params(&String::from_utf8_lossy(&req.body))
                .into_iter()
                .collect()
        } else {
            HashMap::new()
        };

        let ctx = DynamicRequestContext {
            host: &h,
            path,
            query,
            form,
            link_mode,
            http_client,
            feed_cache: &self.feed_cache,
        };

        // 1. Compiled Rust `LegacySiteApp`s
        for app in &self.apps {
            if app.domains().iter().any(|pat| domain_matches(pat, &h)) {
                if let Some(resp) = app.handle(&ctx).await {
                    return Some(resp);
                }
            }
        }

        // 2. Declarative `data/dynamic/<slug>/site.toml` sites
        for (site_dir, manifest) in self.load_declarative_manifests().await {
            if !manifest.domains.iter().any(|pat| domain_matches(pat, &h)) {
                continue;
            }
            if let Some(resp) = self
                .serve_declarative_site(&site_dir, &manifest, &ctx)
                .await
            {
                return Some(resp);
            }
        }

        None
    }

    async fn load_declarative_manifests(&self) -> Vec<(PathBuf, DeclarativeSiteManifest)> {
        let mut out = Vec::new();
        let root = self.data_dir.join("dynamic");
        let Ok(mut rd) = tokio::fs::read_dir(&root).await else {
            return out;
        };
        while let Ok(Some(ent)) = rd.next_entry().await {
            let dir = ent.path();
            let toml_path = dir.join("site.toml");
            if toml_path.is_file() {
                if let Ok(raw) = tokio::fs::read_to_string(&toml_path).await {
                    if let Ok(manifest) = toml::from_str::<DeclarativeSiteManifest>(&raw) {
                        out.push((dir, manifest));
                    }
                }
            }
        }
        out
    }

    async fn serve_declarative_site(
        &self,
        site_dir: &Path,
        manifest: &DeclarativeSiteManifest,
        ctx: &DynamicRequestContext<'_>,
    ) -> Option<HttpResponse> {
        let route = manifest.routes.iter().find(|r| {
            r.path == ctx.path
                || (r.path == "/index.html" && ctx.path == "/")
                || (r.path == "/" && (ctx.path == "/index.html" || ctx.path == "/index.phtml"))
                || r.path == "*"
        })?;

        let tpl_path = site_dir.join(&route.template);
        let tpl_raw = tokio::fs::read_to_string(&tpl_path).await.ok()?;

        // Build template data root object containing `query`, `host`, `path`, and all fetched `sources`
        let mut root_map = serde_json::Map::new();
        root_map.insert(
            "host".to_string(),
            serde_json::Value::String(ctx.host.to_string()),
        );
        root_map.insert(
            "path".to_string(),
            serde_json::Value::String(ctx.path.to_string()),
        );
        let mut q_map = serde_json::Map::new();
        for (k, v) in &ctx.query {
            q_map.insert(k.clone(), serde_json::Value::String(v.clone()));
        }
        for (k, v) in &ctx.form {
            q_map
                .entry(k.clone())
                .or_insert_with(|| serde_json::Value::String(v.clone()));
        }
        root_map.insert("params".to_string(), serde_json::Value::Object(q_map));

        for src in &manifest.sources {
            // Substitute `{{params.foo}}` inside source URL so dynamic search/genre queries work!
            let resolved_url =
                render_legacy_template(&src.url, &serde_json::Value::Object(root_map.clone()));
            let cache_key = format!("{}:{}:{}", manifest.name, src.name, resolved_url);
            if let Ok(mut json_val) = ctx
                .fetch_json_cached(&cache_key, &resolved_url, src.ttl_secs)
                .await
            {
                if !src.json_pointer.is_empty() {
                    if let Some(sub) = json_val.pointer(&src.json_pointer) {
                        json_val = sub.clone();
                    }
                }
                if let serde_json::Value::Array(arr) = &mut json_val {
                    if arr.len() > src.limit {
                        arr.truncate(src.limit);
                    }
                }
                root_map.insert(src.name.clone(), json_val);
            }
        }

        let rendered = render_legacy_template(&tpl_raw, &serde_json::Value::Object(root_map));
        let base_url = format!("http://{}{}", ctx.host, ctx.path);
        if route.content_type.contains("text/html") {
            Some(LegacyResponse::html(
                &rendered,
                &base_url,
                ctx.link_mode,
                "dynamic-site",
            ))
        } else {
            Some(HttpResponse::ok(
                route.content_type.clone(),
                sanitize_utf8_for_vintage(&rendered).into_bytes(),
                "dynamic-site",
            ))
        }
    }
}

pub fn domain_matches(pattern: &str, host: &str) -> bool {
    let p = pattern.trim().to_ascii_lowercase();
    let h = host.trim().to_ascii_lowercase();
    if let Some(suffix) = p.strip_prefix("*.") {
        h == suffix || h.ends_with(&format!(".{suffix}"))
    } else {
        let p_bare = p.strip_prefix("www.").unwrap_or(&p);
        let h_bare = h.strip_prefix("www.").unwrap_or(&h);
        p == h || p_bare == h_bare
    }
}

/// Lightweight, zero-dependency Handlebars-style template renderer for 1990s dynamic sites:
/// Supports `{{#each path}}...{{/each}}`, `{{#if path}}...{{/if}}`, `{{raw path}}`, `{{urlencode path}}`, and `{{path}}` (HTML-escaped + vintage-sanitized).
pub fn render_legacy_template(template: &str, data: &serde_json::Value) -> String {
    render_block(template, data, data)
}

fn render_block(tpl: &str, scope: &serde_json::Value, root: &serde_json::Value) -> String {
    let mut out = String::with_capacity(tpl.len());
    let mut idx = 0;

    while let Some(rel_open) = tpl[idx..].find("{{") {
        let open_pos = idx + rel_open;
        out.push_str(&tpl[idx..open_pos]);

        let Some(rel_close) = tpl[open_pos + 2..].find("}}") else {
            out.push_str(&tpl[open_pos..]);
            return out;
        };
        let close_pos = open_pos + 2 + rel_close;
        let expr = tpl[open_pos + 2..close_pos].trim();

        if let Some(list_key) = expr.strip_prefix("#each ") {
            let list_key = list_key.trim();
            let end_tag = "{{/each}}";
            if let Some(body_end_rel) =
                find_matching_block_end(&tpl[close_pos + 2..], "#each ", "/each")
            {
                let body = &tpl[close_pos + 2..close_pos + 2 + body_end_rel];
                if let Some(serde_json::Value::Array(items)) = lookup_path(scope, root, list_key) {
                    for (item_idx, item) in items.iter().enumerate() {
                        let mut enriched = item.clone();
                        if let serde_json::Value::Object(ref mut m) = enriched {
                            m.insert("_index".to_string(), serde_json::Value::from(item_idx + 1));
                        }
                        out.push_str(&render_block(body, &enriched, root));
                    }
                }
                idx = close_pos + 2 + body_end_rel + end_tag.len();
                continue;
            }
        } else if let Some(cond_key) = expr.strip_prefix("#if ") {
            let cond_key = cond_key.trim();
            let end_tag = "{{/if}}";
            if let Some(body_end_rel) =
                find_matching_block_end(&tpl[close_pos + 2..], "#if ", "/if")
            {
                let body = &tpl[close_pos + 2..close_pos + 2 + body_end_rel];
                if is_truthy(lookup_path(scope, root, cond_key)) {
                    out.push_str(&render_block(body, scope, root));
                }
                idx = close_pos + 2 + body_end_rel + end_tag.len();
                continue;
            }
        } else if let Some(raw_key) = expr.strip_prefix("raw ") {
            if let Some(val) = lookup_path(scope, root, raw_key.trim()) {
                out.push_str(&value_to_string(val));
            }
        } else if let Some(enc_key) = expr.strip_prefix("urlencode ") {
            if let Some(val) = lookup_path(scope, root, enc_key.trim()) {
                let s = value_to_string(val);
                let encoded: String = url::form_urlencoded::byte_serialize(s.as_bytes()).collect();
                out.push_str(&encoded);
            }
        } else if let Some(val) = lookup_path(scope, root, expr) {
            let s = sanitize_utf8_for_vintage(&value_to_string(val));
            out.push_str(&html_escape(&s));
        }

        idx = close_pos + 2;
    }

    out.push_str(&tpl[idx..]);
    out
}

fn find_matching_block_end(s: &str, open_prefix: &str, close_name: &str) -> Option<usize> {
    let mut depth = 1usize;
    let mut pos = 0usize;
    while let Some(rel) = s[pos..].find("{{") {
        let start = pos + rel;
        let end_rel = s[start + 2..].find("}}")?;
        let expr = s[start + 2..start + 2 + end_rel].trim();
        if expr.starts_with(open_prefix) {
            depth += 1;
        } else if expr == close_name {
            depth -= 1;
            if depth == 0 {
                return Some(start);
            }
        }
        pos = start + 2 + end_rel + 2;
    }
    None
}

fn lookup_path<'a>(
    scope: &'a serde_json::Value,
    root: &'a serde_json::Value,
    key: &str,
) -> Option<&'a serde_json::Value> {
    if key == "this" || key == "." {
        return Some(scope);
    }
    if let Some(stripped) = key.strip_prefix("root.") {
        return traverse_dot_path(root, stripped);
    }
    traverse_dot_path(scope, key).or_else(|| traverse_dot_path(root, key))
}

fn traverse_dot_path<'a>(
    mut cur: &'a serde_json::Value,
    path: &str,
) -> Option<&'a serde_json::Value> {
    for part in path.split('.') {
        if part.is_empty() {
            continue;
        }
        match cur {
            serde_json::Value::Object(map) => {
                cur = map.get(part)?;
            }
            serde_json::Value::Array(arr) => {
                let idx: usize = part.parse().ok()?;
                cur = arr.get(idx)?;
            }
            _ => return None,
        }
    }
    Some(cur)
}

fn is_truthy(val: Option<&serde_json::Value>) -> bool {
    match val {
        None | Some(serde_json::Value::Null) => false,
        Some(serde_json::Value::Bool(b)) => *b,
        Some(serde_json::Value::String(s)) => !s.is_empty(),
        Some(serde_json::Value::Number(n)) => n.as_f64().unwrap_or(0.0) != 0.0,
        Some(serde_json::Value::Array(a)) => !a.is_empty(),
        Some(serde_json::Value::Object(o)) => !o.is_empty(),
    }
}

fn value_to_string(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// Reference `LegacySiteApp` (`http://sim.retroweb.org/`) demonstrating live JSON feed caching,
/// HTML 3.2 directory generation, and `.pls` / `.m3u` Winamp playlist synthesis.
struct SimShowcaseApp;

impl LegacySiteApp for SimShowcaseApp {
    fn name(&self) -> &'static str {
        "RetroWeb Dynamic Legacy Site Showcase (sim.retroweb.org)"
    }

    fn domains(&self) -> &'static [&'static str] {
        &["sim.retroweb.org", "*.sim.retroweb.org"]
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a DynamicRequestContext<'a>,
    ) -> BoxFuture<'a, Option<HttpResponse>> {
        Box::pin(async move {
            if ctx.path == "/sbin/tunein-station.pls" {
                let id = ctx.param("id").unwrap_or("101");
                let title = ctx
                    .param("name")
                    .unwrap_or("RetroWeb Simulated MP3 Radio Stream");
                let url = ctx
                    .param("stream")
                    .unwrap_or("http://ice1.somafm.com/groovesalad-128-mp3");
                return Some(LegacyResponse::pls_playlist(
                    &format!("tunein-{id}.pls"),
                    &[(title.to_string(), url.to_string())],
                ));
            }

            if ctx.path == "/sbin/tunein-station.m3u" {
                let url = ctx
                    .param("stream")
                    .unwrap_or("http://ice1.somafm.com/groovesalad-128-mp3");
                return Some(LegacyResponse::m3u_playlist(
                    "tunein.m3u",
                    &[("RetroWeb Stream".to_string(), url.to_string())],
                ));
            }

            // Fetch live MP3 radio stations via `DataFeedCache` (falls back gracefully if offline)
            let stations_json = ctx
                .fetch_json_cached(
                    "sim_top_stations",
                    "https://de1.api.radio-browser.info/json/stations/bycodec/MP3?limit=10&order=clickcount&reverse=true",
                    300,
                )
                .await
                .ok();

            let mut rows = String::new();
            if let Some(arr) = stations_json.as_ref().and_then(|v| v.as_array()) {
                for (i, st) in arr.iter().take(8).enumerate() {
                    let name = st
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("Live MP3 Station")
                        .trim();
                    let br = st.get("bitrate").and_then(|v| v.as_u64()).unwrap_or(128);
                    let clicks = st.get("clickcount").and_then(|v| v.as_u64()).unwrap_or(100);
                    let stream = st
                        .get("url_resolved")
                        .and_then(|v| v.as_str())
                        .unwrap_or("http://ice1.somafm.com/groovesalad-128-mp3");
                    let enc_name: String =
                        url::form_urlencoded::byte_serialize(name.as_bytes()).collect();
                    let enc_url: String =
                        url::form_urlencoded::byte_serialize(stream.as_bytes()).collect();
                    let pls_href = format!("http://sim.retroweb.org/sbin/tunein-station.pls?id={}&name={enc_name}&stream={enc_url}", 101 + i);
                    rows.push_str(&format!(
                        "<tr bgcolor=\"#FFFFFF\"><td><a href=\"{pls_href}\"><b>[Tune In!]</b></a></td><td><b>{}</b></td><td align=\"center\">{br} kbps</td><td align=\"right\">{clicks}</td></tr>\r\n",
                        html_escape(name),
                    ));
                }
            }
            if rows.is_empty() {
                rows.push_str(
                    "<tr bgcolor=\"#FFFFFF\"><td><a href=\"http://sim.retroweb.org/sbin/tunein-station.pls?id=101\"><b>[Tune In!]</b></a></td><td><b>SomaFM: Groove Salad (1999 Chillout)</b></td><td align=\"center\">128 kbps</td><td align=\"right\">942</td></tr>\r\n",
                );
            }

            let html = format!(
                "<!DOCTYPE HTML PUBLIC \"-//W3C//DTD HTML 3.2 Final//EN\">\r\n\
<html><head><title>RetroWeb Dynamic Legacy Site Simulation Framework</title></head>\r\n\
<body bgcolor=\"#000033\" text=\"#FFFFFF\" link=\"#FFCC00\" vlink=\"#66CCFF\">\r\n\
<center>\r\n\
<table width=\"620\" border=\"1\" cellpadding=\"8\" cellspacing=\"0\" bgcolor=\"#001A4D\" bordercolor=\"#FFCC00\">\r\n\
  <tr bgcolor=\"#FF9900\"><td><font face=\"Verdana,Arial\" size=\"3\" color=\"#000000\"><b>RetroWeb Dynamic Legacy Website &amp; CGI Simulation Engine</b></font></td></tr>\r\n\
  <tr><td><font face=\"Verdana,Arial\" size=\"2\">\r\n\
  This live page (<code>sim.retroweb.org</code>) is powered by <code>src/dynamic_sites.rs</code> (<code>LegacySiteApp</code> + <code>DataFeedCache</code> + <code>LegacyResponse</code>), \
  demonstrating how archived 1990s sites (such as a future <code>shoutcast.com</code> remake) bind modern live JSON/RSS streams to authentic HTML 3.2 tables &amp; Winamp <code>.pls</code>/<code>.m3u</code> playlists!\r\n\
  </font></td></tr>\r\n\
</table><br>\r\n\
<table width=\"620\" border=\"1\" cellpadding=\"5\" cellspacing=\"0\" bgcolor=\"#000000\" bordercolor=\"#336699\">\r\n\
  <tr bgcolor=\"#336699\"><th><font face=\"Verdana,Arial\" size=\"2\" color=\"#FFCC00\">Winamp .PLS</font></th><th align=\"left\"><font face=\"Verdana,Arial\" size=\"2\" color=\"#FFFFFF\">Live MP3 Radio Stream (Fetched via DataFeedCache)</font></th><th><font face=\"Verdana,Arial\" size=\"2\" color=\"#FFFFFF\">Bitrate</font></th><th><font face=\"Verdana,Arial\" size=\"2\" color=\"#FFFFFF\">Hits</font></th></tr>\r\n\
  <font color=\"#000000\">{rows}</font>\r\n\
</table>\r\n\
<p><font face=\"Verdana,Arial\" size=\"1\" color=\"#CCCCCC\">Drop declarative manifests into <code>data/dynamic/&lt;site&gt;/site.toml</code> or register a Rust <code>LegacySiteApp</code> in <code>src/dynamic_sites.rs</code>.</font></p>\r\n\
</center></body></html>\r\n"
            );

            Some(LegacyResponse::html(
                &html,
                "http://sim.retroweb.org/",
                ctx.link_mode,
                "dynamic-legacy-sim",
            ))
        })
    }
}

fn seed_dynamic_readme(dyn_dir: &Path) -> Result<()> {
    let p = dyn_dir.join("README.md");
    if !p.exists() {
        std::fs::write(
            p,
            r#"# RetroWeb Dynamic Legacy Website Framework (`data/dynamic/`)

Drop a folder `data/dynamic/<site_name>/` with a `site.toml` and 1990s HTML / `.phtml` / `.pls`
templates to simulate dynamic legacy sites backed by modern live HTTPS JSON APIs — or implement
`crate::dynamic_sites::LegacySiteApp` in Rust for full custom CGI/playlist logic (e.g. `shoutcast.com`).

## Example `site.toml`
```toml
name = "SHOUTcast Directory Demo"
domains = ["shoutcast.example", "*.shoutcast.example"]

[[sources]]
name = "stations"
url = "https://de1.api.radio-browser.info/json/stations/topclick/25"
ttl_secs = 300
limit = 25

[[routes]]
path = "/index.phtml"
template = "index.phtml"
content_type = "text/html"
```
"#,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_legacy_template_loops_and_conditionals() {
        let data = serde_json::json!({
            "genre": "Electronic",
            "stations": [
                { "name": "SomaFM: Groove Salad — Chill", "bitrate": 128, "listeners": 942 },
                { "name": "BassDrive Drum & Bass", "bitrate": 192, "listeners": 310 }
            ]
        });
        let tpl = "<h1>Genre: {{genre}}</h1><ul>{{#each stations}}<li>#{{_index}} {{name}} ({{bitrate}}kbps, {{listeners}} listeners)</li>{{/each}}</ul>";
        let rendered = render_legacy_template(tpl, &data);
        assert!(rendered.contains("<h1>Genre: Electronic</h1>"));
        assert!(rendered.contains("#1 SomaFM: Groove Salad -- Chill (128kbps, 942 listeners)"));
        assert!(rendered.contains("#2 BassDrive Drum &amp; Bass (192kbps, 310 listeners)"));
    }

    #[test]
    fn test_pls_playlist_builder() {
        let resp = LegacyResponse::pls_playlist(
            "shoutcast-tunein.pls",
            &[(
                "Groove Salad [SomaFM]".to_string(),
                "http://ice1.somafm.com/groovesalad-128-mp3".to_string(),
            )],
        );
        assert_eq!(resp.content_type, "audio/x-scpls");
        let text = String::from_utf8(resp.body).unwrap();
        assert!(text.contains("[playlist]\r\nnumberofentries=1\r\n"));
        assert!(text.contains("File1=http://ice1.somafm.com/groovesalad-128-mp3\r\n"));
        assert!(text.contains("Version=2\r\n"));
    }
}
