//! Local CA and per-host TLS server certificates for HTTPS interception.
//!
//! The CA private key never leaves the RetroWeb data directory. Only the DER-encoded
//! public root certificate is exposed to proxy clients for explicit installation.

use std::collections::HashMap;
use std::fs;
use std::net::IpAddr;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{bail, Context, Result};
use openssl::asn1::{Asn1Integer, Asn1Time};
use openssl::bn::BigNum;
use openssl::hash::MessageDigest;
use openssl::pkey::{PKey, Private};
use openssl::provider::Provider;
use openssl::rsa::Rsa;
use openssl::ssl::{SslAcceptor, SslMethod, SslSessionCacheMode, SslVersion};
use openssl::x509::extension::{
    AuthorityKeyIdentifier, BasicConstraints, ExtendedKeyUsage, KeyUsage, SubjectAlternativeName,
    SubjectKeyIdentifier,
};
use openssl::x509::{X509NameBuilder, X509Ref, X509};
use openssl_sys::SSL_METHOD;

const CA_COMMON_NAME: &str = "RetroWeb Local HTTPS CA";
// UTCTime ends in 2049. Prefer its legacy-compatible representation until
// renewal is necessary; afterwards X.509 mandates GeneralizedTime.
const LEGACY_CERT_END: &str = "491231235959Z";
const CERT_START: &str = "700101000000Z";
const RENEW_BEFORE_DAYS: u32 = 365;

fn root_expiry() -> Result<Asn1Time> {
    let legacy_end = Asn1Time::from_str_x509(LEGACY_CERT_END)?;
    let renewal_window = Asn1Time::days_from_now(RENEW_BEFORE_DAYS)?;
    if legacy_end.compare(&renewal_window)? == std::cmp::Ordering::Greater {
        Ok(legacy_end)
    } else {
        Ok(Asn1Time::days_from_now(20 * 365)?)
    }
}

unsafe extern "C" {
    fn SSLv3_server_method() -> *const SSL_METHOD;
}

pub struct MitmAuthority {
    root_key: PKey<Private>,
    root_cert: X509,
    root_der: Vec<u8>,
    fingerprint_sha256: String,
    host_key: PKey<Private>,
    _default_provider: Provider,
    _legacy_provider: Provider,
    acceptors: Mutex<HashMap<String, Arc<SslAcceptor>>>,
    next_serial: AtomicU64,
}

