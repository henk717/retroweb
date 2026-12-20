//! External SIP lines: an account on a SIP provider that becomes a real
//! modem on one phone number.
//!
//! The built-in SIP server answers the calls an analog telephone terminal
//! (a Linksys PAP2T-NA for example) delivers. An external line works the
//! other way round: RetroWeb registers the account at a SIP provider, and
//! the provider delivers the calls that reach the account's phone number.
//! The line is attached to one internal number, so a caller who dials the
//! account reaches exactly the service that number stands for: PPP on
//! number 2, the BBS on number 5, or any other configured destination.
//!
//! Each line is one softphone:
//!
//! * it `REGISTER`s the account (answering a digest challenge when the
//!   provider sends one) and keeps the registration fresh,
//! * a [`crate::sip::server::SipServer`] on the line's own signalling
//!   socket answers the delivered calls with the same modem the built-in
//!   server uses ([`SipModemHandler`] with the attached number),
//! * it unregisters when the line is disabled or the settings change.
//!
//! Registration is sent from the same socket the calls arrive on, so the
//! source address and the `Contact` always agree.

use std::io;
use std::net::{SocketAddr, SocketAddrV4, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crate::config::{AppState, ModemDspSettings, RuntimeSettings, SipKeepaliveMethod, SipLineSettings};
use crate::modem_sip::SipModemHandler;
use crate::sip::digest::{authorization_header, DigestChallenge, DigestCredentials};
use crate::sip::message::SipMessage;
use crate::sip::server::SipServer;
use crate::sip::transport::Peer;

/// How long a registration exchange may take before it is treated as lost.
const REGISTER_TIMEOUT: Duration = Duration::from_secs(10);

/// How long to wait before retrying a failed registration.
const REGISTER_RETRY: Duration = Duration::from_secs(30);

/// The settings each line worker watches.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LineKey {
    lines: Vec<SipLineSettings>,
    dsp: ModemDspSettings,
}

impl From<&RuntimeSettings> for LineKey {
    fn from(settings: &RuntimeSettings) -> Self {
        Self {
            lines: settings.sip_lines.clone(),
            dsp: settings.modem_dsp.clone(),
        }
    }
}

struct RunningLine {
    stop: Arc<AtomicBool>,
    join: thread::JoinHandle<()>,
}

/// Watch the live settings: one worker per enabled external line, restarted
/// whenever the line list or the DSP settings change.
pub fn spawn_sip_lines(state: Arc<AppState>, transparent_http_proxy: SocketAddrV4) {
    let spawn_result = thread::Builder::new()
        .name("retroweb-sip-lines".into())
        .spawn(move || {
            let mut active: Vec<RunningLine> = Vec::new();
            let mut previous: Option<LineKey> = None;
            loop {
                if let Ok(settings) = state.settings.try_read() {
                    let key = LineKey::from(&*settings);
                    if previous.as_ref() != Some(&key) {
                        for worker in active.drain(..) {
                            worker.stop.store(true, Ordering::Release);
                            if worker.join.join().is_err() {
                                tracing::warn!("SIP line worker panicked while restarting");
                            }
                        }
                        write_line_statuses(&state, &key.lines);
                        for (index, line) in key.lines.iter().enumerate() {
                            if !line.enabled {
                                set_line_status(&state, index, false, false, "disabled".to_string());
                                continue;
                            }
                            let stop = Arc::new(AtomicBool::new(false));
                            let worker_stop = Arc::clone(&stop);
                            let line = line.clone();
                            let dsp = key.dsp.clone();
                            let worker_state = Arc::clone(&state);
                            let index = index;
                            match thread::Builder::new()
                                .name("retroweb-sip-line".into())
                                .spawn(move || {
                                    run_line(
                                        index,
                                        line,
                                        dsp,
                                        worker_state,
                                        transparent_http_proxy,
                                        worker_stop,
                                    );
                                })
                            {
                                Ok(join) => active.push(RunningLine { stop, join }),
                                Err(err) => {
                                    tracing::error!(%err, "failed to start a SIP line worker");
                                }
                            }
                        }
                        previous = Some(key);
                    }
                }
                crate::modem_runtime::modem_pause(Duration::from_millis(250));
            }
        });
    if let Err(err) = spawn_result {
        tracing::error!(%err, "failed to start the SIP line manager");
    }
}

