//! Session Description Protocol handling for SIP offer/answer.
//!
//! Only the parts a modem gateway negotiates are implemented: one audio
//! media stream, a static payload type for G.711 (PCMU/PCMA) and the
//! `a=rtpmap` / `a=fmtp` attributes needed to pin the codec.

/// G.711 payload type identifiers used on the wire.
pub const PAYLOAD_PCMU: u8 = 0;
pub const PAYLOAD_PCMA: u8 = 8;

/// A single RTP media description.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SdpMedia {
    pub media: String,
    pub port: u16,
    pub protocol: String,
    pub formats: Vec<u8>,
    pub rtpmap: Vec<(u8, String)>,
    pub fmtp: Vec<(u8, String)>,
    pub direction: SdpDirection,
}

/// Media direction attribute.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SdpDirection {
    #[default]
    SendRecv,
    SendOnly,
    RecvOnly,
    Inactive,
}

/// A parsed session description.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SdpSession {
    pub session_name: Option<String>,
    /// The `c=` line, if the offer carried one.
    pub connection: Option<String>,
    pub media: Vec<SdpMedia>,
}

impl SdpSession {
    /// Build a minimal offer/answer for a single G.711 audio stream.
    pub fn audio(payload_type: u8, port: u16, address: &str) -> SdpSession {
        let codec = if payload_type == PAYLOAD_PCMA {
            "PCMA/8000"
        } else {
            "PCMU/8000"
        };
        SdpSession {
            session_name: Some("RetroWeb modem".to_string()),
            connection: Some(format!("IN IP4 {address}")),
            media: vec![SdpMedia {
                media: "audio".to_string(),
                port,
                protocol: "RTP/AVP".to_string(),
                formats: vec![payload_type],
                rtpmap: vec![(payload_type, codec.to_string())],
                fmtp: Vec::new(),
                direction: SdpDirection::SendRecv,
            }],
        }
    }

    /// Build an offer carrying both G.711 laws, the preferred one first, so
    /// either-law peers and SBCs can pick what they want.  The answer still
    /// carries exactly one payload type.
    pub fn audio_dual(preferred: u8, port: u16, address: &str) -> SdpSession {
        let (first, second) = if preferred == PAYLOAD_PCMA {
            (PAYLOAD_PCMA, PAYLOAD_PCMU)
        } else {
            (PAYLOAD_PCMU, PAYLOAD_PCMA)
        };
        let codec = |pt: u8| {
            if pt == PAYLOAD_PCMA {
                "PCMA/8000".to_string()
            } else {
                "PCMU/8000".to_string()
            }
        };
        SdpSession {
            session_name: Some("RetroWeb modem".to_string()),
            connection: Some(format!("IN IP4 {address}")),
            media: vec![SdpMedia {
                media: "audio".to_string(),
                port,
                protocol: "RTP/AVP".to_string(),
                formats: vec![first, second],
                rtpmap: vec![(first, codec(first)), (second, codec(second))],
                fmtp: Vec::new(),
                direction: SdpDirection::SendRecv,
            }],
        }
    }

    /// The first audio media description.
    pub fn audio_media(&self) -> Option<&SdpMedia> {
        self.media.iter().find(|m| m.media.eq_ignore_ascii_case("audio"))
    }

