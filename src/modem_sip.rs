//! The SIP modem: RetroWeb's modem on a SIP leg.
//!
//! A dial-up caller reaches RetroWeb in one of two ways:
//!
//! * over the serial port, with a real modem on the other end (the classic
//!   setup), or
//! * over SIP, with an analog line terminal such as a Linksys PAP2T-NA
//!   turning the analog line into SIP. The modem behind the terminal then
//!   dials a number and RetroWeb's modem answers it.
//!
//! For the SIP path RetroWeb runs a real modem: the DSP in
//! `crate::modem_dsp` answers the tones, demodulates the caller's data and
//! hands the octets to the same PPP, proxy and BBS services the serial path
//! uses. Nothing about the data path is duplicated.
//!
//! The SIP transaction state and the modem line state are kept apart on
//! purpose. A call can be confirmed while the modem is still negotiating,
//! the modem can be retraining while the SIP call is perfectly healthy, and
//! only the modem knows that the far end cleared down.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::{PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::config::{AppState, ModemDspSettings, RuntimeSettings, SipLineSettings, SipServerSettings};
use crate::dial_plan::{DialKind, DialPlan, PppProfile};
use crate::modem_native::adapter::SipModem;
use crate::modem_dsp::{ ModemDspConfig, ModemLineState, ModemRole};
use crate::modem_runtime::{raw_dial_available, run_ppp_profile, ModemPort};
use crate::sip::server::{remote_cleared, SipCall, SipCallHandler, SipUser};
use crate::sip::{SipClient, SipClientConfig, SipServer, SipServerConfig};

/// G.711 samples in one 20 millisecond frame.
const FRAME_SAMPLES: usize = 160;

/// The bytes that travel between the modem and the data services.
#[derive(Default)]
pub struct BytePipe {
    to_modem: Mutex<VecDeque<u8>>,
    from_modem: Mutex<VecDeque<u8>>,
    pub(crate) closed: AtomicBool,
    adaptive_ppp_pacing: AtomicBool,
    tx_bps: AtomicU32,
}

/// Admission to the DSP's large transmit ring, not an RTP/audio clock.
/// Activated only after the shared PPP TCP detector requests pacing.
/// Account for elapsed time and fractional bytes; never spend an unbounded
/// burst after a scheduler stall or an idle period.
#[derive(Default)]
struct SipDataPacer {
    last: Option<Instant>,
    credit: u128,
}
impl SipDataPacer {
    const BYTE_CREDIT: u128 = 8_000_000_000;
    fn allowance(&mut self, now: Instant, enabled: bool, bps: u32) -> usize {
        if !enabled {
            self.last = None;
            self.credit = 0;
            return 4096;
        }
        let rate = u128::from(bps.max(1));
        let elapsed = self.last.replace(now)
            .map_or(Duration::from_millis(20), |last| now.saturating_duration_since(last));
        // At most two nominal ticks, and never more than 512 octets.
        let cap = (rate * 40_000_000).max(Self::BYTE_CREDIT)
            .min(512 * Self::BYTE_CREDIT);
        self.credit = self.credit.saturating_add(rate.saturating_mul(elapsed.as_nanos())).min(cap);
        (self.credit / Self::BYTE_CREDIT) as usize
    }
    fn consumed(&mut self, bytes: usize) {
        self.credit = self.credit.saturating_sub(bytes as u128 * Self::BYTE_CREDIT);
    }
}
impl BytePipe {
    fn negotiated_tx_bps(&self) -> u32 {
        // STATUS is optional. Do not query the DSP from the PPP worker.
        match self.tx_bps.load(Ordering::Acquire) {
            0 => 33_600,
            bps => bps,
        }
    }

    fn take_for_dsp(&self, pacer: &mut SipDataPacer, now: Instant) -> Vec<u8> {
        let enabled = self.adaptive_ppp_pacing.load(Ordering::Acquire);
        let limit = pacer.allowance(now, enabled, self.negotiated_tx_bps());
        let bytes = self.take_to_modem(limit);
        pacer.consumed(bytes.len());
        bytes
    }

    pub(crate) fn push_to_modem(&self, bytes: &[u8]) {
        if let Ok(mut queue) = self.to_modem.lock() {
            queue.extend(bytes.iter().copied());
        }
    }

    pub(crate) fn from_modem_len(&self) -> usize {
        self.from_modem.lock().map(|queue| queue.len()).unwrap_or(usize::MAX)
    }

    pub(crate) fn to_modem_len(&self) -> usize {
        self.to_modem.lock().map(|queue| queue.len()).unwrap_or(usize::MAX)
    }

    pub(crate) fn take_from_modem(&self, limit: usize) -> Vec<u8> {
        let Ok(mut queue) = self.from_modem.lock() else { return Vec::new(); };
        let count = queue.len().min(limit);
        let mut out=Vec::with_capacity(count);
        for _ in 0..count {
            let b=queue.front_mut().unwrap();
            out.push(*b);
            crate::modem_secret::wipe(std::slice::from_mut(b));
            queue.pop_front();
        }
        out
    }

    pub(crate) fn push_from_modem(&self, bytes: &[u8]) {
        if let Ok(mut queue) = self.from_modem.lock() {
            queue.extend(bytes.iter().copied());
        }
    }

    fn return_to_modem(&self, bytes: &[u8]) {
        if let Ok(mut queue) = self.to_modem.lock() {
            for &byte in bytes.iter().rev() {
                queue.push_front(byte);
            }
        }
    }

    pub(crate) fn take_to_modem(&self, limit: usize) -> Vec<u8> {
        let mut queue = match self.to_modem.lock() {
            Ok(queue) => queue,
            Err(_) => return Vec::new(),
        };
        let count = limit.min(queue.len());
        let mut out=Vec::with_capacity(count);
        for _ in 0..count {
            let b=queue.front_mut().unwrap();
            out.push(*b);
            crate::modem_secret::wipe(std::slice::from_mut(b));
            queue.pop_front();
        }
        out
    }
}

impl Drop for BytePipe {
    fn drop(&mut self) {
        for q in [&mut self.to_modem, &mut self.from_modem] {
            if let Ok(q)=q.get_mut() {
                let (a,b)=q.as_mut_slices();
                crate::modem_secret::wipe(a);
                crate::modem_secret::wipe(b);
            }
        }
    }
}

/// The serial port the PPP, proxy and BBS services see.
///
/// This is the same `ModemPort` the serial path uses, so every service that
/// works over the serial modem works over SIP without changes.
struct DspPort {
    pipe: Arc<BytePipe>,
    /// True once the modem reached data mode.
    connected: Arc<AtomicBool>,
}

impl Read for DspPort {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let deadline = Instant::now() + Duration::from_millis(50);
        loop {
            let mut taken = {
                let mut queue = self
                    .pipe
                    .from_modem
                    .lock()
                    .map_err(|_| io::Error::other("the modem pipe lock is poisoned"))?;
                let count = buffer.len().min(queue.len());
                let mut taken = Vec::with_capacity(count);
                for _ in 0..count {
                    let b=queue.front_mut().unwrap();
                    taken.push(*b);
                    crate::modem_secret::wipe(std::slice::from_mut(b));
                    queue.pop_front();
                }
                taken
            };
            if !taken.is_empty() {
                buffer[..taken.len()].copy_from_slice(&taken);
                crate::modem_secret::wipe(&mut taken);
                return Ok(taken.len());
            }
            if self.pipe.closed.load(Ordering::Acquire) {
                return Ok(0);
            }
            if Instant::now() >= deadline {
                return Err(io::Error::from(io::ErrorKind::TimedOut));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

impl Write for DspPort {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        if self.pipe.closed.load(Ordering::Acquire) { return Err(io::Error::from(io::ErrorKind::BrokenPipe)); }
        self.pipe.push_to_modem(buffer);
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl ModemPort for DspPort {
    // Carrier is already established on this data stream. Hayes results
    // belong to the caller's DTE interface, not the modem-to-modem payload.
    fn connect_reply(&mut self) -> String { String::new() }

    fn try_clone_modem_port(&self) -> io::Result<Box<dyn ModemPort>> {
        Ok(Box::new(Self {
            pipe: Arc::clone(&self.pipe),
            connected: Arc::clone(&self.connected),
        }))
    }

    fn disconnected(&self) -> bool { self.pipe.closed.load(Ordering::Acquire) }

    fn sip_ppp_bps(&self) -> Option<u32> { Some(self.pipe.negotiated_tx_bps()) }

    fn enable_sip_ppp_pacing(&mut self) -> Option<u32> {
        self.pipe.adaptive_ppp_pacing.store(true, Ordering::Release);
        Some(self.pipe.negotiated_tx_bps())
    }

    fn client_baud(&mut self) -> Option<u32> {
        // The far end's modem speed is not visible over SIP.
        None
    }
}

/// The settings the SIP modem service watches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SipServiceKey {
    server: SipServerSettings,
    dsp: ModemDspSettings,
    dial_plan: DialPlan,
}

impl From<&RuntimeSettings> for SipServiceKey {
    fn from(settings: &RuntimeSettings) -> Self {
        Self {
            server: settings.sip_server.clone(),
            dsp: settings.modem_dsp.clone(),
            dial_plan: settings.dial_plan.clone(),
        }
    }
}

/// Watch the live settings so enabling SIP in the WebUI takes effect without
/// a RetroWeb restart. The pattern is the one the serial modem manager uses:
/// a change to the watched settings restarts the service, which disconnects
/// any active call.
pub fn spawn_sip_service(state: Arc<AppState>, transparent_http_proxy: SocketAddrV4) {
    let spawn_result = std::thread::Builder::new()
        .name("retroweb-sip-manager".into())
        .spawn(move || {
            let mut active: Option<SipServer> = None;
            let mut previous: Option<SipServiceKey> = None;
            let mut last_status = Instant::now();
            // A bind clash is expected to clear on its own, so it is reported
            // once rather than on every 250 ms pass of this loop.
            let mut dead_reported = false;
            loop {
                if let Ok(settings) = state.settings.try_read() {
                    let key = SipServiceKey::from(&*settings);
                    if previous.as_ref() != Some(&key) {
                        if let Some(mut server) = active.take() {
                            server.hangup_all();
                            server.shutdown();
                        }
                        let mut bind_failed = false;
                        let mut bind_attempts = 0u8;
                        if key.server.enabled {
                            // A call session may outlive the service - the line
                            // stays up until the far end hangs up - and it shares
                            // the same `Arc<UdpSocket>` as the server we just
                            // stopped, so the descriptor can still be held when we
                            // try to bind it again. That is a momentary clash, but
                            // it was being treated as fatal: the port was recorded
                            // as satisfied and never retried, which a user would
                            // only notice as nobody being able to dial in any more,
                            // forever, after a single outbound call. Retry briefly.
                            let started = loop {
                                match start_server(&state, &key, transparent_http_proxy) {
                                    Err(err)
                                        if err.kind() == std::io::ErrorKind::AddrInUse
                                            && bind_attempts < 20 =>
                                    {
                                        bind_attempts += 1;
                                        crate::modem_runtime::modem_pause(
                                            Duration::from_millis(150),
                                        );
                                    }
                                    other => break other,
                                }
                            };
                            match started {
                                Ok(server) => {
                                    let listening = format!(
                                        "{}:{}",
                                        server.config().bind_address.ip(),
                                        server.local_port()
                                    );
                                    tracing::info!(port = server.local_port(), "the SIP modem server is listening");
                                    dead_reported = false;
                                    write_server_status(
                                        &state,
                                        true,
                                        true,
                                        listening,
                                        String::new(),
                                    );
                                    active = Some(server);
                                }
                                Err(err) => {
                                    bind_failed = true;
                                    if !dead_reported {
                                        dead_reported = true;
                                        tracing::warn!(%err, bind_attempts,
                                            "the SIP modem server could not start, the settings manager will try again");
                                    }
                                    write_server_status(
                                        &state,
                                        true,
                                        false,
                                        String::new(),
                                        err.to_string(),
                                    );
                                }
                            }
                        } else {
                            tracing::info!("the SIP modem server is disabled");
                            dead_reported = false;
                            write_server_status(&state, false, false, String::new(), String::new());
                        }
                        // Only treat the desired state as satisfied once a socket
                        // is genuinely listening. Recording the key after a failed
                        // bind is what turned a momentary clash into a permanent
                        // outage: nothing else in this loop would ever bind again.
                        if !bind_failed {
                            previous = Some(key);
                        }
                    }
                }
                if last_status.elapsed() >= Duration::from_secs(2) {
                    last_status = Instant::now();
                    if let Some(server) = &active {
                        refresh_server_status(&state, server);
                    }
                }
                crate::modem_runtime::modem_pause(Duration::from_millis(250));
            }
        });
    if let Err(err) = spawn_result {
        tracing::error!(%err, "failed to start the SIP modem settings manager");
    }
}

/// Bind and start the inbound SIP server for one settings key.
pub(crate) fn start_server(
    state: &Arc<AppState>,
    key: &SipServiceKey,
    transparent_http_proxy: SocketAddrV4,
) -> io::Result<SipServer> {
    let config = server_config(&key.server).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "the SIP bind address is not a valid socket address",
        )
    })?;
    let handler = SipModemHandler::new(
        Arc::clone(state),
        key.dsp.clone(),
        state.data_dir.clone(),
        transparent_http_proxy,
        None,
    );
    SipServer::start(config, Arc::new(handler))
}

/// Build the SIP server configuration from the settings.
pub(crate) fn server_config(settings: &SipServerSettings) -> Option<SipServerConfig> {
    let bind: SocketAddr = settings.bind_address.parse().ok()?;
    let advertise = settings
        .advertise_address
        .parse::<Ipv4Addr>()
        .map(|ip| SocketAddrV4::new(ip, 0))
        .unwrap_or_else(|_| SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0));
    Some(SipServerConfig {
        bind_address: bind,
        rtp_port_start: settings.rtp_port_start,
        rtp_port_end: settings.rtp_port_end,
        nat_traversal: settings.nat_traversal,
        advertise_address: advertise,
        realm: settings.realm.clone(),
        enable_tcp: settings.enable_tcp,
        accounts: settings
            .accounts
            .iter()
            .filter(|account| !account.username.trim().is_empty())
            .map(|account| SipUser {
                username: account.username.trim().to_string(),
                password: account.password.clone(),
            })
            .collect(),
        contact_user: None,
    })
}