/// The status list mirrors the configured lines, in order.
fn write_line_statuses(state: &Arc<AppState>, lines: &[SipLineSettings]) {
    if let Ok(mut status) = state.sip_status.lock() {
        status.lines = lines
            .iter()
            .map(|line| crate::config::SipLineStatus {
                label: line.label.clone(),
                attached_number: line.attached_number.clone(),
                running: false,
                registered: false,
                detail: if line.enabled {
                    "starting".to_string()
                } else {
                    "disabled".to_string()
                },
            })
            .collect();
    }
}

fn set_line_status(
    state: &Arc<AppState>,
    index: usize,
    running: bool,
    registered: bool,
    detail: String,
) {
    if let Ok(mut status) = state.sip_status.lock() {
        if let Some(entry) = status.lines.get_mut(index) {
            entry.running = running;
            entry.registered = registered;
            entry.detail = detail;
        }
    }
}

/// One external line: register the account, answer the delivered calls.
fn run_line(
    index: usize,
    line: SipLineSettings,
    dsp_settings: ModemDspSettings,
    state: Arc<AppState>,
    transparent_http_proxy: SocketAddrV4,
    stop: Arc<AtomicBool>,
) {
    let label = if line.label.trim().is_empty() {
        line.username.clone()
    } else {
        line.label.clone()
    };
    let provider = match resolve_server(&line.server) {
        Ok(address) => address,
        Err(err) => {
            tracing::warn!(line = %label, %err, "the SIP line server cannot be resolved");
            set_line_status(&state, index, false, false, format!("server error: {err}"));
            return;
        }
    };
    let domain = line_domain(&line);
    let advertise_host = advertised_host(&line, provider);

    // The line's signalling socket: registration leaves from it and the
    // provider delivers calls to it. `SipServer` on this socket answers the
    // calls with the modem for the attached number.
    let config = crate::sip::server::SipServerConfig {
        bind_address: SocketAddr::from(([0, 0, 0, 0], 0)),
        rtp_port_start: 10000,
        rtp_port_end: 10100,
        advertise_address: line
            .advertise_address
            .trim()
            .parse()
            .map(|ip| std::net::SocketAddrV4::new(ip, 0))
            .unwrap_or_else(|_| std::net::SocketAddrV4::new(std::net::Ipv4Addr::UNSPECIFIED, 0)),
        // Preserve external provider media routing until separately verified.
        nat_traversal: false,
        realm: domain.clone(),
        enable_tcp: false,
        accounts: Vec::new(),
        contact_user: Some(line.username.clone()),
    };
    let handler = SipModemHandler::new(
        Arc::clone(&state),
        dsp_settings,
        state.data_dir.clone(),
        transparent_http_proxy,
        Some(line.attached_number.trim().to_string()),
    );
    let (tx, rx) = mpsc::channel();
    let mut server = match SipServer::start_with_sink(config, Arc::new(handler), Some(tx)) {
        Ok(server) => server,
        Err(err) => {
            tracing::warn!(line = %label, %err, "the SIP line could not bind its socket");
            set_line_status(&state, index, false, false, format!("socket error: {err}"));
            return;
        }
    };
    let local_port = server.local_port();
    tracing::info!(line = %label, port = local_port, "the SIP line is up");

    let call_id = format!("{}@{}", super_token(), advertise_host);
    let mut cseq: u32 = 0;
    let mut next_register = Instant::now();
    let mut requested_expiry = line.registration_seconds.clamp(60, 86_400);
    let mut registered_until: Option<Instant> = None;
    let mut next_keepalive = Instant::now();
    let keepalive = (line.keepalive_seconds != 0)
        .then(|| Duration::from_secs(line.keepalive_seconds.clamp(5, 300)));

    while !stop.load(Ordering::Acquire) {
        let now = Instant::now();
        if registered_until.is_some_and(|deadline| now >= deadline) {
            registered_until = None;
            tracing::warn!(line = %label, "SIP registration expired");
            set_line_status(&state, index, true, false, "registration expired".to_string());
        }
        if line.register && now >= next_register {
            let started = Instant::now();
            let outcome = register_once(
                &server, &rx, provider, &domain, &line, &call_id,
                &mut cseq, &advertise_host, local_port, requested_expiry, &stop,
            );
            let now = Instant::now();
            if stop.load(Ordering::Acquire) { break; }
            let failure = match outcome {
                RegisterOutcome::Registered(expires) if expires > 0 => {
                    let deadline = started + Duration::from_secs(expires);
                    registered_until = (deadline > now).then_some(deadline);
                    let refresh = registration_refresh(&line, expires);
                    next_register = (started + Duration::from_secs(refresh)).max(now);
                    next_keepalive = now + keepalive.unwrap_or(Duration::from_secs(60));
                    tracing::debug!(line = %label, expires, refresh, "SIP registration renewed");
                    set_line_status(&state, index, true, registered_until.is_some(),
                        if registered_until.is_some() { "registered".to_string() } else { "registration expired".to_string() });
                    None
                }
                RegisterOutcome::Registered(_) => {
                    registered_until = None;
                    Some("provider returned zero registration expiry".to_string())
                }
                RegisterOutcome::IntervalTooBrief(minimum) if minimum > requested_expiry && minimum <= 86_400 => {
                    requested_expiry = minimum;
                    tracing::info!(line = %label, minimum, "provider requires longer registration expiry");
                    next_register = now;
                    continue;
                }
                RegisterOutcome::IntervalTooBrief(minimum) => Some(format!("unsupported Min-Expires: {minimum}")),
                RegisterOutcome::Rejected { status, reason } => Some(format!("registration rejected: {status} {reason}")),
                RegisterOutcome::Failed(detail) => Some(detail),
            };
            if let Some(detail) = failure {
                registered_until = registered_until.filter(|deadline| *deadline > now);
                let valid = registered_until.is_some();
                tracing::warn!(line = %label, %detail, valid, "SIP registration refresh failed");
                set_line_status(&state, index, true, valid,
                    if valid { format!("registered (retrying: {detail})") } else { detail });
                next_register = now + REGISTER_RETRY;
                if let Some(deadline) = registered_until {
                    next_register = next_register.min(deadline);
                }
            }
            continue;
        }
        if !line.register {
            set_line_status(&state, index, true, false, "listening (no registration)".to_string());
        }
        if line.register && registered_until.is_some()
            && line.keepalive_method == SipKeepaliveMethod::Options
            && now >= next_keepalive
        {
            if let Some(interval) = keepalive {
                let message = keepalive_message(&domain, &line, &advertise_host, local_port);
                if let Err(err) = server.send_to(provider, &message) {
                    tracing::warn!(line = %label, %err, "SIP OPTIONS keep-alive send failed");
                } else {
                    tracing::trace!(line = %label, %provider, "SIP OPTIONS keep-alive sent");
                }
                next_keepalive = now + interval;
            }
        }
        crate::modem_runtime::modem_pause(Duration::from_millis(250));
        drain(&rx);
    }

    // Unregister on the way out, so the provider stops routing calls here.
    if line.register {
        // Removing a binding can require the same challenge as creating it.
        let _ = register_once(
            &server, &rx, provider, &domain, &line, &call_id, &mut cseq,
            &advertise_host, local_port, 0, &AtomicBool::new(false),
        );
    }
    server.hangup_all();
    server.shutdown();
    set_line_status(&state, index, false, false, "stopped".to_string());
    tracing::info!(line = %label, "the SIP line is down");
}