impl MitmAuthority {
    pub fn load_or_create(data_dir: &Path) -> Result<Self> {
        let cert_dir = data_dir.join("https-ca");
        fs::create_dir_all(&cert_dir)
            .with_context(|| format!("creating HTTPS CA directory {}", cert_dir.display()))?;
        let key_path = cert_dir.join("ca-key.pem");
        let cert_path = cert_dir.join("ca-cert.pem");

        let (root_key, root_cert) = match (key_path.exists(), cert_path.exists()) {
            (true, true) => {
                let key = PKey::private_key_from_pem(&fs::read(&key_path).with_context(|| {
                    format!("reading HTTPS CA private key {}", key_path.display())
                })?)
                .context("parsing HTTPS CA private key")?;
                let cert = X509::from_pem(&fs::read(&cert_path).with_context(|| {
                    format!("reading HTTPS CA certificate {}", cert_path.display())
                })?)
                .context("parsing HTTPS CA certificate")?;
                if !cert.public_key()?.public_eq(&key) {
                    bail!("HTTPS CA certificate and private key do not match");
                }
                let renewal_window = Asn1Time::days_from_now(RENEW_BEFORE_DAYS)?;
                if cert.not_after().compare(&renewal_window)? != std::cmp::Ordering::Greater {
                    let renewed = create_root_certificate(&key)?;
                    let tmp = cert_dir.join("ca-cert-renewal.pem");
                    fs::write(&tmp, renewed.to_pem()?)?;
                    fs::rename(&tmp, &cert_path)?;
                    tracing::warn!("RetroWeb HTTPS CA renewed with its existing key. Reinstall the updated public CA certificate on clients if required.");
                    (key, renewed)
                } else {
                    (key, cert)
                }
            }
            (false, false) => {
                let key = PKey::from_rsa(Rsa::generate(2048).context("generating HTTPS CA RSA key")?)?;
                let cert = create_root_certificate(&key)?;
                fs::write(&key_path, key.private_key_to_pem_pkcs8()?)
                    .with_context(|| format!("writing HTTPS CA private key {}", key_path.display()))?;
                set_private_file_permissions(&key_path)?;
                fs::write(&cert_path, cert.to_pem()?)
                    .with_context(|| format!("writing HTTPS CA certificate {}", cert_path.display()))?;
                (key, cert)
            }
            _ => bail!(
                "incomplete HTTPS CA files in {}; restore both ca-key.pem and ca-cert.pem, or move the directory aside to create a new CA",
                cert_dir.display()
            ),
        };

        let _default_provider = Provider::try_load(None, "default", true)
            .context("loading OpenSSL default provider")?;
        let _legacy_provider = Provider::try_load(None, "legacy", true)
            .context("loading OpenSSL legacy provider for vintage cipher suites")?;
        let root_der = root_cert
            .to_der()
            .context("encoding HTTPS CA certificate")?;
        let digest = root_cert.digest(MessageDigest::sha256())?;
        let fingerprint_sha256 = digest
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(":");
        let host_key =
            PKey::from_rsa(Rsa::generate(2048).context("generating HTTPS leaf RSA key")?)?;

        Ok(Self {
            root_key,
            root_cert,
            root_der,
            fingerprint_sha256,
            host_key,
            _default_provider,
            _legacy_provider,
            acceptors: Mutex::new(HashMap::new()),
            next_serial: AtomicU64::new(2),
        })
    }

    pub fn ca_certificate_der(&self) -> &[u8] {
        &self.root_der
    }

    pub fn fingerprint_sha256(&self) -> &str {
        &self.fingerprint_sha256
    }

    pub fn acceptor_for_host(
        &self,
        host: &str,
        allow_sslv3: bool,
        sslv3_only: bool,
    ) -> Result<Arc<SslAcceptor>> {
        let host = normalize_certificate_host(host)?;
        self.acceptor_for_name(host, None, allow_sslv3, sslv3_only)
    }

    #[cfg(feature = "ssl40")]
    pub fn export_identity(&self, host: &str, unknown_host: bool) -> Result<(Vec<u8>, Vec<u8>)> {
        let (name, ip) = if unknown_host {
            ("*".to_string(), Some(host.parse::<IpAddr>().context("unknown HTTPS destination is not an IP")?))
        } else {
            (normalize_certificate_host(host)?, None)
        };
        let serial = self.next_serial.fetch_add(1, Ordering::Relaxed);
        let leaf = create_host_certificate(&self.root_key, &self.root_cert, &self.host_key, &name, ip, serial)?;
        Ok((leaf.to_der()?, self.host_key.private_key_to_der()?))
    }

    /// Experimental fallback for transparent HTTPS when DNS and SNI provide no name.
    /// A bare * is not a standards-valid universal hostname and may be rejected.
    pub fn acceptor_for_unknown_host(
        &self,
        destination_ip: &str,
        allow_sslv3: bool,
        sslv3_only: bool,
    ) -> Result<Arc<SslAcceptor>> {
        let ip: IpAddr = destination_ip.parse().context("unknown-host destination is not an IP address")?;
        self.acceptor_for_name("*".to_string(), Some(ip), allow_sslv3, sslv3_only)
    }

