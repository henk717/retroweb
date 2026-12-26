//! Inbound SIP server.
//!
//! RetroWeb answers SIP calls that carry dial-up modem audio. The server is
//! deliberately small: it parses signalling, allocates one RTP socket per
//! call and hands the call to a [`SipCallHandler`]. The handler owns the
//! modem handshake, so the signalling thread never blocks on a modem that is
//! still dialling.
//!
//! Signalling runs over UDP and TCP. Media always uses its own UDP socket,
//! with the port advertised in the SDP.
//!
//! The server is also a small registrar: analog telephone adapters (a
//! Linksys PAP2T-NA for example) `REGISTER` here and then dial the internal
//! numbers. When the configuration lists user accounts, `REGISTER` and
//! `INVITE` must answer a digest challenge.

use std::collections::HashMap;
use std::io::{self, Write};
use std::net::{SocketAddr, SocketAddrV4, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender as MpscSender;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use super::digest::{
    challenge_header, verify_authorization, DigestAuthorization, DigestCredentials,
};
use super::media::{RtpEndpoint, RtpEndpointConfig};
use super::message::{reason_phrase, SipMessage};
use super::sdp::{SdpSession, PAYLOAD_PCMU};
use super::transport::{read_tcp_message, Peer, TransportKind};
use super::uri::SipUri;

/// A user the server accepts, with its password.
#[derive(Debug, Clone)]
pub struct SipUser {
    pub username: String,
    pub password: String,
}

/// The outcome of `REGISTER`: one bound contact for an address of record.
#[derive(Debug, Clone)]
pub struct SipRegistration {
    /// The address of record (`user@host` from the `To` header).
    pub aor: String,
    /// When the binding expires.
    pub expires: Instant,
}

/// Server configuration.
#[derive(Debug, Clone)]
pub struct SipServerConfig {
    /// Address the signalling socket binds to.
    pub bind_address: SocketAddr,
    /// Lowest RTP port to allocate.
    pub rtp_port_start: u16,
    /// Highest RTP port to allocate.
    pub rtp_port_end: u16,
    /// Address advertised in the SDP; the port is always the allocated one.
    pub advertise_address: SocketAddrV4,
    /// Enable controlled symmetric RTP for inbound callers.
    pub nat_traversal: bool,
    /// SIP realm used in the `Contact` header.
    pub realm: String,
    /// Enable the TCP signalling listener.
    pub enable_tcp: bool,
    /// When non-empty, `REGISTER` and `INVITE` must answer a digest
    /// challenge with one of these accounts.
    pub accounts: Vec<SipUser>,
    /// The user name our `Contact` uses; defaults to the realm.
    pub contact_user: Option<String>,
}

impl Default for SipServerConfig {
    fn default() -> Self {
        SipServerConfig {
            bind_address: SocketAddr::from(([0, 0, 0, 0], 5060)),
            rtp_port_start: 40000,
            rtp_port_end: 40999,
            advertise_address: SocketAddrV4::new(std::net::Ipv4Addr::UNSPECIFIED, 0),
            nat_traversal: true,
            realm: "retroweb".to_string(),
            enable_tcp: true,
            accounts: Vec::new(),
            contact_user: None,
        }
    }
}

/// The signalling path a response must take.
#[derive(Clone)]
enum Sender {
    Udp(Arc<UdpSocket>, SocketAddr),
    Tcp(Arc<Mutex<TcpStream>>),
}

impl Sender {
    fn send(&self, message: &SipMessage) -> io::Result<()> {
        // Softphones (Jitsi, the PAP2T, ...) send `;rport` on their Via and
        // expect the answer to carry `received=` / `rport=` filled in with
        // where the request really came from (RFC 3581).
        let bytes = match self.peer_addr() {
            Some(peer) => with_rport_fixup(message, peer).to_bytes(),
            None => message.to_bytes(),
        };
        self.send_raw(&bytes)
    }

    fn send_raw(&self, bytes: &[u8]) -> io::Result<()> {
        match self {
            Sender::Udp(socket, target) => socket.send_to(bytes, target).map(|_| ()),
            Sender::Tcp(stream) => {
                let mut guard = stream
                    .lock()
                    .map_err(|_| io::Error::other("SIP TCP stream lock poisoned"))?;
                guard.write_all(bytes)?;
                guard.flush()
            }
        }
    }

    /// The local signalling address the response leaves from, which is the
    /// address a `Contact` header should name.
    fn local_addr(&self) -> Option<SocketAddr> {
        match self {
            Sender::Udp(socket, _) => socket.local_addr().ok(),
            Sender::Tcp(stream) => stream
                .lock()
                .ok()
                .and_then(|guard| guard.local_addr().ok()),
        }
    }

    /// Where the request this answers came from.
    fn peer_addr(&self) -> Option<SocketAddr> {
        match self {
            Sender::Udp(_, target) => Some(*target),
            Sender::Tcp(stream) => stream
                .lock()
                .ok()
                .and_then(|guard| guard.peer_addr().ok()),
        }
    }
}

/// True once the far end of a call has sent its BYE, so the dialog is
/// already torn down remotely and there is nothing left to clear down.
pub(crate) fn remote_cleared(control: &CallControl) -> bool {
    control.remote_bye.load(Ordering::Acquire)
}

/// The state of the SIP transaction, kept separate from any modem state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SipCallState {
    /// The INVITE arrived and is being processed.
    Received,
    /// A provisional response has been sent.
    Ringing,
    /// A final success response has been sent.
    Confirmed,
    /// A BYE has been sent or received.
    Terminating,
    /// The call is finished.
    Terminated,
}

/// Per-call bookkeeping shared between the signalling thread and the call
/// handler thread.
#[derive(Clone)]
pub struct CallControl {
    hangup: Arc<AtomicBool>,
    sender: Sender,
    /// The last response sent for this call, replayed when the caller
    /// retransmits its INVITE (the original response was lost).
    last_response: Arc<Mutex<Option<SipMessage>>>,
    bye_response: Arc<Mutex<Option<SipMessage>>>,
    remote_bye: Arc<AtomicBool>,
}

impl CallControl {
    /// True once the call has been asked to end.
    pub fn hangup_requested(&self) -> bool {
        self.hangup.load(Ordering::Acquire)
    }

