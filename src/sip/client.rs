//! Outbound SIP client.
//!
//! RetroWeb registers with an external SIP provider and places calls using
//! the number the provider gave it. The client is deliberately synchronous:
//! registration is a request/response exchange and an outbound call is
//! established before any media flows, so a blocking model keeps the state
//! machine readable and testable.
//!
//! Digest authentication is supported because most providers challenge both
//! `REGISTER` and `INVITE`.

use std::io;
use std::net::{SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::digest::{authorization_header, DigestChallenge, DigestCredentials};
use super::media::{RtpEndpoint, RtpEndpointConfig};
use super::message::{reason_phrase, SipMessage};
use super::sdp::SdpSession;
use super::transport::{send_udp};

/// Client configuration.
#[derive(Debug, Clone)]
pub struct SipClientConfig {
    /// SIP server to register with and to call.
    pub server: SocketAddr,
    /// SIP realm / domain of the provider.
    pub domain: String,
    /// SIP user name used for registration.
    pub username: String,
    /// SIP user name used for the outgoing From header.
    pub from_user: Option<String>,
    /// Authentication password, when the provider requires one.
    pub password: Option<String>,
    /// SIP user agent string.
    pub user_agent: String,
    /// Registration lifetime in seconds.
    /// REGISTER expiry in seconds. The trunk we dial today always re-registers
    /// on its own timer, so only the config test reads it back.
    #[cfg_attr(not(test), allow(dead_code))]
    pub register_expires: u32,
    /// How long to wait for a response.
    pub response_timeout: Duration,
    /// Lowest RTP port to allocate.
    pub rtp_port_start: u16,
    /// Highest RTP port to allocate.
    pub rtp_port_end: u16,
    /// Address advertised in the SDP.
    pub advertise_address: SocketAddrV4,
    /// The G.711 codec offered in SDP: false is PCMU (payload type 0),
    /// true is PCMA (payload type 8).
    pub alaw: bool,
}

impl Default for SipClientConfig {
    fn default() -> Self {
        SipClientConfig {
            server: SocketAddr::from(([0, 0, 0, 0], 5060)),
            domain: String::new(),
            username: String::new(),
            from_user: None,
            password: None,
            user_agent: "RetroWeb SIP Modem Gateway".to_string(),
            register_expires: 3600,
            response_timeout: Duration::from_secs(10),
            rtp_port_start: 41000,
            rtp_port_end: 41999,
            advertise_address: SocketAddrV4::new(std::net::Ipv4Addr::UNSPECIFIED, 0),
            alaw: false,
        }
    }
}

/// A SIP client bound to a local signalling socket.
pub struct SipClient {
    config: SipClientConfig,
    socket: UdpSocket,
    call_id: String,
    branch: String,
    from_tag: String,
    cseq: u32,
    /// Whether the last REGISTER succeeded. Surfaced by `is_registered`,
    /// which the line-status tests call; the modem path asks the proxy instead.
    #[cfg_attr(not(test), allow(dead_code))]
    registered: bool,
    cancelled_invite: bool,
    local_contact: String,
}

impl SipClient {
    /// Create a client and bind its signalling socket.
    pub fn new(config: SipClientConfig) -> io::Result<SipClient> {
        let socket = UdpSocket::bind(SocketAddr::from(([0, 0, 0, 0], 0)))?;
        // Connect the socket to the server so the local address resolves to
        // the real interface IP instead of the 0.0.0.0 bind address. Via,
        // Contact and the SDP must carry an address the peer can reach.
        socket.connect(&config.server)?;
        let local = socket.local_addr()?;
        let call_id = format!(
            "{}@{}",
            unique_token(),
            match local {
                SocketAddr::V4(v4) => v4.ip().to_string(),
                SocketAddr::V6(v6) => v6.ip().to_string(),
            }
        );
        let branch = format!("z9hG4bK{}", unique_token());
        let local_contact = if config.username.is_empty() {
            format!("<sip:{local}>")
        } else {
            format!("<sip:{}@{local}>", config.username)
        };
        Ok(SipClient {
            config,
            socket,
            call_id,
            branch,
            from_tag: unique_token(),
            cseq: 1,
            registered: false,
            cancelled_invite: false,
            local_contact,
        })
    }

    /// Whether the client completed a registration.
    #[cfg(test)]
    pub fn is_registered(&self) -> bool {
        self.registered
    }

    /// Register with the provider, answering a digest challenge if needed.
    #[cfg(test)]
    pub fn register(&mut self) -> io::Result<RegisterOutcome> {
        let mut request = self.build_register();
        let response = self.send_request(&mut request, "REGISTER")?;
        match response.status {
            Some(200) => {
                self.registered = true;
                Ok(RegisterOutcome::Registered)
            }
            Some(401) | Some(407) => {
                let header = response
                    .header("www-authenticate")
                    .or_else(|| response.header("proxy-authenticate"))
                    .ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::InvalidData,
                            "provider challenged registration without a challenge header",
                        )
                    })?;
                let challenge = DigestChallenge::parse(header).ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "provider sent an unreadable digest challenge",
                    )
                })?;
                let credentials = DigestCredentials {
                    username: self.config.username.clone(),
                    password: self.config.password.clone().unwrap_or_default(),
                };
                let uri = self.register_uri();
                let auth = authorization_header(
                    &credentials,
                    &challenge,
                    "REGISTER",
                    &uri,
                    Some(1),
                    &unique_token(),
                );
                let mut retry = self.build_register();
                retry.set_header("Authorization", &auth);
                let response = self.send_request(&mut retry, "REGISTER")?;
                match response.status {
                    Some(200) => {
                        self.registered = true;
                        Ok(RegisterOutcome::Registered)
                    }
                    Some(code) => Ok(RegisterOutcome::Rejected {
                        status: code,
                        reason: reason_phrase(code).to_string(),
                    }),
                    None => Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "provider sent a malformed registration response",
                    )),
                }
            }
            Some(code) => Ok(RegisterOutcome::Rejected {
                status: code,
                reason: reason_phrase(code).to_string(),
            }),
            None => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "provider sent a malformed registration response",
            )),
        }
    }

    /// Place an outbound call and return it once it is confirmed. The attempt
    /// is aborted (a CANCEL goes to the peer) when `stop` becomes true.
    #[cfg(test)]
    pub fn call(&mut self, target: &str, stop: &AtomicBool) -> io::Result<OutboundCall> {
        self.call_with_progress(target, stop, None)
    }

    pub fn call_with_progress(&mut self, target: &str, stop: &AtomicBool, progress: Option<&mut dyn FnMut(Option<&super::rtp::RtpPacket>)>) -> io::Result<OutboundCall> {
        self.call_impl(target, stop, progress, None, false, None)
    }

    /// The caller's actual G.711 offer constrains the outbound offer.
    /// The relay gets access to the media socket as soon as early SDP arrives.
    pub fn call_passthrough(
        &mut self, target: &str, stop: &AtomicBool, codecs: &[u8],
        nat_traversal: bool, relay: &mut dyn FnMut(&mut RtpEndpoint, u8),
    ) -> io::Result<OutboundCall> {
        self.call_impl(target, stop, None, Some(codecs), nat_traversal, Some(relay))
    }

    fn call_impl(
        &mut self, target: &str, stop: &AtomicBool,
        mut progress: Option<&mut dyn FnMut(Option<&super::rtp::RtpPacket>)>,
        codecs: Option<&[u8]>, nat_traversal: bool,
        mut relay: Option<&mut dyn FnMut(&mut RtpEndpoint, u8)>,
    ) -> io::Result<OutboundCall> {
        // Choose the media address the far end can actually reach. With no
        // explicit setting, prefer a real local interface on the SIP
        // server's own subnet: the server is the far end of this call, so
        // an address it shares a network with is reachable, while whatever
        // the routing table picks by default (a VPN tunnel, say) may only
        // be reachable from inside the VPN and the call would be silent.
        let mut advertise_address = self.config.advertise_address;
        if advertise_address.ip().is_unspecified() {
            if let SocketAddr::V4(peer) = self.config.server {
                if let Some(local) = super::media::pick_local_address_for(*peer.ip()) {
                    advertise_address = SocketAddrV4::new(local, 0);
                }
            }
        }
        let rtp_config = RtpEndpointConfig {
            port_range_start: self.config.rtp_port_start,
            port_range_end: self.config.rtp_port_end,
            advertise_address,
            read_timeout: Duration::from_millis(20),
        };
        let mut media = RtpEndpoint::bind(&rtp_config)?;
        if nat_traversal {
            if let SocketAddr::V4(peer) = self.config.server {
                media.enable_nat_traversal(*peer.ip());
            }
        }
        // A socket bound to 0.0.0.0 cannot discover its own address;
        // advertise the interface the signalling socket resolves to, or the
        // peer sends its audio nowhere and the modems never train.
        if media.advertised().ip().is_unspecified() {
            if let SocketAddr::V4(local) = self.socket.local_addr()? {
                if !local.ip().is_unspecified() {
                    media.local_address = SocketAddrV4::new(*local.ip(), media.port());
                }
            }
        }

        let invite_uri = if target.starts_with("sip:") || target.starts_with("sips:") {
            target.to_string()
        } else {
            format!("sip:{target}@{}", self.config.domain)
        };
        // Advertise the address peers should send media to — never the
        // 127.0.0.1 placeholder, the far end has to reach us.
        let media_ip = media.advertised().ip().to_string();
        let offer_payload = if self.config.alaw { 8u8 } else { 0u8 };
        // Offer both G.711 laws (preferred first) so either-law SBCs can
        // pick one; the answer decides the law actually used.
        let sdp = match codecs {
            Some([pt]) if matches!(*pt, 0 | 8) => SdpSession::audio(*pt, media.port(), &media_ip),
            Some([first, second]) if matches!((*first, *second), (0, 8) | (8, 0)) =>
                SdpSession::audio_dual(*first, media.port(), &media_ip),
            Some(_) => return Err(io::Error::new(io::ErrorKind::InvalidInput, "no supported G.711 offer")),
            None => SdpSession::audio_dual(offer_payload, media.port(), &media_ip),
        };

        self.branch = format!("z9hG4bK{}", unique_token());
        let mut invite_cseq = self.cseq;
        let mut invite = self.build_invite(&invite_uri, sdp.to_text().into_bytes());
        let mut cancel = self.build_cancel(&invite, &invite_uri, invite_cseq);
        let mut response = self.send_invite(&mut invite, &cancel, stop, &mut media, &mut progress, codecs, &mut relay)?;

        if matches!(response.status, Some(401) | Some(407)) {
            // Most providers challenge INVITE as well as REGISTER. Ask once
            // more with credentials once we know the challenge. The new
            // transaction gets a new branch and a higher CSeq number.
            self.branch = format!("z9hG4bK{}", unique_token());
            invite_cseq = self.cseq;
            invite = self.build_invite(&invite_uri, sdp.to_text().into_bytes());
            cancel = self.build_cancel(&invite, &invite_uri, invite_cseq);
            if self.authorize(&mut invite, "INVITE", &response).is_err() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "the SIP server rejected the call credentials",
                ));
            }
            response = self.send_invite(&mut invite, &cancel, stop, &mut media, &mut progress, codecs, &mut relay)?;
        }

        let status = response.status.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "provider sent a malformed INVITE response",
            )
        })?;
        if !(200..=299).contains(&status) {
            return Err(io::Error::new(
                if codecs.is_some() && status == 488 { io::ErrorKind::InvalidData } else { io::ErrorKind::ConnectionRefused },
                format!("SIP call rejected with {status} {}", reason_phrase(status)),
            ));
        }

        // Learn where to send media from the answer.
        let answer = SdpSession::parse(&response.body);
        if let Some(answer) = answer.as_ref() {
            if let Some(port) = answer.audio_port() {
                let address = answer
                    .connection_address()
                    .and_then(|address| address.parse::<std::net::Ipv4Addr>().ok())
                    .filter(|address| !address.is_unspecified() && !address.is_loopback())
                    .unwrap_or_else(|| match self.config.server {
                        SocketAddr::V4(v4) => *v4.ip(),
                        SocketAddr::V6(_) => std::net::Ipv4Addr::LOCALHOST,
                    });
                let remote = SocketAddrV4::new(address, port);
                tracing::info!(%remote, "the far end's RTP address from the SDP");
                if codecs.is_some() { media.update_remote(remote); } else { media.set_remote(remote); }
            }
        }
        let strict_payload = codecs.and_then(|offered| {
            answer.as_ref()?.static_g711().into_iter().find(|pt| offered.contains(pt))
        });
        let payload_type = strict_payload.or_else(|| answer
            .as_ref()
            .and_then(|answer| answer.audio_payload())
            .filter(|payload| matches!(payload, 0 | 8)))
            .unwrap_or(offer_payload);
        // Which law this leg will actually carry. A bridging provider that puts
        // the two legs on different laws delivers untranscoded audio, so this
        // number is the first thing to compare against the inbound leg's.
        tracing::info!(
            payload_type,
            law = if payload_type == 8 { "A-law" } else { "mu-law" },
            "the outbound call negotiated this codec"
        );

        // A 2xx ACK is a new transaction in the established dialog. Send
        // through the configured next hop, using the peer's Contact as target.
        let target = response.header("Contact").and_then(contact_uri).unwrap_or(&invite_uri);
        let remote_to = response.header("To").unwrap_or(&invite_uri).to_string();
        self.branch = format!("z9hG4bK{}", unique_token());
        let mut ack = SipMessage::request("ACK", target);
        ack.set_header("Via", &self.via_header());
        ack.set_header("From", &self.from_header());
        ack.set_header("To", &remote_to);
        ack.set_header("Call-ID", &self.call_id);
        ack.set_header("CSeq", &format!("{invite_cseq} ACK"));
        ack.set_header("Max-Forwards", "70");
        ack.set_header("Contact", &self.local_contact);
        let routes: Vec<String> = response.headers_all("Record-Route").into_iter()
            .rev().map(str::to_owned).collect();
        for route in &routes {
            ack.add_header("Route", route);
        }
        let ack = ack.to_bytes();
        send_udp(&self.socket, &self.config.server, &ack)?;
        // Polling for BYE must not sleep on every 20 ms audio tick.
        if self.socket.set_nonblocking(true).is_err() {
            self.socket.set_read_timeout(Some(Duration::from_millis(1)))?;
        }
        media.set_receive_payload(payload_type);
        let call = OutboundCall {
            call_id: self.call_id.clone(),
            media,
            payload_type,
            target: target.to_string(),
            local_contact: self.local_contact.clone(),
            remote_to,
            routes,
            ack,
            invite_cseq,
        };
        if codecs.is_some() && strict_payload.is_none() {
            let _ = self.hangup(&call);
            return Err(io::Error::new(io::ErrorKind::InvalidData, "destination did not negotiate a common G.711 codec"));
        }
        if self.cancelled_invite || stop.load(Ordering::Acquire) {
            self.hangup(&call)?;
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled SIP dialog cleared"));
        }
        Ok(call)
    }

    fn build_invite(&mut self, invite_uri: &str, sdp_body: Vec<u8>) -> SipMessage {
        let mut invite = SipMessage::request("INVITE", invite_uri);
        invite.set_header("Via", &self.via_header());
        invite.set_header("From", &self.from_header());
        invite.set_header("To", &format!("<{invite_uri}>"));
        invite.set_header("Call-ID", &self.call_id);
        invite.set_header("CSeq", &format!("{} INVITE", self.cseq));
        invite.set_header("Contact", &self.local_contact);
        invite.set_header("User-Agent", &self.config.user_agent);
        invite.set_header("Max-Forwards", "70");
        invite.set_header("Allow", "INVITE, ACK, BYE, CANCEL");
        invite.set_header("Content-Type", "application/sdp");
        self.cseq += 1;
        invite.set_body(sdp_body);
        invite
    }

    fn build_cancel(&self, invite: &SipMessage, invite_uri: &str, invite_cseq: u32) -> SipMessage {
        // A CANCEL must mirror the INVITE's Via branch and CSeq number.
        let mut cancel = SipMessage::request("CANCEL", invite_uri);
        if let Some(via) = invite.header("Via") {
            cancel.set_header("Via", via);
        }
        if let Some(from) = invite.header("From") {
            cancel.set_header("From", from);
        }
        if let Some(to) = invite.header("To") {
            cancel.set_header("To", to);
        }
        cancel.set_header("Call-ID", &self.call_id);
        cancel.set_header("CSeq", &format!("{invite_cseq} CANCEL"));
        cancel.set_header("User-Agent", &self.config.user_agent);
        cancel.set_header("Max-Forwards", "70");
        cancel
    }

    /// Send an INVITE (retransmitting on UDP until the peer answers) and wait
    /// for the final response. Provisional answers such as 100 Trying and
    /// 180 Ringing are progress, never a rejection: they only stop the
    /// retransmissions. When `stop` becomes true the request is cancelled.
    fn send_invite(
        &mut self,
        invite: &mut SipMessage,
        cancel: &SipMessage,
        stop: &AtomicBool,
        media: &mut RtpEndpoint,
        progress: &mut Option<&mut dyn FnMut(Option<&super::rtp::RtpPacket>)>,
        codecs: Option<&[u8]>,
        relay: &mut Option<&mut dyn FnMut(&mut RtpEndpoint, u8)>,
    ) -> io::Result<SipMessage> {
        let mut early = None;
        let mut early_sdp = None;
        let server = self.config.server;
        let mut tick = |response: Option<&SipMessage>| {
            if let Some(response) = response {
                if let Some(sdp) = SdpSession::parse(&response.body) {
                    let selected = match codecs {
                        Some(offered) => sdp.static_g711().into_iter().find(|pt| offered.contains(pt)),
                        None => sdp.audio_payload(),
                    };
                    if let (Some(port), Some(pt)) = (sdp.audio_port(), selected) {
                        if port != 0 && matches!(pt, 0 | 8) {
                            let ip = sdp.connection_address().and_then(|v| v.parse::<std::net::Ipv4Addr>().ok()).filter(|v| !v.is_unspecified()).unwrap_or_else(|| match server { SocketAddr::V4(v) => *v.ip(), _ => std::net::Ipv4Addr::LOCALHOST });
                            let remote = SocketAddrV4::new(ip, port);
                            if codecs.is_some() { media.update_remote(remote); } else { media.set_remote(remote); }
                            media.set_receive_payload(pt);
                            media.start_playout();
                            early = Some(pt);
                            early_sdp = Some(response.body.clone());
                        }
                    }
                }
            } else {
                if let Some(bridge) = relay.as_mut() {
                    if let Some(pt) = early { bridge(media, pt); }
                } else if let Some(play) = progress.as_mut() {
                    let packet = if early.is_some() { media.recv().ok().flatten() } else { None };
                    play(packet.as_ref());
                }
            }
        };
        let result = self.send_request_progress(invite, "INVITE", Some(stop), Some(&mut tick));
        match result {
            Ok(mut response) => {
                if response.status.is_some_and(|code| (200..300).contains(&code)) && response.body.is_empty() {
                    if let Some(body) = early_sdp { response.body = body; }
                }
                // A challenge or rejection must be ACKed on the INVITE
                // branch before starting another transaction.
                if response.status.is_some_and(|code| code >= 300) {
                    let mut ack = cancel.clone();
                    ack.method = Some("ACK".into());
                    if let Some(to) = response.header("To") {
                        ack.set_header("To", to);
                    }
                    if let Some(cseq) = invite.header("CSeq") {
                        ack.set_header("CSeq", &cseq.replace("INVITE", "ACK"));
                    }
                    send_udp(&self.socket, &self.config.server, &ack.to_bytes())?;
                }
                Ok(response)
            }
            Err(err) if matches!(err.kind(), io::ErrorKind::Interrupted | io::ErrorKind::TimedOut) => {
                // Keep the INVITE transaction alive during cancellation:
                // a successful final response can cross our CANCEL.
                let deadline = Instant::now() + Duration::from_secs(32);
                let mut next = Instant::now();
                let mut cancel_final = false;
                let mut buffer = vec![0u8; 65536];
                self.socket.set_read_timeout(Some(Duration::from_millis(250)))?;
                while Instant::now() < deadline {
                    if !cancel_final && Instant::now() >= next {
                        let _ = send_udp(&self.socket, &self.config.server, &cancel.to_bytes());
                        next = Instant::now() + Duration::from_secs(1);
                    }
                    let Ok(n) = self.socket.recv(&mut buffer) else { continue; };
                    let Ok(response) = SipMessage::parse(&buffer[..n]) else { continue; };
                    if !response.is_response() || response.header("Call-ID") != invite.header("Call-ID") { continue; }
                    let status = response.status.unwrap_or(0);
                    if matches_cseq(&response, cancel.header("CSeq").unwrap_or_default()) {
                        cancel_final = status >= 200;
                        continue;
                    }
                    if !matches_cseq(&response, invite.header("CSeq").unwrap_or_default()) || status < 200 { continue; }
                    if status < 300 { self.cancelled_invite = true; return Ok(response); }
                    let mut ack = cancel.clone();
                    ack.method = Some("ACK".into());
                    if let Some(to) = response.header("To") { ack.set_header("To", to); }
                    if let Some(cseq) = invite.header("CSeq") { ack.set_header("CSeq", &cseq.replace("INVITE", "ACK")); }
                    send_udp(&self.socket, &self.config.server, &ack.to_bytes())?;
                    tracing::info!(status, "outbound SIP cancellation confirmed");
                    return Err(err);
                }
                tracing::warn!("outbound SIP cancellation unconfirmed");
                Err(err)
            }
            Err(err) => Err(err),
        }
    }

    /// Answer a 401/407 challenge by adding an Authorization header to
    /// `request`. Returns an error when no usable credentials exist.
    fn authorize(
        &mut self,
        request: &mut SipMessage,
        method: &str,
        challenge_response: &SipMessage,
    ) -> io::Result<()> {
        let header = challenge_response
            .header("WWW-Authenticate")
            .or_else(|| challenge_response.header("Proxy-Authenticate"))
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "the SIP challenge came without a challenge header",
                )
            })?;
        let challenge = DigestChallenge::parse(header).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "the SIP challenge could not be parsed",
            )
        })?;
        let Some(password) = self.config.password.as_deref() else {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the SIP server requires a password that is not configured",
            ));
        };
        let credentials = DigestCredentials {
            username: self.config.username.clone(),
            password: password.to_string(),
        };
        let uri = request.uri.clone().unwrap_or_default();
        let auth = authorization_header(
            &credentials,
            &challenge,
            method,
            &uri,
            Some(1),
            &unique_token(),
        );
        let header = if challenge_response.status == Some(407) {
            "Proxy-Authorization"
        } else {
            "Authorization"
        };
        request.set_header(header, &auth);
        Ok(())
    }

    /// Poll the signalling socket while a call is up. Returns true once the
    /// peer has cleared the call down (its BYE has been acknowledged).
    pub fn poll_hangup(&self, call: &OutboundCall) -> bool {
        let mut buffer = vec![0u8; 64 * 1024];
        let mut ended = false;
        loop {
            let len = match self.socket.recv(&mut buffer) {
                Ok(len) => len,
                Err(_) => break,
            };
            let Ok(message) = SipMessage::parse(&buffer[..len]) else {
                continue;
            };
            let call_id = message.header("Call-ID").unwrap_or_default();
            if call_id != call.call_id {
                continue;
            }
            // Lost final ACK: the peer retransmits its 200 until acknowledged.
            if message.status.is_some_and(|code| (200..300).contains(&code))
                && matches_cseq(&message, &format!("{} INVITE", call.invite_cseq))
                && message.header("To") == Some(call.remote_to.as_str())
            {
                let _ = send_udp(&self.socket, &self.config.server, &call.ack);
                continue;
            }
            let Some(method) = message.method.as_deref() else {
                continue;
            };
            let mut response = match in_dialog_reply(method) {
                InDialog::Answer { code, reason, allow } => {
                    let mut response = SipMessage::response(code, reason);
                    if !allow.is_empty() {
                        response.set_header("Allow", allow);
                    }
                    response
                }
                InDialog::Silent => continue,
            };
            for via in message.headers_all("Via") { response.add_header("Via", via); }
            if let Some(from) = message.header("From") {
                response.set_header("From", from);
            }
            if let Some(to) = message.header("To") {
                response.set_header("To", to);
            }
            response.set_header("Call-ID", &call.call_id);
            if let Some(cseq) = message.header("CSeq") {
                response.set_header("CSeq", cseq);
            }
            if send_udp(&self.socket, &self.config.server, &response.to_bytes()).is_ok() && method == "BYE" { ended = true; }
        }
        ended
    }

    /// Retain signaling only, so a lost BYE response can be recovered
    /// without keeping the modem or serial session alive.
    pub fn retain_bye_responder(&self, call: &OutboundCall) -> io::Result<()> {
        let socket = self.socket.try_clone()?;
        let call_id = call.call_id.clone();
        let remote_to = call.remote_to.clone();
        let local_from = self.from_header();
        let server = self.config.server;
        std::thread::Builder::new().name("sip-bye-responder".into()).spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(32);
            let mut buffer = vec![0u8; 65536];
            while Instant::now() < deadline {
                match socket.recv(&mut buffer) {
                    Ok(n) => {
                        let Ok(message) = SipMessage::parse(&buffer[..n]) else { continue; };
                        if message.method.as_deref() != Some("BYE") || message.header("Call-ID") != Some(call_id.as_str()) { continue; }
                        let tag = |v: &str| v.split(';').find_map(|p| p.trim().strip_prefix("tag=")).map(str::to_owned);
                        if message.header("From").and_then(tag) != tag(&remote_to) || message.header("To").and_then(tag) != tag(&local_from) { continue; }
                        let mut reply = SipMessage::response(200, "OK");
                        for via in message.headers_all("Via") { reply.add_header("Via", via); }
                        for name in ["From", "To", "Call-ID", "CSeq"] {
                            if let Some(value) = message.header(name) { reply.set_header(name, value); }
                        }
                        let _ = send_udp(&socket, &server, &reply.to_bytes());
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(20)),
                }
            }
        })?;
        Ok(())
    }

    /// Send a BYE for the current call.
    pub fn hangup(&mut self, call: &OutboundCall) -> io::Result<()> {
        self.branch = format!("z9hG4bK{}", unique_token());
        let mut bye = SipMessage::request("BYE", &call.target);
        bye.set_header("Max-Forwards", "70");
        for route in &call.routes {
            bye.add_header("Route", route);
        }
        bye.set_header("Via", &self.via_header());
        bye.set_header("From", &self.from_header());
        bye.set_header("To", &call.remote_to);
        bye.set_header("Call-ID", &call.call_id);
        bye.set_header("CSeq", &format!("{} BYE", self.cseq));
        bye.set_header("Contact", &call.local_contact);
        self.cseq += 1;
        let response: io::Result<SipMessage> = (|| {
            for attempt in 0..3 {
                let response = self.send_request_cancellable(&mut bye, "BYE", None)?;
                if !matches!(response.status, Some(401 | 407)) || attempt == 2 {
                    return Ok(response);
                }
                self.authorize(&mut bye, "BYE", &response)?;
                self.branch = format!("z9hG4bK{}", unique_token());
                bye.set_header("Via", &self.via_header());
                bye.set_header("CSeq", &format!("{} BYE", self.cseq));
                self.cseq += 1;
            }
            unreachable!()
        })();
        self.socket.set_nonblocking(true)?;
        let status = response?.status.unwrap_or(0);
        if (200..300).contains(&status) || status == 481 {
            tracing::info!(status, "outbound SIP termination confirmed");
            Ok(())
        } else {
            Err(io::Error::new(io::ErrorKind::Other, format!("SIP BYE rejected: {status}")))
        }
    }

    #[cfg(test)]
    fn build_register(&mut self) -> SipMessage {
        let uri = self.register_uri();
        let mut request = SipMessage::request("REGISTER", &uri);
        request.set_header("Via", &self.via_header());
        request.set_header("From", &self.from_header());
        request.set_header("To", &format!("<sip:{}@{}>", self.config.username, self.config.domain));
        request.set_header("Call-ID", &self.call_id);
        request.set_header("CSeq", &format!("{} REGISTER", self.cseq));
        request.set_header("Contact", &self.local_contact);
        request.set_header("User-Agent", &self.config.user_agent);
        request.set_header("Expires", &self.config.register_expires.to_string());
        request.set_header("Max-Forwards", "70");
        self.cseq += 1;
        request
    }

    #[cfg(test)]
    fn register_uri(&self) -> String {
        format!("sip:{}@{}", self.config.domain, self.config.domain)
    }

    fn from_header(&self) -> String {
        let user = self
            .config
            .from_user
            .as_deref()
            .unwrap_or(&self.config.username);
        format!("<sip:{user}@{}>;tag={}", self.config.domain, self.from_tag)
    }

    fn via_header(&self) -> String {
        let local = self.socket.local_addr().unwrap();
        format!(
            "SIP/2.0/UDP {}:{};branch={};rport",
            match local {
                SocketAddr::V4(v4) => v4.ip().to_string(),
                SocketAddr::V6(v6) => v6.ip().to_string(),
            },
            local.port(),
            self.branch
        )
    }

    /// Send a request and wait for the final response, skipping provisional
    /// answers. A 401/407 challenge is returned to the caller.
    #[cfg(test)]
    fn send_request(&mut self, request: &mut SipMessage, method: &str) -> io::Result<SipMessage> {
        self.send_request_cancellable(request, method, None)
    }

    /// `send_request` with UDP retransmission and an optional cancellation
    /// flag. The request is resent every second until the peer answers;
    /// provisional responses (1xx — 100 Trying is progress, not a rejection)
    /// stop the retransmissions but keep the wait going for the final answer.
    fn send_request_cancellable(
        &mut self,
        request: &mut SipMessage,
        method: &str,
        stop: Option<&AtomicBool>,
    ) -> io::Result<SipMessage> {
        self.send_request_progress(request, method, stop, None)
    }

    fn send_request_progress(&mut self, request: &mut SipMessage, method: &str, stop: Option<&AtomicBool>, mut progress: Option<&mut dyn FnMut(Option<&SipMessage>)>) -> io::Result<SipMessage> {
        self.socket.set_nonblocking(false)?;
        send_udp(&self.socket, &self.config.server, &request.to_bytes())?;
        let deadline = Instant::now() + if method == "BYE" { self.config.response_timeout.min(Duration::from_secs(32)) } else { self.config.response_timeout };
        let mut buffer = vec![0u8; 64 * 1024];
        let mut sent_at = Instant::now();
        let mut provisional = false;
        loop {
            if stop.is_some_and(|stop| stop.load(Ordering::Acquire)) {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "the SIP request was cancelled",
                ));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("no SIP response to {method}"),
                ));
            }
            if (!provisional || method == "BYE") && sent_at.elapsed() >= Duration::from_secs(1) {
                let _ = send_udp(&self.socket, &self.config.server, &request.to_bytes());
                sent_at = Instant::now();
            }
            if let Some(tick) = progress.as_mut() { tick(None); }
            self.socket.set_read_timeout(Some(remaining.min(Duration::from_millis(if progress.is_some() { 10 } else { 500 }))))?;
            let len = match self.socket.recv(&mut buffer) {
                Ok(len) => len,
                Err(err)
                    if matches!(
                        err.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    continue
                }
                Err(err) => return Err(err),
            };
            let message = match SipMessage::parse(&buffer[..len]) {
                Ok(message) => message,
                Err(err) => {
                    tracing::debug!(%err, "ignoring malformed SIP response");
                    continue;
                }
            };
            if method == "BYE" && message.method.as_deref() == Some("BYE") && message.header("Call-ID") == request.header("Call-ID") {
                let mut reply = SipMessage::response(200, "OK");
                for via in message.headers_all("Via") { reply.add_header("Via", via); }
                for name in ["From", "To", "Call-ID", "CSeq"] {
                    if let Some(value) = message.header(name) { reply.set_header(name, value); }
                }
                send_udp(&self.socket, &self.config.server, &reply.to_bytes())?;
                continue;
            }
            if method == "BYE" && message.is_response() {
                let branch = |v: &str| v.split(';').find_map(|p| p.trim().strip_prefix("branch=")).map(str::to_owned);
                let expected = request.header("Via").and_then(branch);
                if expected.is_none() || message.header("Via").and_then(branch) != expected { continue; }
            }
            // Ignore responses for other transactions.
            let call_id = message.header("Call-ID").unwrap_or_default();
            if !message.is_response() || call_id != self.call_id
                || !matches_cseq(&message, request.header("CSeq").unwrap_or_default())
            {
                continue;
            }
            let status = message.status.unwrap_or(0);
            if (100..200).contains(&status) {
                // Provisional: progress; keep waiting for the final answer.
                provisional = true;
                if let Some(tick) = progress.as_mut() { tick(Some(&message)); }
                continue;
            }
            return Ok(message);
        }
    }
}