    fn acceptor_for_name(
        &self,
        host: String,
        fallback_ip: Option<IpAddr>,
        allow_sslv3: bool,
        sslv3_only: bool,
    ) -> Result<Arc<SslAcceptor>> {
        let cache_key = format!("{host}|ip={fallback_ip:?}|sslv3={allow_sslv3}|sslv3_only={sslv3_only}");
        let mut acceptors = self
            .acceptors
            .lock()
            .expect("HTTPS acceptor cache poisoned");
        if let Some(acceptor) = acceptors.get(&cache_key) {
            return Ok(acceptor.clone());
        }

        let serial = self.next_serial.fetch_add(1, Ordering::Relaxed);
        let leaf = create_host_certificate(
            &self.root_key,
            &self.root_cert,
            &self.host_key,
            &host,
            fallback_ip,
            serial,
        )?;
        let method = if allow_sslv3 && sslv3_only {
            // OpenSSL's TLS_server_method starts at TLS 1.0 even when SSLv3 was
            // compiled in. Use the dedicated SSLv3 method for legacy ClientHellos.
            let method = unsafe { SSLv3_server_method() };
            if method.is_null() {
                bail!("OpenSSL SSLv3 server method is unavailable in this build");
            }
            unsafe { SslMethod::from_ptr(method) }
        } else {
            SslMethod::tls_server()
        };
        let mut builder =
            SslAcceptor::mozilla_intermediate(method).context("creating TLS server acceptor")?;
        // Be explicit for vintage IE clients: Apache's mod_ssl FAQ documents IE
        // versions that only work when TLS session reuse is available.
        builder.set_session_cache_mode(SslSessionCacheMode::SERVER);
        builder
            .set_session_id_context(b"retroweb-vintage-https")
            .context("enabling vintage-client TLS session resumption")?;
        builder.set_security_level(0);
        builder
            .set_private_key(&self.host_key)
            .context("setting HTTPS leaf private key")?;
        builder
            .set_certificate(&leaf)
            .context("setting HTTPS leaf certificate")?;
        builder
            .check_private_key()
            .context("checking HTTPS leaf key pair")?;
        let minimum_protocol = if allow_sslv3 && sslv3_only {
            SslVersion::SSL3
        } else {
            SslVersion::TLS1
        };
        builder
            .set_min_proto_version(Some(minimum_protocol))
            .context("setting the minimum protocol for vintage browsers")?;
        // Some IE 5 builds offer RC4-MD5 but not RC4-SHA. OpenSSL classifies
        // RC4-MD5 as MEDIUM, so HIGH alone does not include it.
        // IE 5-era suites can require algorithms modern OpenSSL security levels reject.
        // Scope this downgrade to the browser-facing proxy leg; upstream requests remain
        // handled by the normal modern HTTPS client.
        builder
            .set_cipher_list("RC4-SHA:RC4-MD5:AES128-SHA:AES256-SHA:DES-CBC3-SHA:HIGH:@SECLEVEL=0")
            .context("enabling legacy TLS cipher compatibility")?;

        let acceptor = Arc::new(builder.build());
        acceptors.insert(cache_key, acceptor.clone());
        Ok(acceptor)
    }
}

fn create_root_certificate(key: &PKey<Private>) -> Result<X509> {
    create_root_certificate_until(key, root_expiry()?.as_ref())
}

fn create_root_certificate_until(key: &PKey<Private>, expiration: &openssl::asn1::Asn1TimeRef) -> Result<X509> {
    let mut name = X509NameBuilder::new()?;
    name.append_entry_by_text("CN", CA_COMMON_NAME)?;
    name.append_entry_by_text("O", "RetroWeb")?;
    let name = name.build();

    let mut builder = X509::builder()?;
    builder.set_version(2)?;
    let mut random = [0u8; 16];
    openssl::rand::rand_bytes(&mut random)?;
    random[0] &= 0x7f;
    random[0] |= 1;
    let serial = BigNum::from_slice(&random)?.to_asn1_integer()?;
    builder.set_serial_number(&serial)?;
    builder.set_subject_name(&name)?;
    builder.set_issuer_name(&name)?;
    builder.set_pubkey(key)?;
    builder.set_not_before(Asn1Time::from_str_x509(CERT_START)?.as_ref())?;
    builder.set_not_after(expiration)?;
    builder.append_extension(BasicConstraints::new().critical().ca().pathlen(0).build()?)?;
    builder.append_extension(
        KeyUsage::new()
            .critical()
            .key_cert_sign()
            .crl_sign()
            .build()?,
    )?;
    let subject_key_id = {
        let context = builder.x509v3_context(None, None);
        SubjectKeyIdentifier::new().build(&context)?
    };
    builder.append_extension(subject_key_id)?;
    builder.sign(key, MessageDigest::sha1())?;
    Ok(builder.build())
}

