//! Bounded, DNS-label-aware translation for administrator-defined domain aliases.
use serde::{Deserialize, Serialize};
use std::str::FromStr;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomainName(String);
impl DomainName { pub fn as_str(&self) -> &str { &self.0 } }
impl FromStr for DomainName {
    type Err = &'static str;
    fn from_str(input: &str) -> Result<Self, Self::Err> {
        let name = input.trim().to_ascii_lowercase();
        if name.is_empty() || name.len() > 253 || !matches!(url::Host::parse(&name), Ok(url::Host::Domain(_))) ||
            name.split('.').any(|label| label.is_empty() || label.len() > 63 ||
                label.starts_with('-') || label.ends_with('-') ||
                !label.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')) {
            return Err("expected a DNS hostname without a scheme, path, port, or IP address");
        }
        Ok(Self(name))
    }
}
impl Serialize for DomainName {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> { s.serialize_str(&self.0) }
}
impl<'de> Deserialize<'de> for DomainName {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d)?.parse().map_err(serde::de::Error::custom)
    }
}

/// Translate only complete DNS names, preserving any leading subdomain labels.
pub fn map_host(host: &str, from: &str, to: &str) -> Option<String> {
    if host.eq_ignore_ascii_case(from) { return Some(to.to_string()); }
    if host.len() > from.len() && host.as_bytes()[host.len() - from.len() - 1] == b'.' &&
        host.get(host.len() - from.len()..).is_some_and(|s| s.eq_ignore_ascii_case(from)) {
        return Some(format!("{}.{}", host.get(..host.len() - from.len() - 1)?, to));
    }
    None
}

/// Rewrite URL authorities, without interpreting/re-encoding the surrounding
/// bytes. This preserves UTF-8 and legacy single-byte encodings. It handles
/// absolute, scheme-relative and JSON/JS slash-escaped HTTP(S) URLs, not
/// arbitrary scripts, dynamically assembled URLs, or non-ASCII-compatible text.
pub fn rewrite_urls(input: &[u8], from: &str, to: &str) -> Vec<u8> {
    let mut output = Vec::with_capacity(input.len());
    let mut pos = 0;
    while pos < input.len() {
        let marker = if input[pos..].starts_with(b"//") { 2 }
            else if input[pos..].starts_with(b"\\/\\/") { 4 } else { 0 };
        if marker == 0 { output.push(input[pos]); pos += 1; continue; }
        output.extend_from_slice(&input[pos..pos + marker]);
        pos += marker;
        let begin = pos;
        while pos < input.len() && !matches!(input[pos], b'/' | b'\\' | b'?' | b'#' | b' ' | b'\t' | b'\n' | b'\r' | b'"' | b'\'' | b'<' | b'>' | b')' | b']' | b',' | b';') && input[pos].is_ascii() {
            pos += 1;
        }
        let authority = &input[begin..pos];
        let replacement = std::str::from_utf8(authority).ok().and_then(|auth| {
            if auth.contains('@') { return None; }
            let host = auth.split(':').next()?;
            if host.parse::<DomainName>().is_err() { return None; }
            let mapped = map_host(host, from, to)?;
            Some(format!("{}{}", mapped, &auth[host.len()..]))
        });
        if let Some(value) = replacement { output.extend_from_slice(value.as_bytes()); }
        else { output.extend_from_slice(authority); }
    }
    output
}

pub fn rewrite_cookie_domain(cookie: &str, from: &str, to: &str) -> String {
    cookie.split(';').enumerate().map(|(i, part)| {
        if i == 0 { return part.to_string(); }
        if let Some((key, value)) = part.trim().split_once('=') {
            if key.trim().eq_ignore_ascii_case("domain") {
                let raw = value.trim();
                let leading_dot = raw.starts_with('.');
                if let Some(mapped) = map_host(raw.trim_start_matches('.'), from, to) {
                    return format!(" Domain={}{}", if leading_dot { "." } else { "" }, mapped);
                }
            }
        }
        part.to_string()
    }).collect::<Vec<_>>().join(";")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn domain_validation_and_boundaries() {
        for good in ["example.com", "a-b.example.com", "LOCALHOST"] { assert!(good.parse::<DomainName>().is_ok()); }
        for bad in ["http://example.com", "example.com:80", "127.0.0.1", "127.1", "2130706433", "a..com", "-a.com", "a.com/", "a.com@evil.com"] { assert!(bad.parse::<DomainName>().is_err(), "{bad}"); }
        assert_eq!(map_host("sub.xf1re.com", "xf1re.com", "xfire.com").unwrap(), "sub.xfire.com");
        assert!(map_host("notxf1re.com", "xf1re.com", "xfire.com").is_none());
        let a = br#"<a href="https://www.xf1re.com/a"> //xf1re.com/x https://xf1re.com.evil/ https://xf1re.com@evil/ https:\/\/xf1re.com\/x"#;
        let b = rewrite_urls(a, "xf1re.com", "xfire.com");
        assert_eq!(b, br#"<a href="https://www.xfire.com/a"> //xfire.com/x https://xf1re.com.evil/ https://xf1re.com@evil/ https:\/\/xfire.com\/x"#);
        assert_eq!(rewrite_cookie_domain("a=b; Domain=.xf1re.com; Path=/", "xf1re.com", "xfire.com"), "a=b; Domain=.xfire.com; Path=/");
    }
}