/// The outcome of one registration exchange.
enum RegisterOutcome {
    Registered(u64),
    IntervalTooBrief(u64),
    Rejected { status: u16, reason: String },
    Failed(String),
}

/// `REGISTER` the line's account, answering a digest challenge.
#[allow(clippy::too_many_arguments)]
fn register_once(
    server: &SipServer,
    rx: &Receiver<(SipMessage, Peer)>,
    provider: SocketAddr,
    domain: &str,
    line: &SipLineSettings,
    call_id: &str,
    cseq: &mut u32,
    advertise_host: &str,
    local_port: u16,
    expires: u64,
    stop: &AtomicBool,
) -> RegisterOutcome {
    drain(rx);
    let uri = format!("sip:{domain}");
    let timeout = if expires == 0 { Duration::from_millis(1500) } else { REGISTER_TIMEOUT };
    // A refresh is a new transaction even if no challenge was issued.
    *cseq += 1;
    let request = register_message(
        &uri, domain, line, call_id, *cseq, advertise_host, local_port, expires,
    );
    let exchange = |message: &SipMessage, seq| {
        await_response(rx, call_id, seq, timeout, stop, || server.send_to(provider, message))
    };
    let response = match exchange(&request, *cseq) {
        Some(response) => response,
        None => {
            return if stop.load(Ordering::Acquire) {
                RegisterOutcome::Failed("stopped".to_string())
            } else {
                RegisterOutcome::Failed("no response from the provider".to_string())
            }
        }
    };
    let status = response.status.unwrap_or(0);
    if (100..=199).contains(&status) {
        return RegisterOutcome::Failed(format!(
            "the provider acknowledged with {status} {} but never sent a final answer",
            response.reason.clone().unwrap_or_default()
        ));
    }
    match status {
        200 => registration_success(&response, &request, expires),
        423 => interval_too_brief(&response),
        401 | 407 => {
            let header = response
                .header("www-authenticate")
                .or_else(|| response.header("proxy-authenticate"));
            let challenge = match header.and_then(DigestChallenge::parse) {
                Some(challenge) => challenge,
                None => {
                    return RegisterOutcome::Failed(
                        "the provider sent an unreadable digest challenge".to_string(),
                    )
                }
            };
            let credentials = DigestCredentials {
                username: line.username.clone(),
                password: line.password.clone(),
            };
            let auth = authorization_header(
                &credentials,
                &challenge,
                "REGISTER",
                &uri,
                Some(1),
                &super_token(),
            );
            *cseq += 1;
            let mut retry = register_message(
                &uri, domain, line, call_id, *cseq, advertise_host, local_port, expires,
            );
            if let Some(from) = request.header("From") {
                retry.set_header("From", from);
            }
            retry.set_header(if status == 407 { "Proxy-Authorization" } else { "Authorization" }, &auth);
            match exchange(&retry, *cseq) {
                Some(response) if response.status == Some(200) => registration_success(&response, &retry, expires),
                Some(response) if response.status == Some(423) => interval_too_brief(&response),
                Some(response) => {
                    let status = response.status.unwrap_or(0);
                    if (100..=199).contains(&status) {
                        RegisterOutcome::Failed(format!(
                            "the provider acknowledged with {status} {} but never sent a final answer",
                            response.reason.clone().unwrap_or_default()
                        ))
                    } else {
                        RegisterOutcome::Rejected {
                            status,
                            reason: response
                                .reason
                                .clone()
                                .unwrap_or_else(|| crate::sip::reason_phrase(status).to_string()),
                        }
                    }
                }
                None => RegisterOutcome::Failed("no answer to the authenticated registration".to_string()),
            }
        }
        _ => RegisterOutcome::Rejected {
            status,
            reason: response
                .reason
                .clone()
                .unwrap_or_else(|| crate::sip::reason_phrase(status).to_string()),
        },
    }
}