    /// The flag itself, for a long-running handler that has to hand it to
    /// something expecting `&AtomicBool` rather than poll it each pass.
    pub fn hangup_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.hangup)
    }

    /// Ask the call to end.
    pub fn request_hangup(&self) {
        self.hangup.store(true, Ordering::Release);
    }

    /// Send a signalling message on this call's transport.
    pub fn send(&self, message: &SipMessage) -> io::Result<()> {
        self.sender.send(message)
    }

    /// Replay the last response, for a retransmitted INVITE.
    fn resend_last_response(&self) {
        let cached = self
            .last_response
            .lock()
            .ok()
            .and_then(|cache| cache.clone());
        if let Some(response) = cached {
            let _ = self.sender.send(&response);
        }
    }

    fn remember_response(&self, response: &SipMessage) {
        if let Ok(mut cache) = self.last_response.lock() {
            *cache = Some(response.clone());
        }
    }
}

/// One inbound call.
pub struct SipCall {
    /// The SIP `Call-ID`.
    pub call_id: String,
    /// The `CSeq` of the INVITE.
    pub cseq: u32,
    /// The request URI of the INVITE.
    pub request_uri: String,
    /// The `From` header.
    pub from: String,
    /// The `To` header.
    pub to: String,
    /// The transport the INVITE arrived on.
    pub transport: TransportKind,
    /// The RTP endpoint for this call.
    pub media: RtpEndpoint,
    /// The negotiated G.711 payload type.
    pub payload_type: u8,
    /// Static G.711 laws actually offered by the caller, in preference order.
    pub offered_g711: Vec<u8>,
    /// Shared control block.
    pub control: CallControl,
    /// Local contact URI for this call.
    pub local_contact: String,
    /// Preserve the entire proxy chain, including repeated headers.
    vias: Vec<String>,
    routes: Vec<String>,
    remote_contact: Option<String>,
    /// The method name of the INVITE, echoed in the `CSeq` header.
    invite_method: String,
    /// Our dialog tag, added to the `To` of every response.
    local_tag: String,
    state: SipCallState,
}

impl SipCall {
    /// Send a provisional or final response without a body.
    pub fn respond(&mut self, status: u16) -> io::Result<()> {
        self.respond_with_body(status, Vec::new())
    }

    /// Send a response, attaching an SDP body when one is available.
    pub fn respond_with_body(&mut self, status: u16, body: Vec<u8>) -> io::Result<()> {
        let mut response = SipMessage::response(status, reason_phrase(status));
        for via in &self.vias {
            response.add_header("Via", via);
        }
        for route in &self.routes {
            response.add_header("Record-Route", route);
        }
        response.set_header("From", &self.from);
        response.set_header("To", &self.to_with_tag());
        response.set_header("Call-ID", &self.call_id);
        response.set_header("CSeq", &format!("{} {}", self.cseq, self.invite_method()));
        response.set_header("Contact", &self.local_contact);
        if !body.is_empty() {
            response.set_header("Content-Type", "application/sdp");
            response.set_body(body);
        }
        self.control.remember_response(&response);
        self.control.send(&response)?;
        self.state = match status {
            100..=199 => SipCallState::Ringing,
            200..=299 => SipCallState::Confirmed,
            _ => SipCallState::Terminated,
        };
        Ok(())
    }

    /// Answer the call with an SDP offer describing our media endpoint.
    pub fn answer(&mut self) -> io::Result<()> {
        self.respond_audio(200)
    }

    /// Send SDP for the same selected codec in early and confirmed media.
    pub fn respond_audio(&mut self, status: u16) -> io::Result<()> {
        let address = self.media.advertised().ip().to_string();
        let sdp = SdpSession::audio(self.payload_type, self.media.port(), &address);
        self.respond_with_body(status, sdp.to_text().into_bytes())
    }

    /// End an answered call.
    pub fn send_bye(&mut self) -> io::Result<()> {
        if self.control.remote_bye.load(Ordering::Acquire) {
            self.state = SipCallState::Terminated;
            tracing::info!("inbound SIP termination confirmed by remote BYE");
            return Ok(());
        }
        if self.state == SipCallState::Terminated {
            return Ok(());
        }
        // We are the answering side: the dialog roles are the mirror of the
        // INVITE's, so the BYE carries our identity in `From` and the
        // caller's (already tagged) URI in `To`.
        let target = self.remote_contact.as_deref().unwrap_or(&self.request_uri);
        let mut bye = SipMessage::request("BYE", target);
        let transport = match self.transport {
            TransportKind::Udp => "UDP",
            TransportKind::Tcp => "TCP",
        };
        if let Some(local) = self.control.sender.local_addr() {
            bye.set_header("Via", &format!(
                "SIP/2.0/{transport} {local};branch=z9hG4bK{};rport",
                super::client::unique_token()
            ));
        }
        bye.set_header("Max-Forwards", "70");
        for route in &self.routes {
            bye.add_header("Route", route);
        }
        bye.set_header("From", &self.to_with_tag());
        bye.set_header("To", &self.from);
        bye.set_header("Call-ID", &self.call_id);
        bye.set_header("CSeq", &format!("{} BYE", self.cseq + 1));
        self.state = SipCallState::Terminating;
        let deadline = Instant::now() + Duration::from_secs(32);
        let mut interval = Duration::from_millis(500);
        let mut next = Instant::now();
        loop {
            if self.control.remote_bye.load(Ordering::Acquire) {
                self.state = SipCallState::Terminated;
                tracing::info!("inbound SIP termination confirmed by remote BYE");
                return Ok(());
            }
            if let Some(response) = self.control.bye_response.lock().ok().and_then(|mut slot| slot.take()) {
                let same_branch = |value: &str| value.split(';').find_map(|part| part.trim().strip_prefix("branch=")).map(str::to_owned);
                if response.header("CSeq") == bye.header("CSeq") && response.header("Via").and_then(same_branch) == bye.header("Via").and_then(same_branch) {
                    let status = response.status.unwrap_or(0);
                    if status >= 200 {
                        self.state = SipCallState::Terminated;
                        if status < 300 || status == 481 {
                            tracing::info!(status, "inbound SIP termination confirmed");
                            return Ok(());
                        }
                        return Err(io::Error::new(io::ErrorKind::Other, format!("SIP BYE rejected: {status}")));
                    }
                }
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "inbound SIP BYE unconfirmed"));
            }
            if Instant::now() >= next {
                self.control.send(&bye)?;
                next = Instant::now() + if transport == "UDP" { interval } else { Duration::from_secs(32) };
                interval = (interval * 2).min(Duration::from_secs(4));
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// The INVITE's `To` URI with our dialog tag, the identity we answer as.
    fn to_with_tag(&self) -> String {
        if self.to.contains("tag=") {
            self.to.clone()
        } else {
            format!("{};tag={}", self.to, self.local_tag)
        }
    }

    fn invite_method(&self) -> String {
        self.invite_method.clone()
    }
}

/// Handler for inbound calls.
pub trait SipCallHandler: Send + Sync + 'static {
    /// Process an inbound INVITE. The handler runs on its own thread.
    fn handle_invite(&self, call: &mut SipCall);

