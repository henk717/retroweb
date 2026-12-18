//! SIP message parsing and serialisation.
//!
//! The parser is deliberately permissive: dial-up gateways receive traffic
//! from a wide range of SIP user agents (the Linksys PAP2T-NA and PAP2-NA
//! among them) and must not drop a call because of a header they do not
//! understand. Everything that is not recognised is preserved verbatim in
//! the header list.

use std::fmt;

/// A parsed SIP request or response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SipMessage {
    /// Request method, or `None` for a response.
    pub method: Option<String>,
    /// Request URI, present on requests.
    pub uri: Option<String>,
    /// Response status code, present on responses.
    pub status: Option<u16>,
    /// Response reason phrase.
    pub reason: Option<String>,
    /// Ordered header list, original casing preserved.
    pub headers: Vec<(String, String)>,
    /// Message body.
    pub body: Vec<u8>,
}

impl SipMessage {
    /// Build a request.
    pub fn request(method: &str, uri: &str) -> SipMessage {
        SipMessage {
            method: Some(method.to_ascii_uppercase()),
            uri: Some(uri.to_string()),
            status: None,
            reason: None,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    /// Build a response with the given status code and reason phrase.
    pub fn response(status: u16, reason: &str) -> SipMessage {
        SipMessage {
            method: None,
            uri: None,
            status: Some(status),
            reason: Some(reason.to_string()),
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    /// True when the message is a response.
    pub fn is_response(&self) -> bool {
        self.status.is_some()
    }

    /// Case-insensitive header lookup.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// All values for a header, in order.
    pub fn headers_all(&self, name: &str) -> Vec<&str> {
        self.headers
            .iter()
            .filter(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
            .collect()
    }

    /// Replace every existing occurrence of a header with a single value.
    pub fn set_header(&mut self, name: &str, value: &str) {
        self.headers
            .retain(|(key, _)| !key.eq_ignore_ascii_case(name));
        self.headers.push((name.to_string(), value.to_string()));
    }

    /// Append a header without removing existing copies.
    pub fn add_header(&mut self, name: &str, value: &str) {
        self.headers.push((name.to_string(), value.to_string()));
    }

    /// The body as UTF-8, lossily.
    #[cfg(test)]
    pub fn body_text(&self) -> String {
        String::from_utf8_lossy(&self.body).to_string()
    }

    /// Set the body and refresh `Content-Length`.
    pub fn set_body(&mut self, body: Vec<u8>) {
        self.set_header("Content-Length", &body.len().to_string());
        self.body = body;
    }

    /// Parse a message from a complete buffer.
    pub fn parse(raw: &[u8]) -> Result<SipMessage, SipParseError> {
        let text = String::from_utf8_lossy(raw);
        let split = text.find("\r\n\r\n").map(|idx| (idx, 4)).or_else(|| {
            text.find("\n\n").map(|idx| (idx, 2))
        });
        let (head_end, separator_len) = match split {
            Some(found) => found,
            None => return Err(SipParseError::MissingHeaders),
        };
        let head = &text[..head_end];
        let body_start = head_end + separator_len;
        let body = if body_start <= raw.len() {
            raw[body_start..].to_vec()
        } else {
            Vec::new()
        };

        let mut lines = head.split('\n').map(|line| line.trim_end_matches('\r'));
        let start = lines
            .next()
            .ok_or(SipParseError::MissingHeaders)?
            .trim();
        if start.is_empty() {
            return Err(SipParseError::MissingHeaders);
        }

        let mut message = SipMessage {
            method: None,
            uri: None,
            status: None,
            reason: None,
            headers: Vec::new(),
            body,
        };

        if start.starts_with("SIP/") {
            let mut parts = start.splitn(3, ' ');
            let version = parts.next().unwrap_or("").trim();
            if !version.starts_with("SIP/") {
                return Err(SipParseError::BadStartLine);
            }
            let code = parts.next().unwrap_or("").trim();
            let code: u16 = code.parse().map_err(|_| SipParseError::BadStartLine)?;
            message.status = Some(code);
            message.reason = Some(parts.next().unwrap_or("").trim().to_string());
        } else {
            let mut parts = start.split_whitespace();
            let method = parts.next().ok_or(SipParseError::BadStartLine)?;
            let uri = parts.next().ok_or(SipParseError::BadStartLine)?;
            let version = parts.next().unwrap_or("SIP/2.0");
            if !version.starts_with("SIP/") {
                return Err(SipParseError::BadStartLine);
            }
            message.method = Some(method.to_ascii_uppercase());
            message.uri = Some(uri.to_string());
        }

        let mut last_index: Option<usize> = None;
        for line in lines {
            if line.trim().is_empty() {
                continue;
            }
            if line.starts_with(' ') || line.starts_with('\t') {
                // Header continuation: fold into the previous value.
                if let Some(index) = last_index {
                    let (_, value) = &mut message.headers[index];
                    value.push(' ');
                    value.push_str(line.trim());
                }
                continue;
            }
            let idx = match line.find(':') {
                Some(idx) => idx,
                None => continue,
            };
            // Gateways can use compact SIP names to fit a UDP datagram.
            let name = match line[..idx].trim() {
                "i" | "I" => "Call-ID",
                "v" | "V" => "Via",
                "f" | "F" => "From",
                "t" | "T" => "To",
                "m" | "M" => "Contact",
                "l" | "L" => "Content-Length",
                "c" | "C" => "Content-Type",
                other => other,
            }.to_string();
            let value = line[idx + 1..].trim().to_string();
            if name.is_empty() {
                continue;
            }
            message.headers.push((name, value));
            last_index = Some(message.headers.len() - 1);
        }
        Ok(message)
    }

    /// Serialise the message to bytes, including the terminating CRLF CRLF.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = String::new();
        if let Some(status) = self.status {
            out.push_str("SIP/2.0 ");
            out.push_str(&status.to_string());
            out.push(' ');
            out.push_str(self.reason.as_deref().unwrap_or(""));
        } else {
            out.push_str(self.method.as_deref().unwrap_or("OPTIONS"));
            out.push(' ');
            out.push_str(self.uri.as_deref().unwrap_or(""));
            out.push_str(" SIP/2.0");
        }
        out.push_str("\r\n");
        for (name, value) in &self.headers {
            out.push_str(name);
            out.push_str(": ");
            out.push_str(value);
            out.push_str("\r\n");
        }
        out.push_str("\r\n");
        let mut bytes = out.into_bytes();
        bytes.extend_from_slice(&self.body);
        bytes
    }
}

impl fmt::Display for SipMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&String::from_utf8_lossy(&self.to_bytes()))
    }
}

/// Failure modes of [`SipMessage::parse`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SipParseError {
    MissingHeaders,
    BadStartLine,
}

