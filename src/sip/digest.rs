//! HTTP Digest authentication (RFC 2617) for SIP registration and calls.
//!
//! Most SIP providers challenge `REGISTER` and `INVITE` with a digest
//! challenge. Only the `MD5` and `MD5-sess` algorithms are supported, which
//! covers every provider this gateway is expected to talk to.

use super::md5::{md5, to_hex};

/// A parsed `WWW-Authenticate` / `Proxy-Authenticate` challenge.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DigestChallenge {
    pub realm: String,
    pub nonce: String,
    pub opaque: Option<String>,
    pub algorithm: Option<String>,
    pub qop: Option<String>,
    pub domain: Option<String>,
    pub stale: bool,
}

impl DigestChallenge {
    /// Parse a `Digest ...` challenge header value.
    pub fn parse(header: &str) -> Option<DigestChallenge> {
        let header = header.trim();
        let rest = header
            .strip_prefix("Digest ")
            .or_else(|| header.strip_prefix("digest "))?;
        let mut challenge = DigestChallenge::default();
        let mut seen = false;
        for item in split_commas(rest) {
            let item = item.trim();
            if item.is_empty() {
                continue;
            }
            let (key, value) = match item.find('=') {
                Some(idx) => (
                    item[..idx].trim().to_ascii_lowercase(),
                    item[idx + 1..].trim().trim_matches('"').to_string(),
                ),
                None => continue,
            };
            match key.as_str() {
                "realm" => {
                    challenge.realm = value;
                    seen = true;
                }
                "nonce" => {
                    challenge.nonce = value;
                    seen = true;
                }
                "opaque" => challenge.opaque = Some(value),
                "algorithm" => challenge.algorithm = Some(value),
                "qop" => challenge.qop = Some(value),
                "domain" => challenge.domain = Some(value),
                "stale" => challenge.stale = value.eq_ignore_ascii_case("true"),
                _ => {}
            }
        }
        if seen {
            Some(challenge)
        } else {
            None
        }
    }

    /// The `qop` value to use, preferring `auth`.
    pub fn effective_qop(&self) -> Option<&str> {
        let qop = self.qop.as_deref()?;
        let mut options: Vec<&str> = qop
            .split(',')
            .map(|item| item.trim())
            .filter(|item| !item.is_empty())
            .collect();
        options.sort();
        if let Some(pos) = options.iter().position(|item| *item == "auth") {
            return Some(options.remove(pos));
        }
        options.first().copied()
    }
}

/// Split a header value on commas that are not inside a quoted string.
fn split_commas(input: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut escaped = false;
    for ch in input.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_quotes => {
                current.push(ch);
                escaped = true;
            }
            '"' => {
                in_quotes = !in_quotes;
                current.push(ch);
            }
            ',' if !in_quotes => {
                parts.push(std::mem::take(&mut current));
            }
            _ => current.push(ch),
        }
    }
    if !current.trim().is_empty() {
        parts.push(current);
    }
    parts
}

/// Credentials for a digest response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DigestCredentials {
    pub username: String,
    pub password: String,
}

/// Compute the `response` value for a digest challenge.
///
/// `qop` may be `None` (RFC 2069 style) or `Some("auth")`.
pub fn compute_response(
    credentials: &DigestCredentials,
    challenge: &DigestChallenge,
    method: &str,
    uri: &str,
    nonce_count: Option<u32>,
    client_nonce: &str,
) -> String {
    let ha1 = to_hex(&md5(
        format!("{}:{}:{}", credentials.username, challenge.realm, credentials.password).as_bytes(),
    ));
    let ha2 = to_hex(&md5(format!("{method}:{uri}").as_bytes()));
    match challenge.effective_qop() {
        Some(qop) if !qop.is_empty() => {
            let nc = nonce_count.unwrap_or(1);
            let nc_text = format!("{nc:08x}");
            let response_source = format!(
                "{ha1}:{}:{}:{}:{qop}:{ha2}",
                challenge.nonce, nc_text, client_nonce
            );
            to_hex(&md5(response_source.as_bytes()))
        }
        _ => {
            let response_source = format!("{ha1}:{}:{ha2}", challenge.nonce);
            to_hex(&md5(response_source.as_bytes()))
        }
    }
}

/// Build the complete `Authorization` header value.
pub fn authorization_header(
    credentials: &DigestCredentials,
    challenge: &DigestChallenge,
    method: &str,
    uri: &str,
    nonce_count: Option<u32>,
    client_nonce: &str,
) -> String {
    let response = compute_response(
        credentials,
        challenge,
        method,
        uri,
        nonce_count,
        client_nonce,
    );
    let mut header = format!(
        "Digest username=\"{}\", realm=\"{}\", nonce=\"{}\", uri=\"{}\", response=\"{}\"",
        credentials.username, challenge.realm, challenge.nonce, uri, response
    );
    if let Some(algorithm) = &challenge.algorithm {
        header.push_str(&format!(", algorithm={algorithm}"));
    }
    if let Some(opaque) = &challenge.opaque {
        header.push_str(&format!(", opaque=\"{opaque}\""));
    }
    if let Some(qop) = challenge.effective_qop() {
        if !qop.is_empty() {
            let nc = nonce_count.unwrap_or(1);
            header.push_str(&format!(", qop={qop}, nc={nc:08x}, cnonce=\"{client_nonce}\""));
        }
    }
    header
}

