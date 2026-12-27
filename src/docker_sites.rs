//! Managed Docker Compose sites rooted under `data/dockers`.
//!
//! Compose projects are trusted administrator input. RetroWeb confines discovery and generated
//! overrides to the configured data directory, but a Compose file can still request powerful
//! Docker privileges; only administrators should be able to write these folders.

use std::collections::HashMap;
use std::net::TcpListener as StdTcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::process::Command;
use tokio::sync::{Mutex, OnceCell};
use tokio::time::{Instant, MissedTickBehavior};

const IDLE_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const REAPER_INTERVAL: Duration = Duration::from_secs(15);
const PORT_READY_TIMEOUT: Duration = Duration::from_secs(120);
const COMPOSE_MIN_VERSION: (u32, u32, u32) = (2, 24, 4);
const EXAMPLE_DIR: &str = "_example-php54";

const TEMPLATE_FILES: &[(&str, &str)] = &[
    (
        "README.txt",
        include_str!("../docker_templates/php54/README.txt"),
    ),
    (
        "compose.yaml",
        include_str!("../docker_templates/php54/compose.yaml"),
    ),
    (
        "Dockerfile",
        include_str!("../docker_templates/php54/Dockerfile"),
    ),
    (
        "retroweb.toml",
        include_str!("../docker_templates/php54/retroweb.toml"),
    ),
    (
        "site/index.php",
        include_str!("../docker_templates/php54/site/index.php"),
    ),
    (
        "data/README.txt",
        include_str!("../docker_templates/php54/data/README.txt"),
    ),
];

#[derive(Debug, Clone, Serialize)]
pub struct DockerSiteInfo {
    pub id: String,
    pub compose_file: String,
    pub service: String,
    pub container_port: u16,
    pub running: bool,
    pub host_port: Option<u16>,
}

#[derive(Debug, Clone)]
struct SiteSpec {
    id: String,
    dir: PathBuf,
    compose_file: PathBuf,
    service: String,
    container_port: u16,
}

#[derive(Debug, Clone)]
struct RunningSite {
    spec: SiteSpec,
    project_name: String,
    override_file: PathBuf,
    host_port: u16,
    last_activity: Instant,
}

#[derive(Debug, serde::Deserialize)]
#[serde(default)]
struct SiteManifest {
    service: String,
    container_port: u16,
}

impl Default for SiteManifest {
    fn default() -> Self {
        Self {
            service: "web".to_string(),
            container_port: 80,
        }
    }
}

pub struct DockerSiteManager {
    #[cfg(test)]
    root: PathBuf,
    specs: Arc<std::sync::RwLock<Vec<SiteSpec>>>,
    runtime_dir: PathBuf,
    active: Mutex<HashMap<String, RunningSite>>,
    site_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    docker_cli: OnceCell<PathBuf>,
    http_client: reqwest::Client,
}

impl DockerSiteManager {
    pub fn new(data_dir: &Path) -> Result<Self> {
        let root = data_dir.join("dockers");
        std::fs::create_dir_all(&root)
            .with_context(|| format!("creating Docker sites directory {}", root.display()))?;
        // Compose is launched with each site's directory as current_dir. Keep the manager
        // paths absolute so its generated override file is not re-resolved beneath that site.
        let root = root
            .canonicalize()
            .with_context(|| format!("resolving Docker sites directory {}", root.display()))?;
        let runtime_dir = root.join(".retroweb-runtime");
        std::fs::create_dir_all(&runtime_dir).with_context(|| {
            format!(
                "creating Docker runtime directory {}",
                runtime_dir.display()
            )
        })?;
        let runtime_dir = runtime_dir.canonicalize().with_context(|| {
            format!(
                "resolving Docker runtime directory {}",
                runtime_dir.display()
            )
        })?;
        seed_example(&root)?;
        // A directory scan used to run synchronously on every proxied asset,
        // even requests to the built-in MSN portal. Refresh off the executor.
        let specs = Arc::new(std::sync::RwLock::new(Self::scan_specs(&root).unwrap_or_default()));
        let weak = Arc::downgrade(&specs);
        let scan_root = root.clone();
        let _ = std::thread::Builder::new().name("docker-discovery".into()).spawn(move || {
            loop {
                std::thread::sleep(Duration::from_secs(2));
                let Some(specs) = weak.upgrade() else { break; };
                if let Some(fresh) = Self::scan_specs(&scan_root) {
                    *specs.write().unwrap_or_else(|e| e.into_inner()) = fresh;
                }
            }
        });
        Ok(Self {
            #[cfg(test)]
            root,
            specs,
            runtime_dir,
            active: Mutex::new(HashMap::new()),
            site_locks: Mutex::new(HashMap::new()),
            docker_cli: OnceCell::new(),
            http_client: crate::ape_net::http_client_builder()
                .redirect(reqwest::redirect::Policy::none())
                .no_proxy()
                .connect_timeout(Duration::from_secs(5))
                .timeout(Duration::from_secs(90))
                .build()
                .context("building managed Docker site HTTP client")?,
        })
    }