/// The outcome of a registration attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg(test)]
pub enum RegisterOutcome {
    Registered,
    Rejected { status: u16, reason: String },
}

/// An established outbound call.
pub struct OutboundCall {
    pub call_id: String,
    /// The RTP endpoint carrying the call's media.
    pub media: RtpEndpoint,
    /// Negotiated G.711 payload type: 0 is PCMU, 8 is PCMA.
    pub payload_type: u8,
    /// The request URI the call was placed to.
    pub target: String,
    /// The local contact URI.
    pub local_contact: String,
    remote_to: String,
    routes: Vec<String>,
    ack: Vec<u8>,
    invite_cseq: u32,
}

fn matches_cseq(response: &SipMessage, expected: &str) -> bool {
    response.header("CSeq").is_some_and(|value| {
        value.split_ascii_whitespace().eq(expected.split_ascii_whitespace())
    })
}

pub(super) fn contact_uri(value: &str) -> Option<&str> {
    let uri = match value.split_once('<') {
        Some((_, rest)) => rest.split_once('>')?.0,
        None => value.split(';').next()?,
    }.trim();
    (uri.starts_with("sip:") && !uri.contains(char::is_whitespace)).then_some(uri)
}

pub(crate) fn unique_token() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut state = nanos ^ ((std::process::id() as u128) << 64);
    state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    format!("{:x}", (z as u64) ^ ((z >> 64) as u64))
}

