//! Persistent Xfire state kept in RetroWeb's data directory.
//!
//! Everything here is local, JSON backed and bounded. The telemetry the real
//! service had (profile pictures, game server lists, voice routing) simply
//! does not exist; what remains is what the 1.x client needs on connect.
//! Buddy relationships and groups reuse the Messenger contact list in the
//! mail store, so adding a friend here is the same list MSN sees.
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const USERS_CAP: usize = 10_000;
const REQUEST_CAP: usize = 500;
const REQUEST_TTL_SECS: u64 = 30 * 24 * 3600;
const NICK_CAP: usize = 120;

#[derive(Serialize, Deserialize, Default)]
struct Users {
    version: u8,
    next: i32,
    entries: BTreeMap<String, i32>,
}

#[derive(Serialize, Deserialize, Clone)]
pub(crate) struct FriendRequestRecord {
    pub id: u64,
    pub from: String,
    pub to: String,
    pub message: String,
    pub created: u64,
}

#[derive(Serialize, Deserialize, Default)]
struct Requests {
    version: u8,
    next: u64,
    entries: Vec<FriendRequestRecord>,
}

#[derive(Serialize, Deserialize, Default)]
struct Prefs {
    version: u8,
    entries: BTreeMap<String, BTreeMap<String, String>>,
}

pub(crate) struct XfireStore {
    data: PathBuf,
    users: Users,
    nicks: BTreeMap<String, String>,
    prefs: Prefs,
    requests: Requests,
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn load_json<T: serde::de::DeserializeOwned + Default>(path: &Path) -> Result<T> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e.into()),
    }
}

fn write_private(path: &Path, json: &[u8]) -> Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("tmp");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut f = options.open(&tmp)?;
    let result = (|| -> Result<()> {
        f.write_all(json)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(tmp);
    }
    result
}

/// Client preference keys understood by the stock client (XFireEnum values).
pub(crate) const PREF_KEYS: [u8; 18] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 16, 17, 18, 19, 20, 21];
const PREF_TIMESTAMP: u8 = 6;

impl XfireStore {
    pub(crate) fn open(data_dir: &Path) -> Result<Self> {
        let data = data_dir.to_path_buf();
        let users: Users = load_json(&data.join("xfire-users.json"))?;
        let nicks: BTreeMap<String, String> = match std::fs::read(data.join("xfire-nicks.json")) {
            Ok(b) => serde_json::from_slice(&b)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(e.into()),
        };
        let prefs: Prefs = load_json(&data.join("xfire-prefs.json"))?;
        let mut requests: Requests = load_json(&data.join("xfire-requests.json"))?;
        let cutoff = now_unix().saturating_sub(REQUEST_TTL_SECS);
        requests.entries.retain(|r| r.created >= cutoff);
        Ok(Self {
            data,
            users,
            nicks,
            prefs,
            requests,
        })
    }

    fn save_users(&self) -> Result<()> {
        write_private(&self.data.join("xfire-users.json"), &serde_json::to_vec_pretty(&self.users)?)
    }
    fn save_nicks(&self) -> Result<()> {
        write_private(&self.data.join("xfire-nicks.json"), &serde_json::to_vec_pretty(&self.nicks)?)
    }
    fn save_prefs(&self) -> Result<()> {
        write_private(&self.data.join("xfire-prefs.json"), &serde_json::to_vec_pretty(&self.prefs)?)
    }
    fn save_requests(&self) -> Result<()> {
        write_private(&self.data.join("xfire-requests.json"), &serde_json::to_vec(&self.requests)?)
    }

    /// Stable numeric id for a mail address, allocated on first use.
    pub(crate) fn user_id(&mut self, email: &str) -> Result<i32> {
        let key = email.to_ascii_lowercase();
        if let Some(id) = self.users.entries.get(&key) {
            return Ok(*id);
        }
        if self.users.entries.len() >= USERS_CAP {
            anyhow::bail!("Xfire user registry is full");
        }
        let mut next = self.users.next.max(0);
        loop {
            next = next.checked_add(1).context("Xfire user id space exhausted")?;
            if !self.users.entries.values().any(|id| *id == next) {
                break;
            }
        }
        self.users.entries.insert(key, next);
        self.users.next = next;
        self.save_users()?;
        Ok(next)
    }

    /// Reverse lookup of the numeric id, using the allocated registry.
    pub(crate) fn email_for_id(&self, id: i32) -> Option<String> {
        self.users
            .entries
            .iter()
            .find(|(_, value)| **value == id)
            .map(|(key, _)| key.clone())
    }

    pub(crate) fn nick(&self, email: &str) -> Option<String> {
        self.nicks.get(&email.to_ascii_lowercase()).cloned()
    }

    pub(crate) fn set_nick(&mut self, email: &str, nick: &str) -> Result<()> {
        let nick: String = nick.trim().chars().take(NICK_CAP).collect();
        if nick.is_empty() {
            anyhow::bail!("nickname must not be empty");
        }
        self.nicks.insert(email.to_ascii_lowercase(), nick);
        self.save_nicks()
    }