fn write_server_status(
    state: &Arc<AppState>,
    enabled: bool,
    running: bool,
    listening: String,
    detail: String,
) {
    if let Ok(mut status) = state.sip_status.lock() {
        status.server = crate::config::SipServerStatus {
            enabled,
            running,
            listening,
            detail,
            ..Default::default()
        };
    }
}

fn refresh_server_status(state: &Arc<AppState>, server: &SipServer) {
    if let Ok(mut status) = state.sip_status.lock() {
        status.server.calls = server.active_calls();
        status.server.registered = server
            .registrations()
            .iter()
            .map(|binding| binding.aor.clone())
            .collect();
    }
}

/// Handles the inbound calls.
pub(crate) struct SipModemHandler {
    state: Arc<AppState>,
    dsp_settings: ModemDspSettings,
    data_dir: PathBuf,
    transparent_http_proxy: SocketAddrV4,
    /// When set (an external SIP line), every call on this handler serves
    /// the attached number instead of the number the caller dialled.
    fixed_number: Option<String>,
}

impl SipModemHandler {
    /// Build a handler. `fixed_number` is `None` on the built-in SIP server
    /// (the caller dials the number) and `Some` on an external line (the
    /// line is attached to one number).
    pub(crate) fn new(
        state: Arc<AppState>,
        dsp_settings: ModemDspSettings,
        data_dir: PathBuf,
        transparent_http_proxy: SocketAddrV4,
        fixed_number: Option<String>,
    ) -> Self {
        SipModemHandler {
            state,
            dsp_settings,
            data_dir,
            transparent_http_proxy,
            fixed_number,
        }
    }
}

