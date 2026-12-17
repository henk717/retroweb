//! AIM name allocation.  This is not yet connected to a listener or UI.
//!
//! Preserve allocations on disk: names already given to a user never change
//! when an account is added or removed. AIM compares names case-insensitively
//! and ignores spaces. Keep this separate from mail address normalization: a
//! legacy store might already contain both foo@aim.com and foo@aol.com.
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
struct Names {
    version: u8,
    entries: BTreeMap<String, String>,
    #[serde(default)]
    friendly: BTreeMap<String, String>,
}

pub(crate) struct AimNames {
    path: PathBuf,
    names: Names,
}

fn email_key(s: &str) -> Result<String> {
    let s = s.trim().to_ascii_lowercase();
    let (user, domain) = s
        .split_once('@')
        .context("expected a complete email address")?;
    if user.is_empty()
        || domain.is_empty()
        || domain.contains('@')
        || s.len() > 254
        || !s.is_ascii()
        || s.bytes().any(|b| b <= 32 || b == 127)
    {
        bail!("invalid email identity");
    }
    Ok(s)
}
fn aim_email_key(s: &str) -> String {
    match s.split_once('@') {
        Some((u, "aim.com")) => format!("{u}@aol.com"),
        _ => s.to_owned(),
    }
}
pub(crate) fn screen_key(s: &str) -> Option<String> {
    let s = s.trim();
    let name = match s.split_once('@') {
        Some((u, d)) if d.eq_ignore_ascii_case("aim.com") || d.eq_ignore_ascii_case("aol.com") => u,
        Some(_) => return None,
        None => s,
    };
    let mut n: String = name
        .bytes()
        .filter(|b| *b != b' ')
        .map(|b| (b as char).to_ascii_lowercase())
        .collect();
    // Accept the requested visual spelling as an alias; classic AIM clients
    // that forbid punctuation can use the equivalent alphanumeric form.
    if let Some((base, rest)) = n.split_once("-msn") {
        if !base.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
            n = format!("{base}msn{rest}");
        }
    }
    if !(3..=16).contains(&n.len())
        || !n.is_ascii()
        || !n.as_bytes()[0].is_ascii_alphabetic()
        || !n.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return None;
    }
    Some(n)
}
fn normalized_preferred(email: &str) -> String {
    let local = email.split('@').next().unwrap_or("");
    let mut prefix: String = local
        .bytes()
        .filter(u8::is_ascii_alphanumeric)
        .map(|c| (c as char).to_ascii_lowercase())
        .take(7)
        .collect();
    if !prefix
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphabetic)
    {
        prefix.insert(0, 'u');
    }
    if prefix.len() < 2 {
        prefix.push('x');
    }
    prefix.truncate(7);
    prefix
}
fn generated(email: &str, nonce: u32) -> String {
    let mut h = Sha256::new();
    h.update(b"RetroWeb AIM identity v1\0");
    h.update(email.as_bytes());
    h.update(nonce.to_be_bytes());
    let digest = h.finalize();
    format!(
        "{}{}",
        normalized_preferred(email),
        hex::encode(&digest[..4])
    )
}
impl AimNames {
    pub(crate) fn open(data_dir: &Path) -> Result<Self> {
        let path = data_dir.join("aim-screen-names.json");
        let names: Names = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .context("invalid AIM identity file; refusing to replace it")?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Names {
                version: 1,
                entries: BTreeMap::new(),
                friendly: BTreeMap::new(),
            },
            Err(e) => return Err(e.into()),
        };
        if names.version != 1 {
            bail!("unsupported AIM identity file version")
        }
        let mut used = HashSet::new();
        let mut addresses = HashSet::new();
        for (email, screen) in &names.entries {
            if email_key(email)? != *email {
                bail!("invalid persisted AIM address")
            }
            let Some(key) = screen_key(screen) else {
                bail!("invalid persisted AIM screen name")
            };
            if key != *screen || !used.insert(key) || !addresses.insert(aim_email_key(email)) {
                bail!("conflicting persisted AIM names")
            }
        }
        for (email, screen) in &names.friendly {
            if !names.entries.contains_key(email) || email == "echo@hotmail.com" {
                bail!("orphaned AIM friendly alias");
            }
            let key = screen_key(screen).context("invalid friendly AIM alias")?;
            if key != *screen || !used.insert(key) { bail!("conflicting AIM friendly alias"); }
        }
        Ok(Self { path, names })
    }
    /// Adds new identities atomically. Supply every real account and bot,
    /// not just currently online ones. Never deletes old assignments.
    pub(crate) fn reconcile<'a>(
        &mut self,
        identities: impl IntoIterator<Item = &'a str>,
    ) -> Result<()> {
        let mut emails = identities
            .into_iter()
            .map(email_key)
            .collect::<Result<Vec<_>>>()?;
        emails.sort();
        emails.dedup();
        let mut equivalent = BTreeMap::new();
        for email in self.names.entries.keys().chain(emails.iter()) {
            let key = aim_email_key(email);
            if let Some(previous) = equivalent.insert(key, email.clone()) {
                if previous != *email {
                    bail!("conflicting pre-existing @aim.com and @aol.com identities: {previous} and {email}")
                }
            }
        }
        // Allocate an available AOL screen name before derived MSN aliases.
        emails.sort_by_key(|s| {
            (
                !s.ends_with("@aol.com") && !s.ends_with("@aim.com"),
                s.clone(),
            )
        });
        let mut next = self.names.clone();
        let mut used: HashSet<String> = next.entries.values().chain(next.friendly.values()).cloned().collect();
        // Preserve previously allocated screen names. When the built-in echo
        // bot already has its old generated name, reserve its short alias so a
        // later signup cannot silently take over existing echo conversations.
        let echo_is_present = emails.iter().any(|e| e == "echo@hotmail.com")
            || next.entries.contains_key("echo@hotmail.com");
        let echo_preexisting = next.entries.contains_key("echo@hotmail.com");
        if echo_is_present && echo_preexisting && !used.contains("echo") {
            used.insert("echo".to_owned());
        }
        for email in emails {
            if next.entries.contains_key(&email) {
                continue;
            }
            let preferred = if email == "echo@hotmail.com" {
                Some("echo".to_owned())
            } else if email.ends_with("@aol.com") || email.ends_with("@aim.com") {
                screen_key(email.split('@').next().unwrap_or(""))
            } else {
                None
            };
            let name = if let Some(name) = preferred.filter(|name| !used.contains(name)) {
                name
            } else {
                (0..100000u32)
                    .map(|i| generated(&email, i))
                    .find(|name| !used.contains(name))
                    .context("could not allocate unique AIM name")?
            };
            used.insert(name.clone());
            next.entries.insert(email, name);
        }
        // Allocate readable, persistent secondary aliases for MSN identities.
        // Old hash-based names remain the primary mapping and continue to work.
        for email in next.entries.keys() {
            if email == "echo@hotmail.com" || next.friendly.contains_key(email)
                || !(email.ends_with("@hotmail.com") || email.ends_with("@msn.com")) { continue; }
            let local = email.split('@').next().unwrap_or("");
            let mut base: String = local.bytes().filter(u8::is_ascii_alphanumeric)
                .map(|b| (b as char).to_ascii_lowercase()).collect();
            if !base.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) { base.insert(0, 'u'); }
            if base.is_empty() { base.push('u'); }
            let candidate = (0..100000u32).map(|i| {
                let suffix = if i == 0 { "msn".to_owned() } else { format!("msn{i}") };
                format!("{}{}", &base[..base.len().min(16-suffix.len())], suffix)
            }).find(|candidate| !used.contains(candidate)).context("could not allocate friendly MSN AIM name")?;
            used.insert(candidate.clone());
            next.friendly.insert(email.clone(), candidate);
        }
        if next.entries != self.names.entries || next.friendly != self.names.friendly {
            let data = serde_json::to_vec_pretty(&next)?;
            let parent = self.path.parent().context("missing AIM data directory")?;
            std::fs::create_dir_all(parent)?;
            let tmp = self.path.with_extension("json.tmp");
            std::fs::write(&tmp, data)?;
            std::fs::rename(&tmp, &self.path)?;
            self.names = next;
        }
        Ok(())
    }
    pub(crate) fn screen_name(&self, email: &str) -> Option<&str> {
        let email = email_key(email).ok()?;
        let equiv = aim_email_key(&email);
        self.names
            .entries
            .iter()
            .find(|(e, _)| aim_email_key(e) == equiv)
            .map(|(_, s)| s.as_str())
    }
    pub(crate) fn friendly_name(&self, email: &str) -> Option<&str> {
        let key = email_key(email).ok()?;
        if key == "echo@hotmail.com" && self.email("echo") == Some("echo@hotmail.com") {
            return Some("echo");
        }
        self.names.friendly.get(&key).map(String::as_str)
    }
    /// Preferred presentation for new incoming conversations. Primary names
    /// remain allocated and valid for contacts saved by older releases.
    pub(crate) fn display_name(&self, email: &str) -> Option<String> {
        if let Some(friendly) = self.friendly_name(email) {
            let mut display = friendly.to_string();
            if let Some(pos) = display.rfind("msn") {
                if display[pos + 3..].bytes().all(|b| b.is_ascii_digit()) {
                    display.replace_range(pos..pos + 3, "MSN");
                }
            }
            return Some(display);
        }
        self.screen_name(email).map(str::to_owned)
    }
    /// Substring search over allocated names only (never emails). Used by the
    /// Xfire UserLookup message; results are screen names, no addresses.
    pub(crate) fn search_names(&self, query: &str, limit: usize) -> Vec<String> {
        let query = query.trim().to_ascii_lowercase();
        if query.len() < 2 || query.len() > 16 {
            return Vec::new();
        }
        let mut out: Vec<String> = self
            .names
            .entries
            .values()
            .chain(self.names.friendly.values())
            .filter(|name| name.contains(&query))
            .cloned()
            .collect();
        out.sort();
        out.dedup();
        out.truncate(limit);
        out
    }
    pub(crate) fn email(&self, name: &str) -> Option<&str> {
        let key = screen_key(name)?;
        self.names
            .entries
            .iter()
            .find(|(_, s)| **s == key)
            .map(|(e, _)| e.as_str())
            .or_else(|| self.names.friendly.iter().find(|(_, value)| **value == key).map(|(email, _)| email.as_str()))
            // Existing installations retain the generated primary alias; add
            // echo as a secondary name only if it isn't already allocated.
            .or_else(|| {
                if key == "echo" {
                    self.names.entries.get_key_value("echo@hotmail.com").map(|(email, _)| email.as_str())
                } else { None }
            })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "retroweb-aim-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&p).unwrap();
        p
    }
    #[test]
    fn builtin_echo_alias_is_stable_and_does_not_steal_existing_identity() {
        let p = dir("echo");
        let mut names = AimNames::open(&p).unwrap();
        names.reconcile(["echo@hotmail.com", "henk@aol.com"]).unwrap();
        assert_eq!(names.email("echo"), Some("echo@hotmail.com"));
        assert_eq!(names.email("echo@aol.com"), Some("echo@hotmail.com"));
        names.reconcile(["echo@hotmail.com", "echo@aol.com"]).unwrap();
        assert_eq!(names.email("echo"), Some("echo@hotmail.com"));
        assert_ne!(names.screen_name("echo@aol.com"), Some("echo"));
        std::fs::remove_dir_all(&p).unwrap();
        let p = dir("echo-existing");
        let mut names = AimNames::open(&p).unwrap();
        names.reconcile(["echo@aol.com"]).unwrap();
        names.reconcile(["echo@aol.com", "echo@hotmail.com"]).unwrap();
        assert_eq!(names.email("echo"), Some("echo@aol.com"));
        assert_ne!(names.screen_name("echo@hotmail.com"), Some("echo"));
        std::fs::remove_dir_all(&p).unwrap();
    }
    #[test]
    fn old_generated_echo_name_remains_valid_and_short_alias_reserved() {
        let p = dir("echo-migrate");
        std::fs::write(p.join("aim-screen-names.json"), r#"{"version":1,"entries":{"echo@hotmail.com":"echo733803d3"}}"#).unwrap();
        let mut names = AimNames::open(&p).unwrap();
        names.reconcile(["echo@hotmail.com", "echo@aol.com"]).unwrap();
        assert_eq!(names.email("echo733803d3"), Some("echo@hotmail.com"));
        assert_eq!(names.email("echo"), Some("echo@hotmail.com"));
        assert_ne!(names.screen_name("echo@aol.com"), Some("echo"));
        drop(names);
        let names = AimNames::open(&p).unwrap();
        assert_eq!(names.email("echo"), Some("echo@hotmail.com"));
        std::fs::remove_dir_all(&p).unwrap();
    }
    #[test]
    fn the_readable_alias_is_the_one_every_wire_presents() {
        // The AIM buddy list, the Xfire contact list and the Messenger
        // bridge all show the readable `msn` suffixed alias, while the
        // generated primary name stays valid for signing in.
        let p = dir("alias-presentation");
        let mut names = AimNames::open(&p).unwrap();
        names
            .reconcile(["alice@hotmail.com", "bob@aol.com", "carol@aol.com"])
            .unwrap();
        let primary = names.screen_name("alice@hotmail.com").unwrap().to_owned();
        assert!(primary.starts_with("alice") && primary != "alice");
        let display = names.display_name("alice@hotmail.com").unwrap();
        assert_eq!(display, "aliceMSN");
        // The friendly alias is what the display name is built from, and it
        // resolves back to the identity.
        assert_eq!(names.email(&display), Some("alice@hotmail.com"));
        assert_eq!(names.email(&primary), Some("alice@hotmail.com"));
        // An identity without a friendly alias is presented under its
        // primary name.
        assert_eq!(names.display_name("bob@aol.com"), Some("bob".to_owned()));
        drop(names);
        let names = AimNames::open(&p).unwrap();
        assert_eq!(names.display_name("alice@hotmail.com"), Some("aliceMSN".to_owned()));
        std::fs::remove_dir_all(p).unwrap();
    }

    #[test]
    fn readable_msn_aliases_are_unique_persistent_and_keep_old_names() {        let p = dir("friendly-msn");
        std::fs::write(p.join("aim-screen-names.json"), r#"{"version":1,"entries":{"alice@hotmail.com":"alice0d582c4b"}}"#).unwrap();
        let mut names = AimNames::open(&p).unwrap();
        names.reconcile(["alice@hotmail.com", "alice@aol.com", "a_lice@hotmail.com", "robot@msn.com"]).unwrap();
        assert_eq!(names.email("alice0d582c4b"), Some("alice@hotmail.com"));
        let alias=names.friendly_name("alice@hotmail.com").unwrap().to_owned();
        assert_eq!(names.email(&alias), Some("alice@hotmail.com"));
        let first=names.friendly_name("a_lice@hotmail.com").unwrap().to_owned();
        assert_ne!(alias,first);
        assert_eq!(names.email("robot-msn"), Some("robot@msn.com"));
        assert_eq!(names.display_name("robot@msn.com"), Some("robotMSN".to_owned()));
        names.reconcile(["robotmsn@aol.com"]).unwrap();
        assert_ne!(names.screen_name("robotmsn@aol.com"),Some("robotmsn"));
        drop(names);
        let names=AimNames::open(&p).unwrap();
        assert_eq!(names.friendly_name("alice@hotmail.com"),Some(alias.as_str()));
        assert_eq!(names.friendly_name("a_lice@hotmail.com"),Some(first.as_str()));
        assert_eq!(names.email("robot-msn"), Some("robot@msn.com"));
        std::fs::remove_dir_all(p).unwrap();
    }
    #[test]
    fn allocation_stable_and_normalizes_screen_names() {
        let p = dir("stable");
        let mut n = AimNames::open(&p).unwrap();
        n.reconcile([
            "alice@hotmail.com",
            "Alice@aol.com",
            "a_lice@hotmail.com",
            "robot@msn.com",
        ])
        .unwrap();
        assert_eq!(n.screen_name("alice@aim.com"), Some("alice"));
        let a = n.screen_name("alice@hotmail.com").unwrap().to_owned();
        assert_ne!(a, "alice");
        assert_eq!(n.email("A Li Ce"), Some("alice@aol.com"));
        assert_eq!(n.email("Alice@AIM.COM"), Some("alice@aol.com"));
        n.reconcile(["alice@hotmail.com", "ALICE@aol.com", "new@hotmail.com"])
            .unwrap();
        drop(n);
        let n = AimNames::open(&p).unwrap();
        assert_eq!(n.screen_name("ALICE@HOTMAIL.COM"), Some(a.as_str()));
        assert!(n.screen_name("a_lice@hotmail.com").is_some());
        std::fs::remove_dir_all(p).unwrap();
    }
    #[test]
    fn rejects_existing_aim_aol_collision_without_changing_store() {
        let p = dir("collision");
        let mut n = AimNames::open(&p).unwrap();
        n.reconcile(["first@aol.com"]).unwrap();
        let before = std::fs::read(&n.path).unwrap();
        assert!(n.reconcile(["first@aol.com", "first@aim.com"]).is_err());
        assert_eq!(before, std::fs::read(&n.path).unwrap());
        std::fs::remove_dir_all(p).unwrap();
    }
    #[test]
    fn corrupt_persisted_file_is_not_replaced() {
        let p = dir("broken");
        let f = p.join("aim-screen-names.json");
        std::fs::write(&f, b"oops").unwrap();
        assert!(AimNames::open(&p).is_err());
        assert_eq!(std::fs::read(&f).unwrap(), b"oops");
        std::fs::remove_dir_all(p).unwrap();
    }
    #[test]
    fn corrupt_or_duplicate_mappings_fail_closed() {
        let p = dir("duplicates");
        let f = p.join("aim-screen-names.json");
        std::fs::write(
            &f,
            br#"{"version":1,"entries":{"a@aol.com":"same","b@aol.com":"same"}}"#,
        )
        .unwrap();
        assert!(AimNames::open(&p).is_err());
        std::fs::remove_dir_all(p).unwrap();
    }
    #[test]
    fn names_are_bounded_and_reject_wrong_domains() {
        assert!(screen_key("ab").is_none());
        assert!(screen_key("A.B").is_none());
        assert!(screen_key("Alice@evil.com").is_none());
        assert!(screen_key("Alice@aim.com").is_some());
        assert!(generated("42@x.example", 0).len() <= 16);
    }
}
