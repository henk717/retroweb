//! One-way migration helper: fold pre-existing AIM buddy list entries (SSI
//! class 0 items in `aim-buddies.json` / the in-memory feedbag) into the
//! shared Messenger/Xfire contact list. The shared list is the master and the
//! bridge reads it to build Xfire/MSN friend lists, so without this pass
//! AIM-synced friends would stay invisible there until some unrelated AIM
//! session happened to run the reconcile. Entries that do not resolve to an
//! identity cannot be contacts and are skipped; entries already present are
//! left untouched, so the merge is a cheap no-op on steady state.
//!
//! The migration runs at most once per account. Repeating it on every fetch
//! would undo a removal made on the Messenger side: the shared list would be
//! repopulated from the still-present AIM buddy entry and the removed
//! contact would reappear in every client. The per-account marker lives in
//! `aim-migrated.json` next to the feedbag so it survives a restart.
use crate::aim_identity::AimNames;
use crate::mail_server::MailStore;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use tokio::sync::Mutex;

/// File that records which accounts already ran the migration.
const MIGRATED_FILE: &str = "aim-migrated.json";

fn migrated_path(data: &Path) -> PathBuf {
    data.join(MIGRATED_FILE)
}

/// Serialize the migration marker updates; the file is tiny and the write is
/// atomic so a crash cannot leave a half-written marker behind.
fn migration_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn read_markers(data: &Path) -> BTreeMap<String, bool> {
    match std::fs::read(migrated_path(data)) {
        Ok(bytes) if bytes.len() <= 1_000_000 => {
            serde_json::from_slice(&bytes).unwrap_or_default()
        }
        _ => BTreeMap::new(),
    }
}

fn write_markers(data: &Path, markers: &BTreeMap<String, bool>) {
    let Ok(json) = serde_json::to_vec_pretty(markers) else {
        return;
    };
    let tmp = data.join("aim-migrated.json.tmp");
    if std::fs::write(&tmp, json).is_ok() {
        let _ = std::fs::rename(&tmp, migrated_path(data));
    }
}

/// Parse `aim-buddies.json` (the on-disk feedbag) if present. Corrupt or
/// oversized files yield an empty map rather than aborting the caller.
pub(crate) fn feedbag_from_disk(data: &Path) -> BTreeMap<String, Vec<Vec<u8>>> {
    let path = data.join("aim-buddies.json");
    match std::fs::read(&path) {
        Ok(bytes) if bytes.len() <= 2_000_000 => serde_json::from_slice(&bytes).unwrap_or_default(),
        _ => BTreeMap::new(),
    }
}

/// Add one account's resolvable buddies to its shared contact list.
/// Returns the number of contacts added.
pub(crate) async fn merge_buddies_into_shared(
    names: &AimNames,
    store: &MailStore,
    owner: &str,
    items: &[Vec<u8>],
) -> usize {
    let shared = store.messenger_contacts(owner).await;
    let mut merged = 0usize;
    for item in items {
        let Ok((name, _, _, 0)) = crate::aim_server::item_fields(item) else {
            continue;
        };
        let Some(target) = names.email(&name).map(str::to_owned) else {
            continue;
        };
        if shared.iter().any(|c| c.eq_ignore_ascii_case(&target)) {
            continue;
        }
        if store
            .update_messenger_profile(owner, None, Some(&target))
            .await
            .is_ok()
        {
            merged += 1;
        }
    }
    merged
}

/// Fold `items` into the shared contact list of `owner` unless that account
/// already ran the migration. The account is marked afterwards, so the
/// migration happens exactly once per installation.
pub(crate) async fn migrate_account_once(
    data: &Path,
    names: &AimNames,
    store: &MailStore,
    owner: &str,
    items: &[Vec<u8>],
) -> usize {
    let key = owner.trim().to_ascii_lowercase();
    let _guard = migration_lock().lock().await;
    if read_markers(data).get(&key).copied().unwrap_or(false) {
        return 0;
    }
    let merged = merge_buddies_into_shared(names, store, owner, items).await;
    let mut markers = read_markers(data);
    markers.insert(key, true);
    write_markers(data, &markers);
    merged
}

/// Merge every account present in the on-disk feedbag that has not been
/// migrated yet; used at service start.
pub(crate) async fn merge_from_disk(data: &Path, names: &AimNames, store: &MailStore) -> usize {
    let disk = feedbag_from_disk(data);
    let mut merged = 0usize;
    for (owner, items) in &disk {
        merged += migrate_account_once(data, names, store, owner, items).await;
    }
    merged
}
