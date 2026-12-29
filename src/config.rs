//! Configuration, hot-reloadable runtime settings, configurable proxy pipeline order,
//! RSS feed sources, emulated startpage toggles, mail & Browservice config, and live telemetry.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::str::FromStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

use crate::ape_net::normalize_host_path;
use crate::browservice::BrowserviceEngine;
use crate::docker_sites::DockerSiteManager;
use crate::dynamic_sites::DynamicSiteRegistry;
use crate::mail_server::MailStore;
use crate::mitm::MitmAuthority;
use crate::rss_feeds::{default_rss_feeds, FeedStatus, NewsArticle, RssFeedSource};
use crate::throttle::ModemProfile;

pub const EMBEDDED_EXAMPLE_CONFIG: &str = include_str!("../config.example.toml");

/// Configurable stages in the RetroWeb forward-proxy resolution pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PipelineStage {
    LocalCache,
    RealProtoweb,
    ArchiveOrg,
    Browservice,
    #[serde(alias = "html_conversion", alias = "live_downgrade", alias = "live")]
    RawLive,
}

impl PipelineStage {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::LocalCache => "local_cache",
            Self::RealProtoweb => "real_protoweb",
            Self::ArchiveOrg => "archive_org",
            Self::Browservice => "browservice",
            Self::RawLive => "raw_live",
        }
    }

    pub fn from_str_loose(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "local_cache" | "local" | "cache" => Some(Self::LocalCache),
            "real_protoweb" | "protoweb" => Some(Self::RealProtoweb),
            "archive_org" | "archive.org" | "wayback" => Some(Self::ArchiveOrg),
            "browservice" => Some(Self::Browservice),
            "raw_live" | "html_conversion" | "live_downgrade" | "live" => Some(Self::RawLive),
            _ => None,
        }
    }
}

pub fn default_pipeline_order() -> Vec<PipelineStage> {
    vec![
        PipelineStage::LocalCache,
        PipelineStage::RealProtoweb,
        PipelineStage::ArchiveOrg,
        PipelineStage::Browservice,
        PipelineStage::RawLive,
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoutingMode {
    Hybrid,
    LocalWayback,
    LocalOnly,
    #[serde(alias = "live_downgrade")]
    LiveRaw,
}

impl Default for RoutingMode {
    fn default() -> Self {
        Self::Hybrid
    }
}

impl RoutingMode {
    pub fn from_str_loose(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "hybrid" => Some(Self::Hybrid),
            "local_wayback" | "wayback" => Some(Self::LocalWayback),
            "local_only" | "local" => Some(Self::LocalOnly),
            "live_raw" | "live_downgrade" | "live" => Some(Self::LiveRaw),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DomainMode {
    Local,
    Wayback,
    Live,
    Raw,
    Map,
    Block,
}

impl DomainMode {
}

/// Backend IP with an optional explicit transport port. Serialized as a string
/// so existing IP-only configuration files remain compatible.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackendAddress { pub ip: IpAddr, pub port: Option<u16> }
impl FromStr for BackendAddress {
    type Err = &'static str;
    fn from_str(value: &str) -> std::result::Result<Self, Self::Err> {
        let value = value.trim();
        if let Ok(ip) = value.parse::<IpAddr>() { return Ok(Self { ip, port: None }); }
        if let Some(inner) = value.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
            if let Ok(ip @ IpAddr::V6(_)) = inner.parse::<IpAddr>() { return Ok(Self { ip, port: None }); }
        }
        if let Ok(addr) = value.parse::<SocketAddr>() {
            if addr.port() != 0 { return Ok(Self { ip: addr.ip(), port: Some(addr.port()) }); }
        }
        Err("expected an IP address or IP:port (use [IPv6]:port; port must be 1-65535)")
    }
}
impl std::fmt::Display for BackendAddress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.port { Some(port) => write!(f, "{}", SocketAddr::new(self.ip, port)), None => write!(f, "{}", self.ip) }
    }
}
impl Serialize for BackendAddress {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}
impl<'de> Deserialize<'de> for BackendAddress {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        value.parse().map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DomainRule {
    pub domain: String,
    pub mode: DomainMode,
    /// Optional backend IP and port; HTTP Host and TLS SNI remain the requested domain.
    #[serde(default)]
    pub upstream_ip: Option<BackendAddress>,
    /// Destination DNS hostname for domain mapping mode.
    #[serde(default)]
    pub target_domain: Option<crate::domain_map::DomainName>,
    /// Optional managed Compose project under `data/dockers`; absent values auto-match a domain folder.
    #[serde(default)]
    pub docker_site: Option<String>,
    #[serde(default = "default_era")]
    pub era: String,
    #[serde(default = "default_category")]
    pub category: String,
    #[serde(default)]
    pub title: String,
}

fn default_listen() -> String {
    "0.0.0.0:8080".to_string()
}

fn default_data_dir() -> String {
    "data".to_string()
}

fn default_startpage() -> String {
    "http://www.msn.com/".to_string()
}

pub fn default_emulated_startpages() -> Vec<String> {
    vec![
        "google".to_string(),
        "yahoo".to_string(),
        "msn".to_string(),
        "prodigy".to_string(),
        "aol".to_string(),
        "mindspring".to_string(),
        "netscape".to_string(),
        "hotmail".to_string(),
    ]
}

fn default_protoweb_proxy() -> String {
    "wayback.protoweb.org:7851".to_string()
}

fn default_protoweb_timeout() -> u64 {
    6
}

fn default_browservice_port() -> u16 {
    88
}

fn default_ppp_link_profile() -> ModemProfile { ModemProfile::V90_56k }

fn default_modem_baud_rate() -> u32 {
    115200
}

fn default_modem_latency_ms() -> u32 {
    80
}

fn default_modem_loss_percent() -> u8 {
    1
}

fn default_smtp_listen() -> String {
    "0.0.0.0:2525".to_string()
}

fn default_pop3_listen() -> String {
    "0.0.0.0:1110".to_string()
}

fn default_imap_listen() -> String {
    "0.0.0.0:1143".to_string()
}

fn default_era() -> String {
    "1998".to_string()
}

fn default_category() -> String {
    "General Directory".to_string()
}

fn default_true() -> bool {
    true
}

/// An empty city means nothing is pinned, which is the default: the weather
/// desk follows the address the request came from (see `client_geo`). Set it to
/// override every visitor with one fixed place.
fn default_weather_city() -> String {
    String::new()
}

/// Zero means no coordinates pinned.
fn default_weather_lat() -> f64 {
    0.0
}

fn default_weather_lon() -> f64 {
    0.0
}

/// Only the last resort: a node with no outbound access, or a visitor whose
/// address no lookup could place.
fn default_weather_fallback_city() -> String {
    "Zurich".to_string()
}

fn default_weather_cache_secs() -> u64 {
    600
}

fn default_geo_cache_secs() -> u64 {
    86_400
}

fn default_geo_timeout_secs() -> u64 {
    4
}

fn default_rss_refresh() -> u64 {
    15
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    #[serde(default = "default_listen")]
    pub listen: String,
    #[serde(default = "default_data_dir")]
    pub data_dir: String,
    #[serde(default)]
    pub browservice_binary: Option<String>,
    #[serde(default = "default_true")]
    pub mail_enabled: bool,
    #[serde(default = "default_smtp_listen")]
    pub smtp_listen: String,
    #[serde(default = "default_pop3_listen")]
    pub pop3_listen: String,
    #[serde(default = "default_imap_listen")]
    pub imap_listen: String,
    #[serde(default = "default_true")]
    pub try_standard_mail_ports: bool,
    #[serde(default)]
    pub admin_token: String,
    /// Legacy TOML spelling; canonicalized to dial_plan.hybrid_main_numbers on save.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modem_hybrid_main_numbers: Option<bool>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    runtime_state_migrated: bool,
    #[serde(flatten)]
    runtime: RuntimeSettings,
    #[serde(skip)]
    config_path: Option<PathBuf>,
}

// Keep callers of Config using the same field names without defining them twice.
impl std::ops::Deref for Config {
    type Target = RuntimeSettings;
    fn deref(&self) -> &Self::Target { &self.runtime }
}
impl std::ops::DerefMut for Config {
    fn deref_mut(&mut self) -> &mut Self::Target { &mut self.runtime }
}

impl Default for Config {
    fn default() -> Self {
        toml::from_str(EMBEDDED_EXAMPLE_CONFIG)
            .unwrap_or_else(|_| toml::from_str("").expect("default configuration"))
    }
}

impl Config {
    pub fn load_or_create_default(path: &Path, allow_auto_create: bool) -> Result<(Self, bool)> {
        let created = !path.exists();
        if created {
            if !allow_auto_create {
                anyhow::bail!("configuration file not found: {}", path.display());
            }
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() { std::fs::create_dir_all(parent)?; }
            }
            std::fs::write(path, EMBEDDED_EXAMPLE_CONFIG).with_context(|| {
                format!("failed writing default config to {}", path.display())
            })?;
        }
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("failed reading {}", path.display()))?;
        let mut cfg: Self = toml::from_str(&raw)
            .with_context(|| format!("failed parsing {}", path.display()))?;
        cfg.config_path = Some(std::fs::canonicalize(path)
            .with_context(|| format!("failed resolving {}", path.display()))?);
        cfg.data_dir = normalize_host_path(&cfg.data_dir);
        cfg.migrate_runtime_state()?;
        cfg.runtime = RuntimeSettings::from_config(&cfg);
        Ok((cfg, created))
    }

    pub fn data_path(&self) -> PathBuf {
        PathBuf::from(normalize_host_path(&self.data_dir))
    }

    fn migrate_runtime_state(&mut self) -> Result<()> {
        let legacy = self.data_path().join("runtime_state.json");
        if self.runtime_state_migrated || !legacy.exists() { return Ok(()); }
        let raw = std::fs::read(&legacy)
            .with_context(|| format!("failed reading legacy settings {}", legacy.display()))?;
        let old: serde_json::Value = serde_json::from_slice(&raw)
            .with_context(|| format!("failed parsing legacy settings {} (not migrated)", legacy.display()))?;
        anyhow::ensure!(old.is_object(), "legacy settings must be a JSON object: {}", legacy.display());
        // Only values actually present in the old file override TOML. In
        // particular a partial old file must not reset unrelated TOML values
        // to Serde's defaults. Arrays are replaced, not concatenated.
        let mut merged = serde_json::to_value(&self.runtime)?;
        merge_settings(&mut merged, &old);
        self.runtime = serde_json::from_value(merged)
            .with_context(|| format!("invalid legacy settings {} (not migrated)", legacy.display()))?;
        if let Some(token) = self.runtime.admin_token_override.take() { self.admin_token = token; }
        self.runtime = RuntimeSettings::from_config(self);
        // The former explicit TOML dial-plan override keeps its precedence
        // during migration, but is no longer written as a second setting.
        self.modem_hybrid_main_numbers = None;

        let path = self.config_path.as_ref().expect("loaded config path");
        let backup = backup_legacy(&legacy, &raw)?;
        save_config_settings(path, &self.runtime, &self.admin_token, true)?;
        self.runtime_state_migrated = true;
        // The marker is committed with the settings, so even if the old file
        // cannot be removed (or the process crashes here), it cannot win again.
        if let Err(e) = std::fs::remove_file(&legacy) {
            tracing::warn!(path = %legacy.display(), error = %e, "Migrated legacy settings; old file is now ignored");
        }
        tracing::info!(config = %path.display(), backup = %backup.display(), "Migrated runtime settings into configuration");
        Ok(())
    }
}