fn create_host_certificate(
    root_key: &PKey<Private>,
    root_cert: &X509Ref,
    host_key: &PKey<Private>,
    host: &str,
    fallback_ip: Option<IpAddr>,
    serial: u64,
) -> Result<X509> {
    let mut subject = X509NameBuilder::new()?;
    subject.append_entry_by_text("CN", host)?;
    let subject = subject.build();

    let mut builder = X509::builder()?;
    builder.set_version(2)?;
    let serial_number = serial_number(serial)?;
    builder.set_serial_number(&serial_number)?;
    builder.set_subject_name(&subject)?;
    builder.set_issuer_name(root_cert.subject_name())?;
    builder.set_pubkey(host_key)?;
    builder.set_not_before(Asn1Time::from_str_x509(CERT_START)?.as_ref())?;
    builder.set_not_after(root_cert.not_after())?;

    builder.append_extension(BasicConstraints::new().critical().build()?)?;
    builder.append_extension(
        KeyUsage::new()
            .critical()
            .digital_signature()
            .key_encipherment()
            .build()?,
    )?;
    builder.append_extension(ExtendedKeyUsage::new().server_auth().build()?)?;
    let (san_extension, subject_key_id, authority_key_id) = {
        let context = builder.x509v3_context(Some(root_cert), None);
        let mut san = SubjectAlternativeName::new();
        if host.parse::<IpAddr>().is_ok() {
            san.ip(host);
        } else {
            san.dns(host);
        }
        // Experimental broad suffixes: only used when neither DNS nor SNI
        // identified the destination. Standards-conforming clients may reject
        // these public-suffix wildcards; they match only one label if accepted.
        if host == "*" {
            for name in ["*.com", "*.net", "*.org", "*.edu", "*.gov", "*.io", "*.co.uk", "*.msn.com", "*.passport.com", "login.passport.com"] {
                san.dns(name);
            }
        }
        // Preserve IP identity if the browser actually requested an IP literal.
        if let Some(ip) = fallback_ip { san.ip(&ip.to_string()); }
        (
            san.build(&context)?,
            SubjectKeyIdentifier::new().build(&context)?,
            AuthorityKeyIdentifier::new()
                .keyid(true)
                .issuer(true)
                .build(&context)?,
        )
    };
    builder.append_extension(san_extension)?;
    builder.append_extension(subject_key_id)?;
    builder.append_extension(authority_key_id)?;
    // SHA-1 signatures are intentionally used on the client-facing certificates for
    // IE 5-era compatibility. This is a locally trusted, explicitly imported CA only.
    builder.sign(root_key, MessageDigest::sha1())?;
    Ok(builder.build())
}

fn serial_number(serial: u64) -> Result<Asn1Integer> {
    let bn = BigNum::from_u32(serial as u32)?;
    Ok(bn.to_asn1_integer()?)
}

fn normalize_certificate_host(host: &str) -> Result<String> {
    let host = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.');
    if host.is_empty()
        || host.len() > 253
        || host
            .chars()
            .any(|c| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':')))
    {
        bail!("invalid TLS CONNECT hostname");
    }
    Ok(host.to_ascii_lowercase())
}

