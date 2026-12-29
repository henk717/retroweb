//! Host serial-port runner for the Hayes command engine.
//!
//! The serial runtime handles Hayes command mode, configured external-program dials,
//! and PPP-backed data sessions through the IPv4 bridge.

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::ape_net::host_os_label;
use crate::config::{DialProgramRoute, RuntimeSettings};
use crate::modem::{HayesCommandEngine, ModemAction};
use crate::modem_link::{LinkProfile, LinkQueue};
use crate::throttle::ModemProfile;
use serial_nat::bridge::{Bridge, BridgeConfig, LinkMode};
use serial_nat::ppp::{CpState, PROTO_IPV4};
use serial_nat::tcp::{MailProxyPorts, ServiceRouting};
use crate::dial_plan::{DialAction, DialKind};

pub(crate) trait ModemPort: Read + Write + Send {
    fn try_clone_modem_port(&self) -> io::Result<Box<dyn ModemPort>>;
    /// Deliver received outbound SIP data to the caller. Internal SIP
    /// multilink pipes use ordinary writes; the online serial adapter
    /// overrides this to protect the host's serial receive queue.
    fn write_sip_dial_data(&mut self, data: &[u8]) -> io::Result<()> {
        self.write_all(data)
    }
    /// True if this transport knows that the caller has disconnected.
    fn disconnected(&self) -> bool { false }
    /// Hybrid calls enable terminal DTR/DSR handling only during BBS mode.
    fn set_terminal_mode(&mut self, _enabled: bool) {}
    /// The hybrid BBS terminal has authenticated: stop recognizing PPP
    /// frames as a protocol selection, and enable terminal hangup handling.
    fn finish_hybrid_probe(&mut self) {}
    /// Keep a hybrid probe alive during the BBS banner delay, before
    /// terminal output begins. Ordinary BBS calls have no probe.
    fn poll_hybrid_probe(&mut self) -> io::Result<()> { Ok(()) }
    /// True if the remote side asserts DTR, as presented on our DSR line.
    /// None means this port/driver cannot report a reliable modem status.
    fn client_dsr(&mut self) -> Option<bool> { None }
    /// Peer DTE speed, only when the transport can report it reliably.
    fn client_baud(&mut self) -> Option<u32> { None }
    /// SIP queues are asynchronous: pacing their writer's sleep is not
    /// pacing the modem. Enable transport-level pacing, returning the
    /// negotiated transmit bitrate. Physical serial ports keep their
    /// existing chunk-and-sleep path.
    fn enable_sip_ppp_pacing(&mut self) -> Option<u32> { None }
    /// A read-only capability probe; does not activate the workaround.
    fn sip_ppp_bps(&self) -> Option<u32> { None }

    /// Null-modem wiring carries local DTR to the peer DCD/DSR.
    fn set_carrier(&mut self, _active: bool) {}
    /// Send a modem status result, separate from application data.
    /// Non-Hayes transports retain their original verbose result format.
    fn send_result(&mut self, code: u8) -> io::Result<()> {
        self.write_all(&HayesCommandEngine::default().incoming_result(code))?;
        self.flush()
    }
    /// Negotiated receive rate for conventional SIP modem calls.
    fn set_line_rate(&mut self, _rate: Option<u32>) {}
    fn connect_reply(&mut self) -> String {
        match self.client_baud().filter(|speed| *speed > 0) {
            Some(speed) => format!("\r\nCONNECT {speed}\r\n"),
            None => "\r\nCONNECT\r\n".to_string(),
        }
    }
}

struct SerialPortAdapter(Box<dyn serialport::SerialPort>);

impl Read for SerialPortAdapter {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.0.read(buffer)
    }
}

