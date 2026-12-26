//! Incoming Hayes calls on serial ports attached to external SIP lines.
use crate::modem::{HayesCommandEngine, ModemAction};
use crate::modem_runtime::{ModemPort, modem_pause};
use crate::modem_sip::BytePipe;
use std::collections::HashMap;
use std::io::{self, Read};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

/// Recognise invalid serial-looking destinations as well, so they cannot
/// accidentally fall through to an unrelated internal PPP route.
pub(crate) fn looks_like_serial_target(value: &str) -> bool {
    let path = value.trim();
    path.starts_with("/dev/")
        || path.starts_with(r"\\.\")
        || path.get(..3).is_some_and(|p| p.eq_ignore_ascii_case("COM"))
            && path
                .get(3..)
                .is_some_and(|p| p.bytes().all(|b| b.is_ascii_digit()))
}

/// A serial target is explicit, never inferred from a dialled SIP URI.
/// Normalise Windows aliases so COM3 and \\.\COM3 cannot have separate owners.
pub(crate) fn serial_target(value: &str) -> Option<String> {
    let path = value.trim();
    let bare = path.strip_prefix(r"\\.\").unwrap_or(path);
    if let Some(digits) = bare
        .get(..3)
        .filter(|s| s.eq_ignore_ascii_case("COM"))
        .and_then(|_| bare.get(3..))
    {
        if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(n) = digits.parse::<u32>() {
                if n != 0 {
                    return Some(format!("COM{n}"));
                }
            }
        }
    }
    if path.starts_with("/dev/")
        && path.len() > 5
        && !path.split('/').any(|p| p == "." || p == "..")
        && !path.chars().any(char::is_control)
    {
        return Some(
            std::fs::canonicalize(path)
                .ok()
                .filter(|p| p.starts_with("/dev"))
                .and_then(|p| p.into_os_string().into_string().ok())
                .unwrap_or_else(|| path.to_string()),
        );
    }
    None
}

/// Resolve an operator-configured serial phone-book entry, with the same
/// precedence as the Hayes dial plan. Return the raw target even if invalid
/// so a broken serial route fails busy rather than becoming PPP or a program.
pub(crate) fn number_target<'a>(
    plan: &'a crate::dial_plan::DialPlan,
    routes: &'a [crate::config::DialProgramRoute],
    number: &str,
) -> Option<&'a str> {
    if let Some(route) = plan.explicit_route(number) {
        return (route.action == crate::dial_plan::DialAction::Program
            && route.route_type == "serial")
            .then_some(route.command.as_str());
    }
    if plan.is_bbs_number(number) {
        return None;
    }
    if matches!(number.trim(), "1" | "2" | "3" | "4") {
        return None;
    }
    routes
        .iter()
        .find(|route| {
            route.dial_number.trim() == number.trim()
                && (route.route_type == "serial" || !route.command.trim().is_empty())
        })
        .filter(|route| route.route_type == "serial")
        .map(|route| route.command.as_str())
}

pub(crate) fn configured_ports(settings: &crate::config::RuntimeSettings) -> Vec<String> {
    let mut ports: Vec<_> = settings
        .dial_plan
        .routes
        .iter()
        .map(|route| route.number.as_str())
        .chain(
            settings
                .modem_custom_dials
                .iter()
                .map(|route| route.dial_number.as_str()),
        )
        .filter_map(|number| {
            number_target(&settings.dial_plan, &settings.modem_custom_dials, number)
        })
        .filter_map(serial_target)
        .collect();
    // Direct external attachments were supported by the initial serial
    // implementation; keep existing configurations working.
    ports.extend(
        settings
            .sip_lines
            .iter()
            .filter(|line| line.enabled)
            .filter_map(|line| serial_target(&line.attached_number)),
    );
    ports.sort();
    ports.dedup();
    ports
}