    /// The RTP payload type to use for audio.
    ///
    /// G.711 is mandatory for dial-up modem audio: the carrier must carry the
    /// tones untouched, so a transcoded or compressed codec is rejected.
    pub fn audio_payload(&self) -> Option<u8> {
        let media = self.audio_media()?;
        // Honour the offerer's preference order: RFC 3264 says the m-line
        // formats are listed most-preferred first. For each format in that
        // order, accept static G.711 directly or a dynamic PT whose rtpmap
        // names PCMU/PCMA. Answering anything but the preferred codec makes
        // the far-side SBC transcode and wrecks modem training.
        for pt in &media.formats {
            if *pt == PAYLOAD_PCMU || *pt == PAYLOAD_PCMA {
                return Some(*pt);
            }
            if let Some((_, name)) = media.rtpmap.iter().find(|(p, _)| p == pt) {
                let upper = name.to_ascii_uppercase();
                if upper.starts_with("PCMU") || upper.starts_with("PCMA") {
                    return Some(*pt);
                }
            }
        }
        // Fall back to any dynamic PCMU/PCMA declared in an rtpmap.
        for (pt, name) in &media.rtpmap {
            let upper = name.to_ascii_uppercase();
            if upper.starts_with("PCMU") || upper.starts_with("PCMA") {
                return Some(*pt);
            }
        }
        None
    }

    /// True when the description advertises G.711 in either A-law or mu-law.
    #[cfg(test)]
    pub fn has_g711(&self) -> bool {
        self.audio_payload().is_some()
    }

    /// The connection address, if one was offered.
    pub fn connection_address(&self) -> Option<String> {
        self.connection.as_deref().and_then(|c| c.split_whitespace().nth(2).map(|s| s.to_string()))
    }

    /// The UDP port the peer wants to receive media on.
    pub fn audio_port(&self) -> Option<u16> {
        let media = self.audio_media()?;
        if media.port == 0 {
            return None;
        }
        Some(media.port)
    }

    /// Parse an SDP body.
    pub fn parse(body: &[u8]) -> Option<SdpSession> {
        let text = String::from_utf8_lossy(body);
        let mut session = SdpSession {
            session_name: None,
            connection: None,
            media: Vec::new(),
        };
        let mut current: Option<SdpMedia> = None;
        for line in text.split('\n') {
            let line = line.trim_end_matches('\r');
            if line.len() < 2 || line.as_bytes()[1] != b'=' {
                continue;
            }
            let kind = line.as_bytes()[0];
            let value = line[2..].trim();
            match kind {
                b'v' => {}
                b'o' | b's' | b't' | b'b' | b'k' | b'a' => {
                    if kind == b's' && session.session_name.is_none() {
                        session.session_name = Some(value.to_string());
                    }
                    if kind == b'a' {
                        match value {
                            "sendrecv" => {
                                if let Some(media) = current.as_mut() {
                                    media.direction = SdpDirection::SendRecv;
                                }
                            }
                            "sendonly" => {
                                if let Some(media) = current.as_mut() {
                                    media.direction = SdpDirection::SendOnly;
                                }
                            }
                            "recvonly" => {
                                if let Some(media) = current.as_mut() {
                                    media.direction = SdpDirection::RecvOnly;
                                }
                            }
                            "inactive" => {
                                if let Some(media) = current.as_mut() {
                                    media.direction = SdpDirection::Inactive;
                                }
                            }
                            _ => {}
                        }
                    }
                }
                b'c' => {
                    session.connection = Some(value.to_string());
                }
                b'm' => {
                    if let Some(media) = current.take() {
                        session.media.push(media);
                    }
                    let mut parts = value.split_whitespace();
                    let media_kind = parts.next().unwrap_or("").to_string();
                    let port_text = parts.next().unwrap_or("0");
                    // A media port may be followed by a "/<count>" suffix.
                    let port_text = port_text.split('/').next().unwrap_or("0");
                    let port: u16 = port_text.parse().unwrap_or(0);
                    let protocol = parts.next().unwrap_or("RTP/AVP").to_string();
                    let formats: Vec<u8> = parts
                        .filter_map(|item| item.parse::<u8>().ok())
                        .collect();
                    current = Some(SdpMedia {
                        media: media_kind,
                        port,
                        protocol,
                        formats,
                        rtpmap: Vec::new(),
                        fmtp: Vec::new(),
                        direction: SdpDirection::SendRecv,
                    });
                }
                _ => {}
            }
        }
        if let Some(media) = current.take() {
            session.media.push(media);
        }
        if session.media.is_empty() {
            return None;
        }
        Some(session)
    }