impl fmt::Display for SipParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SipParseError::MissingHeaders => f.write_str("SIP message has no header section"),
            SipParseError::BadStartLine => f.write_str("SIP message has an unusable start line"),
        }
    }
}

/// Standard reason phrases for the status codes this gateway emits.
pub fn reason_phrase(status: u16) -> &'static str {
    match status {
        100 => "Trying",
        180 => "Ringing",
        181 => "Call Is Being Forwarded",
        182 => "Queued",
        183 => "Session Progress",
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        402 => "Payment Required",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        406 => "Not Acceptable",
        407 => "Proxy Authentication Required",
        408 => "Request Timeout",
        410 => "Gone",
        413 => "Request Entity Too Large",
        415 => "Unsupported Media Type",
        416 => "Unsupported URI Scheme",
        423 => "Interval Too Brief",
        480 => "Temporarily Unavailable",
        481 => "Call/Transaction Does Not Exist",
        482 => "Loop Detected",
        483 => "Too Many Hops",
        484 => "Address Incomplete",
        486 => "Busy Here",
        487 => "Request Terminated",
        488 => "Not Acceptable Here",
        491 => "Request Pending",
        493 => "Undecipherable",
        500 => "Server Internal Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Server Time-out",
        505 => "Version Not Supported",
        513 => "Message Too Large",
        600 => "Busy Everywhere",
        603 => "Decline",
        604 => "Does Not Exist Anywhere",
        606 => "Not Acceptable",
        _ => "Unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_request() {
        let raw = b"INVITE sip:5551234@192.0.2.1 SIP/2.0\r\n\
Via: SIP/2.0/UDP 192.0.2.9:5060;branch=z9hG4bK776asdhds\r\n\
Max-Forwards: 70\r\n\
To: <sip:5551234@192.0.2.1>\r\n\
From: <sip:1000@192.0.2.1>;tag=abc\r\n\
Call-ID: 12345@192.0.2.9\r\n\
CSeq: 1 INVITE\r\n\
Content-Length: 0\r\n\r\n";
        let message = SipMessage::parse(raw).unwrap();
        assert_eq!(message.method.as_deref(), Some("INVITE"));
        assert_eq!(message.uri.as_deref(), Some("sip:5551234@192.0.2.1"));
        assert_eq!(message.header("call-id"), Some("12345@192.0.2.9"));
        assert_eq!(message.header("CSeq"), Some("1 INVITE"));
        assert!(message.body.is_empty());
    }

    #[test]
    fn parses_a_response_with_body() {
        let raw = b"SIP/2.0 200 OK\r\nVia: SIP/2.0/UDP 192.0.2.9:5060;branch=z9hG4bK1\r\n\
Content-Length: 4\r\n\r\nv=0\r\n";
        let message = SipMessage::parse(raw).unwrap();
        assert_eq!(message.status, Some(200));
        assert_eq!(message.reason.as_deref(), Some("OK"));
        assert_eq!(message.body_text(), "v=0\r\n");
    }

    #[test]
    fn header_lookup_is_case_insensitive() {
        let mut message = SipMessage::request("OPTIONS", "sip:example.com");
        message.set_header("Call-ID", "abc");
        assert_eq!(message.header("call-id"), Some("abc"));
        assert_eq!(message.header("CALL-ID"), Some("abc"));
        assert_eq!(message.header("missing"), None);
    }

    #[test]
    fn folds_continuation_lines() {
        let raw = b"SIP/2.0 200 OK\r\nSubject: first\r\n  second\r\n\r\n";
        let message = SipMessage::parse(raw).unwrap();
        assert_eq!(message.header("Subject"), Some("first second"));
    }

    #[test]
    fn serialises_a_request() {
        let mut message = SipMessage::request("BYE", "sip:example.com");
        message.set_header("Call-ID", "xyz");
        let bytes = message.to_bytes();
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.starts_with("BYE sip:example.com SIP/2.0\r\n"));
        assert!(text.contains("Call-ID: xyz\r\n"));
        assert!(text.ends_with("\r\n\r\n"));
    }

    #[test]
    fn rejects_garbage() {
        assert!(SipMessage::parse(b"not a sip message").is_err());
        assert!(SipMessage::parse(b"").is_err());
    }

    #[test]
    fn set_body_updates_content_length() {
        let mut message = SipMessage::response(200, "OK");
        message.set_body(b"hello".to_vec());
        assert_eq!(message.header("Content-Length"), Some("5"));
    }
}