#[derive(Default)]
pub(crate) struct IncomingCall {
    pub pipe: Arc<BytePipe>,
    pub connected: Arc<AtomicBool>,
    pub accepted: AtomicBool,
}
impl IncomingCall {
    pub fn closed(&self) -> bool {
        self.pipe.closed.load(Ordering::Acquire)
    }
    pub fn close(&self) {
        self.pipe.closed.store(true, Ordering::Release);
    }
}

/// The SIP handler owns this guard from reservation through teardown.
/// Every early return (cancel, no answer, DSP failure) releases the serial leg.
pub(crate) struct Reservation(pub Arc<IncomingCall>);
impl Drop for Reservation {
    fn drop(&mut self) {
        self.0.close();
    }
}

#[derive(Default)]
struct Slot {
    idle: bool,
    pending: Option<Arc<IncomingCall>>,
}
#[derive(Default)]
pub(crate) struct Inbox(Mutex<Slot>);
impl Inbox {
    pub fn idle(&self) {
        if let Ok(mut slot) = self.0.lock() {
            if slot.pending.is_none() {
                slot.idle = true;
            }
        }
    }
    /// Stop admitting calls before handling a local command or an incoming call.
    pub fn take(&self) -> Option<Arc<IncomingCall>> {
        let mut slot = self.0.lock().ok()?;
        slot.idle = false;
        slot.pending.take()
    }
    pub fn offer(&self) -> Option<Reservation> {
        let mut slot = self.0.lock().ok()?;
        if !slot.idle || slot.pending.is_some() {
            return None;
        }
        let call = Arc::new(IncomingCall::default());
        slot.idle = false;
        slot.pending = Some(call.clone());
        Some(Reservation(call))
    }
    pub fn shutdown(&self) {
        if let Some(call) = self.take() {
            call.close();
        }
    }
}

#[derive(Default)]
pub(crate) struct Registry(Mutex<HashMap<String, Arc<Inbox>>>);
impl Registry {
    pub fn insert(&self, port: String, inbox: Arc<Inbox>) {
        if let Ok(mut ports) = self.0.lock() {
            ports.insert(port, inbox);
        }
    }
    pub fn remove(&self, port: &str) {
        if let Ok(mut ports) = self.0.lock() {
            if let Some(inbox) = ports.remove(port) {
                inbox.shutdown();
            }
        }
    }
    pub fn offer(&self, port: &str) -> Option<Reservation> {
        self.0.lock().ok()?.get(port)?.offer()
    }
}

fn send(port: &mut dyn ModemPort, bytes: &[u8]) -> io::Result<()> {
    port.write_all(bytes)?;
    port.flush()
}

fn retryable(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
    )
}

/// Dial an internal serial extension from another local Hayes port. SIP
/// callers use the DSP; two local DTEs can exchange the octets directly.
pub(crate) fn dial_local(
    port: &mut dyn ModemPort,
    registry: &Registry,
    target: &str,
    timeout: Duration,
    stop: &AtomicBool,
) -> io::Result<()> {
    let Some(reservation) = serial_target(target).and_then(|device| registry.offer(&device)) else {
        return port.send_result(7);
    };
    let call = &reservation.0;
    let alive = || !call.closed() && !stop.load(Ordering::Acquire);
    let deadline = Instant::now() + timeout;
    let mut input = [0u8; 1024];
    // The calling Hayes port is already in its online adapter. Let a local
    // DTR drop or an abort byte cancel ringing, rather than leaving it busy.
    while alive() && !call.accepted.load(Ordering::Acquire) && Instant::now() < deadline {
        match port.read(&mut input[..1]) {
            Ok(0) => modem_pause(Duration::from_millis(5)),
            Ok(_) if matches!(input[0], b'\r' | b'\n') => {}
            Ok(_) => return port.send_result(3),
            Err(err) if retryable(&err) => {}
            Err(err) if err.kind() == io::ErrorKind::ConnectionAborted => {
                return port.send_result(3);
            }
            Err(err) => return Err(err),
        }
    }
    if !alive() || !call.accepted.load(Ordering::Acquire) {
        return port.send_result(8);
    }
    let reply = port.connect_reply();
    send(port, reply.as_bytes())?;
    call.connected.store(true, Ordering::Release);
    while alive() {
        let data = call.pipe.take_to_modem(input.len());
        if !data.is_empty() {
            send(port, &data)?;
        }
        if call.pipe.from_modem_len() < 64 * 1024 {
            match port.read(&mut input) {
                Ok(0) => modem_pause(Duration::from_millis(5)),
                Ok(n) => call.pipe.push_from_modem(&input[..n]),
                Err(err) if retryable(&err) => {}
                Err(err) if err.kind() == io::ErrorKind::ConnectionAborted => break,
                Err(err) => return Err(err),
            }
        } else {
            modem_pause(Duration::from_millis(5));
        }
    }
    call.close();
    port.send_result(3)
}

