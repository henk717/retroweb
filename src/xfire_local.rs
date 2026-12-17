//! Standalone Xfire accounts, independent of AOL and the webmail/Passport
//! identity entirely. These exist because Xfire never required an AOL
//! account in the real world; forcing RetroWeb users to hold a mail identity
//! just to speak Xfire would be unrealistic.
//!
//! Each account is a login name (the same rules as the Xfire client's
//! `name` field) plus the client's SHA-1 inner secret. The inner secret is
//! password-equivalent: it is stored exactly like the mail-backed enrolled
//! credentials are, 0600, atomic rename, never logged.
//!
//! Internally a standalone account is identified by the synthetic identity
//! `<name>@xfire.local`. The `.local` suffix can never collide with a real
//! mail domain, is unroutable over SMTP/POP3/IMAP, and mail-store lookups
//! simply miss, which routes every contact operation to the local list
//! instead of the shared Messenger list.
use anyhow::{bail, Context, Result};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::sync::Mutex;

const ACCOUNT_CAP: usize = 1_000;
const CONTACT_CAP: usize = 200;
/// Suffix for the synthetic identity of a standalone account.
pub(crate) const SUFFIX: &str = "@xfire.local";

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct LocalAccount {
    inner: String,
    created: u64,
    #[serde(default)]
    contacts: Vec<String>,
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Accounts {
    version: u8,
    accounts: BTreeMap<String, LocalAccount>,
}

pub(crate) struct LocalAccounts {
    path: PathBuf,
    /// Serializes read-modify-write cycles inside this process. Other
    /// processes (the `xfire-local-add`/`xfire-local-remove` CLI) write the
    /// same file via atomic rename; their changes become visible on the
    /// next operation. Last writer wins if both write simultaneously,
    /// which is acceptable for a single-operator tool.
    lock: Mutex<()>,
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn write_private(path: &std::path::Path, json: &[u8]) -> Result<()> {
    use std::io::Write;
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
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
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Synthetic internal identity for a standalone account.
pub(crate) fn local_identity(name_key: &str) -> String {
    format!("{name_key}{SUFFIX}")
}

/// Extract and validate the account name from a synthetic identity.
pub(crate) fn local_name(identity: &str) -> Option<String> {
    let key = identity.to_ascii_lowercase();
    let key = key.strip_suffix(SUFFIX)?;
    crate::xfire_auth::name_key(key)
}

/// Is this identity one of the standalone accounts?
pub(crate) fn is_local_identity(identity: &str) -> bool {
    local_name(identity).is_some()
}

impl LocalAccounts {
    pub(crate) fn open(data_dir: &std::path::Path) -> Result<Self> {
        let path = data_dir.join("xfire-accounts.json");
        // Validate eagerly so a corrupt file fails fast at startup.
        let _ = Self::load_file(&path)?;
        Ok(Self {
            path,
            lock: Mutex::new(()),
        })
    }

    fn load_file(path: &std::path::Path) -> Result<Accounts> {
        let accounts: Accounts = match std::fs::read(path) {
            Ok(b) => serde_json::from_slice(&b).context("invalid xfire-accounts.json")?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Accounts::default(),
            Err(e) => return Err(e.into()),
        };
        if accounts.accounts.len() > ACCOUNT_CAP {
            bail!("xfire-accounts.json is larger than expected");
        }
        Ok(accounts)
    }

    fn load(&self) -> Result<Accounts> {
        Self::load_file(&self.path)
    }

    fn save(&self, all: &Accounts) -> Result<()> {
        write_private(&self.path, &serde_json::to_vec_pretty(all)?)
    }

    /// Create a standalone account. The name is checked against this store
    /// only; the caller is expected to also reject names allocated to AIM
    /// identities so the shared namespace stays unambiguous.
    pub(crate) async fn create(&self, name: &str, password: &str) -> Result<String> {
        let Some(key) = crate::xfire_auth::name_key(name) else {
            bail!("Xfire name must be 1-32 ASCII alphanumerics, '-' or '_'");
        };
        if !password.is_ascii() || password.bytes().any(|b| b <= 32 || b == 127) {
            bail!("Xfire password must be printable ASCII");
        }
        if password.is_empty() {
            bail!("Xfire password must not be empty");
        }
        let _guard = self.lock.lock().await;
        let mut all = self.load()?;
        if all.accounts.contains_key(&key) {
            bail!("An Xfire account named `{key}` already exists");
        }
        if all.accounts.len() >= ACCOUNT_CAP {
            bail!("Standalone Xfire account limit reached");
        }
        let inner = crate::xfire_auth::inner(&key, password)?;
        all.accounts.insert(
            key.clone(),
            LocalAccount {
                inner,
                created: now_unix(),
                contacts: Vec::new(),
            },
        );
        all.version = 1;
        self.save(&all)?;
        Ok(local_identity(&key))
    }

    /// Delete a standalone account. Returns the synthetic identity if it
    /// existed. Other local accounts that had this identity on their contact
    /// list are cleaned up here; mail-backed shared lists need a separate
    /// pass by the caller (this module does not know them).
    pub(crate) async fn remove(&self, name: &str) -> Result<bool> {
        let Some(key) = crate::xfire_auth::name_key(name) else {
            return Ok(false);
        };
        let _guard = self.lock.lock().await;
        let mut all = self.load()?;
        let identity = local_identity(&key);
        let existed = all.accounts.remove(&key).is_some();
        if existed {
            for account in all.accounts.values_mut() {
                account.contacts.retain(|c| !c.eq_ignore_ascii_case(&identity));
            }
            all.version = 1;
            self.save(&all)?;
        }
        Ok(existed)
    }

    /// The stored inner secret for a login name, normalized.
    pub(crate) async fn inner_for(&self, name_key: &str) -> Option<String> {
        let _guard = self.lock.lock().await;
        self.load().ok()?.accounts.get(name_key).map(|a| a.inner.clone())
    }

    /// Contact list of a standalone identity (empty for anything else).
    pub(crate) async fn contacts(&self, identity: &str) -> Vec<String> {
        let Some(key) = local_name(identity) else {
            return Vec::new();
        };
        let _guard = self.lock.lock().await;
        self.load()
            .ok()
            .and_then(|all| all.accounts.get(&key).map(|a| a.contacts.clone()))
            .unwrap_or_default()
    }

    /// Add a contact to a standalone identity. Idempotent.
    pub(crate) async fn add_contact(&self, identity: &str, contact: &str) -> Result<bool> {
        let Some(key) = local_name(identity) else {
            bail!("not a standalone identity");
        };
        let contact = contact.trim().to_ascii_lowercase();
        if contact.is_empty() {
            bail!("contact must not be empty");
        }
        let _guard = self.lock.lock().await;
        let mut all = self.load()?;
        let Some(account) = all.accounts.get_mut(&key) else {
            return Ok(false);
        };
        if account
            .contacts
            .iter()
            .any(|c| c.eq_ignore_ascii_case(&contact))
        {
            return Ok(false);
        }
        if account.contacts.len() >= CONTACT_CAP {
            bail!("contact list is full");
        }
        account.contacts.push(contact);
        all.version = 1;
        self.save(&all)?;
        Ok(true)
    }

    /// Remove a contact from a standalone identity. Idempotent.
    pub(crate) async fn remove_contact(&self, identity: &str, contact: &str) -> Result<bool> {
        let Some(key) = local_name(identity) else {
            bail!("not a standalone identity");
        };
        let contact = contact.trim().to_ascii_lowercase();
        let _guard = self.lock.lock().await;
        let mut all = self.load()?;
        let Some(account) = all.accounts.get_mut(&key) else {
            return Ok(false);
        };
        let before = account.contacts.len();
        account.contacts.retain(|c| !c.eq_ignore_ascii_case(&contact));
        let changed = account.contacts.len() != before;
        if changed {
            all.version = 1;
            self.save(&all)?;
        }
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "rw-xfire-local-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[tokio::test]
    async fn standalone_accounts_roundtrip() {
        let dir = dir("roundtrip");
        let store = LocalAccounts::open(&dir).unwrap();
        let identity = store.create("HenK2", "only-for-xfire").await.unwrap();
        assert_eq!(identity, "henk2@xfire.local");
        assert!(store.inner_for("henk2").await.is_some());
        assert!(store.create("henk2", "other").await.is_err(), "duplicate rejected");
        let inner = store.inner_for("henk2").await.unwrap();
        assert_eq!(
            inner,
            crate::xfire_auth::inner("henk2", "only-for-xfire").unwrap()
        );
        let challenge = crate::xfire_auth::challenge().unwrap();
        let response = openssl::hash::hash(
            openssl::hash::MessageDigest::sha1(),
            format!("{inner}{challenge}").as_bytes(),
        )
        .unwrap();
        assert!(crate::xfire_auth::verify(&inner, &challenge, &hex::encode(response)));
        // Contact list roundtrip and reciprocal cleanup on removal.
        assert!(store.add_contact(&identity, "alice@hotmail.com").await.unwrap());
        assert!(!store.add_contact(&identity, "alice@hotmail.com").await.unwrap());
        assert_eq!(store.contacts(&identity).await, vec!["alice@hotmail.com"]);
        let other = store.create("friend3", "pw").await.unwrap();
        assert!(store.add_contact(&other, &identity).await.unwrap());
        store.remove("henk2").await.unwrap();
        assert!(store.inner_for("henk2").await.is_none());
        assert_eq!(store.contacts(&other).await, Vec::<String>::new());
        assert!(is_local_identity("friend3@xfire.local"));
        assert!(!is_local_identity("friend3@hotmail.com"));
        assert_eq!(local_name("friend3@xfire.local").as_deref(), Some("friend3"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