impl SipCallHandler for SipModemHandler {
    fn handle_invite(&self, call: &mut SipCall) {
        let number = match &self.fixed_number {
            Some(fixed) => fixed.clone(),
            None => dialled_number(call),
        };
        tracing::info!(
            call_id = %call.call_id,
            number = %number,
            attached = self.fixed_number.is_some(),
            transport = ?call.transport,
            "an inbound SIP call arrived"
        );

        // The call is offered first, so the terminal knows somebody is there.
        if call.respond(100).is_err() {
            return;
        }
        // An unavailable raw route gets an actual SIP busy response,
        // before answering the line or starting the modem DSP.
        let settings = match self.state.settings.try_read() {
            Ok(settings) => settings.clone(),
            Err(_) => { let _ = call.respond(503); return; }
        };
        // A serial device is always chosen by the trusted phone book, not
        // by the SIP Request-URI itself. External lines resolve the attached
        // internal extension in precisely the same way. Retain the former
        // direct serial attachment syntax for existing configurations.
        let serial_target = crate::modem_inbound::number_target(
            &settings.dial_plan, &settings.modem_custom_dials, &number,
        ).or_else(|| self.fixed_number.as_deref().filter(|target|
            crate::modem_inbound::looks_like_serial_target(target)));
        let serial = if let Some(target) = serial_target {
            match crate::modem_inbound::serial_target(target)
                .and_then(|device| self.state.serial_incoming.offer(&device)) {
                Some(reservation) => Some(reservation),
                None => { let _ = call.respond(486); return; }
            }
        } else {
            if raw_ppp_route(&settings, &number) && !raw_dial_available(
                &serial_nat::egress::EgressPolicy::load(&self.state.data_dir, settings.retro_services_only)
            ) {
                let _ = call.respond(486);
                return;
            }
            None
        };
        if call.respond(180).is_err() {
            return;
        }

        // A call that arrives over SIP is passed through, and a call that
        // arrives on a serial port is answered by the modem DSP. The choice
        // is the transport, never the number: a SIP caller is expected to
        // carry the modem itself, so RetroWeb joins the two legs at the audio
        // and never demodulates. Branch before the DSP is required, because
        // this shape needs no DSP and must work on a host that has none
        // installed.
        if let Some(route) = passthrough_route(&settings, &number) {
            self.handle_passthrough(call, &settings, &route, &number);
            return;
        }
        // No VoIP destination for this number, so there is nothing to pass
        // the call on to. Say so rather than quietly answering it with a
        // modem emulation the caller is not expecting.
        tracing::info!(
            call_id = %call.call_id,
            number = %number,
            "no VoIP destination is configured for this number, and SIP calls are passed through rather than answered by the modem"
        );
        let _ = call.respond(404);

        let Some(program) = self.dsp_program() else {
            tracing::warn!(
                call_id = %call.call_id,
                "the modem DSP is unavailable; the call cannot be answered"
            );
            let _ = call.respond(503);
            return;
        };

        if let Some(serial) = &serial {
            // Keep the SIP call ringing until the PC answers with ATA or S0.
            let deadline = Instant::now() +
                Duration::from_secs(settings.sip_server.ring_timeout_seconds.clamp(1, 120));
            while !serial.0.accepted.load(Ordering::Acquire)
                && !serial.0.closed() && !call.control.hangup_requested()
                && Instant::now() < deadline {
                crate::modem_runtime::modem_pause(Duration::from_millis(10));
            }
            if call.control.hangup_requested() { return; }
            if serial.0.closed() || !serial.0.accepted.load(Ordering::Acquire) {
                let _ = call.respond(480);
                return;
            }
        }

        // The modem answers the tones. The DSP is the answering modem here:
        // the caller's modem is the one that dials.
        let mut answer_config = dsp_config(&self.dsp_settings, program, ModemRole::Answer);
        // Codec: follow the law the offer carried (already negotiated into
        // call.payload_type). The wire, the answer SDP and the DSP must all
        // speak the same law; a mismatch garbles every tone into noise and
        // the far end drops the call within seconds.
        answer_config.alaw = leg_is_alaw(call.payload_type, "answer");
        let mut dsp = match SipModem::spawn(answer_config,"auto")
        {
            Ok(dsp) => dsp,
            Err(err) => {
                tracing::warn!(%err, "the modem DSP could not be started");
                let _ = call.respond(503);
                return;
            }
        };

        // The line goes off-hook now, so the terminal lets the caller's
        // modem start dialling.
        if serial.as_ref().is_some_and(|s| s.0.closed() || call.control.hangup_requested()) {
            let _ = dsp.shutdown();
            return;
        }
        if call.answer().is_err() {
            let _ = dsp.shutdown();
            return;
        }

        let (pipe, connected) = if let Some(serial) = &serial {
            (serial.0.pipe.clone(), serial.0.connected.clone())
        } else {
            (Arc::new(BytePipe::default()), Arc::new(AtomicBool::new(false)))
        };
        let finished = Arc::new(AtomicBool::new(false));

        // Internal services retain their existing workers. A serial call
        // already has a dedicated port owner, waiting for this DSP's carrier.
        let service = serial.is_none().then(|| self.spawn_data_service(
            &number,
            Arc::clone(&pipe),
            Arc::clone(&connected),
            Arc::clone(&finished),
        ));

        let payload_type = call.payload_type;
        let alaw = leg_is_alaw(payload_type, "answer");
        // G.711 silence: 0xFF for mu-law, 0xD5 for A-law. Zero is a loud
        // step, not silence, and upsets the modem's gain control.
        let silence_byte = if alaw { 0xD5 } else { 0xFF };
        let silence = vec![silence_byte; FRAME_SAMPLES];

        let mut rx_seen = false;
        let mut tx_seen = false;
        let mut stream_started = false;
        let mut last_rx = Instant::now();

        // Modem audio over VoIP runs on a fixed 20 ms playout clock with a
        // small jitter queue and continuous transmit: the tones must cross
        // the line in real time, whatever the network does. Silence
        // suppression or a drifting clock breaks modem training. The queue
        // is a safety valve for network jitter only; frames are dropped
        // just past five seconds of backlog, never before.
        // Five seconds of backlog is the ceiling, not five packets: the old
        // limit of five (100 ms) silently threw away the oldest audio in every
        // burst, and a burst is exactly what a gateway sends when it answers.
        // Overflow drops are what punched holes in the carrier during training;
        // keep the queued samples intact during catch-up.
        const JITTER_MAX: usize = BACKLOG_PACKETS;
        // A far end that vanishes without a BYE (a dropped VPN, a crashed
        // softphone) leaves no RTP and no hangup request; the line counts as
        // dead after this long without a packet, so the call and its sidecar
        // cannot outlive it.
        const NO_MEDIA_TIMEOUT: Duration = Duration::from_secs(60);
        let answered = Instant::now();
        let mut next_tick = answered;
        let mut data_pacer = SipDataPacer::default();
        let latency_ms = self
            .state
            .settings
            .try_read()
            .map(|settings| settings.modem_latency_ms)
            .unwrap_or(DEFAULT_MODEM_LATENCY_MS);
        let prefetch = prefetch_packets(latency_ms);
        let mut jitter = crate::sip::rtp::JitterBuffer::with_prefetch(JITTER_MAX, prefetch);
        let mut starved: u64 = 0;
        let mut timing = MediaTiming::default();
        call.media.set_receive_payload(call.payload_type);
        call.media.start_playout();

        let mut service_done_at = None;
        loop {
            let tick_start = Instant::now();
            if call.control.hangup_requested() || finished.load(Ordering::Acquire)
                || serial.as_ref().is_some_and(|s| s.0.closed()) {

                break;
            }
            // A completed service must release the line. Allow its final
            // queued bytes to cross the modem before bounded teardown.
            if service.as_ref().is_some_and(|worker| worker.is_finished()) {
                let done = service_done_at.get_or_insert_with(Instant::now);
                if done.elapsed() >= Duration::from_secs(5) {
                    tracing::info!("SIP service completion grace expired");
                    break;
                }
            }
            if last_rx.elapsed() > NO_MEDIA_TIMEOUT {
                tracing::info!(
                    call_id = %call.call_id,
                    "no RTP has arrived for {} s; ending the call",
                    NO_MEDIA_TIMEOUT.as_secs()
                );

                break;
            }
            // Drain whatever arrived into the jitter queue.
            let mut dead = false;
            let recv_start = Instant::now();
            loop {
                match call.media.recv() {
                    Ok(Some(packet)) => {
                        last_rx = Instant::now();
                        if !rx_seen {
                            rx_seen = true;
                            tracing::info!(call_id = %call.call_id, "RTP audio is arriving from the far end");
                        }
                        if packet.payload_type == payload_type && !packet.payload.is_empty() {
                            if call.media.take_source_change() { jitter.reset_stream(); }
                            jitter.push(&packet);
                        }
                    }
                    Ok(None) => break,
                    Err(err) => {
                        tracing::debug!(%err, "the RTP receive failed");
                        dead = true;
                        break;
                    }
                }
            }
            timing.recv_us += recv_start.elapsed().as_micros() as u64;
            if dead {
                break;
            }

            // Keep sending from answer time. A gateway can discard the first
            // packet before its return path opens. Waiting for inbound RTP
            // after that single packet deadlocks symmetric media and ATAs
            // which wait for an answer tone. Once live, never splice synthetic
            // samples into the middle of a carrier.
            let feed = if dsp.is_native() {
    let mut samples = Vec::new();
    for _ in 0..16 {
        match jitter.pop_frame(FRAME_SAMPLES) {
            Some(frame) => samples.extend(frame),
            None => break,
        }
    }
    if !samples.is_empty() { stream_started = true; }
    Some(samples)
} else { match jitter.pop_modem_frame(FRAME_SAMPLES) {
                Some(payload) => {
                    stream_started = true;
                    Some(payload)
                }
                // Keep NAT open while the caller receives the 200 and
                // starts RTP. Avoid clipping the start of the answer tone.
                None if !stream_started && answered.elapsed() < Duration::from_millis(500) => {
                    if let Err(err) = call.media.send_samples(payload_type, &silence, false) {
                        if err.kind() != io::ErrorKind::NotConnected {
                            break;
                        }
                    }
                    None
                }
                None if !stream_started => Some(silence.clone()),
                None => {
                    starved += 1;
                    None
                }
            }};
        let mut rx_data: Vec<u8> = Vec::new();
            if let Some(samples) = feed {
                let dsp_start = Instant::now();
                let result = dsp.process_audio(&samples);
                timing.audio(dsp_start);
                let audio = match result {
                    Ok(audio) => audio,
                    Err(err) => {
                        tracing::warn!(%err, "the modem DSP stopped");
                        break;
                    }
                };
                if !audio.events.is_empty() {
                    tracing::info!(call_id = %call.call_id, events = ?audio.events, "dsp events");
                }
                // Per-block audio diagnostics: debug only. This runs 50 times
                // a second per call, so at info level it buries every other
                // line in the terminal.
                tracing::debug!(
                    call_id = %call.call_id,
                    jittered = jitter.len(),
                    rx_len = samples.len(),
                    rx_fnv = fnv64(&samples),
                    tx_fnv = fnv64(&audio.tx_samples),
                    "dsp io"
                );
                let mut frame = audio.tx_samples;
                frame.resize(FRAME_SAMPLES, silence_byte);
                match call.media.send_samples(payload_type, &frame, false) {
                    Ok(()) => {
                        if !tx_seen {
                            tx_seen = true;
                            tracing::info!(call_id = %call.call_id, "RTP audio is going out to the far end");
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::NotConnected => {
                        // No peer media address yet; keep the line going.
                    }
                    Err(_) => {
                        tracing::debug!("the RTP send failed");
                        break;
                    }
                }
                rx_data = audio.rx_data;
            }
            if !rx_data.is_empty() {
                pipe.push_from_modem(&rx_data);
            }
            crate::modem_secret::wipe(&mut rx_data);
            let mut outbound = pipe.take_for_dsp(&mut data_pacer, Instant::now());
            if !outbound.is_empty() {
                match dsp.queue_data(&outbound) {
                    Ok(accepted) => pipe.return_to_modem(&outbound[accepted..]),
                    Err(_) => {
                        tracing::debug!("the modem DSP stopped accepting data");
                        crate::modem_secret::wipe(&mut outbound);
                        break;
                    }
                }
            }

            crate::modem_secret::wipe(&mut outbound);
            // Publish negotiated transmit rates before publishing carrier.
            if let Some(status) = dsp.cached_status() {
                if status.connected && status.tx_bps > 0 {
                    pipe.tx_bps.store(status.tx_bps as u32, Ordering::Release);
                }
            }
            // The modem state and the SIP state stay separate: the call is
            // confirmed long before the modem is in data mode.
            if dsp.line_state() == ModemLineState::Connected
                && !connected.swap(true, Ordering::AcqRel)
            {
                call.media.report_arrivals("inbound", "carrier");
            let (got, late, overflow, depth) = jitter.quality();
                match dsp.cached_status() {
                    Some(status) => {
                        tracing::info!(
                        call_id = %call.call_id,
                        rx_bps = status.rx_bps,
                        tx_bps = status.tx_bps,
                        modulation = status.modulation,
                        used_v8 = status.used_v8,
                        rtp_packets = got,
            rtp_late_dropped = late,
            rtp_diagnostics = %jitter.diagnostics(),
            media_timing = %timing.diagnostics(),
                        rtp_overflow_dropped = overflow,
                        rtp_max_depth_pkts = depth,
                        rtp_starved_ticks = starved,
                        prefetch_pkts = prefetch,
                        "the modem reached data mode"
                        );
                    }
                    None => {
                        tracing::info!(call_id = %call.call_id, "the modem reached data mode (no rate snapshot)")
                    }
                }
            }
            if dsp.line_state() == ModemLineState::Hangup {
                tracing::info!(call_id = %call.call_id, "the far end cleared down");
                break;
            }

            timing.tick(tick_start, next_tick);
            pace_media(&mut next_tick, jitter.queued_samples() / FRAME_SAMPLES, jitter.prefetch());
        }

        // The modem is hung up first, so the far end sees a clean clear down.
        // shutdown() kills the sidecar whatever it answers, so the process
        // cannot outlive the call.
        call.media.report_arrivals("inbound", "teardown");
            let (got, late, overflow, depth) = jitter.quality();
        tracing::info!(
            call_id = %call.call_id,
            latency_ms,
            prefetch_pkts = prefetch,
            rtp_packets = got,
            rtp_late_dropped = late,
            rtp_diagnostics = %jitter.diagnostics(),
            media_timing = %timing.diagnostics(),
            rtp_overflow_dropped = overflow,
            rtp_max_depth_pkts = depth,
            rtp_starved_ticks = starved,
            "media quality of the inbound leg"
        );
        let _ = dsp.cleardown();
        let _ = dsp.shutdown();
        pipe.closed.store(true, Ordering::Release);
        finished.store(true, Ordering::Release);
        if let Some(service) = service { let _ = service.join(); }
        if let Err(err) = call.send_bye() { tracing::warn!(%err, "inbound SIP termination unconfirmed"); }
    }

    fn handle_bye(&self, _call_id: &str) {}
}

impl SipModemHandler {
    /// The path of the modem DSP sidecar, if one is available.
    fn dsp_program(&self) -> Option<PathBuf> {
        if !self.dsp_settings.enabled {
            return None;
        }
        let configured = self.dsp_settings.program.trim();
        if !configured.is_empty() {
            let path = PathBuf::from(configured);
            if path.is_file() {
                return Some(path);
            }
            tracing::warn!(
                program = %configured,
                "the configured modem DSP program does not exist"
            );
            return None;
        }
        match crate::modem_dsp_runtime::executable(&self.data_dir) {
            Ok(path) => Some(path),
            Err(err) => {
                tracing::warn!(%err, "the modem DSP sidecar is unavailable");
                None
            }
        }
    }

    /// Start the service that answers the caller once the modem is up.
    fn spawn_data_service(
        &self,
        number: &str,
        pipe: Arc<BytePipe>,
        connected: Arc<AtomicBool>,
        finished: Arc<AtomicBool>,
    ) -> std::thread::JoinHandle<()> {
        let state = Arc::clone(&self.state);
        let transparent_http_proxy = self.transparent_http_proxy;
        let number = number.to_string();
        std::thread::Builder::new()
            .name("retroweb-sip-modem-data".into())
            .spawn(move || {
                // Wait for the modem to reach data mode. The bytes the far
                // end already sent wait in the pipe.
                let deadline = Instant::now() + Duration::from_secs(120);
                while !connected.load(Ordering::Acquire) && Instant::now() < deadline {
                    if finished.load(Ordering::Acquire) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                if !connected.load(Ordering::Acquire) {
                    tracing::warn!(number = %number, "the modem never reached data mode");
                    return;
                }

                let mut port = DspPort {
                    pipe,
                    connected,
                };
                serve_caller(&state, &mut port, &number, transparent_http_proxy);
                tracing::info!(number = %number, "SIP data service completed");
            })
            .unwrap_or_else(|_| std::thread::spawn(|| {}))
    }

    /// Join this inbound caller to a VoIP destination without a modem in the
    /// middle. The caller's own modem modulates; RetroWeb places the outbound
    /// call and carries the audio between the two legs.
    fn handle_passthrough(
        &self,
        call: &mut SipCall,
        settings: &RuntimeSettings,
        route: &PassthroughRoute,
        number: &str,
    ) {
        tracing::info!(
            call_id = %call.call_id,
            number = %number,
            target = %route.target,
            "the inbound call is being passed through to a VoIP destination"
        );
        let context = SipDialContext {
            data_dir: self.state.data_dir.clone(),
            dsp: settings.modem_dsp.clone(),
            sip: settings.sip_server.clone(),
            lines: settings.sip_lines.clone(),
            speaker: Arc::new(crate::modem_sound::SpeakerSettings::default()),
            sound: false,
            latency_ms: settings.modem_latency_ms,
        };
        // The bridge owns the call until either side hangs up, and this is
        // already a thread per call, so it runs here rather than in a worker.
        // The caller has not been answered yet: the bridge answers it only
        // once the destination picks up, so a busy or unreachable destination
        // never leaves the caller on a silent line.
        let stop = call.control.hangup_flag();
        match run_sip_passthrough(
            call, &context, &route.target, number, Some(&route.trunk), &stop,
        ) {
            Ok(()) => {}
            Err(err) => tracing::warn!(number = %number, %err, "the SIP passthrough failed"),
        }
    }
}

/// Everything an outbound SIP call needs from the settings snapshot. Both
/// entry points — the serial Hayes modem and an inbound SIP caller dialling
/// on — hand one of these to `run_sip_dial`.
#[derive(Clone)]
pub(crate) struct SipDialContext {
    pub data_dir: PathBuf,
    pub dsp: ModemDspSettings,
    pub sip: SipServerSettings,
    pub lines: Vec<SipLineSettings>,
    /// The speaker level and mode latched from `ATL`/`ATM` for this dial.
    pub speaker: std::sync::Arc<crate::modem_sound::SpeakerSettings>,
    pub sound: bool,
    /// RTP play-out delay in milliseconds (`modem_latency_ms`): how much audio
    /// to hold back before the modem starts seeing it.
    pub latency_ms: u32,
}

/// Turn a millisecond delay into a count of 20 ms RTP packets.
///
/// The lower bound of one packet is what the code did before this existed: the
/// play-out cursor sat right behind the arrivals, so any late packet was already
/// behind the cursor and was discarded, turning network jitter into packet loss
/// and the modem's carrier into swiss cheese. The upper bound is not
/// arbitrary - gateways that detect a modem switch to a *fixed* buffer of about
/// 200 ms, and past roughly 400 ms the handshake tones arrive so late that
/// training fails outright, so a bigger number is worse, not safer.
fn prefetch_packets(latency_ms: u32) -> usize {
    ((latency_ms as usize) / 20).clamp(1, 20)
}

/// The play-out delay used when the settings cannot be read (a call that starts
/// while a settings write is in flight).
const DEFAULT_MODEM_LATENCY_MS: u32 = 80;

/// 250 packets of 20 ms: the backlog a leg may hold before frames are dropped,
/// i.e. five seconds, which is what the playout loop was always documented to do.
const BACKLOG_PACKETS: usize = 250;

/// Receive and transmit share the DSP clock. Bursting queued blocks back
/// at a peer doing the same can accelerate both senders indefinitely.
/// Keep the nominal 8 kHz media clock independent of receive queue depth.
#[derive(Default)]
struct MediaTiming {
    ticks: u64,
    work_us: u64,
    peak_work_us: u64,
    dsp_calls: u64,
    dsp_us: u64,
    peak_dsp_us: u64,
    recv_us: u64,
    serial_us: u64,
    overruns: u64,
    overrun_us: u64,
}
impl MediaTiming {
    fn audio(&mut self, start: Instant) {
        let us = start.elapsed().as_micros() as u64;
        self.dsp_calls += 1;
        self.dsp_us += us;
        self.peak_dsp_us = self.peak_dsp_us.max(us);
    }
    fn tick(&mut self, start: Instant, deadline: Instant) {
        let now = Instant::now();
        let us = now.duration_since(start).as_micros() as u64;
        self.ticks += 1;
        self.work_us += us;
        self.peak_work_us = self.peak_work_us.max(us);
        if let Some(late) = now.checked_duration_since(deadline + Duration::from_millis(20)) {
            self.overruns += 1;
            self.overrun_us += late.as_micros() as u64;
        }
    }
    fn diagnostics(&self) -> String {
        format!("timing_ticks={} timing_work_us={} timing_peak_work_us={} timing_dsp_calls={} timing_dsp_us={} timing_peak_dsp_us={} timing_recv_us={} timing_serial_us={} timing_overruns={} timing_overrun_us={}", self.ticks, self.work_us, self.peak_work_us, self.dsp_calls, self.dsp_us, self.peak_dsp_us, self.recv_us, self.serial_us, self.overruns, self.overrun_us)
    }
}

fn pace_media(deadline: &mut Instant, depth: usize, prefetch: usize) {
    static ADAPTIVE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let adaptive = *ADAPTIVE.get_or_init(|| std::env::var("RETROWEB_ADAPTIVE_PLAYOUT").as_deref() == Ok("1"));
    let excess = depth.saturating_sub(prefetch + 2).min(20) as u64;
    let micros = if adaptive { 20_000 - excess * 125 } else { 20_000 };
    *deadline += Duration::from_micros(micros);
    let now = Instant::now();
    if *deadline > now {
        std::thread::sleep(*deadline - now);
    } else {
        *deadline = now;
    }
}

/// Outbound clock recovery. The receive queue holds the requested standing
/// delay, while the actual 8 kHz source can drift against our local clock.
/// Recover that clock without dropping, inserting or resampling modem audio.
/// This deliberately does not alter the inbound answerer's pacing.
#[derive(Default)]
struct OutboundClock {
    correction_us: i64,
}

impl OutboundClock {
    fn interval(&mut self, depth: usize, target: usize, started: bool) -> Duration {
        if !started {
            return Duration::from_millis(20);
        }
        let error = (depth as i64 - target as i64).clamp(-8, 8);
        self.correction_us = (self.correction_us + error * 8).clamp(-2_500, 2_500);
        let adjustment = (self.correction_us + error * 300).clamp(-2_500, 2_500);
        Duration::from_micros((20_000 - adjustment) as u64)
    }

    fn pace(&mut self, deadline: &mut Instant, depth: usize, target: usize, started: bool) {
        *deadline += self.interval(depth, target, started);
        let now = Instant::now();
        if *deadline > now {
            std::thread::sleep(*deadline - now);
        } else {
            *deadline = now;
        }
    }
}

/// Tell the dialler the call is gone, the way a modem does.
fn write_cleared(port: &mut dyn ModemPort) {
    let _ = port.send_result(3);
}

/// The domain of a trunk: the configured realm, else the server host.
fn trunk_domain(trunk: &crate::config::SipTrunkSettings) -> String {
    let realm = trunk.realm.trim();
    if !realm.is_empty() {
        return realm.to_string();
    }
    let cleaned = trunk
        .server
        .trim()
        .trim_start_matches("sip:")
        .trim_start_matches("sips:")
        .trim_end_matches('>');
    let host = match cleaned.rsplit_once(':') {
        Some((host, port)) if port.chars().all(|c| c.is_ascii_digit()) => host,
        _ => cleaned,
    };
    host.to_string()
}

/// Resolve the destination of a VoIP dial into the request URI and the
/// client that places the call.
///
/// A number that carries its own `trunk` (provider server, account and
/// password) is dialled through that provider — each number can use
/// whichever provider is cheapest for its destination. Without one, a bare
/// number (digits only) is dialled through the first enabled SIP line. A
/// `sip:` URI or a `user@host` address is dialled directly, using the
/// trunk's or the line's credentials when configured so registered servers
/// can recognize the caller.
///
/// Both VoIP shapes use this: the modem DSP dial, and the audio passthrough
/// for a client that carries the modem itself. They differ in what crosses
/// the media path, never in how the call is placed.
pub(crate) fn originate_config(
    context: &SipDialContext,
    target: &str,
    trunk: Option<&crate::config::SipTrunkSettings>,
) -> anyhow::Result<(String, SipClientConfig)> {
    let raw = target.trim();
    let without_scheme = raw
        .strip_prefix("sip:")
        .or_else(|| raw.strip_prefix("sips:"))
        .unwrap_or(raw);
    let creds = context
        .lines
        .iter()
        .find(|line| line.enabled && !line.username.is_empty());
    if let Some(trunk) = trunk.filter(|trunk| trunk.is_set()) {
        // This number's own provider: the cheapest route to its
        // destination. The INVITE goes to the trunk's server whatever the
        // target looks like.
        let username = trunk.username.trim();
        if username.is_empty() {
            anyhow::bail!("the SIP account configured for this number has no user name");
        }
        let server = crate::sip_line::resolve_server(trunk.server.trim())?;
        let config = SipClientConfig {
            server,
            domain: trunk_domain(trunk),
            username: username.to_string(),
            from_user: None,
            password: Some(trunk.password.clone()),
            user_agent: "RetroWeb SIP Modem Gateway".to_string(),
            register_expires: 0,
            response_timeout: Duration::from_secs(60),
            rtp_port_start: context.sip.rtp_port_start,
            rtp_port_end: context.sip.rtp_port_end,
            advertise_address: creds
                .and_then(|line| line.advertise_address.parse().ok())
                .unwrap_or_else(|| SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)),
            alaw: context.dsp.alaw,
        };
        let dial_target = if without_scheme.contains('@') {
            format!("sip:{without_scheme}")
        } else {
            // call() builds sip:number@domain from the bare number.
            without_scheme.to_string()
        };
        return Ok((dial_target, config));
    }
    if let Some((user, host)) = without_scheme.rsplit_once('@') {
        // Direct call to a SIP address: user@host[:port].
        let server = crate::sip_line::resolve_server(host)?;
        let host_name = match host.rsplit_once(':') {
            Some((name, port)) if port.chars().all(|c| c.is_ascii_digit()) => name.to_string(),
            _ => host.to_string(),
        };
        let config = SipClientConfig {
            server,
            domain: host_name,
            username: creds
                .map(|line| line.username.clone())
                .unwrap_or_else(|| "retroweb".to_string()),
            from_user: None,
            password: creds.map(|line| line.password.clone()),
            user_agent: "RetroWeb SIP Modem Gateway".to_string(),
            register_expires: 0,
            response_timeout: Duration::from_secs(60),
            rtp_port_start: context.sip.rtp_port_start,
            rtp_port_end: context.sip.rtp_port_end,
            advertise_address: creds
                .and_then(|line| line.advertise_address.parse().ok())
                .unwrap_or_else(|| SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)),
            alaw: context.dsp.alaw,
        };
        return Ok((format!("sip:{user}@{host}"), config));
    }
    // A phone number: dial it through the configured SIP line.
    let Some(line) = context
        .lines
        .iter()
        .find(|line| line.enabled && !line.server.is_empty())
    else {
        anyhow::bail!(
            "no provider is configured for this number and no SIP line is available to dial through"
        );
    };
    let server = crate::sip_line::resolve_server(&line.server)?;
    let config = SipClientConfig {
        server,
        domain: crate::sip_line::line_domain(line),
        username: line.username.clone(),
        from_user: None,
        password: Some(line.password.clone()),
        user_agent: "RetroWeb SIP Modem Gateway".to_string(),
        register_expires: 0,
        response_timeout: Duration::from_secs(60),
        rtp_port_start: context.sip.rtp_port_start,
        rtp_port_end: context.sip.rtp_port_end,
        advertise_address: line
            .advertise_address
            .parse()
            .unwrap_or_else(|_| SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)),
        alaw: context.dsp.alaw,
    };
    Ok((without_scheme.to_string(), config))
}