    /// Serialise the session description.
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        out.push_str("v=0\r\n");
        out.push_str("o=- 0 0 IN IP4 127.0.0.1\r\n");
        out.push_str("s=-");
        out.push_str(self.session_name.as_deref().unwrap_or(""));
        out.push_str("\r\n");
        out.push_str("c=IN IP4 127.0.0.1\r\n");
        out.push_str("t=0 0\r\n");
        for media in &self.media {
            out.push_str(&format!("m={} {} {} ", media.media, media.port, media.protocol));
            let formats: Vec<String> = media.formats.iter().map(|f| f.to_string()).collect();
            out.push_str(&formats.join(" "));
            out.push_str("\r\n");
            for (pt, name) in &media.rtpmap {
                out.push_str(&format!("a=rtpmap:{pt} {name}\r\n"));
            }
            for (pt, params) in &media.fmtp {
                out.push_str(&format!("a=fmtp:{pt} {params}\r\n"));
            }
            if media.media.eq_ignore_ascii_case("audio") {
                // Modem audio over VoIP: fixed 20 ms packets, no echo
                // cancellation, no silence suppression. The tones must cross
                // the line untouched and in real time.
                out.push_str("a=ptime:20\r\n");
                out.push_str("a=maxptime:20\r\n");
                out.push_str("a=ecan:off\r\n");
                out.push_str("a=silenceSupp:off\r\n");
            }
            match media.direction {
                SdpDirection::SendRecv => out.push_str("a=sendrecv\r\n"),
                SdpDirection::SendOnly => out.push_str("a=sendonly\r\n"),
                SdpDirection::RecvOnly => out.push_str("a=recvonly\r\n"),
                SdpDirection::Inactive => out.push_str("a=inactive\r\n"),
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_and_parses_g711_offer() {
        let offer = SdpSession::audio(PAYLOAD_PCMU, 4000, "192.0.2.5");
        let text = offer.to_text();
        assert!(text.contains("m=audio 4000 RTP/AVP 0"));
        assert!(text.contains("a=rtpmap:0 PCMU/8000"));
        let parsed = SdpSession::parse(text.as_bytes()).unwrap();
        assert_eq!(parsed.audio_payload(), Some(PAYLOAD_PCMU));
        assert!(parsed.has_g711());
    }

    #[test]
    fn detects_pcma() {
        let body = b"v=0\r\no=- 1 1 IN IP4 1.2.3.4\r\ns=-\r\nc=IN IP4 1.2.3.4\r\nt=0 0\r\n\
m=audio 5004 RTP/AVP 8\r\na=rtpmap:8 PCMA/8000\r\n";
        let parsed = SdpSession::parse(body).unwrap();
        assert_eq!(parsed.audio_payload(), Some(PAYLOAD_PCMA));
    }

    #[test]
    fn rejects_non_g711_codecs() {
        let body = b"v=0\r\no=- 1 1 IN IP4 1.2.3.4\r\ns=-\r\nt=0 0\r\n\
m=audio 5004 RTP/AVP 111\r\na=rtpmap:111 speex/16000\r\n";
        let parsed = SdpSession::parse(body).unwrap();
        assert_eq!(parsed.audio_payload(), None);
        assert!(!parsed.has_g711());
    }

    #[test]
    fn static_payload_without_rtpmap() {
        let body = b"v=0\r\no=- 1 1 IN IP4 1.2.3.4\r\ns=-\r\nt=0 0\r\nm=audio 5004 RTP/AVP 0\r\n";
        let parsed = SdpSession::parse(body).unwrap();
        assert_eq!(parsed.audio_payload(), Some(PAYLOAD_PCMU));
    }

    #[test]
    fn rejects_body_without_media() {
        assert!(SdpSession::parse(b"v=0\r\ns=-\r\n").is_none());
    }
}
