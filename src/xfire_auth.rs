//! Xfire password verification using the client's published SHA-1 chain.
//!
//! The stock client proves knowledge of the password as hex(sha1(inner +
//! salt)), where inner = hex(sha1(username + password + "UltimateArena")).
//! The salt arrives in the LoginChallenge message, so the chain functions as
//! a per-connection challenge-response. `inner` is password-equivalent for
//! Xfire: protect it like a password. The transport is unencrypted; only use
//! isolated networks with throwaway passwords, as with AIM/OSCAR.
use anyhow::{bail, Context, Result};
use openssl::{
    hash::{hash, MessageDigest},
    memcmp,
    rand::rand_bytes,
};

const SUFFIX: &[u8] = b"UltimateArena";
const HEX: usize = 40;
const CHALLENGE_HEX: usize = 32;
const MAX_PASSWORD: usize = 128;

/// hex(sha1(name + password + "UltimateArena")) — the stable per-account,
/// per-name secret the client can derive at any time.
pub(crate) fn inner(name: &str, password: &str) -> Result<String> {
    if password.is_empty() || password.len() > MAX_PASSWORD {
        bail!("Xfire password must be 1-128 bytes");
    }
    let mut data = Vec::with_capacity(name.len() + password.len() + SUFFIX.len());
    data.extend_from_slice(name.as_bytes());
    data.extend_from_slice(password.as_bytes());
    data.extend_from_slice(SUFFIX);
    Ok(hex::encode(hash(MessageDigest::sha1(), &data)?))
}
/// A fresh challenge to place in the LoginChallenge message.
pub(crate) fn challenge() -> Result<String> {
    let mut random = [0u8; 16];
    rand_bytes(&mut random)?;
    Ok(hex::encode(random))
}
/// Verify a client response against a stored inner secret. The salt is what
/// the server placed in the LoginChallenge; it is single-use and stored by
/// the session, never reused from disk.
pub(crate) fn verify(inner: &str, salt: &str, received: &str) -> bool {
    if inner.len() != HEX
        || !inner.bytes().all(|b| b.is_ascii_hexdigit())
        || salt.len() != CHALLENGE_HEX
        || !salt.bytes().all(|b| b.is_ascii_hexdigit())
        || received.len() != HEX
        || !received.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return false;
    }
    let digest = match hash(MessageDigest::sha1(), format!("{inner}{salt}").as_bytes()) {
        Ok(d) => d,
        Err(_) => return false,
    };
    let expected = hex::encode(digest);
    memcmp::eq(expected.as_bytes(), received.as_bytes())
}
/// Normalize the Xfire login name for comparison.
pub(crate) fn name_key(name: &str) -> Option<String> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed.len() > 32
        || !trimmed.is_ascii()
        || !trimmed.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return None;
    }
    Some(trimmed.to_ascii_lowercase())
}
/// Same-name check for the stored verifier: Xfire verifiers are bound to the
/// exact login name.
pub(crate) fn name_matches(stored: &str, received: &str) -> bool {
    name_key(stored).is_some_and(|a| name_key(received).is_some_and(|b| a == b))
}

/// Operator-controlled Xfire-specific credentials, mirroring aim-credentials.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct Credential {
    name: String,
    inner: String,
    account_salt: String,
}
pub(crate) fn load_credentials(
    dir: &std::path::Path,
) -> Result<std::collections::BTreeMap<String, Credential>> {
    match std::fs::read(dir.join("xfire-credentials.json")) {
        Ok(data) => Ok(serde_json::from_slice(&data)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Default::default()),
        Err(e) => Err(e.into()),
    }
}
pub(crate) fn store_credential(
    dir: &std::path::Path,
    email: &str,
    name: &str,
    password: &str,
    account_salt: &str,
) -> Result<()> {
    if !password.is_ascii() || password.bytes().any(|b| b <= 32 || b == 127) {
        bail!("Xfire enroll password must be printable ASCII");
    }
    let inner = inner(name, password)?;
    let mut all = load_credentials(dir)?;
    all.insert(
        email.to_ascii_lowercase(),
        Credential {
            name: name.to_ascii_lowercase(),
            inner,
            account_salt: account_salt.to_owned(),
        },
    );
    write_private(dir, "xfire-credentials.json", &serde_json::to_vec_pretty(&all)?)
}
pub(crate) fn lookup(
    dir: &std::path::Path,
    email: &str,
    account_salt: &str,
) -> Option<(String, String)> {
    let map = load_credentials(dir).ok()?;
    let entry = map.get(&email.to_ascii_lowercase())?;
    if entry.account_salt != account_salt {
        return None;
    }
    Some((entry.name.clone(), entry.inner.clone()))
}