/// Dial a phone number or SIP address over VoIP and bridge the dialler's
/// serial octets to the call through the modem DSP: a genuine dial-up call
/// out over VoIP. One path serves both entry points, so a RetroWeb can dial
/// another RetroWeb, an external BBS or an ISP over its SIP line, and every
/// call passes through the same modem stack in both directions.
///
/// A number that carries its own `trunk` (provider server, account and
/// password) is dialled through that provider — each number can use
/// whichever provider is cheapest for its destination. Without one, a bare
/// number (digits only) is dialled through the first enabled SIP line. A
/// `sip:` URI or a `user@host` address is dialled directly, using the
/// trunk's or the line's credentials when configured so registered servers
/// can recognize the caller.
pub(crate) fn run_sip_route(
    port: &mut dyn ModemPort, context: &SipDialContext, target: &str,
    number: &str, trunk: Option<&crate::config::SipTrunkSettings>,
    mode: &str, stop: &AtomicBool,
) -> anyhow::Result<()> {
    match trunk.and_then(|t| t.multilink_count) {
        None | Some(1) => run_sip_dial(port, context, target, number, trunk, mode, stop),
        Some(count @ 2..=8) => crate::modem_multilink::dial(port, context, target, number, trunk, mode, count, stop),
        _ => { write_cleared(port); anyhow::bail!("invalid multilink link count") }
    }
}

