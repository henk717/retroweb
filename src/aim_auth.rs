//! AIM BUCP strong challenge-response. Shared credentials are password-equivalent;
//! classic AIM is unencrypted and is intended only for isolated networks.
use anyhow::{bail, Result};
use openssl::{
    hash::{hash, MessageDigest},
    memcmp,
    rand::rand_bytes,
};

/// Password-equivalent MD5 verifier for the strong (AIM 4.8+) protocol.
/// Must be stored as a secret; possession enables AIM login.
/// Existing MailStore hashes are untouched.
pub(crate) fn verifier(password: &str) -> Result<[u8; 16]> {
    if password.len() < 8
        || password.len() > 128
        || !password.is_ascii()
        || password.bytes().any(|b| b.is_ascii_control())
    {
        bail!("AIM-only password must be 8–128 printable ASCII bytes")
    }
    let hash = hash(MessageDigest::md5(), password.as_bytes())?;
    let mut out = [0; 16];
    out.copy_from_slice(&hash);
    Ok(out)
}
pub(crate) fn challenge() -> Result<String> {
    let mut random = [0u8; 16];
    rand_bytes(&mut random)?;
    Ok(hex::encode(random))
}
pub(crate) fn response(verifier: &[u8; 16], challenge: &str) -> Result<[u8; 16]> {
    if challenge.len() != 32 || !challenge.bytes().all(|c| c.is_ascii_hexdigit()) {
        bail!("invalid challenge")
    }
    let mut data = Vec::with_capacity(32 + 16 + 25);
    data.extend_from_slice(challenge.as_bytes());
    data.extend_from_slice(verifier);
    data.extend_from_slice(b"AOL Instant Messenger (SM)");
    let digest = hash(MessageDigest::md5(), &data)?;
    let mut result = [0; 16];
    result.copy_from_slice(&digest);
    Ok(result)
}
pub(crate) fn verify(verifier: &[u8; 16], challenge: &str, received: &[u8]) -> bool {
    match response(verifier, challenge) {
        Ok(expected) if received.len() == 16 => memcmp::eq(&expected, received),
        _ => false,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn known_response_and_wrong_password() {
        let key = "0123456789abcdef0123456789abcdef";
        let v = verifier("example-AIM-only-secret").unwrap();
        let digest = response(&v, key).unwrap();
        assert_eq!(hex::encode(digest), "bb72aead8db8ecd1d245d6b66f5cc8b7");
        assert!(verify(&v, key, &digest));
        assert!(!verify(&verifier("another-secret").unwrap(), key, &digest));
        assert!(!verify(&v, key, &digest[..15]));
    }
    #[test]
    fn challenge_and_validation() {
        let a = challenge().unwrap();
        let b = challenge().unwrap();
        assert_ne!(a, b);
        assert_eq!(a.len(), 32);
        assert!(verifier("short").is_err());
        assert!(verifier("password\n").is_err());
        assert!(response(&[0; 16], "bogus").is_err());
    }
}

/// Connection-scoped challenge. Ownership is consumed on every attempt, so a
/// successful or unsuccessful response cannot be replayed to this object.
/// A future listener must enforce per-peer rate limiting, issue a fresh random
/// challenge per connection, and avoid leaking whether an account exists.
pub(crate) struct PendingChallenge {
    value: String,
    issued: std::time::Instant,
    weak_response: Option<[u8; 16]>,
}
impl PendingChallenge {
    pub(crate) fn new() -> Result<Self> {
        Ok(Self {
            value: challenge()?,
            issued: std::time::Instant::now(),
            weak_response: None,
        })
    }
    pub(crate) fn with_weak(value: String, response: [u8; 16]) -> Self {
        Self { value, issued: std::time::Instant::now(), weak_response: Some(response) }
    }
    pub(crate) fn key(&self) -> &str {
        &self.value
    }
    #[cfg(test)]
    pub(crate) fn consume(self, verifier: &[u8; 16], received: &[u8]) -> bool {
        self.issued.elapsed() <= std::time::Duration::from_secs(60)
            && verify(verifier, &self.value, received)
    }
    pub(crate) fn consume_either(
        self,
        a: Option<[u8; 16]>,
        b: Option<[u8; 16]>,
        received: &[u8],
        allow_weak: bool,
    ) -> bool {
        // Compute both to avoid selecting the response path by account existence.
        let one = verify(&a.unwrap_or([0; 16]), &self.value, received) && a.is_some();
        let two = verify(&b.unwrap_or([0; 16]), &self.value, received) && b.is_some();
        let weak = allow_weak && self.weak_response.is_some_and(|expected| received.len() == 16 && memcmp::eq(&expected, received));
        self.issued.elapsed() <= std::time::Duration::from_secs(60) && (one | two | weak)
    }
}
#[cfg(test)]
mod challenge_tests {
    use super::*;
    #[test]
    fn successful_and_expired_challenges() {
        let verifier = verifier("only-for-aim").unwrap();
        let pending = PendingChallenge::new().unwrap();
        let first_response = response(&verifier, pending.key()).unwrap();
        assert!(pending.consume(&verifier, &first_response));
        let pending = PendingChallenge {
            value: challenge().unwrap(),
            issued: std::time::Instant::now() - std::time::Duration::from_secs(61),
            weak_response: None,
        };
        let response = response(&verifier, pending.key()).unwrap();
        assert!(!pending.consume(&verifier, &response));
    }
}

/// Operator-controlled AIM-specific credentials. Never stores webmail secrets.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct Credential {
    verifier: String,
    account_salt: String,
}
pub(crate) fn load_credentials(
    dir: &std::path::Path,
) -> Result<std::collections::BTreeMap<String, Credential>> {
    let p = dir.join("aim-credentials.json");
    match std::fs::read(p) {
        Ok(data) => Ok(serde_json::from_slice(&data)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Default::default()),
        Err(e) => Err(e.into()),
    }
}
pub(crate) fn store_credential(
    dir: &std::path::Path,
    email: &str,
    password: &str,
    account_salt: &str,
) -> Result<()> {
    use std::io::Write;
    let v = verifier(password)?;
    let mut all = load_credentials(dir)?;
    all.insert(
        email.to_ascii_lowercase(),
        Credential {
            verifier: hex::encode(v),
            account_salt: account_salt.to_owned(),
        },
    );
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join("aim-credentials.json.tmp");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut f = options.open(&tmp)?;
    let result = (|| -> Result<()> {
        f.write_all(&serde_json::to_vec_pretty(&all)?)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, dir.join("aim-credentials.json"))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(tmp);
    }
    result
}
pub(crate) fn lookup(dir: &std::path::Path, email: &str, account_salt: &str) -> Option<[u8; 16]> {
    let map = load_credentials(dir).ok()?;
    let entry = map.get(&email.to_ascii_lowercase())?;
    if entry.account_salt != account_salt {
        return None;
    }
    let bytes = hex::decode(&entry.verifier).ok()?;
    bytes.try_into().ok()
}
#[cfg(test)]
mod storage_tests {
    use super::*;
    #[test]
    fn enrolment_is_bound_to_account_generation() {
        let path = std::env::temp_dir().join(format!(
            "rw-aim-auth-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        store_credential(&path, "bob@aol.com", "only-for-aim", "salt-a").unwrap();
        assert_eq!(
            lookup(&path, "bob@aol.com", "salt-a"),
            Some(verifier("only-for-aim").unwrap())
        );
        assert!(lookup(&path, "bob@aol.com", "salt-b").is_none());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(path.join("aim-credentials.json"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        std::fs::remove_dir_all(path).unwrap();
    }
}

/// Derived when a real account password is presented at signup or login.
/// The MD5 is equivalent to an AIM password: protect the data directory.
#[derive(serde::Serialize, serde::Deserialize)]
struct SharedCredential {
    verifier: String,
    salt: String,
    account_hash: String,
    #[serde(default)]
    weak_challenges: Vec<WeakChallenge>,
}
#[derive(serde::Serialize, serde::Deserialize)]
struct WeakChallenge { key: String, response: String }
static SHARED_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
const WEAK_POOL_SIZE: usize = 256;
fn shared_path(dir: &std::path::Path, email: &str) -> std::path::PathBuf {
    use openssl::sha::sha256;
    dir.join("aim-shared-credentials").join(format!(
        "{}.json",
        hex::encode(sha256(email.to_ascii_lowercase().as_bytes()))
    ))
}
pub(crate) fn store_shared(
    dir: &std::path::Path,
    email: &str,
    password: &str,
    salt: &str,
    account_hash: &str,
) -> Result<()> {
    if std::env::var("RETROWEB_AIM_LISTEN").is_ok_and(|x| x.eq_ignore_ascii_case("off")) {
        return Ok(());
    }
    // Unlike the optional AIM-only CLI, do not impose its 8-byte minimum on
    // pre-existing mail accounts. AIM clients may still have their own limits.
    if password.is_empty() || password.len() > 4096 {
        bail!("mail password is outside AIM verifier limits")
    }
    let _lock = SHARED_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let digest = hash(MessageDigest::md5(), password.as_bytes())?;
    let mut weak_challenges = Vec::with_capacity(WEAK_POOL_SIZE);
    for _ in 0..WEAK_POOL_SIZE {
        let key = challenge()?;
        let mut input = Vec::with_capacity(key.len() + password.len() + 26);
        input.extend_from_slice(key.as_bytes());
        input.extend_from_slice(password.as_bytes());
        input.extend_from_slice(b"AOL Instant Messenger (SM)");
        weak_challenges.push(WeakChallenge { key, response: hex::encode(hash(MessageDigest::md5(), &input)?) });
    }
    let value = SharedCredential {
        verifier: hex::encode(digest),
        salt: salt.into(),
        account_hash: account_hash.into(),
        weak_challenges,
    };
    write_shared(dir, email, &value)
}
fn write_shared(dir: &std::path::Path, email: &str, value: &SharedCredential) -> Result<()> {
    use std::io::Write;
    let path = shared_path(dir, email);
    let parent = path.parent().unwrap();
    std::fs::create_dir_all(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
    }
    let mut random = [0u8; 12];
    rand_bytes(&mut random)?;
    let tmp = parent.join(format!(".{}.tmp", hex::encode(random)));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut f = options.open(&tmp)?;
    let result = (|| -> Result<()> {
        f.write_all(&serde_json::to_vec(&value)?)?;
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
) -> Option<[u8; 16]> {
    let value: SharedCredential =
        serde_json::from_slice(&std::fs::read(shared_path(dir, email)).ok()?).ok()?;
    if value.salt != salt || value.account_hash != account_hash {
        return None;
    }
    hex::decode(value.verifier).ok()?.try_into().ok()
}
/// Atomically reserve a precomputed weak-MD5 challenge before sending it.
/// A reserved challenge is never reused, including after a server restart.
pub(crate) fn reserve_weak(dir: &std::path::Path, email: &str, salt: &str, account_hash: &str) -> Result<Option<(String, [u8; 16])>> {
    let _lock = SHARED_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = shared_path(dir, email);
    let bytes = match std::fs::read(path) {
        Ok(v) => v,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let mut value: SharedCredential = serde_json::from_slice(&bytes)?;
    if value.salt != salt || value.account_hash != account_hash { return Ok(None); }
    let Some(item) = value.weak_challenges.pop() else { return Ok(None); };
    let response: [u8; 16] = hex::decode(item.response)?.try_into().map_err(|_| anyhow::anyhow!("invalid weak AIM verifier"))?;
    if item.key.len() != 32 || !item.key.bytes().all(|b| b.is_ascii_hexdigit()) { bail!("invalid weak AIM challenge") }
    write_shared(dir, email, &value)?;
    Ok(Some((item.key, response)))
}
#[cfg(test)]
mod shared_tests {
    use super::*;
    #[test]
    fn shared_credentials_bound_to_account_hash() {
        let dir = std::env::temp_dir().join(format!(
            "rw-aim-shared-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        store_shared(&dir, "henk@aol.com", "short", "salt", "mailhash").unwrap();
        assert_eq!(
            lookup_shared(&dir, "henk@aol.com", "salt", "mailhash"),
            Some(
                hash(MessageDigest::md5(), b"short")
                    .unwrap()
                    .as_ref()
                    .try_into()
                    .unwrap()
            )
        );
        assert!(lookup_shared(&dir, "henk@aol.com", "salt", "different").is_none());
        assert!(lookup_shared(&dir, "henk@aol.com", "different", "mailhash").is_none());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(shared_path(&dir, "henk@aol.com"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
