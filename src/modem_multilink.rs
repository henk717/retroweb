//! RFC 1990 multilink framing and modem-managed outbound PPP relay.
//! The client and ISP negotiate NCP end-to-end; only LCP/authentication
//! are terminated here. No host IP forwarding or default-route changes.
use crate::modem_runtime::ModemPort;
use serial_nat::ppp::{encode_frame, EncodeOptions, PppDecoder, PppFrame, PROTO_LCP};
use std::collections::{BTreeMap, VecDeque};
use std::io::{self, Read, Write};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant};

const MP: u16 = 0x003d;
const PAP: u16 = 0xc023;
const CHAP: u16 = 0xc223;
const MRRU: usize = 1500;
const MAX_QUEUE: usize = 256 * 1024;
const MAX_LINKS: usize = 8;
const RETRY: Duration = Duration::from_secs(3);
const GAP: Duration = Duration::from_secs(15);

use crate::modem_secret::wipe;
fn wipe_frame(f: &mut PppFrame) {
    if matches!(f.protocol, PAP | CHAP) {
        wipe(&mut f.payload);
    }
}

fn frame(protocol: u16, payload: Vec<u8>) -> PppFrame {
    PppFrame { protocol, payload }
}
fn cp(protocol: u16, code: u8, id: u8, data: &[u8]) -> PppFrame {
    let mut p = vec![code, id];
    p.extend_from_slice(&((data.len() + 4) as u16).to_be_bytes());
    p.extend_from_slice(data);
    frame(protocol, p)
}
fn parse_cp(p: &[u8]) -> Option<(u8, u8, &[u8])> {
    let len = u16::from_be_bytes([*p.get(2)?, *p.get(3)?]) as usize;
    if len < 4 || len > p.len() {
        return None;
    }
    Some((p[0], p[1], &p[4..len]))
}
fn options(mut p: &[u8]) -> Option<Vec<&[u8]>> {
    let mut out = Vec::new();
    while !p.is_empty() {
        let n = *p.get(1)? as usize;
        if n < 2 || n > p.len() {
            return None;
        }
        out.push(&p[..n]);
        p = &p[n..];
    }
    Some(out)
}
fn wire(f: &PppFrame) -> Vec<u8> {
    encode_frame(f.protocol, &f.payload, EncodeOptions::default())
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Auth {
    None,
    Pap,
    Chap,
}
#[derive(Clone)]
struct Credentials {
    user: Vec<u8>,
    password: Vec<u8>,
}
impl Drop for Credentials {
    fn drop(&mut self) {
        wipe(&mut self.user);
        wipe(&mut self.password);
    }
}
fn pap_credentials(data: &[u8]) -> Option<Credentials> {
    let u = *data.first()? as usize;
    let n = *data.get(1 + u)? as usize;
    if data.len() != 2 + u + n {
        return None;
    }
    Some(Credentials {
        user: data[1..1 + u].to_vec(),
        password: data[2 + u..].to_vec(),
    })
}
fn pap_request(id: u8, creds: &Credentials) -> PppFrame {
    let mut p = vec![creds.user.len() as u8];
    p.extend(&creds.user);
    p.push(creds.password.len() as u8);
    p.extend(&creds.password);
    let f = cp(PAP, 1, id, &p);
    wipe(&mut p);
    f
}

#[derive(Clone, Debug)]
struct Peer {
    mru: usize,
    mrru: Option<usize>,
    short: bool,
    endpoint: Option<Vec<u8>>,
    auth: Auth,
    magic: [u8; 4],
}
impl Default for Peer {
    fn default() -> Self {
        Self {
            mru: 1500,
            mrru: None,
            short: false,
            endpoint: None,
            auth: Auth::None,
            magic: [0; 4],
        }
    }
}

/// Physical-link LCP. We don't offer ACFC/PFC or short receive sequences;
/// peers may request these for their receive direction.
struct Link {
    decoder: PppDecoder,
    offer: Vec<u8>,
    id: u8,
    local_ack: bool,
    peer_ack: bool,
    peer_request: Option<(u8, Vec<u8>)>,
    peer: Peer,
    mp: bool,
    local: bool,
    require_pap: bool,
    auth_ok: bool,
    pap_id: Option<u8>,
    challenge: Option<(u8, Vec<u8>)>,
    last_request: Option<Instant>,
    last_auth: Option<Instant>,
    outgoing: VecDeque<PppFrame>,
    failed: bool,
    echo_sent: Option<Instant>,
    echo_misses: u8,
}
impl Link {
    fn new(mp: bool, local: bool, endpoint: &[u8], require_pap: bool) -> Self {
        let mut offer = vec![1, 4, 0x05, 0xdc, 2, 6, 0, 0, 0, 0];
        if require_pap {
            offer.extend([3, 4, 0xc0, 0x23]);
        }
        if mp {
            offer.extend([17, 4, (MRRU >> 8) as u8, MRRU as u8]);
            offer.extend([19, (3 + endpoint.len()) as u8, 4]); // class 4: locally assigned magic block
            offer.extend(endpoint);
        }
        let mut decoder = PppDecoder::new(2048).sensitive();
        decoder.set_rx_accm(0);
        Self {
            decoder,
            offer,
            id: 1,
            local_ack: false,
            peer_ack: false,
            peer_request: None,
            peer: Peer::default(),
            mp,
            local,
            require_pap,
            auth_ok: false,
            pap_id: None,
            challenge: None,
            last_request: None,
            last_auth: None,
            outgoing: VecDeque::new(),
            failed: false,
            echo_sent: None,
            echo_misses: 0,
        }
    }
    fn open(&self) -> bool {
        self.local_ack && self.peer_ack && (!self.mp || self.peer.mrru.is_some()) && !self.failed
    }
    fn ready(&self) -> bool {
        self.open() && self.auth_ok
    }
    fn push(&mut self, mut f: PppFrame) {
        if self.outgoing.len() < 128 {
            self.outgoing.push_back(f);
        } else {
            wipe_frame(&mut f);
            self.failed = true;
        }
    }
    fn poll(&mut self, now: Instant, creds: Option<&Credentials>) {
        if self.failed {
            return;
        }
        if !self.open()
            && self
                .last_request
                .is_none_or(|t| now.saturating_duration_since(t) >= RETRY)
        {
            self.last_request = Some(now);
            self.push(cp(PROTO_LCP, 1, self.id, &self.offer));
        }
        if self.open()
            && self
                .echo_sent
                .is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(10))
        {
            if self.echo_misses >= 3 {
                self.failed = true;
                return;
            }
            self.echo_sent = Some(now);
            self.echo_misses += 1;
            self.push(cp(PROTO_LCP, 9, 0x7f, &[0; 4]));
        }
        if !self.open() || self.auth_ok || self.local {
            return;
        }
        match self.peer.auth {
            Auth::None => self.auth_ok = true,
            Auth::Pap => {
                if let Some(creds) = creds {
                    if self
                        .last_auth
                        .is_none_or(|t| now.saturating_duration_since(t) >= RETRY)
                    {
                        self.last_auth = Some(now);
                        self.pap_id = Some(1);
                        self.push(pap_request(1, creds));
                    }
                }
            }
            Auth::Chap => {
                if let Some(creds) = creds {
                    if let Some((id, challenge)) = self.challenge.take() {
                        let mut material = vec![id];
                        material.extend(&creds.password);
                        material.extend(challenge);
                        let digest = crate::sip::md5::md5(&material);
                        wipe(&mut material);
                        let mut data = vec![16];
                        data.extend(digest);
                        data.extend(&creds.user);
                        self.pap_id = Some(id);
                        self.push(cp(CHAP, 2, id, &data));
                    }
                }
            }
        }
    }
    fn accept_local(&mut self, id: u8, success: bool) {
        self.auth_ok = success;
        self.push(cp(PAP, if success { 2 } else { 3 }, id, &[0]));
        if !success {
            self.failed = true;
        }
    }
    fn feed(
        &mut self,
        data: &[u8],
        local_credentials: &mut Option<(u8, Credentials)>,
    ) -> Vec<PppFrame> {
        let frames = self.decoder.push_bytes(data);
        self.feed_frames(frames, local_credentials)
    }
    fn feed_frames(
        &mut self,
        frames: Vec<PppFrame>,
        local_credentials: &mut Option<(u8, Credentials)>,
    ) -> Vec<PppFrame> {
        let mut out = Vec::new();
        for mut f in frames {
            match f.protocol {
                PROTO_LCP => self.lcp(&f.payload),
                PAP if self.open() => {
                    if let Some((code, id, p)) = parse_cp(&f.payload) {
                        if self.local && code == 1 && self.require_pap {
                            if let Some(creds) = pap_credentials(p) {
                                *local_credentials = Some((id, creds));
                            }
                        } else if !self.local
                            && self.peer.auth == Auth::Pap
                            && self.pap_id == Some(id)
                        {
                            if code == 2 {
                                self.auth_ok = true;
                            } else if code == 3 {
                                self.failed = true;
                            }
                        }
                    }
                }
                CHAP if self.open() && !self.local && self.peer.auth == Auth::Chap => {
                    if let Some((code, id, p)) = parse_cp(&f.payload) {
                        match code {
                            1 if !p.is_empty() && p.len() > p[0] as usize => {
                                self.auth_ok = false;
                                self.challenge = Some((id, p[1..1 + p[0] as usize].to_vec()));
                            }
                            3 if self.pap_id == Some(id) => self.auth_ok = true,
                            4 if self.pap_id == Some(id) => self.failed = true,
                            _ => {}
                        }
                    }
                }
                PAP | CHAP => {}
                _ if self.ready() => {
                    out.push(f);
                    continue;
                }
                _ => {}
            }
            wipe_frame(&mut f);
        }
        out
    }
    fn lcp(&mut self, p: &[u8]) {
        let Some((code, id, data)) = parse_cp(p) else {
            return;
        };
        match code {
            1 => {
                let Some(opts) = options(data) else {
                    return;
                };
                if self.open() {
                    if self
                        .peer_request
                        .as_ref()
                        .is_some_and(|(old, p)| *old == id && p == data)
                    {
                        self.push(cp(PROTO_LCP, 2, id, data));
                    } else {
                        self.failed = true;
                    }
                    return;
                }
                let mut peer = Peer::default();
                let mut rej = Vec::new();
                let mut nak = Vec::new();
                let mut seen = [false; 256];
                for o in opts {
                    let t = o[0] as usize;
                    if seen[t] {
                        rej.extend(o);
                        continue;
                    }
                    seen[t] = true;
                    match o {
                        [1, 4, a, b] => {
                            peer.mru = u16::from_be_bytes([*a, *b]) as usize;
                            if peer.mru < 128 {
                                nak.extend([1, 4, 0, 128]);
                            }
                        }
                        [2, 6, _, _, _, _] | [7, 2] | [8, 2] => {}
                        [5, 6, a, b, c, d] => peer.magic = [*a, *b, *c, *d],
                        [3, 4, 0xc0, 0x23] if !self.local => peer.auth = Auth::Pap,
                        [3, 5, 0xc2, 0x23, 5] if !self.local => peer.auth = Auth::Chap,
                        [3, ..] if !self.local => nak.extend([3, 4, 0xc0, 0x23]),
                        [17, 4, a, b] if self.mp => {
                            let n = u16::from_be_bytes([*a, *b]) as usize;
                            if n < 1500 {
                                nak.extend([17, 4, 0x05, 0xdc]);
                            } else {
                                peer.mrru = Some(n);
                            }
                        }
                        [18, 2] if self.mp => peer.short = true,
                        [19, _, class, address @ ..] if self.mp && address.len() <= 20 => {
                            let mut ep = vec![*class];
                            ep.extend(address);
                            peer.endpoint = Some(ep);
                        }
                        _ => rej.extend(o),
                    }
                }
                if !rej.is_empty() {
                    self.peer_ack = false;
                    self.push(cp(PROTO_LCP, 4, id, &rej));
                } else if !nak.is_empty() {
                    self.peer_ack = false;
                    self.push(cp(PROTO_LCP, 3, id, &nak));
                } else {
                    self.peer = peer;
                    self.peer_ack = true;
                    self.peer_request = Some((id, data.to_vec()));
                    self.push(cp(PROTO_LCP, 2, id, data));
                }
            }
            2 if id == self.id && data == self.offer => {
                self.local_ack = true;
                if self.local && !self.require_pap {
                    self.auth_ok = true;
                }
            }
            3 | 4 if id == self.id && !self.local_ack => {
                let Some(opts) = options(data) else {
                    return;
                };
                for o in opts {
                    let Some(current) = options(&self.offer) else {
                        return;
                    };
                    let Some(old) = current.iter().find(|x| x[0] == o[0]) else {
                        continue;
                    };
                    if code == 4 && *old != o {
                        continue;
                    }
                    // MRRU and PAP are essential in this mode. Reject unsupported
                    // alternatives instead of claiming a negotiated bundle.
                    if o[0] == 17 || o[0] == 3 {
                        self.failed = true;
                        return;
                    }
                    let mut next = Vec::new();
                    for c in current {
                        if c[0] != o[0] {
                            next.extend(c);
                        }
                    }
                    self.offer = next;
                }
                self.id = self.id.wrapping_add(1);
                self.last_request = None;
            }
            5 => {
                self.push(cp(PROTO_LCP, 6, id, data));
                self.failed = true;
            }
            8 if data.starts_with(&MP.to_be_bytes()) => self.failed = true,
            10 if id == 0x7f && self.open() => self.echo_misses = 0,
            9 if self.open() => {
                let mut d = vec![0; 4];
                if data.len() > 4 {
                    d.extend(&data[4..]);
                }
                self.push(cp(PROTO_LCP, 10, id, &d));
            }
            _ => {}
        }
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        for f in &mut self.outgoing {
            wipe_frame(f);
        }
    }
}
fn send_frame(port: &mut dyn ModemPort, mut f: PppFrame, outbound: bool) -> io::Result<()> {
    let mut bytes = wire(&f);
    let result = if outbound {
        port.write_sip_dial_data(&bytes)
    } else {
        port.write_all(&bytes)
    };
    wipe_frame(&mut f);
    wipe(&mut bytes);
    result
}
fn enqueue_frame(q: &Mutex<VecDeque<u8>>, mut f: PppFrame) -> io::Result<()> {
    let mut bytes = wire(&f);
    let result = put(q, &bytes);
    wipe_frame(&mut f);
    wipe(&mut bytes);
    result
}