/// How the dialler answers a request that arrives inside a live call.
///
/// Answering `405` to everything looked harmless and was not. A provider polls
/// an established dialog with `OPTIONS` to find out the endpoint is still there,
/// and a softswitch that gets `405 Method Not Allowed` instead of `200 OK` can
/// decide the far side is broken and clear the call down - which is exactly the
/// shape a "modem never answered" failure takes on this trunk. `INFO` is how the
/// other side reports DTMF in some deployments, and a mid-call `INVITE` is a
/// re-negotiation we genuinely cannot honour, so it gets the honest answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InDialog<'a> {
    /// Reply with this status, and this `Allow` list when it is not empty.
    Answer {
        code: u16,
        reason: &'a str,
        allow: &'a str,
    },
    /// Do not answer at all (a transaction the peer completes itself).
    Silent,
}

const DIALOG_ALLOW: &str = "INVITE, ACK, BYE, CANCEL, OPTIONS, INFO, UPDATE, NOTIFY, MESSAGE";

fn in_dialog_reply(method: &str) -> InDialog<'static> {
    match method {
        "BYE" => InDialog::Answer { code: 200, reason: "OK", allow: "" },
        "OPTIONS" | "INFO" | "UPDATE" | "NOTIFY" | "PRACK" | "MESSAGE" => InDialog::Answer {
            code: 200,
            reason: "OK",
            allow: DIALOG_ALLOW,
        },
        "INVITE" => InDialog::Answer {
            // A re-INVITE wants the media description changed; this dialler has
            // no way to re-train a modem mid-call, so refuse the negotiation
            // rather than pretend. 488 keeps the dialog alive, 405 does not
            // belong here at all: the method is known, the offer is not.
            code: 488,
            reason: "Not Acceptable Here",
            allow: "",
        },
        "ACK" | "CANCEL" => InDialog::Silent,
        _ => InDialog::Answer {
            code: 405,
            reason: "Method Not Allowed",
            allow: DIALOG_ALLOW,
        },
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_live_dialog_answers_options_with_200_ok() {
        // The provider polls us; a 405 there has been seen on the wire before a
        // clear-down, and it is the wrong answer regardless.
        assert_eq!(
            in_dialog_reply("OPTIONS"),
            InDialog::Answer { code: 200, reason: "OK", allow: DIALOG_ALLOW }
        );
        assert_eq!(
            in_dialog_reply("INFO"),
            InDialog::Answer { code: 200, reason: "OK", allow: DIALOG_ALLOW }
        );
        assert!(matches!(in_dialog_reply("BYE"), InDialog::Answer { code: 200, .. }));
        assert_eq!(in_dialog_reply("ACK"), InDialog::Silent);
        // A re-INVITE is refused as an unacceptable offer, not as an unknown
        // method, and it must not be answered 405.
        assert!(matches!(
            in_dialog_reply("INVITE"),
            InDialog::Answer { code: 488, .. }
        ));
        assert!(matches!(
            in_dialog_reply("SUBSCRIBE"),
            InDialog::Answer { code: 405, .. }
        ));
    }
    use super::*;
    use std::net::UdpSocket;
    use std::thread;

    #[test]
    fn provisional_media_survives_answer() {
        for audible in [true, false] {
            let proxy = UdpSocket::bind("127.0.0.1:0").unwrap();
            proxy.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let mut client = SipClient::new(SipClientConfig {
                server: proxy.local_addr().unwrap(),
                domain: "example.org".into(),
                response_timeout: Duration::from_secs(3),
                ..Default::default()
            }).unwrap();
            let peer = client.socket.local_addr().unwrap();
            let task = thread::spawn(move || {
                let mut buf = [0; 8192];
                let n = proxy.recv(&mut buf).unwrap();
                let invite = SipMessage::parse(&buf[..n]).unwrap();
                let offer = SdpSession::parse(&invite.body).unwrap();
                let destination = SocketAddrV4::new(std::net::Ipv4Addr::LOCALHOST, offer.audio_port().unwrap());
                let rtp = UdpSocket::bind("127.0.0.1:0").unwrap();
                let reply = |status| {
                    let mut msg = SipMessage::response(status, reason_phrase(status));
                    for name in ["Via", "From", "Call-ID", "CSeq"] {
                        msg.set_header(name, invite.header(name).unwrap());
                    }
                    msg.set_header("To", "<sip:bob@example.org>;tag=early");
                    msg
                };
                proxy.send_to(&reply(180).to_bytes(), peer).unwrap();
                thread::sleep(Duration::from_millis(80));
                let mut early = reply(183);
                early.set_body(SdpSession::audio_dual(8, rtp.local_addr().unwrap().port(), "127.0.0.1").to_text().into_bytes());
                proxy.send_to(&early.to_bytes(), peer).unwrap();
                thread::sleep(Duration::from_millis(40));
                for seq in 0u16..20 {
                    let mut packet = vec![0x80, 8];
                    packet.extend_from_slice(&seq.to_be_bytes());
                    packet.extend_from_slice(&(u32::from(seq)*160).to_be_bytes());
                    packet.extend_from_slice(&1234u32.to_be_bytes());
                    packet.extend_from_slice(&[0x80;160]);
                    rtp.send_to(&packet, destination).unwrap();
                    thread::sleep(Duration::from_millis(20));
                }
                proxy.send_to(&reply(200).to_bytes(), peer).unwrap();
                let n = proxy.recv(&mut buf).unwrap();
                assert_eq!(SipMessage::parse(&buf[..n]).unwrap().method.as_deref(), Some("ACK"));
            });
            let mut waiting = 0;
            let mut received = 0;
            let mut progress = |packet: Option<&super::super::rtp::RtpPacket>| {
                if let Some(packet) = packet {
                    assert_eq!(packet.payload_type, 8);
                    received += 1;
                } else { waiting += 1; }
            };
            let call = client.call_with_progress("bob", &AtomicBool::new(false), if audible { Some(&mut progress) } else { None }).unwrap();
            assert_eq!(call.payload_type, 8);
            if audible { assert!(waiting > 0 && received > 0); }
            task.join().unwrap();
        }
    }

    #[test]
    fn challenged_invite_keeps_dialog_and_reacks_duplicate_success() {
        let proxy = UdpSocket::bind("127.0.0.1:0").unwrap();
        proxy.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let mut client = SipClient::new(SipClientConfig {
            server: proxy.local_addr().unwrap(),
            domain: "example.org".into(),
            username: "alice".into(),
            password: Some("example".into()),
            response_timeout: Duration::from_secs(3),
            ..Default::default()
        }).unwrap();
        let peer = client.socket.local_addr().unwrap();
        let receive = |socket: &UdpSocket| {
            let mut buf = [0; 8192];
            let n = socket.recv(&mut buf).unwrap();
            SipMessage::parse(&buf[..n]).unwrap()
        };
        let provider = proxy.try_clone().unwrap();
        let task = thread::spawn(move || {
            let reply = |request: &SipMessage, status| {
                let mut msg = SipMessage::response(status, reason_phrase(status));
                for name in ["Via", "From", "Call-ID", "CSeq"] {
                    msg.set_header(name, request.header(name).unwrap());
                }
                msg.set_header("To", "<sip:bob@example.org>;tag=remote");
                msg
            };
            let first = receive(&provider);
            let mut challenge = reply(&first, 407);
            challenge.set_header("Proxy-Authenticate", r#"Digest realm="example.org", nonce="test""#);
            provider.send_to(&challenge.to_bytes(), peer).unwrap();
            let ack = receive(&provider);
            assert_eq!(ack.method.as_deref(), Some("ACK"));
            assert_eq!(first.header("Via"), ack.header("Via"));
            let second = receive(&provider);
            assert_eq!(first.header("From"), second.header("From"));
            assert_ne!(first.header("Via"), second.header("Via"));
            assert!(second.header("Proxy-Authorization").is_some());
            provider.send_to(&challenge.to_bytes(), peer).unwrap();
            let mut ok = reply(&second, 200);
            ok.set_header("m", "<sip:bob@127.0.0.1:5080>");
            ok.set_header("CSeq", "2  INVITE");
            ok.add_header("Record-Route", "<sip:proxy.example.org;lr>");
            ok.set_body(SdpSession::audio_dual(8, 9000, "127.0.0.1").to_text().into_bytes());
            provider.send_to(&ok.to_bytes(), peer).unwrap();
            let ack = receive(&provider);
            assert_ne!(ack.header("Via"), second.header("Via"));
            assert_eq!(ack.header("From"), first.header("From"));
            assert_eq!(ack.header("To"), ok.header("To"));
            assert_eq!(ack.uri.as_deref(), Some("sip:bob@127.0.0.1:5080"));
            assert_eq!(ack.header("Route"), ok.header("Record-Route"));
            provider.send_to(&ok.to_bytes(), peer).unwrap();
            ack
        });
        let call = client.call("bob", &AtomicBool::new(false)).unwrap();
        let ack = task.join().unwrap();
        assert!(!client.poll_hangup(&call));
        assert_eq!(receive(&proxy), ack);
        let responder = proxy.try_clone().unwrap();
        let task = thread::spawn(move || {
            let first = receive(&responder);
            let retry = receive(&responder);
            assert_eq!(first, retry);
            let mut challenge = SipMessage::response(407, "Proxy Authentication Required");
            for name in ["Via", "From", "To", "Call-ID", "CSeq"] {
                challenge.set_header(name, retry.header(name).unwrap());
            }
            challenge.set_header("Proxy-Authenticate", r#"Digest realm="example.org", nonce="bye-test""#);
            responder.send_to(&challenge.to_bytes(), peer).unwrap();
            let bye = receive(&responder);
            assert_eq!(bye.method.as_deref(), Some("BYE"));
            assert_ne!(bye.header("Via"), retry.header("Via"));
            assert_ne!(bye.header("CSeq"), retry.header("CSeq"));
            assert!(bye.header("Proxy-Authorization").is_some());
            assert_eq!(bye.uri, retry.uri);
            for name in ["From", "To", "Call-ID", "Route"] {
                assert_eq!(bye.header(name), retry.header(name));
            }
            responder.send_to(&challenge.to_bytes(), peer).unwrap();
            let mut response = SipMessage::response(200, "OK");
            for name in ["Via", "From", "To", "Call-ID", "CSeq"] {
                response.set_header(name, bye.header(name).unwrap());
            }
            responder.send_to(&response.to_bytes(), peer).unwrap();
            bye
        });
        client.hangup(&call).unwrap();
        let bye = task.join().unwrap();
        assert_eq!(bye.method.as_deref(), Some("BYE"));
        assert_eq!(bye.uri, ack.uri);
        for name in ["From", "To", "Call-ID", "Route"] {
            assert_eq!(bye.header(name), ack.header(name));
        }
    }

    #[test]
    fn remote_bye_responder_survives_client_drop() {
        let proxy = UdpSocket::bind("127.0.0.1:0").unwrap();
        proxy.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let mut client = SipClient::new(SipClientConfig {
            server: proxy.local_addr().unwrap(),
            domain: "example.org".into(),
            username: "alice".into(),
            password: Some("example".into()),
            response_timeout: Duration::from_secs(3),
            ..Default::default()
        }).unwrap();
        let peer = client.socket.local_addr().unwrap();
        let receive = |socket: &UdpSocket| {
            let mut buf = [0; 8192];
            let n = socket.recv(&mut buf).unwrap();
            SipMessage::parse(&buf[..n]).unwrap()
        };
        let provider = proxy.try_clone().unwrap();
        let task = thread::spawn(move || {
            let reply = |request: &SipMessage, status| {
                let mut msg = SipMessage::response(status, reason_phrase(status));
                for name in ["Via", "From", "Call-ID", "CSeq"] {
                    msg.set_header(name, request.header(name).unwrap());
                }
                msg.set_header("To", "<sip:bob@example.org>;tag=remote");
                msg
            };
            let first = receive(&provider);
            let mut challenge = reply(&first, 407);
            challenge.set_header("Proxy-Authenticate", r#"Digest realm="example.org", nonce="test""#);
            provider.send_to(&challenge.to_bytes(), peer).unwrap();
            let ack = receive(&provider);
            assert_eq!(ack.method.as_deref(), Some("ACK"));
            assert_eq!(first.header("Via"), ack.header("Via"));
            let second = receive(&provider);
            assert_eq!(first.header("From"), second.header("From"));
            assert_ne!(first.header("Via"), second.header("Via"));
            assert!(second.header("Proxy-Authorization").is_some());
            provider.send_to(&challenge.to_bytes(), peer).unwrap();
            let mut ok = reply(&second, 200);
            ok.set_header("m", "<sip:bob@127.0.0.1:5080>");
            ok.set_header("CSeq", "2  INVITE");
            ok.add_header("Record-Route", "<sip:proxy.example.org;lr>");
            ok.set_body(SdpSession::audio_dual(8, 9000, "127.0.0.1").to_text().into_bytes());
            provider.send_to(&ok.to_bytes(), peer).unwrap();
            let ack = receive(&provider);
            assert_ne!(ack.header("Via"), second.header("Via"));
            assert_eq!(ack.header("From"), first.header("From"));
            assert_eq!(ack.header("To"), ok.header("To"));
            assert_eq!(ack.uri.as_deref(), Some("sip:bob@127.0.0.1:5080"));
            assert_eq!(ack.header("Route"), ok.header("Record-Route"));
            provider.send_to(&ok.to_bytes(), peer).unwrap();
            ack
        });
        let call = client.call("bob", &AtomicBool::new(false)).unwrap();
        let ack = task.join().unwrap();
        assert!(!client.poll_hangup(&call));
        assert_eq!(receive(&proxy), ack);
        let mut bye = SipMessage::request("BYE", "sip:alice@example.org");
        bye.set_header("From", ack.header("To").unwrap());
        bye.set_header("To", ack.header("From").unwrap());
        bye.set_header("Call-ID", &call.call_id);
        bye.set_header("CSeq", "42 BYE");
        bye.set_header("Via", "SIP/2.0/UDP localhost;branch=z9hG4bKremote");
        proxy.send_to(&bye.to_bytes(), peer).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !client.poll_hangup(&call) {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(10));
        }
        let first = receive(&proxy);
        assert_eq!(first.status, Some(200));
        client.retain_bye_responder(&call).unwrap();
        drop(client);
        drop(call);
        proxy.send_to(&bye.to_bytes(), peer).unwrap();
        assert_eq!(receive(&proxy), first);
    }

    #[test]
    fn timed_out_invite_clears_late_answer_without_stopping_modem() {
        cancellation_case(true);
    }

    #[test]
    fn timed_out_invite_retries_cancel_and_acks_rejection() {
        cancellation_case(false);
    }

    fn cancellation_case(late_answer: bool) {
        let proxy = UdpSocket::bind("127.0.0.1:0").unwrap();
        proxy.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut client = SipClient::new(SipClientConfig {
            server: proxy.local_addr().unwrap(),
            domain: "example.org".into(),
            username: "alice".into(),
            response_timeout: Duration::from_millis(300),
            ..Default::default()
        }).unwrap();
        let peer = client.socket.local_addr().unwrap();
        let task = thread::spawn(move || {
            let receive = || {
                let mut buf = [0; 8192];
                let n = proxy.recv(&mut buf).unwrap();
                SipMessage::parse(&buf[..n]).unwrap()
            };
            let reply = |request: &SipMessage, status| {
                let mut response = SipMessage::response(status, reason_phrase(status));
                for name in ["Via", "From", "Call-ID", "CSeq"] {
                    response.set_header(name, request.header(name).unwrap());
                }
                response.set_header("To", "<sip:bob@example.org>;tag=remote");
                response
            };
            let invite = receive();
            proxy.send_to(&reply(&invite, 180).to_bytes(), peer).unwrap();
            let cancel = receive();
            assert_eq!(cancel.method.as_deref(), Some("CANCEL"));
            assert_eq!(cancel.header("Via"), invite.header("Via"));
            if !late_answer {
                assert_eq!(receive(), cancel);
                proxy.send_to(&reply(&cancel, 200).to_bytes(), peer).unwrap();
                proxy.send_to(&reply(&invite, 487).to_bytes(), peer).unwrap();
                let ack = receive();
                assert_eq!(ack.method.as_deref(), Some("ACK"));
                assert_eq!(ack.header("Via"), invite.header("Via"));
            } else {
                let mut ok = reply(&invite, 200);
                ok.set_header("Contact", "<sip:bob@127.0.0.1:5080>");
                ok.set_body(SdpSession::audio_dual(8, 9000, "127.0.0.1").to_text().into_bytes());
                proxy.send_to(&ok.to_bytes(), peer).unwrap();
                let ack = receive();
                assert_eq!(ack.method.as_deref(), Some("ACK"));
                let bye = receive();
                assert_eq!(bye.method.as_deref(), Some("BYE"));
                assert_eq!(bye.uri, ack.uri);
                proxy.send_to(&reply(&bye, 200).to_bytes(), peer).unwrap();
            }
        });
        let stop = AtomicBool::new(false);
        assert!(client.call("bob", &stop).is_err());
        assert!(!stop.load(Ordering::Acquire));
        task.join().unwrap();
    }

    /// A tiny provider that answers REGISTER with a digest challenge and
    /// accepts the authenticated retry.
    fn spawn_provider(
        expected_user: &'static str,
        password: &'static str,
    ) -> (SocketAddr, thread::JoinHandle<()>) {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let address = socket.local_addr().unwrap();
        let handle = thread::spawn(move || {
            let mut buffer = vec![0u8; 8192];
            let (len, from) = socket.recv_from(&mut buffer).unwrap();
            let request = SipMessage::parse(&buffer[..len]).unwrap();
            assert_eq!(request.method.as_deref(), Some("REGISTER"));
            let challenge = DigestChallenge {
                realm: "sip.example.org".to_string(),
                nonce: "nonce-1234".to_string(),
                opaque: None,
                algorithm: Some("MD5".to_string()),
                qop: Some("auth".to_string()),
                domain: None,
                stale: false,
            };
            let mut response = SipMessage::response(401, "Unauthorized");
            for name in ["Via", "From", "To", "Call-ID", "CSeq"] {
                for value in request.headers_all(name) {
                    response.add_header(name, value);
                }
            }
            response.set_header(
                "WWW-Authenticate",
                &format!(
                    "Digest realm=\"{}\", nonce=\"{}\", algorithm=MD5, qop=\"auth\"",
                    challenge.realm, challenge.nonce
                ),
            );
            socket.send_to(&response.to_bytes(), from).unwrap();

            let (len, from) = socket.recv_from(&mut buffer).unwrap();
            let request = SipMessage::parse(&buffer[..len]).unwrap();
            let auth = request.header("authorization").unwrap_or_default().to_string();
            let credentials = DigestCredentials {
                username: expected_user.to_string(),
                password: password.to_string(),
            };
            let uri = format!("sip:sip.example.org@sip.example.org");
            let expected = authorization_header(
                &credentials,
                &challenge,
                "REGISTER",
                &uri,
                Some(1),
                auth.split("cnonce=\"").nth(1).unwrap_or("").split('"').next().unwrap_or(""),
            );
            assert_eq!(auth, expected, "digest response mismatch");
            let mut response = SipMessage::response(200, "OK");
            for name in ["Via", "From", "To", "Call-ID", "CSeq"] {
                for value in request.headers_all(name) {
                    response.add_header(name, value);
                }
            }
            socket.send_to(&response.to_bytes(), from).unwrap();
        });
        (address, handle)
    }

    #[test]
    fn registers_with_a_digest_challenge() {
        let (server, provider) = spawn_provider("alice", "s3cret");
        let mut client = SipClient::new(SipClientConfig {
            server,
            domain: "sip.example.org".to_string(),
            username: "alice".to_string(),
            password: Some("s3cret".to_string()),
            response_timeout: Duration::from_secs(5),
            ..Default::default()
        })
        .unwrap();
        let outcome = client.register().unwrap();
        assert_eq!(outcome, RegisterOutcome::Registered);
        assert!(client.is_registered());
        provider.join().unwrap();
    }

    #[test]
    fn registration_rejection_is_reported() {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let address = socket.local_addr().unwrap();
        let provider = thread::spawn(move || {
            let mut buffer = vec![0u8; 8192];
            let (len, from) = socket.recv_from(&mut buffer).unwrap();
            let request = SipMessage::parse(&buffer[..len]).unwrap();
            let mut response = SipMessage::response(403, "Forbidden");
            for name in ["Via", "From", "To", "Call-ID", "CSeq"] {
                for value in request.headers_all(name) {
                    response.add_header(name, value);
                }
            }
            socket.send_to(&response.to_bytes(), from).unwrap();
        });
        let mut client = SipClient::new(SipClientConfig {
            server: address,
            domain: "sip.example.org".to_string(),
            username: "alice".to_string(),
            response_timeout: Duration::from_secs(5),
            ..Default::default()
        })
        .unwrap();
        let outcome = client.register().unwrap();
        assert_eq!(
            outcome,
            RegisterOutcome::Rejected {
                status: 403,
                reason: "Forbidden".to_string()
            }
        );
        assert!(!client.is_registered());
        provider.join().unwrap();
    }
}