/// Shared credential derived from the mail password at webmail/Passport
/// sign-in, mirroring aim-shared-credentials. The inner secret is stored per
/// login name; the mail salted hash binds it to this account generation.
#[derive(serde::Serialize, serde::Deserialize)]
struct SharedCredential {
    name: String,
    inner: String,
    salt: String,
    account_hash: String,
}
fn shared_path(dir: &std::path::Path, email: &str) -> std::path::PathBuf {
    use openssl::sha::sha256;
    dir.join("xfire-shared-credentials").join(format!(
        "{}.json",
        hex::encode(sha256(email.to_ascii_lowercase().as_bytes()))
    ))
}
/// Resolve (and lazily allocate) the Xfire login name for an account and
/// derive the shared credential from the mail password. The name is the
/// account's allocated AIM screen name, which already satisfies the Xfire
/// name rules; without an allocation there is no usable name, so this is a
/// no-op for unknown accounts.
pub(crate) fn store_shared_for_email(
    dir: &std::path::Path,
    email: &str,
    password: &str,
    salt: &str,
    account_hash: &str,
) -> Result<()> {
    let mut names = crate::aim_identity::AimNames::open(dir)?;
    names.reconcile(std::iter::once(email))?;
    let Some(name) = names.screen_name(email).map(str::to_owned) else {
        bail!("Xfire name could not be allocated for this account")
    };
    store_shared(dir, email, &name, password, salt, account_hash)
}
pub(crate) fn store_shared(
    dir: &std::path::Path,
    email: &str,
    name: &str,
    password: &str,
    salt: &str,
    account_hash: &str,
) -> Result<()> {
    if std::env::var("RETROWEB_XFIRE_LISTEN").is_ok_and(|x| x.eq_ignore_ascii_case("off")) {
        return Ok(());
    }
    if password.is_empty() || password.len() > MAX_PASSWORD {
        bail!("mail password is outside Xfire verifier limits");
    }
    let value = SharedCredential {
        name: name.to_ascii_lowercase(),
        inner: inner(name, password)?,
        salt: salt.to_owned(),
        account_hash: account_hash.to_owned(),
    };
    let json = serde_json::to_vec(&value)?;
    let path = shared_path(dir, email);
    let parent = path.parent().context("invalid shared credential path")?;
    std::fs::create_dir_all(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
    }
    let mut random = [0u8; 12];
    rand_bytes(&mut random)?;
    let tmp = parent.join(format!(".{}.tmp", hex::encode(random)));
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut f = options.open(&tmp)?;
    let result = (|| -> Result<()> {
        f.write_all(&json)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, &path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(tmp);
    }
    result
}
pub(crate) fn lookup_shared(
    dir: &std::path::Path,
    email: &str,
    salt: &str,
    account_hash: &str,
) -> Option<(String, String)> {
    let value: SharedCredential =
        serde_json::from_slice(&std::fs::read(shared_path(dir, email)).ok()?).ok()?;
    if value.salt != salt || value.account_hash != account_hash {
        return None;
    }
    Some((value.name.clone(), value.inner.clone()))
}

fn write_private(dir: &std::path::Path, file: &str, json: &[u8]) -> Result<()> {
    use std::io::Write;
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".{file}.tmp-{}", std::process::id()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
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
        std::fs::rename(&tmp, dir.join(file))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifier_matches_published_chain() {
        // Recompute the documented chain independently of verify().
        let inner = inner("henk", "correct horse battery staple").unwrap();
        let a = hash(
            MessageDigest::sha1(),
            b"henkcorrect horse battery stapleUltimateArena",
        )
        .unwrap();
        assert_eq!(inner, hex::encode(a));
        let salt = challenge().unwrap();
        let response = hex::encode(hash(MessageDigest::sha1(), format!("{inner}{salt}").as_bytes()).unwrap());
        assert!(verify(&inner, &salt, &response));
        assert!(!verify(&inner, &salt, &inner));
        assert!(!verify(&inner, &challenge().unwrap(), &response));
        assert!(!verify(&inner, &salt, "zz"));
    }

    #[test]
    fn challenge_and_name_rules() {
        assert_ne!(challenge().unwrap(), challenge().unwrap());
        assert_eq!(challenge().unwrap().len(), CHALLENGE_HEX);
        assert_eq!(name_key("  Henk_2-3 "), Some("henk_2-3".into()));
        assert!(name_key("").is_none());
        assert!(name_key("has space").is_none());
        assert!(name_matches("Henk", "henk"));
        assert!(!name_matches("henk", "henri"));
    }

    #[test]
    fn credentials_roundtrip_and_binding() {
        let dir = std::env::temp_dir().join(format!(
            "rw-xfire-auth-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        store_credential(&dir, "HenK@aol.com", "henk", "only-for-xfire", "salt-a").unwrap();
        let (name, stored) = lookup(&dir, "henk@aol.com", "salt-a").unwrap();
        assert_eq!(name, "henk");
        assert_eq!(stored, inner("henk", "only-for-xfire").unwrap());
        assert!(lookup(&dir, "henk@aol.com", "salt-b").is_none());
        store_shared(&dir, "henk@aol.com", "henk", "only-for-xfire", "salt-a", "mailhash").unwrap();
        let (name, stored) = lookup_shared(&dir, "henk@aol.com", "salt-a", "mailhash").unwrap();
        assert_eq!(name, "henk");
        assert_eq!(stored, inner("henk", "only-for-xfire").unwrap());
        assert!(lookup_shared(&dir, "henk@aol.com", "salt-b", "mailhash").is_none());
        assert!(lookup_shared(&dir, "henk@aol.com", "salt-a", "other-hash").is_none());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(dir.join("xfire-credentials.json")).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(std::fs::metadata(dir.join("xfire-shared-credentials")).unwrap().permissions().mode() & 0o777, 0o700);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