    pub fn http_client(&self) -> &reqwest::Client {
        &self.http_client
    }

    pub async fn touch(&self, site_id: &str) {
        if let Some(site) = self.active.lock().await.get_mut(site_id) {
            site.last_activity = Instant::now();
        }
    }

    /// List only immediate child directories containing a supported Compose file.
    pub async fn list_sites(&self) -> Vec<DockerSiteInfo> {
        let specs = self.discover_specs();
        let active = self.active.lock().await;
        specs
            .into_iter()
            .map(|spec| {
                let running = active.get(&spec.id);
                DockerSiteInfo {
                    id: spec.id.clone(),
                    compose_file: spec
                        .compose_file
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("compose.yaml")
                        .to_string(),
                    service: spec.service.clone(),
                    container_port: spec.container_port,
                    running: running.is_some(),
                    host_port: running.map(|r| r.host_port),
                }
            })
            .collect()
    }

    /// Resolve an explicit panel selection, or auto-match a project folder named for the host.
    pub fn resolve_site_for_domain(
        &self,
        host: &str,
        explicit_site: Option<&str>,
        allow_auto_match: bool,
    ) -> Result<Option<String>> {
        let specs = self.discover_specs();
        if let Some(id) = explicit_site.filter(|s| !s.trim().is_empty()) {
            let id = id.trim();
            if !valid_site_id(id) {
                bail!("invalid Docker site id");
            }
            let matched = specs
                .iter()
                .find(|spec| spec.id.eq_ignore_ascii_case(id))
                .ok_or_else(|| anyhow!("Docker site '{id}' is not present under data/dockers"))?;
            return Ok(Some(matched.id.clone()));
        }
        if !allow_auto_match {
            return Ok(None);
        }

        let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
        let mut candidates = vec![host.clone()];
        if let Some(bare) = host.strip_prefix("www.") {
            candidates.push(bare.to_string());
        } else {
            candidates.push(format!("www.{host}"));
        }
        Ok(specs
            .iter()
            .find(|spec| {
                candidates
                    .iter()
                    .any(|candidate| spec.id.eq_ignore_ascii_case(candidate))
            })
            .map(|spec| spec.id.clone()))
    }