impl Write for SerialPortAdapter {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.0.write(buffer)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl ModemPort for SerialPortAdapter {
    fn client_dsr(&mut self) -> Option<bool> { self.0.read_data_set_ready().ok() }
    fn set_carrier(&mut self, active: bool) { let _ = self.0.write_data_terminal_ready(active); }
    fn try_clone_modem_port(&self) -> io::Result<Box<dyn ModemPort>> {
        Ok(Box::new(Self(self.0.try_clone()?)))
    }
}

#[cfg(all(feature = "ape", target_os = "linux"))]
impl ModemPort for crate::modem_windows::WindowsSerialPort {
    fn client_baud(&mut self) -> Option<u32> { crate::modem_windows::WindowsSerialPort::client_baud(self) }
    fn client_dsr(&mut self) -> Option<bool> { crate::modem_windows::WindowsSerialPort::client_dsr(self) }
    fn set_carrier(&mut self, active: bool) { crate::modem_windows::WindowsSerialPort::set_carrier(self, active); }
    fn try_clone_modem_port(&self) -> io::Result<Box<dyn ModemPort>> {
        Ok(Box::new(self.try_clone_port()?))
    }
}

fn open_modem_port(port_name: &str, baud_rate: u32, exclusive: bool) -> anyhow::Result<Box<dyn ModemPort>> {
    #[cfg(all(feature = "ape", target_os = "linux"))]
    if crate::ape_net::is_windows_host() {
        return Ok(Box::new(crate::modem_windows::WindowsSerialPort::open(
            port_name, baud_rate, 5,
        )?));
    }

    // Cosmopolitan's POSIX ioctl bridge does not support TIOCEXCL here.
    // Use the existing virtual modem's shared open mode on APE; the manager
    // and Inbox still enforce one worker and one call per serial device.
    #[cfg(all(feature = "ape", target_os = "linux"))]
    let exclusive = { let _ = exclusive; false };
    let port = serialport::new(port_name, baud_rate)
        .data_bits(serialport::DataBits::Eight)
        .parity(serialport::Parity::None)
        .stop_bits(serialport::StopBits::One)
        .flow_control(serialport::FlowControl::None)
        .exclusive(exclusive)
        .timeout(Duration::from_millis(5))
        .open()?;
    Ok(Box::new(SerialPortAdapter(port)))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ModemSettingsKey {
    retro_services_only: bool,
    service_routing: ServiceRouting,
    enabled: bool,
    port: String,
    baud_rate: u32,
    link_profile: ModemProfile,
    browservice_port: Option<u16>,
    routes: Vec<DialProgramRoute>,
    dial_plan: crate::dial_plan::DialPlan,
    incoming_ports: Vec<String>,
}

impl From<&RuntimeSettings> for ModemSettingsKey {
    fn from(settings: &RuntimeSettings) -> Self {
        let incoming_ports = crate::modem_inbound::configured_ports(settings);
        Self {
            incoming_ports,
            retro_services_only: settings.retro_services_only,
            service_routing: ppp_service_routing(settings),
            enabled: settings.virtual_modem_enabled,
            port: crate::modem_inbound::serial_target(&settings.modem_serial_port)
                .unwrap_or_else(|| settings.modem_serial_port.trim().to_string()),
            baud_rate: settings.modem_baud_rate.clamp(1200, 921_600),
            link_profile: settings.modem_link_profile,
            browservice_port: if settings.browservice_enabled { Some(settings.browservice_port) } else { None },
            routes: settings.modem_custom_dials.clone(),
            dial_plan: settings.dial_plan.clone(),
        }
    }
}

pub(crate) fn ppp_service_routing(settings: &RuntimeSettings) -> ServiceRouting {
    ServiceRouting {
        external_mail: settings.ppp_external_mail_enabled,
        external_messenger: settings.ppp_external_messenger_enabled,
    }
}

struct RunningModem {
    stop: Arc<AtomicBool>,
    join: thread::JoinHandle<()>,
}

/// Use timed parking rather than `std::thread::sleep`: std's Unix sleep path asserts that
/// interrupted nanosleep returns POSIX EINTR, while Cosmopolitan-on-Windows can surface
/// WSAEINTR (10004) and panic the calling thread.
pub(crate) fn modem_pause(duration: Duration) {
    thread::park_timeout(duration);
}

/// Watch the live settings so enabling the modem or changing its COM/TTY port
/// in the WebUI takes effect without a RetroWeb restart.
pub fn spawn_modem_service(
    state: Arc<crate::config::AppState>,
    transparent_http_proxy: SocketAddrV4,
) {
    let transparent_mail_proxy = state
        .mail_store
        .active_ports
        .try_read()
        .ok()
        .map(|ports| MailProxyPorts {
            smtp: ports.smtp.first().copied(),
            pop3: ports.pop3.first().copied(),
            imap: ports.imap.first().copied(),
        })
        .filter(|ports| ports.smtp.is_some() || ports.pop3.is_some() || ports.imap.is_some());
    let spawn_result = thread::Builder::new()
        .name("retroweb-modem-manager".into())
        .spawn(move || {
            let mut active = std::collections::HashMap::<String, RunningModem>::new();
            let mut previous_key: Option<ModemSettingsKey> = None;
            let mut retry_at = Instant::now();
            let sound_enabled = Arc::new(AtomicBool::new(true));
            loop {
                // Clone the settings before joining workers, without holding the
                // runtime settings lock across a serial or SIP operation.
                if let Ok(settings) = state.settings.try_read().map(|settings| settings.clone()) {
                    sound_enabled.store(settings.modem_dial_sound_enabled, Ordering::Release);
                    let key = ModemSettingsKey::from(&settings);
                    let changed = previous_key.as_ref() != Some(&key);
                    if changed {
                        for (port, worker) in active.drain() {
                            state.serial_incoming.remove(&port);
                            worker.stop.store(true, Ordering::Release);
                            if worker.join.join().is_err() {
                                tracing::warn!("virtual modem worker panicked while restarting");
                            }
                        }
                    }
                    if changed || Instant::now() >= retry_at {
                        retry_at = Instant::now() + Duration::from_secs(3);
                        let mut ports = key.incoming_ports.clone();
                        if key.enabled && !key.port.is_empty() && !ports.contains(&key.port) {
                            ports.push(key.port.clone());
                        } else if key.enabled && key.port.is_empty() {
                            tracing::warn!("virtual modem is enabled but no serial device is configured");
                        }
                        for port_name in ports {
                            if active.get(&port_name).is_some_and(|worker| !worker.join.is_finished()) {
                                continue;
                            }
                            if let Some(worker) = active.remove(&port_name) {
                                state.serial_incoming.remove(&port_name);
                                let _ = worker.join.join();
                            }
                            let incoming = key.incoming_ports.contains(&port_name)
                                .then(|| Arc::new(crate::modem_inbound::Inbox::default()));
                            if let Some(inbox) = &incoming {
                                state.serial_incoming.insert(port_name.clone(), inbox.clone());
                            }
                            let stop = Arc::new(AtomicBool::new(false));
                            let worker_stop = stop.clone();
                            let worker_sound = sound_enabled.clone();
                            let routes = settings.modem_custom_dials.clone();
                            let dial_plan = settings.dial_plan.clone();
                            let bbs_data_dir = state.data_dir.clone();
                            let sip_dial = crate::modem_sip::SipDialContext {
                                data_dir: state.data_dir.clone(),
                                dsp: settings.modem_dsp.clone(),
                                sip: settings.sip_server.clone(),
                                lines: settings.sip_lines.clone(),
                                speaker: Arc::new(crate::modem_sound::SpeakerSettings::default()),
                                sound: settings.modem_dial_sound_enabled,
                                latency_ms: settings.modem_latency_ms,
                            };
                            let baud_rate = key.baud_rate;
                            let link_profile = key.link_profile;
                            let browservice_port = key.browservice_port;
                            let retro_services_only = key.retro_services_only;
                            let service_routing = key.service_routing;
                            let worker_port = port_name.clone();
                            let serial_registry = state.serial_incoming.clone();
                            let result = thread::Builder::new()
                                .name("retroweb-serial-modem".into())
                                .spawn(move || {
                                    run_serial_modem(
                                        worker_port, baud_rate, link_profile, browservice_port,
                                        transparent_http_proxy, transparent_mail_proxy, routes,
                                        dial_plan, bbs_data_dir, retro_services_only, service_routing, sip_dial,
                                        worker_sound, worker_stop, incoming, serial_registry,
                                    )
                                });
                            match result {
                                Ok(join) => { active.insert(port_name, RunningModem { stop, join }); }
                                Err(err) => {
                                    state.serial_incoming.remove(&port_name);
                                    tracing::error!(%err, "failed to start virtual modem worker");
                                }
                            }
                        }
                        previous_key = Some(key);
                    }
                }
                modem_pause(Duration::from_millis(250));
            }
        });
    if let Err(err) = spawn_result {
        tracing::error!(%err, "failed to start virtual modem settings manager");
    }
}

#[allow(clippy::too_many_arguments)]
fn run_serial_modem(
    port_name: String,
    baud_rate: u32,
    link_profile: ModemProfile,
    browservice_port: Option<u16>,
    transparent_http_proxy: SocketAddrV4,
    transparent_mail_proxy: Option<MailProxyPorts>,
    routes: Vec<DialProgramRoute>,
    dial_plan: crate::dial_plan::DialPlan,
    bbs_data_dir: std::path::PathBuf,
    retro_services_only: bool,
    service_routing: ServiceRouting,
    sip_dial: crate::modem_sip::SipDialContext,
    sound_enabled: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    incoming: Option<Arc<crate::modem_inbound::Inbox>>,
    serial_registry: Arc<crate::modem_inbound::Registry>,
) {
    let mut port = match open_modem_port(&port_name, baud_rate, incoming.is_some()) {
        Ok(port) => port,
        Err(err) => {
            tracing::error!(device = %port_name, %err, "failed to open virtual modem serial device");
            return;
        }
    };
    tracing::info!(device = %port_name, baud_rate, "virtual Hayes modem command port ready");

    struct CloseInbox(Option<Arc<crate::modem_inbound::Inbox>>);
    impl Drop for CloseInbox {
        fn drop(&mut self) { if let Some(inbox) = &self.0 { inbox.shutdown(); } }
    }
    let _close_inbox = CloseInbox(incoming.clone());
    if incoming.is_some() { port.set_carrier(false); }
    let mut engine = HayesCommandEngine::default();
    // A dial terminator synchronously hands the port to the online service.
    // Leave subsequent bytes (e.g. RIP identification) in the driver queue.
    // Only command mode reads one byte at a time. Online mode still batches.
    let mut input = [0u8; 1];
    while !stop.load(Ordering::Acquire) {
        if let Some(inbox) = &incoming { inbox.idle(); }
        let read = port.read(&mut input);
        // Atomically stop accepting incoming calls while processing a local
        // command (including a potentially long outbound dial). If a call
        // won the race, the byte already read is still handed to its engine.
        if let Some(call) = incoming.as_ref().and_then(|inbox| inbox.take()) {
            let initial = matches!(&read, Ok(1)).then_some(input[0]);
            if let Err(err) = crate::modem_inbound::serve(&mut *port, &mut engine, &call, &stop, baud_rate, initial) {
                tracing::warn!(%err, "incoming serial call ended with a serial error");
                return;
            }
            continue;
        }
        match read {
            Ok(0) => modem_pause(Duration::from_millis(5)),
            Ok(n) => {
                for &byte in &input[..n] {
                    if !handle_modem_byte(
                        byte,
                        &mut engine,
                        &mut *port,
                        baud_rate,
                        link_profile,
                        browservice_port,
                        transparent_http_proxy,
                        transparent_mail_proxy,
                        &routes,
                        &dial_plan,
                        &bbs_data_dir,
                        retro_services_only,
                        service_routing,
                        &sip_dial,
                        &sound_enabled,
                        &stop,
                        incoming.is_some(),
                        &serial_registry,
                    ) {
                        return;
                    }
                }
            }
            Err(err) if matches!(err.kind(), io::ErrorKind::TimedOut | io::ErrorKind::Interrupted) => {}
            Err(err) => {
                tracing::warn!(%err, "serial modem read failed");
                return;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_modem_byte(
    byte: u8,
    engine: &mut HayesCommandEngine,
    port: &mut dyn ModemPort,
    baud_rate: u32,
    link_profile: ModemProfile,
    browservice_port: Option<u16>,
    transparent_http_proxy: SocketAddrV4,
    transparent_mail_proxy: Option<MailProxyPorts>,
    routes: &[DialProgramRoute],
    dial_plan: &crate::dial_plan::DialPlan,
    bbs_data_dir: &std::path::Path,
    retro_services_only: bool,
    service_routing: ServiceRouting,
    sip_dial: &crate::modem_sip::SipDialContext,
    sound_enabled: &AtomicBool,
    stop: &AtomicBool,
    inbound_port: bool,
    serial_registry: &crate::modem_inbound::Registry,
) -> bool {
    let Some(reply) = engine.feed_byte(byte) else {
        return true;
    };

    // The dial-up adapter property page has no host mixer control: when its
    // speaker slider is live, Windows sends the level as ATL0-ATL3 and the
    // open/close behaviour as ATM0-ATM3, straight down the serial port. Latch
    // them here, while the engine is free to read, so a dial that follows uses
    // them. Never commanded means full volume, like a greyed-out slider.
    sip_dial
        .speaker
        .latch(engine.speaker_volume_setting(), engine.speaker_mode_setting());
    if let Some(command) = reply.command.as_deref() {
        tracing::info!(command = %command, "modem command received");
    }
    if !reply.bytes.is_empty() {
        // Echo bytes can arrive one at a time. Do not drain the OS/USB transmit
        // queue for every character; flush once the complete CRLF-terminated
        // command/result is written so old dialers receive a coherent response.
        let command_completed = reply.command.is_some();
        let write_result = port.write_all(&reply.bytes).and_then(|()| {
            if command_completed {
                port.flush()
            } else {
                Ok(())
            }
        });
        if let Err(err) = write_result {
            tracing::warn!(%err, response = ?reply.bytes, "serial modem response write failed");
            return false;
        }
        if command_completed {
            tracing::info!(response = ?reply.bytes, "serial modem response sent");
        }
    }
    match reply.action {
        Some(ModemAction::Dial { number, .. }) => {
            // The dialling table decides what a number does. The default
            // table is RetroWeb 0.3.0's, so an upgrade never changes the
            // meaning of a number a caller already uses; the operator has to
            // ask for the SIP table explicitly.
            let Some(destination) = dial_plan.serial_number(routes, &number) else {
                tracing::info!(dial = %number, "unassigned serial dial number rejected");
                let _ = port.write_all(&engine.incoming_result(3)).and_then(|()| port.flush());
                return true;
            };
            if destination != number {
                tracing::info!(dial = %number, destination, "serial dial fallback");
            }
            let number = destination.to_owned();
            let planned = dial_plan.resolve(&number);
            let explicit = dial_plan.explicit_route(&number);
            // DTR can pulse or stay low during Windows PPP setup; do not treat
            // it as a lost caller for PPP destinations. Text calls retain DSR
            // hangup detection, including for a closed virtual COM peer.
            let local_serial = crate::modem_inbound::number_target(dial_plan, routes, &number);
            let monitor_dsr = local_serial.is_some() || matches!(planned, Some(DialKind::Bbs))
                || find_program_route(routes, &number).is_some();
            let mut online = crate::modem_online::OnlinePort::new(port, engine, baud_rate, monitor_dsr);
            if inbound_port { online.manage_carrier(); }
            let port = &mut online as &mut dyn ModemPort;
            if let Some(target) = local_serial {
                let timeout = Duration::from_secs(sip_dial.sip.ring_timeout_seconds.clamp(1, 120));
                if let Err(err) = crate::modem_inbound::dial_local(port, serial_registry, target, timeout, stop) {
                    tracing::warn!(dial = %number, %err, "local serial dial failed");
                    let _ = port.send_result(3);
                }
                return true;
            }
            // An explicit route wins over the built-in table and over the
            // legacy custom dials.
            let explicit_program = explicit.and_then(|route| {
                (route.action == DialAction::Program && !route.command.trim().is_empty())
                    .then(|| crate::config::DialProgramRoute {
                        label: route.label.clone(),
                        route_type: route.route_type.clone(),
                        dial_number: route.number.clone(),
                        command: route.command.clone(),
                        sip_trunk: route.sip_trunk.clone(),
                        modem_mode: route.modem_mode.clone(),
                    })
            });
            let legacy_program = if explicit.is_some() || matches!(planned, Some(DialKind::Bbs)) {
                None
            } else {
                find_program_route(routes, &number)
            };
            // The canned dial-up recording is for regular calls. A SIP dial
            // plays the real line audio instead (run_sip_dial's monitor).
            let is_sip_dial = matches!(&planned, Some(DialKind::Sip { .. }))
                || explicit_program
                    .as_ref()
                    .or(legacy_program)
                    .is_some_and(|route| route.route_type == "sip");
            if !is_sip_dial && (stop.load(Ordering::Acquire)
                || (sip_dial.speaker.audible(false) && sip_dial.speaker.gain() > 0.0
                    && !crate::modem_sound::play_dial_sound(sound_enabled, stop))) {
                return false;
            }
            if let Some(route) = explicit_program.or_else(|| legacy_program.cloned()) {
                if route.route_type == "serial" {
                    // A serial route is never a host executable, even if an
                    // invalid or conflicting configuration reached this branch.
                    let _ = port.send_result(7);
                    return true;
                }
                if route.route_type == "sip" {
                    // A phone-book entry that dials out over VoIP.
                    tracing::info!(dial = %number, target = %route.command, "dialling a SIP number");
                    match crate::modem_sip::run_sip_route(
                        port,
                        sip_dial,
                        &route.command,
                        &number,
                        Some(&route.sip_trunk),
                        &route.modem_mode,
                        stop,
                    ) {
                        Ok(()) => {}
                        Err(err) => tracing::warn!(dial = %number, %err, "outbound SIP call failed"),
                    }
                    return true;
                }
                let result = if route.route_type == "telnet" {
                    crate::modem_telnet::run_telnet_dial(port, &route.command, baud_rate, stop)
                } else if route.route_type == "console" {
                    run_console_dial(port, &route, baud_rate, stop)
                } else {
                    run_program_dial(port, &route, baud_rate, stop)
                };
                if let Err(err) = result {
                    tracing::warn!(dial = %number, %err, "custom modem dial failed");
                    let _ = port.send_result(3);
                }
            } else if matches!(planned, Some(DialKind::Bbs)) {
                if let Err(err) = crate::bbs::run(port, baud_rate, bbs_data_dir, stop) {
                    tracing::warn!(dial = %number, %err, "BBS session ended with an error");
                    let _ = port.send_result(3);
                }
            } else if let Some(DialKind::Sip { target, .. }) = &planned {
                // The number reaches a SIP destination: the call leaves
                // through the SIP line and the modem DSP bridges the tones,
                // a genuine dial-up call out over VoIP.
                tracing::info!(dial = %number, target = %target, "dialling a SIP number");
                let trunk = explicit
                    .and_then(|route| Some(&route.sip_trunk));
                let modem_mode = explicit
                    .map(|route| route.modem_mode.as_str())
                    .unwrap_or("");
                match crate::modem_sip::run_sip_route(
                    port, sip_dial, target, &number, trunk, modem_mode, stop,
                ) {
                    Ok(()) => {}
                    Err(err) => tracing::warn!(dial = %number, %err, "outbound SIP call failed"),
                }
            } else {
                // The effective extension determines the PPP profile,
                // including the hybrid behavior of extensions 1 and 2.
                let profile = match planned {
                    Some(DialKind::Ppp(profile)) => profile,
                    _ => crate::dial_plan::PppProfile::full_shaped(),
                };
                if let Err(err) = run_ppp_profile(
                    port,
                    baud_rate,
                    profile,
                    link_profile,
                    transparent_http_proxy,
                    transparent_mail_proxy,
                    service_routing,
                    browservice_port,
                    serial_nat::egress::EgressPolicy::load(bbs_data_dir, retro_services_only),
                    Some((bbs_data_dir, retro_services_only, None)),
                    dial_plan.hybrid_raw_profile(&number),
                    stop,
                ) {
                    tracing::warn!(dial = %number, %err, "PPP session ended with an error");
                    let _ = port.send_result(3);
                }
            }
        }
        Some(ModemAction::Answer) if inbound_port => {
            // This is a real incoming modem port, not the legacy local ATA->PPP
            // shortcut. Without a ringing call there is no remote carrier.
            let _ = port.write_all(&engine.incoming_result(3)).and_then(|()| port.flush());
        }
        Some(ModemAction::Answer) => {
            let mut online = crate::modem_online::OnlinePort::new(port, engine, baud_rate, false);
            if let Err(err) = run_ppp_service_with_policy(
                &mut online,
                baud_rate,
                LinkProfile::for_modem(link_profile),
                Some(transparent_http_proxy),
                true,
                transparent_mail_proxy,
                service_routing,
                false,
                browservice_port,
                serial_nat::egress::EgressPolicy::load(bbs_data_dir, retro_services_only),
                Some((bbs_data_dir, retro_services_only, None)),
                None,
                stop,
            ) {
                tracing::warn!(%err, "answer-mode PPP session ended with an error");
                let _ = online.send_result(3);
            }
        }
        Some(ModemAction::ReturnOnline) => {
            // No suspended data session is retained after an escape sequence yet.
            let _ = port.write_all(&engine.incoming_result(3)).and_then(|()| port.flush());
        }
        Some(ModemAction::HangUp) | None => {}
    }
    true
}

/// Raw calls need a usable network path rather than silently switching to
/// transparent services. The probe never bypasses the configured SOCKS pool.
pub(crate) fn raw_dial_available(policy: &serial_nat::egress::EgressPolicy) -> bool {
    use serial_nat::egress::EgressPolicy;
    match policy {
        EgressPolicy::Direct => true,
        EgressPolicy::RetroOnly => false,
        EgressPolicy::Socks5(proxies) => serial_nat::socks5::reachable_for_raw_dial(proxies),
    }
}

fn policy_unchanged(
    source: Option<(&std::path::Path, bool, Option<&crate::config::AppState>)>,
    initial: &serial_nat::egress::EgressPolicy,
) -> bool {
    source.is_none_or(|(dir, retro_only, state)| {
        let current = state.map_or(Some(retro_only), |s| s.settings.try_read().ok().map(|settings| settings.retro_services_only));
        current.is_some_and(|retro| serial_nat::egress::EgressPolicy::load(dir, retro) == *initial)
    })
}

const HYBRID_PPP_GRACE: Duration = Duration::from_secs(12);
const HYBRID_LCP_PROBE_ID: u8 = 0xfe;

/// During the grace period and unauthenticated BBS login, hold candidate
/// HDLC frames until their FCS and LCP header can be checked. Never echo
/// PPP control bytes into the login or lose a frame split at the cutoff.
struct HybridPppProbe {
    decoder: serial_nat::ppp::PppDecoder,
    frame: Vec<u8>,
    discarding: bool,
    sent_request: bool,
}

impl HybridPppProbe {
    fn new() -> Self {
        let mut decoder = serial_nat::ppp::PppDecoder::new(2048).sensitive();
        decoder.set_rx_accm(0);
        Self { decoder, frame: Vec::new(), discarding: false, sent_request: false }
    }

    fn feed(&mut self, bytes: &[u8], ready: &mut std::collections::VecDeque<u8>) -> bool {
        use serial_nat::ppp::PROTO_LCP;
        for (i, &byte) in bytes.iter().enumerate() {
            if byte == 0x7e {
                if self.frame.len() > 1 && !self.discarding {
                    self.frame.push(byte);
                    let mut frames = self.decoder.push_bytes(&self.frame);
                    let ppp = frames.iter().any(|f| f.protocol == PROTO_LCP
                        && f.payload.len() >= 4
                        && usize::from(u16::from_be_bytes([f.payload[2], f.payload[3]])) == f.payload.len()
                        && (f.payload[0] == 1 || (self.sent_request
                            && f.payload == [2, HYBRID_LCP_PROBE_ID, 0, 4])));
                    for f in &mut frames { crate::modem_secret::wipe(&mut f.payload); }
                    if ppp {
                        ready.extend(&self.frame);
                        ready.extend(&bytes[i+1..]);
                        return true;
                    }
                }
                crate::modem_secret::wipe(&mut self.frame);
                self.frame.clear();
                self.frame.push(byte); // a closing flag may open the next frame
                self.discarding = false;
            } else if self.discarding {
                // A frame larger than the maximum escaped frame length is
                // invalid. Ignore its contents until the next boundary.
            } else if self.frame.is_empty() {
                ready.push_back(byte);
            } else if self.frame.len() == 1 && !matches!(byte, 0xff | 0xc0 | 0x7d) {
                // Ordinary terminal tilde followed by typed text, not the
                // beginning of an uncompressed or ACFC LCP frame.
                ready.push_back(0x7e);
                ready.push_back(byte);
                self.frame.clear();
            } else if self.frame.len() < 4100 {
                self.frame.push(byte);
            } else {
                crate::modem_secret::wipe(&mut self.frame);
                self.frame.clear();
                self.discarding = true;
            }
        }
        false
    }
}
impl Drop for HybridPppProbe {
    fn drop(&mut self) { crate::modem_secret::wipe(&mut self.frame); }
}

struct ConnectedPort<'a> {
    inner: &'a mut dyn ModemPort,
    ready: std::collections::VecDeque<u8>,
    probe: Option<HybridPppProbe>,
    late_ppp: bool,
}

impl ConnectedPort<'_> {
    fn poll_probe(&mut self) -> io::Result<bool> {
        let mut input = [0; 1024];
        let n = self.inner.read(&mut input)?;
        let ppp = self.probe.as_mut().expect("active hybrid probe").feed(&input[..n], &mut self.ready);
        crate::modem_secret::wipe(&mut input[..n]);
        // Bounded pre-negotiation text buffering. A valid LCP frame is
        // always retained, even after a noisy or unusually chatty caller.
        while self.ready.len() > 8192 {
            if let Some(front) = self.ready.front_mut() { crate::modem_secret::wipe(std::slice::from_mut(front)); }
            self.ready.pop_front();
        }
        Ok(ppp)
    }
}

impl Read for ConnectedPort<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() { return Ok(0); }
        if self.ready.is_empty() {
            if self.probe.is_none() { return self.inner.read(buf); }
            self.poll_hybrid_probe()?;
        }
        let n = buf.len().min(self.ready.len());
        for b in &mut buf[..n] {
            let item = self.ready.front_mut().unwrap();
            *b = *item;
            crate::modem_secret::wipe(std::slice::from_mut(item));
            self.ready.pop_front();
        }
        Ok(n)
    }
}
impl Write for ConnectedPort<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> { self.inner.write(buf) }
    fn flush(&mut self) -> io::Result<()> { self.inner.flush() }
}
impl ModemPort for ConnectedPort<'_> {
    fn try_clone_modem_port(&self) -> io::Result<Box<dyn ModemPort>> { self.inner.try_clone_modem_port() }
    fn disconnected(&self) -> bool { self.inner.disconnected() }
    fn set_terminal_mode(&mut self, enabled: bool) { self.inner.set_terminal_mode(enabled); }
    fn finish_hybrid_probe(&mut self) {
        self.probe = None;
        self.inner.set_terminal_mode(true);
    }
    fn poll_hybrid_probe(&mut self) -> io::Result<()> {
        if self.probe.is_some() {
            match self.poll_probe() {
                Ok(true) => {
                    self.late_ppp = true;
                    return Err(io::Error::other("late hybrid PPP selection"));
                }
                Ok(false) => {}
                Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
    fn client_dsr(&mut self) -> Option<bool> { self.inner.client_dsr() }
    fn client_baud(&mut self) -> Option<u32> { self.inner.client_baud() }
    fn enable_sip_ppp_pacing(&mut self) -> Option<u32> { self.inner.enable_sip_ppp_pacing() }
    fn sip_ppp_bps(&self) -> Option<u32> { self.inner.sip_ppp_bps() }
    fn set_carrier(&mut self, active: bool) { self.inner.set_carrier(active); }
    fn send_result(&mut self, code: u8) -> io::Result<()> { self.inner.send_result(code) }
    fn set_line_rate(&mut self, rate: Option<u32>) { self.inner.set_line_rate(rate); }
    fn connect_reply(&mut self) -> String { String::new() }
}
impl Drop for ConnectedPort<'_> {
    fn drop(&mut self) {
        let (a, b) = self.ready.as_mut_slices();
        crate::modem_secret::wipe(a);
        crate::modem_secret::wipe(b);
    }
}

/// Wait for a valid, FCS-checked LCP Configure-Request (or a reply to our
/// probe). Timeout offers the BBS but leaves the same streaming detector
/// active through login.
fn detect_hybrid_ppp(port: &mut ConnectedPort<'_>, stop: &AtomicBool, wait: Duration) -> io::Result<bool> {
    let start = Instant::now();
    let deadline = start + wait;
    let probe_at = start + wait / 4;
    while Instant::now() < deadline && !stop.load(Ordering::Acquire) && !port.disconnected() {
        match port.poll_probe() {
            Ok(true) => {
                port.probe = None;
                return Ok(true);
            }
            Ok(false) => modem_pause(Duration::from_millis(5)),
            Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => {
                modem_pause(Duration::from_millis(5));
            }
            Err(e) => return Err(e),
        }
        let now = Instant::now();
        if now >= probe_at && now < deadline {
            let probe = port.probe.as_mut().expect("active hybrid probe");
            // A passive PPP implementation may wait for the access server's
            // first LCP request (as on the old PPP-only extensions). Nudge
            // a silent peer once, but never send binary to a typing terminal
            // or interrupt a partial inbound frame. The real PPP engine
            // negotiates its own options after protocol selection.
            if !probe.sent_request && probe.frame.len() <= 1 && !probe.discarding
                && port.ready.iter().all(|b| b.is_ascii_whitespace()) {
                let frame = serial_nat::ppp::encode_frame(serial_nat::ppp::PROTO_LCP,
                    &[1, HYBRID_LCP_PROBE_ID, 0, 4], Default::default());
                probe.sent_request = true;
                port.write_all(&frame)?;
                port.flush()?;
            }
        }
    }
    Ok(false)
}

/// Run a PPP session with the profile the dialling table asks for.
///
/// The table describes *what* the session does; the link profile says how
/// fast the line is. Both the serial modem and the SIP modem use this, so
/// the two offer the same proxies, the same shaping and the same bridge.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_ppp_profile(
    port: &mut dyn ModemPort,
    baud_rate: u32,
    profile: crate::dial_plan::PppProfile,
    link_profile: ModemProfile,
    transparent_http_proxy: SocketAddrV4,
    transparent_mail_proxy: Option<MailProxyPorts>,
    service_routing: ServiceRouting,
    browservice_port: Option<u16>,
    policy: serial_nat::egress::EgressPolicy,
    policy_source: Option<(&std::path::Path, bool, Option<&crate::config::AppState>)>,
    hybrid_raw: Option<crate::dial_plan::PppProfile>,
    stop: &AtomicBool,
) -> anyhow::Result<()> {
    // The shaping comes from the modem's link profile; the table only says
    // whether the line is shaped at all.
    let shaped = if profile.shaped {
        LinkProfile::for_modem(link_profile)
    } else {
        None
    };
    if profile.direct_network && !raw_dial_available(&policy) {
        tracing::info!("raw PPP dial refused: no permitted network path");
        port.send_result(7)?;
        return Ok(());
    }
    // A configured policy change while probing must not weaken the dial.
    if profile.direct_network {
        if let Some((dir, retro_only, state)) = policy_source {
            let current = state.map_or(Some(retro_only), |state| state.settings.try_read().ok().map(|settings| settings.retro_services_only));
            if current.is_none_or(|retro_only| serial_nat::egress::EgressPolicy::load(dir, retro_only) != policy) {
                port.send_result(7)?;
                return Ok(());
            }
        }
    }
    // Send CONNECT only once; either replay the detected PPP negotiation or
    // enter the BBS and hand off the same live carrier on its X command.
    let mut connected;
    let port: &mut dyn ModemPort = if hybrid_raw.is_some() {
        let connect = port.connect_reply();
        port.write_all(connect.as_bytes())?;
        port.flush()?;
        connected = ConnectedPort { inner: port, ready: Default::default(),
            probe: Some(HybridPppProbe::new()), late_ppp: false };
        let ppp = detect_hybrid_ppp(&mut connected, stop, HYBRID_PPP_GRACE)?;
        if stop.load(Ordering::Acquire) || connected.disconnected() { return Ok(()); }
        if !ppp {
            let (dir, _, _) = policy_source.ok_or_else(|| anyhow::anyhow!("hybrid call missing BBS data directory"))?;
            // Do not enable terminal-specific DTR/DSR handling until
            // the caller actually authenticates as a terminal user.
            let result = crate::bbs::run_hybrid(&mut connected, baud_rate, dir, stop);
            connected.set_terminal_mode(false);
            connected.probe = None;
            if connected.late_ppp {
                if stop.load(Ordering::Acquire) || connected.disconnected() { return Ok(()); }
                tracing::info!("late hybrid PPP request detected during BBS login");
            } else {
                let Some(remainder) = result? else { return Ok(()); };
                for b in remainder.into_iter().rev() { connected.ready.push_front(b); }
            }
        } else {
            tracing::debug!("hybrid PPP request detected during grace period");
        }
        // The BBS may have been open for hours. Don't start a PPP session
        // using an egress policy snapshot that is no longer authorized.
        if !policy_unchanged(policy_source, &policy) {
            connected.send_result(3)?;
            return Ok(());
        }
        &mut connected
    } else { port };
    let restricted = policy.restricted();
    let intercepted = !profile.direct_network;
    let offline = matches!(policy, serial_nat::egress::EgressPolicy::RetroOnly)
        || matches!(&policy, serial_nat::egress::EgressPolicy::Socks5(pool) if pool.is_empty());
    run_ppp_service_with_policy(
        port,
        baud_rate,
        shaped,
        (intercepted && (restricted || profile.transparent_http_proxy)).then_some(transparent_http_proxy),
        intercepted && (restricted || profile.proxy_8080),
        if intercepted && (profile.transparent_mail_proxy || service_routing.external_mail || offline) {
            transparent_mail_proxy
        } else {
            None
        },
        service_routing,
        profile.direct_network,
        if restricted || profile.direct_network {
            None
        } else {
            browservice_port
        },
        policy,
        policy_source,
        hybrid_raw.map(|raw| if raw.shaped { LinkProfile::for_modem(link_profile) } else { None }),
        stop,
    )
}

/// Run the PPP service for a caller.
///
/// The serial modem and the SIP modem share this one function, so both
/// offer the same proxies, the same link shaping and the same IPv4 bridge.
#[cfg(test)]
pub(crate) fn run_ppp_service(
    port: &mut dyn ModemPort,
    baud_rate: u32,
    profile: Option<LinkProfile>,
    transparent_http_proxy: Option<SocketAddrV4>,
    proxy_8080: bool,
    transparent_mail_proxy: Option<MailProxyPorts>,
    direct_network: bool,
    browservice_port: Option<u16>,
    stop: &AtomicBool,
) -> anyhow::Result<()> {
    run_ppp_service_with_policy(port, baud_rate, profile, transparent_http_proxy, proxy_8080, transparent_mail_proxy, ServiceRouting::default(), direct_network, browservice_port, serial_nat::egress::EgressPolicy::Direct, None, None, stop)
}

pub(crate) fn run_ppp_service_with_policy(
    port: &mut dyn ModemPort,
    baud_rate: u32,
    mut profile: Option<LinkProfile>,
    transparent_http_proxy: Option<SocketAddrV4>,
    proxy_8080: bool,
    transparent_mail_proxy: Option<MailProxyPorts>,
    service_routing: ServiceRouting,
    direct_network: bool,
    browservice_port: Option<u16>,
    egress_policy: serial_nat::egress::EgressPolicy,
    policy_source: Option<(&std::path::Path, bool, Option<&crate::config::AppState>)>,
    hybrid_raw: Option<Option<LinkProfile>>,
    stop: &AtomicBool,
) -> anyhow::Result<()> {
    let mut config = BridgeConfig::default();
    config.link_mode = LinkMode::Ppp;
    config.guest_ip = Ipv4Addr::new(10, 3, 3, 7);
    config.gateway_ip = Ipv4Addr::new(10, 3, 3, 1);
    config.mtu = 1500;
    config.transparent_http_proxy = transparent_http_proxy;
    config.transparent_http_proxy_8080 = proxy_8080;
    config.transparent_mail_proxy = transparent_mail_proxy;
    config.service_routing = service_routing;
    config.direct_network = direct_network;
    let mut browservice_port = if egress_policy.restricted() { None } else { browservice_port };
    let initial_policy = egress_policy.clone();
    let mut policy_checked = Instant::now();
    config.egress_policy = egress_policy;
    config.verbose = std::env::var_os("RETROWEB_PPP_DEBUG").is_some();
    if direct_network {
        tracing::info!("PPP raw-network dial profile selected; proxy interception disabled");
    }
    if let Some(ports) = transparent_mail_proxy {
        tracing::info!(
            smtp = ?ports.smtp,
            pop3 = ?ports.pop3,
            imap = ?ports.imap,
            "PPP plaintext mail-port interception enabled"
        );
    }
    let mut bridge = Bridge::new(config)?;
    bridge.set_browservice_port(browservice_port);
    if hybrid_raw.is_some() { bridge.enable_ppp_pap_routing(); }
    let session_started = Instant::now();
    if let Some(bps) = port.sip_ppp_bps() {
        bridge.set_sip_window_members(1, profile.map_or(bps, |p| p.down_bps.min(bps)), session_started);
    }
    let mut no_ip_warning_logged = false;
    let connect = port.connect_reply();
    port.write_all(connect.as_bytes())?;
    port.flush()?;
    tracing::info!(result = %connect.trim(), "modem entered PPP data mode");

    let mut simulate = profile.is_some();
    let mut up_profile = profile;
    let mut down_profile = profile.map(|mut p| { p.up_bps = p.down_bps; p });
    let mut rx_frames = PppFrameShaper::new();
    let mut tx_frames = PppFrameShaper::new();
    let mut serial_pacing = false;
    let mut sip_pacing = false;
    let mut input = [0u8; 2048];
    let mut lcp_was_up = false;
    let mut ip_was_up = false;
    let mut multilink_probe = crate::modem_multilink::Probe::new();

    tracing::info!(
        baud_rate,
        ?profile,
        "PPP serial data mode started"
    );
    loop {
        if stop.load(Ordering::Acquire) {
            return Ok(());
        }
        let now = Instant::now();
        if policy_checked.elapsed() >= Duration::from_secs(1) {
            policy_checked = now;
            if let Some((dir, retro_only, state)) = policy_source {
                let retro_only = match state {
                    Some(state) => match state.settings.try_read() {
                        Ok(settings) if ppp_service_routing(&settings) == service_routing => settings.retro_services_only,
                        _ => return Ok(()),
                    },
                    None => retro_only,
                };
                if serial_nat::egress::EgressPolicy::load(dir, retro_only) != initial_policy { return Ok(()); }
            }
        }
        let mut pending_from_client = rx_frames.take_ready(now);
        if !pending_from_client.is_empty() {
            bridge.feed_serial_bytes(&pending_from_client, now);
            if hybrid_raw.is_some() { crate::modem_secret::wipe(&mut pending_from_client); }
        }

        if let Some(raw) = bridge.ppp().and_then(|p| p.pending_pap_route()) {
            let mut accept = true;
            if raw && !bridge.config().direct_network {
                accept = raw_dial_available(&initial_policy) && policy_unchanged(policy_source, &initial_policy);
                if accept {
                    if let Err(err) = bridge.select_raw_ppp_route() {
                        tracing::warn!(%err, "could not initialize hybrid raw PPP bridge");
                        accept = false;
                    }
                }
                if accept {
                    profile = hybrid_raw.flatten();
                    browservice_port = None;
                    simulate = profile.is_some();
                    up_profile = profile;
                    down_profile = profile.map(|mut p| { p.up_bps = p.down_bps; p });
                    tracing::info!("hybrid PPP selected raw networking");
                }
            }
            bridge.complete_ppp_pap_route(accept, now);
            if !accept {
                port.write_all(&bridge.take_tx_bytes())?;
                port.flush()?;
                port.send_result(3)?;
                return Ok(());
            }
        }

        if let Some(bps) = port.sip_ppp_bps() {
            bridge.set_sip_window_members(1, profile.map_or(bps, |p| p.down_bps.min(bps)), now);
        }
        bridge.poll_network(now);
        if !serial_pacing && bridge.needs_serial_pacing() {
            serial_pacing = true;
            tracing::info!("PPP adaptive serial pacing enabled");
            if let Some(bps) = port.enable_sip_ppp_pacing() {
                sip_pacing = true;
                let effective_bps = profile.map_or(bps, |p| p.down_bps.min(bps));
                let rto = bridge.enable_sip_tcp_pacing(effective_bps, now);
                tracing::info!(bps, effective_bps, tcp_retry_ms = rto.as_millis() as u64,
                    "PPP adaptive SIP data pacing enabled");
            } else {
                bridge.protect_serial_after_stall();
            }
        }
        let lcp_is_up = bridge.ppp().is_some_and(|ppp| ppp.is_lcp_up());
        if lcp_is_up {
            if !lcp_was_up {
                tracing::info!(elapsed_ms = session_started.elapsed().as_millis() as u64, "PPP LCP negotiated");
            }
            lcp_was_up = true;
        }
        let ip_is_up = bridge.ppp().is_some_and(|ppp| ppp.is_ip_up());
        if !ip_is_up
            && !no_ip_warning_logged
            && session_started.elapsed() >= Duration::from_secs(15)
        {
            tracing::warn!(
                ppp_stats = ?bridge.ppp_stats(),
                "PPP session has not negotiated an IP address after 15 seconds; set RETROWEB_PPP_DEBUG=1 for LCP/IPCP option traces"
            );
            no_ip_warning_logged = true;
        }
        if ip_is_up && !ip_was_up {
            let address = bridge.ppp().and_then(|ppp| ppp.assigned_guest_ip());
            tracing::info!(?address, elapsed_ms = session_started.elapsed().as_millis() as u64, "PPP LCP/IPCP negotiated; forwarding IPv4 packets");
            ip_was_up = true;
        }

        if bridge.has_tx_bytes() {
            let bytes = bridge.take_tx_bytes();
            tx_frames.push_bytes(
                &bytes,
                Instant::now(),
                down_profile,
                simulate,
                browservice_port, false,
            );
        }
        let pending_to_client = tx_frames.take_ready(Instant::now());
        if !pending_to_client.is_empty() {
            if serial_pacing && !sip_pacing && pending_to_client.len() > 512 {
                for (i, chunk) in pending_to_client.chunks(512).enumerate() {
                    if i != 0 {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    port.write_all(chunk)?;
                }
            } else {
                port.write_all(&pending_to_client)?;
            }
            port.flush()?;
        }

        let peer_terminated = lcp_was_up
            && bridge
                .ppp()
                .is_some_and(|ppp| ppp.lcp_state() == CpState::Closed);
        if peer_terminated {
            let echo_timeout = bridge.ppp().is_some_and(|ppp| ppp.lcp_echo_timed_out());
            if let Some(stats) = bridge.ppp_stats() {
                if echo_timeout {
                    tracing::warn!(
                        ?stats,
                        "PPP peer stopped answering LCP echo probes; disconnecting modem session"
                    );
                } else {
                    tracing::info!(?stats, "PPP peer terminated the session");
                }
            }
            port.send_result(3)?;
            return Ok(());
        }

        match port.read(&mut input) {
            Ok(0) => {}
            Ok(n) => {
                if !ip_was_up {
                    if let Some(frames) = multilink_probe.inspect(&input[..n]) {
                        crate::modem_secret::wipe(&mut input[..n]);
                        // Only an explicit peer MRRU option switches to MLPPP.
                        // A bundle is scoped to the exact service/NAT policy.
                        let choose = |username: &[u8], mut bridge: Bridge| -> anyhow::Result<_> {
                            let mut selected_profile = profile;
                            let mut viewport = browservice_port;
                            if let Some(raw_profile) = hybrid_raw.filter(|_| username.eq_ignore_ascii_case(b"noproxy")) {
                                anyhow::ensure!(raw_dial_available(&initial_policy) && policy_unchanged(policy_source, &initial_policy),
                                    "raw multilink has no permitted egress path");
                                bridge = bridge.raw_ppp_bridge()?;
                                selected_profile = raw_profile;
                                viewport = None;
                            }
                            let scope = format!("{:?}|{:?}|{:?}|{:?}|{:?}",
                                policy_source.map(|(dir, _, _)| dir), bridge.config(),
                                selected_profile, viewport, initial_policy);
                            Ok((bridge, scope, selected_profile))
                        };
                        let valid = || {
                            if let Some((dir, retro_only, state)) = policy_source {
                                let retro_only = match state {
                                    Some(state) => match state.settings.try_read() {
                                        Ok(settings) => settings.retro_services_only,
                                        Err(_) => return false,
                                    },
                                    None => retro_only,
                                };
                                serial_nat::egress::EgressPolicy::load(dir, retro_only) == initial_policy
                            } else { true }
                        };
                        return crate::modem_multilink::serve_inbound(
                            port, bridge, frames, profile, choose, valid, stop);
                    }
                }
                // PAP/LCP frames must not sit in the data shaping queue or
                // retain credentials. Before IPCP, feed hybrid control directly.
                if hybrid_raw.is_some() && !ip_was_up {
                    bridge.feed_serial_bytes(&input[..n], Instant::now());
                    crate::modem_secret::wipe(&mut input[..n]);
                    continue;
                }
                rx_frames.push_bytes(
                    &input[..n],
                    Instant::now(),
                    up_profile,
                    simulate,
                    browservice_port, true,
                );
                if hybrid_raw.is_some() { crate::modem_secret::wipe(&mut input[..n]); }
            }
            Err(err) if err.kind() == io::ErrorKind::TimedOut => {}
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err.into()),
        }
    }
}

struct PppFrameShaper {
    partial: Vec<u8>,
    queue: LinkQueue,
}
impl PppFrameShaper {
    fn new() -> Self {
        let seed=SystemTime::now().duration_since(UNIX_EPOCH).map(|d|d.as_nanos() as u64).unwrap_or(0x9e37_79b9_7f4a_7c15) ^ u64::from(std::process::id());
        Self{partial:Vec::with_capacity(2048),queue:LinkQueue::new(seed)}
    }
    fn push_bytes(&mut self,bytes:&[u8],now:Instant,profile:Option<LinkProfile>,shape:bool,browservice_port:Option<u16>,from_guest:bool) {
        for &byte in bytes {
            if self.partial.is_empty() { if byte==0x7e {self.partial.push(byte);} continue; }
            if byte==0x7e {
                if self.partial.len()==1 {continue;}
                self.partial.push(byte);
                let frame=std::mem::replace(&mut self.partial,vec![0x7e]);
                let data=is_ipv4_ppp_frame(&frame);
                let bypass = browservice_port.is_some_and(|port| is_viewport_ppp_frame(&frame, port, from_guest));
                self.queue.push(frame,now,if shape {profile} else {None},data && !bypass);
            } else if self.partial.len()<8192 {self.partial.push(byte);} else {crate::modem_secret::wipe(&mut self.partial);self.partial.clear();}
        }
    }
    fn take_ready(&mut self,now:Instant)->Vec<u8> {self.queue.take_ready(now)}
}

impl Drop for PppFrameShaper {
    fn drop(&mut self) { crate::modem_secret::wipe(&mut self.partial); }
}

fn is_ipv4_ppp_frame(frame: &[u8]) -> bool {
    if frame.len() < 6 || frame.first() != Some(&0x7e) || frame.last() != Some(&0x7e) {
        return false;
    }
    // Decode only enough asynchronous escapes to inspect the PPP header.
    let mut header = [0u8; 4];
    let mut length = 0usize;
    let mut escaped = false;
    for &byte in &frame[1..frame.len() - 1] {
        let decoded = if escaped {
            escaped = false;
            byte ^ 0x20
        } else if byte == 0x7d {
            escaped = true;
            continue;
        } else {
            byte
        };
        header[length] = decoded;
        length += 1;
        if length == header.len() {
            break;
        }
    }
    let body = &header[..length];
    let offset = if body.starts_with(&[0xff, 0x03]) {
        2
    } else {
        0
    };
    if body.get(offset).is_some_and(|byte| byte & 1 == 1) {
        return u16::from(body[offset]) == PROTO_IPV4;
    }
    if body.len() < offset + 2 {
        return false;
    }
    u16::from_be_bytes([body[offset], body[offset + 1]]) == PROTO_IPV4
}

// Only validated, unfragmented IPv4 TCP packets in the relevant direction are
// exempt. serial-nat itself rejects fragments. Do not exempt all traffic merely
// because a guest happens to use the viewport port as its local source port.
fn is_viewport_ppp_frame(frame: &[u8], port: u16, from_guest: bool) -> bool {
    if frame.len() < 6 || frame.first() != Some(&0x7e) || frame.last() != Some(&0x7e) { return false; }
    let mut body = Vec::with_capacity(frame.len());
    let mut escaped = false;
    for &b in &frame[1..frame.len()-1] {
        if escaped { body.push(b ^ 0x20); escaped = false; }
        else if b == 0x7d { escaped = true; }
        else { body.push(b); }
    }
    if escaped || !serial_nat::ppp::verify_fcs16(&body) { return false; }
    let mut offset = if body.starts_with(&[0xff, 0x03]) { 2 } else { 0 };
    let proto = match body.get(offset) {
        Some(b) if b & 1 == 1 => { offset += 1; u16::from(*b) },
        Some(_) if body.len() >= offset + 2 => { let p = u16::from_be_bytes([body[offset], body[offset+1]]); offset += 2; p },
        _ => return false,
    };
    if proto != PROTO_IPV4 { return false; }
    let Ok(ip) = serial_nat::ip::Ipv4Packet::parse(&body[offset..]) else { return false; };
    if ip.protocol != serial_nat::ip::PROTO_TCP || ip.payload.len() < 20 { return false; }
    let i = if from_guest { 2 } else { 0 };
    u16::from_be_bytes([ip.payload[i], ip.payload[i+1]]) == port
}

pub(crate) fn find_program_route<'a>(
    routes: &'a [DialProgramRoute],
    dial: &str,
) -> Option<&'a DialProgramRoute> {
    // Built-in PPP dial numbers must never be shadowed by a custom route.
    if matches!(dial.trim(), "1" | "2" | "3" | "4") {
        return None;
    }
    routes
        .iter()
        .find(|route| route.dial_number.trim() == dial.trim() && !route.command.trim().is_empty())
}