/// Accept long or short sequence headers; sequence numbers are extended
/// relative to the next expected sequence, including rollover.
#[derive(Default)]
struct Reassembly {
    next: u64,
    fragments: BTreeMap<u64, (bool, bool, Vec<u8>)>,
    progress: BTreeMap<u64, Option<u64>>,
    assembling: Option<Vec<u8>>,
    waiting: Option<Instant>,
    gap_skips: u64,
}
impl Reassembly {
    #[cfg(test)]
    fn push(&mut self, payload: &[u8], short: bool, now: Instant) -> Vec<PppFrame> {
        self.push_from(None, payload, short, now)
    }
    fn register(&mut self, id: u64) {
        self.progress.entry(id).or_insert(None);
    }
    fn remove(&mut self, id: u64) {
        self.progress.remove(&id);
    }
    fn push_from(
        &mut self,
        member: Option<u64>,
        payload: &[u8],
        short: bool,
        now: Instant,
    ) -> Vec<PppFrame> {
        let n = if short { 2 } else { 4 };
        if payload.len() < n
            || (if short {
                payload[0] & 0x30 != 0
            } else {
                payload[0] & 0x3f != 0
            })
        {
            return Vec::new();
        }
        let bits = if short { 12 } else { 24 };
        let modulo = 1u64 << bits;
        let seq = if short {
            u16::from_be_bytes([payload[0] & 15, payload[1]]) as u64
        } else {
            u32::from_be_bytes([0, payload[1], payload[2], payload[3]]) as u64
        };
        let d = (seq + modulo - (self.next % modulo)) % modulo;
        if d >= modulo / 2 {
            return Vec::new();
        }
        if let Some(id) = member {
            let extended = self.next + d;
            let previous = self.progress.entry(id).or_insert(None);
            if previous.is_some_and(|p| extended <= p) {
                return Vec::new();
            }
            *previous = Some(extended);
        }
        if d >= 256 {
            // Recover from a large loss without accepting fragments older
            // than our sequence window. Only resume at a packet boundary.
            if payload[0] & 0x80 == 0 {
                return Vec::new();
            }
            self.next += d;
            self.gap_skips += 1;
            self.fragments.clear();
            self.assembling = None;
            self.waiting = None;
            // The sequence is already recorded; insert the retained begin.
            return self.push_from(None, payload, short, now);
        }
        if payload.len() - n > MRRU + 2 {
            return Vec::new();
        }
        self.fragments.entry(self.next + d).or_insert_with(|| {
            (
                payload[0] & 0x80 != 0,
                payload[0] & 0x40 != 0,
                payload[n..].to_vec(),
            )
        });
        self.drain(now)
    }
    fn drain(&mut self, now: Instant) -> Vec<PppFrame> {
        let mut out = Vec::new();
        loop {
            let item = self.fragments.remove(&self.next);
            let Some((begin, end, bytes)) = item else {
                if self.fragments.is_empty() {
                    self.waiting = None;
                    break;
                }
                let wait = *self.waiting.get_or_insert(now);
                let min = self
                    .progress
                    .values()
                    .copied()
                    .collect::<Option<Vec<_>>>()
                    .and_then(|p| p.into_iter().min());
                let first = *self.fragments.keys().next().unwrap();
                if let Some(m) = min.filter(|m| *m > self.next) {
                    self.next = first.min(m);
                } else if now.saturating_duration_since(wait) >= GAP {
                    self.next = first;
                } else {
                    break;
                }
                self.gap_skips += 1;
                self.assembling = None;
                self.waiting = None;
                continue;
            };
            self.next += 1;
            self.waiting = None;
            if begin {
                self.assembling = Some(Vec::new());
            }
            if let Some(buf) = self.assembling.as_mut() {
                if buf.len() + bytes.len() > MRRU + 2 {
                    self.assembling = None;
                } else {
                    buf.extend(bytes);
                }
            }
            if end {
                if let Some(p) = self.assembling.take() {
                    if let Some(&first) = p.first() {
                        let (protocol, off) = if first & 1 != 0 {
                            (first as u16, 1)
                        } else if p.len() >= 2 && p[1] & 1 != 0 {
                            (u16::from_be_bytes([first, p[1]]), 2)
                        } else {
                            continue;
                        };
                        if protocol != MP
                            && protocol != PROTO_LCP
                            && protocol != PAP
                            && protocol != CHAP
                        {
                            out.push(frame(protocol, p[off..].to_vec()));
                        }
                    }
                }
            }
        }
        out
    }
}