#[allow(clippy::too_many_arguments)]
fn register_message(
    uri: &str,
    domain: &str,
    line: &SipLineSettings,
    call_id: &str,
    cseq: u32,
    advertise_host: &str,
    local_port: u16,
    expires: u64,
) -> SipMessage {
    let aor = format!("sip:{}@{}", line.username, domain);
    let mut message = SipMessage::request("REGISTER", uri);
    message.set_header(
        "Via",
        &format!(
            "SIP/2.0/UDP {advertise_host}:{local_port};branch=z9hG4bK{};rport",
            super_token()
        ),
    );
    message.set_header("Max-Forwards", "70");
    message.set_header("From", &format!("<{aor}>;tag={}", super_token()));
    message.set_header("To", &format!("<{aor}>"));
    message.set_header("Call-ID", call_id);
    message.set_header("CSeq", &format!("{cseq} REGISTER"));
    message.set_header(
        "Contact",
        &format!("<sip:{}@{}:{}>", line.username, advertise_host, local_port),
    );
    message.set_header("Expires", &expires.to_string());
    message.set_header("Allow", "INVITE, ACK, BYE, CANCEL, OPTIONS");
    message.set_header("User-Agent", "RetroWeb SIP Modem Gateway");
    message
}

/// Schedule refresh before the negotiated binding expires.
fn registration_refresh(line: &SipLineSettings, expires: u64) -> u64 {
    let safe = expires.saturating_sub((expires / 5).max(1)).max(1);
    let mut refresh = line.refresh_seconds.max(1).min(safe);
    if line.keepalive_method == SipKeepaliveMethod::Register && line.keepalive_seconds != 0 {
        refresh = refresh.min(line.keepalive_seconds.clamp(5, 300));
    }
    refresh
}