    /// Process a BYE for a call that is still running.
    fn handle_bye(&self, call_id: &str);
}

/// Everything the signalling loops share.
struct ServerContext {
    config: SipServerConfig,
    /// The nonce our digest challenges hand out.
    auth_nonce: String,
    /// The live `REGISTER` bindings.
    registrations: Arc<Mutex<HashMap<String, SipRegistration>>>,
    /// Where responses are forwarded, for a client that shares this socket.
    responses: Option<MpscSender<(SipMessage, Peer)>>,
}

/// One listening socket per bound address, reused across service restarts.
///
/// A call session deliberately outlives the service that accepted it: the line
/// stays up until the far end hangs up, the modem clears down or the media
/// watchdog fires. Such a session holds its own `Arc<UdpSocket>` clone of the
/// signalling socket, so while a call is up that port cannot be bound a second
/// time. Before this pool existed, any settings change during - or shortly after
/// - a call tore the server down and then failed to rebind with
/// `Address already in use`, and the manager recorded the state as satisfied, so
/// nobody could dial RetroWeb again until a later change happened to bind
/// successfully. Reusing the live socket makes a restart independent of the one
/// it replaces.
///
/// Entries are pruned as soon as nothing outside the pool holds them, so an
/// address that has fallen out of use is genuinely released rather than parked.
fn shared_listener(addr: SocketAddr) -> io::Result<Arc<UdpSocket>> {
    // Port zero requests a new endpoint for each provider line. Pooling
    // these sockets lets one account consume another's REGISTER or INVITE.
    if addr.port() == 0 {
        return UdpSocket::bind(addr).map(Arc::new);
    }
    fn pool() -> &'static Mutex<HashMap<SocketAddr, Arc<UdpSocket>>> {
        static POOL: OnceLock<Mutex<HashMap<SocketAddr, Arc<UdpSocket>>>> = OnceLock::new();
        POOL.get_or_init(Default::default)
    }
    let mut map = pool().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    map.retain(|_, held| Arc::strong_count(held) > 1);
    if let Some(held) = map.get(&addr) {
        let held = Arc::clone(held);
        // A previous service woke its loop for shutdown by forcing a short read
        // timeout; the next loop must not inherit that.
        let _ = held.set_read_timeout(None);
        return Ok(held);
    }
    let socket = Arc::new(UdpSocket::bind(addr)?);
    map.insert(addr, Arc::clone(&socket));
    Ok(socket)
}

/// A running SIP server.
pub struct SipServer {
    context: Arc<ServerContext>,
    socket: Arc<UdpSocket>,
    calls: Arc<Mutex<HashMap<String, CallControl>>>,
    stop: Arc<AtomicBool>,
    handles: Vec<thread::JoinHandle<()>>,
}

impl SipServer {
    /// Bind the server and start the signalling loops.
    pub fn start(
        config: SipServerConfig,
        handler: Arc<dyn SipCallHandler>,
    ) -> io::Result<SipServer> {
        Self::start_with_sink(config, handler, None)
    }

    /// Bind the server and start the signalling loops, forwarding every SIP
    /// response to `sink` as well. A registration client that shares the
    /// server's socket needs to see the answers to its own requests.
    pub fn start_with_sink(
        config: SipServerConfig,
        handler: Arc<dyn SipCallHandler>,
        sink: Option<MpscSender<(SipMessage, Peer)>>,
    ) -> io::Result<SipServer> {
        let socket = shared_listener(config.bind_address)?;
        let calls: Arc<Mutex<HashMap<String, CallControl>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let context = Arc::new(ServerContext {
            auth_nonce: super::client::unique_token(),
            registrations: Arc::new(Mutex::new(HashMap::new())),
            config,
            responses: sink,
        });

        let udp_socket = Arc::clone(&socket);
        let udp_calls = Arc::clone(&calls);
        let udp_stop = Arc::clone(&stop);
        let udp_context = Arc::clone(&context);
        let udp_handler = Arc::clone(&handler);
        let mut handles = vec![thread::Builder::new()
            .name("retroweb-sip-udp".into())
            .spawn(move || {
                udp_loop(udp_socket, udp_calls, udp_stop, udp_context, udp_handler)
            })?];

        if context.config.enable_tcp {
            match TcpListener::bind(context.config.bind_address) {
                Ok(listener) => {
                    let tcp_calls = Arc::clone(&calls);
                    let tcp_stop = Arc::clone(&stop);
                    let tcp_context = Arc::clone(&context);
                    let tcp_handler = Arc::clone(&handler);
                    handles.push(
                        thread::Builder::new()
                            .name("retroweb-sip-tcp".into())
                            .spawn(move || {
                                tcp_loop(
                                    listener,
                                    tcp_calls,
                                    tcp_stop,
                                    tcp_context,
                                    tcp_handler,
                                )
                            })?,
                    );
                }
                Err(err) => {
                    tracing::warn!(%err, "SIP TCP listener unavailable; continuing with UDP only");
                }
            }
        }

        Ok(SipServer {
            context,
            socket,
            calls,
            stop,
            handles,
        })
    }

    /// The port the signalling socket is bound to.
    pub fn local_port(&self) -> u16 {
        self.socket.local_addr().map(|a| a.port()).unwrap_or(0)
    }

    /// The server configuration.
    pub fn config(&self) -> &SipServerConfig {
        &self.context.config
    }

    /// Number of calls currently registered.
    pub fn active_calls(&self) -> usize {
        self.calls.lock().map(|calls| calls.len()).unwrap_or(0)
    }

    /// Ask every live call to end, for a clean restart.
    pub fn hangup_all(&self) {
        if let Ok(calls) = self.calls.lock() {
            for control in calls.values() {
                control.request_hangup();
            }
        }
    }