fn set_private_file_permissions(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use openssl::ssl::{Ssl, SslConnector, SslVerifyMode};
    use std::path::PathBuf;
    use std::pin::Pin;
    use tokio::net::TcpListener;
    use tokio_openssl::SslStream;

    fn temp_ca_dir(label: &str) -> PathBuf {
        let unique = format!(
            "retroweb-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        std::env::temp_dir().join(unique)
    }

    #[test]
    fn creates_persistent_ca_and_host_certificates() {
        let dir = temp_ca_dir("ca-test");
        let ca = MitmAuthority::load_or_create(&dir).unwrap();
        assert!(!ca.ca_certificate_der().is_empty());
        assert_eq!(ca.fingerprint_sha256().len(), 95);
        assert!(dir.join("https-ca").join("ca-key.pem").exists());
        let first_fingerprint = ca.fingerprint_sha256().to_string();
        drop(ca);

        let reopened = MitmAuthority::load_or_create(&dir).unwrap();
        assert_eq!(reopened.fingerprint_sha256(), first_fingerprint);
        assert!(reopened
            .acceptor_for_host("retro.example", false, false)
            .is_ok());
        assert!(reopened
            .acceptor_for_host("bad host", false, false)
            .is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn expired_ca_is_renewed_with_existing_key_and_leaf_bound() {
        let dir = temp_ca_dir("ca-renewal");
        let cert_dir = dir.join("https-ca");
        std::fs::create_dir_all(&cert_dir).unwrap();
        let key = PKey::from_rsa(Rsa::generate(2048).unwrap()).unwrap();
        let expired = Asn1Time::from_str_x509("000101000000Z").unwrap();
        let old = create_root_certificate_until(&key, &expired).unwrap();
        std::fs::write(cert_dir.join("ca-key.pem"), key.private_key_to_pem_pkcs8().unwrap()).unwrap();
        std::fs::write(cert_dir.join("ca-cert.pem"), old.to_pem().unwrap()).unwrap();
        let ca = MitmAuthority::load_or_create(&dir).unwrap();
        assert!(ca.root_key.public_eq(&key));
        assert_eq!(ca.root_cert.not_after().compare(&Asn1Time::days_from_now(RENEW_BEFORE_DAYS).unwrap()).unwrap(), std::cmp::Ordering::Greater);
        let leaf = create_host_certificate(&ca.root_key, &ca.root_cert, &ca.host_key, "retro.example", None, 2).unwrap();
        assert_eq!(leaf.not_after().compare(ca.root_cert.not_after()).unwrap(), std::cmp::Ordering::Equal);
        assert!(leaf.verify(&key).unwrap());
        assert_ne!(old.to_der().unwrap(), ca.ca_certificate_der());
        drop(ca);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn accepts_tls_10_for_legacy_clients() {
        let dir = temp_ca_dir("tls10-test");
        let ca = Arc::new(MitmAuthority::load_or_create(&dir).unwrap());
        let acceptor = ca.acceptor_for_host("ie5.test", true, false).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let ssl = Ssl::new(acceptor.context()).unwrap();
            let mut stream = SslStream::new(ssl, socket).unwrap();
            Pin::new(&mut stream).accept().await.unwrap();
            (
                stream.ssl().version_str().to_string(),
                stream.ssl().current_cipher().unwrap().name().to_string(),
            )
        });

        let mut connector = SslConnector::builder(SslMethod::tls_client()).unwrap();
        connector.set_verify(SslVerifyMode::NONE);
        connector
            .set_min_proto_version(Some(SslVersion::TLS1))
            .unwrap();
        connector
            .set_max_proto_version(Some(SslVersion::TLS1))
            .unwrap();
        connector
            .set_cipher_list("AES128-SHA:DES-CBC3-SHA:RC4-SHA:@SECLEVEL=0")
            .unwrap();
        let connector = connector.build();
        let ssl = connector.configure().unwrap().into_ssl("ie5.test").unwrap();
        let socket = tokio::net::TcpStream::connect(addr).await.unwrap();
        let mut stream = SslStream::new(ssl, socket).unwrap();
        Pin::new(&mut stream).connect().await.unwrap();
        let negotiated = stream.ssl().version_str().to_string();
        let cipher = stream.ssl().current_cipher().unwrap().name().to_string();
        assert_eq!(negotiated, "TLSv1");
        assert_eq!(cipher, "RC4-SHA");
        assert_eq!(
            server.await.unwrap(),
            ("TLSv1".to_string(), "RC4-SHA".to_string())
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn bundled_openssl_does_not_offer_40_bit_export_rc4() {
        let dir = temp_ca_dir("export-suite-check");
        let ca = MitmAuthority::load_or_create(&dir).unwrap();
        let method = unsafe {
            unsafe extern "C" { fn SSLv3_client_method() -> *const SSL_METHOD; }
            SslMethod::from_ptr(SSLv3_client_method())
        };
        let mut connector = SslConnector::builder(method).unwrap();
        connector.set_security_level(0);
        assert!(connector.set_cipher_list("EXP-RC4-MD5:@SECLEVEL=0").is_err());
        drop(ca);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn sslv3_ie_rc4_md5_only_client_handshake() {
        let dir = temp_ca_dir("sslv3-rc4-md5");
        let ca = Arc::new(MitmAuthority::load_or_create(&dir).unwrap());
        let acceptor = ca.acceptor_for_host("ie5.test", true, true).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let ssl = Ssl::new(acceptor.context()).unwrap();
            let mut stream = SslStream::new(ssl, socket).unwrap();
            Pin::new(&mut stream).accept().await.map_err(|e| e.to_string())?;
            Ok::<_, String>((stream.ssl().version_str().to_string(), stream.ssl().current_cipher().unwrap().name().to_string()))
        });
        let method = unsafe {
            unsafe extern "C" { fn SSLv3_client_method() -> *const SSL_METHOD; }
            SslMethod::from_ptr(SSLv3_client_method())
        };
        let mut connector = SslConnector::builder(method).unwrap();
        connector.set_verify(SslVerifyMode::NONE);
        connector.set_security_level(0);
        connector.set_cipher_list("RC4-MD5:@SECLEVEL=0").unwrap();
        let ssl = connector.build().configure().unwrap().into_ssl("ie5.test").unwrap();
        let socket = tokio::net::TcpStream::connect(address).await.unwrap();
        let mut stream = SslStream::new(ssl, socket).unwrap();
        let result = Pin::new(&mut stream).connect().await;
        let server_result = server.await.unwrap();
        assert!(result.is_ok(), "client handshake: {result:?}; server: {server_result:?}");
        assert_eq!(server_result.unwrap(), ("SSLv3".to_string(), "RC4-MD5".to_string()));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn accepts_sslv3_only_when_legacy_mode_is_enabled() {
        let dir = temp_ca_dir("sslv3-test");
        let ca = Arc::new(MitmAuthority::load_or_create(&dir).unwrap());
        let acceptor = ca.acceptor_for_host("ie5-sslv3.test", true, true).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let ssl = Ssl::new(acceptor.context()).unwrap();
            let mut stream = SslStream::new(ssl, socket).unwrap();
            Pin::new(&mut stream).accept().await.unwrap();
            stream.ssl().version_str().to_string()
        });

        let client_method = unsafe {
            unsafe extern "C" {
                fn SSLv3_client_method() -> *const SSL_METHOD;
            }
            SslMethod::from_ptr(SSLv3_client_method())
        };
        let mut connector = SslConnector::builder(client_method).unwrap();
        connector.set_verify(SslVerifyMode::NONE);
        connector
            .set_min_proto_version(Some(SslVersion::SSL3))
            .unwrap();
        connector
            .set_max_proto_version(Some(SslVersion::SSL3))
            .unwrap();
        connector
            .set_cipher_list("DES-CBC3-SHA:RC4-SHA:AES128-SHA:@SECLEVEL=0")
            .unwrap();
        let connector = connector.build();
        let ssl = connector
            .configure()
            .unwrap()
            .into_ssl("ie5-sslv3.test")
            .unwrap();
        let socket = tokio::net::TcpStream::connect(addr).await.unwrap();
        let mut stream = SslStream::new(ssl, socket).unwrap();
        Pin::new(&mut stream).connect().await.unwrap();
        let negotiated = stream.ssl().version_str().to_string();
        assert_eq!(negotiated, "SSLv3");
        assert_eq!(server.await.unwrap(), "SSLv3");
        let _ = std::fs::remove_dir_all(dir);
    }
}