    /// Start a Compose project on demand, or touch the idle timer if already running.
    pub async fn ensure_running(&self, site_id: &str) -> Result<u16> {
        let site_id = site_id.trim();
        if !valid_site_id(site_id) {
            bail!("invalid Docker site id");
        }
        let lock = self.site_lock(site_id).await;
        let _site_guard = lock.lock().await;
        self.ensure_compose_supported().await?;

        let spec = self
            .discover_specs()
            .into_iter()
            .find(|s| s.id.eq_ignore_ascii_case(site_id))
            .ok_or_else(|| anyhow!("Docker site '{site_id}' has no supported Compose project"))?;

        let existing_port = {
            let mut active = self.active.lock().await;
            active.get_mut(site_id).map(|running| {
                running.last_activity = Instant::now();
                running.host_port
            })
        };
        if let Some(port) = existing_port {
            if tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .is_ok()
            {
                return Ok(port);
            }
        }

        if let Some(stale) = self.active.lock().await.remove(site_id) {
            let _ = self
                .run_compose(&stale, &["down", "--remove-orphans"])
                .await;
        }

        std::fs::create_dir_all(spec.dir.join("data").join("mysql"))?;
        std::fs::create_dir_all(spec.dir.join("data").join("php-sessions"))?;

        let project_name = compose_project_name(site_id);
        let override_file = self
            .runtime_dir
            .join(format!("{}.override.yaml", site_hash(site_id)));
        let mut last_error = String::new();
        for _ in 0..5 {
            let port = choose_loopback_port()?;
            write_port_override(&override_file, &spec, port)?;
            let mut candidate = RunningSite {
                spec: spec.clone(),
                project_name: project_name.clone(),
                override_file: override_file.clone(),
                host_port: port,
                last_activity: Instant::now(),
            };
            match self.run_compose(&candidate, &["up", "-d", "--build"]).await {
                Ok(()) => match wait_for_http_ready(port, &self.http_client).await {
                    Ok(()) => {
                        candidate.last_activity = Instant::now();
                        self.active
                            .lock()
                            .await
                            .insert(site_id.to_string(), candidate);
                        return Ok(port);
                    }
                    Err(error) => {
                        last_error = error.to_string();
                        let _ = self
                            .run_compose(&candidate, &["down", "--remove-orphans"])
                            .await;
                        break;
                    }
                },
                Err(error) => {
                    last_error = error.to_string();
                    if !is_port_conflict(&last_error) {
                        break;
                    }
                }
            }
        }
        bail!("could not start Docker site '{site_id}': {last_error}")
    }