fn interval_too_brief(response: &SipMessage) -> RegisterOutcome {
    match response.header("Min-Expires").and_then(|v| v.trim().parse::<u64>().ok()) {
        Some(minimum) => RegisterOutcome::IntervalTooBrief(minimum),
        None => RegisterOutcome::Failed("423 without a valid Min-Expires header".to_string()),
    }
}

fn registration_success(response: &SipMessage, request: &SipMessage, requested: u64) -> RegisterOutcome {
    if requested == 0 { return RegisterOutcome::Registered(0); }
    let expected = request.header("Contact").unwrap_or_default();
    let mut matched = false;
    let contacts = response.headers_all("Contact");
    for value in &contacts {
        for contact in value.split(',').map(str::trim) {
            if let Some(parameters) = contact.strip_prefix(expected) {
                if !parameters.is_empty() && !parameters.trim_start().starts_with(';') { continue; }
                matched = true;
                for parameter in parameters.split(';') {
                    if let Some((name, value)) = parameter.split_once('=') {
                        if name.trim().eq_ignore_ascii_case("expires") {
                            if let Ok(seconds) = value.trim().parse::<u64>() {
                                return RegisterOutcome::Registered(seconds.min(86_400));
                            }
                        }
                    }
                }
            }
        }
    }
    if !contacts.is_empty() && !matched {
        return RegisterOutcome::Failed("provider response did not confirm our Contact binding".to_string());
    }
    RegisterOutcome::Registered(response.header("Expires")
        .and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(requested).min(86_400))
}

fn keepalive_message(domain: &str, line: &SipLineSettings, host: &str, port: u16) -> SipMessage {
    let mut message = register_message(&format!("sip:{domain}"), domain, line,
        &format!("{}@{host}", super_token()), 1, host, port, 0);
    message.method = Some("OPTIONS".to_string());
    message.set_header("CSeq", "1 OPTIONS");
    message.set_header("To", &format!("<sip:{domain}>"));
    message.headers.retain(|(name, _)| !name.eq_ignore_ascii_case("Expires"));
    message.set_header("Content-Length", "0");
    message
}

/// Wait for the final response to one request, identified by Call-ID and
/// CSeq. Provisional (1xx) answers such as `100 Trying` are informational
/// — the provider is still working — so they are remembered but the wait
/// continues until a final response or the deadline. On a timeout the last
/// provisional is returned so the caller can say what actually happened.
fn await_response(
    rx: &Receiver<(SipMessage, Peer)>,
    call_id: &str,
    cseq: u32,
    timeout: Duration,
    stop: &AtomicBool,
    send: impl Fn() -> io::Result<()>,
) -> Option<SipMessage> {
    let mut interval = Duration::from_millis(500);
    let mut retry_at = Instant::now();
    let deadline = Instant::now() + timeout;
    let mut provisional: Option<SipMessage> = None;
    loop {
        if stop.load(Ordering::Acquire) {
            return None;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return provisional;
        }
        // Repeat the exact UDP transaction, including branch and CSeq.
        if Instant::now() >= retry_at {
            if let Err(err) = send() {
                tracing::warn!(%err, "SIP registration send failed");
            }
            retry_at = Instant::now() + interval;
            interval = (interval * 2).min(Duration::from_secs(4));
        }
        let wait = retry_at.saturating_duration_since(Instant::now());
        match rx.recv_timeout(remaining.min(Duration::from_millis(200)).min(wait)) {
            Ok((message, _peer)) => {
                let id_matches = message.header("Call-ID").unwrap_or_default() == call_id;
                let cseq_matches = message
                    .header("CSeq")
                    .and_then(|value| value.split_whitespace().next())
                    .and_then(|value| value.parse::<u32>().ok())
                    == Some(cseq)
                    && message.header("CSeq").and_then(|v| v.split_whitespace().nth(1)) == Some("REGISTER");
                if message.is_response() && id_matches && cseq_matches {
                    match message.status.unwrap_or(0) {
                        100..=199 => {
                            // "100 Trying" and friends: keep waiting for the
                            // final answer.
                            provisional = Some(message);
                            continue;
                        }
                        _ => return Some(message),
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => return None,
        }
    }
}

fn drain(rx: &Receiver<(SipMessage, Peer)>) {
    while rx.try_recv().is_ok() {}
}

/// Resolve the provider address: `host`, `host:port` or `sip:host:port`.
pub(crate) fn resolve_server(server: &str) -> io::Result<SocketAddr> {
    let cleaned = server
        .trim()
        .trim_start_matches("sip:")
        .trim_start_matches("sips:")
        .trim_end_matches('>');
    if cleaned.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "no SIP server configured",
        ));
    }
    let with_port = if cleaned.contains(':') && !cleaned.starts_with('[') {
        cleaned.to_string()
    } else {
        format!("{cleaned}:5060")
    };
    with_port
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "the SIP server does not resolve"))
}

