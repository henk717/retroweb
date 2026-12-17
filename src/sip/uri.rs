//! SIP URI parsing and formatting.
//!
//! Only the subset a dial-up modem gateway needs is handled: the scheme, the
//! host (with optional port), the user part and the transport parameters that
//! appear in `Contact` and `Route` headers.

use std::fmt;

/// A parsed `sip:` / `sips:` URI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SipUri {
    pub secure: bool,
    pub user: Option<String>,
    pub host: String,
    pub port: Option<u16>,
    /// Parameters that were present but are not part of the user/host/port.
    pub params: Vec<(String, Option<String>)>,
}

impl SipUri {
    /// Parse a URI, tolerating a missing scheme (treated as `sip:`).
    pub fn parse(raw: &str) -> Option<SipUri> {
        let raw = raw.trim();
        if raw.is_empty() {
            return None;
        }
        let (secure, rest) = if let Some(rest) = raw.strip_prefix("sips:") {
            (true, rest)
        } else if let Some(rest) = raw.strip_prefix("sip:") {
            (false, rest)
        } else {
            (false, raw)
        };
        // Split off the header parameters at the first ';'.
        let (addr, param_text) = match rest.find(';') {
            Some(idx) => (&rest[..idx], &rest[idx + 1..]),
            None => (rest, ""),
        };
        let mut params = Vec::new();
        for item in param_text.split(';') {
            let item = item.trim();
            if item.is_empty() {
                continue;
            }
            match item.find('=') {
                Some(idx) => params.push((
                    item[..idx].trim().to_ascii_lowercase(),
                    Some(item[idx + 1..].trim().to_string()),
                )),
                None => params.push((item.to_ascii_lowercase(), None)),
            }
        }

        let (user, hostport) = match addr.find('@') {
            Some(idx) => (Some(addr[..idx].to_string()), &addr[idx + 1..]),
            None => (None, addr),
        };

        let (host, port) = split_host_port(hostport)?;
        if host.is_empty() {
            return None;
        }
        Some(SipUri {
            secure,
            user,
            host,
            port,
            params,
        })
    }

    /// The URI without any parameters, suitable for `Contact` and `Route`.
    pub fn bare(&self) -> String {
        let mut out = String::new();
        if self.secure {
            out.push_str("sips:");
        } else {
            out.push_str("sip:");
        }
        if let Some(user) = &self.user {
            out.push_str(user);
            out.push('@');
        }
        out.push_str(&self.host);
        if let Some(port) = self.port {
            out.push(':');
            out.push_str(&port.to_string());
        }
        out
    }

    /// Look up a URI parameter, e.g. `transport` or `lr`.
    #[cfg(test)]
    pub fn param(&self, name: &str) -> Option<Option<&str>> {
        let name = name.to_ascii_lowercase();
        self.params
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value.as_deref())
    }
}

impl fmt::Display for SipUri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.bare())?;
        for (key, value) in &self.params {
            write!(f, ";{key}")?;
            if let Some(value) = value {
                write!(f, "={value}")?;
            }
        }
        Ok(())
    }
}

fn split_host_port(hostport: &str) -> Option<(String, Option<u16>)> {
    if let Some(stripped) = hostport.strip_prefix('[') {
        // IPv6 reference: [::1]:5060
        let end = stripped.find(']')?;
        let host = format!("[{}]", &stripped[..end]);
        let rest = &stripped[end + 1..];
        if let Some(port_text) = rest.strip_prefix(':') {
            let port = port_text.parse().ok()?;
            return Some((host, Some(port)));
        }
        return Some((host, None));
    }
    match hostport.rfind(':') {
        Some(idx) => {
            let port_text = &hostport[idx + 1..];
            if port_text.is_empty() {
                Some((hostport[..idx].to_string(), None))
            } else {
                Some((hostport[..idx].to_string(), port_text.parse::<u16>().ok()))
            }
        }
        None => Some((hostport.to_string(), None)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_host_and_port() {
        let uri = SipUri::parse("sip:192.0.2.10:5060").unwrap();
        assert_eq!(uri.host, "192.0.2.10");
        assert_eq!(uri.port, Some(5060));
        assert!(uri.user.is_none());
    }

    #[test]
    fn parses_user_part() {
        let uri = SipUri::parse("sip:alice@example.com:5080;transport=tcp").unwrap();
        assert_eq!(uri.user.as_deref(), Some("alice"));
        assert_eq!(uri.host, "example.com");
        assert_eq!(uri.port, Some(5080));
        assert_eq!(uri.param("transport"), Some(Some("tcp")));
    }

    #[test]
    fn rejects_empty_input() {
        assert!(SipUri::parse("").is_none());
        assert!(SipUri::parse("sip:").is_none());
    }

    #[test]
    fn round_trips_bare_form() {
        let uri = SipUri::parse("sip:bob@10.0.0.1:5061;lr").unwrap();
        assert_eq!(uri.bare(), "sip:bob@10.0.0.1:5061");
        assert_eq!(uri.param("lr"), Some(None));
    }

    #[test]
    fn handles_ipv6_reference() {
        let uri = SipUri::parse("sip:[2001:db8::1]:5060").unwrap();
        assert_eq!(uri.host, "[2001:db8::1]");
        assert_eq!(uri.port, Some(5060));
    }

    #[test]
    fn accepts_bare_host() {
        let uri = SipUri::parse("sip:example.com").unwrap();
        assert_eq!(uri.host, "example.com");
        assert_eq!(uri.port, None);
    }
}