    /// Stop projects after 10 minutes without routed requests. `compose down` deliberately omits
    /// `--volumes`; host bind-mounted files under each site's `data/` directory remain untouched.
    pub fn spawn_idle_reaper(self: &Arc<Self>) {
        let manager = self.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(REAPER_INTERVAL);
            interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                manager.stop_idle_sites().await;
            }
        });
    }

    async fn stop_idle_sites(&self) {
        let ids: Vec<String> = self.active.lock().await.keys().cloned().collect();
        for id in ids {
            let lock = self.site_lock(&id).await;
            let _guard = lock.lock().await;
            let expired = self
                .active
                .lock()
                .await
                .get(&id)
                .is_some_and(|site| site.last_activity.elapsed() >= IDLE_TIMEOUT);
            if !expired {
                continue;
            }
            if let Some(site) = self.active.lock().await.remove(&id) {
                if let Err(error) = self.run_compose(&site, &["down", "--remove-orphans"]).await {
                    tracing::warn!(site = %id, error = %error, "failed stopping idle Docker Compose site");
                } else {
                    tracing::info!(site = %id, "stopped Docker Compose site after 10 minutes idle");
                }
            }
        }
    }

    async fn site_lock(&self, id: &str) -> Arc<Mutex<()>> {
        let mut locks = self.site_locks.lock().await;
        locks
            .entry(id.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    fn discover_specs(&self) -> Vec<SiteSpec> {
        self.specs.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn scan_specs(root: &Path) -> Option<Vec<SiteSpec>> {
        let entries = std::fs::read_dir(root).ok()?;
        let mut specs = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if !file_type.is_dir() {
                continue;
            }
            let Some(id) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if !valid_site_id(&id) || id.starts_with('_') {
                continue;
            }
            if let Some(spec) = load_site_spec(root, &id, &path) {
                specs.push(spec);
            }
        }
        specs.sort_by(|a, b| a.id.to_ascii_lowercase().cmp(&b.id.to_ascii_lowercase()));
        Some(specs)
    }

    async fn ensure_compose_supported(&self) -> Result<PathBuf> {
        if let Some(path) = self.docker_cli.get() {
            return Ok(path.clone());
        }

        let candidates = docker_cli_candidates();
        let mut diagnostics = Vec::new();
        for candidate in candidates {
            let output = match docker_command(
                &candidate,
                &["compose".into(), "version".into(), "--short".into()],
            )
            .output()
            .await
            {
                Ok(output) => output,
                Err(error) => {
                    diagnostics.push(format!("{}: {error}", candidate.display()));
                    continue;
                }
            };
            if !output.status.success() {
                let detail = command_output_summary(&output.stdout, &output.stderr);
                diagnostics.push(format!(
                    "{} exited {}: {}",
                    candidate.display(),
                    output.status,
                    detail
                ));
                continue;
            }
            let version = String::from_utf8_lossy(&output.stdout);
            if !compose_version_supported(&version) {
                diagnostics.push(format!(
                    "{} reports unsupported Compose version `{}`",
                    candidate.display(),
                    version.trim()
                ));
                continue;
            }
            let _ = self.docker_cli.set(candidate.clone());
            return Ok(candidate);
        }

        let custom_hint = if crate::ape_net::is_windows_host() {
            "Set RETROWEB_DOCKER_CLI to the exact working docker.exe path (for example, C:\\Program Files\\Docker\\Docker\\resources\\bin\\docker.exe)."
        } else {
            "Set RETROWEB_DOCKER_CLI to the exact working docker executable path."
        };
        bail!(
            "could not find a working Docker Compose v2 CLI. Diagnostics: {}. {}",
            diagnostics.join(" | "),
            custom_hint
        )
    }

    async fn run_compose(&self, site: &RunningSite, action: &[&str]) -> Result<()> {
        let docker_cli = self
            .docker_cli
            .get()
            .ok_or_else(|| anyhow!("Docker CLI was not resolved before Compose operation"))?;
        let mut command = compose_command(site, docker_cli, action);
        command.kill_on_drop(true);
        let output = tokio::time::timeout(Duration::from_secs(15 * 60), command.output())
            .await
            .context("Docker Compose operation exceeded 15 minutes")?
            .context("failed to run docker compose")?;
        if !output.status.success() {
            let detail = output_summary(&output.stderr);
            bail!("docker compose {} failed: {}", action.join(" "), detail);
        }
        Ok(())
    }
}

fn load_site_spec(root: &Path, id: &str, dir: &Path) -> Option<SiteSpec> {
    let canonical_root = root.canonicalize().ok()?;
    let canonical_dir = dir.canonicalize().ok()?;
    if !canonical_dir.starts_with(&canonical_root) {
        return None;
    }
    let compose_file = [
        "compose.yaml",
        "compose.yml",
        "docker-compose.yaml",
        "docker-compose.yml",
    ]
    .iter()
    .map(|name| dir.join(name))
    .find(|path| path.is_file())?;
    let canonical_compose = compose_file.canonicalize().ok()?;
    if !canonical_compose.starts_with(&canonical_dir) {
        return None;
    }

    let manifest_path = dir.join("retroweb.toml");
    let manifest = if manifest_path.is_file() {
        toml::from_str::<SiteManifest>(&std::fs::read_to_string(manifest_path).ok()?).ok()?
    } else {
        SiteManifest::default()
    };
    if !valid_service_name(&manifest.service) || manifest.container_port == 0 {
        return None;
    }
    Some(SiteSpec {
        id: id.to_string(),
        dir: canonical_dir,
        compose_file: canonical_compose,
        service: manifest.service,
        container_port: manifest.container_port,
    })
}

fn valid_site_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 253
        && id != "."
        && id != ".."
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

fn valid_service_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 63
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

fn seed_example(root: &Path) -> Result<()> {
    let example = root.join(EXAMPLE_DIR);
    for (relative, content) in TEMPLATE_FILES {
        let path = example.join(relative);
        if path.exists() {
            continue;
        }
        let parent = path.parent().expect("template path has parent");
        std::fs::create_dir_all(parent)?;
        std::fs::write(&path, content)
            .with_context(|| format!("writing Docker example file {}", path.display()))?;
    }
    Ok(())
}

fn choose_loopback_port() -> Result<u16> {
    let listener =
        StdTcpListener::bind(("127.0.0.1", 0)).context("allocating a local Docker host port")?;
    Ok(listener.local_addr()?.port())
}

fn write_port_override(path: &Path, spec: &SiteSpec, host_port: u16) -> Result<()> {
    let text = format!(
        "services:\n  \"{}\":\n    ports: !override\n      - \"127.0.0.1:{}:{}\"\n",
        spec.service, host_port, spec.container_port
    );
    std::fs::write(path, text)
        .with_context(|| format!("writing managed Compose override {}", path.display()))
}

fn compose_project_name(id: &str) -> String {
    let prefix: String = id
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .take(36)
        .collect();
    format!("retroweb_{prefix}_{}", &site_hash(id)[..8])
}

fn site_hash(id: &str) -> String {
    hex::encode(Sha256::digest(id.as_bytes()))
}

fn windows_path_entries(raw: &str) -> Vec<String> {
    raw.split(';')
        .map(|entry| entry.trim().trim_matches('"').trim_matches('\'').trim())
        .filter(|entry| !entry.is_empty())
        .map(str::to_string)
        .collect()
}

fn docker_cli_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(value) = std::env::var_os("RETROWEB_DOCKER_CLI") {
        let value = value.to_string_lossy();
        let clean = value.trim().trim_matches('"').trim_matches('\'');
        if !clean.is_empty() {
            let path = if crate::ape_net::is_windows_host() {
                crate::ape_net::normalize_host_path(clean)
            } else {
                clean.to_string()
            };
            candidates.push(PathBuf::from(path));
        }
    }
    if crate::ape_net::is_windows_host() {
        // Resolve PATH entries ourselves on APE/Windows. POSIX-style exec search can pick a
        // different same-named shim than PowerShell's `Get-Command`, especially when both
        // `docker` and `docker.exe` are installed.
        if let Some(path) = std::env::var_os("PATH") {
            for dir in windows_path_entries(&path.to_string_lossy()) {
                let normalized = crate::ape_net::normalize_host_path(&dir);
                let exe = PathBuf::from(normalized).join("docker.exe");
                if exe.is_file() {
                    candidates.push(exe);
                }
            }
        }
        candidates.push(PathBuf::from("docker.exe"));
        candidates.push(PathBuf::from(crate::ape_net::normalize_host_path(
            r"C:\Program Files\Docker\Docker\resources\bin\docker.exe",
        )));
    } else {
        candidates.push(PathBuf::from("docker"));
    }
    let mut unique = Vec::new();
    for candidate in candidates {
        if !unique.contains(&candidate) {
            unique.push(candidate);
        }
    }
    unique
}