fn merge_settings(base: &mut serde_json::Value, incoming: &serde_json::Value) {
    if let (Some(base), Some(incoming)) = (base.as_object_mut(), incoming.as_object()) {
        for (key, value) in incoming {
            match base.get_mut(key) {
                Some(existing) => merge_settings(existing, value),
                None => { base.insert(key.clone(), value.clone()); }
            }
        }
    } else { *base = incoming.clone(); }
}

// Same-directory writes keep replacement atomic and never truncate the live
// config on serialization, permission or disk-full errors. Restrict newly
// written files because configuration can contain SIP and admin credentials.
fn private_new_file(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)] {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

fn backup_legacy(path: &Path, raw: &[u8]) -> Result<PathBuf> {
    use std::io::Write;
    for i in 0..1000 {
        let name = if i == 0 { "runtime_state.json.migrated".to_string() }
            else { format!("runtime_state.json.migrated.{i}") };
        let backup = path.with_file_name(name);
        match private_new_file(&backup) {
            Ok(mut file) => {
                file.write_all(raw)?;
                file.sync_all()?;
                return Ok(backup);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e).with_context(|| format!("failed backing up {}", path.display())),
        }
    }
    anyhow::bail!("could not choose backup name for {}", path.display());
}

fn atomic_config_write(path: &Path, raw: &str) -> Result<()> {
    use std::io::Write;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    for _ in 0..100 {
        let tmp = path.with_file_name(format!(".retroweb-config-{}-{}.tmp",
            std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        match private_new_file(&tmp) {
            Ok(mut file) => {
                let result = (|| -> Result<()> {
                    file.write_all(raw.as_bytes())?;
                    file.sync_all()?;
                    drop(file);
                    std::fs::rename(&tmp, path)?;
                    Ok(())
                })();
                if result.is_err() { let _ = std::fs::remove_file(&tmp); }
                return result.with_context(|| format!("failed saving {}", path.display()));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e).with_context(|| format!("failed creating temporary file for {}", path.display())),
        }
    }
    anyhow::bail!("could not choose temporary file for {}", path.display());
}

fn save_config_settings(path: &Path, settings: &RuntimeSettings, admin_token: &str, migrated: bool) -> Result<()> {
    // Edit only known hot settings in the existing document. Retain the
    // startup-only fields, unknown top-level keys, and comments/formatting of
    // unchanged entries rather than serializing a new config from scratch.
    let raw = std::fs::read_to_string(path)?;
    let mut doc: toml_edit::DocumentMut = raw.parse()?;
    let old: toml::Table = toml::from_str(&raw)?;
    let mut settings = settings.clone();
    settings.admin_token_override = None;
    let mut updated: toml::Table = toml::from_str(&toml::to_string(&settings)?)?;
    updated.insert("admin_token".into(), toml::Value::String(admin_token.into()));
    if migrated { updated.insert("runtime_state_migrated".into(), toml::Value::Boolean(true)); }
    let values: toml_edit::DocumentMut = toml::to_string_pretty(&updated)?.parse()?;
    for (key, item) in values.iter() {
        if old.get(key) == updated.get(key) { continue; }
        let mut replacement = item.clone();
        if let (Some(previous), Some(next)) = (doc.get(key).and_then(|i| i.as_value()), replacement.as_value_mut()) {
            *next.decor_mut() = previous.decor().clone();
        }
        doc[key] = replacement;
    }
    doc.remove("modem_hybrid_main_numbers");
    doc.remove("admin_token_override");
    atomic_config_write(path, &doc.to_string())
}

fn migrate_startpage_slugs(list: &mut Vec<String>) {
    for item in list.iter_mut() {
        if item.eq_ignore_ascii_case("mindscape") {
            *item = "mindspring".to_string();
        }
    }
}

/// Outbound SIP trunk credentials for one dial entry, so each number can
/// use whichever provider is cheapest for that destination.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SipTrunkSettings {
    /// The provider to send the call through: `host` or `host:port`.
    pub server: String,
    /// The account user name at that provider.
    pub username: String,
    /// The account password, in plain text in the settings file.
    pub password: String,
    /// The domain of the account; derived from the server when empty.
    pub realm: String,
    /// Empty or one: transparent PPP. Two to eight: modem-managed MLPPP.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub multilink_count: Option<u8>,
}

impl SipTrunkSettings {
    /// True when the entry names a provider to dial through.
    pub fn is_set(&self) -> bool {
        !self.server.trim().is_empty()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DialProgramRoute {
    #[serde(default)]
    pub label: String,
    /// Absent in older configurations: treat as a host program.
    #[serde(default)]
    pub route_type: String,
    #[serde(default)]
    pub dial_number: String,
    #[serde(default)]
    pub command: String,
    /// Provider credentials for `sip` routes; empty means "use the SIP line".
    #[serde(default)]
    pub sip_trunk: SipTrunkSettings,
    /// Rate and modulation tier for a SIP route. Empty and `auto` offer
    /// V.92/V.90 and the conventional ladder.
    /// Explicit rates include `v92_56k`, `v90_56k` and the V.34/lower tiers.
    /// Unrecognised names keep the global settings and are logged.
    /// See `modem_dsp::modulations::plan_for_mode`.
    #[serde(default)]
    pub modem_mode: String,
}

/// Hot-editable settings shared by the TOML configuration and the Web UI.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeSettings {
    #[serde(default = "default_startpage")]
    pub default_startpage: String,
    #[serde(default = "default_emulated_startpages")]
    pub emulated_startpages: Vec<String>,
    #[serde(default = "default_pipeline_order")]
    pub pipeline_order: Vec<PipelineStage>,
    #[serde(default = "default_protoweb_proxy")]
    pub protoweb_proxy: String,
    #[serde(default = "default_protoweb_timeout")]
    pub protoweb_timeout_secs: u64,
    /// Include ProtoWeb Comet results in unified search.
    #[serde(default = "default_true")]
    pub protoweb_search_enabled: bool,
    #[serde(default = "default_true")]
    pub browservice_enabled: bool,
    #[serde(default = "default_browservice_port")]
    pub browservice_port: u16,
    #[serde(default)]
    pub default_mode: RoutingMode,
    #[serde(default = "default_era")]
    pub default_era: String,
    /// Derive the default archive year from the requesting Windows browser.
    #[serde(default = "default_true")]
    pub auto_era: bool,
    #[serde(default)]
    pub modem_profile: ModemProfile,
    /// Play the dial recording on the server before entering data mode.
    #[serde(default = "default_true")]
    pub modem_dial_sound_enabled: bool,
    #[serde(default)]
    pub retro_services_only: bool,
    /// Limit PPP mail interception to RetroWeb providers and forward other hosts.
    #[serde(default)]
    pub ppp_external_mail_enabled: bool,
    /// Limit PPP native messenger interception to original provider domains.
    #[serde(default)]
    pub ppp_external_messenger_enabled: bool,
    #[serde(default)]
    pub virtual_modem_enabled: bool,
    #[serde(default)]
    pub modem_serial_port: String,
    #[serde(default = "default_modem_baud_rate")]
    pub modem_baud_rate: u32,
    /// Physical-link simulation for shaped PPP calls (dial 1, 3 and answer).
    #[serde(default = "default_ppp_link_profile")]
    pub modem_link_profile: ModemProfile,
    /// Legacy delay/loss settings retained for backwards-compatible configuration; ignored by PPP.
    #[serde(default = "default_true")]
    pub modem_impairments_auto: bool,
    #[serde(default = "default_modem_latency_ms")]
    pub modem_latency_ms: u32,
    #[serde(default = "default_modem_loss_percent")]
    pub modem_loss_percent: u8,
    #[serde(default)]
    pub modem_custom_dials: Vec<DialProgramRoute>,
    #[serde(default = "default_true")]
    pub https_interception_enabled: bool,
    #[serde(default = "default_true")]
    pub https_sslv3_enabled: bool,
    /// Obsolete 40-bit export SSL; on for vintage compatibility, isolated networks only.
    #[serde(default = "default_true")]
    pub https_export40_enabled: bool,
    /// Pinned weather city, for every visitor. Empty (the default) leaves the
    /// desk to `weather_from_ip`.
    #[serde(default = "default_weather_city")]
    pub weather_city: String,
    /// Pinned coordinates, which outrank `weather_city`. Zero means unset.
    #[serde(default = "default_weather_lat")]
    pub weather_lat: f64,
    #[serde(default = "default_weather_lon")]
    pub weather_lon: f64,
    /// Take the weather location from the visitor's IP address. Behind a tunnel
    /// that is the address in `CF-Connecting-IP` / `X-Forwarded-For`; for a
    /// visitor on the LAN it is this node's own public address.
    #[serde(default = "default_true")]
    pub weather_from_ip: bool,
    /// Believe those two headers. Required for cloudflared and every other
    /// reverse proxy, because the socket is the tunnel's, not the visitor's.
    /// Turn it off only on a node the internet reaches directly.
    #[serde(default = "default_true")]
    pub trust_forwarded_headers: bool,
    /// Desk shown when no address could be placed at all.
    #[serde(default = "default_weather_fallback_city")]
    pub weather_fallback_city: String,
    #[serde(default = "default_weather_cache_secs")]
    pub weather_cache_secs: u64,
    #[serde(default = "default_geo_cache_secs")]
    pub geo_cache_secs: u64,
    #[serde(default = "default_geo_timeout_secs")]
    pub geo_timeout_secs: u64,
    /// Legacy JSON migration field, never persisted to the canonical TOML.
    /// An empty string represents deliberate password removal.
    #[serde(default)]
    pub admin_token_override: Option<String>,
    #[serde(default = "default_rss_refresh")]
    pub rss_refresh_minutes: u64,
    #[serde(default = "default_rss_feeds")]
    pub rss_feeds: Vec<RssFeedSource>,
    #[serde(default)]
    pub domain_rules: Vec<DomainRule>,
    /// The inbound SIP server that answers modem calls.
    #[serde(default)]
    pub sip_server: SipServerSettings,
    /// Private, revocable per-account ATA provisioning URL capabilities.
    #[serde(default)]
    pub(crate) ata_provision_tokens: BTreeMap<String, String>,
    /// The external SIP lines: accounts on provider servers that become a
    /// real modem on the number each is attached to.
    #[serde(default)]
    pub sip_lines: Vec<SipLineSettings>,
    /// The modem DSP that turns RTP audio into modem octets.
    #[serde(default)]
    pub modem_dsp: ModemDspSettings,
    /// How the built-in dial numbers are interpreted.
    #[serde(default)]
    pub dial_plan: crate::dial_plan::DialPlan,
}

impl RuntimeSettings {
    pub fn from_config(cfg: &Config) -> Self {
        let mut settings = cfg.runtime.clone();
        migrate_startpage_slugs(&mut settings.emulated_startpages);
        if settings.pipeline_order.is_empty() { settings.pipeline_order = default_pipeline_order(); }
        settings.protoweb_timeout_secs = settings.protoweb_timeout_secs.clamp(2, 30);
        if settings.browservice_port == 0 { settings.browservice_port = 88; }
        settings.default_era = sanitize_era(&settings.default_era);
        settings.rss_refresh_minutes = settings.rss_refresh_minutes.clamp(1, 1440);
        if let Some(enabled) = cfg.modem_hybrid_main_numbers {
            settings.dial_plan.hybrid_main_numbers = enabled;
        }
        settings.admin_token_override = None;
        settings
    }

    pub fn is_startpage_enabled(&self, slug: &str) -> bool {
        self.emulated_startpages
            .iter()
            .any(|s| s.eq_ignore_ascii_case(slug))
    }

    pub fn find_rule(&self, host: &str) -> Option<&DomainRule> {
        let h = host.trim().to_ascii_lowercase();
        let h_bare = h.strip_prefix("www.").unwrap_or(&h);
        self.domain_rules.iter().find(|r| {
            let rd = r.domain.trim().to_ascii_lowercase();
            let rd_bare = rd.strip_prefix("www.").unwrap_or(&rd);
            rd == h || rd_bare == h_bare || h.ends_with(&format!(".{rd_bare}"))
        })
    }
}

pub fn sanitize_era(raw: &str) -> String {
    let digits: String = raw
        .chars()
        .filter(|c| c.is_ascii_digit())
        .take(14)
        .collect();
    if digits.len() >= 4 {
        digits
    } else {
        "1998".to_string()
    }
}

#[derive(Debug, Default)]
pub struct StatsCounters {
    pub total_requests: AtomicU64,
    pub forward_proxy_requests: AtomicU64,
    pub web_portal_requests: AtomicU64,
    pub startpage_hits: AtomicU64,
    pub webmail_hits: AtomicU64,
    pub messenger_hits: AtomicU64,
    pub dynamic_site_hits: AtomicU64,
    pub local_hits: AtomicU64,
    pub protoweb_hits: AtomicU64,
    pub wayback_cache_hits: AtomicU64,
    pub wayback_fetches: AtomicU64,
    pub browservice_hits: AtomicU64,
    pub live_passthroughs: AtomicU64,
    pub docker_site_hits: AtomicU64,
    pub bytes_served: AtomicU64,
}

#[derive(Debug, Clone, Serialize)]
pub struct RequestLogEntry {
    pub id: u64,
    pub ts_unix: u64,
    pub client: String,
    pub via: String,
    pub method: String,
    pub url: String,
    pub source: String,
    pub status: u16,
    pub bytes: usize,
    pub modem: String,
}

pub struct AppState {
    pub listen_addr: String,
    pub data_dir: PathBuf,
    pub admin_token: std::sync::Mutex<String>,
    pub http_client: reqwest::Client,
    pub(crate) wayback_client: reqwest::Client,
    pub(crate) protoweb_sessions: crate::protoweb_sessions::Sessions,
    pub(crate) document_sources: crate::protoweb_sessions::DocumentSources,
    pub(crate) noproto_index: crate::noproto_index::NoProtoIndex,
    pub(crate) search_index: Arc<crate::search_index::SearchIndex>,
    pub(crate) cache_writes: crate::cache_writes::CacheWrites,
    pub(crate) status_details: crate::status_details::StatusDetails,
    pub mail_store: Arc<MailStore>,
    pub bots: Arc<crate::bots::BotService>,
    pub messenger: crate::messenger::MessengerService,
    pub browservice: Arc<BrowserviceEngine>,
    pub dynamic_sites: Arc<DynamicSiteRegistry>,
    pub(crate) local_sites: crate::local_sites::LocalSiteRegistry,
    pub docker_sites: Arc<DockerSiteManager>,
    pub settings: RwLock<RuntimeSettings>,
    config_path: Option<PathBuf>,
    config_write_lock: tokio::sync::Mutex<()>,
    pub stats: StatsCounters,
    pub recent_logs: RwLock<VecDeque<RequestLogEntry>>,
    pub counters: RwLock<BTreeMap<String, u64>>,
    pub rss_articles: RwLock<Vec<NewsArticle>>,
    pub news_image_cache: RwLock<std::collections::HashMap<String, Vec<u8>>>,
    pub rss_feed_status: RwLock<Vec<FeedStatus>>,
    pub rss_last_refresh: RwLock<Option<std::time::Instant>>,
    pub full_article_cache: RwLock<HashMap<String, Vec<String>>>,
    /// One forecast per place, keyed `city:<name>` or `geo:<lat>,<lon>`, so two
    /// visitors in different cities are not shown each other's weather desk.
    pub weather_cache: RwLock<HashMap<String, (std::time::Instant, WeatherSnapshot)>>,
    /// Address -> place, with the failures cached too: a visitor whose lookup
    /// failed must not pay for it again on every page.
    pub geo_cache: RwLock<HashMap<String, (std::time::Instant, Option<crate::client_geo::GeoPoint>)>>,
    /// Where this node is, for the visitors who arrive from the LAN.
    pub egress_cache: RwLock<Option<(std::time::Instant, Option<std::net::IpAddr>)>>,
    egress_read: Arc<std::sync::Mutex<Option<tokio::sync::watch::Receiver<Option<serial_nat::egress::EgressPolicy>>>>>,
    pub mitm_authority: Arc<MitmAuthority>,
    /// The live SIP state; written by the SIP manager threads.
    pub sip_status: Arc<std::sync::Mutex<SipStatus>>,
    pub(crate) serial_incoming: Arc<crate::modem_inbound::Registry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WeatherSnapshot {
    pub location: String,
    pub temp_c: String,
    pub condition: String,
    pub wind_kmh: String,
    pub forecast: Vec<(String, String, String, String)>,
}

impl AppState {
    pub fn new(cfg: &Config, http_client: reqwest::Client) -> Result<Arc<Self>> {
        let data_dir = cfg.data_path();
        std::fs::create_dir_all(data_dir.join("sites"))?;
        std::fs::create_dir_all(data_dir.join("dynamic_sites"))?;
        std::fs::create_dir_all(data_dir.join("messenger-updates"))?;
        tracing::info!(
            data_root = %data_dir.display(),
            board = %data_dir.join("bbs").display(),
            doors = %data_dir.join("bbs-doors").display(),
            "Initializing BBS directories"
        );
        crate::bbs::seed_bbs_files(&data_dir)?;
        std::fs::create_dir_all(data_dir.join("ftp").join("ftp.retroweb.org").join("pub"))?;
        std::fs::create_dir_all(data_dir.join("cache").join("wayback"))?;
        let mitm_authority = Arc::new(MitmAuthority::load_or_create(&data_dir)?);

        let settings = RuntimeSettings::from_config(cfg);
        let admin_token_seed = cfg.admin_token.clone();

        let counters_file = data_dir.join("counters.json");
        let counters = if counters_file.exists() {
            std::fs::read_to_string(&counters_file)
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default()
        } else {
            BTreeMap::new()
        };

        let rss_cache_file = data_dir.join("cache").join("rss_articles.json");
        let cached_articles: Vec<NewsArticle> = if rss_cache_file.exists() {
            std::fs::read_to_string(&rss_cache_file)
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        let bots = crate::bots::BotService::new(&data_dir)?;
        let mail_store = MailStore::new_with_bots(&data_dir, Some(bots.clone()))?;
        let browservice = Arc::new(BrowserviceEngine::new(&data_dir, http_client.clone()));
        let dynamic_sites = Arc::new(DynamicSiteRegistry::new(&data_dir));
        let docker_sites = Arc::new(DockerSiteManager::new(&data_dir)?);

        let wayback_client = crate::ape_net::http_client_builder()
            .timeout(std::time::Duration::from_secs(20))
            .connect_timeout(std::time::Duration::from_secs(8))
            .redirect(reqwest::redirect::Policy::none()).build()?;
        Ok(Arc::new(Self {
            wayback_client,
            protoweb_sessions: crate::protoweb_sessions::Sessions::default(),
            document_sources: crate::protoweb_sessions::DocumentSources::default(),
            noproto_index: crate::noproto_index::NoProtoIndex::default(),
            search_index: Arc::new(crate::search_index::SearchIndex::new(&data_dir)),
            cache_writes: Default::default(),
            status_details: crate::status_details::StatusDetails::default(),
            listen_addr: cfg.listen.clone(),
            data_dir: data_dir.clone(),
            admin_token: std::sync::Mutex::new(admin_token_seed),
            http_client,
            mail_store,
            messenger: crate::messenger::MessengerService::with_bots(bots.clone(), &data_dir),
            bots,
            browservice,
            dynamic_sites,
            local_sites: crate::local_sites::LocalSiteRegistry::new(&data_dir),
            docker_sites,
            settings: RwLock::new(settings),
            config_path: cfg.config_path.clone(),
            config_write_lock: Default::default(),
            stats: StatsCounters::default(),
            recent_logs: RwLock::new(VecDeque::with_capacity(150)),
            counters: RwLock::new(counters),
            rss_articles: RwLock::new(cached_articles),
            news_image_cache: RwLock::new(std::collections::HashMap::new()),
            rss_feed_status: RwLock::new(Vec::new()),
            rss_last_refresh: RwLock::new(None),
            full_article_cache: RwLock::new(HashMap::new()),
            weather_cache: RwLock::new(HashMap::new()),
            geo_cache: RwLock::new(HashMap::new()),
            egress_cache: RwLock::new(None),
            egress_read: Default::default(),
            mitm_authority,
            sip_status: Arc::new(std::sync::Mutex::new(SipStatus::default())),
            serial_incoming: Default::default(),
        }))
    }

    /// Share a concurrent policy-file read among all live requests. No stale
    /// Direct result is cached between reads, and a stuck OS operation can
    /// never spawn a new wave of blocking jobs. Trusted local/retro routing
    /// does not call this method at all.
    pub(crate) async fn load_egress_policy(&self, retro_only: bool) -> serial_nat::egress::EgressPolicy {
        use serial_nat::egress::EgressPolicy;
        if retro_only { return EgressPolicy::RetroOnly; }
        let mut receiver = {
            let mut active = self.egress_read.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(active) = active.as_ref() { active.clone() } else {
                let (tx, rx) = tokio::sync::watch::channel(None);
                *active = Some(rx.clone());
                let (dir, active) = (self.data_dir.clone(), self.egress_read.clone());
                tokio::spawn(async move {
                    let result = tokio::task::spawn_blocking(move || EgressPolicy::load(&dir, false))
                        .await.unwrap_or(EgressPolicy::RetroOnly);
                    // Clear the in-flight slot before notifying old waiters;
                    // a later request must start a fresh read.
                    *active.lock().unwrap_or_else(|e| e.into_inner()) = None;
                    let _ = tx.send(Some(result));
                });
                rx
            }
        };
        let policy = tokio::time::timeout(std::time::Duration::from_millis(500), async {
            loop {
                if let Some(policy) = receiver.borrow_and_update().clone() { return policy; }
                if receiver.changed().await.is_err() { return EgressPolicy::RetroOnly; }
            }
        }).await.unwrap_or(EgressPolicy::RetroOnly);
        if self.settings.read().await.retro_services_only { EgressPolicy::RetroOnly } else { policy }
    }

    /// The admin password in force right now. Locked, because the settings
    /// panel can change it while the gateway runs; empty means none is set.
    pub(crate) fn admin_password(&self) -> String {
        self.admin_token
            .lock()
            .map(|token| token.clone())
            .unwrap_or_default()
    }

    pub(crate) fn set_admin_password(&self, token: &str) {
        if let Ok(mut current) = self.admin_token.lock() {
            *current = token.to_string();
        }
    }

    pub async fn persist_settings(&self) -> Result<()> {
        // Serialize saves and take the snapshot after acquiring the lock:
        // concurrent Web UI requests cannot publish stale snapshots out of order.
        let _writer = self.config_write_lock.lock().await;
        let snap = self.settings.read().await.clone();
        let token = self.admin_password();
        let path = self.config_path.clone().context("no configuration file selected")?;
        tokio::task::spawn_blocking(move || save_config_settings(&path, &snap, &token, false)).await??;
        Ok(())
    }

    /// Create/reuse or revoke a private ATA URL only for a saved SIP account.
    /// Keep it out of the SIP service key so issuing a URL cannot drop calls.
    pub(crate) async fn update_ata_provision_token(&self, username: &str, action: &str) -> Result<Option<String>> {
        let _writer = self.config_write_lock.lock().await;
        let mut current = self.settings.write().await;
        let matches = current.sip_server.accounts.iter().filter(|a| a.username.trim() == username).count();
        anyhow::ensure!(!username.is_empty() && matches == 1, "Select a unique saved SIP adapter account first");
        let mut next = current.clone();
        let result = match action {
            "revoke" => { next.ata_provision_tokens.remove(username); None }
            "get" => {
                if let Some(token) = next.ata_provision_tokens.get(username) { return Ok(Some(token.clone())); }
                let token = crate::ata_provision::new_token()?;
                next.ata_provision_tokens.insert(username.into(), token.clone()); Some(token)
            }
            "rotate" => {
                let token = crate::ata_provision::new_token()?;
                next.ata_provision_tokens.insert(username.into(), token.clone()); Some(token)
            }
            _ => anyhow::bail!("Invalid ATA provisioning action"),
        };
        let path = self.config_path.clone().context("no configuration file selected")?;
        let admin = self.admin_password();
        let snapshot = next.clone();
        tokio::task::spawn_blocking(move || save_config_settings(&path, &snapshot, &admin, false)).await??;
        current.ata_provision_tokens = next.ata_provision_tokens;
        Ok(result)
    }

    pub async fn bump_hit_counter(&self, key: &str) -> u64 {
        let clean: String = key
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-' || *c == '_')
            .take(64)
            .collect();
        let key = if clean.is_empty() {
            "retroweb.org".to_string()
        } else {
            clean
        };
        let mut map = self.counters.write().await;
        let entry = map.entry(key).or_insert(1998);
        *entry += 1;
        let val = *entry;
        let snapshot = map.clone();
        drop(map);
        let path = self.data_dir.join("counters.json");
        if let Ok(json) = serde_json::to_string(&snapshot) {
            let _ = tokio::fs::write(path, json).await;
        }
        val
    }

    pub async fn push_log(
        &self,
        client: String,
        via: &str,
        method: &str,
        url: String,
        source: &str,
        status: u16,
        bytes: usize,
        modem: ModemProfile,
    ) {
        let id = self.stats.total_requests.fetch_add(1, Ordering::Relaxed) + 1;
        self.stats
            .bytes_served
            .fetch_add(bytes as u64, Ordering::Relaxed);
        let ts_unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let mut logs = self.recent_logs.write().await;
        if logs.len() >= 120 {
            logs.pop_back();
        }
        logs.push_front(RequestLogEntry {
            id,
            ts_unix,
            client,
            via: via.to_string(),
            method: method.to_string(),
            url: if url.contains(crate::ata_provision::PROFILE_PREFIX) {
                "/_ata/provision/[redacted].xml".into()
            } else { url },
            source: source.to_string(),
            status,
            bytes,
            modem: modem.label().to_string(),
        });
    }
}

#[cfg(test)]
mod modem_settings_tests {
    use super::RuntimeSettings;

    #[test]
    fn old_runtime_state_gets_safe_modem_defaults() {
        let settings: RuntimeSettings = serde_json::from_str("{}").unwrap();
        assert!(!settings.virtual_modem_enabled);
        assert!(settings.modem_dial_sound_enabled);
        assert!(settings.modem_serial_port.is_empty());
        assert_eq!(settings.modem_baud_rate, 115_200);
        assert_eq!(settings.modem_latency_ms, 80);
        assert_eq!(settings.modem_loss_percent, 1);
        assert!(settings.modem_custom_dials.is_empty());
    }

    #[test]
    fn a_phone_number_without_a_mode_defaults_to_auto() {
        // Entries written before the modem-mode dropdown existed carry no
        // modem_mode; they must still parse and use Automatic.
        let routes: Vec<super::DialProgramRoute> = serde_json::from_str(
            r#"[{"label":"Loopback","route_type":"sip","dial_number":"127127","command":"127127"}]"#,
        )
        .unwrap();
        assert_eq!(routes.len(), 1);
        assert_eq!(routes[0].modem_mode, "");
        assert_eq!(crate::modem_dsp::modulations::plan_for_mode(&routes[0].modem_mode),
            crate::modem_dsp::modulations::plan_for_mode("auto"));
        // A saved mode round-trips.
        let routes: Vec<super::DialProgramRoute> = serde_json::from_str(
            r#"[{"route_type":"sip","dial_number":"127127","command":"127127","modem_mode":"voip33"}]"#,
        )
        .unwrap();
        assert_eq!(routes[0].modem_mode, "voip33");
        // An unknown legacy name still leaves global settings alone.
        assert!(crate::modem_dsp::modulations::plan_for_mode("voip33").is_none());
        assert!(crate::modem_dsp::modulations::plan_for_mode("v34_19200").is_some());
    }

    #[test]
    fn dial_sound_defaults_on_and_honors_config_and_persisted_off() {
        use super::Config;
        assert!(Config::default().modem_dial_sound_enabled);
        let cfg: Config = toml::from_str("modem_dial_sound_enabled = false").unwrap();
        assert!(!RuntimeSettings::from_config(&cfg).modem_dial_sound_enabled);
        let saved: RuntimeSettings = serde_json::from_str(r#"{"modem_dial_sound_enabled":false}"#).unwrap();
        assert!(!saved.modem_dial_sound_enabled);
    }

    #[test]
    fn export_40_defaults_on_for_fresh_and_older_settings_but_keeps_explicit_off() {
        use super::Config;
        assert!(Config::default().https_export40_enabled);
        let old: RuntimeSettings = serde_json::from_str("{}").unwrap();
        assert!(old.https_export40_enabled);
        let disabled: RuntimeSettings = serde_json::from_str(r#"{"https_export40_enabled":false}"#).unwrap();
        assert!(!disabled.https_export40_enabled);
        let old_config: Config = toml::from_str("").unwrap();
        assert!(old_config.https_export40_enabled);
    }

    #[test]
    fn legacy_state_migrates_once_to_the_selected_toml_and_preserves_settings() {
        use super::{Config, save_config_settings};
        let root = std::env::temp_dir().join(format!("retroweb-config-migration-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let data = root.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let path = root.join("custom-settings.toml");
        let original = format!("# user comment\ndata_dir = {:?}\nlisten = \"127.0.0.1:8081\"\nmail_enabled = false\nadmin_token = \"toml-token\"\nmodem_hybrid_main_numbers = false\nmodem_dial_sound_enabled = false\nprotoweb_search_enabled = false\nunknown_setting = \"keep me\"\n", data.to_string_lossy());
        std::fs::write(&path, &original).unwrap();
        let legacy = data.join("runtime_state.json");
        let old = r#"{"modem_dial_sound_enabled":true,"default_era":"2001","admin_token_override":"","dial_plan":{"hybrid_main_numbers":true,"serial_fallback":"42"},"modem_custom_dials":[{"dial_number":"55501","command":"cat","sip_trunk":{"server":"example.test","password":"test-secret"}}]}"#;
        std::fs::write(&legacy, old).unwrap();
        let (cfg, _) = Config::load_or_create_default(&path, false).unwrap();
        assert!(cfg.modem_dial_sound_enabled); // explicit legacy setting wins
        assert!(!cfg.protoweb_search_enabled); // missing in legacy: retain TOML
        assert_eq!(cfg.default_era, "2001");
        assert!(!cfg.dial_plan.hybrid_main_numbers); // preserve former explicit override
        assert_eq!(cfg.dial_plan.serial_fallback, "42");
        assert_eq!(cfg.admin_token, ""); // explicit password removal
        assert_eq!(cfg.modem_custom_dials[0].sip_trunk.password, "test-secret");
        assert!(!legacy.exists());
        assert_eq!(std::fs::read_to_string(data.join("runtime_state.json.migrated")).unwrap(), old);
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains("# user comment"));
        assert!(saved.contains("unknown_setting = \"keep me\""));
        assert!(!saved.contains("modem_hybrid_main_numbers"));
        assert!(!saved.contains("admin_token_override"));
        let mut settings = RuntimeSettings::from_config(&cfg);
        settings.modem_dial_sound_enabled = false;
        settings.dial_plan.hybrid_main_numbers = true;
        save_config_settings(&path, &settings, "new-admin", false).unwrap();
        // A leftover stale JSON cannot override the canonical file again.
        std::fs::write(&legacy, old).unwrap();
        let (reloaded, _) = Config::load_or_create_default(&path, false).unwrap();
        assert!(!reloaded.modem_dial_sound_enabled);
        assert!(reloaded.dial_plan.hybrid_main_numbers);
        assert_eq!(reloaded.admin_token, "new-admin");
        assert_eq!(reloaded.listen, "127.0.0.1:8081");
        assert!(!reloaded.mail_enabled);
        assert_eq!(reloaded.modem_custom_dials[0].sip_trunk.password, "test-secret");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn malformed_legacy_state_is_not_destroyed_or_silently_discarded() {
        use super::Config;
        let root = std::env::temp_dir().join(format!("retroweb-config-bad-migration-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("settings.toml");
        let original = format!("data_dir = {:?}\n", root.to_string_lossy());
        std::fs::write(&path, &original).unwrap();
        let legacy = root.join("runtime_state.json");
        std::fs::write(&legacy, "{broken").unwrap();
        assert!(Config::load_or_create_default(&path, false).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        assert_eq!(std::fs::read_to_string(&legacy).unwrap(), "{broken");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn domain_rules_accept_backend_ip_and_default_it_for_older_settings() {
        use super::{BackendAddress, DomainRule};

        let rule: DomainRule = serde_json::from_str(
            r#"{"domain":"dialupfans.net","mode":"live","upstream_ip":"10.0.0.4","title":"Dialup Fans"}"#,
        )
        .unwrap();
        assert_eq!(
            rule.upstream_ip,
            Some("10.0.0.4".parse::<BackendAddress>().unwrap())
        );
        for value in ["10.0.0.4:8080", "[::1]:8443", "::1", "[::1]"] {
            let address = value.parse::<BackendAddress>().unwrap();
            let encoded = serde_json::to_string(&address).unwrap();
            assert_eq!(serde_json::from_str::<BackendAddress>(&encoded).unwrap(), address);
        }
        for invalid in ["10.0.0.4:0", "10.0.0.4:65536", "example.com:8080", "[::1]:bad"] {
            assert!(invalid.parse::<BackendAddress>().is_err(), "{invalid}");
        }
        let docker_rule: DomainRule = serde_json::from_str(
            r#"{"domain":"legacy.test","mode":"live","docker_site":"legacy-stack"}"#,
        )
        .unwrap();
        assert_eq!(docker_rule.docker_site.as_deref(), Some("legacy-stack"));

        let older_rule: DomainRule = serde_json::from_str(
            r#"{"domain":"old.example","mode":"wayback","title":"Old Example"}"#,
        )
        .unwrap();
        assert_eq!(older_rule.upstream_ip, None);
    }

    #[test]
    fn default_live_route_tries_browservice_before_raw_fallback() {
        use super::{default_pipeline_order, PipelineStage};

        let order = default_pipeline_order();
        let browser = order
            .iter()
            .position(|stage| *stage == PipelineStage::Browservice)
            .unwrap();
        let raw = order
            .iter()
            .position(|stage| *stage == PipelineStage::RawLive)
            .unwrap();
        assert!(browser < raw);
    }

    #[test]
    fn old_html_conversion_pipeline_names_mean_raw_live_not_conversion() {
        use super::PipelineStage;

        assert_eq!(
            PipelineStage::from_str_loose("html_conversion"),
            Some(PipelineStage::RawLive)
        );
        assert_eq!(
            PipelineStage::from_str_loose("raw_live"),
            Some(PipelineStage::RawLive)
        );
    }
}


/// The live state of the SIP services, for the status display.
#[derive(Debug, Default, Clone, Serialize)]
pub struct SipStatus {
    pub server: SipServerStatus,
    pub lines: Vec<SipLineStatus>,
}

/// The live state of the inbound SIP server.
#[derive(Debug, Default, Clone, Serialize)]
pub struct SipServerStatus {
    /// The server is enabled in the settings.
    pub enabled: bool,
    /// The signalling loop is running.
    pub running: bool,
    /// The bound signalling address, when running.
    pub listening: String,
    /// The addresses of record that registered.
    pub registered: Vec<String>,
    /// Calls currently on the line.
    pub calls: usize,
    /// The last error, when the server could not start.
    pub detail: String,
}

/// The live state of one external SIP line.
#[derive(Debug, Default, Clone, Serialize)]
pub struct SipLineStatus {
    pub label: String,
    pub attached_number: String,
    pub running: bool,
    pub registered: bool,
    /// `registered`, `unregistered`, `disabled`, or the failure reason.
    pub detail: String,
}

/// The settings of the inbound SIP server.
///
/// The server answers calls the way a modem server does: the call is
/// offered, the modem answers it, and the tones are exchanged over RTP.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SipServerSettings {
    /// Answer inbound SIP calls. Off until the operator turns it on.
    #[serde(default)]
    pub enabled: bool,
    /// The UDP port the server listens on.
    #[serde(default = "default_sip_port")]
    pub port: u16,
    /// The address the server binds to.
    #[serde(default = "default_sip_bind")]
    pub bind_address: String,
    /// The address the SDP offers to the far end.
    #[serde(default)]
    pub advertise_address: String,
    /// The SIP realm.
    #[serde(default = "default_sip_realm")]
    pub realm: String,
    /// The first RTP port of the media range.
    #[serde(default = "default_rtp_port_start")]
    pub rtp_port_start: u16,
    /// The last RTP port of the media range.
    #[serde(default = "default_rtp_port_end")]
    pub rtp_port_end: u16,
    /// Learn the caller's validated RTP source for NAT traversal.
    #[serde(default = "default_sip_nat_traversal")]
    pub nat_traversal: bool,
    /// Accept SIP over TCP as well as UDP.
    #[serde(default)]
    pub enable_tcp: bool,
    /// How long the server rings before it gives up.
    #[serde(default = "default_ring_timeout")]
    pub ring_timeout_seconds: u64,
    /// The user names the server accepts, with their passwords.
    #[serde(default)]
    pub accounts: Vec<SipAccount>,
}

impl Default for SipServerSettings {
    fn default() -> Self {
        SipServerSettings {
            enabled: false,
            port: default_sip_port(),
            bind_address: default_sip_bind(),
            advertise_address: String::new(),
            realm: default_sip_realm(),
            rtp_port_start: default_rtp_port_start(),
            rtp_port_end: default_rtp_port_end(),
            nat_traversal: default_sip_nat_traversal(),
            enable_tcp: false,
            ring_timeout_seconds: default_ring_timeout(),
            accounts: Vec::new(),
        }
    }
}

fn default_sip_nat_traversal() -> bool { true }

impl SipServerSettings {
}

/// A user the SIP server accepts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SipAccount {
    /// The user name.
    pub username: String,
    /// The password, in plain text in the settings file.
    #[serde(default)]
    pub password: String,
    /// The realm the account belongs to.
    #[serde(default)]
    pub realm: String,
}

/// One external SIP line: an account on a SIP provider's server.
///
/// RetroWeb registers the account and answers its calls with the modem, so
/// the attached internal number becomes a real modem on that account: a
/// caller who dials the account's phone number reaches exactly the service
/// the number stands for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SipLineSettings {
    /// A name for the line, shown in the settings page.
    #[serde(default)]
    pub label: String,
    /// Register with the provider and answer calls.
    #[serde(default)]
    pub enabled: bool,
    /// The provider's SIP server: `host` or `host:port`.
    #[serde(default)]
    pub server: String,
    /// The user the line registers as.
    #[serde(default)]
    pub username: String,
    /// The password of that user, in plain text in the settings file.
    #[serde(default)]
    pub password: String,
    /// The domain of the registration; derived from the server when empty.
    #[serde(default)]
    pub realm: String,
    /// Send REGISTER at all. Off means the provider (or its operator) routes
    /// calls to the line's address without a registration.
    #[serde(default = "default_true")]
    pub register: bool,
    /// How long a registration lasts.
    #[serde(default = "default_registration_seconds")]
    pub registration_seconds: u64,
    /// How often the line registers again.
    #[serde(default = "default_registration_seconds")]
    pub refresh_seconds: u64,
    /// Method used to maintain the external SIP signalling path.
    #[serde(default)]
    pub keepalive_method: SipKeepaliveMethod,
    /// SIP keep-alive interval in seconds; zero disables it.
    #[serde(default = "default_sip_keepalive_seconds")]
    pub keepalive_seconds: u64,
    /// The public address advertised in `Contact` and SDP; discovered from
    /// the signalling socket when empty.
    #[serde(default)]
    pub advertise_address: String,
    /// The internal number or serial port whose modem answers calls on this line.
    #[serde(default)]
    pub attached_number: String,
}

impl Default for SipLineSettings {
    fn default() -> Self {
        SipLineSettings {
            label: String::new(),
            enabled: false,
            server: String::new(),
            username: String::new(),
            password: String::new(),
            realm: String::new(),
            register: true,
            registration_seconds: default_registration_seconds(),
            refresh_seconds: default_registration_seconds(),
            keepalive_method: SipKeepaliveMethod::default(),
            keepalive_seconds: default_sip_keepalive_seconds(),
            advertise_address: String::new(),
            attached_number: String::new(),
        }
    }
}

/// The settings of the modem DSP.
///
/// The DSP runs in its own process, because `libv90modem` is GPL licensed
/// and RetroWeb is not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModemDspSettings {
    /// Use the modem DSP at all.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// The path of the DSP program. When it is empty the embedded sidecar is
    /// used.
    #[serde(default)]
    pub program: String,
    /// Use A-law instead of mu-law.
    #[serde(default)]
    pub alaw: bool,
    /// The transmit level, in the library's 16-bit units.
    ///
    /// Zero keeps the library default, which is 3000, about -20 dBFS. That is
    /// the level a carrier and an analog line terminal carry without the
    /// G.711 companding clipping the training bursts.
    #[serde(default = "default_tx_level")]
    pub tx_level: i32,
    /// The fastest downstream rate the modem offers; 0 for no ceiling.
    #[serde(default = "default_max_down_bps")]
    pub max_down_bps: i32,
    /// The fastest upstream rate the modem offers; 0 for no ceiling.
    #[serde(default = "default_max_up_bps")]
    pub max_up_bps: i32,
    /// The modulations the modem may use.
    #[serde(default = "default_modulations")]
    pub modulations: u32,
    /// The receive gain, in per mille; 1000 is unity.
    ///
    /// A carrier that applies gain or AGC can push the received tones past
    /// full scale, and a clipped training burst shows up as `NO CARRIER`.
    #[serde(default = "default_rx_gain")]
    pub rx_gain_permille: u16,
    /// Separate receive gain for outbound calls offering PCM, in per mille.
    /// 1000 is unity (0 dB), preserving the received signal amplitude.
    /// This does not alter inbound calls or explicitly conventional dials.
    #[serde(default = "default_pcm_rx_gain")]
    pub pcm_rx_gain_permille: u16,
}

impl Default for ModemDspSettings {
    fn default() -> Self {
        ModemDspSettings {
            enabled: true,
            program: String::new(),
            alaw: false,
            tx_level: default_tx_level(),
            max_down_bps: default_max_down_bps(),
            max_up_bps: default_max_up_bps(),
            modulations: default_modulations(),
            rx_gain_permille: default_rx_gain(),
            pcm_rx_gain_permille: default_pcm_rx_gain(),
        }
    }
}

fn default_sip_port() -> u16 {
    5060
}

fn default_sip_bind() -> String {
    "0.0.0.0:5060".to_string()
}

fn default_sip_realm() -> String {
    "retroweb".to_string()
}

fn default_rtp_port_start() -> u16 {
    10000
}

fn default_rtp_port_end() -> u16 {
    10100
}

fn default_ring_timeout() -> u64 {
    30
}

fn default_registration_seconds() -> u64 {
    300
}

/// Keep-alive strategy for an external SIP line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SipKeepaliveMethod {
    #[default]
    Register,
    Options,
    Disabled,
}

fn default_sip_keepalive_seconds() -> u64 {
    60
}

fn default_tx_level() -> i32 {
    0
}

fn default_max_down_bps() -> i32 {
    33600
}

fn default_max_up_bps() -> i32 {
    33600
}

fn default_pcm_rx_gain() -> u16 {
    1000
}

fn default_rx_gain() -> u16 {
    1000
}

/// The modulations the modem may use.
///
/// Every mode the library offers: some are only reachable when their
/// companion mode is present (V.32terbo needs V.32bis, V.92 needs V.90,
/// x2 and K56flex need V.34, Bell 212A needs V.22), so a curated subset
/// must include the companions or the library rejects the whole
/// combination with `V90M_ENOTSUP`. The full set satisfies every rule.
fn default_modulations() -> u32 {
    // The safe set, not ALL: a fresh install must not offer a PCM modulation it
    // cannot carry, and an operator who wants V.90 or V.92 everywhere can still
    // enable PCM in SIP settings. Outbound Automatic has its own full ladder.
    crate::modem_dsp::modulations::SAFE
}
