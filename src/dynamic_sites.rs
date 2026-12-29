//! Dynamic Legacy Website & CGI/PHTML/ASP Simulation Framework (`src/dynamic_sites.rs`).
//!
//! Hot-reloaded HTML/CGI routes, cached external data, portal news and weather,
//! and bounded RetroScript programs with site-local persistent storage.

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
    #[allow(dead_code)] // Extension API for compiled LegacySiteApp implementations.
    pub http_client: &'a reqwest::Client,
    pub feed_cache: &'a DataFeedCache,
}

impl<'a> DynamicRequestContext<'a> {
    /// Get a parameter from query string first, then POST form body.
    #[allow(dead_code)] // Extension API for compiled legacy apps.
    pub fn param(&self, key: &str) -> Option<&str> {
        self.query
            .get(key)
            .or_else(|| self.form.get(key))
            .map(|s| s.as_str())
    }

    /// Fetch and parse a modern HTTPS JSON endpoint with memory + disk TTL caching.
    #[allow(dead_code)] // Extension API for compiled legacy apps.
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
            out.chars().map(|c| u8::try_from(c as u32).unwrap_or(b'?')).collect::<Vec<_>>(),
            source_tag,
        )
    }

    /// Build a downloadable Winamp 2.x SHOUTcast `.pls` (`audio/x-scpls`) playlist!
    /// Each entry is `(station_title, stream_url)`.
    #[allow(dead_code)] // Extension API for compiled legacy apps.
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
    #[allow(dead_code)] // Extension API for compiled legacy apps.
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
            .header("User-Agent", concat!("RetroWeb/", env!("CARGO_PKG_VERSION"), " (+dynamic-legacy-adapter)"))
            .timeout(Duration::from_secs(8))
            .send()
            .await
        {
            Ok(mut resp) if resp.status().is_success() => {
                let mut bytes = Vec::new();
                while let Some(chunk) = resp.chunk().await? {
                    anyhow::ensure!(bytes.len() + chunk.len() <= 1024 * 1024, "dynamic feed exceeds 1 MiB");
                    bytes.extend_from_slice(&chunk);
                }
                let text = String::from_utf8_lossy(&bytes).into_owned();
                {
                    let mut mem = self.mem.write().await;
                    if mem.len() >= 128 && !mem.contains_key(cache_key) { mem.clear(); }
                    mem.insert(cache_key.to_string(), (Instant::now(), text.clone()));
                }
                // Cache only successful bounded payloads; evict the oldest query variants.
                let _ = tokio::fs::write(&disk_path, &text).await;
                self.prune_disk_cache().await;
                Ok(text)
            }
            Ok(resp) => {
                if let Ok(stale) = tokio::fs::read_to_string(&disk_path).await {
                    anyhow::ensure!(stale.len() <= 1024 * 1024, "cached feed too large");
                    return Ok(stale);
                }
                anyhow::bail!("upstream {} returned HTTP {}", url, resp.status())
            }
            Err(e) => {
                if let Ok(stale) = tokio::fs::read_to_string(&disk_path).await {
                    anyhow::ensure!(stale.len() <= 1024 * 1024, "cached feed too large");
                    return Ok(stale);
                }
                Err(e).with_context(|| format!("failed fetching dynamic feed {url}"))
            }
        }
    }

    #[allow(dead_code)] // Extension API for compiled legacy apps.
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

    async fn prune_disk_cache(&self) {
        let Ok(mut entries) = tokio::fs::read_dir(&self.cache_dir).await else { return; };
        let mut files = Vec::new();
        while let Ok(Some(entry)) = entries.next_entry().await {
            if entry.path().extension().and_then(|s| s.to_str()) != Some("cache") { continue; }
            if let Ok(meta) = entry.metadata().await {
                if meta.is_file() { files.push((meta.modified().unwrap_or(std::time::UNIX_EPOCH), entry.path())); }
            }
        }
        let excess = files.len().saturating_sub(256);
        if excess > 0 {
            files.sort_unstable_by_key(|v| v.0);
            for (_, path) in files.into_iter().take(excess) { let _ = tokio::fs::remove_file(path).await; }
        }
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
    #[serde(default)]
    pub rss: bool,
    #[serde(default)]
    pub weather: bool,
    pub name: String,
    pub domains: Vec<String>,
    #[serde(default)]
    pub sources: Vec<DeclarativeDataSource>,
    #[serde(default)]
    pub routes: Vec<DeclarativeRoute>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeclarativeDataSource {
    #[serde(default)]
    pub format: String,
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
    #[serde(default)]
    pub script: Option<String>,
    #[serde(default)]
    pub download: Option<String>,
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
    pub feed_cache: DataFeedCache,
    apps: Vec<Arc<dyn LegacySiteApp>>,
    slots: tokio::sync::Semaphore,
    manifests: Arc<std::sync::RwLock<Vec<(PathBuf, DeclarativeSiteManifest)>>>,
}

impl DynamicSiteRegistry {
    pub fn new(data_dir: &Path) -> Self {
        let dyn_dir = data_dir.join("dynamic");
        let _ = std::fs::create_dir_all(&dyn_dir);
        if let Err(e) = seed_dynamic_demo(&dyn_dir) { tracing::warn!("Could not seed Dynamic Pages: {e}"); }
        let manifests = Arc::new(std::sync::RwLock::new(Self::scan_manifests(&dyn_dir).unwrap_or_default()));
        let weak = Arc::downgrade(&manifests);
        let _ = std::thread::Builder::new().name("dynamic-discovery".into()).spawn(move || {
            loop {
                std::thread::sleep(Duration::from_secs(2));
                let Some(manifests) = weak.upgrade() else { break; };
                if let Some(fresh) = Self::scan_manifests(&dyn_dir) {
                    *manifests.write().unwrap_or_else(|e| e.into_inner()) = fresh;
                }
            }
        });
        Self {
            manifests,
            feed_cache: DataFeedCache::new(data_dir),
            apps: vec![],
            slots: tokio::sync::Semaphore::new(16),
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
        state: &crate::config::AppState,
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

        if raw_query.len() > 16 * 1024 || req.body.len() > 64 * 1024 {
            if self.matches_host(&h).await {
                return Some(HttpResponse::retro_error(413, "Payload Too Large", "Dynamic request too large", "Use a smaller form or query."));
            }
            return None;
        }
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
            http_client: &state.http_client,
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
                .serve_declarative_site(&site_dir, &manifest, &ctx, state, req)
                .await
            {
                return Some(resp);
            }
        }

        None
    }

    async fn load_declarative_manifests(&self) -> Vec<(PathBuf, DeclarativeSiteManifest)> {
        self.manifests.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn scan_manifests(root: &Path) -> Option<Vec<(PathBuf, DeclarativeSiteManifest)>> {
        let mut out = Vec::new();
        let rd = std::fs::read_dir(root).ok()?;
        for ent in rd.flatten() {
            let dir = ent.path();
            let toml_path = dir.join("site.toml");
            if let Ok(raw) = std::fs::read_to_string(&toml_path) {
                if let Ok(manifest) = toml::from_str::<DeclarativeSiteManifest>(&raw) {
                    out.push((dir, manifest));
                }
            }
        }
        Some(out)
    }

    async fn serve_declarative_site(
        &self,
        site_dir: &Path,
        manifest: &DeclarativeSiteManifest,
        ctx: &DynamicRequestContext<'_>,
        state: &crate::config::AppState,
        req: &ParsedRequest,
    ) -> Option<HttpResponse> {
        let route = manifest.routes.iter().find(|r| {
            r.path == ctx.path
                || (r.path == "/index.html" && ctx.path == "/")
                || (r.path == "/" && (ctx.path == "/index.html" || ctx.path == "/index.phtml"))
                || r.path == "*"
        })?;

        let Ok(_slot) = self.slots.try_acquire() else {
            return Some(HttpResponse::retro_error(503, "Service Unavailable", "Dynamic Pages busy", "Please try again shortly."));
        };
        let error = || HttpResponse::retro_error(500, "Internal Server Error", "Dynamic Page error", "The site could not render this route. Check the server log.");
        let tpl_raw = match read_site_file(site_dir, &route.template).await {
            Ok(raw) => raw,
            Err(e) => { tracing::warn!("Dynamic template: {e}"); return Some(error()); }
        };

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
        root_map.insert("params".to_string(), serde_json::Value::Object(q_map.clone()));
        root_map.insert("query".into(), serde_json::json!(ctx.query));
        root_map.insert("form".into(), serde_json::json!(ctx.form));
        root_map.insert("method".into(), serde_json::json!(req.method));
        if manifest.rss {
            // Same news wire and background refresh as the built-in portals.
            let news = state.rss_articles.read().await;
            root_map.insert("rss".into(), serde_json::json!(news.iter().take(50).collect::<Vec<_>>()));
        }
        if manifest.weather {
            let params: HashMap<String,String> = ctx.query.iter().chain(ctx.form.iter()).map(|(k,v)|(k.clone(),v.clone())).collect();
            let (city, weather) = crate::startpages::visitor_weather(state, &params).await;
            root_map.insert("weather".into(), serde_json::json!(weather));
            root_map.insert("weather_city".into(), serde_json::json!(city));
        }

        for src in manifest.sources.iter().take(8) {
            if root_map.contains_key(&src.name) { continue; }
            let Some(resolved_url) = resolve_source_url(&src.url, &serde_json::Value::Object(root_map.clone())) else {
                tracing::warn!("Invalid dynamic source URL for {}", src.name);
                continue;
            };
            let cache_key = format!("{}:{}:{}:{}", site_dir.display(), manifest.name, src.name, resolved_url);
            let result = ctx.feed_cache.fetch_text_cached(&state.wayback_client, &cache_key, &resolved_url, src.ttl_secs).await;
            if let Ok(raw) = result {
                let value = match src.format.as_str() {
                    "text" => Some(serde_json::Value::String(raw)),
                    "rss" | "atom" => {
                        let source = crate::rss_feeds::RssFeedSource {
                            name: src.name.clone(), url: resolved_url.clone(), category: "Dynamic".into(), enabled: true
                        };
                        serde_json::to_value(crate::rss_feeds::parse_rss_or_atom_xml(&raw, &source)).ok()
                    },
                    "" | "json" => serde_json::from_str(&raw).ok(),
                    _ => None,
                };
                if let Some(mut value) = value {
                    if !src.json_pointer.is_empty() { value = value.pointer(&src.json_pointer).cloned().unwrap_or_default(); }
                    if let Some(arr) = value.as_array_mut() { arr.truncate(src.limit.min(2048)); }
                    root_map.insert(src.name.clone(), value);
                }
            }
        }

        let mut cookie = None;
        let data = if let Some(script) = &route.script {
            let program = match read_site_file(site_dir, script).await.and_then(|raw| crate::dynamic_script::parse(&raw)) {
                Ok(program) => program,
                Err(e) => { tracing::warn!("Dynamic script: {e}"); return Some(error()); }
            };
            let cookie_name = format!("rw_ds_{}", hex::encode(&Sha256::digest(ctx.host.as_bytes())[..12]));
            let old = req.cookie(&cookie_name);
            let method = req.method.clone();
            let db = site_dir.join(".retroscript.sqlite");
            let result = tokio::task::spawn_blocking(move || crate::dynamic_script::run(&program, root_map, &db, old.as_deref(), &method)).await;
            match result {
                Ok(Ok(page)) => {
                    if page.cookie_changed {
                        let path = match ctx.link_mode { LinkMode::ForwardProxy => "/".to_owned(), LinkMode::WebPortal => format!("/_proxy/http://{}/", ctx.host) };
                        cookie = Some(format!("{cookie_name}={}; Path={path}; HttpOnly; SameSite=Lax", page.token));
                    }
                    page.data
                },
                Ok(Err(e)) => { tracing::warn!("Dynamic script failed: {e}"); return Some(error()); },
                Err(e) => { tracing::warn!("Dynamic script worker failed: {e}"); return Some(error()); },
            }
        } else { serde_json::Value::Object(root_map) };
        let rendered = render_legacy_template(&tpl_raw, &data);
        if rendered.len() > 1024 * 1024 { return Some(error()); }
        let base_url = format!("http://{}{}", ctx.host, ctx.path);
        let redirect = data.get("redirect").and_then(serde_json::Value::as_str)
            .filter(|s| s.starts_with('/') && !s.starts_with("//") && !s.contains(['\r','\n','\\']) && s.len() <= 2048);
        let mut response = if let Some(path) = redirect {
            let location = match ctx.link_mode {
                LinkMode::ForwardProxy => format!("http://{}{path}", ctx.host),
                LinkMode::WebPortal => format!("/_proxy/http://{}{path}", ctx.host),
            };
            HttpResponse::redirect(location, "dynamic-site")
        } else if route.content_type.contains("text/html") {
            LegacyResponse::html(&rendered, &base_url, ctx.link_mode, "dynamic-site")
        } else {
            HttpResponse::ok(route.content_type.clone(), rendered.into_bytes(), "dynamic-site")
        };
        response = response.with_header("Cache-Control", "no-store");
        if let Some(cookie) = cookie { response = response.with_header("Set-Cookie", cookie); }
        if let Some(filename) = &route.download {
            if !filename.is_empty() && filename.len() <= 128 && filename.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_')) {
                response = response.with_header("Content-Disposition", format!("attachment; filename=\"{filename}\""));
            }
        }
        Some(response)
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
    render_block(template, data, data, 0, &mut 20_000)
}

fn render_block(tpl: &str, scope: &serde_json::Value, root: &serde_json::Value, depth: usize, fuel: &mut usize) -> String {
    if depth >= 32 || *fuel == 0 { return String::new(); }
    *fuel -= 1;
    let mut out = String::with_capacity(tpl.len());
    let mut idx = 0;

    while let Some(rel_open) = tpl[idx..].find("{{") {
        if *fuel == 0 || out.len() > 1024 * 1024 { return out; }
        *fuel -= 1;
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
                        if *fuel == 0 || out.len() > 1024 * 1024 { break; }
                        let mut enriched = item.clone();
                        if let serde_json::Value::Object(ref mut m) = enriched {
                            m.insert("_index".to_string(), serde_json::Value::from(item_idx + 1));
                        }
                        out.push_str(&render_block(body, &enriched, root, depth+1, fuel));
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
                    out.push_str(&render_block(body, scope, root, depth+1, fuel));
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
            // Normalize quote-shaped Unicode before escaping. Doing this
            // afterwards could turn an unescaped curly quote into an HTML
            // attribute delimiter.
            let normalized: String = value_to_string(val).chars().map(|ch| match ch {
                '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{02BC}' => '\'',
                '\u{201C}' | '\u{201D}' | '\u{201E}' | '\u{00AB}' | '\u{00BB}' => '"',
                ch => ch,
            }).collect();
            out.push_str(&sanitize_utf8_for_vintage(&html_escape(&normalized)));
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
    if let Some(stripped) = key.strip_prefix("this.") { return traverse_dot_path(scope, stripped); }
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

// Operator-authored files are constrained to the site directory, including symlinks.
async fn read_site_file(dir: &Path, file: &str) -> Result<String> {
    let dir = tokio::fs::canonicalize(dir).await?;
    let path = tokio::fs::canonicalize(dir.join(file)).await?;
    anyhow::ensure!(path.starts_with(&dir), "dynamic file escapes site directory");
    anyhow::ensure!(tokio::fs::metadata(&path).await?.len() <= 256 * 1024, "dynamic file too large");
    Ok(tokio::fs::read_to_string(path).await?)
}

// URL interpolation is data, never authority or syntax. The administrator
// controls each source origin; request parameters are always percent encoded.
fn resolve_source_url(template: &str, data: &serde_json::Value) -> Option<String> {
    let (_, rest) = template.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.contains("{{") { return None; }
    let mut resolved = String::new();
    let mut remaining = template;
    while let Some(i) = remaining.find("{{") {
        resolved.push_str(&remaining[..i]);
        let end = remaining[i+2..].find("}}")? + i + 2;
        let key = remaining[i+2..end].trim();
        let key = key.strip_prefix("urlencode ").unwrap_or(key);
        let value = lookup_path(data, data, key).map(value_to_string).unwrap_or_default();
        if value.len() > 2048 { return None; }
        resolved.extend(url::form_urlencoded::byte_serialize(value.as_bytes()));
        remaining = &remaining[end+2..];
    }
    resolved.push_str(remaining);
    let parsed = url::Url::parse(&resolved).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") || !parsed.username().is_empty() || parsed.password().is_some() || parsed.host_str().is_none() { return None; }
    Some(parsed.to_string())
}

fn seed_dynamic_demo(dyn_dir: &Path) -> Result<()> {
    let demo = dyn_dir.join("_example-retroscript");
    std::fs::create_dir_all(&demo)?;
    for (path, body) in [
        (dyn_dir.join("RETROSCRIPT.md"), include_str!("../assets/dynamic/RETROSCRIPT.md")),
        (demo.join("site.toml"), include_str!("../assets/dynamic/_example-retroscript/site.toml")),
        (demo.join("index.html"), include_str!("../assets/dynamic/_example-retroscript/index.html")),
        (demo.join("index.rws"), include_str!("../assets/dynamic/_example-retroscript/index.rws")),
        (demo.join("export.txt"), include_str!("../assets/dynamic/_example-retroscript/export.txt")),
        (demo.join("listen.pls"), include_str!("../assets/dynamic/_example-retroscript/listen.pls")),
    ] {
        if !path.exists() { std::fs::write(path, body)?; }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_substitutions_cannot_change_origin_or_inject_query_fields() {
        let data = serde_json::json!({"params":{"q":"a&evil=1#x","host":"localhost"}});
        assert!(resolve_source_url("https://{{params.host}}/search", &data).is_none());
        let url = resolve_source_url("https://example.org/search?q={{params.q}}", &data).unwrap();
        let parsed = url::Url::parse(&url).unwrap();
        assert_eq!(parsed.host_str(), Some("example.org"));
        assert_eq!(parsed.query_pairs().collect::<Vec<_>>(), vec![("q".into(),"a&evil=1#x".into())]);
    }

    #[test]
    fn legacy_template_normalizes_unicode_quotes_before_escaping_attributes() {
        let data=serde_json::json!({"value":"\u{201c} onmouseover=\u{201d}test & \u{2019}"});
        let rendered=render_legacy_template(r#"<input value="{{value}}">"#,&data);
        assert!(rendered.contains("&quot; onmouseover=&quot;test &amp; &#39;"));
        assert_eq!(rendered.matches('"').count(),2);
    }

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