fn fragment(seq: u64, short: bool, begin: bool, end: bool, data: &[u8]) -> PppFrame {
    let flags = (if begin { 0x80 } else { 0 }) | (if end { 0x40 } else { 0 });
    let mut p = if short {
        vec![flags | ((seq >> 8) as u8 & 15), seq as u8]
    } else {
        vec![flags, (seq >> 16) as u8, (seq >> 8) as u8, seq as u8]
    };
    p.extend(data);
    frame(MP, p)
}

struct Pipe {
    to_line: Mutex<VecDeque<u8>>,
    from_line: Mutex<VecDeque<u8>>,
    carrier: AtomicBool,
    ended: AtomicBool,
}
impl Default for Pipe {
    fn default() -> Self {
        Self {
            to_line: Mutex::new(VecDeque::with_capacity(MAX_QUEUE)),
            from_line: Mutex::new(VecDeque::with_capacity(MAX_QUEUE)),
            carrier: AtomicBool::new(false),
            ended: AtomicBool::new(false),
        }
    }
}
impl Drop for Pipe {
    fn drop(&mut self) {
        for q in [&mut self.to_line, &mut self.from_line] {
            if let Ok(q) = q.get_mut() {
                let (a, b) = q.as_mut_slices();
                wipe(a);
                wipe(b);
            }
        }
    }
}
fn put(q: &Mutex<VecDeque<u8>>, data: &[u8]) -> io::Result<()> {
    let mut q = q.lock().map_err(|_| io::Error::other("multilink queue"))?;
    if q.len() + data.len() > MAX_QUEUE {
        return Err(io::Error::other("multilink queue full"));
    }
    q.extend(data);
    Ok(())
}
fn get(q: &Mutex<VecDeque<u8>>, limit: usize) -> Vec<u8> {
    let mut q = q.lock().unwrap();
    let n = q.len().min(limit);
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let b = q.front_mut().unwrap();
        out.push(*b);
        wipe(std::slice::from_mut(b));
        q.pop_front();
    }
    out
}
#[derive(Clone)]
struct WirePort(Arc<Pipe>);
impl Read for WirePort {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let mut data = get(&self.0.to_line, b.len());
        b[..data.len()].copy_from_slice(&data);
        wipe(&mut data);
        if !data.is_empty() {
            Ok(data.len())
        } else if self.0.ended.load(Ordering::Acquire) {
            Ok(0)
        } else {
            Err(io::ErrorKind::WouldBlock.into())
        }
    }
}
impl Write for WirePort {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        put(&self.0.from_line, b)?;
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl ModemPort for WirePort {
    fn try_clone_modem_port(&self) -> io::Result<Box<dyn ModemPort>> {
        Ok(Box::new(self.clone()))
    }
    fn connect_reply(&mut self) -> String {
        self.0.carrier.store(true, Ordering::Release);
        String::new()
    }
}
struct Leg {
    pipe: Arc<Pipe>,
    link: Link,
}

/// Dial independently paced RTP/DSP workers, then relay one client's PPP
/// network-control/data protocols across the remote bundle.
pub(crate) fn dial(
    port: &mut dyn ModemPort,
    context: &crate::modem_sip::SipDialContext,
    target: &str,
    number: &str,
    trunk: Option<&crate::config::SipTrunkSettings>,
    mode: &str,
    count: u8,
    stop: &AtomicBool,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        (2..=MAX_LINKS as u8).contains(&count),
        "multilink count must be 2–8"
    );
    let mut endpoint = [0u8; 16];
    openssl::rand::rand_bytes(&mut endpoint)?;
    let cancel = Arc::new(AtomicBool::new(false));
    std::thread::scope(|scope| {
        let mut legs = Vec::new();
        for i in 0..count {
            let pipe = Arc::new(Pipe::default());
            let mut wire = WirePort(pipe.clone());
            let cancel = cancel.clone();
            let mut ctx = context.clone();
            if i != 0 {
                ctx.sound = false;
            }
            scope.spawn(move || {
                let _ = crate::modem_sip::run_sip_dial(
                    &mut wire, &ctx, target, number, trunk, mode, &cancel,
                );
                wire.0.ended.store(true, Ordering::Release);
            });
            legs.push(Leg {
                pipe,
                link: Link::new(true, false, &endpoint, false),
            });
        }
        let result = relay(port, &mut legs, stop);
        cancel.store(true, Ordering::Release);
        for leg in &legs {
            leg.pipe.ended.store(true, Ordering::Release);
        }
        let _ = port
            .send_result(3);
        result
    })
}
fn relay(port: &mut dyn ModemPort, legs: &mut [Leg], stop: &AtomicBool) -> anyhow::Result<()> {
    let started = Instant::now();
    let mut local = Link::new(false, true, &[], true);
    let mut creds: Option<Credentials> = None;
    let mut pending_pap = None;
    let mut connected = false;
    let mut identity: Option<(Option<Vec<u8>>, Option<usize>, bool)> = None;
    let mut reassembly = Reassembly::default();
    for i in 0..legs.len() {
        reassembly.register(i as u64);
    }
    let mut seq = 0u64;
    let mut cursor = 0usize;
    let mut pending = VecDeque::new();
    let mut incoming = VecDeque::new();
    let mut buf = [0u8; 4096];
    while !stop.load(Ordering::Acquire) && !port.disconnected() {
        let now = Instant::now();
        if legs
            .iter()
            .all(|l| l.pipe.ended.load(Ordering::Acquire) || l.link.failed)
        {
            anyhow::bail!("all multilink calls ended");
        }
        if !local.ready() && now.duration_since(started) > Duration::from_secs(150) {
            anyhow::bail!("multilink negotiation timed out");
        }
        if !connected && legs.iter().any(|l| l.pipe.carrier.load(Ordering::Acquire)) {
            let reply = port.connect_reply();
            port.write_all(reply.as_bytes())?;
            port.flush()?;
            connected = true;
        }
        if connected {
            match port.read(&mut buf) {
                Ok(0) => return Ok(()),
                Ok(n) => {
                    let mut request = None;
                    pending.extend(local.feed(&buf[..n], &mut request));
                    wipe(&mut buf[..n]);
                    if let Some((id, c)) = request {
                        if let Some(old) = &creds {
                            anyhow::ensure!(
                                old.user == c.user && old.password == c.password,
                                "client changed credentials during bundle"
                            );
                        } else {
                            creds = Some(c);
                        }
                        pending_pap = Some(id);
                    }
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::TimedOut
                            | io::ErrorKind::WouldBlock
                            | io::ErrorKind::Interrupted
                    ) => {}
                Err(e) => return Err(e.into()),
            }
            local.poll(now, None);
        }
        for (index, leg) in legs.iter_mut().enumerate() {
            if leg.pipe.ended.load(Ordering::Acquire) || leg.link.failed {
                reassembly.remove(index as u64);
            }
            if !leg.pipe.carrier.load(Ordering::Acquire)
                || leg.pipe.ended.load(Ordering::Acquire)
                || leg.link.failed
            {
                continue;
            }
            let mut data = get(&leg.pipe.from_line, 8192);
            let frames = leg.link.feed(&data, &mut None);
            wipe(&mut data);
            leg.link.poll(now, creds.as_ref());
            if leg.link.ready() {
                let ep = (
                    leg.link.peer.endpoint.clone(),
                    leg.link.peer.mrru,
                    leg.link.peer.short,
                );
                if identity.as_ref().is_some_and(|x| x != &ep) {
                    leg.link.failed = true;
                    leg.pipe.ended.store(true, Ordering::Release);
                    continue;
                }
                if identity.is_none() {
                    identity = Some(ep);
                }
                for f in frames {
                    if f.protocol == MP {
                        incoming.extend(reassembly.push_from(
                            Some(index as u64),
                            &f.payload,
                            false,
                            now,
                        ));
                    } else {
                        incoming.push_back(f);
                    }
                }
            }
            for f in leg.link.outgoing.drain(..) {
                enqueue_frame(&leg.pipe.to_line, f)?;
            }
            if leg.link.failed {
                leg.pipe.ended.store(true, Ordering::Release);
            }
        }
        incoming.extend(reassembly.drain(now));
        let active: Vec<usize> = legs
            .iter()
            .enumerate()
            .filter(|(_, l)| l.link.ready() && !l.pipe.ended.load(Ordering::Acquire))
            .map(|(i, _)| i)
            .collect();
        if !active.is_empty() {
            if let Some(id) = pending_pap.take() {
                local.accept_local(id, true);
            }
        }
        if local.failed {
            anyhow::bail!("client PPP negotiation failed");
        }
        if connected {
            for f in local.outgoing.drain(..) {
                send_frame(port, f, true)?;
            }
            if local.ready() && !active.is_empty() {
                while let Some(f) = incoming.pop_front() {
                    if f.payload.len() <= local.peer.mru {
                        send_frame(port, f, true)?;
                    }
                }
                while let Some(f) = pending.pop_front() {
                    let mut data = f.protocol.to_be_bytes().to_vec();
                    data.extend(f.payload);
                    if data.len() > MRRU
                        || active
                            .iter()
                            .any(|&i| data.len() - 2 > legs[i].link.peer.mrru.unwrap_or(0))
                    {
                        continue;
                    }
                    let mut offset = 0;
                    while offset < data.len() {
                        let idx = active[cursor % active.len()];
                        cursor = cursor.wrapping_add(1);
                        let leg = &legs[idx];
                        let header = if leg.link.peer.short { 2 } else { 4 };
                        let n = (data.len() - offset)
                            .min(256)
                            .min(leg.link.peer.mru - header);
                        let mf = fragment(
                            seq,
                            leg.link.peer.short,
                            offset == 0,
                            offset + n == data.len(),
                            &data[offset..offset + n],
                        );
                        put(&leg.pipe.to_line, &wire(&mf))?;
                        seq += 1;
                        offset += n;
                    }
                }
            }
            port.flush()?;
        }
        anyhow::ensure!(
            pending.len() < 128 && incoming.len() < 128,
            "multilink PPP backlog exceeded"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fragmented_packets_reassemble_in_sequence() {
        let now = Instant::now();
        let mut rx = Reassembly::default();
        let a = fragment(0, false, true, false, &[0, 0x21, 1]);
        let b = fragment(1, false, false, true, &[2, 3]);
        assert!(rx.push(&b.payload, false, now).is_empty());
        let p = rx.push(&a.payload, false, now);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].protocol, 0x21);
        assert_eq!(p[0].payload, [1, 2, 3]);
        assert!(rx.push(&b.payload, false, now).is_empty());
    }
    #[test]
    fn short_wrap_and_gap_recover() {
        let now = Instant::now();
        let mut rx = Reassembly {
            next: 4095,
            ..Default::default()
        };
        let end = fragment(4096, true, false, true, &[2]);
        let start = fragment(4095, true, true, false, &[0x21, 1]);
        assert!(rx.push(&end.payload, true, now).is_empty());
        assert_eq!(rx.push(&start.payload, true, now)[0].payload, [1, 2]);
        let next = fragment(4098, true, true, true, &[0x21, 3]);
        assert!(rx.push(&next.payload, true, now).is_empty());
        assert_eq!(rx.drain(now + GAP)[0].payload, [3]);
    }
    #[test]
    fn mp_reject_fails_closed() {
        let mut l = Link::new(true, false, &[1; 16], false);
        l.lcp(&cp(PROTO_LCP, 4, 1, &[17, 4, 5, 220]).payload);
        assert!(l.failed);
    }
    #[test]
    fn malformed_pap_does_not_read_past_frame() {
        assert!(pap_credentials(&[2, 1]).is_none());
        assert!(pap_credentials(&[1, b'a', 2, b'b']).is_none());
        let creds = pap_credentials(&[1, b'a', 1, b'b']).unwrap();
        assert_eq!(creds.user, b"a");
        assert_eq!(creds.password, b"b");
    }
}