    /// The live `REGISTER` bindings, with the expired ones pruned.
    pub fn registrations(&self) -> Vec<SipRegistration> {
        prune_registrations(&self.context.registrations);
        self.context
            .registrations
            .lock()
            .map(|map| map.values().cloned().collect())
            .unwrap_or_default()
    }

    /// Send a signalling message from the server's socket. Used by the
    /// registration client that shares this socket.
    pub fn send_to(&self, target: SocketAddr, message: &SipMessage) -> io::Result<()> {
        let bytes = message.to_bytes();
        self.socket.send_to(&bytes, target).map(|_| ())
    }

    /// Ask the signalling loops to stop.
    pub fn shutdown(&mut self) {
        self.hangup_all();
        let deadline = Instant::now() + Duration::from_secs(40);
        while Instant::now() < deadline {
            if self.calls.lock().map(|calls| calls.is_empty()).unwrap_or(true) { break; }
            self.hangup_all();
            std::thread::sleep(Duration::from_millis(50));
        }
        if self.calls.lock().map(|calls| !calls.is_empty()).unwrap_or(false) {
            tracing::warn!("SIP shutdown deadline expired with active calls");
        }
        self.stop.store(true, Ordering::Release);
        // Wake the UDP loop up.
        let _ = self.socket.set_read_timeout(Some(Duration::from_millis(100)));
        for handle in self.handles.drain(..) {
            let _ = handle.join();
        }
    }
}

impl Drop for SipServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.socket.set_read_timeout(Some(Duration::from_millis(100)));
    }
}

/// Drop the bindings whose registration expired.
fn prune_registrations(registrations: &Mutex<HashMap<String, SipRegistration>>) {
    if let Ok(mut map) = registrations.lock() {
        let now = Instant::now();
        map.retain(|_, binding| binding.expires > now);
    }
}

fn udp_loop(
    socket: Arc<UdpSocket>,
    calls: Arc<Mutex<HashMap<String, CallControl>>>,
    stop: Arc<AtomicBool>,
    context: Arc<ServerContext>,
    handler: Arc<dyn SipCallHandler>,
) {
    let _ = socket.set_read_timeout(Some(Duration::from_millis(200)));
    let mut buffer = vec![0u8; 64 * 1024];
    while !stop.load(Ordering::Acquire) {
        let (len, from) = match socket.recv_from(&mut buffer) {
            Ok(result) => result,
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                continue
            }
            Err(err) => {
                tracing::debug!(%err, "SIP UDP receive failed");
                continue;
            }
        };
        let message = match SipMessage::parse(&buffer[..len]) {
            Ok(message) => message,
            Err(err) => {
                tracing::debug!(%err, "ignoring malformed SIP message");
                continue;
            }
        };
        dispatch(
            message,
            Peer {
                address: from,
                transport: TransportKind::Udp,
            },
            Sender::Udp(Arc::clone(&socket), from),
            &calls,
            &context,
            &handler,
        );
    }
}

fn tcp_loop(
    listener: TcpListener,
    calls: Arc<Mutex<HashMap<String, CallControl>>>,
    stop: Arc<AtomicBool>,
    context: Arc<ServerContext>,
    handler: Arc<dyn SipCallHandler>,
) {
    let _ = listener.set_nonblocking(true);
    while !stop.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((stream, from)) => {
                let calls = Arc::clone(&calls);
                let context = Arc::clone(&context);
                let handler = Arc::clone(&handler);
                let _ = thread::Builder::new()
                    .name("retroweb-sip-tcp-conn".into())
                    .spawn(move || {
                        tcp_connection(stream, from, calls, context, handler);
                    });
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(50));
            }
            Err(err) => {
                tracing::debug!(%err, "SIP TCP accept failed");
                thread::sleep(Duration::from_millis(200));
            }
        }
    }
}

fn tcp_connection(
    mut stream: TcpStream,
    from: SocketAddr,
    calls: Arc<Mutex<HashMap<String, CallControl>>>,
    context: Arc<ServerContext>,
    handler: Arc<dyn SipCallHandler>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    // Responses go out on a clone, so the read side keeps the original.
    let write_stream = match stream.try_clone() {
        Ok(clone) => clone,
        Err(err) => {
            tracing::debug!(%err, "SIP TCP connection could not be cloned for writing");
            return;
        }
    };
    let shared: Arc<Mutex<TcpStream>> = Arc::new(Mutex::new(write_stream));
    loop {
        let sender = Sender::Tcp(Arc::clone(&shared));
        match read_tcp_message(&mut stream) {
            Ok(Some(raw)) => {
                let message = match SipMessage::parse(&raw) {
                    Ok(message) => message,
                    Err(err) => {
                        tracing::debug!(%err, "ignoring malformed SIP message over TCP");
                        continue;
                    }
                };
                dispatch(
                    message,
                    Peer {
                        address: from,
                        transport: TransportKind::Tcp,
                    },
                    sender,
                    &calls,
                    &context,
                    &handler,
                );
            }
            Ok(None) => break,
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => continue,
            Err(err) if err.kind() == io::ErrorKind::TimedOut => continue,
            Err(err) => {
                tracing::debug!(%err, "SIP TCP connection ended");
                break;
            }
        }
    }
}

fn dispatch(
    message: SipMessage,
    peer: Peer,
    sender: Sender,
    calls: &Arc<Mutex<HashMap<String, CallControl>>>,
    context: &Arc<ServerContext>,
    handler: &Arc<dyn SipCallHandler>,
) {
    let method = match message.method.as_deref() {
        Some(method) => method.to_ascii_uppercase(),
        None => {
            // A response: forwarded to a client sharing this socket, when
            // there is one (the registration client of an external line).
            if message.header("CSeq").is_some_and(|v| v.split_ascii_whitespace().last() == Some("BYE")) {
                if let Some(control) = calls.lock().ok().and_then(|registry| registry.get(message.header("Call-ID").unwrap_or_default()).cloned()) {
                    if let Ok(mut slot) = control.bye_response.lock() {
                        *slot = Some(message);
                    }
                }
                return;
            }
            if let Some(sink) = &context.responses {
                let _ = sink.send((message, peer));
            }
            return;
        }
    };
    match method.as_str() {
        "INVITE" => {
            if !ensure_authorized(&message, "INVITE", context, &sender, &peer) {
                return;
            }
            handle_invite(message, peer, sender, calls, context, handler)
        }
        "BYE" => handle_bye(message, peer, sender, calls, handler),
        "CANCEL" => handle_cancel(message, peer, sender, calls),
        "ACK" => {}
        "OPTIONS" => {
            let mut response = SipMessage::response(200, reason_phrase(200));
            copy_headers(&message, &mut response, &["Via", "From", "To", "Call-ID", "CSeq"]);
            response.set_header("Allow", "INVITE, ACK, BYE, CANCEL, OPTIONS, REGISTER");
            response.set_header("Contact", &contact_for(context, &peer, &sender));
            let _ = sender.send(&response);
        }
        "REGISTER" => {
            if !ensure_authorized(&message, "REGISTER", context, &sender, &peer) {
                return;
            }
            handle_register(&message, &peer, &sender, context);
        }
        other => {
            let mut response = SipMessage::response(405, reason_phrase(405));
            copy_headers(&message, &mut response, &["Via", "From", "To", "Call-ID", "CSeq"]);
            response.set_header("Allow", "INVITE, ACK, BYE, CANCEL, OPTIONS, REGISTER");
            let _ = sender.send(&response);
            tracing::debug!(method = %other, "unsupported SIP method");
        }
    }
}