fn command_output_summary(stdout: &[u8], stderr: &[u8]) -> String {
    let err = output_summary(stderr);
    if err != "no diagnostic output" {
        return err;
    }
    output_summary(stdout)
}

fn compose_command(site: &RunningSite, docker_cli: &Path, action: &[&str]) -> Command {
    let mut args: Vec<std::ffi::OsString> = vec![
        "compose".into(),
        "--project-name".into(),
        site.project_name.clone().into(),
        "--project-directory".into(),
        site.spec.dir.as_os_str().to_owned(),
        "--file".into(),
        site.spec.compose_file.as_os_str().to_owned(),
        "--file".into(),
        site.override_file.as_os_str().to_owned(),
    ];
    args.extend(action.iter().map(std::ffi::OsString::from));
    let mut command = docker_command(docker_cli, &args);
    command.current_dir(&site.spec.dir);
    command
}

/// Route Windows process invocation through the system command interpreter. Some Docker CLI
/// installs that work when launched from a user's shell fail under direct CreateProcess from
/// the APE host; cmd.exe provides the same Windows command-launch path as an interactive shell.
fn docker_command(executable: &Path, args: &[std::ffi::OsString]) -> Command {
    if crate::ape_net::is_windows_host() {
        let command_line = windows_command_line(executable, args);
        // Match the existing Windows subprocess pattern used for user-configured dial
        // commands: cmd.exe receives one unwrapped command string after /C.
        let mut command = Command::new("cmd.exe");
        command.args(["/D", "/S", "/C"]).arg(command_line);
        command
    } else {
        let mut command = Command::new(executable);
        command.args(args);
        command
    }
}