// Receiver: a single network PPP/NAT machine per authenticated bundle.
// Each physical member still has its own LCP, framing, and link queue.
use crate::modem_link::{LinkProfile, LinkQueue};
use serial_nat::bridge::Bridge;
use std::sync::{atomic::AtomicU64, OnceLock, Weak};

pub(crate) struct Probe {
    decoder: PppDecoder,
}
impl Probe {
    pub(crate) fn new() -> Self {
        let mut decoder = PppDecoder::new(2048).sensitive();
        decoder.set_rx_accm(0);
        Self { decoder }
    }
    pub(crate) fn inspect(&mut self, bytes: &[u8]) -> Option<Vec<PppFrame>> {
        let mut frames = self.decoder.push_bytes(bytes);
        if frames.iter().any(|f| {
            f.protocol == PROTO_LCP
                && parse_cp(&f.payload).is_some_and(|(c, _, d)| {
                    c == 1
                        && options(d).is_some_and(|o| o.iter().any(|v| v[0] == 17 && v.len() == 4))
                })
        }) {
            Some(frames)
        } else {
            for f in &mut frames {
                wipe_frame(f);
            }
            None
        }
    }
}
#[derive(Clone, PartialEq, Eq)]
struct BundleKey {
    scope: String,
    user: Vec<u8>,
    endpoint: Option<Vec<u8>>,
}
impl Drop for BundleKey {
    fn drop(&mut self) {
        wipe(&mut self.user);
    }
}
struct Member {
    peer: Peer,
    queue: LinkQueue,
    sip_bps: Option<u32>,
    paced_bps: Option<u32>,
    scheduled_until: Instant,
}
struct Bundle {
    bridge: Bridge,
    salt: [u8; 32],
    verifier: [u8; 32],
    rx: Reassembly,
    seq: u64,
    cursor: usize,
    members: BTreeMap<u64, Member>,
    decoder: PppDecoder,
    closed: bool,
    profile: Option<LinkProfile>,
    downstream_overflow: bool,
    physical_serial_pacing: bool,
    tx_packets: u64,
    tx_fragments: u64,
    tx_drops: u64,
    rx_packets: u64,
    next_report: Instant,
}
impl Drop for Bundle {
    fn drop(&mut self) {
        wipe(&mut self.salt);
        wipe(&mut self.verifier);
    }
}
type SharedBundle = Arc<Mutex<Bundle>>;
static REGISTRY: OnceLock<Mutex<Vec<(BundleKey, Weak<Mutex<Bundle>>)>>> = OnceLock::new();
static NEXT_MEMBER: AtomicU64 = AtomicU64::new(1);
static SERVER_ENDPOINT: OnceLock<[u8; 16]> = OnceLock::new();