/// Check the digest credentials of a request when the server has accounts.
///
/// An empty account list keeps the server open: the analog terminals of a
/// trusted retro LAN then connect without a password.
fn ensure_authorized(
    message: &SipMessage,
    method: &str,
    context: &ServerContext,
    sender: &Sender,
    peer: &Peer,
) -> bool {
    if context.config.accounts.is_empty() {
        return true;
    }
    let authorized = message
        .header("authorization")
        .or_else(|| message.header("proxy-authorization"))
        .and_then(DigestAuthorization::parse)
        .filter(|auth| auth.nonce == context.auth_nonce)
        .filter(|auth| {
            context.config.accounts.iter().any(|user| {
                auth.username == user.username
                    && verify_authorization(
                        &DigestCredentials {
                            username: user.username.clone(),
                            password: user.password.clone(),
                        },
                        auth,
                        method,
                    )
            })
        })
        .is_some();
    if authorized {
        return true;
    }
    let tried = message
        .header("authorization")
        .or_else(|| message.header("proxy-authorization"))
        .and_then(DigestAuthorization::parse)
        .map(|auth| auth.username)
        .unwrap_or_default();
    tracing::warn!(
        user = %tried,
        method,
        peer = %peer.address,
        "SIP credentials missing or wrong; sent a digest challenge"
    );
    let mut response = SipMessage::response(401, reason_phrase(401));
    copy_headers(
        message,
        &mut response,
        &["Via", "From", "To", "Call-ID", "CSeq"],
    );
    response.set_header(
        "WWW-Authenticate",
        &challenge_header(&context.config.realm, &context.auth_nonce),
    );
    let _ = sender.send(&response);
    false
}

/// The registrar: bind, refresh or drop one contact for an address of
/// record, and echo the negotiated expiry.
fn handle_register(message: &SipMessage, peer: &Peer, sender: &Sender, context: &ServerContext) {
    let expires = requested_expires(message);
    let aor = aor_of(message.header("To").unwrap_or_default());
    let contact = message.header("Contact").unwrap_or("").to_string();

    if let Ok(mut map) = context.registrations.lock() {
        if expires == 0 || contact.trim() == "*" {
            map.remove(&aor);
        } else {
            map.insert(
                aor.clone(),
                SipRegistration {
                    aor: aor.clone(),
                    expires: Instant::now() + Duration::from_secs(expires),
                },
            );
        }
    }

    let mut response = SipMessage::response(200, reason_phrase(200));
    copy_headers(
        message,
        &mut response,
        &["Via", "From", "To", "Call-ID", "CSeq"],
    );
    response.set_header("To", &with_tag(response.header("To").unwrap_or_default()));
    if !contact.is_empty() {
        response.set_header("Contact", &contact);
    }
    response.set_header("Expires", &expires.to_string());
    if expires == 0 {
        tracing::info!(aor = %aor, peer = %peer.address, "SIP client unregistered");
    } else {
        tracing::info!(
            aor = %aor,
            peer = %peer.address,
            expires,
            "SIP client registered"
        );
    }
    let _ = sender.send(&response);
}

/// The expiry the REGISTER asks for: the `Expires` header, else the
/// `;expires=` contact parameter, else one hour.
fn requested_expires(message: &SipMessage) -> u64 {
    if let Some(value) = message.header("Expires") {
        if let Ok(expires) = value.trim().parse::<u64>() {
            return expires.min(86_400);
        }
    }
    if let Some(contact) = message.header("Contact") {
        for param in contact.split(';').skip(1) {
            if let Some(value) = param.trim().strip_prefix("expires=") {
                if let Ok(expires) = value.trim().parse::<u64>() {
                    return expires.min(86_400);
                }
            }
        }
    }
    3600
}

/// The address of record: `user@host` from a SIP URI in angle brackets.
fn aor_of(header: &str) -> String {
    let inner = match (header.find('<'), header.find('>')) {
        (Some(start), Some(end)) if end > start => &header[start + 1..end],
        _ => header,
    };
    if let Some(uri) = SipUri::parse(inner.trim()) {
        if let Some(user) = uri.user {
            return format!("{user}@{}", uri.host);
        }
        return uri.host.clone();
    }
    inner.trim().to_string()
}

/// Add a dialog tag to a bare `To` URI.
fn with_tag(to: &str) -> String {
    if to.contains("tag=") {
        to.to_string()
    } else {
        format!("{to};tag={}", super::client::unique_token())
    }
}