pub(crate) fn run_sip_dial(
    port: &mut dyn ModemPort,
    context: &SipDialContext,
    target: &str,
    number: &str,
    trunk: Option<&crate::config::SipTrunkSettings>,
    modem_mode: &str,
    stop: &AtomicBool,
) -> anyhow::Result<()> {
    // Without the DSP there are no tones to dial with.
    if !context.dsp.enabled {
        write_cleared(port);
        anyhow::bail!("the modem DSP is disabled in the settings");
    }
    let configured = context.dsp.program.trim();
    let program = if !configured.is_empty() {
        let path = PathBuf::from(configured);
        if path.is_file() {
            Some(path)
        } else {
            tracing::warn!(
                program = %configured,
                "the configured modem DSP program does not exist"
            );
            None
        }
    } else {
        None
    };
    let Some(program) =
        program.or_else(|| crate::modem_dsp_runtime::executable(&context.data_dir).ok())
    else {
        write_cleared(port);
        anyhow::bail!("the modem DSP is not installed; build it with build-ape.sh");
    };

    let (dial_target, config) = match originate_config(context, target, trunk) {
        Ok(route) => route,
        Err(err) => {
            write_cleared(port);
            return Err(err);
        }
    };

    let mut client = SipClient::new(config)?;
    // The modem speaker plays the real line — the far end's tones and the
    // training sequence, not the canned recording — and mutes at CONNECT
    // like a real modem.
    let mut monitor = if context.sound && context.speaker.audible(false) && context.speaker.gain() > 0.0 {
        crate::modem_sound::LineMonitor::start(context.speaker.gain())
    } else {
        None
    };
    // A modem lifting the handset does not beep the destination "2": it dials a
    // phone number. Play the DTMF the destination would plausibly have made, on
    // the speakers only - never into the RTP, where a real answering machine
    // would hear it - while the network sets the call up.
    let dialpad = monitor.as_ref().map(|_| {
        // Which digits get played follows the dial: the dialled string if it is
        // a phone number, else the destination the phone book entry resolved
        // to, else a synthetic number for a route that reaches no phone at all.
        // The number itself is not logged - these logs get pasted around, and a
        // destination line is somebody's property.
        let digits = crate::modem_sound::dialpad_digits(number, Some(target));
        tracing::info!(
            digits_source = crate::modem_sound::dialpad_digits_source(number, Some(target)),
            digits = digits.len(),
            "the dialpad is dialling the destination as a phone number"
        );
        crate::modem_sound::Dialpad::with_digits(digits)
    });
    if let (Some(mut pad), Some(speaker)) = (dialpad, monitor.as_mut()) {
        if context.speaker.dialpad_audible() {
            while pad.playing() {
                if stop.load(Ordering::Acquire) {
                    write_cleared(port);
                    return Ok(());
                }
                if let Some(tone) = pad.due(Instant::now()) {
                    speaker.play_pcm(&tone);
                    std::thread::sleep(Duration::from_millis(20));
                } else {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
    }
    if stop.load(Ordering::Acquire) {
        write_cleared(port);
        return Ok(());
    }
    let mut ring = crate::modem_sound::Ringback::default();
    let mut next_ring = Instant::now();
    let mut early_seen = false;
    let audible = monitor.is_some() && context.speaker.audible(false) && context.speaker.gain() > 0.0;
    let mut progress = |packet: Option<&crate::sip::rtp::RtpPacket>| {
        if let Some(speaker) = monitor.as_mut() {
            speaker.set_gain(context.speaker.gain());
            if !context.speaker.audible(false) { return; }
            if let Some(packet) = packet.filter(|p| early_seen || crate::modem_sound::early_audio_audible(&p.payload, p.payload_type == 8)) {
                early_seen = true;
                speaker.push(&packet.payload, &[], packet.payload_type == 8);
            } else if !early_seen && Instant::now() >= next_ring {
                speaker.play_pcm(&ring.next_block());
                next_ring = (next_ring + Duration::from_millis(20)).max(Instant::now());
            }
        }
    };
    let mut call = match client.call_with_progress(&dial_target, stop, if audible { Some(&mut progress) } else { None }) {
        Ok(call) => call,
        Err(err) => {
            write_cleared(port);
            return Err(err.into());
        }
    };
    tracing::info!(
        number,
        target = %dial_target,
        call_id = %call.call_id,
        media = ?call.media.advertised(),
        "the SIP dial is up"
    );

    // Codec: follow the law the peer answered (call.payload_type comes from
    // the SDP answer). The DSP and the wire must agree with it.
    let alaw = leg_is_alaw(call.payload_type, "originate");
    let mut dsp_config = dsp_config(&context.dsp, program, ModemRole::Originate);
    dsp_config.alaw = alaw;
    // A number may cap the modulations it offers, because 56k is a claim about
    // the path rather than a speed: through a hop that re-compands the audio the
    // 56k modes cannot train at all, and offering them costs the handshake the
    // time the fallback needs. Unknown names keep the configured set and say so.
    if let Some(plan) = crate::modem_dsp::modulations::plan_for_mode(modem_mode) {
        dsp_config.modulations =
            crate::modem_dsp::modulations::sanitize(plan.modulations, ModemRole::Originate);
        dsp_config.max_down_bps = plan.max_down_bps;
        dsp_config.max_up_bps = plan.max_up_bps;
        tracing::info!(
            number = %number,
            mode = %modem_mode,
            modulations = dsp_config.modulations,
            max_down_bps = plan.max_down_bps,
            max_up_bps = plan.max_up_bps,
            "this number caps the modem modes it offers"
        );
    } else if !crate::modem_dsp::modulations::is_known_mode(modem_mode) {
        tracing::warn!(
            number = %number,
            mode = %modem_mode,
            "this number names an unknown modem mode, dialling with the configured modulations"
        );
    }
    apply_outbound_pcm_gain(&mut dsp_config, &context.dsp);
    tracing::info!(number, receive_gain_permille = dsp_config.rx_gain_permille,
        "the outbound modem receive gain");
    let mut dsp = match SipModem::spawn(dsp_config,modem_mode) {
        Ok(dsp) => dsp,
        Err(err) => {
            if let Err(err) = client.hangup(&call) { tracing::warn!(%err, "outbound SIP termination unconfirmed"); }
            write_cleared(port);
            return Err(err.into());
        }
    };

    // Media over VoIP runs on the same fixed 20 ms playout clock with a
    // small jitter queue and continuous transmit as the answering side:
    // whatever the network does, the tones cross the line in real time.
    // Frames are dropped just past five seconds of backlog, never before.
    const JITTER_MAX: usize = BACKLOG_PACKETS;
    // A far end that vanishes without a BYE leaves no RTP at all; the call
    // counts as dead after this long without a packet so the dial and its
    // sidecar cannot outlive it.
    const NO_MEDIA_TIMEOUT: Duration = Duration::from_secs(60);
    // How long to hold the engine's silence prime when no inbound packet
    // ever arrives: long enough for a slow provider to open the path, short
    // enough that a genuinely dead one still gets a real NO CARRIER.
    // Observed on live ITSP traffic: the far end's first RTP packet lands
    // 0.04 s after the answer on a clean call and 4 s+ when the carrier is
    // busy, so the grace has to clear that range to be an anchor at all.
    // Still far inside the 60 s no-media watchdog, so a dead path reports
    // NO CARRIER rather than hanging.
    const PICKUP_GRACE: Duration = Duration::from_secs(5);
    // G.711 silence: 0xFF for mu-law, 0xD5 for A-law. Zero is a loud step,
    // not silence, and upsets the modem's gain control.
    let silence_byte = if alaw { 0xD5 } else { 0xFF };
    let silence = vec![silence_byte; FRAME_SAMPLES];
    let prefetch = prefetch_packets(context.latency_ms);
    let mut jitter = crate::sip::rtp::JitterBuffer::with_prefetch(JITTER_MAX, prefetch);
    let mut starved: u64 = 0;
        let mut timing = MediaTiming::default();
    call.media.set_receive_payload(call.payload_type);
        call.media.start_playout();
    let mut last_rx = Instant::now();
    let mut connected = false;
    let mut hangup = false;
    let mut rx_seen = false;
    let mut stream_started = false;
    let mut input = [0u8; 1024];
    let mut pending_start = 0usize;
    let mut pending_end = 0usize;
    let mut tick = Instant::now();
    let mut outbound_clock = OutboundClock::default();
    // When the media loop began, i.e. when this side answered: the pickup
    // grace is measured from here so the engine clock starts on real audio.
    let media_open = Instant::now();

    let mut remote_ended = false;
    while !stop.load(Ordering::Acquire) && !hangup {
        let tick_start = Instant::now();
        // The peer can clear the call down at any time.
        if client.poll_hangup(&call) {
            remote_ended = true;
            tracing::info!(number, "the peer cleared the SIP dial down");
            break;
        }
        if last_rx.elapsed() > NO_MEDIA_TIMEOUT {
            tracing::info!(
                number,
                "no RTP has arrived for {} s; ending the dialled call",
                NO_MEDIA_TIMEOUT.as_secs()
            );
            break;
        }

        // Everything the dialler sends goes into the modem DSP …
        let serial_start = Instant::now();
        for _ in 0..4 {
            if pending_start < pending_end {
                match dsp.queue_data(&input[pending_start..pending_end]) {
                    Ok(accepted) => {
                        crate::modem_secret::wipe(&mut input[pending_start..pending_start+accepted]);
                        pending_start += accepted;
                    },
                    Err(_) => {
                        tracing::debug!(number, "the modem DSP stopped accepting data");
                        hangup = true;
                        break;
                    }
                }
                if pending_start < pending_end {
                    break;
                }
            }
            match port.read(&mut input) {
                Ok(0) => {
                    // The dialler's side is gone.
                    hangup = true;
                    break;
                }
                Ok(count) => {
                    pending_start = 0;
                    pending_end = count;
                }
                Err(err)
                    if matches!(
                        err.kind(),
                        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                    ) =>
                {
                    break
                }
                Err(err) => {
                    tracing::debug!(%err, number, "the dialler's serial input ended");
                    hangup = true;
                    break;
                }
            }
        }
        if hangup {
            break;
        }

        timing.serial_us += serial_start.elapsed().as_micros() as u64;
        // … and the line audio crosses the call, jittered and continuous.
        let recv_start = Instant::now();
        loop {
            match call.media.recv() {
                Ok(Some(packet)) => {
                    last_rx = Instant::now();
                    if !rx_seen {
                        rx_seen = true;
                        tracing::info!(number, "RTP audio is arriving from the far end");
                    }
                    if packet.payload_type == call.payload_type && !packet.payload.is_empty() {
                        if call.media.take_source_change() { jitter.reset_stream(); }
                            jitter.push(&packet);
                    }
                }
                Ok(None) => break,
                Err(err) => {
                    tracing::debug!(%err, "the RTP receive failed while dialling out");
                    hangup = true;
                    break;
                }
            }
        }
        if hangup {
            break;
        }

        timing.recv_us += recv_start.elapsed().as_micros() as u64;
        // Feed the DSP only real line audio: free-run on silence until the
        // far end's stream starts, then SKIP ticks with nothing new rather
        // than inventing a silence block. An inserted block shifts the
        // sample stream and derails the one-shot handshake; a skipped tick
        // just lets this side self-clock with the far end's arrival rate.
        //
        // The silence prime waits for actual media pickup. The engine's
        // clocks are tick counters, so priming it at our own 200 OK would
        // spend the origination tone window (and the far end's whole
        // answer-tone budget) on a carrier path that is not carrying audio
        // yet: a crowded or slow provider would then look exactly like a
        // modem that never answered. Start on the first inbound packet, or
        // after a short grace so a one-way path cannot hang the dial.
        // Play-out gate, as on the inbound leg: fill the standing delay before
        // the modem sees anything, so jitter is absorbed rather than turned into
        // lost packets. The pickup grace still bounds the wait.
        let feed = if dsp.is_native() {
    let mut samples = Vec::new();
    for _ in 0..16 {
        match jitter.pop_frame(FRAME_SAMPLES) {
            Some(frame) => samples.extend(frame),
            None => break,
        }
    }
    if !samples.is_empty() { stream_started = true; }
    Some(samples)
} else { match jitter.pop_modem_frame(FRAME_SAMPLES) {
            Some(payload) => {
                if !stream_started {
                    tracing::info!(
                        number,
                        pickup_ms = media_open.elapsed().as_millis() as u64,
                        "the modem engine starts at media pickup"
                    );
                }
                stream_started = true;
                Some(payload)
            }
            None if !stream_started && media_open.elapsed() > PICKUP_GRACE => {
                Some(silence.clone())
            }
            None => {
                if stream_started {
                    starved += 1;
                }
                None
            }
        }};
        let mut rx_data: Vec<u8> = Vec::new();
        if let Some(samples) = feed {
            let dsp_start = Instant::now();
                let result = dsp.process_audio(&samples);
                timing.audio(dsp_start);
                let audio = match result {
                Ok(audio) => audio,
                Err(err) => {
                    tracing::warn!(%err, "the modem DSP stopped");
                    break;
                }
            };

            // The modem speaker: this engine's own transmitted audio, mixed
            // with what the far end sent, at the gain the host commanded with
            // ATL. A real modem plays both sides, so the handshake is audible
            // even before the answering side emits anything.
            if let Some(monitor) = monitor.as_mut() {
                monitor.set_gain(context.speaker.gain());
                if context.speaker.audible(connected) {
                    monitor.push(&samples, &audio.tx_samples, alaw);
                }
            }
            if !audio.events.is_empty() {
                tracing::info!(number, events = ?audio.events, "dsp events");
            }
            // Per-block audio diagnostics: debug only (50 blocks a second).
            tracing::debug!(
                number,
                jittered = jitter.len(),
                rx_len = samples.len(),
                rx_fnv = fnv64(&samples),
                tx_fnv = fnv64(&audio.tx_samples),
                "dsp io"
            );
            // Transmit every block, padded with line silence: gaps break
            // modem training and idle NAT bindings.
            let mut frame = audio.tx_samples;
            frame.resize(FRAME_SAMPLES, silence_byte);
            if let Err(err) = call.media.send_samples(call.payload_type, &frame, false) {
                if err.kind() != std::io::ErrorKind::NotConnected {
                    tracing::debug!(number, "the RTP send failed while dialling out");
                    break;
                }
                // No peer media address yet; keep the line going.
            }
            rx_data = audio.rx_data;
        } else if !stream_started {
            // Still awaiting pickup, so the engine got no block this tick -
            // but keep transmitting line silence regardless. The carrier
            // only opens the return path once it sees our RTP (idle NAT
            // bindings), so withholding TX here would mean waiting for
            // media that our own silence is what triggers.
            let frame = silence.clone();
            if let Err(err) = call.media.send_samples(call.payload_type, &frame, false) {
                if err.kind() != std::io::ErrorKind::NotConnected {
                    tracing::debug!(
                        number,
                        "the RTP silence send failed while awaiting pickup"
                    );
                    break;
                }
            }
        }
        // The modem state and the call state stay separate: the call is up
        // long before the modem reaches data mode, and the dialler only
        // learns the call is usable when the modem says CONNECT.
        if !dsp.is_native() && dsp.line_state() == ModemLineState::Connected {
            let rate = dsp.cached_status()
                .filter(|s| s.connected && s.rx_bps > 0)
                .map(|s| s.rx_bps as u32);
            port.set_line_rate(rate);
        }
        if dsp.line_state() == ModemLineState::Connected && !connected {
            connected = true;
            // Speaker off at carrier, like a real modem.
            // ATM1 (and no command) closes the speaker at carrier;
            // ATM2 leaves it open for the whole call.
            if !context.speaker.audible(true) {
                monitor = None;
            }
            let reply = port.connect_reply();
            let _ = port.write_all(reply.as_bytes()).and_then(|()| port.flush());
            // The number an operator actually wants: what the link trained at,
            // whether V.8 was used, and what the network cost us getting there.
            // Logged here rather than only at teardown, because a call that is
            // still up when the process exits never reaches teardown.
            call.media.report_arrivals("outbound", "carrier");
            let (got, late, overflow, depth) = jitter.quality();
            // STATUS is optional diagnostics, not part of carrier setup.
            // A standalone pipe round trip can stall the entire RTP clock
            // during the far modem's V.42/LAPM negotiation (notably on APE
            // Windows). Use only the snapshot already returned with audio.
            match dsp.cached_status() {
                Some(status) => tracing::info!(
                    number,
                    rx_bps = status.rx_bps,
                    tx_bps = status.tx_bps,
                    modulation = status.modulation,
                    used_v8 = status.used_v8,
                    rtp_packets = got,
            rtp_late_dropped = late,
            rtp_diagnostics = %jitter.diagnostics(),
            media_timing = %timing.diagnostics(),
                    rtp_overflow_dropped = overflow,
                    rtp_max_depth_pkts = depth,
                    rtp_starved_ticks = starved,
                    prefetch_pkts = prefetch,
                    "the dialled call reached data mode"
                ),
                None => {
                    tracing::info!(number, "the dialled call reached data mode (sidecar did not include rate snapshot)")
                }
            }
        }
        if !rx_data.is_empty() {
            if let Err(err) = port
                .write_all(&rx_data)
                .and_then(|()| port.flush())
            {
                tracing::debug!(%err, "writing the dialled call's data failed");
                break;
            }
        }

        crate::modem_secret::wipe(&mut rx_data);
        if dsp.line_state() == ModemLineState::Hangup {
            tracing::info!(number, "the dialled call cleared down");
            break;
        }

        timing.tick(tick_start, tick);
        if dsp.is_native() {
            // Native discovery/data uses its own framing and drains multiple
            // received frames per tick; retain its existing pacing.
            pace_media(&mut tick, jitter.queued_samples() / FRAME_SAMPLES, jitter.prefetch());
        } else {
            outbound_clock.pace(
                &mut tick,
                jitter.queued_samples() / FRAME_SAMPLES,
                jitter.prefetch(),
                stream_started,
            );
        }
    }

    crate::modem_secret::wipe(&mut input);
    call.media.report_arrivals("outbound", "teardown");
            let (got, late, overflow, depth) = jitter.quality();
    tracing::info!(
        number,
        prefetch_pkts = prefetch,
        rtp_packets = got,
        rtp_late_dropped = late,
        rtp_diagnostics = %jitter.diagnostics(),
            media_timing = %timing.diagnostics(),
        rtp_overflow_dropped = overflow,
        rtp_max_depth_pkts = depth,
        rtp_starved_ticks = starved,
        "media quality of the dialled leg"
    );
    let _ = dsp.cleardown();
    let _ = dsp.shutdown();
    if remote_ended {
        if let Err(err) = client.retain_bye_responder(&call) { tracing::warn!(%err, "could not retain SIP BYE responder"); }
        tracing::info!("outbound SIP termination confirmed by remote BYE");
    } else if let Err(err) = client.hangup(&call) { tracing::warn!(%err, "outbound SIP termination unconfirmed"); }
    write_cleared(port);
    tracing::info!(number, "the SIP dial finished");
    Ok(())
}

/// How long a passthrough leg may go without a single RTP packet before it
/// is taken as dead.
///
/// A modem that has nothing to say can go quiet for a while, so this is
/// deliberately much longer than any plausible pause in a real call, and
/// well inside the interval at which a SIP session expires without a
/// re-INVITE. It exists only so that a far end which vanished without a BYE
/// — a dropped VPN, a crashed softphone, a provider that gave up mid-call —
/// cannot leave the call, and the inbound leg parked behind it, alive
/// forever.
///
/// It is counted from the later of the two legs, not per leg. A modem that
/// has trained and is sitting idle genuinely transmits nothing, so a leg
/// with no inbound traffic is not by itself evidence the call has died; if
/// the other leg is still carrying packets the bridge is plainly working,
/// and tearing it down would drop a live call. Only when *both* directions
/// have gone silent does the call count as lost.
const PASSTHROUGH_MEDIA_TIMEOUT: Duration = Duration::from_secs(120);

/// Bridge two SIP dialogs by copying RTP payloads between them: a plain
/// call passthrough, with no modem emulation anywhere in the path.
///
/// This is the other half of RetroWeb's VoIP support. The modem DSP dial
/// ([`run_sip_dial`]) puts a RetroWeb modem on the outbound leg, so the
/// caller needs nothing but a phone number. Here the caller *is* the modem:
/// an external phone or modem dials one of RetroWeb's numbers, RetroWeb
/// places the outbound VoIP call, and the two legs are joined at the audio.
/// The client does the modulation on its side and RetroWeb carries the
/// samples, which is what makes a real modem, an adapter or a softphone on
/// the caller's side reach a number in the phone book.
///
/// The copy is deliberately dumb. Payload bytes cross unchanged, so the
/// codec the caller offered is the codec the destination hears, and RetroWeb
/// never transcodes, resamples, paces or fills. The one thing it does add is
/// a bare RTP header on an inbound packet that arrived without one, because
/// a caller whose audio reaches a modem has to be clocked: without a
/// sequence number the far end's jitter buffer discards everything.
///
/// Returns as soon as either leg clears down, and ends both.
pub(crate) fn run_sip_passthrough(
    inbound: &mut SipCall,
    context: &SipDialContext,
    target: &str,
    number: &str,
    trunk: Option<&crate::config::SipTrunkSettings>,
    stop: &AtomicBool,
) -> anyhow::Result<()> {
    let (dial_target, config) = originate_config(context, target, trunk)?;
    let mut client = SipClient::new(config)?;
    // No dialpad and no ringback: nothing here is audible to anybody on the
    // RetroWeb host, and the caller's own progress tones come from its side
    // of the audio path.
    let mut outbound = match client.call_with_progress(&dial_target, stop, None) {
        Ok(call) => call,
        Err(err) => {
            tracing::warn!(
                number,
                target = %dial_target,
                %err,
                "the passthrough destination could not be reached"
            );
            let _ = inbound.respond(480);
            return Err(err.into());
        }
    };
    tracing::info!(
        number,
        target = %dial_target,
        call_id = %outbound.call_id,
        inbound_call_id = %inbound.call_id,
        media = ?outbound.media.advertised(),
        "the passthrough leg is up"
    );
    // The caller has been ringing while the destination was being dialled;
    // it now hears the destination's own ringback or answer tone, so answer
    // with the media this side negotiated rather than a synthesized tone.
    if inbound.answer().is_err() {
        let _ = client.hangup(&outbound);
        anyhow::bail!("the passthrough caller went away while the destination was dialling");
    }

    // Each leg answers in the law its own SDP negotiated. Payloads are
    // forwarded with the type the receiving leg used, so a mu-law caller
    // reaching an A-law destination is the two endpoints' problem to solve,
    // exactly as it would be between two proxies — and RetroWeb stays out of
    // the audio, which is the whole point of a passthrough.
    let inbound_pt = inbound.payload_type;
    let outbound_pt = outbound.payload_type;
    inbound.media.set_receive_payload(inbound_pt);
    outbound.media.set_receive_payload(outbound_pt);
    let mut last_inbound_rx = Instant::now();
    let mut last_outbound_rx = Instant::now();
    let mut forward_in = 0u64;
    let mut forward_out = 0u64;
    let mut rebuilt_headers = 0u64;
    // Sequence number, timestamp and synchronisation source for a packet
    // that arrives without a usable RTP header, and for the keepalive that
    // follows one.
    let mut relay_ssrc: u32 = 0;
    let mut relay_seq: u16 = 0;
    let mut relay_clock: u32 = 0;
    let mut reported_in = false;
    let mut reported_out = false;
    // The nominal media clock, so a forwarded packet's timestamp advances in
    // step with real time. The far end is a modem: it recovers a bit stream
    // from the spacing of the packets, so timestamps that jump about because
    // the scheduler hiccupped are worse than a slightly late packet.
    let media_clock = Duration::from_millis(20);
    let mut next_tick = Instant::now();
    let bridge_opened = Instant::now();
    // Whether the caller has been heard from at all. Until it has, the
    // keepalive below keeps the destination's return path open.
    let mut caller_is_talking = false;

    let outcome = loop {
        if stop.load(Ordering::Acquire) {
            break "RetroWeb is shutting down";
        }
        // Either side can clear the call down: the caller hangs up, or the
        // destination does. Both end the bridge.
        if inbound.control.hangup_requested() {
            break "the passthrough caller cleared the call down";
        }
        if client.poll_hangup(&outbound) {
            break "the passthrough destination cleared the call down";
        }
        if last_inbound_rx.elapsed() > PASSTHROUGH_MEDIA_TIMEOUT
            && last_outbound_rx.elapsed() > PASSTHROUGH_MEDIA_TIMEOUT
        {
            break "no RTP has arrived on either passthrough leg";
        }

        // Caller → destination.
        let mut bridge_down = None;
        loop {
            match inbound.media.recv() {
                Ok(Some(packet)) => {
                    last_inbound_rx = Instant::now();
                    if !reported_in {
                        reported_in = true;
                        tracing::info!(
                            call_id = %inbound.call_id,
                            "RTP audio is arriving from the passthrough caller"
                        );
                    }
                    if packet.payload.is_empty() {
                        continue;
                    }
                    let sent = if packet.version == 2 && packet.payload_type == inbound_pt {
                        // A well-formed packet crosses unchanged, header and
                        // all: the caller's own clock is the best clock
                        // available, and RetroWeb has no business rewriting
                        // the stream it is only carrying.
                        caller_is_talking = true;
                        outbound.media.send_raw(&packet.to_bytes())
                    } else {
                        // A packet with no header this side can honour: give
                        // the destination a real RTP stream of its own, on
                        // the bridge clock, rather than forwarding something
                        // its jitter buffer would throw away.
                        rebuilt_headers += 1;
                        relay_seq = relay_seq.wrapping_add(1);
                        outbound.media.send_raw(&crate::sip::rtp::build_g711(
                            outbound_pt,
                            relay_seq,
                            relay_clock,
                            relay_ssrc_of(&mut relay_ssrc),
                            packet.marker,
                            &packet.payload,
                        ))
                    };
                    match sent {
                        Ok(()) => forward_in += 1,
                        // No peer media address yet: the destination has not
                        // opened its path. Keep the bridge up and try again.
                        Err(err) if err.kind() == io::ErrorKind::NotConnected => {}
                        Err(err) => {
                            tracing::debug!(%err, "the passthrough send to the destination failed");
                            bridge_down = Some("the RTP send to the passthrough destination failed");
                            break;
                        }
                    }
                }
                Ok(None) => break,
                Err(err) => {
                    tracing::debug!(%err, "the passthrough caller's RTP receive failed");
                    bridge_down = Some("the passthrough caller's RTP receive failed");
                    break;
                }
            }
        }
        if let Some(reason) = bridge_down {
            break reason;
        }

        // Destination → caller.
        loop {
            match outbound.media.recv() {
                Ok(Some(packet)) => {
                    last_outbound_rx = Instant::now();
                    if !reported_out {
                        reported_out = true;
                        tracing::info!(
                            call_id = %outbound.call_id,
                            "RTP audio is arriving from the passthrough destination"
                        );
                    }
                    if packet.payload.is_empty() {
                        continue;
                    }
                    match inbound.media.send_raw(&packet.to_bytes()) {
                        Ok(()) => forward_out += 1,
                        Err(err) if err.kind() == io::ErrorKind::NotConnected => {}
                        Err(err) => {
                            tracing::debug!(%err, "the passthrough send to the caller failed");
                            bridge_down = Some("the RTP send to the passthrough caller failed");
                            break;
                        }
                    }
                }
                Ok(None) => break,
                Err(err) => {
                    tracing::debug!(%err, "the passthrough destination's RTP receive failed");
                    bridge_down = Some("the passthrough destination's RTP receive failed");
                    break;
                }
            }
        }
        if let Some(reason) = bridge_down {
            break reason;
        }

        // Advance the bridge clock by one nominal frame's worth of samples,
        // whether or not anything was forwarded.
        relay_clock = relay_clock.wrapping_add(
            (media_clock.as_micros() as u64 * 8 / 1000) as u32
        );
        // A modem needs a carrier, and a NAT binding needs traffic. Once the
        // caller has been heard from, its own packets do both, and RetroWeb
        // stays out of the audio entirely. Until then — and for as long as
        // the caller is the silent party — send one frame of line silence so
        // the destination's path opens and its modem sees an open line.
        // Silence, not nothing: G.711 silence is 0xFF (mu-law) or 0xD5
        // (A-law); a zero byte is full-scale and reads as a loud click.
        if !caller_is_talking && bridge_opened.elapsed() < PASSTHROUGH_KEEPALIVE {
            let frame = if leg_is_alaw(outbound_pt, "passthrough") {
                &PASSTHROUGH_SILENCE_ALAW[..]
            } else {
                &PASSTHROUGH_SILENCE_MULAW[..]
            };
            relay_seq = relay_seq.wrapping_add(1);
            if let Err(err) = outbound.media.send_raw(&crate::sip::rtp::build_g711(
                outbound_pt,
                relay_seq,
                relay_clock,
                relay_ssrc_of(&mut relay_ssrc),
                false,
                frame,
            )) {
                if err.kind() != io::ErrorKind::NotConnected {
                    tracing::debug!(%err, "the passthrough keepalive send failed");
                    break "the RTP keepalive send to the passthrough destination failed";
                }
            }
        }

        // Run the bridge on the media clock. Receiving both legs every 20 ms
        // bounds the queue without busy-spinning, and keeps the timestamp
        // above honest.
        next_tick += media_clock;
        let now = Instant::now();
        if next_tick > now {
            crate::modem_runtime::modem_pause(next_tick - now);
        } else {
            // The loop fell behind. Resynchronise instead of bursting the
            // catch-up frames at the destination, which would hand its jitter
            // buffer a spike and its modem a rate it cannot follow.
            next_tick = now;
        }
    };

    tracing::info!(
        number,
        target = %dial_target,
        to_destination = forward_in,
        to_caller = forward_out,
        rebuilt_headers,
        %outcome,
        "the SIP passthrough finished"
    );
    // End the outbound dialog first: it is the one RetroWeb originated, and
    // leaving it up would keep the destination's channel open and billed.
    if !client.poll_hangup(&outbound) {
        if let Err(err) = client.hangup(&outbound) {
            tracing::warn!(%err, "outbound passthrough termination unconfirmed");
        }
    }
    if !remote_cleared(&inbound.control) {
        if let Err(err) = inbound.send_bye() {
            tracing::warn!(%err, "inbound passthrough termination unconfirmed");
        }
    }
    Ok(())
}

/// How long after the bridge opens RetroWeb keeps sending line silence on an
/// otherwise silent outbound leg.
///
/// Two reasons, both time-bounded. A destination's NAT binding needs traffic
/// arriving before it will let traffic out, and a modem at the destination
/// needs to hear an open line rather than digital silence before it will
/// accept a carrier. Once the caller has started sending, its own packets do
/// both and RetroWeb stops adding anything at all — a bridge that keeps
/// injecting frames into a live modem conversation is a bridge that is no
/// longer transparent.
const PASSTHROUGH_KEEPALIVE: Duration = Duration::from_secs(10);

/// One 20 ms frame of G.711 line silence, mu-law and A-law.
const PASSTHROUGH_SILENCE_MULAW: [u8; FRAME_SAMPLES] = [0xFF; FRAME_SAMPLES];
const PASSTHROUGH_SILENCE_ALAW: [u8; FRAME_SAMPLES] = [0xD5; FRAME_SAMPLES];

/// The synchronisation source of a stream RetroWeb has to build itself,
/// chosen once per bridge. A constant is fine — it only has to be distinct
/// from the endpoints' own sources, which it is by construction, since this
/// one never appears on a leg RetroWeb did not originate.
fn relay_ssrc_of(source: &mut u32) -> u32 {
    if *source == 0 {
        *source = crate::sip::media::generate_ssrc();
    }
    *source
}


/// Cheap content digest for the audio-block diagnostics: full-stream
/// identity without logging 160 bytes per block.
fn fnv64(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Build the modem DSP configuration for a call.
fn dsp_config(
    settings: &ModemDspSettings,
    program: PathBuf,
    role: ModemRole,
) -> ModemDspConfig {
    ModemDspConfig {
        program,
        role,
        alaw: settings.alaw,
        tx_level: settings.tx_level,
        max_down_bps: settings.max_down_bps,
        max_up_bps: settings.max_up_bps,
        modulations: settings.modulations,
        rx_gain_permille: settings.rx_gain_permille,
    }
}

/// Keep conventional and answering gain independent. PCM gain defaults
/// to unity but can be tuned for a particular digital path.
fn apply_outbound_pcm_gain(config: &mut ModemDspConfig, settings: &ModemDspSettings) {
    use crate::modem_dsp::modulations::{V90, V92};
    if config.role == ModemRole::Originate && config.modulations & (V90 | V92) != 0 {
        config.rx_gain_permille = settings.pcm_rx_gain_permille.clamp(100, 4_000);
    }
}

fn raw_ppp_route(settings: &crate::config::RuntimeSettings, number: &str) -> bool {
    matches!(settings.dial_plan.resolve(number), Some(DialKind::Ppp(profile)) if profile.direct_network)
        && crate::modem_runtime::find_program_route(&settings.modem_custom_dials, number).is_none()
}

/// A phone-book entry that passes a call straight through to a VoIP
/// destination: the destination address, and the provider to dial it
/// through.
pub(crate) struct PassthroughRoute {
    pub target: String,
    pub trunk: crate::config::SipTrunkSettings,
}


/// The VoIP destination a SIP caller is passed through to, from either
/// route table.
///
/// This is the same phone-book entry RetroWeb already dials out over VoIP —
/// `route_type = "sip"` in the phone numbers list, or `action = "sip"` in the
/// dial plan. What decides *how* the destination is reached is where the call
/// came from, not anything written on the number:
///
/// * a call arriving on a **serial port** is answered by the modem DSP, which
///   dials the destination and re-modulates, exactly as it always has;
/// * a call arriving over **SIP** is passed through: RetroWeb dials the same
///   destination and joins the two legs at the audio, leaving the caller's
///   own modem to do the modulation.
///
/// Deliberately there is no per-number switch for this. Passthrough forwards
/// RTP payloads without transcoding, so if one number could serve both
/// shapes, whether the call worked would depend on which codec each side
/// happened to negotiate. Selecting on the transport keeps that impossible.
///
/// A serial destination is never a passthrough target: a serial port is a
/// local device, and the caller already reached it directly.
pub(crate) fn passthrough_route(
    settings: &crate::config::RuntimeSettings,
    number: &str,
) -> Option<PassthroughRoute> {
    // The dial-plan table wins, exactly as it does for every other number.
    if let Some(route) = settings.dial_plan.explicit_route(number) {
        return (route.action == crate::dial_plan::DialAction::Sip
            && !route.target.trim().is_empty())
        .then(|| PassthroughRoute {
            target: route.target.clone(),
            trunk: route.sip_trunk.clone(),
        });
    }
    settings
        .modem_custom_dials
        .iter()
        .find(|route| route.dial_number.trim() == number.trim() && route.route_type == "sip")
        .filter(|route| !route.command.trim().is_empty())
        .map(|route| PassthroughRoute {
            target: route.command.clone(),
            trunk: route.sip_trunk.clone(),
        })
}

/// Serve a caller that is on the line, using the services RetroWeb already
/// has.
///
/// The dialled number is resolved exactly the way the serial modem resolves
/// it: an explicit dial-plan route wins, then the phone-book routes, then
/// the built-in table. A SIP caller and a serial caller reach the same
/// services for the same number.
fn serve_caller(
    state: &Arc<AppState>,
    port: &mut DspPort,
    number: &str,
    transparent_http_proxy: SocketAddrV4,
) {
    let settings = match state.settings.try_read() {
        Ok(settings) => settings.clone(),
        Err(_) => return,
    };
    let mail_proxy = state
        .mail_store
        .active_ports
        .try_read()
        .ok()
        .map(|ports| serial_nat::tcp::MailProxyPorts {
            smtp: ports.smtp.first().copied(),
            pop3: ports.pop3.first().copied(),
            imap: ports.imap.first().copied(),
        })
        .filter(|ports| ports.smtp.is_some() || ports.pop3.is_some() || ports.imap.is_some());
    let dial_plan = &settings.dial_plan;
    let routes = &settings.modem_custom_dials;
    // The media thread closes this pipe before joining the data worker.
    // A private, never-set stop flag left PPP and program routes polling EOF.
    let pipe = Arc::clone(&port.pipe);
    let stop = &pipe.closed;

    let planned = dial_plan.resolve(number);
    let explicit = dial_plan.explicit_route(number);
    let explicit_program = explicit.and_then(|route| {
        (route.action == crate::dial_plan::DialAction::Program && !route.command.trim().is_empty())
            .then(|| crate::config::DialProgramRoute {
                label: route.label.clone(),
                route_type: route.route_type.clone(),
                dial_number: route.number.clone(),
                command: route.command.clone(),
                sip_trunk: route.sip_trunk.clone(),
                modem_mode: route.modem_mode.clone(),
            })
    });
    let legacy_program = if explicit_program.is_some() {
        None
    } else {
        crate::modem_runtime::find_program_route(routes, number).cloned()
    };

    if let Some(route) = explicit_program.or(legacy_program) {
        if route.route_type == "serial" {
            // Serial calls must reserve their destination before answering.
            // Never interpret a serial-device path as an executable command.
            return;
        }
        tracing::info!(number = %number, "serving the SIP caller with a program");
        if route.route_type == "sip" {
            // A phone-book entry that dials out over VoIP.
            let context = SipDialContext {
                data_dir: state.data_dir.clone(),
                dsp: settings.modem_dsp.clone(),
                sip: settings.sip_server.clone(),
                lines: settings.sip_lines.clone(),
                speaker: std::sync::Arc::new(crate::modem_sound::SpeakerSettings::default()),
                sound: settings.modem_dial_sound_enabled,
                latency_ms: settings.modem_latency_ms,
            };
            match run_sip_route(
                port,
                &context,
                &route.command,
                number,
                Some(&route.sip_trunk),
                &route.modem_mode,
                stop,
            )
            {
                Ok(()) => {}
                Err(err) => tracing::warn!(number = %number, %err, "the SIP dial failed"),
            }
            return;
        }
        let result = if route.route_type == "telnet" {
            crate::modem_telnet::run_telnet_dial(port, &route.command, 115_200, stop)
        } else if route.route_type == "console" {
            crate::modem_runtime::run_console_dial(port, &route, 115_200, stop)
        } else {
            crate::modem_runtime::run_program_dial(port, &route, 115_200, stop)
        };
        if let Err(err) = result {
            tracing::warn!(number = %number, %err, "custom modem dial failed");
        }
        return;
    }

    if matches!(planned, Some(DialKind::Bbs)) {
        tracing::info!("serving the SIP caller with the bulletin board system");
        if let Err(err) = crate::bbs::run(port, 115_200, &state.data_dir, stop) {
            tracing::warn!(%err, "the BBS session ended with an error");
        }
        return;
    }

    if let Some(DialKind::Sip { target, .. }) = &planned {
        // Outbound SIP origination: the caller dials a phone number (or a
        // SIP address) and this call becomes the dialler's line to it. The
        // modem DSP bridges the two legs, exactly like the serial modem's
        // dial-out over VoIP.
        tracing::info!(
            number = %number,
            target = %target,
            "serving the SIP caller with an outbound SIP dial"
        );
        let context = SipDialContext {
            data_dir: state.data_dir.clone(),
            dsp: settings.modem_dsp.clone(),
            sip: settings.sip_server.clone(),
            lines: settings.sip_lines.clone(),
            speaker: std::sync::Arc::new(crate::modem_sound::SpeakerSettings::default()),
            sound: settings.modem_dial_sound_enabled,
            latency_ms: settings.modem_latency_ms,
        };
        let trunk = explicit.map(|route| &route.sip_trunk);
        let modem_mode = explicit.map(|route| route.modem_mode.as_str()).unwrap_or("");
        match run_sip_route(port, &context, target, number, trunk, modem_mode, stop) {
            Ok(()) => {}
            Err(err) => tracing::warn!(number = %number, %err, "the SIP dial failed"),
        }
        return;
    }

    // Every other route is a PPP session, the same one the serial modem
    // gives.
    let profile = match planned {
        Some(DialKind::Ppp(profile)) => profile,
        _ => PppProfile::full_shaped(),
    };
    let policy = serial_nat::egress::EgressPolicy::load(&state.data_dir, settings.retro_services_only);
    let result = run_ppp_profile(
        port,
        115_200,
        profile,
        settings.modem_link_profile,
        transparent_http_proxy,
        mail_proxy,
        settings.browservice_enabled.then_some(settings.browservice_port),
        policy,
        Some((&state.data_dir, settings.retro_services_only, Some(state.as_ref()))),
        stop,
    );
    if let Err(err) = result {
        tracing::warn!(%err, "the SIP PPP session ended with an error");
    }
}

/// The number the caller dialled, taken from the request URI.
fn dialled_number(call: &SipCall) -> String {
    let uri = call.request_uri.clone();
    if let Some(parsed) = crate::sip::SipUri::parse(&uri) {
        if let Some(user) = parsed.user {
            return user;
        }
    }
    // Fall back to the `To` header.
    let to = call.to.clone();
    if let Some(start) = to.find('<') {
        if let Some(end) = to[start..].find('>') {
            let inner = &to[start + 1..start + end];
            if let Some(parsed) = crate::sip::SipUri::parse(inner) {
                if let Some(user) = parsed.user {
                    return user;
                }
            }
        }
    }
    String::new()
}

/// Keep the settings honest: the SIP server needs a port and the DSP needs
/// to be reachable.
pub fn apply_settings(settings: &mut RuntimeSettings) {
    if settings.sip_server.rtp_port_start > settings.sip_server.rtp_port_end {
        std::mem::swap(
            &mut settings.sip_server.rtp_port_start,
            &mut settings.sip_server.rtp_port_end,
        );
    }
    if settings.sip_server.ring_timeout_seconds == 0 {
        settings.sip_server.ring_timeout_seconds = 30;
    }
    for line in &mut settings.sip_lines {
        line.label = line.label.trim().chars().take(120).collect();
        line.server = line.server.trim().chars().take(256).collect();
        line.username = line.username.trim().chars().take(120).collect();
        line.realm = line.realm.trim().chars().take(256).collect();
        line.advertise_address = line.advertise_address.trim().chars().take(64).collect();
        let destination = line.attached_number.trim();
        let limit = if destination.starts_with("/dev/") { 256 } else { 64 };
        line.attached_number = destination.chars().take(limit).collect();
        line.registration_seconds = line.registration_seconds.clamp(60, 86_400);
        line.refresh_seconds = line
            .refresh_seconds
            .clamp(30, line.registration_seconds);
        if line.keepalive_seconds != 0 {
            line.keepalive_seconds = line.keepalive_seconds.clamp(5, 300);
        }
    }
    for account in &mut settings.sip_server.accounts {
        account.username = account.username.trim().chars().take(120).collect();
        account.realm = account.realm.trim().chars().take(120).collect();
    }
    settings.sip_server.rtp_port_start = settings.sip_server.rtp_port_start.max(1024);
    settings.sip_server.rtp_port_end = settings
        .sip_server
        .rtp_port_end
        .max(settings.sip_server.rtp_port_start);
    settings.modem_dsp.tx_level = settings.modem_dsp.tx_level.clamp(0, 32_767);
    settings.modem_dsp.rx_gain_permille = settings.modem_dsp.rx_gain_permille.clamp(100, 4_000);
    settings.modem_dsp.pcm_rx_gain_permille = settings.modem_dsp.pcm_rx_gain_permille.clamp(100, 4_000);
    settings.modem_dsp.max_down_bps = settings.modem_dsp.max_down_bps.clamp(0, 56_000);
    settings.modem_dsp.max_up_bps = settings.modem_dsp.max_up_bps.clamp(0, 48_000);
}

/// The G.711 law one leg must use, from the payload type its SDP negotiated.
///
/// `RETROWEB_FORCE_LAW` overrides the negotiation and says so at WARN level. The
/// value is `alaw` or `mulaw`, optionally with `@orig` or `@answer` to hit one
/// leg only, because a *consistent* wrong law still trains: what kills a modem
/// is the two ends disagreeing. This exists so a codec mismatch can be
/// reproduced on the loopback link instead of inferred from a paid call - a
/// provider bridging two dialogues can leave each leg on a different law and
/// forward the payload untranscoded, which turns every tone into periodic noise.
/// Unset, this is exactly the negotiation it always was.
fn forced_law(side: &str) -> Option<bool> {
    let value = std::env::var("RETROWEB_FORCE_LAW").ok()?;
    let (law, target) = match value.split_once('@') {
        Some((law, target)) => (law, Some(target)),
        None => (value.as_str(), None),
    };
    // `@orig` and `@originate` both name the originating leg: the whole point is
    // to break one leg, so typing the target has to be low-friction.
    if target.is_some_and(|want| !side.to_ascii_lowercase().starts_with(&want.to_ascii_lowercase())) {
        return None;
    }
    if law.eq_ignore_ascii_case("alaw") {
        Some(true)
    } else if law.eq_ignore_ascii_case("mulaw") {
        Some(false)
    } else {
        None
    }
}

fn leg_is_alaw(payload_type: u8, side: &str) -> bool {
    let negotiated = payload_type == 8;
    match forced_law(side) {
        Some(forced) => {
            tracing::warn!(
                side,
                payload_type,
                negotiated = if negotiated { "A-law" } else { "mu-law" },
                forced = if forced { "A-law" } else { "mu-law" },
                "RETROWEB_FORCE_LAW is overriding the negotiated codec"
            );
            forced
        }
        None => negotiated,
    }
}

#[cfg(test)]
mod tests {
    /// A SIP caller is passed through to the number's VoIP destination, and
    /// nothing else is. The destination comes from the same phone-book entry
    /// the serial modem dials; only the transport decides the shape.
    #[test]
    fn a_sip_call_is_passed_through_to_the_number_voip_destination() {
        use super::passthrough_route;
        use crate::config::{DialProgramRoute, RuntimeSettings, SipTrunkSettings};

        let mut settings: RuntimeSettings = serde_json::from_str("{}").unwrap();
        settings.modem_custom_dials.push(DialProgramRoute {
            dial_number: "5551234".to_string(),
            route_type: "sip".to_string(),
            command: "0044123456789".to_string(),
            sip_trunk: SipTrunkSettings {
                server: "sip.example.org".to_string(),
                username: "acct".to_string(),
                ..Default::default()
            },
            ..Default::default()
        });

        let route = passthrough_route(&settings, "5551234").expect("the number has a destination");
        assert_eq!(route.target, "0044123456789");
        assert_eq!(route.trunk.server, "sip.example.org");
        // A number nobody configured has no destination, so a SIP call to it
        // is refused rather than answered by a modem emulation the caller is
        // not expecting.
        assert!(passthrough_route(&settings, "5559999").is_none());
    }

    /// The modem DSP is the serial path's business only. A route that dials
    /// a serial port is a local device, never a passthrough target, and a
    /// route's `modem_mode` cannot switch passthrough on or off: the
    /// transport decides, so one number can never serve both shapes and have
    /// the negotiated codec silently decide which one the caller got.
    #[test]
    fn serial_and_built_in_numbers_are_never_passed_through() {
        use super::passthrough_route;
        use crate::config::{DialProgramRoute, RuntimeSettings};
        use crate::dial_plan::{DialAction, DialRoute};

        let mut settings: RuntimeSettings = serde_json::from_str("{}").unwrap();
        settings.modem_custom_dials.push(DialProgramRoute {
            dial_number: "1337".to_string(),
            route_type: "serial".to_string(),
            command: "/dev/ttyUSB0".to_string(),
            ..Default::default()
        });
        // A Telnet route is a RetroWeb service, not a VoIP destination.
        settings.modem_custom_dials.push(DialProgramRoute {
            dial_number: "5550000".to_string(),
            route_type: "telnet".to_string(),
            command: "bbs.example.org:23".to_string(),
            ..Default::default()
        });
        assert!(passthrough_route(&settings, "1337").is_none());
        assert!(passthrough_route(&settings, "5550000").is_none());
        assert!(passthrough_route(&settings, "5").is_none());

        // The dial-plan table wins, and only a `sip` action has a VoIP
        // destination to pass through to.
        let route = |number: &str, action: DialAction, target: &str| DialRoute {
            number: number.to_string(),
            action,
            label: String::new(),
            command: String::new(),
            target: target.to_string(),
            sip_trunk: Default::default(),
            route_type: String::new(),
            modem_mode: String::new(),
        };
        settings.dial_plan.routes.push(route(
            "5551111",
            DialAction::Sip,
            "sip:bob@sip.example.org",
        ));
        settings.dial_plan.routes.push(route("5552222", DialAction::Bbs, ""));
        assert_eq!(
            passthrough_route(&settings, "5551111").map(|route| route.target),
            Some("sip:bob@sip.example.org".to_string())
        );
        assert!(passthrough_route(&settings, "5552222").is_none());

        // A `sip` route with nothing to dial is not a destination either.
        settings.dial_plan.routes.push(route("5553333", DialAction::Sip, "   "));
        assert!(passthrough_route(&settings, "5553333").is_none());
    }

    #[test]
    fn sip_ppp_negotiates_without_duplicate_connect() {
        use crate::modem_runtime::run_ppp_service;
        use super::{BytePipe, DspPort};
        use serial_nat::ppp::{PppConfig, PppSession};
        use std::net::{Ipv4Addr, SocketAddrV4};
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        let pipe = Arc::new(BytePipe::default());
        let mut service_port = DspPort { pipe: pipe.clone(), connected: Arc::new(AtomicBool::new(true)) };
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let worker = std::thread::spawn(move || {
            run_ppp_service(
                &mut service_port,
                115_200,
                None,
                Some(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 8080)),
                false,
                None,
                false,
                None,
                &worker_stop,
            )
        });

        let mut client = PppSession::new(PppConfig {
            guest_ip: Ipv4Addr::new(10, 3, 3, 1),
            gateway_ip: Ipv4Addr::new(10, 3, 3, 7),
            dns_ip: Ipv4Addr::new(10, 3, 3, 7),
            ..PppConfig::default()
        });
        let mut client_tx = Vec::new();
        let mut output = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !client.is_ip_up() && Instant::now() < deadline {
            let now = Instant::now();
            client.poll(now, &mut client_tx);
            if !client_tx.is_empty() {
                pipe.push_from_modem(&std::mem::take(&mut client_tx));
            }
            let bytes = pipe.take_to_modem(4096);
            output.extend_from_slice(&bytes);
            client.feed_bytes(&bytes, now, &mut client_tx);
            std::thread::sleep(Duration::from_millis(2));
        }
        stop.store(true, Ordering::Release);
        assert!(
            !output
                .windows(b"CONNECT\r\n".len())
                .any(|window| window == b"CONNECT\r\n"),
            "unexpected duplicate CONNECT in {output:?}"
        );
        assert!(client.is_ip_up(), "client did not finish PPP negotiation");
        stop.store(true, Ordering::Release);
        worker
            .join()
            .expect("PPP service thread panicked")
            .expect("PPP service failed");
    }

    use super::*;

    #[test]
    fn outbound_clock_stays_nominal_until_media_pickup() {
        let mut clock = OutboundClock::default();
        for _ in 0..100 {
            assert_eq!(clock.interval(0, 4, false), Duration::from_millis(20));
            assert_eq!(clock.interval(40, 4, false), Duration::from_millis(20));
        }
        assert_eq!(clock.interval(4, 4, true), Duration::from_millis(20));
    }

    #[test]
    fn outbound_clock_tracks_fast_and_slow_rtp_sources() {
        // A deterministic producer/consumer model: every remote packet is
        // 160 samples; consume one frame per local modem tick. The clocks
        // have different periods, so fixed 20 ms pacing would accumulate
        // many frames (or drain the standing delay).
        for remote_period in [18_500u64, 20_000, 21_000] {
            let target = 4;
            let mut clock = OutboundClock::default();
            let mut depth = target;
            let mut now = 0;
            let mut next_rx = remote_period;
            let mut settled_total = 0;
            for tick in 0..2_000 {
                let interval = clock.interval(depth, target, true).as_micros() as u64;
                assert!((17_500..=22_500).contains(&interval));
                now += interval;
                while next_rx <= now {
                    depth += 1;
                    next_rx += remote_period;
                }
                assert!(depth > 0, "modem playout starved");
                depth -= 1;
                if tick >= 1_000 {
                    assert!(depth.abs_diff(target) <= 2, "queue drifted");
                    settled_total += interval;
                }
            }
            assert!((settled_total / 1_000).abs_diff(remote_period) <= 100);
        }
    }

    #[test]
    fn sip_raw_route_preflight_only_applies_to_raw_ppp() {
        let settings = crate::config::RuntimeSettings::from_config(&crate::config::Config::default());
        for number in ["3", "4"] { assert!(raw_ppp_route(&settings, number)); }
        for number in ["1", "2"] { assert!(!raw_ppp_route(&settings, number)); }
    }

    #[tokio::test]
    async fn sip_disconnect_stops_data_workers() {
        let dir = std::env::temp_dir().join(format!(
            "retroweb-sip-stop-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let mut cfg = crate::config::Config::default();
        cfg.data_dir = dir.to_string_lossy().into();
        let state = AppState::new(&cfg, reqwest::Client::new()).unwrap();
        let handler = SipModemHandler::new(state, ModemDspSettings::default(), dir.clone(),
            SocketAddrV4::new(Ipv4Addr::LOCALHOST, 8080), None);
        let mut workers = Vec::new();
        for number in ["1", "987654", "5"] {
            let pipe = Arc::new(BytePipe::default());
            let finished = Arc::new(AtomicBool::new(false));
            let worker = handler.spawn_data_service(number, pipe.clone(),
                Arc::new(AtomicBool::new(true)), finished.clone());
            let deadline = Instant::now() + Duration::from_secs(3);
            while pipe.to_modem.lock().unwrap().is_empty() {
                assert!(Instant::now() < deadline, "no CONNECT for {number}");
                std::thread::sleep(Duration::from_millis(5));
            }
            workers.push((number, pipe, finished, worker));
        }
        // Simulate a remote BYE with a silent PPP peer and a BBS at the banner.
        for (_, pipe, finished, _) in &workers {
            pipe.closed.store(true, Ordering::Release);
            finished.store(true, Ordering::Release);
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while workers.iter().any(|w| !w.3.is_finished()) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let stuck: Vec<_> = workers.iter().filter(|w| !w.3.is_finished()).map(|w| w.0).collect();
        assert!(stuck.is_empty(), "workers still running: {stuck:?}");
        for (_, _, _, worker) in workers { worker.join().unwrap(); }
        drop(handler);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(feature = "dosemu-doors")]
    #[tokio::test]
    async fn sip_bbs_uses_shared_data_root_and_lists_installed_doors() {
        let dir = std::env::temp_dir().join(format!(
            "retroweb-sip-bbs-root-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let mut cfg = crate::config::Config::default();
        cfg.data_dir = dir.to_string_lossy().into();
        let state = AppState::new(&cfg, reqwest::Client::new()).unwrap();
        std::fs::write(dir.join("bbs/settings.toml"),
            "default_display = \"text\"\nbanner_delay_ms = 0\nidle_timeout_seconds = 3\n").unwrap();
        let game = dir.join("bbs-doors/path-test");
        std::fs::create_dir_all(&game).unwrap();
        std::fs::write(game.join("game.exe"), b"MZ").unwrap();
        std::fs::write(game.join("door.toml"),
            "name = \"Canonical Test Door\"\nexecutable = \"GAME.EXE\"\n").unwrap();

        // Exercise the same service and byte port used by an answered SIP call.
        for input in [
            &b"N\rPathTester\rpassword123\rpassword123\rD\r0\rG\r"[..],
            &b"L\rPathTester\rpassword123\rV\rR\rV\rA\rD\r0\rG\r"[..],
        ] {
            let pipe = Arc::new(BytePipe::default());
            pipe.push_from_modem(input);
            let mut port = DspPort {
                pipe: Arc::clone(&pipe),
                connected: Arc::new(AtomicBool::new(true)),
            };
            serve_caller(&state, &mut port, "5", SocketAddrV4::new(Ipv4Addr::LOCALHOST, 8080));
            let bytes = pipe.take_to_modem(usize::MAX);
            let output = String::from_utf8_lossy(&bytes);
            assert!(output.contains("Welcome, PathTester!"), "{output}");
            if input.starts_with(b"L") {
                assert!(output.contains("ANSI display selected."));
                assert!(output.contains("!|*\r\n!|v0000HR9P\r\n!|w0012271610\r\n"));
                assert!(output.contains("\x1b[0m\x1b[2J\x1b[H\r\n"));
            }
            assert!(output.contains("Canonical Test Door"), "{output}");
            assert!(dir.join("bbs/accounts.json").is_file());
            assert!(!dir.join("bbs/bbs-doors").exists());
            assert!(!dir.join("bbs/bbs").exists());
        }
        drop(state);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(all(feature = "dosemu-doors", target_os = "linux"))]
    #[tokio::test]
    #[ignore = "launches the bundled DOS emulator (requires APE execution on the host)"]
    async fn sip_bbs_launches_doors_from_shared_data_root() {
        let _ = tracing_subscriber::fmt().with_test_writer().try_init();
        let dir = std::env::temp_dir().join(format!(
            "retroweb-sip-door-launch-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let mut cfg = crate::config::Config::default();
        cfg.data_dir = dir.to_string_lossy().into();
        let state = AppState::new(&cfg, reqwest::Client::new()).unwrap();
        std::fs::write(dir.join("bbs/settings.toml"),
            "default_display = \"text\"\nbanner_delay_ms = 0\nidle_timeout_seconds = 20\n").unwrap();
        let game = dir.join("bbs-doors/path-test");
        std::fs::create_dir_all(&game).unwrap();
        std::fs::write(game.join("test.bat"),
            b"@echo off\r\necho DOSEMU_LAUNCHED>LAUNCHED.TXT\r\nif exist C:\\DOOR.SYS echo DROP_FOUND>DROP.TXT\r\nif exist MIXED.DAT echo CASE_FOUND>>MIXED.DAT\r\n").unwrap();

        for shared in [false, true] {
            std::fs::write(game.join("mIxEd.DaT"), b"original\r\n").unwrap();
            std::fs::write(game.join("door.toml"), format!(
                "name = \"!Launch Path Test\"\nexecutable = \"TEST.BAT\"\nmulti_user = {shared}\n"
            )).unwrap();
            let pipe = Arc::new(BytePipe::default());
            let input: &[u8] = if shared {
                b"L\rPathTester\rpassword123\rD\r1\r"
            } else {
                b"N\rPathTester\rpassword123\rpassword123\rD\r1\r"
            };
            pipe.push_from_modem(input);
            let mut port = DspPort {
                pipe: Arc::clone(&pipe),
                connected: Arc::new(AtomicBool::new(true)),
            };
            let caller_state = Arc::clone(&state);
            let caller = std::thread::spawn(move || {
                serve_caller(&caller_state, &mut port, "5", SocketAddrV4::new(Ipv4Addr::LOCALHOST, 8080));
            });
            let deadline = Instant::now() + Duration::from_secs(30);
            let mut bytes = Vec::new();
            while Instant::now() < deadline && !caller.is_finished() {
                bytes.extend(pipe.take_to_modem(usize::MAX));
                if String::from_utf8_lossy(&bytes).contains("Returned to RetroWeb BBS.") {
                    pipe.push_from_modem(b"G\r");
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            if !String::from_utf8_lossy(&bytes).contains("Returned to RetroWeb BBS.") {
                pipe.closed.store(true, Ordering::Release);
            }
            caller.join().unwrap();
            bytes.extend(pipe.take_to_modem(usize::MAX));
            let output = String::from_utf8_lossy(&bytes);
            assert!(output.contains("Returned to RetroWeb BBS."), "shared={shared}: {output}, root={}", dir.display());
            for marker in ["LAUNCHED.TXT", "DROP.TXT"] {
                let found = std::fs::read_dir(&game).unwrap().filter_map(Result::ok)
                    .find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(marker));
                let found = found.unwrap_or_else(|| panic!("shared={shared}: missing {marker}, root={}", dir.display()));
                std::fs::remove_file(found.path()).unwrap();
            }
            let mixed = std::fs::read_to_string(game.join("mIxEd.DaT")).unwrap();
            assert!(mixed.contains("original") && mixed.contains("CASE_FOUND"),
                "shared={shared}: mixed-case file not updated: {mixed}");
            assert_eq!(std::fs::read_dir(&game).unwrap().filter_map(Result::ok)
                .filter(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case("MIXED.DAT")).count(), 1);
            assert!(!dir.join("bbs/bbs-doors").exists());
            assert!(!dir.join("bbs/bbs").exists());
        }
        drop(state);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `RETROWEB_FORCE_LAW` is process-wide, so these must not run next to any
    /// other test that reads the environment.
    static LAW_GUARD: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn the_law_follows_the_negotiated_payload_type() {
        let _serial = LAW_GUARD.lock().unwrap_or_else(|p| p.into_inner());
        std::env::remove_var("RETROWEB_FORCE_LAW");
        assert!(!leg_is_alaw(0, "originate"), "PT 0 is mu-law");
        assert!(leg_is_alaw(8, "answer"), "PT 8 is A-law");
        // G.729 or anything else we cannot decode: stay on the offered mu-law.
        assert!(!leg_is_alaw(18, "originate"));
    }

    #[test]
    fn the_codec_override_wins_and_a_bad_value_does_nothing() {
        let _serial = LAW_GUARD.lock().unwrap_or_else(|p| p.into_inner());
        std::env::set_var("RETROWEB_FORCE_LAW", "alaw");
        assert!(leg_is_alaw(0, "originate"), "the override must beat the SDP");
        assert!(leg_is_alaw(8, "answer"), "and it must apply to both legs");
        std::env::set_var("RETROWEB_FORCE_LAW", "MULAW");
        assert!(!leg_is_alaw(8, "answer"), "and it must be case-insensitive");
        std::env::set_var("RETROWEB_FORCE_LAW", "g729");
        assert!(leg_is_alaw(8, "answer"), "an unknown value changes nothing");
        assert!(!leg_is_alaw(0, "originate"), "an unknown value changes nothing");
        std::env::remove_var("RETROWEB_FORCE_LAW");
    }

    #[test]
    fn the_codec_override_can_hit_one_leg_only() {
        // Two ends agreeing on the wrong law still trains; the failure mode is
        // the disagreement, so a reproduction has to break exactly one leg.
        let _serial = LAW_GUARD.lock().unwrap_or_else(|p| p.into_inner());
        std::env::set_var("RETROWEB_FORCE_LAW", "alaw@answer");
        assert!(leg_is_alaw(0, "answer"), "the named leg obeys the override");
        assert!(!leg_is_alaw(0, "originate"), "the other leg is untouched");
        assert!(leg_is_alaw(8, "originate"), "and still follows its SDP");
        std::env::set_var("RETROWEB_FORCE_LAW", "mulaw@ORIG");
        assert!(!leg_is_alaw(8, "originate"), "a short target names its leg");
        assert!(leg_is_alaw(8, "answer"), "and the other leg still follows its SDP");
        std::env::set_var("RETROWEB_FORCE_LAW", "alaw@originate");
        assert!(leg_is_alaw(0, "originate"), "the long target works too");
        assert!(!leg_is_alaw(0, "answer"), "and leaves the answer leg alone");
        std::env::remove_var("RETROWEB_FORCE_LAW");
    }

    #[test]
    fn the_dsp_settings_build_a_configuration() {
        let settings = ModemDspSettings::default();
        let config = dsp_config(
            &settings,
            PathBuf::from("/tmp/retroweb-modem-dsp"),
            ModemRole::Answer,
        );
        assert_eq!(config.role, ModemRole::Answer);
        assert_eq!(config.rx_gain_permille, 1000);
    }

    #[test]
    fn sip_settings_preserve_full_pcm_rate_ceilings() {
        let mut settings = RuntimeSettings::from_config(&crate::config::Config::default());
        settings.modem_dsp.max_down_bps = 56_000;
        settings.modem_dsp.max_up_bps = 48_000;
        apply_settings(&mut settings);
        assert_eq!((settings.modem_dsp.max_down_bps, settings.modem_dsp.max_up_bps),
            (56_000, 48_000));
        settings.modem_dsp.max_down_bps = 99_999;
        settings.modem_dsp.max_up_bps = 99_999;
        apply_settings(&mut settings);
        assert_eq!((settings.modem_dsp.max_down_bps, settings.modem_dsp.max_up_bps),
            (56_000, 48_000));
    }

    #[test]
    fn pcm_receive_gain_only_changes_outbound_pcm_calls() {
        use crate::modem_dsp::modulations::{PCM, SAFE};
        let mut settings = ModemDspSettings::default();
        assert_eq!(settings.pcm_rx_gain_permille, 1000);
        let legacy: ModemDspSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(legacy.pcm_rx_gain_permille, 1000);
        settings.pcm_rx_gain_permille = 500;
        for (role, mask, expected) in [(ModemRole::Answer, PCM, 1000),
            (ModemRole::Originate, SAFE, 1000), (ModemRole::Originate, PCM, 500)] {
            let mut cfg = dsp_config(&settings, PathBuf::new(), role);
            cfg.modulations = mask;
            apply_outbound_pcm_gain(&mut cfg, &settings);
            assert_eq!(cfg.rx_gain_permille, expected);
        }
    }

    #[test]
    fn adaptive_sip_pacer_preserves_byte_order_and_limits_dsp_admission() {
        let pipe = Arc::new(BytePipe::default());
        let data: Vec<u8> = (0..4096).map(|i| (i % 251) as u8).collect();
        pipe.push_to_modem(&data);
        let now = Instant::now();
        let mut pacer = SipDataPacer::default();
        // Non-PPP/healthy SIP calls still accept the original batch size.
        assert_eq!(pipe.take_for_dsp(&mut pacer, now), data);
        pipe.push_to_modem(&data);
        pipe.tx_bps.store(56_000, Ordering::Release);
        let mut port = DspPort { pipe: pipe.clone(), connected: Arc::new(AtomicBool::new(true)) };
        assert_eq!(port.enable_sip_ppp_pacing(), Some(56_000));
        let mut received = pipe.take_for_dsp(&mut pacer, now);
        assert_eq!(received.len(), 140);
        // A second pass on the same tick cannot coalesce another chunk.
        assert!(pipe.take_for_dsp(&mut pacer, now).is_empty());
        let second = pipe.take_for_dsp(&mut pacer, now + Duration::from_millis(20));
        assert_eq!(second.len(), 140);
        received.extend(second);
        // A stalled worker cannot dump the accumulated credit in one go.
        let stalled = pipe.take_for_dsp(&mut pacer, now + Duration::from_secs(10));
        assert!(stalled.len() <= 280);
        received.extend(stalled);
        for tick in 1..50 {
            received.extend(pipe.take_for_dsp(&mut pacer, now + Duration::from_secs(10) + Duration::from_millis(tick * 20)));
        }
        assert_eq!(received, data);
    }

    #[test]
    fn adaptive_sip_pacer_accumulates_fractional_bytes_at_low_rates() {
        let mut pacer = SipDataPacer::default();
        let now = Instant::now();
        let mut sent = 0;
        for tick in 0..50 {
            let n = pacer.allowance(now + Duration::from_millis(tick * 20), true, 300);
            assert!(n <= 1);
            sent += n;
            pacer.consumed(n);
        }
        assert_eq!(sent, 37);
    }

    #[test]
    fn the_byte_pipe_moves_bytes_in_both_directions() {
        let pipe = BytePipe::default();
        pipe.push_to_modem(b"out");
        pipe.push_from_modem(b"in");
        assert_eq!(pipe.take_to_modem(16), b"out".to_vec());
        assert_eq!(pipe.take_to_modem(16), Vec::<u8>::new());
    }
}