fn password_verifier(salt: &[u8; 32], creds: &Credentials) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(salt);
    hash.update([creds.user.len() as u8]);
    hash.update(&creds.user);
    hash.update(&creds.password);
    hash.finalize().into()
}
fn credentials_match(bundle: &Bundle, creds: &Credentials) -> bool {
    let mut candidate = password_verifier(&bundle.salt, creds);
    let ok = openssl::memcmp::eq(&bundle.verifier, &candidate);
    wipe(&mut candidate);
    ok
}
fn join_bundle(
    key: BundleKey,
    creds: &Credentials,
    peer: &Peer,
    bridge: Bridge,
    profile: Option<LinkProfile>,
    now: Instant,
) -> anyhow::Result<(SharedBundle, u64)> {
    anyhow::ensure!(
        !creds.user.is_empty() && !creds.password.is_empty(),
        "MLPPP requires nonempty credentials"
    );
    let registry = REGISTRY.get_or_init(|| Mutex::new(Vec::new()));
    let mut registry = registry
        .lock()
        .map_err(|_| io::Error::other("multilink registry"))?;
    registry.retain(|(_, b)| b.strong_count() > 0);
    let id = NEXT_MEMBER.fetch_add(1, Ordering::Relaxed);
    let member = Member {
        peer: peer.clone(),
        queue: LinkQueue::new(id),
        sip_bps: None,
        paced_bps: None,
        scheduled_until: now,
    };
    // Hybrid raw callers share the literal username "noproxy". Distinct
    // passwords are distinct bundles, even without endpoint discriminators.
    // A wrong password never joins an existing bundle.
    let shared_username = key.user.eq_ignore_ascii_case(b"noproxy") && bridge.config().direct_network;
    if let Some(shared) = registry
        .iter()
        .filter(|(k, _)| *k == key)
        .filter_map(|(_, b)| b.upgrade())
        .find(|b| !shared_username || b.lock().ok().is_some_and(|b| credentials_match(&b, creds)))
    {
        {
            let mut b = shared
                .lock()
                .map_err(|_| io::Error::other("multilink bundle"))?;
            anyhow::ensure!(
                !b.closed && !b.members.is_empty(),
                "multilink bundle closed"
            );
            anyhow::ensure!(
                credentials_match(&b, creds),
                "multilink credentials did not match"
            );
            anyhow::ensure!(b.members.len() < MAX_LINKS, "multilink bundle is full");
            anyhow::ensure!(
                b.members
                    .values()
                    .all(|m| m.peer.mrru == peer.mrru && m.peer.short == peer.short),
                "inconsistent multilink bundle parameters"
            );
            b.members.insert(id, member);
            b.rx.register(id);
        }
        tracing::info!("authenticated member joined an inbound multilink bundle");
        return Ok((shared, id));
    }
    anyhow::ensure!(registry.len() < 128, "too many multilink bundles");
    let mut salt = [0u8; 32];
    openssl::rand::rand_bytes(&mut salt)?;
    let mut verifier = password_verifier(&salt, creds);
    let mut bridge = bridge;
    bridge.start_ppp_bundle(now)?;
    let mut decoder = PppDecoder::new(2048).sensitive();
    decoder.set_rx_accm(0);
    let mut members = BTreeMap::new();
    members.insert(id, member);
    let mut rx = Reassembly::default();
    rx.register(id);
    let shared = Arc::new(Mutex::new(Bundle {
        bridge,
        salt,
        verifier,
        rx,
        seq: 0,
        cursor: 0,
        members,
        decoder,
        closed: false,
        profile,
        downstream_overflow: false,
        physical_serial_pacing: false,
        tx_packets: 0,
        tx_fragments: 0,
        tx_drops: 0,
        rx_packets: 0,
        next_report: now + Duration::from_secs(10),
    }));
    wipe(&mut salt);
    wipe(&mut verifier);
    registry.push((key, Arc::downgrade(&shared)));
    tracing::info!("created an authenticated inbound multilink bundle");
    Ok((shared, id))
}
struct Membership {
    bundle: SharedBundle,
    id: u64,
}
impl Drop for Membership {
    fn drop(&mut self) {
        let last = if let Ok(mut b) = self.bundle.lock() {
            b.members.remove(&self.id);
            b.rx.remove(self.id);
            if b.members.is_empty() {
                b.closed = true;
                wipe(&mut b.salt);
                wipe(&mut b.verifier);
                true
            } else {
                if b.bridge.sip_tcp_pacing_enabled() {
                    b.update_pacing_capacity(Instant::now());
                }
                false
            }
        } else {
            false
        };
        if last {
            if let Some(reg) = REGISTRY.get() {
                if let Ok(mut reg) = reg.lock() {
                    reg.retain(|(_, b)| !b.ptr_eq(&Arc::downgrade(&self.bundle)));
                }
            }
        }
    }
}
impl Bundle {
    fn sip_pacing_reason(&self) -> Option<&'static str> {
        if self.bridge.sip_tcp_pacing_enabled() {
            Some("bundle already paced")
        } else if self.bridge.needs_serial_pacing() {
            Some("serial TCP stall")
        } else if self.bridge.needs_multilink_sip_pacing() {
            Some("multilink TCP stall")
        } else if self.downstream_overflow {
            Some("multilink downstream queue overflow")
        } else {
            None
        }
    }

    fn enable_member_sip_pacing(&mut self, id: u64, port: &mut dyn ModemPort, now: Instant) -> bool {
        let Some(reason) = self.sip_pacing_reason() else {
            return false;
        };
        let Some(bps) = port.enable_sip_ppp_pacing() else {
            return false; // physical serial retains the existing gate
        };
        let effective_bps = self.profile.map_or(bps, |p| p.down_bps.min(bps));
        let member = self.members.get_mut(&id).expect("active member");
        member.paced_bps = Some(effective_bps);
        member.scheduled_until = now;
        let rto = self.update_pacing_capacity(now);
        tracing::info!(reason, bps, effective_bps, tcp_retry_ms = rto.as_millis() as u64,
            "MLPPP adaptive SIP data pacing enabled");
        true
    }

    fn update_pacing_capacity(&mut self, now: Instant) -> Duration {
        let rates: Vec<_> = self.members.values().filter_map(|m| m.paced_bps).collect();
        self.bridge.update_multilink_sip_pacing(&rates, now)
    }

    fn choose_fragment(&mut self, active: &[u64], packet: &[u8], offset: usize, now: Instant) -> (u64, usize) {
        let remaining = packet.len() - offset;
        if !self.bridge.sip_tcp_pacing_enabled() {
            let id = active[self.cursor % active.len()];
            self.cursor = self.cursor.wrapping_add(1);
            let peer = &self.members[&id].peer;
            let hdr = if peer.short { 2 } else { 4 };
            return (id, remaining.min(256).min(peer.mru - hdr));
        }

        // Do not stripe a small TCP packet across both modem rings. An
        // entire PPP packet needs only one MP frame when the peer MRU
        // permits it; larger packets still fragment as required.
        // Estimate wire completion rather than assigning equal numbers of
        // packets (a TCP ACK and a data packet have very different sizes).
        let fit = active.iter().any(|id| {
            let peer = &self.members[id].peer;
            remaining <= peer.mru - if peer.short { 2 } else { 4 }
        });
        let (id, n, due) = active.iter().filter_map(|&id| {
            let m = &self.members[&id];
            let hdr = if m.peer.short { 2 } else { 4 };
            let n = remaining.min(m.peer.mru - hdr);
            if fit && n != remaining {
                return None;
            }
            let rate = m.paced_bps.or(self.profile.map(|p| p.down_bps)).unwrap_or(33_600).max(1);
            let f = fragment(self.seq, m.peer.short, offset == 0, n == remaining, &packet[offset..offset+n]);
            let bytes = wire(&f).len() as u64;
            let duration = Duration::from_nanos((bytes * 8_000_000_000).div_ceil(u64::from(rate)));
            Some((id, n, m.scheduled_until.max(now) + duration))
        }).min_by_key(|&(_, _, due)| due).expect("at least one active member");
        self.members.get_mut(&id).unwrap().scheduled_until = due;
        (id, n)
    }

    fn report_paced(&mut self, now: Instant) {
        if self.bridge.sip_tcp_pacing_enabled() && now >= self.next_report {
            self.next_report = now + Duration::from_secs(10);
            let (tcp_in_flight, tcp_retries) = self.bridge.tcp_pacing_counters();
            tracing::info!(
                members = self.members.len(), rx_packets = self.rx_packets,
                tx_packets = self.tx_packets, tx_fragments = self.tx_fragments,
                tx_drops = self.tx_drops, rx_sequence = self.rx.next,
                rx_waiting_fragments = self.rx.fragments.len(), rx_gap_skips = self.rx.gap_skips,
                tcp_connections = self.bridge.active_tcp_connections(), tcp_in_flight, tcp_retries,
                "MLPPP adaptive data summary"
            );
        }
    }

    fn pump(&mut self, member: Option<u64>, frames: Vec<PppFrame>, now: Instant) {
        let mut packets = Vec::new();
        for f in frames {
            if f.protocol == MP {
                packets.extend(self.rx.push_from(member, &f.payload, false, now));
            } else {
                packets.push(f);
            }
        }
        packets.extend(self.rx.drain(now));
        self.rx_packets += packets.len() as u64;
        for p in packets {
            self.bridge.feed_serial_bytes(&wire(&p), now);
        }
        // Never increase the flight for a physical or unknown bearer.
        // Confirm every member independently; a departure lowers the cap.
        let sip_members = if self.members.values().all(|m| m.sip_bps.is_some()) {
            self.members.len()
        } else { 0 };
        let sip_bps = self.members.values().filter_map(|m| m.sip_bps)
            .map(|bps| self.profile.map_or(bps, |p| p.down_bps.min(bps)))
            .fold(0u32, u32::saturating_add);
        self.bridge.set_sip_window_members(sip_members, sip_bps, now);
        self.bridge.poll_network(now);
        let output = self.bridge.take_tx_bytes();
        let frames = self.decoder.push_bytes(&output);
        let active: Vec<u64> = self.members.keys().copied().collect();
        if active.is_empty() {
            return;
        }
        for f in frames {
            if f.protocol == PROTO_LCP {
                continue;
            }
            if active
                .iter()
                .any(|id| f.payload.len() > self.members[id].peer.mrru.unwrap_or(0))
            {
                continue;
            }
            let mut packet = f.protocol.to_be_bytes().to_vec();
            packet.extend(f.payload);
            self.tx_packets += 1;
            let mut offset = 0;
            while offset < packet.len() {
                let (id, n) = self.choose_fragment(&active, &packet, offset, now);
                let m = self.members.get_mut(&id).unwrap();
                let f = fragment(
                    self.seq,
                    m.peer.short,
                    offset == 0,
                    offset + n == packet.len(),
                    &packet[offset..offset + n],
                );
                let down = self.profile.map(|mut p| {
                    p.up_bps = p.down_bps;
                    p
                });
                // Even unshaped links get a finite queue to avoid memory
                // growth when the physical member stops draining it.
                if !m.queue.push(
                    wire(&f),
                    now,
                    down.or(Some(LinkProfile {
                        up_bps: 100_000_000,
                        down_bps: 100_000_000,
                        one_way_ms: 0,
                        jitter_ms: 0,
                        retry_per_10000: 0,
                        retry_ms: 0,
                    })),
                    true,
                ) {
                    // A dropped fragment can make the entire IP packet
                    // unusable even before the TCP retry detector fires.
                    self.downstream_overflow = true;
                    self.tx_drops += 1;
                }
                self.tx_fragments += 1;
                self.seq += 1;
                offset += n;
            }
        }
        self.report_paced(now);
    }
}