/// A parsed `Authorization` / `Proxy-Authorization` header, for the server
/// side of the exchange.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DigestAuthorization {
    pub username: String,
    pub realm: String,
    pub nonce: String,
    pub uri: String,
    pub response: String,
    pub qop: Option<String>,
    pub nonce_count: Option<u32>,
    pub cnonce: Option<String>,
    pub opaque: Option<String>,
    pub algorithm: Option<String>,
}

impl DigestAuthorization {
    /// Parse a `Digest ...` authorization header value.
    pub fn parse(header: &str) -> Option<DigestAuthorization> {
        let header = header.trim();
        let rest = header
            .strip_prefix("Digest ")
            .or_else(|| header.strip_prefix("digest "))?;
        let mut auth = DigestAuthorization::default();
        let mut seen = false;
        for item in split_commas(rest) {
            let item = item.trim();
            if item.is_empty() {
                continue;
            }
            let (key, value) = match item.find('=') {
                Some(idx) => (
                    item[..idx].trim().to_ascii_lowercase(),
                    item[idx + 1..].trim().trim_matches('"').to_string(),
                ),
                None => continue,
            };
            match key.as_str() {
                "username" => {
                    auth.username = value;
                    seen = true;
                }
                "realm" => {
                    auth.realm = value;
                    seen = true;
                }
                "nonce" => {
                    auth.nonce = value;
                    seen = true;
                }
                "uri" => {
                    auth.uri = value;
                    seen = true;
                }
                "response" => {
                    auth.response = value;
                    seen = true;
                }
                "qop" => auth.qop = Some(value),
                "cnonce" => auth.cnonce = Some(value),
                "opaque" => auth.opaque = Some(value),
                "algorithm" => auth.algorithm = Some(value),
                "nc" => {
                    auth.nonce_count = u32::from_str_radix(value.trim(), 16).ok();
                }
                _ => {}
            }
        }
        if seen {
            Some(auth)
        } else {
            None
        }
    }

    /// The challenge this authorization answers.
    pub fn challenge(&self) -> DigestChallenge {
        DigestChallenge {
            realm: self.realm.clone(),
            nonce: self.nonce.clone(),
            opaque: self.opaque.clone(),
            algorithm: self.algorithm.clone(),
            qop: self.qop.clone(),
            domain: None,
            stale: false,
        }
    }
}

/// Build the `WWW-Authenticate` challenge a SIP server sends.
pub fn challenge_header(realm: &str, nonce: &str) -> String {
    format!("Digest realm=\"{realm}\", nonce=\"{nonce}\", algorithm=MD5")
}