fn windows_command_line(executable: &Path, args: &[std::ffi::OsString]) -> String {
    let executable = crate::ape_net::cosmo_path_to_windows(&executable.to_string_lossy());
    let mut command_line = quote_cmd_arg(&executable);
    for arg in args {
        command_line.push(' ');
        let arg = arg.to_string_lossy();
        let arg = windows_command_arg(&arg);
        command_line.push_str(&quote_cmd_arg(&arg));
    }
    command_line
}

fn windows_command_arg(arg: &str) -> String {
    let bytes = arg.as_bytes();
    if bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b'/' {
        crate::ape_net::cosmo_path_to_windows(arg)
    } else {
        arg.to_string()
    }
}

fn quote_cmd_arg(arg: &str) -> String {
    // Only quote when the shell needs it: quoting every token makes cmd.exe treat the
    // command itself as a malformed nested-quote expression under /S /C.
    if arg.is_empty()
        || arg
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '&' | '|' | '<' | '>' | '^' | '(' | ')'))
    {
        format!("\"{arg}\"")
    } else {
        arg.to_string()
    }
}

async fn wait_for_http_ready(port: u16, client: &reqwest::Client) -> Result<()> {
    let deadline = Instant::now() + PORT_READY_TIMEOUT;
    let url = format!("http://127.0.0.1:{port}/");
    loop {
        // A successful TCP handshake can happen while the container's web server is still
        // initializing. Wait until the application accepts an HTTP request, not just a socket.
        // Any HTTP status is a readiness signal (even 404/405); only transport errors retry.
        match client
            .head(&url)
            .timeout(Duration::from_secs(2))
            .send()
            .await
        {
            Ok(_response) => return Ok(()),
            Err(error) if Instant::now() >= deadline => {
                bail!(
                    "managed service did not return an HTTP response from 127.0.0.1:{port} within 120 seconds; last probe: {error}"
                );
            }
            Err(_) => {}
        }
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
}

fn is_port_conflict(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("port is already allocated")
        || lower.contains("address already in use")
        || lower.contains("bind: address")
}

fn output_summary(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let trimmed = text.trim();
    if trimmed.len() > 3000 {
        let start = trimmed
            .char_indices()
            .find(|(index, _)| *index >= trimmed.len() - 3000)
            .map(|(index, _)| index)
            .unwrap_or(0);
        format!("...{}", &trimmed[start..])
    } else if trimmed.is_empty() {
        "no diagnostic output".to_string()
    } else {
        trimmed.to_string()
    }
}

fn compose_version_supported(raw: &str) -> bool {
    let token = raw
        .split_whitespace()
        .map(|s| s.trim_start_matches(['v', 'V']))
        .find(|s| s.chars().next().is_some_and(|c| c.is_ascii_digit()));
    let Some(token) = token else {
        return false;
    };
    let mut parts = token.split('.').filter_map(|p| {
        let digits: String = p.chars().take_while(|c| c.is_ascii_digit()).collect();
        (!digits.is_empty())
            .then(|| digits.parse::<u32>().ok())
            .flatten()
    });
    let version = (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    );
    version >= COMPOSE_MIN_VERSION
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cmd_argument_quoting_preserves_only_arguments_that_need_shell_quotes() {
        assert_eq!(quote_cmd_arg("docker.exe"), "docker.exe");
        assert_eq!(
            quote_cmd_arg(r"C:\Program Files\Docker\Docker\docker.exe"),
            r#""C:\Program Files\Docker\Docker\docker.exe""#
        );
        assert_eq!(quote_cmd_arg("project & site"), r#""project & site""#);
        assert_eq!(
            windows_command_arg("/c/Program Files/Example/site"),
            r"C:\Program Files\Example\site"
        );
    }

    #[test]
    fn windows_cmd_line_is_single_unwrapped_command_with_only_path_quotes() {
        let line = windows_command_line(
            Path::new("/c/Program Files/Docker/Docker/docker.exe"),
            &[
                "compose".into(),
                "--file".into(),
                "/c/Retro Web/sites/example/compose.yaml".into(),
                "version".into(),
            ],
        );
        assert_eq!(
            line,
            r#""C:\Program Files\Docker\Docker\docker.exe" compose --file "C:\Retro Web\sites\example\compose.yaml" version"#
        );
    }

    #[test]
    fn windows_path_entries_preserve_semicolon_order_and_quoted_directories() {
        assert_eq!(
            windows_path_entries(
                r#"C:\Program Files\Docker\Docker\resources\bin;"C:\Tools\Docker";;C:\Windows\System32"#
            ),
            vec![
                r"C:\Program Files\Docker\Docker\resources\bin",
                r"C:\Tools\Docker",
                r"C:\Windows\System32"
            ]
        );
    }

    #[test]
    fn compose_version_gate_checks_override_support_floor() {
        assert!(compose_version_supported("2.24.4"));
        assert!(compose_version_supported("Docker Compose version v2.30.1"));
        assert!(!compose_version_supported("2.23.9"));
        assert!(!compose_version_supported("Docker Compose version 1.29.2"));
        assert!(!compose_version_supported("unknown"));
    }

    #[test]
    fn generated_port_override_replaces_static_web_bind_and_is_loopback_only() {
        let temp = std::env::temp_dir().join(format!("retroweb-docker-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&temp);
        let spec = SiteSpec {
            id: "legacy.example".to_string(),
            dir: temp.clone(),
            compose_file: temp.join("compose.yaml"),
            service: "web".to_string(),
            container_port: 80,
        };
        let override_path = temp.join("override.yaml");
        write_port_override(&override_path, &spec, 49123).unwrap();
        let text = std::fs::read_to_string(&override_path).unwrap();
        assert!(text.contains("ports: !override"));
        assert!(text.contains("127.0.0.1:49123:80"));
        let _ = std::fs::remove_dir_all(temp);
    }

    #[test]
    fn manager_roots_become_absolute_when_data_directory_is_relative() {
        let relative_data = PathBuf::from(format!(
            ".retroweb-docker-relative-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&relative_data);
        let manager = DockerSiteManager::new(&relative_data).unwrap();
        assert!(manager.root.is_absolute());
        assert!(manager.runtime_dir.is_absolute());
        let _ = std::fs::remove_dir_all(&relative_data);
    }

    #[test]
    fn site_resolution_supports_explicit_assignment_and_domain_folder_auto_match() {
        let root =
            std::env::temp_dir().join(format!("retroweb-docker-sites-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let data = root.join("data");
        let sites = data.join("dockers");
        std::fs::create_dir_all(sites.join("legacy.example")).unwrap();
        std::fs::write(sites.join("legacy.example/compose.yaml"), "services: {}\n").unwrap();
        let manager = DockerSiteManager::new(&data).unwrap();
        assert!(sites.join("_example-php54/compose.yaml").is_file());
        assert_eq!(
            manager
                .resolve_site_for_domain(EXAMPLE_DIR, None, true)
                .unwrap(),
            None,
            "the bundled example is a template, not an active site"
        );
        assert_eq!(
            manager
                .resolve_site_for_domain("legacy.example", None, true)
                .unwrap(),
            Some("legacy.example".to_string())
        );
        assert_eq!(
            manager
                .resolve_site_for_domain("www.legacy.example", None, true)
                .unwrap(),
            Some("legacy.example".to_string())
        );
        assert_eq!(
            manager
                .resolve_site_for_domain("other.example", Some("legacy.example"), false)
                .unwrap(),
            Some("legacy.example".to_string())
        );
        assert!(manager
            .resolve_site_for_domain("other.example", Some("../outside"), false)
            .is_err());
        let _ = std::fs::remove_dir_all(root);
    }
}