pub(crate) fn serve_inbound(
    port: &mut dyn ModemPort,
    bridge: Bridge,
    initial: Vec<PppFrame>,
    mut profile: Option<LinkProfile>,
    choose: impl FnOnce(&[u8], Bridge) -> anyhow::Result<(Bridge, String, Option<LinkProfile>)>,
    policy_valid: impl Fn() -> bool,
    stop: &AtomicBool,
) -> anyhow::Result<()> {
    let endpoint = if let Some(e) = SERVER_ENDPOINT.get() {
        *e
    } else {
        let mut e = [0; 16];
        openssl::rand::rand_bytes(&mut e)?;
        *SERVER_ENDPOINT.get_or_init(|| e)
    };
    let mut link = Link::new(true, true, &endpoint, true);
    // The ordinary PPP engine may already have sent its first LCP request.
    // Use a different identifier so its ACK cannot open this negotiation.
    link.id = 128;
    let mut creds = None;
    let _ = link.feed_frames(initial, &mut creds);
    let start = Instant::now();
    let mut checked = start;
    let mut sip_pacing = false;
    let mut serial_pacing = false;
    let mut membership: Option<Membership> = None;
    let mut bridge = Some(bridge);
    let mut choose = Some(choose);
    let mut input = [0u8; 4096];
    let mut up_queue = LinkQueue::new(NEXT_MEMBER.load(Ordering::Relaxed));
    let mut up_decoder = PppDecoder::new(2048).sensitive();
    up_decoder.set_rx_accm(0);
    while !stop.load(Ordering::Acquire) && !port.disconnected() {
        let now = Instant::now();
        if now.duration_since(checked) >= Duration::from_secs(1) {
            checked = now;
            if !policy_valid() {
                if let Some(m) = &membership {
                    m.bundle.lock().unwrap().closed = true;
                }
                return Ok(());
            }
        }
        if membership.is_none() && now.duration_since(start) > Duration::from_secs(30) {
            anyhow::bail!("inbound multilink authentication timed out");
        }
        link.poll(now, None);
        match port.read(&mut input) {
            Ok(0) => return Ok(()),
            Ok(n) => {
                let frames = link.feed(&input[..n], &mut creds);
                wipe(&mut input[..n]);
                for f in frames {
                    let _ = up_queue.push(wire(&f), Instant::now(), profile, true);
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut
                        | io::ErrorKind::WouldBlock
                        | io::ErrorKind::Interrupted
                ) => {}
            Err(e) => return Err(e.into()),
        }
        if link.open() {
            if let Some((id, c)) = creds.take() {
                if let Some(m) = &membership {
                    let b = m.bundle.lock().unwrap();
                    if !credentials_match(&b, &c) {
                        link.accept_local(id, false);
                    } else {
                        link.accept_local(id, true);
                    }
                } else {
                    if !policy_valid() { return Ok(()); }
                    let selected = choose.take().unwrap()(&c.user, bridge.take().unwrap());
                    let joined = selected.and_then(|(bridge, scope, selected_profile)| {
                        profile = selected_profile;
                        let key = BundleKey { scope, user: c.user.clone(), endpoint: link.peer.endpoint.clone() };
                        join_bundle(key, &c, &link.peer, bridge, profile, now)
                    });
                    match joined {
                        Ok((bundle, id_member)) => {
                            membership = Some(Membership {
                                bundle,
                                id: id_member,
                            });
                            link.accept_local(id, true);
                        }
                        Err(_) => link.accept_local(id, false),
                    }
                }
            }
        }
        for f in link.outgoing.drain(..) {
            send_frame(port, f, false)?;
        }
        if link.failed {
            return Ok(());
        }
        if let Some(m) = &membership {
            let frames = up_decoder.push_bytes(&up_queue.take_ready(Instant::now()));
            let out = {
                let mut b = m
                    .bundle
                    .lock()
                    .map_err(|_| io::Error::other("multilink bundle"))?;
                if b.closed {
                    return Ok(());
                }
                let now = Instant::now();
                b.members.get_mut(&m.id).unwrap().sip_bps = port.sip_ppp_bps();
                b.pump(Some(m.id), frames, now);
                if !sip_pacing {
                    sip_pacing = b.enable_member_sip_pacing(m.id, port, now);
                }
                serial_pacing |= b.bridge.needs_serial_pacing() || b.bridge.sip_tcp_pacing_enabled() || b.physical_serial_pacing;
                if serial_pacing && !sip_pacing && port.sip_ppp_bps().is_none() {
                    b.physical_serial_pacing = true;
                    b.bridge.protect_serial_after_stall();
                }
                b.members.get_mut(&m.id).unwrap().queue.take_ready(now)
            };
            // Preserve the upstream adaptive pacing for older serial clients
            // when the bundle's shared TCP proxy identifies that need.
            if serial_pacing && !sip_pacing && out.len() > 512 {
                for (i, chunk) in out.chunks(512).enumerate() {
                    if i != 0 {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    port.write_all(chunk)?;
                }
            } else if !out.is_empty() {
                port.write_all(&out)?;
            }
        }
        port.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod integration_tests {
    use super::*;
    use serial_nat::bridge::{BridgeConfig, LinkMode};

    fn test_bridge() -> Bridge {
        let mut cfg = BridgeConfig::default();
        cfg.link_mode = LinkMode::Ppp;
        cfg.egress_policy = serial_nat::egress::EgressPolicy::RetroOnly;
        Bridge::new(cfg).unwrap()
    }
    fn credentials(password: &[u8]) -> Credentials {
        Credentials {
            user: b"bond-user".to_vec(),
            password: password.to_vec(),
        }
    }
    fn exchange(a: &mut Link, b: &mut Link, creds: &Credentials) {
        let now = Instant::now();
        let mut request = None;
        for i in 0..15 {
            let t = now + Duration::from_secs(i);
            a.poll(t, Some(creds));
            b.poll(t, None);
            let frames = a.outgoing.drain(..).collect();
            b.feed_frames(frames, &mut request);
            if let Some((id, c)) = request.take() {
                assert_eq!(c.user, creds.user);
                assert_eq!(c.password, creds.password);
                b.accept_local(id, true);
            }
            let frames = b.outgoing.drain(..).collect();
            a.feed_frames(frames, &mut None);
            if a.ready() && b.ready() {
                return;
            }
        }
        panic!("MLPPP authentication failed in simulated peer exchange");
    }
    #[test]
    fn both_physical_links_negotiate_pap_and_mrru() {
        let c = credentials(b"unique-for-test");
        for _ in 0..2 {
            let mut caller = Link::new(true, false, &[1; 16], false);
            let mut answer = Link::new(true, true, &[2; 16], true);
            exchange(&mut caller, &mut answer, &c);
            assert_eq!(caller.peer.mrru, Some(MRRU));
            assert_eq!(answer.peer.mrru, Some(MRRU));
            assert_eq!(caller.peer.endpoint.as_ref().unwrap()[1..], [2; 16]);
        }
    }
    #[test]
    fn ordinary_lcp_does_not_trigger_probe() {
        let mut probe = Probe::new();
        let ordinary = wire(&cp(PROTO_LCP, 1, 1, &[1, 4, 5, 220]));
        assert!(probe.inspect(&ordinary).is_none());
        let mp = wire(&cp(PROTO_LCP, 1, 2, &[17, 4, 5, 220]));
        let n = mp.len() / 2;
        assert!(probe.inspect(&mp[..n]).is_none());
        assert!(probe.inspect(&mp[n..]).is_some());
    }
    #[test]
    fn multilink_sip_pacing_is_conditional_and_reaches_every_member() {
        struct TestSipPort(bool);
        impl Read for TestSipPort {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> { Ok(0) }
        }
        impl Write for TestSipPort {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> { Ok(bytes.len()) }
            fn flush(&mut self) -> io::Result<()> { Ok(()) }
        }
        impl ModemPort for TestSipPort {
            fn try_clone_modem_port(&self) -> io::Result<Box<dyn ModemPort>> {
                Ok(Box::new(Self(self.0)))
            }
            fn enable_sip_ppp_pacing(&mut self) -> Option<u32> {
                self.0 = true;
                Some(56_000)
            }
        }

        let now = Instant::now();
        let key = BundleKey {
            scope: "regression-adaptive-multilink".into(),
            user: b"bond-user".to_vec(),
            endpoint: Some(vec![4, 8, 1]),
        };
        let peer = Peer { mrru: Some(MRRU), ..Default::default() };
        let creds = credentials(b"test-password");
        let (bundle, id1) = join_bundle(key.clone(), &creds, &peer, test_bridge(), None, now).unwrap();
        let (_, id2) = join_bundle(key, &creds, &peer, test_bridge(), None, now).unwrap();
        let _first = Membership { bundle: bundle.clone(), id: id1 };
        let _second = Membership { bundle: bundle.clone(), id: id2 };
        let mut b = bundle.lock().unwrap();
        let mut first = TestSipPort(false);
        let mut second = TestSipPort(false);
        assert!(!b.enable_member_sip_pacing(id1, &mut first, now));
        assert!(!first.0 && !b.bridge.sip_tcp_pacing_enabled());

        // Saturate one member's real downstream queue, then let the
        // bundle enqueue its initial network negotiation packet.
        let profile = LinkProfile {
            up_bps: 56_000, down_bps: 56_000, one_way_ms: 0,
            jitter_ms: 0, retry_per_10000: 0, retry_ms: 0,
        };
        for _ in 0..16 {
            assert!(b.members.get_mut(&id1).unwrap().queue.push(
                vec![0; 1024], now, Some(profile), true));
        }
        b.pump(None, Vec::new(), now);
        assert!(b.downstream_overflow);
        assert_eq!(b.sip_pacing_reason(), Some("multilink downstream queue overflow"));
        let mut physical = WirePort(Arc::new(Pipe::default()));
        assert!(!b.enable_member_sip_pacing(id1, &mut physical, now));
        assert!(!b.bridge.sip_tcp_pacing_enabled());
        assert!(b.enable_member_sip_pacing(id1, &mut first, now));
        assert!(first.0 && b.bridge.sip_tcp_pacing_enabled());
        assert_eq!(b.sip_pacing_reason(), Some("bundle already paced"));
        assert!(b.enable_member_sip_pacing(id2, &mut second, now));
        assert!(second.0);
        // Two 512-byte TCP packets should each use one complete
        // MP frame, and the two independent modems share the work.
        let active = [id1, id2];
        let packet = vec![0x41; 554];
        let (a, n) = b.choose_fragment(&active, &packet, 0, now);
        assert_eq!(n, packet.len());
        let (other, n) = b.choose_fragment(&active, &packet, 0, now);
        assert_eq!(n, packet.len());
        assert_ne!(a, other);
        // Larger packets still respect each negotiated physical MRU.
        for m in b.members.values_mut() { m.peer.mru = 300; }
        let (_, n) = b.choose_fragment(&active, &packet, 0, now);
        assert_eq!(n, 296);
        let (_, n) = b.choose_fragment(&active, &packet, 296, now);
        assert_eq!(n, 258);
    }

    #[test]
    fn hybrid_noproxy_passwords_create_separate_bundles() {
        let now = Instant::now();
        let key = BundleKey { scope: "hybrid-raw-test".into(), user: b"noproxy".to_vec(), endpoint: None };
        let peer = Peer { mrru: Some(1500), ..Default::default() };
        let first = Credentials { user: key.user.clone(), password: b"unique-one".to_vec() };
        let second = Credentials { user: key.user.clone(), password: b"unique-two".to_vec() };
        let (a, _) = join_bundle(key.clone(), &first, &peer, test_bridge().raw_ppp_bridge().unwrap(), None, now).unwrap();
        let (b, _) = join_bundle(key.clone(), &second, &peer, test_bridge().raw_ppp_bridge().unwrap(), None, now).unwrap();
        let (again, _) = join_bundle(key, &first, &peer, test_bridge().raw_ppp_bridge().unwrap(), None, now).unwrap();
        assert!(!Arc::ptr_eq(&a, &b));
        assert!(Arc::ptr_eq(&a, &again));
        assert_eq!(a.lock().unwrap().members.len(), 2);
        assert_eq!(b.lock().unwrap().members.len(), 1);
    }

    #[test]
    fn bundle_matching_is_authenticated_and_survives_first_link_loss() {
        let now = Instant::now();
        let key = BundleKey {
            scope: "regression-policy-unique".into(),
            user: b"bond-user".to_vec(),
            endpoint: Some(vec![4, 1, 2, 3, 4]),
        };
        let peer = Peer {
            mrru: Some(1500),
            ..Default::default()
        };
        let good = credentials(b"secret-one");
        let bad = credentials(b"secret-two");
        let (bundle, id) =
            join_bundle(key.clone(), &good, &peer, test_bridge(), None, now).unwrap();
        let first = Membership {
            bundle: bundle.clone(),
            id,
        };
        assert!(join_bundle(key.clone(), &bad, &peer, test_bridge(), None, now).is_err());
        let (next, id2) = join_bundle(key.clone(), &good, &peer, test_bridge(), None, now).unwrap();
        let second = Membership {
            bundle: next.clone(),
            id: id2,
        };
        assert!(Arc::ptr_eq(&bundle, &next));
        assert_eq!(bundle.lock().unwrap().members.len(), 2);
        // Network negotiation belongs to the bundle, not either physical link.
        {
            let mut b = bundle.lock().unwrap();
            b.pump(None, Vec::new(), now);
            let mut frames = Vec::new();
            for member in b.members.values_mut() {
                frames.extend(
                    PppDecoder::new(2048)
                        .push_bytes(&member.queue.take_ready(now + Duration::from_secs(1))),
                );
            }
            assert!(frames.iter().any(|f| f.protocol == MP));
        }
        drop(first);
        assert_eq!(next.lock().unwrap().members.len(), 1);
        assert!(!next.lock().unwrap().closed);
        drop(second);
        assert!(next.lock().unwrap().closed);
        assert_eq!(next.lock().unwrap().verifier, [0; 32]);
        assert_eq!(next.lock().unwrap().salt, [0; 32]);
        assert!(!REGISTRY
            .get()
            .unwrap()
            .lock()
            .unwrap()
            .iter()
            .any(|(k, _)| *k == key));
        let (fresh, id3) = join_bundle(key, &bad, &peer, test_bridge(), None, now).unwrap();
        assert!(!Arc::ptr_eq(&fresh, &next));
        drop(Membership {
            bundle: fresh,
            id: id3,
        });
    }
    #[test]
    fn bundle_ipcp_and_icmp_over_two_members() {
        use serial_nat::{
            icmp::{build_icmp_echo, ICMP_ECHO_REPLY, ICMP_ECHO_REQUEST},
            ip::{build_ipv4_packet, Ipv4Packet, DEFAULT_TTL, PROTO_ICMP},
            ppp::PROTO_IPCP,
        };
        use std::net::Ipv4Addr;
        let now = Instant::now();
        let key = BundleKey {
            scope: "regression-ipcp-two".into(),
            user: b"bond-user".to_vec(),
            endpoint: Some(vec![4, 1]),
        };
        let peer = Peer {
            mrru: Some(1500),
            ..Default::default()
        };
        let c = credentials(b"test-password");
        let (shared, id1) = join_bundle(key.clone(), &c, &peer, test_bridge(), None, now).unwrap();
        let (_, id2) = join_bundle(key, &c, &peer, test_bridge(), None, now).unwrap();
        let _m1 = Membership {
            bundle: shared.clone(),
            id: id1,
        };
        let _m2 = Membership {
            bundle: shared.clone(),
            id: id2,
        };
        let mut b = shared.lock().unwrap();
        let mut rx = Reassembly::default();
        fn drain(b: &mut Bundle, rx: &mut Reassembly, now: Instant) -> Vec<PppFrame> {
            let mut out = Vec::new();
            for member in b.members.values_mut() {
                for f in PppDecoder::new(2048)
                    .push_bytes(&member.queue.take_ready(now + Duration::from_secs(1)))
                {
                    out.extend(rx.push(&f.payload, false, now));
                }
            }
            out
        }
        b.pump(None, Vec::new(), now);
        let req = drain(&mut b, &mut rx, now).remove(0);
        assert_eq!(req.protocol, PROTO_IPCP);
        let (_, id, opts) = parse_cp(&req.payload).unwrap();
        b.pump(
            None,
            vec![
                cp(PROTO_IPCP, 2, id, opts),
                cp(PROTO_IPCP, 1, 1, &[3, 6, 0, 0, 0, 0]),
            ],
            now,
        );
        let nak = drain(&mut b, &mut rx, now)
            .into_iter()
            .find(|f| f.payload[0] == 3)
            .unwrap();
        let (_, _, opts) = parse_cp(&nak.payload).unwrap();
        b.pump(None, vec![cp(PROTO_IPCP, 1, 2, opts)], now);
        assert!(drain(&mut b, &mut rx, now)
            .iter()
            .any(|f| f.protocol == PROTO_IPCP && f.payload[0] == 2));
        assert!(b.bridge.ppp().unwrap().is_ip_up());
        let guest = Ipv4Addr::new(10, 3, 3, 7);
        let gateway = Ipv4Addr::new(10, 3, 3, 1);
        let icmp = build_icmp_echo(ICMP_ECHO_REQUEST, 1, 1, &[0x5a; 500]);
        let mut packet = vec![0, 0x21];
        packet.extend(build_ipv4_packet(
            guest,
            gateway,
            PROTO_ICMP,
            1,
            DEFAULT_TTL,
            &icmp,
        ));
        let split = 250;
        b.pump(
            None,
            vec![fragment(1, false, false, true, &packet[split..])],
            now,
        );
        assert!(drain(&mut b, &mut rx, now).is_empty());
        b.pump(
            None,
            vec![fragment(0, false, true, false, &packet[..split])],
            now,
        );
        let reply = drain(&mut b, &mut rx, now)
            .into_iter()
            .find(|f| f.protocol == 0x21)
            .unwrap();
        assert_eq!(
            Ipv4Packet::parse(&reply.payload).unwrap().payload[0],
            ICMP_ECHO_REPLY
        );
        assert_eq!(b.bridge.stats.icmp_replies, 1);

        // Drive two more real IP packets through the paced bundle, rather
        // than merely testing the fragment chooser in isolation.
        for m in b.members.values_mut() {
            m.paced_bps = Some(56_000);
            m.scheduled_until = now;
        }
        b.update_pacing_capacity(now);
        b.pump(None, vec![
            fragment(2, false, true, true, &packet),
            fragment(3, false, true, true, &packet),
        ], now);
        let mut whole = Vec::new();
        for m in b.members.values_mut() {
            let frames = PppDecoder::new(2048).push_bytes(&m.queue.take_ready(now + Duration::from_secs(1)));
            assert_eq!(frames.len(), 1);
            assert_eq!(frames[0].payload[0] & 0xc0, 0xc0);
            whole.extend(frames);
        }
        // Independent links can arrive in the opposite order.
        whole.sort_by_key(|f| std::cmp::Reverse(f.payload[3]));
        assert!(rx.push(&whole[0].payload, false, now).is_empty());
        let replies = rx.push(&whole[1].payload, false, now);
        assert_eq!(replies.len(), 2);
        assert!(replies.iter().all(|f| Ipv4Packet::parse(&f.payload).unwrap().payload[0] == ICMP_ECHO_REPLY));
        assert_eq!(b.bridge.stats.icmp_replies, 3);
    }
    #[test]
    fn outbound_relay_bonds_two_legs_for_a_regular_client() {
        let local_pipe = Arc::new(Pipe::default());
        let pipes = [Arc::new(Pipe::default()), Arc::new(Pipe::default())];
        for pipe in &pipes {
            pipe.carrier.store(true, Ordering::Release);
        }
        let mut legs: Vec<Leg> = pipes
            .iter()
            .map(|p| Leg {
                pipe: p.clone(),
                link: Link::new(true, false, &[1; 16], false),
            })
            .collect();
        let mut local_port = WirePort(local_pipe.clone());
        let stop = AtomicBool::new(false);
        let c = credentials(b"simulated-dialup");
        let mut client = Link::new(false, false, &[], false);
        let mut peers = [
            Link::new(true, true, &[2; 16], true),
            Link::new(true, true, &[2; 16], true),
        ];
        let mut remote_rx = Reassembly::default();
        for i in 0..2 {
            remote_rx.register(i);
        }
        let mut sent = false;
        let mut outgoing_bits = 0;
        let mut returned = false;
        let mut result = false;
        let payload = vec![0x5a; 900];
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| relay(&mut local_port, &mut legs, &stop));
            let started = Instant::now();
            while started.elapsed() < Duration::from_secs(3) {
                let now = Instant::now();
                client.poll(now, Some(&c));
                let data = get(&local_pipe.from_line, 8192);
                for f in client.feed(&data, &mut None) {
                    if f.protocol == 0x21 && f.payload == payload {
                        result = true;
                    }
                }
                for f in client.outgoing.drain(..) {
                    enqueue_frame(&local_pipe.to_line, f).unwrap();
                }
                for i in 0..2 {
                    let data = get(&pipes[i].to_line, 8192);
                    let mut request = None;
                    let frames = peers[i].feed(&data, &mut request);
                    if let Some((id, creds)) = request {
                        assert_eq!(creds.password, c.password);
                        peers[i].accept_local(id, true);
                    }
                    peers[i].poll(now, None);
                    for f in peers[i].outgoing.drain(..) {
                        enqueue_frame(&pipes[i].from_line, f).unwrap();
                    }
                    for f in frames {
                        if f.protocol == MP {
                            outgoing_bits |= 1 << i;
                            for p in remote_rx.push_from(Some(i as u64), &f.payload, false, now) {
                                if p.protocol == 0x21 && p.payload == payload {
                                    returned = true;
                                }
                            }
                        }
                    }
                }
                if client.ready() && peers.iter().all(Link::ready) && !sent {
                    enqueue_frame(&local_pipe.to_line, frame(0x21, payload.clone())).unwrap();
                    sent = true;
                }
                if returned && outgoing_bits == 3 {
                    let mut packet = vec![0, 0x21];
                    packet.extend(&payload);
                    // Deliver the second fragment first, as different SIP
                    // paths legitimately have different playout delays.
                    enqueue_frame(
                        &pipes[1].from_line,
                        fragment(1, false, false, true, &packet[450..]),
                    )
                    .unwrap();
                    enqueue_frame(
                        &pipes[0].from_line,
                        fragment(0, false, true, false, &packet[..450]),
                    )
                    .unwrap();
                    returned = false;
                    outgoing_bits = 4;
                }
                if result {
                    break;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            stop.store(true, Ordering::Release);
            assert!(worker.join().unwrap().is_ok());
        });
        assert!(sent && result);
        assert_eq!(outgoing_bits, 4);
    }
    #[test]
    fn configured_count_is_optional() {
        let route: crate::config::DialProgramRoute =
            serde_json::from_str(r#"{"route_type":"sip","dial_number":"42","command":"42"}"#)
                .unwrap();
        assert_eq!(route.sip_trunk.multilink_count, None);
        let route: crate::config::DialProgramRoute =
            serde_json::from_str(r#"{"route_type":"sip","sip_trunk":{"multilink_count":4}}"#)
                .unwrap();
        assert_eq!(route.sip_trunk.multilink_count, Some(4));
        assert!(!route.sip_trunk.is_set());
    }
}