fn build_child(command: &str, dial_number: &str) -> Command {
    let mut child = if host_os_label().to_ascii_lowercase().contains("windows") {
        let mut command_line = Command::new("cmd.exe");
        command_line.arg("/D").arg("/S").arg("/C").arg(command);
        command_line
    } else {
        let mut command_line = Command::new("/bin/sh");
        command_line.arg("-c").arg(command);
        command_line
    };
    child
        .env("RETROWEB_DIAL_NUMBER", dial_number)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    child
}

pub(crate) fn run_console_dial(port: &mut dyn ModemPort, route: &DialProgramRoute, baud: u32, stop: &AtomicBool) -> anyhow::Result<()> {
    #[cfg(all(feature = "ape", target_os = "linux"))]
    if crate::ape_net::is_windows_host() {
        return crate::modem_windows_console::run(port, &route.command, &route.dial_number, baud, stop);
    }
    #[cfg(unix)]
    { crate::modem_unix_console::run(port, &route.command, &route.dial_number, baud, stop) }
    #[cfg(not(unix))]
    { let _ = (port, route, baud, stop); anyhow::bail!("Console mode is unavailable on this platform") }
}

pub(crate) fn run_program_dial(
    port: &mut dyn ModemPort,
    route: &DialProgramRoute,
    _baud_rate: u32,
    stop: &AtomicBool,
) -> anyhow::Result<()> {
    let mut child: Child = build_child(&route.command, &route.dial_number).spawn()?;
    let mut child_stdin = child
        .stdin
        .take()
        .ok_or_else(|| anyhow::anyhow!("child stdin unavailable"))?;
    let mut child_stdout = child
        .stdout
        .take()
        .ok_or_else(|| anyhow::anyhow!("child stdout unavailable"))?;
    let mut port_writer = port.try_clone_modem_port()?;
    let connect = port.connect_reply();
    port.write_all(connect.as_bytes())?;
    port.flush()?;

    let output_thread = thread::Builder::new()
        .name("retroweb-dial-program-output".into())
        .spawn(move || -> std::io::Result<()> {
            let mut bytes = [0u8; 1024];
            loop {
                match child_stdout.read(&mut bytes) {
                    Ok(0) => return Ok(()),
                    Ok(n) => port_writer.write_all(&bytes[..n])?,
                    Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(err) => return Err(err),
                }
            }
        })?;

    let mut to_child = [0u8; 1024];
    let mut serial_error = None;
    let mut stopped = false;
    loop {
        if stop.load(Ordering::Acquire) {
            stopped = true;
            break;
        }
        match port.read(&mut to_child) {
            Ok(0) => {}
            Ok(n) => {
                if let Err(err) = child_stdin.write_all(&to_child[..n]) {
                    serial_error = Some(err);
                    break;
                }
                let _ = child_stdin.flush();
            }
            Err(err) if err.kind() == std::io::ErrorKind::TimedOut => {}
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => {
                serial_error = Some(err);
                break;
            }
        }
        if child.try_wait()?.is_some() {
            break;
        }
    }
    drop(child_stdin);
    if serial_error.is_some() || stopped {
        let _ = child.kill();
    }
    let _ = child.wait();
    let output_result = output_thread
        .join()
        .map_err(|_| anyhow::anyhow!("child output thread panicked"))?;
    if let Err(err) = output_result {
        tracing::debug!(%err, "dial program output ended");
    }
    if let Some(err) = serial_error {
        return Err(err.into());
    }
    if stopped {
        return Ok(());
    }
    port.send_result(3)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        find_program_route, is_ipv4_ppp_frame, run_program_dial, Bridge, BridgeConfig, LinkMode,
        PppFrameShaper, SerialPortAdapter,
    };
    use crate::config::DialProgramRoute;

    #[test]
    fn raw_dials_return_busy_without_permitted_proxy_and_connect_when_available() {
        use super::{run_ppp_profile, ModemPort};
        use crate::dial_plan::PppProfile;
        use serial_nat::egress::EgressPolicy;
        use std::{io::{self, Read, Write}, net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener}, sync::atomic::AtomicBool, time::Duration};

        #[derive(Default)]
        struct RecordingPort(Vec<u8>);
        impl Read for RecordingPort {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> { Ok(0) }
        }
        impl Write for RecordingPort {
            fn write(&mut self, data: &[u8]) -> io::Result<usize> { self.0.extend_from_slice(data); Ok(data.len()) }
            fn flush(&mut self) -> io::Result<()> { Ok(()) }
        }
        impl ModemPort for RecordingPort {
            fn try_clone_modem_port(&self) -> io::Result<Box<dyn ModemPort>> { Err(io::Error::from(io::ErrorKind::Unsupported)) }
        }

        let unavailable = TcpListener::bind("127.0.0.1:0").unwrap();
        let SocketAddr::V4(dead) = unavailable.local_addr().unwrap() else { unreachable!() };
        drop(unavailable);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let SocketAddr::V4(working) = listener.local_addr().unwrap() else { unreachable!() };
        let server = std::thread::spawn(move || {
            // One availability probe for each raw profile; no guest data.
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                let mut greeting = [0; 3];
                stream.read_exact(&mut greeting).unwrap();
                assert_eq!(greeting, [5,1,0]);
                stream.write_all(&[5,0]).unwrap();
                let mut request = [0; 10];
                stream.read_exact(&mut request).unwrap();
                assert_eq!(request, [5,1,0,1,1,1,1,1,1,187]);
                stream.write_all(&[5,0,0,1,127,0,0,1,0,0]).unwrap();
            }
        });
        let link = crate::config::RuntimeSettings::from_config(&crate::config::Config::default()).modem_link_profile;
        let local = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 8080);
        // Stop immediately after CONNECT: admission and result codes, not a modem session.
        let stop = AtomicBool::new(true);
        for profile in [PppProfile::raw_shaped(), PppProfile::raw_unshaped()] {
            for (policy, expected) in [
                (EgressPolicy::RetroOnly, b"\r\nBUSY\r\n".as_slice()),
                (EgressPolicy::Socks5(vec![]), b"\r\nBUSY\r\n"),
                (EgressPolicy::Socks5(vec![dead]), b"\r\nBUSY\r\n"),
                (EgressPolicy::Socks5(vec![dead, working]), b"\r\nCONNECT\r\n"),
                (EgressPolicy::Direct, b"\r\nCONNECT\r\n"),
            ] {
                let mut port = RecordingPort::default();
                run_ppp_profile(&mut port, 115200, profile, link, local, None, Default::default(), Some(88),
                    policy, None, None, &stop).unwrap();
                assert_eq!(port.0, expected);
            }
        }
        server.join().unwrap();
        // Existing transparent profiles still accept calls in no-sites mode.
        for profile in [PppProfile::full_shaped(), PppProfile::transparent_only()] {
            let mut port = RecordingPort::default();
            run_ppp_profile(&mut port, 115200, profile, link, local, None, Default::default(), Some(88),
                EgressPolicy::RetroOnly, None, None, &stop).unwrap();
            assert_eq!(port.0, b"\r\nCONNECT\r\n");
        }
    }

    #[test]
    fn hybrid_detects_valid_lcp_and_replays_early_bytes() {
        use super::*;
        use serial_nat::ppp::{encode_frame, PROTO_LCP};
        struct Port(std::io::Cursor<Vec<u8>>);
        impl Read for Port { fn read(&mut self, b: &mut [u8]) -> io::Result<usize> { self.0.read(b) } }
        impl Write for Port {
            fn write(&mut self, b: &[u8]) -> io::Result<usize> { Ok(b.len()) }
            fn flush(&mut self) -> io::Result<()> { Ok(()) }
        }
        impl ModemPort for Port {
            fn try_clone_modem_port(&self) -> io::Result<Box<dyn ModemPort>> { Err(io::ErrorKind::Unsupported.into()) }
        }
        let mut data = b"\r".to_vec();
        data.extend(encode_frame(PROTO_LCP, &[1, 1, 0, 4], Default::default()));
        for (input, expected) in [(data, true), (b"Hello ~ world\r".to_vec(), false)] {
            let mut p = Port(std::io::Cursor::new(input.clone()));
            let mut connected = ConnectedPort { inner: &mut p, ready: Default::default(), probe: Some(HybridPppProbe::new()), late_ppp: false };
            assert_eq!(detect_hybrid_ppp(&mut connected, &AtomicBool::new(false), Duration::from_millis(20)).unwrap(), expected);
            let mut replay = vec![0; input.len()];
            connected.read_exact(&mut replay).unwrap();
            assert_eq!(input, replay);
            assert!(connected.connect_reply().is_empty());
        }
    }

    #[test]
    fn hybrid_late_lcp_takes_over_bbs_login_without_hangup_or_echo() {
        use super::*;
        use serial_nat::ppp::{encode_frame, PROTO_LCP};
        struct Port {
            first: Option<Vec<u8>>,
            second: Option<Vec<u8>>,
            output: Vec<u8>,
            terminal_mode: bool,
        }
        impl Read for Port {
            fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
                let chunk = self.first.take().or_else(|| {
                    // Simulate a slow RAS client that finishes sending its
                    // LCP only after the BBS has begun its login screen.
                    if self.output.windows(b"Choice: ".len()).any(|x| x == b"Choice: ") {
                        self.second.take()
                    } else { None }
                });
                if let Some(chunk) = chunk {
                    b[..chunk.len()].copy_from_slice(&chunk);
                    Ok(chunk.len())
                } else {
                    Err(io::ErrorKind::WouldBlock.into())
                }
            }
        }
        impl Write for Port {
            fn write(&mut self, b: &[u8]) -> io::Result<usize> {
                self.output.extend_from_slice(b);
                Ok(b.len())
            }
            fn flush(&mut self) -> io::Result<()> { Ok(()) }
        }
        impl ModemPort for Port {
            fn try_clone_modem_port(&self) -> io::Result<Box<dyn ModemPort>> { Err(io::ErrorKind::Unsupported.into()) }
            fn set_terminal_mode(&mut self, enabled: bool) { self.terminal_mode = enabled; }
        }
        let dir = std::env::temp_dir().join(format!("retroweb-late-hybrid-{}-{}",
            std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        crate::bbs::seed_bbs_files(&dir).unwrap();
        std::fs::write(dir.join("bbs/settings.toml"), "default_display = \"text\"\nbanner_delay_ms = 0\n").unwrap();
        let lcp = encode_frame(PROTO_LCP, &[1, 25, 0, 4], Default::default());
        let split = lcp.len()/2;
        let mut p = Port { first: Some(lcp[..split].to_vec()), second: Some(lcp[split..].to_vec()),
            output: Vec::new(), terminal_mode: false };
        let mut connected = ConnectedPort { inner: &mut p, ready: Default::default(),
            probe: Some(HybridPppProbe::new()), late_ppp: false };
        let stop = AtomicBool::new(false);
        assert!(!detect_hybrid_ppp(&mut connected, &stop, Duration::from_millis(30)).unwrap());
        assert!(connected.ready.is_empty(), "partial PPP header leaked to BBS");
        let result = crate::bbs::run_hybrid(&mut connected, 57600, &dir, &stop);
        assert!(result.is_err());
        assert!(connected.late_ppp);
        connected.probe = None;
        let mut replay = vec![0; lcp.len()];
        connected.read_exact(&mut replay).unwrap();
        assert_eq!(lcp, replay, "late PPP must replay the complete request");
        drop(connected);
        assert!(!p.terminal_mode);
        assert!(p.output.windows(b"Choice: ".len()).any(|x| x == b"Choice: "));
        assert!(!p.output.windows(b"NO CARRIER".len()).any(|x| x == b"NO CARRIER"));
        assert!(!p.output.contains(&0xff), "PPP bytes were echoed into login");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn hybrid_passive_ppp_caller_can_answer_server_probe() {
        use super::*;
        use serial_nat::ppp::{encode_frame, PROTO_LCP};
        struct Port { output: Vec<u8>, answer: Option<Vec<u8>> }
        impl Read for Port {
            fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
                if self.output.is_empty() { return Err(io::ErrorKind::WouldBlock.into()); }
                let Some(answer) = self.answer.take() else { return Err(io::ErrorKind::WouldBlock.into()); };
                b[..answer.len()].copy_from_slice(&answer);
                Ok(answer.len())
            }
        }
        impl Write for Port {
            fn write(&mut self, b: &[u8]) -> io::Result<usize> { self.output.extend_from_slice(b); Ok(b.len()) }
            fn flush(&mut self) -> io::Result<()> { Ok(()) }
        }
        impl ModemPort for Port {
            fn try_clone_modem_port(&self) -> io::Result<Box<dyn ModemPort>> { Err(io::ErrorKind::Unsupported.into()) }
        }
        let reply = encode_frame(PROTO_LCP, &[2, HYBRID_LCP_PROBE_ID, 0, 4], Default::default());
        let mut p = Port { output: Vec::new(), answer: Some(reply.clone()) };
        let mut connected = ConnectedPort { inner: &mut p, ready: Default::default(),
            probe: Some(HybridPppProbe::new()), late_ppp: false };
        assert!(detect_hybrid_ppp(&mut connected, &AtomicBool::new(false), Duration::from_millis(100)).unwrap());
        let mut replay = vec![0; reply.len()];
        connected.read_exact(&mut replay).unwrap();
        assert_eq!(replay, reply);
        drop(connected);
        assert_eq!(p.output, encode_frame(PROTO_LCP, &[1, HYBRID_LCP_PROBE_ID, 0, 4], Default::default()));
    }

    #[test]
    fn hybrid_invalid_lcp_does_not_select_ppp_or_leak_into_login() {
        use super::*;
        use serial_nat::ppp::{encode_frame, PROTO_LCP};
        let mut probe = HybridPppProbe::new();
        let mut invalid = encode_frame(PROTO_LCP, &[1, 1, 0, 4], Default::default());
        invalid[4] ^= 1;
        let mut ready = std::collections::VecDeque::new();
        assert!(!probe.feed(&invalid, &mut ready));
        assert!(ready.is_empty());
        let lcp = encode_frame(PROTO_LCP, &[1, 2, 0, 4], Default::default());
        assert!(probe.feed(&lcp, &mut ready));
        assert_eq!(ready.into_iter().collect::<Vec<_>>(), lcp);
    }

    #[test]
    fn hybrid_pap_selects_policy_before_ipcp() {
        use super::*;
        use serial_nat::ppp::{encode_frame, PppDecoder, PROTO_LCP, PROTO_IPCP, PROTO_PAP};
        let now = Instant::now();
        for (username, raw, allowed) in [
            ("ordinary", false, true), ("noproxy", true, true), ("noproxy", true, false),
        ] {
            let mut cfg = BridgeConfig::default();
            cfg.link_mode = LinkMode::Ppp;
            cfg.transparent_http_proxy = Some("127.0.0.1:8080".parse().unwrap());
            cfg.transparent_http_proxy_8080 = true;
            cfg.egress_policy = if allowed { serial_nat::egress::EgressPolicy::Direct } else { serial_nat::egress::EgressPolicy::RetroOnly };
            let mut b = Bridge::new(cfg).unwrap();
            b.enable_ppp_pap_routing();
            b.poll_network(now);
            let mut decoder = PppDecoder::new(2048);
            let request = decoder.push_bytes(&b.take_tx_bytes()).remove(0);
            assert_eq!(request.protocol, PROTO_LCP);
            assert!(request.payload.windows(4).any(|w| w == [3, 4, 0xc0, 0x23]));
            let mut ack = request.payload; ack[0] = 2;
            b.feed_serial_bytes(&encode_frame(PROTO_LCP, &[1, 42, 0, 4], Default::default()), now);
            b.feed_serial_bytes(&encode_frame(PROTO_LCP, &ack, Default::default()), now);
            let frames = decoder.push_bytes(&b.take_tx_bytes());
            assert!(b.ppp().unwrap().is_lcp_up());
            assert!(!frames.iter().any(|f| f.protocol == PROTO_IPCP));
            b.feed_serial_bytes(&encode_frame(PROTO_IPCP, &[1, 3, 0, 4], Default::default()), now);
            assert!(b.take_tx_bytes().is_empty());
            let mut pap = vec![1, 7, 0, 0, username.len() as u8];
            pap.extend_from_slice(username.as_bytes());
            pap.extend_from_slice(&[3, b'a', b'b', b'c']);
            pap[2..4].copy_from_slice(&((5 + username.len() + 4) as u16).to_be_bytes());
            b.feed_serial_bytes(&encode_frame(PROTO_PAP, &pap, Default::default()), now);
            assert_eq!(b.ppp().unwrap().pending_pap_route(), Some(raw));
            assert!(b.take_tx_bytes().is_empty());
            let accept = !raw || raw_dial_available(&b.config().egress_policy);
            if raw && accept { b.select_raw_ppp_route().unwrap(); }
            b.complete_ppp_pap_route(accept, now);
            let frames = decoder.push_bytes(&b.take_tx_bytes());
            assert!(frames.iter().any(|f| f.protocol == PROTO_PAP && f.payload[0] == if allowed { 2 } else { 3 }));
            assert_eq!(frames.iter().any(|f| f.protocol == PROTO_IPCP), allowed);
            assert_eq!(b.config().direct_network, raw && allowed);
            assert_eq!(b.config().transparent_http_proxy.is_none(), raw && allowed);
        }
    }

    #[test]
    fn ppp_service_emits_connect_and_finishes_lcp_ipcp_handshake() {
        ppp_service_handshake(false);
    }

    #[test]
    fn hybrid_ppp_retains_legacy_clients_that_decline_pap() {
        ppp_service_handshake(true);
    }

    fn ppp_service_handshake(hybrid: bool) {
        use super::{run_ppp_profile, ModemProfile};
        use crate::dial_plan::PppProfile;
        use crate::modem_runtime::{run_ppp_service, ModemPort};
        use serial_nat::ppp::{PppConfig, PppSession};
        use std::collections::VecDeque;
        use std::io::{self, Read, Write};
        use std::net::{Ipv4Addr, SocketAddrV4};
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        struct ChannelPort {
            incoming: Receiver<Vec<u8>>,
            outgoing: Sender<Vec<u8>>,
            pending: VecDeque<u8>,
        }
        impl Read for ChannelPort {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                if self.pending.is_empty() {
                    match self.incoming.recv_timeout(Duration::from_millis(20)) {
                        Ok(bytes) => self.pending.extend(bytes),
                        Err(RecvTimeoutError::Timeout) => {
                            return Err(io::Error::from(io::ErrorKind::TimedOut));
                        }
                        Err(RecvTimeoutError::Disconnected) => return Ok(0),
                    }
                }
                let count = buffer.len().min(self.pending.len());
                for slot in &mut buffer[..count] {
                    *slot = self.pending.pop_front().unwrap();
                }
                Ok(count)
            }
        }
        impl Write for ChannelPort {
            fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
                self.outgoing
                    .send(buffer.to_vec())
                    .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
                Ok(buffer.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        impl ModemPort for ChannelPort {
            fn try_clone_modem_port(&self) -> io::Result<Box<dyn ModemPort>> {
                Err(io::Error::from(io::ErrorKind::Unsupported))
            }
        }

        let (peer_to_service_tx, peer_to_service_rx) = mpsc::channel();
        let (service_to_peer_tx, service_to_peer_rx) = mpsc::channel();
        let mut service_port = ChannelPort {
            incoming: peer_to_service_rx,
            outgoing: service_to_peer_tx,
            pending: VecDeque::new(),
        };
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let worker = std::thread::spawn(move || {
            if hybrid {
                return run_ppp_profile(&mut service_port, 115_200,
                    PppProfile::full_shaped(), ModemProfile::Unlimited,
                    SocketAddrV4::new(Ipv4Addr::LOCALHOST, 8080), None, Default::default(), None,
                    serial_nat::egress::EgressPolicy::Direct, None,
                    Some(PppProfile::raw_shaped()), &worker_stop);
            }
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
                peer_to_service_tx
                    .send(std::mem::take(&mut client_tx))
                    .expect("send client PPP frames");
            }
            match service_to_peer_rx.recv_timeout(Duration::from_millis(30)) {
                Ok(bytes) => {
                    output.extend_from_slice(&bytes);
                    client.feed_bytes(&bytes, now, &mut client_tx);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => panic!("PPP service stopped unexpectedly"),
            }
        }
        assert!(
            output
                .windows(b"CONNECT\r\n".len())
                .any(|window| window == b"CONNECT\r\n"),
            "missing CONNECT speed result in {output:?}"
        );
        assert!(client.is_ip_up(), "client did not finish PPP negotiation");
        assert_eq!(output.windows(b"CONNECT\r\n".len()).filter(|w| *w == b"CONNECT\r\n").count(), 1);
        stop.store(true, Ordering::Release);
        worker
            .join()
            .expect("PPP service thread panicked")
            .expect("PPP service failed");
    }

    #[test]
    fn ppp_bridge_negotiates_lcp_and_ipcp_with_a_peer() {
        use serial_nat::ppp::{PppConfig, PppSession};
        use std::net::Ipv4Addr;
        use std::time::Instant;

        let mut server_config = BridgeConfig::default();
        server_config.link_mode = LinkMode::Ppp;
        let mut bridge = Bridge::new(server_config).expect("PPP bridge creation");
        let mut client = PppSession::new(PppConfig {
            guest_ip: Ipv4Addr::new(10, 3, 3, 1),
            gateway_ip: Ipv4Addr::new(10, 3, 3, 7),
            dns_ip: Ipv4Addr::new(10, 3, 3, 7),
            ..PppConfig::default()
        });
        let now = Instant::now();
        let mut client_tx = Vec::new();

        for _ in 0..16 {
            client.poll(now, &mut client_tx);
            if !client_tx.is_empty() {
                bridge.feed_serial_bytes(&client_tx, now);
                client_tx.clear();
            }
            bridge.poll_network(now);
            let server_tx = bridge.take_tx_bytes();
            if !server_tx.is_empty() {
                client.feed_bytes(&server_tx, now, &mut client_tx);
            }
            if client.is_ip_up() && bridge.ppp().is_some_and(|ppp| ppp.is_ip_up()) {
                break;
            }
        }

        assert!(client.is_ip_up(), "peer failed to finish LCP/IPCP");
        assert!(
            bridge.ppp().unwrap().is_ip_up(),
            "server failed to finish LCP/IPCP"
        );
        assert_eq!(
            bridge.ppp().unwrap().assigned_guest_ip(),
            Some(Ipv4Addr::new(10, 3, 3, 7))
        );

        // Exercise an IPv4/UDP request and reply across the negotiated PPP link
        // using a loopback UDP echo server; this proves packet forwarding rather
        // than only LCP/IPCP negotiation.
        use serial_nat::ip::{build_ipv4_packet, Ipv4Packet, PROTO_UDP};
        use serial_nat::udp::{build_udp_packet, UdpDatagram};
        use std::net::UdpSocket;
        use std::thread;
        use std::time::Duration;

        let echo = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind UDP echo endpoint");
        echo.set_read_timeout(Some(Duration::from_secs(2)))
            .expect("configure UDP echo timeout");
        let echo_addr = echo.local_addr().unwrap();
        let echo_thread = thread::spawn(move || {
            let mut buf = [0u8; 32];
            let (len, peer) = echo
                .recv_from(&mut buf)
                .expect("receive forwarded PPP UDP packet");
            assert_eq!(&buf[..len], b"PPP-IP");
            echo.send_to(b"PPP-OK", peer)
                .expect("send UDP echo response");
        });
        let guest_ip = bridge.ppp().unwrap().assigned_guest_ip().unwrap();
        let udp = build_udp_packet(
            guest_ip,
            Ipv4Addr::LOCALHOST,
            40123,
            echo_addr.port(),
            b"PPP-IP",
        );
        let ip = build_ipv4_packet(guest_ip, Ipv4Addr::LOCALHOST, PROTO_UDP, 7, 64, &udp);
        let mut guest_wire = Vec::new();
        assert!(client.encode_ipv4_into(&ip, &mut guest_wire));
        bridge.feed_serial_bytes(&guest_wire, Instant::now());

        let mut echoed = false;
        for _ in 0..100 {
            bridge.poll_network(Instant::now());
            let wire = bridge.take_tx_bytes();
            if !wire.is_empty() {
                let packets = client.feed_bytes(&wire, Instant::now(), &mut client_tx);
                for packet in packets {
                    if let Ok(packet) = Ipv4Packet::parse(&packet) {
                        if packet.protocol == PROTO_UDP {
                            if let Some(datagram) =
                                UdpDatagram::parse(packet.src, packet.dst, packet.payload)
                            {
                                echoed = datagram.payload == b"PPP-OK";
                            }
                        }
                    }
                }
            }
            if echoed {
                break;
            }
            super::modem_pause(Duration::from_millis(5));
        }
        echo_thread.join().expect("UDP echo server panicked");
        assert!(
            echoed,
            "UDP response did not return through PPP to the guest"
        );
    }

    #[test]
    fn ppp_shaper_delays_ipv4_and_bypasses_control_frames() {
        use serial_nat::ppp::{encode_frame, EncodeOptions, PROTO_IPV4, PROTO_LCP};
        use std::time::{Duration, Instant};

        let now = Instant::now();
        let ipv4 = encode_frame(PROTO_IPV4, &[0x45, 0, 0, 20], EncodeOptions::default());
        let lcp = encode_frame(PROTO_LCP, &[1, 1, 0, 4], EncodeOptions::default());
        assert!(is_ipv4_ppp_frame(&ipv4));
        assert!(!is_ipv4_ppp_frame(&lcp));

        let mut shaper = PppFrameShaper::new();
        shaper.push_bytes(&ipv4, now, crate::modem_link::LinkProfile::for_modem(crate::throttle::ModemProfile::V90_56k), true, None, true);
        shaper.push_bytes(&lcp, now, crate::modem_link::LinkProfile::for_modem(crate::throttle::ModemProfile::V90_56k), true, None, true);
        assert_eq!(shaper.take_ready(now), lcp, "LCP control frames bypass shaping");
        assert_eq!(shaper.take_ready(now + Duration::from_secs(2)), ipv4, "IPv4 is delayed but delivered");
    }

    #[test]
    fn viewport_frames_bypass_shaping_in_both_directions_without_overtaking_each_other() {
        use serial_nat::ppp::{encode_frame, EncodeOptions, PROTO_IPV4};
        use serial_nat::ip::{build_ipv4_packet, PROTO_TCP, PROTO_UDP};
        use serial_nat::tcp::{build_tcp_segment, TcpBuildArgs, FLAG_ACK};
        use std::time::{Duration, Instant};
        let a = std::net::Ipv4Addr::new(10,3,3,7); let b = std::net::Ipv4Addr::new(198,18,0,1);
        let make = |src, dst, source, dest, opts| {
            let tcp=build_tcp_segment(TcpBuildArgs{src_ip:src,dst_ip:dst,src_port:source,dst_port:dest,seq:0,ack:0,flags:FLAG_ACK,window:4096,mss:None,payload:b"test"});
            encode_frame(PROTO_IPV4,&build_ipv4_packet(src,dst,PROTO_TCP,7,64,&tcp),opts)
        };
        let opts=EncodeOptions{acfc:true,pfc:true,..EncodeOptions::default()};
        let up=make(a,b,12345,88,opts); let down=make(b,a,88,12345,EncodeOptions::default());
        let other=make(a,b,88,80,opts);
        assert!(super::is_viewport_ppp_frame(&up,88,true));
        assert!(!super::is_viewport_ppp_frame(&up,88,false));
        assert!(super::is_viewport_ppp_frame(&down,88,false));
        assert!(!super::is_viewport_ppp_frame(&other,88,true));
        assert!(!super::is_viewport_ppp_frame(&up,89,true));
        let udp=encode_frame(PROTO_IPV4,&build_ipv4_packet(a,b,PROTO_UDP,4,64,&[0;24]),opts);
        assert!(!super::is_viewport_ppp_frame(&udp,88,true));
        assert!(!super::is_viewport_ppp_frame(&up[..up.len()-2],88,true));
        let p=crate::modem_link::LinkProfile::for_modem(crate::throttle::ModemProfile::Bell9600);
        let now=Instant::now();let mut q=PppFrameShaper::new();
        q.push_bytes(&other,now,p,true,Some(88),true);
        q.push_bytes(&up[..5],now,p,true,Some(88),true);
        q.push_bytes(&up[5..],now,p,true,Some(88),true);
        q.push_bytes(&up,now,p,true,Some(88),true);
        assert_eq!(q.take_ready(now),[up.clone(),up.clone()].concat());
        assert_eq!(q.take_ready(now+Duration::from_secs(3)),other);
        let mut q=PppFrameShaper::new();q.push_bytes(&down,now,p,true,Some(88),false);
        assert_eq!(q.take_ready(now),down);
        let mut q=PppFrameShaper::new();q.push_bytes(&up,now,p,true,None,true);
        assert!(q.take_ready(now).is_empty());
        assert_eq!(q.take_ready(now+Duration::from_secs(3)),up);
    }

    #[test]
    fn ppp_dial_numbers_cannot_be_shadowed_by_custom_programs() {
        let routes = vec![
            DialProgramRoute {
                dial_number: "1".into(),
                command: "should-not-run".into(),
                ..Default::default()
            },
            DialProgramRoute {
                dial_number: "2".into(),
                command: "should-not-run".into(),
                ..Default::default()
            },
            DialProgramRoute {
                dial_number: "3".into(),
                command: "should-not-run".into(),
                ..Default::default()
            },
            DialProgramRoute {
                dial_number: "4".into(),
                command: "should-not-run".into(),
                ..Default::default()
            },
            DialProgramRoute {
                dial_number: "555".into(),
                command: "custom-tool".into(),
                ..Default::default()
            },
        ];
        assert!(find_program_route(&routes, "1").is_none());
        assert!(find_program_route(&routes, "2").is_none());
        assert!(find_program_route(&routes, "3").is_none());
        assert!(find_program_route(&routes, "4").is_none());
        assert_eq!(
            find_program_route(&routes, "555").unwrap().command,
            "custom-tool"
        );
    }

    #[test]
    fn empty_custom_commands_are_not_executable_routes() {
        let routes = vec![DialProgramRoute {
            dial_number: "42".into(),
            command: "  ".into(),
            ..Default::default()
        }];
        assert!(find_program_route(&routes, "42").is_none());
    }

    /// Full local SIP/DSP-to-serial integration. Run with the built sidecar
    /// via RETROWEB_MODEM_DSP; no configured accounts or public network used.
    #[cfg(unix)]
    #[test]
    #[ignore = "requires a built modem DSP and takes several seconds of real-time training"]
    fn inbound_serial_sip_loopback() {
        use super::{run_serial_modem, ModemPort};
        use crate::modem_sip::{SipDialContext, SipModemHandler, run_sip_dial};
        use crate::sip::{SipServer, SipServerConfig};
        use std::{collections::VecDeque, ffi::CStr, fs::File, io::{self, Read, Write},
            net::{Ipv4Addr, SocketAddrV4}, os::fd::{AsRawFd, FromRawFd},
            sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}}, time::{Duration, Instant}};
        let _ = tracing_subscriber::fmt().with_max_level(tracing::Level::INFO).try_init();

        #[derive(Default, Clone)]
        struct Caller {
            input: Arc<Mutex<VecDeque<u8>>>,
            output: Arc<Mutex<Vec<u8>>>,
        }
        impl Read for Caller {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                let mut queue = self.input.lock().unwrap();
                let n = buf.len().min(queue.len());
                if n == 0 { return Err(io::ErrorKind::TimedOut.into()); }
                for b in &mut buf[..n] { *b = queue.pop_front().unwrap(); }
                Ok(n)
            }
        }
        impl Write for Caller {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                self.output.lock().unwrap().extend(buf); Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> { Ok(()) }
        }
        impl ModemPort for Caller {
            fn try_clone_modem_port(&self) -> io::Result<Box<dyn ModemPort>> { Ok(Box::new(self.clone())) }
        }

        fn read_until(file: &mut File, needle: &[u8], timeout: Duration) -> bool {
            let end = Instant::now() + timeout;
            let mut output = Vec::new();
            let mut buf = [0u8; 1024];
            while Instant::now() < end {
                let mut fd = libc::pollfd { fd: file.as_raw_fd(), events: libc::POLLIN, revents: 0 };
                if unsafe { libc::poll(&mut fd, 1, 50) } > 0 {
                    if let Ok(n) = file.read(&mut buf) {
                        output.extend_from_slice(&buf[..n]);
                        if output.windows(needle.len()).any(|w| w == needle) { return true; }
                    }
                }
            }
            false
        }

        let dir = std::env::temp_dir().join(format!("retroweb-serial-loopback-{}",std::process::id()));
        let mut cfg = crate::config::Config::default();
        cfg.data_dir = dir.to_string_lossy().into();
        let state = crate::config::AppState::new(&cfg, reqwest::Client::new()).unwrap();
        let mut dsp = crate::config::ModemDspSettings::default();
        dsp.program = std::env::var("RETROWEB_MODEM_DSP").expect("build and specify sidecar");
        let mode = std::env::var("RETROWEB_TEST_SIP_MODE").unwrap_or_else(|_| "v34_33600".into());
        if mode == "v90_56k" || mode == "v92_56k" {
            dsp.modulations = if mode == "v90_56k" { 2079 } else { 2111 };
            dsp.max_down_bps = 56000;
            dsp.max_up_bps = if mode == "v90_56k" { 33600 } else { 48000 };
        }
        let pcm = mode != "v34_33600";
        let ctx = SipDialContext {
            data_dir: dir.clone(), dsp: dsp.clone(), sip: crate::config::SipServerSettings::default(),
            lines: vec![], speaker: Arc::new(crate::modem_sound::SpeakerSettings::default()),
            sound: false, latency_ms: 80,
        };

        let (mut master_fd, mut slave_fd) = (-1,-1);
        assert_eq!(unsafe { libc::openpty(&mut master_fd, &mut slave_fd, std::ptr::null_mut(),
            std::ptr::null_mut(), std::ptr::null_mut()) }, 0);
        let mut name = [0i8;256];
        assert_eq!(unsafe { libc::ttyname_r(slave_fd, name.as_mut_ptr(), name.len()) },0);
        let device = unsafe { CStr::from_ptr(name.as_ptr()) }.to_string_lossy().into_owned();
        let mut master = unsafe { File::from_raw_fd(master_fd) };
        let slave = unsafe { File::from_raw_fd(slave_fd) };
        let inbox = Arc::new(crate::modem_inbound::Inbox::default());
        state.serial_incoming.insert(device.clone(),inbox.clone());
        let proxy = SocketAddrV4::new(Ipv4Addr::LOCALHOST,8080);
        state.settings.try_write().unwrap().modem_custom_dials.push(DialProgramRoute {
            dial_number: "1337".into(), route_type: "serial".into(), command: device.clone(), ..Default::default()
        });
        let attached = std::env::var("RETROWEB_TEST_SERIAL_ATTACHED").ok().map(|_| "1337".to_string());
        let dialled = if attached.is_some() { "5551234" } else { "1337" };
        let handler = SipModemHandler::new(state.clone(),dsp,dir.clone(),proxy,attached);
        let mut server = SipServer::start(SipServerConfig {
            bind_address: "127.0.0.1:0".parse().unwrap(), enable_tcp:false,
            rtp_port_start: 45000, rtp_port_end: 45100, ..Default::default()
        }, Arc::new(handler)).unwrap();
        let target = format!("sip:{dialled}@127.0.0.1:{}",server.local_port());
        let stop = Arc::new(AtomicBool::new(false));
        let serial_stop = stop.clone();
        let serial_ctx = ctx.clone();
        let serial_dir = dir.clone();
        let serial_registry = state.serial_incoming.clone();
        let serial = std::thread::spawn(move || {
            run_serial_modem(device, 9600, Default::default(), None, proxy, None,
                vec![], Default::default(), serial_dir, false, Default::default(), serial_ctx,
                Arc::new(AtomicBool::new(false)), serial_stop, Some(inbox), serial_registry);
        });
        // Wait for the worker to open and configure the port, then initialise
        // it as DOS BBS/game software would before any call arrives.
        std::thread::sleep(Duration::from_millis(250));
        drop(slave);
        master.write_all(b"ATZ\rATS0=0\r").unwrap();
        let ready = read_until(&mut master,b"OK",Duration::from_secs(3));
        let caller = Caller::default();
        let mut dial_port = caller.clone();
        let dial_stop = stop.clone();
        let dial = std::thread::spawn(move || {
            let mut engine = crate::modem::HayesCommandEngine::default();
            for &byte in b"ATV1X4\r" { let _ = engine.feed_byte(byte); }
            let mut online = crate::modem_online::OnlinePort::new(&mut dial_port, &mut engine, 115200, false);
            run_sip_dial(&mut online,&ctx,&target,"42",None,&mode,&dial_stop)
        });
        let result = (|| -> Result<(), &'static str> {
            if !ready { return Err("serial AT initialisation failed"); }
            if !read_until(&mut master,b"RING",Duration::from_secs(10)) { return Err("no RING"); }
            if caller.output.lock().unwrap().windows(7).any(|w|w==b"CONNECT") {
                return Err("caller connected before ATA");
            }
            master.write_all(b"ATA\r").map_err(|_|"ATA write failed")?;
            if !read_until(&mut master,b"CONNECT 9600",Duration::from_secs(55)) { return Err("serial carrier failed"); }
            let deadline = Instant::now()+Duration::from_secs(10);
            while !caller.output.lock().unwrap().windows(7).any(|w|w==b"CONNECT") {
                if Instant::now()>=deadline {return Err("caller carrier failed");}
                std::thread::sleep(Duration::from_millis(10));
            }
            {
                let output = caller.output.lock().unwrap();
                let text = String::from_utf8_lossy(&output);
                let rate = text.lines().find_map(|line| line.strip_prefix("CONNECT ").and_then(|v| v.parse::<u32>().ok()));
                eprintln!("Outbound negotiated CONNECT rate: {:?}", rate);
                if !matches!(rate, Some(n) if if pcm { (33601..=56000).contains(&n) } else { (2400..=33600).contains(&n) }) { return Err("invalid outbound negotiated CONNECT rate"); }
            }
            caller.input.lock().unwrap().extend(b"\x00\xffDOS-GAME\x80");
            if !read_until(&mut master,b"\x00\xffDOS-GAME\x80",Duration::from_secs(8)) { return Err("caller-to-PC bytes lost"); }
            master.write_all(b"\xfePC-GAME\x00").map_err(|_|"serial write failed")?;
            let deadline = Instant::now()+Duration::from_secs(8);
            while !caller.output.lock().unwrap().windows(9).any(|w|w==b"\xfePC-GAME\x00") {
                if Instant::now()>=deadline {return Err("PC-to-caller bytes lost");}
                std::thread::sleep(Duration::from_millis(10));
            }
            eprintln!("SERIAL_LOOPBACK: CONNECT plus bidirectional binary data");
            Ok(())
        })();
        stop.store(true,Ordering::Release);
        let dial_result=dial.join().unwrap();
        let cleared = read_until(&mut master,b"NO CARRIER",Duration::from_secs(5));
        serial.join().unwrap();
        server.shutdown();
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
        result.unwrap();
        dial_result.unwrap();
        assert!(cleared,"serial modem did not report NO CARRIER");
    }

    #[cfg(unix)]
    #[test]
    fn custom_program_bridges_bytes_over_a_pty() {
        use std::ffi::CStr;
        use std::fs::File;
        use std::io::{Read, Write};
        use std::os::fd::FromRawFd;
        use std::time::{Duration, Instant};

        let (mut master_fd, mut slave_fd) = (-1, -1);
        // SAFETY: openpty initializes both descriptors; the name buffers are not requested.
        let open_result = unsafe {
            libc::openpty(
                &mut master_fd,
                &mut slave_fd,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
            )
        };
        assert_eq!(open_result, 0, "openpty failed");

        let mut name = [0i8; 256];
        // SAFETY: slave_fd is a valid descriptor and name is writable with the stated capacity.
        let name_result = unsafe { libc::ttyname_r(slave_fd, name.as_mut_ptr(), name.len()) };
        assert_eq!(name_result, 0, "ttyname_r failed");
        // SAFETY: ttyname_r wrote a nul-terminated string into name on success.
        let slave_name = unsafe { CStr::from_ptr(name.as_ptr()) }
            .to_string_lossy()
            .into_owned();
        // SAFETY: close the original slave descriptor; serialport will reopen it by name.
        unsafe { libc::close(slave_fd) };

        // SAFETY: ownership of the open master descriptor transfers to File.
        let mut master = unsafe { File::from_raw_fd(master_fd) };
        let port = serialport::new(&slave_name, 57_600)
            .timeout(Duration::from_millis(20))
            .open()
            .expect("open PTY serial endpoint");
        let route = DialProgramRoute {
            dial_number: "4242".into(),
            command: "dd bs=1 count=4 2>/dev/null | tr '[:lower:]' '[:upper:]'".into(),
            ..Default::default()
        };
        let mut port = SerialPortAdapter(port);
        let stop = std::sync::atomic::AtomicBool::new(false);
        let worker = std::thread::spawn(move || run_program_dial(&mut port, &route, 57_600, &stop));

        fn read_until(file: &mut File, needle: &[u8], timeout: Duration) -> Vec<u8> {
            let deadline = Instant::now() + timeout;
            let mut output = Vec::new();
            let mut chunk = [0u8; 256];
            while Instant::now() < deadline {
                let mut descriptor = libc::pollfd {
                    fd: std::os::fd::AsRawFd::as_raw_fd(file),
                    events: libc::POLLIN,
                    revents: 0,
                };
                // SAFETY: descriptor points to one initialized pollfd.
                let ready = unsafe { libc::poll(&mut descriptor, 1, 100) };
                if ready > 0 {
                    if let Ok(n) = file.read(&mut chunk) {
                        output.extend_from_slice(&chunk[..n]);
                        if output.windows(needle.len()).any(|window| window == needle) {
                            return output;
                        }
                    }
                }
            }
            panic!("timed out waiting for {:?}; received {:?}", needle, output);
        }

        let greeting = read_until(&mut master, b"CONNECT\r\n", Duration::from_secs(3));
        assert!(greeting.windows(7).any(|window| window == b"CONNECT"));
        master.write_all(b"test").expect("write serial input");
        let result = read_until(&mut master, b"NO CARRIER", Duration::from_secs(3));
        assert!(
            result.windows(4).any(|window| window == b"TEST"),
            "{result:?}"
        );
        worker
            .join()
            .expect("bridge worker panicked")
            .expect("bridge returned error");
    }
}