/// Fill `received=` and `rport=` into the top `Via` when the client asked
/// for it with `;rport` (RFC 3581). The request may have arrived from a
/// different address than the Via claims (NAT); the answer must name where
/// it really came from. Messages without an `;rport` Via are untouched.
fn with_rport_fixup(message: &SipMessage, peer: SocketAddr) -> SipMessage {
    let top_via = match message
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("via"))
    {
        Some((_, value)) => value.clone(),
        None => return message.clone(),
    };
    let asked = top_via.split(';').skip(1).any(|param| {
        param.trim()
            .split('=')
            .next()
            .unwrap_or("")
            .trim()
            .eq_ignore_ascii_case("rport")
    });
    if !asked {
        return message.clone();
    }
    let mut parts = top_via.split(';');
    let head = parts.next().unwrap_or("").trim_end().to_string();
    let mut rebuilt = head;
    let mut seen_received = false;
    for param in parts {
        let key = param
            .split('=')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        match key.as_str() {
            "rport" => rebuilt.push_str(&format!(";rport={}", peer.port())),
            "received" => {
                if !seen_received {
                    seen_received = true;
                    rebuilt.push_str(&format!(";received={}", peer.ip()));
                }
            }
            _ => {
                rebuilt.push(';');
                rebuilt.push_str(param.trim());
            }
        }
    }
    if !seen_received {
        rebuilt.push_str(&format!(";received={}", peer.ip()));
    }
    let mut message = message.clone();
    if let Some((_, value)) = message
        .headers
        .iter_mut()
        .find(|(name, _)| name.eq_ignore_ascii_case("via"))
    {
        *value = rebuilt;
    }
    message
}

fn copy_headers(source: &SipMessage, target: &mut SipMessage, names: &[&str]) {
    for name in names {
        for value in source.headers_all(name) {
            target.add_header(name, value);
        }
    }
}

fn contact_for(context: &ServerContext, peer: &Peer, sender: &Sender) -> String {
    let user = context
        .config
        .contact_user
        .clone()
        .unwrap_or_else(|| context.config.realm.clone());
    let host = contact_host(context, peer);
    match sender.local_addr() {
        Some(SocketAddr::V4(local)) => format!("<sip:{}@{}:{}>", user, host, local.port()),
        Some(SocketAddr::V6(local)) => format!("<sip:{}@[{}]:{}>", user, host, local.port()),
        None => format!("<sip:{}@{}>", user, host),
    }
}

/// The address our `Contact` and SDP name: the configured advertise address
/// when set, otherwise the local address that faces the peer.
fn contact_host(context: &ServerContext, peer: &Peer) -> String {
    if !context.config.advertise_address.ip().is_unspecified() {
        return context.config.advertise_address.ip().to_string();
    }
    match local_address_toward(peer.address) {
        Some(ip) => ip.to_string(),
        None => peer_host(peer.address),
    }
}