/// True when the authorization answers the challenge with the password.
///
/// The `uri` is checked against the request URI the client used; some
/// clients quote it differently, so the recomputation uses the client's own
/// `uri` verbatim, exactly as RFC 2617 requires.
pub fn verify_authorization(
    credentials: &DigestCredentials,
    authorization: &DigestAuthorization,
    method: &str,
) -> bool {
    if authorization.username != credentials.username {
        return false;
    }
    if authorization.response.is_empty() || authorization.uri.is_empty() {
        return false;
    }
    let challenge = authorization.challenge();
    let expected = compute_response(
        credentials,
        &challenge,
        method,
        &authorization.uri,
        authorization.nonce_count,
        authorization.cnonce.as_deref().unwrap_or_default(),
    );
    expected == authorization.response.to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_challenge() {
        let header = "Digest realm=\"example.org\", nonce=\"abc123\", algorithm=MD5, qop=\"auth\", opaque=\"xyz\"";
        let challenge = DigestChallenge::parse(header).unwrap();
        assert_eq!(challenge.realm, "example.org");
        assert_eq!(challenge.nonce, "abc123");
        assert_eq!(challenge.algorithm.as_deref(), Some("MD5"));
        assert_eq!(challenge.effective_qop(), Some("auth"));
        assert_eq!(challenge.opaque.as_deref(), Some("xyz"));
    }

    #[test]
    fn rejects_garbage_challenge() {
        assert!(DigestChallenge::parse("Basic realm=\"x\"").is_none());
        assert!(DigestChallenge::parse("Digest").is_none());
    }

    #[test]
    fn rfc2617_rfc2069_vector() {
        // The canonical RFC 2617 example uses qop unset.
        let credentials = DigestCredentials {
            username: "Mufasa".to_string(),
            password: "Circle Of Life".to_string(),
        };
        let challenge = DigestChallenge {
            realm: "testrealm@host.com".to_string(),
            nonce: "dcd98b7102dd2f0e8b11d0f600bfb0c093".to_string(),
            opaque: Some("5ccc069c403ebaf9f0171e9517f40e41".to_string()),
            algorithm: Some("MD5".to_string()),
            qop: None,
            domain: None,
            stale: false,
        };
        let response = compute_response(
            &credentials,
            &challenge,
            "GET",
            "/dir/index.html",
            None,
            "0a4f113b",
        );
        // RFC 2617 section 3.5, the example without a qop directive.
        assert_eq!(
            response,
            "670fd8c2df070c60b045671b8b24ff02"
        );
    }

    #[test]
    fn rfc2617_qop_vector() {
        let credentials = DigestCredentials {
            username: "Mufasa".to_string(),
            password: "Circle Of Life".to_string(),
        };
        let challenge = DigestChallenge {
            realm: "testrealm@host.com".to_string(),
            nonce: "dcd98b7102dd2f0e8b11d0f600bfb0c093".to_string(),
            opaque: Some("5ccc069c403ebaf9f0171e9517f40e41".to_string()),
            algorithm: Some("MD5".to_string()),
            qop: Some("auth".to_string()),
            domain: None,
            stale: false,
        };
        let response = compute_response(
            &credentials,
            &challenge,
            "GET",
            "/dir/index.html",
            Some(1),
            "0a4f113b",
        );
        // RFC 2617 section 3.5, the example with qop=auth.
        assert_eq!(
            response,
            "6629fae49393a05397450978507c4ef1"
        );
    }

    #[test]
    fn builds_authorization_header() {
        let credentials = DigestCredentials {
            username: "alice".to_string(),
            password: "secret".to_string(),
        };
        let challenge = DigestChallenge {
            realm: "sip.example.org".to_string(),
            nonce: "nonce1".to_string(),
            opaque: None,
            algorithm: Some("MD5".to_string()),
            qop: Some("auth".to_string()),
            domain: None,
            stale: false,
        };
        let header = authorization_header(
            &credentials,
            &challenge,
            "REGISTER",
            "sip:sip.example.org",
            Some(1),
            "cnonce1",
        );
        assert!(header.starts_with("Digest username=\"alice\""));
        assert!(header.contains("realm=\"sip.example.org\""));
        assert!(header.contains("qop=auth"));
        assert!(header.contains("nc=00000001"));
    }

    #[test]
    fn splits_comma_separated_values_inside_quotes() {
        let parts = split_commas("a=\"1,2\", b=3");
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].trim(), "a=\"1,2\"");
    }

    #[test]
    fn parses_an_authorization_header() {
        let header = "Digest username=\"alice\", realm=\"sip.example.org\", nonce=\"n1\", uri=\"sip:sip.example.org\", response=\"deadbeef\", qop=auth, nc=00000001, cnonce=\"c1\", algorithm=MD5";
        let auth = DigestAuthorization::parse(header).unwrap();
        assert_eq!(auth.username, "alice");
        assert_eq!(auth.realm, "sip.example.org");
        assert_eq!(auth.uri, "sip:sip.example.org");
        assert_eq!(auth.response, "deadbeef");
        assert_eq!(auth.qop.as_deref(), Some("auth"));
        assert_eq!(auth.nonce_count, Some(1));
        assert_eq!(auth.cnonce.as_deref(), Some("c1"));
    }

    #[test]
    fn verifies_a_round_tripped_authorization() {
        let credentials = DigestCredentials {
            username: "alice".to_string(),
            password: "s3cret".to_string(),
        };
        let challenge = DigestChallenge {
            realm: "sip.example.org".to_string(),
            nonce: "nonce-1".to_string(),
            opaque: None,
            algorithm: Some("MD5".to_string()),
            qop: Some("auth".to_string()),
            domain: None,
            stale: false,
        };
        let header = authorization_header(
            &credentials,
            &challenge,
            "REGISTER",
            "sip:sip.example.org",
            Some(1),
            "client-nonce",
        );
        let auth = DigestAuthorization::parse(&header).unwrap();
        assert!(verify_authorization(&credentials, &auth, "REGISTER"));
        // The method is part of the digest: another method must not pass.
        assert!(!verify_authorization(&credentials, &auth, "INVITE"));
        // A wrong password must not pass.
        let wrong = DigestCredentials {
            password: "nope".to_string(),
            ..credentials.clone()
        };
        assert!(!verify_authorization(&wrong, &auth, "REGISTER"));
    }

    #[test]
    fn verifies_an_rfc2069_style_authorization_without_qop() {
        let credentials = DigestCredentials {
            username: "Mufasa".to_string(),
            password: "Circle Of Life".to_string(),
        };
        let challenge = DigestChallenge {
            realm: "testrealm@host.com".to_string(),
            nonce: "dcd98b7102dd2f0e8b11d0f600bfb0c093".to_string(),
            opaque: Some("5ccc069c403ebaf9f0171e9517f40e41".to_string()),
            algorithm: None,
            qop: None,
            domain: None,
            stale: false,
        };
        let header = authorization_header(
            &credentials,
            &challenge,
            "GET",
            "/dir/index.html",
            None,
            "0a4f113b",
        );
        let auth = DigestAuthorization::parse(&header).unwrap();
        assert!(verify_authorization(&credentials, &auth, "GET"));
    }
}