    /// All preference keys with stored values overlaid on defaults.
    pub(crate) fn prefs(&self, email: &str) -> BTreeMap<u8, String> {
        let mut out: BTreeMap<u8, String> = PREF_KEYS
            .iter()
            .map(|key| (*key, if *key == PREF_TIMESTAMP { "0".into() } else { "1".into() }))
            .collect();
        if let Some(stored) = self.prefs.entries.get(&email.to_ascii_lowercase()) {
            for (key, value) in stored {
                if let Ok(key) = key.parse::<u8>() {
                    if PREF_KEYS.contains(&key) {
                        out.insert(key, if value == "1" { "1".into() } else { "0".into() });
                    }
                }
            }
        }
        out
    }

    /// Store the raw checked state the client sent. The client's wire format
    /// inverts "checked" for most keys; we persist exactly what we understood:
    /// a present key with value "0" means off, anything else means on.
    pub(crate) fn set_prefs(&mut self, email: &str, map: Vec<(i32, String)>) -> Result<()> {
        let key = email.to_ascii_lowercase();
        let entry = self.prefs.entries.entry(key).or_default();
        for (pref, value) in map {
            if !(0..=255).contains(&pref) {
                continue;
            }
            let bit = if value == "0" || value == "false" { "0" } else { "1" };
            entry.insert(pref.to_string(), bit.into());
        }
        self.save_prefs()
    }

    pub(crate) fn add_request(&mut self, from: &str, to: &str, message: &str) -> Result<()> {
        let from = from.to_ascii_lowercase();
        let to = to.to_ascii_lowercase();
        let message: String = message.chars().take(120).collect();
        self.requests.entries.retain(|r| r.from != from || r.to != to);
        if self.requests.entries.len() >= REQUEST_CAP {
            self.requests.entries.remove(0);
        }
        self.requests.next = self.requests.next.max(1) + 1;
        let id = self.requests.next;
        self.requests.entries.push(FriendRequestRecord {
            id,
            from,
            to,
            message,
            created: now_unix(),
        });
        self.save_requests()
    }

    pub(crate) fn pending_invites(&self, to: &str) -> Vec<FriendRequestRecord> {
        let to = to.to_ascii_lowercase();
        self.requests
            .entries
            .iter()
            .filter(|r| r.to == to)
            .cloned()
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn has_pending(&self, from: &str, to: &str) -> bool {
        let from = from.to_ascii_lowercase();
        let to = to.to_ascii_lowercase();
        self.requests.entries.iter().any(|r| r.from == from && r.to == to)
    }

    pub(crate) fn clear_request(&mut self, from: &str, to: &str) -> Result<()> {
        let from = from.to_ascii_lowercase();
        let to = to.to_ascii_lowercase();
        self.requests.entries.retain(|r| !(r.from == from && r.to == to));
        self.save_requests()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_stable_and_persisted() {
        let dir = std::env::temp_dir().join(format!(
            "rw-xfire-store-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        {
            let mut store = XfireStore::open(&dir).unwrap();
            let a = store.user_id("alice@aol.com").unwrap();
            let b = store.user_id("bob@aol.com").unwrap();
            assert_ne!(a, b);
            assert_eq!(store.user_id("alice@aol.com").unwrap(), a);
            assert_eq!(store.email_for_id(b).as_deref(), Some("bob@aol.com"));
        }
        {
            let store = XfireStore::open(&dir).unwrap();
            assert_eq!(store.email_for_id(store.users.entries["alice@aol.com"]).as_deref(), Some("alice@aol.com"));
            assert_eq!(store.prefs("x@aol.com")[&6], "0");
            assert_eq!(store.prefs("x@aol.com")[&1], "1");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn prefs_and_requests_roundtrip() {
        let dir = std::env::temp_dir().join(format!(
            "rw-xfire-prefs-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let mut store = XfireStore::open(&dir).unwrap();
        store.set_prefs("henk@aol.com", vec![(6, "1".into()), (12, "0".into()), (99, "1".into())]).unwrap();
        let prefs = store.prefs("henk@aol.com");
        assert_eq!(prefs[&6], "1");
        assert_eq!(prefs[&12], "0");
        assert!(!prefs.contains_key(&99));
        store.add_request("a@aol.com", "b@aol.com", "add me").unwrap();
        assert!(store.has_pending("a@aol.com", "b@aol.com"));
        assert_eq!(store.pending_invites("b@aol.com").len(), 1);
        store.clear_request("a@aol.com", "b@aol.com").unwrap();
        assert!(!store.has_pending("a@aol.com", "b@aol.com"));
        store.set_nick("henk@aol.com", "Henko").unwrap();
        assert_eq!(store.nick("HENK@aol.com").as_deref(), Some("Henko"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