/// The local IPv4 address a packet to `peer` would leave from.
pub(crate) fn local_address_toward(peer: SocketAddr) -> Option<std::net::Ipv4Addr> {
    let probe = UdpSocket::bind(SocketAddr::from(([0, 0, 0, 0], 0))).ok()?;
    probe.connect(peer).ok()?;
    match probe.local_addr().ok()? {
        SocketAddr::V4(v4) => Some(*v4.ip()),
        SocketAddr::V6(_) => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_invite(
    message: SipMessage,
    peer: Peer,
    sender: Sender,
    calls: &Arc<Mutex<HashMap<String, CallControl>>>,
    context: &Arc<ServerContext>,
    handler: &Arc<dyn SipCallHandler>,
) {
    let call_id = message
        .header("Call-ID")
        .unwrap_or_default()
        .to_string();

    // A retransmitted INVITE: the caller lost a response. Replay the last
    // one instead of answering the call a second time -- but only while that
    // call is still up. A dialog that has been torn down is not waiting for a
    // response, and some callers hand the same Call-ID (and the same CSeq, so
    // the transaction cannot tell them apart) to every call they place: for
    // them a second INVITE on a finished Call-ID is a new call. Replaying the
    // old 200 OK there handed the caller a media path that no longer existed,
    // the RTP went nowhere, and the call never reached the modem at all.
    let replay = calls
        .lock()
        .ok()
        .and_then(|calls| calls.get(&call_id).cloned())
        .filter(|control| !control.hangup_requested());
    if let Some(control) = replay {
        control.resend_last_response();
        return;
    }

    let from = message.header("From").unwrap_or_default().to_string();
    let to = message.header("To").unwrap_or_default().to_string();
    let request_uri = message.uri.clone().unwrap_or_default();
    let cseq = message
        .header("CSeq")
        .and_then(|value| value.split_whitespace().next())
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(1);
    let invite_method = message.method.clone().unwrap_or_else(|| "INVITE".into());

    let offer = SdpSession::parse(&message.body);
    let payload_type = offer
        .as_ref()
        .and_then(|sdp| sdp.audio_payload())
        .unwrap_or(PAYLOAD_PCMU);
    // See the note in client.rs: the answer must use the same law the caller
    // offered, and a provider bridging two dialogues has to agree with itself.
    tracing::info!(
        payload_type,
        law = if payload_type == 8 { "A-law" } else { "mu-law" },
        "the inbound call offered this codec"
    );

    // The media endpoint advertises the configured address, or the address
    // that faces the caller when none is configured.
    let advertise_ip = context
        .config
        .advertise_address
        .ip()
        .is_unspecified()
        .then(|| local_address_toward(peer.address))
        .flatten()
        .unwrap_or(*context.config.advertise_address.ip());
    let rtp_config = RtpEndpointConfig {
        port_range_start: context.config.rtp_port_start,
        port_range_end: context.config.rtp_port_end,
        advertise_address: SocketAddrV4::new(advertise_ip, 0),
        read_timeout: Duration::from_millis(20),
    };
    let mut media = match RtpEndpoint::bind(&rtp_config) {
        Ok(media) => media,
        Err(err) => {
            tracing::warn!(%err, "no RTP port available for an inbound call");
            let mut response = SipMessage::response(503, reason_phrase(503));
            copy_headers(&message, &mut response, &["Via", "From", "To", "Call-ID", "CSeq"]);
            let _ = sender.send(&response);
            return;
        }
    };
    if let (Some(sdp), Some(peer_v4)) = (offer.as_ref(), peer_v4(peer.address)) {
        // A 0.0.0.0 or loopback media address in the offer is unusable for
        // a remote peer (usually a socket that could not discover its own
        // address); send to where the INVITE came from instead.
        let address = sdp
            .connection_address()
            .and_then(|address| address.parse::<std::net::Ipv4Addr>().ok())
            .filter(|address| !address.is_unspecified() && !address.is_loopback())
            .unwrap_or(*peer_v4.ip());
        if let Some(port) = sdp.audio_port() {
            let remote = SocketAddrV4::new(address, port);
            tracing::info!(%remote, "the caller's RTP address from the SDP");
            media.set_remote(remote);
            if context.config.nat_traversal {
                media.enable_nat_traversal(*peer_v4.ip());
            }
        }
    }

    media.set_receive_payload(payload_type);

    let control = CallControl {
        hangup: Arc::new(AtomicBool::new(false)),
        sender: sender.clone(),
        last_response: Arc::new(Mutex::new(None)),
        bye_response: Arc::new(Mutex::new(None)),
        remote_bye: Arc::new(AtomicBool::new(false)),
    };
    let local_contact = contact_for(context, &peer, &sender);

    let mut call = SipCall {
        call_id: call_id.clone(),
        cseq,
        request_uri,
        from,
        to,
        transport: peer.transport,
        media,
        payload_type,
        offered_g711: offer.as_ref().map(SdpSession::static_g711).unwrap_or_default(),
        control: control.clone(),
        local_tag: super::client::unique_token(),
        local_contact,
        state: SipCallState::Received,
        vias: message.headers_all("Via").into_iter().map(str::to_owned).collect(),
        routes: message.headers_all("Record-Route").into_iter().map(str::to_owned).collect(),
        remote_contact: message.header("Contact").and_then(super::client::contact_uri).map(str::to_owned),
        invite_method,
    };

    if let Ok(mut registry) = calls.lock() {
        registry.insert(call_id.clone(), control);
    }

    let handler = Arc::clone(handler);
    let registry = Arc::clone(calls);
    let _ = thread::Builder::new()
        .name("retroweb-sip-call".into())
        .spawn(move || {
            let ours = Arc::clone(&call.control.hangup);
            handler.handle_invite(&mut call);
            if let Ok(mut registry) = registry.lock() {
                // Drop only our own entry. A caller that reuses its Call-ID
                // may already have registered the next call under the same
                // key, and removing that would leave the live call unroutable
                // for its BYE and for retransmissions.
                if registry
                    .get(&call_id)
                    .map(|other| Arc::ptr_eq(&other.hangup, &ours))
                    .unwrap_or(false)
                {
                    registry.remove(&call_id);
                }
            }
        });
}

fn handle_bye(
    message: SipMessage,
    peer: Peer,
    sender: Sender,
    calls: &Arc<Mutex<HashMap<String, CallControl>>>,
    handler: &Arc<dyn SipCallHandler>,
) {
    let call_id = message
        .header("Call-ID")
        .unwrap_or_default()
        .to_string();
    let control = calls.lock().ok().and_then(|c| c.get(&call_id).cloned());
    let mut response = SipMessage::response(200, reason_phrase(200));
    copy_headers(&message, &mut response, &["Via", "From", "To", "Call-ID", "CSeq"]);
    let acknowledged = sender.send(&response).is_ok();
    if let Some(control) = control {
        if acknowledged { control.remote_bye.store(true, Ordering::Release); }
        control.request_hangup();
    }
    handler.handle_bye(&call_id);
    let _ = peer;
}

fn handle_cancel(
    message: SipMessage,
    peer: Peer,
    sender: Sender,
    calls: &Arc<Mutex<HashMap<String, CallControl>>>,
) {
    let call_id = message
        .header("Call-ID")
        .unwrap_or_default()
        .to_string();
    let control = calls.lock().ok().and_then(|c| c.get(&call_id).cloned());
    let mut response = SipMessage::response(487, reason_phrase(487));
    copy_headers(&message, &mut response, &["Via", "From", "To", "Call-ID", "CSeq"]);
    let _ = sender.send(&response);
    if let Some(control) = control {
        control.request_hangup();
    }
    let _ = peer;
}

fn peer_v4(address: SocketAddr) -> Option<SocketAddrV4> {
    match address {
        SocketAddr::V4(v4) => Some(v4),
        SocketAddr::V6(v6) => {
            let mut octets = v6.ip().octets();
            if let Some(last) = octets.last_mut() {
                *last = 1;
            }
            let embedded = std::net::Ipv4Addr::new(octets[12], octets[13], octets[14], octets[15]);
            Some(SocketAddrV4::new(embedded, v6.port()))
        }
    }
}

fn peer_host(address: SocketAddr) -> String {
    match address {
        SocketAddr::V4(v4) => v4.ip().to_string(),
        SocketAddr::V6(v6) => format!("[{}]", v6.ip()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    struct CountingHandler {
        invites: AtomicUsize,
        byes: AtomicUsize,
    }

    impl SipCallHandler for CountingHandler {
        fn handle_invite(&self, call: &mut SipCall) {
            self.invites.fetch_add(1, Ordering::SeqCst);
            let _ = call.respond(100);
            let _ = call.answer();
        }

        fn handle_bye(&self, _call_id: &str) {
            self.byes.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn provider_lines_have_independent_signalling_sockets() {
        let any = SocketAddr::from(([127, 0, 0, 1], 0));
        let a = shared_listener(any).unwrap();
        let b = shared_listener(any).unwrap();
        assert_ne!(a.local_addr().unwrap(), b.local_addr().unwrap());
        let fixed = SocketAddr::from(([127, 0, 0, 1], free_udp_port()));
        let first = shared_listener(fixed).unwrap();
        assert!(Arc::ptr_eq(&first, &shared_listener(fixed).unwrap()));
    }

    fn free_udp_port() -> u16 {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.local_addr().unwrap().port()
    }

    #[test]
    fn answers_an_invite_over_udp() {
        let port = free_udp_port();
        let config = SipServerConfig {
            bind_address: SocketAddr::from(([127, 0, 0, 1], port)),
            enable_tcp: false,
            rtp_port_start: 46000,
            rtp_port_end: 46050,
            ..Default::default()
        };
        let handler = Arc::new(CountingHandler {
            invites: AtomicUsize::new(0),
            byes: AtomicUsize::new(0),
        });
        let mut server = SipServer::start(config, handler.clone()).unwrap();
        let client = UdpSocket::bind("127.0.0.1:0").unwrap();
        client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let target = SocketAddr::from(([127, 0, 0, 1], port));

        let mut invite = SipMessage::request("INVITE", "sip:5551234@127.0.0.1");
        invite.set_header("Via", "SIP/2.0/UDP 127.0.0.1:5060;branch=z9hG4bK1");
        invite.add_header("Via", "SIP/2.0/UDP proxy.example.org;branch=z9hG4bK2");
        invite.add_header("Record-Route", "<sip:proxy.example.org;lr>");
        invite.set_header("From", "<sip:1000@127.0.0.1>;tag=1");
        invite.set_header("To", "<sip:5551234@127.0.0.1>");
        invite.set_header("Call-ID", "call-1");
        invite.set_header("CSeq", "1 INVITE");
        let sdp = SdpSession::audio(0, 4000, "127.0.0.1");
        invite.set_body(sdp.to_text().into_bytes());
        client.send_to(&invite.to_bytes(), target).unwrap();

        let mut buffer = vec![0u8; 8192];
        let (len, _) = client.recv_from(&mut buffer).unwrap();
        let response = SipMessage::parse(&buffer[..len]).unwrap();
        assert_eq!(response.status, Some(100));

        let (len, _) = client.recv_from(&mut buffer).unwrap();
        let response = SipMessage::parse(&buffer[..len]).unwrap();
        assert_eq!(response.status, Some(200));
        assert_eq!(response.header("Call-ID"), Some("call-1"));
        assert_eq!(response.headers_all("Via"), invite.headers_all("Via"));
        assert_eq!(response.headers_all("Record-Route"), invite.headers_all("Record-Route"));
        assert!(response.body_text().contains("m=audio"));

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while handler.invites.load(Ordering::SeqCst) == 0 && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(handler.invites.load(Ordering::SeqCst), 1);
        server.shutdown();
    }

    struct TerminatingHandler {
        invites: AtomicUsize,
        byes: AtomicUsize,
    }
    impl SipCallHandler for TerminatingHandler {
        fn handle_invite(&self, call: &mut SipCall) {
            self.invites.fetch_add(1, Ordering::SeqCst);
            call.respond(100).unwrap();
            call.answer().unwrap();
            if call.send_bye().is_ok() { self.byes.fetch_add(1, Ordering::SeqCst); }
        }
        fn handle_bye(&self, _: &str) {}
    }

    #[test]
    fn retransmits_bye_until_matching_response() {
        let port = free_udp_port();
        let config = SipServerConfig {
            bind_address: SocketAddr::from(([127, 0, 0, 1], port)),
            enable_tcp: false,
            rtp_port_start: 46100,
            rtp_port_end: 46150,
            ..Default::default()
        };
        let handler = Arc::new(TerminatingHandler {
            invites: AtomicUsize::new(0),
            byes: AtomicUsize::new(0),
        });
        let mut server = SipServer::start(config, handler.clone()).unwrap();
        let client = UdpSocket::bind("127.0.0.1:0").unwrap();
        client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let target = SocketAddr::from(([127, 0, 0, 1], port));

        let mut invite = SipMessage::request("INVITE", "sip:5551234@127.0.0.1");
        invite.set_header("Via", "SIP/2.0/UDP 127.0.0.1:5060;branch=z9hG4bK1");
        invite.add_header("Via", "SIP/2.0/UDP proxy.example.org;branch=z9hG4bK2");
        invite.add_header("Record-Route", "<sip:proxy.example.org;lr>");
        invite.set_header("From", "<sip:1000@127.0.0.1>;tag=1");
        invite.set_header("To", "<sip:5551234@127.0.0.1>");
        invite.set_header("Call-ID", "call-1");
        invite.set_header("CSeq", "1 INVITE");
        let sdp = SdpSession::audio(0, 4000, "127.0.0.1");
        invite.set_body(sdp.to_text().into_bytes());
        client.send_to(&invite.to_bytes(), target).unwrap();

        let mut buffer = vec![0u8; 8192];
        let (len, _) = client.recv_from(&mut buffer).unwrap();
        let response = SipMessage::parse(&buffer[..len]).unwrap();
        assert_eq!(response.status, Some(100));

        let (len, _) = client.recv_from(&mut buffer).unwrap();
        let response = SipMessage::parse(&buffer[..len]).unwrap();
        assert_eq!(response.status, Some(200));
        assert_eq!(response.header("Call-ID"), Some("call-1"));
        assert_eq!(response.headers_all("Via"), invite.headers_all("Via"));
        assert_eq!(response.headers_all("Record-Route"), invite.headers_all("Record-Route"));
        assert!(response.body_text().contains("m=audio"));

        let (len, _) = client.recv_from(&mut buffer).unwrap();
        let first = buffer[..len].to_vec();
        let bye = SipMessage::parse(&first).unwrap();
        assert_eq!(bye.method.as_deref(), Some("BYE"));
        let mut reply = SipMessage::response(200, "OK");
        copy_headers(&bye, &mut reply, &["Via", "From", "To", "Call-ID", "CSeq"]);
        let mut wrong = reply.clone();
        wrong.set_header("Via", "SIP/2.0/UDP localhost;branch=z9hG4bKwrong");
        client.send_to(&wrong.to_bytes(), target).unwrap();
        let (len, _) = client.recv_from(&mut buffer).unwrap();
        assert_eq!(&buffer[..len], first.as_slice());
        client.send_to(&reply.to_bytes(), target).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while handler.byes.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(handler.byes.load(Ordering::SeqCst), 1);
        server.shutdown();
    }

    #[test]
    fn rejects_garbage_without_dying() {
        let port = free_udp_port();
        let config = SipServerConfig {
            bind_address: SocketAddr::from(([127, 0, 0, 1], port)),
            enable_tcp: false,
            ..Default::default()
        };
        let handler = Arc::new(CountingHandler {
            invites: AtomicUsize::new(0),
            byes: AtomicUsize::new(0),
        });
        let mut server = SipServer::start(config, handler.clone()).unwrap();
        let client = UdpSocket::bind("127.0.0.1:0").unwrap();
        client
            .send_to(b"total garbage", SocketAddr::from(([127, 0, 0, 1], port)))
            .unwrap();
        thread::sleep(Duration::from_millis(200));

        // A well formed INVITE still works afterwards.
        let mut invite = SipMessage::request("INVITE", "sip:5551234@127.0.0.1");
        invite.set_header("Call-ID", "call-2");
        invite.set_header("CSeq", "1 INVITE");
        invite.set_header("Via", "SIP/2.0/UDP 127.0.0.1:5060;branch=z9hG4bK2");
        invite.set_header("From", "<sip:1000@127.0.0.1>;tag=2");
        invite.set_header("To", "<sip:5551234@127.0.0.1>");
        client
            .send_to(&invite.to_bytes(), SocketAddr::from(([127, 0, 0, 1], port)))
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while handler.invites.load(Ordering::SeqCst) == 0 && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(handler.invites.load(Ordering::SeqCst), 1);
        server.shutdown();
    }
}