/// The domain of the line: the configured realm, else the server host.
pub(crate) fn line_domain(line: &SipLineSettings) -> String {
    let realm = line.realm.trim();
    if !realm.is_empty() {
        return realm.to_string();
    }
    let cleaned = line
        .server
        .trim()
        .trim_start_matches("sip:")
        .trim_start_matches("sips:")
        .trim_end_matches('>');
    let host = match cleaned.rsplit_once(':') {
        Some((host, port)) if port.chars().all(|c| c.is_ascii_digit()) => host,
        _ => cleaned,
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if host.is_empty() {
        "retroweb".to_string()
    } else {
        host.to_string()
    }
}

/// The address the line advertises in `Contact`, SDP and `Via`: the
/// configured public address when set, else the local address toward the
/// provider.
fn advertised_host(line: &SipLineSettings, provider: SocketAddr) -> String {
    let configured = line.advertise_address.trim();
    if !configured.is_empty() {
        return configured.to_string();
    }
    match crate::sip::server::local_address_toward(provider) {
        Some(ip) => ip.to_string(),
        None => "127.0.0.1".to_string(),
    }
}

/// A random token for branches, tags and Call-IDs.
fn super_token() -> String {
    crate::sip::client::unique_token()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_retries_loss_and_ignores_stale_replies() {
        let (tx, rx) = mpsc::channel();
        let attempts = std::cell::Cell::new(0);
        let result = await_response(
            &rx, "id", 2, Duration::from_secs(3), &AtomicBool::new(false),
            || {
                attempts.set(attempts.get() + 1);
                let mut msg = SipMessage::response(200, "OK");
                msg.set_header("Call-ID", "id");
                msg.set_header("CSeq", &format!("{} REGISTER", attempts.get()));
                tx.send((msg, Peer {
                    address: "127.0.0.1:5060".parse().unwrap(),
                    transport: crate::sip::transport::TransportKind::Udp,
                })).unwrap();
                Ok(())
            },
        ).unwrap();
        assert_eq!(attempts.get(), 2);
        assert_eq!(result.header("CSeq"), Some("2 REGISTER"));
    }

    fn line(server: &str, realm: &str) -> SipLineSettings {
        SipLineSettings {
            server: server.to_string(),
            realm: realm.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn register_keepalive_is_the_default() {
        let settings = SipLineSettings::default();
        assert_eq!(settings.keepalive_method, SipKeepaliveMethod::Register);
        assert_eq!(settings.keepalive_seconds, 60);
        assert_eq!(registration_refresh(&settings, 300), 60);
    }

    #[test]
    fn refresh_respects_negotiated_expiry_and_keepalive_method() {
        let mut settings = SipLineSettings::default();
        settings.refresh_seconds = 280;
        assert_eq!(registration_refresh(&settings, 30), 24);
        assert_eq!(registration_refresh(&settings, 300), 60);
        settings.keepalive_method = SipKeepaliveMethod::Options;
        assert_eq!(registration_refresh(&settings, 300), 240);
        settings.keepalive_method = SipKeepaliveMethod::Disabled;
        assert_eq!(registration_refresh(&settings, 300), 240);
        settings.keepalive_method = SipKeepaliveMethod::Register;
        settings.keepalive_seconds = 0;
        assert_eq!(registration_refresh(&settings, 300), 240);
        assert_eq!(registration_refresh(&settings, 5), 4);
    }

    #[test]
    fn registration_uses_our_contact_expiry() {
        let settings = line("sipgate.de", "");
        let request = register_message("sip:sipgate.de", "sipgate.de", &settings,
            "test", 1, "192.0.2.1", 41234, 300);
        let mut response = SipMessage::response(200, "OK");
        response.set_header("Expires", "300");
        response.set_header("Contact", "<sip:other@192.0.2.2:5060>;expires=600");
        response.add_header("Contact", &format!("{};expires=120", request.header("Contact").unwrap()));
        assert!(matches!(registration_success(&response, &request, 300), RegisterOutcome::Registered(120)));
        response.headers.retain(|(name, _)| !name.eq_ignore_ascii_case("Contact"));
        assert!(matches!(registration_success(&response, &request, 300), RegisterOutcome::Registered(300)));
        response.set_header("Contact", "<sip:other@192.0.2.2:5060>;expires=600");
        assert!(matches!(registration_success(&response, &request, 300), RegisterOutcome::Failed(_)));
    }

    #[test]
    fn registration_handles_minimum_expiry() {
        let mut response = SipMessage::response(423, "Interval Too Brief");
        response.set_header("Min-Expires", "600");
        assert!(matches!(interval_too_brief(&response), RegisterOutcome::IntervalTooBrief(600)));
        response.set_header("Min-Expires", "invalid");
        assert!(matches!(interval_too_brief(&response), RegisterOutcome::Failed(_)));
    }

    #[test]
    fn options_keepalive_is_an_independent_transaction() {
        let settings = line("sipgate.de", "");
        let first = keepalive_message("sipgate.de", &settings, "192.0.2.1", 41234);
        let second = keepalive_message("sipgate.de", &settings, "192.0.2.1", 41234);
        assert_eq!(first.method.as_deref(), Some("OPTIONS"));
        assert_eq!(first.uri.as_deref(), Some("sip:sipgate.de"));
        assert_eq!(first.header("CSeq"), Some("1 OPTIONS"));
        assert_eq!(first.header("Content-Length"), Some("0"));
        assert!(first.header("Expires").is_none());
        assert!(first.header("Via").unwrap().ends_with(";rport"));
        assert_ne!(first.header("Call-ID"), second.header("Call-ID"));
        assert_ne!(first.header("Via"), second.header("Via"));
    }

    #[test]
    fn resolves_the_provider_address_with_and_without_port() {
        assert_eq!(
            resolve_server("127.0.0.1").unwrap(),
            SocketAddr::from(([127, 0, 0, 1], 5060))
        );
        let with_port = resolve_server("sip:127.0.0.1:5090").unwrap();
        assert_eq!(with_port.port(), 5090);
        assert!(resolve_server("").is_err());
    }

    #[test]
    fn the_domain_falls_back_to_the_server_host() {
        assert_eq!(line_domain(&line("sipgate.de", "example.org")), "example.org");
        assert_eq!(line_domain(&line("sipgate.de:5060", "")), "sipgate.de");
        assert_eq!(line_domain(&line("sip:sipgate.de", "")), "sipgate.de");
        assert_eq!(line_domain(&line("sip:[::1]:5060", "")), "::1");
    }

    #[test]
    fn the_register_message_carries_the_contact_and_expiry() {
        let message = register_message(
            "sip:sipgate.de",
            "sipgate.de",
            &line("sipgate.de", ""),
            "call-1",
            7,
            "203.0.113.5",
            41234,
            300,
        );
        assert_eq!(message.method.as_deref(), Some("REGISTER"));
        assert_eq!(message.uri.as_deref(), Some("sip:sipgate.de"));
        let contact = message.header("Contact").unwrap();
        assert!(contact.contains("203.0.113.5:41234"), "contact was {contact}");
        assert_eq!(message.header("Expires"), Some("300"));
        assert!(message.header("CSeq").unwrap().starts_with("7 "));
    }
}