/// One serial worker owns the port and AT engine throughout ringing, training
/// and data. Nothing else can consume the PC's commands or online bytes.
pub(crate) fn serve(
    port: &mut dyn ModemPort,
    engine: &mut HayesCommandEngine,
    call: &IncomingCall,
    stop: &AtomicBool,
    baud: u32,
    initial: Option<u8>,
) -> io::Result<()> {
    if call.closed() {
        return Ok(());
    }
    let result = serve_inner(port, engine, call, stop, baud, initial);
    call.close();
    engine.clear_rings();
    port.set_carrier(false);
    // NO CARRIER is emitted in the local modem's selected V/Q result format.
    let clear = send(port, &engine.incoming_result(3));
    result.and(clear)
}

fn serve_inner(
    port: &mut dyn ModemPort,
    engine: &mut HayesCommandEngine,
    call: &IncomingCall,
    stop: &AtomicBool,
    baud: u32,
    mut initial: Option<u8>,
) -> io::Result<()> {
    let alive = || !call.closed() && !stop.load(Ordering::Acquire);
    engine.clear_rings();
    let mut next_ring = Instant::now();
    let mut input = [0u8; 1];
    while alive() {
        // Ring cadence is independent of SIP retransmissions.
        if Instant::now() >= next_ring {
            let (ring, autoanswer) = engine.incoming_ring();
            send(port, &ring)?;
            next_ring = Instant::now() + Duration::from_secs(6);
            if autoanswer {
                call.accepted.store(true, Ordering::Release);
                break;
            }
        }
        let byte = if let Some(b) = initial.take() {
            Some(b)
        } else {
            match port.read(&mut input) {
                Ok(1) => Some(input[0]),
                Ok(_) => {
                    modem_pause(Duration::from_millis(5));
                    None
                }
                Err(err) if retryable(&err) => None,
                Err(err) => return Err(err),
            }
        };
        if let Some(reply) = byte.and_then(|b| engine.feed_byte(b)) {
            if !reply.bytes.is_empty() {
                send(port, &reply.bytes)?;
            }
            match reply.action {
                Some(ModemAction::Answer) => {
                    call.accepted.store(true, Ordering::Release);
                    break;
                }
                Some(ModemAction::HangUp) => return Ok(()),
                Some(ModemAction::Dial { .. } | ModemAction::ReturnOnline) => {
                    send(port, &engine.incoming_result(7))?
                }
                None => {}
            }
        }
    }
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut saw_dtr = port.client_dsr() == Some(true);
    while alive() && !call.connected.load(Ordering::Acquire) && Instant::now() < deadline {
        match port.client_dsr() {
            Some(true) => saw_dtr = true,
            Some(false) if saw_dtr => return Ok(()),
            _ => {}
        }
        modem_pause(Duration::from_millis(10));
    }
    if !alive() || !call.connected.load(Ordering::Acquire) {
        return Ok(());
    }

    let baud = port.client_baud().filter(|n| *n > 0).unwrap_or(baud);
    port.set_carrier(true);
    send(port, &engine.incoming_connect(baud))?;
    let mut online = crate::modem_online::OnlinePort::new(port, engine, baud, true);
    let mut data = [0u8; 1024];
    let result = (|| {
        while alive() {
            let received = call.pipe.take_from_modem(data.len());
            if !received.is_empty() {
                send(&mut online, &received)?;
            }
            // Keep the queue bounded. Never drop serial bytes deliberately.
            if call.pipe.to_modem_len() < 64 * 1024 {
                match online.read(&mut data) {
                    Ok(n) if n != 0 => call.pipe.push_to_modem(&data[..n]),
                    Ok(_) => modem_pause(Duration::from_millis(2)),
                    Err(err) if retryable(&err) => {}
                    Err(err) if err.kind() == io::ErrorKind::ConnectionAborted => break,
                    Err(err) => return Err(err),
                }
            } else {
                modem_pause(Duration::from_millis(5));
            }
        }
        Ok(())
    })();
    online.finish_inbound();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::VecDeque, io::Write, thread};

    #[derive(Clone, Default)]
    struct Fake {
        input: Arc<Mutex<VecDeque<u8>>>,
        output: Arc<Mutex<Vec<u8>>>,
        carrier: Arc<AtomicBool>,
        dtr: Arc<AtomicBool>,
    }
    impl Fake {
        fn send(&self, bytes: &[u8]) {
            self.input.lock().unwrap().extend(bytes);
        }
        fn saw(&self, bytes: &[u8]) -> bool {
            self.output
                .lock()
                .unwrap()
                .windows(bytes.len())
                .any(|w| w == bytes)
        }
    }
    impl Read for Fake {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let mut queue = self.input.lock().unwrap();
            let n = buf.len().min(queue.len());
            if n == 0 {
                drop(queue);
                thread::sleep(Duration::from_millis(2));
                return Err(io::ErrorKind::TimedOut.into());
            }
            for b in &mut buf[..n] {
                *b = queue.pop_front().unwrap();
            }
            Ok(n)
        }
    }
    impl Write for Fake {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.output.lock().unwrap().extend(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    impl ModemPort for Fake {
        fn try_clone_modem_port(&self) -> io::Result<Box<dyn ModemPort>> {
            Ok(Box::new(self.clone()))
        }
        fn set_carrier(&mut self, active: bool) {
            self.carrier.store(active, Ordering::Release);
        }
        fn client_dsr(&mut self) -> Option<bool> {
            Some(self.dtr.load(Ordering::Acquire))
        }
    }

    fn wait(mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !condition() {
            assert!(Instant::now() < deadline, "serial condition timed out");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn only_serial_destinations_are_recognised() {
        assert_eq!(serial_target("  com03  ").as_deref(), Some("COM3"));
        assert_eq!(serial_target(r"\\.\COM12").as_deref(), Some("COM12"));
        assert_eq!(
            serial_target("/dev/ttyUSB98765").as_deref(),
            Some("/dev/ttyUSB98765")
        );
        for value in [
            "2",
            "5551234",
            "COM",
            "COM0",
            "sip:3@host",
            "/tmp/file",
            "/dev/../etc/passwd",
        ] {
            assert_eq!(serial_target(value), None, "{value}");
        }
    }

    #[test]
    fn phone_book_extension_starts_without_external_lines_and_respects_precedence() {
        use crate::config::{Config, DialProgramRoute, RuntimeSettings, SipLineSettings};
        use crate::dial_plan::{DialAction, DialRoute};
        let mut settings = RuntimeSettings::from_config(&Config::default());
        settings.modem_custom_dials = vec![
            DialProgramRoute {
                dial_number: "1337".into(),
                route_type: "serial".into(),
                command: "COM3".into(),
                ..Default::default()
            },
            DialProgramRoute {
                dial_number: "1338".into(),
                route_type: "serial".into(),
                command: r"\\.\COM3".into(),
                ..Default::default()
            },
            DialProgramRoute {
                dial_number: "4".into(),
                route_type: "serial".into(),
                command: "COM4".into(),
                ..Default::default()
            },
        ];
        assert!(settings.sip_lines.is_empty());
        assert_eq!(
            number_target(&settings.dial_plan, &settings.modem_custom_dials, "1337"),
            Some("COM3")
        );
        assert_eq!(configured_ports(&settings), ["COM3"]);
        assert_eq!(
            number_target(&settings.dial_plan, &settings.modem_custom_dials, "4"),
            None
        );
        // An external SIP line attached to 1337 resolves the same port; no
        // additional worker or device ownership is introduced.
        settings.sip_lines.push(SipLineSettings {
            enabled: true,
            attached_number: "1337".into(),
            ..Default::default()
        });
        assert_eq!(configured_ports(&settings), ["COM3"]);
        settings.dial_plan.routes.push(DialRoute {
            number: "1337".into(),
            action: DialAction::Program,
            label: String::new(),
            route_type: "serial".into(),
            command: "COM8".into(),
            target: String::new(),
            sip_trunk: Default::default(),
            modem_mode: String::new(),
        });
        assert_eq!(
            number_target(&settings.dial_plan, &settings.modem_custom_dials, "1337"),
            Some("COM8")
        );
        assert_eq!(configured_ports(&settings), ["COM3", "COM8"]);
        settings.dial_plan.routes[0].action = DialAction::Bbs;
        assert_eq!(
            number_target(&settings.dial_plan, &settings.modem_custom_dials, "1337"),
            None
        );
        assert_eq!(configured_ports(&settings), ["COM3"]);
    }

    #[test]
    fn one_incoming_call_per_port_and_cancel_releases_it() {
        let registry = Registry::default();
        let inbox = Arc::new(Inbox::default());
        registry.insert("COM3".into(), inbox.clone());
        assert!(registry.offer("COM3").is_none()); // port not open/idle
        inbox.idle();
        let reservation = registry.offer("COM3").unwrap();
        assert!(registry.offer("COM3").is_none());
        let call = inbox.take().unwrap();
        assert!(Arc::ptr_eq(&call, &reservation.0));
        drop(reservation);
        assert!(call.closed());
        assert!(registry.offer("COM3").is_none()); // worker not idle yet
        inbox.idle();
        let second = registry.offer("COM3").unwrap();
        registry.remove("COM3");
        assert!(second.0.closed());
        assert!(registry.offer("COM3").is_none());
    }

    #[test]
    fn manual_answer_waits_for_carrier_and_bridges_binary_data() {
        let client = Fake::default();
        client.dtr.store(true, Ordering::Release);
        let mut port = client.clone();
        let call = Arc::new(IncomingCall::default());
        let worker_call = call.clone();
        let worker = thread::spawn(move || {
            let mut engine = HayesCommandEngine::default();
            serve(
                &mut port,
                &mut engine,
                &worker_call,
                &AtomicBool::new(false),
                9600,
                None,
            )
            .unwrap();
            assert_eq!(engine.register(1), Some(0));
        });
        wait(|| client.saw(b"RING"));
        assert!(!call.accepted.load(Ordering::Acquire));
        client.send(b"ATS1?\r");
        wait(|| client.saw(b"1\r\n"));
        client.send(b"ATA\r");
        wait(|| call.accepted.load(Ordering::Acquire));
        assert!(!client.saw(b"CONNECT"));
        assert!(!client.carrier.load(Ordering::Acquire));
        call.connected.store(true, Ordering::Release);
        wait(|| client.saw(b"CONNECT 9600"));
        assert!(client.carrier.load(Ordering::Acquire));
        // DOS game traffic is bytes, not text, Telnet or PPP.
        let from_pc = b"\0\xff\x01\x80HELLO";
        client.send(from_pc);
        wait(|| call.pipe.to_modem_len() >= from_pc.len());
        assert_eq!(call.pipe.take_to_modem(from_pc.len()), from_pc);
        call.pipe.push_from_modem(b"\xfe\0GAME");
        wait(|| client.saw(b"\xfe\0GAME"));
        assert!(!client.saw(from_pc), "online data must not be echoed even with E1");
        call.close();
        worker.join().unwrap();
        assert!(client.saw(b"NO CARRIER"));
        assert!(!client.carrier.load(Ordering::Acquire));
    }

    #[test]
    fn autoanswer_and_numeric_results_then_dtr_hangup() {
        let client = Fake::default();
        client.dtr.store(true, Ordering::Release);
        let mut port = client.clone();
        let call = Arc::new(IncomingCall::default());
        let worker_call = call.clone();
        let worker = thread::spawn(move || {
            let mut engine = HayesCommandEngine::default();
            engine.execute_line(b"ATS0=1V0");
            serve(
                &mut port,
                &mut engine,
                &worker_call,
                &AtomicBool::new(false),
                19200,
                None,
            )
            .unwrap();
            assert_eq!(engine.register(1), Some(0));
            assert_eq!(engine.register(0), Some(1));
        });
        wait(|| call.accepted.load(Ordering::Acquire));
        assert!(client.saw(b"2\r"));
        call.connected.store(true, Ordering::Release);
        wait(|| client.saw(b"14\r"));
        client.dtr.store(false, Ordering::Release);
        wait(|| call.closed());
        worker.join().unwrap();
        assert!(client.saw(b"3\r"));
        assert!(!client.carrier.load(Ordering::Acquire));
    }

    #[test]
    fn local_serial_dial_rings_same_extension_and_bridges_both_directions() {
        let registry = Arc::new(Registry::default());
        let inbox = Arc::new(Inbox::default());
        registry.insert("COM3".into(), inbox.clone());
        inbox.idle();
        let caller = Fake::default();
        let mut caller_port = caller.clone();
        let caller_registry = registry.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let caller_stop = stop.clone();
        let dial = thread::spawn(move || {
            dial_local(
                &mut caller_port,
                &caller_registry,
                "COM3",
                Duration::from_secs(3),
                &caller_stop,
            )
            .unwrap();
        });
        let mut pending = None;
        wait(|| {
            inbox.idle();
            // The test stands in for the serial worker: peek only until an
            // offer is actually queued, then consume it atomically.
            if inbox.0.lock().unwrap().pending.is_some() {
                pending = inbox.take();
            }
            pending.is_some()
        });
        let call = pending.unwrap();
        assert!(registry.offer("COM3").is_none());
        let target = Fake::default();
        let mut target_port = target.clone();
        let worker_call = call.clone();
        let answerer = thread::spawn(move || {
            serve(
                &mut target_port,
                &mut HayesCommandEngine::default(),
                &worker_call,
                &AtomicBool::new(false),
                9600,
                None,
            )
            .unwrap();
        });
        wait(|| target.saw(b"RING"));
        assert!(!caller.saw(b"CONNECT"));
        target.send(b"ATA\r");
        wait(|| caller.saw(b"CONNECT") && target.saw(b"CONNECT 9600"));
        caller.send(b"\x00\xffLOCAL-DIAL");
        target.send(b"\xfeLOCAL-ANSWER\x00");
        wait(|| target.saw(b"\x00\xffLOCAL-DIAL") && caller.saw(b"\xfeLOCAL-ANSWER\x00"));
        stop.store(true, Ordering::Release);
        dial.join().unwrap();
        answerer.join().unwrap();
        assert!(caller.saw(b"NO CARRIER") && target.saw(b"NO CARRIER"));
    }

    #[test]
    fn cancel_during_ringing_never_reports_connect() {
        let client = Fake::default();
        let mut port = client.clone();
        let call = Arc::new(IncomingCall::default());
        let worker_call = call.clone();
        let worker = thread::spawn(move || {
            serve(
                &mut port,
                &mut HayesCommandEngine::default(),
                &worker_call,
                &AtomicBool::new(false),
                9600,
                None,
            )
            .unwrap();
        });
        wait(|| client.saw(b"RING"));
        call.close();
        worker.join().unwrap();
        assert!(!client.saw(b"CONNECT"));
        assert!(!client.carrier.load(Ordering::Acquire));
    }
}
