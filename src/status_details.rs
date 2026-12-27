//! Background snapshots for slow status-panel details.
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

use crate::config::AppState;
use crate::docker_sites::DockerSiteInfo;
use crate::dynamic_sites::DynamicSiteInfo;
use crate::local_sites::LocalSiteSummary;
use crate::mail_server::PublicAccountSummary;
use crate::wayback::CacheSummary;

const REFRESH_AFTER: Duration = Duration::from_secs(10);
const CACHE_REFRESH_AFTER: Duration = Duration::from_secs(300);

struct Slot<T> { value: Option<T>, updated: Option<Instant>, refreshing: bool, refresh_again: bool }
impl<T> Default for Slot<T> {
    fn default() -> Self { Self { value: None, updated: None, refreshing: false, refresh_again: false } }
}

async fn snapshot<T, F, Fut>(slot: &Arc<Mutex<Slot<T>>>, force: bool, refresh_after: Duration, job: F) -> (Option<T>, bool)
where T: Clone + Send + 'static, F: FnOnce() -> Fut + Send + 'static, Fut: Future<Output=T> + Send + 'static {
    let mut state = slot.lock().await;
    let due = force || state.updated.map(|when| when.elapsed() >= refresh_after).unwrap_or(true);
    if force && state.refreshing { state.refresh_again = true; }
    if due && !state.refreshing {
        state.refreshing = true;
        let slot = Arc::clone(slot);
        tokio::spawn(async move {
            // Catch panics so a failed scan does not permanently lock its slot.
            let result = tokio::spawn(job()).await;
            let mut state = slot.lock().await;
            match result { Ok(value) => state.value = Some(value), Err(error) => tracing::warn!("status detail refresh failed: {error}") }
            state.updated = if state.refresh_again { None } else { Some(Instant::now()) };
            state.refresh_again = false;
            state.refreshing = false;
        });
    }
    (state.value.clone(), state.refreshing)
}

#[derive(Default)]
pub(crate) struct StatusDetails {
    cache: Arc<Mutex<Slot<CacheSummary>>>,
    local: Arc<Mutex<Slot<Vec<LocalSiteSummary>>>>,
    serial: Arc<Mutex<Slot<Vec<String>>>>,
    accounts: Arc<Mutex<Slot<Vec<PublicAccountSummary>>>>,
    dynamic: Arc<Mutex<Slot<Vec<DynamicSiteInfo>>>>,
    docker: Arc<Mutex<Slot<Vec<DockerSiteInfo>>>>,
}

pub(crate) struct StatusSnapshot {
    pub cache: Option<CacheSummary>,
    pub local: Option<Vec<LocalSiteSummary>>,
    pub serial: Option<Vec<String>>,
    pub accounts: Option<Vec<PublicAccountSummary>>,
    pub dynamic: Option<Vec<DynamicSiteInfo>>,
    pub docker: Option<Vec<DockerSiteInfo>>,
    pub refreshing: bool,
}

impl StatusDetails {
    pub async fn snapshot(&self, app: &AppState, force: bool) -> StatusSnapshot {
        let data_dir = app.data_dir.clone();
        let (cache, a) = snapshot(&self.cache, force, CACHE_REFRESH_AFTER, move || async move { crate::wayback::summarize_cache_for_status(&data_dir).await }).await;
        let data_dir = app.data_dir.clone();
        let (local, b) = snapshot(&self.local, force, REFRESH_AFTER, move || async move { crate::local_sites::list_local_sites(&data_dir).await }).await;
        let (serial, c) = snapshot(&self.serial, force, REFRESH_AFTER, || async {
            tokio::task::spawn_blocking(crate::modem::available_serial_ports).await.unwrap_or_default()
        }).await;
        let mail = app.mail_store.clone();
        let (accounts, d) = snapshot(&self.accounts, force, REFRESH_AFTER, move || async move { mail.list_accounts_summary().await }).await;
        let dynamic_sites = app.dynamic_sites.clone();
        let (dynamic, e) = snapshot(&self.dynamic, force, REFRESH_AFTER, move || async move { dynamic_sites.list_sites().await }).await;
        let docker_sites = app.docker_sites.clone();
        let (docker, f) = snapshot(&self.docker, force, REFRESH_AFTER, move || async move {
            // Compose discovery uses blocking filesystem calls.
            let runtime = tokio::runtime::Handle::current();
            tokio::task::spawn_blocking(move || runtime.block_on(docker_sites.list_sites())).await.unwrap_or_default()
        }).await;
        StatusSnapshot { cache, local, serial, accounts, dynamic, docker, refreshing: a || b || c || d || e || f }
    }
}
