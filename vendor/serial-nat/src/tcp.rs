//! Userspace bidirectional TCP proxy (inbound port-forwarding + outbound NAT)
//! tuned for vintage 16-bit TCP/IP stacks such as ELKS `ktcp`.

use std::sync::{Arc, Mutex};
use crate::dns_names::DnsNames;
use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, SocketAddrV4, TcpListener, TcpStream};
use std::os::unix::io::{AsRawFd, FromRawFd};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::ip::{transport_checksum, IPV4_MIN_HDR_LEN, PROTO_TCP};

/// Associates the bytes written by the private HTTP listener with the real PPP
/// guest ACKs. Local TCP socket writes can finish minutes before a slow serial
/// client receives them, so writes alone are not a reliable activity signal.
/// Ranges preserve attribution when a keep-alive connection serves two tabs.
type Activity = std::sync::Weak<Mutex<Instant>>;
type ConnIdentity = (SocketAddr, SocketAddr); // host client, private listener
struct ActivityRange { start: u64, end: u64, activity: Activity }
struct AckTracking { written: u64, acked: u64, ranges: VecDeque<ActivityRange>, last_event: Instant }
static ACK_TRACKING: std::sync::OnceLock<Mutex<HashMap<ConnIdentity, AckTracking>>> = std::sync::OnceLock::new();
fn ack_tracking() -> &'static Mutex<HashMap<ConnIdentity, AckTracking>> { ACK_TRACKING.get_or_init(|| Mutex::new(HashMap::new())) }
pub fn track_http_connection(peer: SocketAddr, listener: SocketAddr) {
    if let Ok(mut map) = ack_tracking().lock() {
        map.retain(|_, v| v.last_event.elapsed() < Duration::from_secs(3600));
        map.insert((peer, listener), AckTracking { written: 0, acked: 0, ranges: VecDeque::new(), last_event: Instant::now() });
    }
}
type ConnectionPolicies = HashMap<ConnIdentity, crate::egress::EgressPolicy>;
static CONNECTION_POLICIES: std::sync::OnceLock<Mutex<ConnectionPolicies>> = std::sync::OnceLock::new();
fn connection_policies() -> &'static Mutex<ConnectionPolicies> { CONNECTION_POLICIES.get_or_init(|| Mutex::new(HashMap::new())) }
pub fn connection_policy(peer: SocketAddr, listener: SocketAddr) -> Option<crate::egress::EgressPolicy> {
    connection_policies().lock().ok()?.get(&(peer, listener)).cloned()
}
fn register_connection_policy(stream: &TcpStream, target: SocketAddrV4, policy: &crate::egress::EgressPolicy) {
    if let Ok(peer) = stream.local_addr() {
        if let Ok(mut map) = connection_policies().lock() { map.insert((peer, SocketAddr::V4(target)), policy.clone()); }
    }
}
fn touch_activity(a: &Activity) { if let Some(a) = a.upgrade() { if let Ok(mut t) = a.lock() { *t = Instant::now(); } } }
pub fn note_http_write(peer: SocketAddr, listener: SocketAddr, len: usize, activity: Option<&Arc<Mutex<Instant>>>) {
    if let Ok(mut map) = ack_tracking().lock() {
        if let Some(t) = map.get_mut(&(peer, listener)) {
            let start = t.written; t.written = t.written.saturating_add(len as u64); t.last_event = Instant::now();
            if let Some(activity) = activity {
                let a = Arc::downgrade(activity);
                if t.acked > start { touch_activity(&a); }
                if t.acked < t.written {
                    if let Some(last) = t.ranges.back_mut() {
                        if last.end == start && std::sync::Weak::ptr_eq(&last.activity, &a) { last.end = t.written; return; }
                    }
                    t.ranges.push_back(ActivityRange { start, end: t.written, activity: a });
                }
            }
        }
    }
}
fn note_guest_ack(stream: &TcpStream, n: usize) {
    if n == 0 { return; }
    let (Ok(peer), Ok(listener)) = (stream.local_addr(), stream.peer_addr()) else { return; };
    if let Ok(mut map) = ack_tracking().lock() {
        if let Some(t) = map.get_mut(&(peer, listener)) {
            let previous = t.acked; t.acked = t.acked.saturating_add(n as u64); t.last_event = Instant::now();
            for range in &t.ranges {
                if range.start >= t.acked { break; }
                if range.end > previous { touch_activity(&range.activity); }
            }
            while t.ranges.front().is_some_and(|r| r.end <= t.acked) { t.ranges.pop_front(); }
        }
    }
}
impl Drop for TcpConn {
    fn drop(&mut self) {
        if let Some(stream) = &self.stream {
            if let (Ok(peer), Ok(listener)) = (stream.local_addr(), stream.peer_addr()) {
                if let Ok(mut map) = ack_tracking().lock() { map.remove(&(peer, listener)); }
                if let Ok(mut map) = connection_policies().lock() { map.remove(&(peer, listener)); }
            }
        }
    }
}

pub const TCP_MIN_HDR_LEN: usize = 20;

pub const FLAG_FIN: u8 = 0x01;
pub const FLAG_SYN: u8 = 0x02;
pub const FLAG_RST: u8 = 0x04;
pub const FLAG_PSH: u8 = 0x08;
pub const FLAG_ACK: u8 = 0x10;
pub const FLAG_URG: u8 = 0x20;

/// Maximum TCP segment payload size we advertise and transmit (friendly to 8086 / ELKS).
pub const MAX_BRIDGE_MSS: u16 = 512;
const DEFAULT_PEER_MSS: u16 = 536;
const MIN_MSS: u16 = 64;

const OUR_RCV_BUF_CAP: usize = 8192;
const MAX_SND_BUF: usize = 16384;
/// Limit unacked bytes in flight so we don't overrun non-FIFO serial RX rings.
const MAX_IN_FLIGHT_SEGS: usize = 4;

pub const INITIAL_RTO: Duration = Duration::from_millis(1000);
const MAX_RTO: Duration = Duration::from_secs(16);
const MAX_RETRIES: u32 = 6;
const PERSIST_INTERVAL: Duration = Duration::from_millis(1000);
const TIME_WAIT_DURATION: Duration = Duration::from_secs(4);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const HALF_CLOSED_TIMEOUT: Duration = Duration::from_secs(30);
const ESTABLISHED_IDLE_TIMEOUT: Duration = Duration::from_secs(3600);

const EPHEMERAL_PORT_START: u16 = 40_000;
const EPHEMERAL_PORT_END: u16 = 60_000;

/// Port forwarding rule (`127.0.0.1:host_port` -> `guest_ip:guest_port`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PortForward {
    pub bind_ip: Ipv4Addr,
    pub host_port: u16,
    pub guest_port: u16,
}

/// Parsed TCP segment with validated checksum and MSS option extraction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TcpSegment<'a> {
    pub src_port: u16,
    pub dst_port: u16,
    pub seq: u32,
    pub ack: u32,
    pub flags: u8,
    pub window: u16,
    pub mss: Option<u16>,
    pub payload: &'a [u8],
}

impl<'a> TcpSegment<'a> {
    /// Parses and validates a TCP segment (header length, options, and RFC 1071 checksum).
    pub fn parse(src_ip: Ipv4Addr, dst_ip: Ipv4Addr, raw: &'a [u8]) -> Option<Self> {
        if raw.len() < TCP_MIN_HDR_LEN {
            return None;
        }
        let data_offset = usize::from(raw[12] >> 4) * 4;
        if data_offset < TCP_MIN_HDR_LEN || data_offset > raw.len() {
            return None;
        }
        if transport_checksum(src_ip, dst_ip, PROTO_TCP, raw) != 0 {
            return None;
        }

        let src_port = u16::from_be_bytes([raw[0], raw[1]]);
        let dst_port = u16::from_be_bytes([raw[2], raw[3]]);
        let seq = u32::from_be_bytes([raw[4], raw[5], raw[6], raw[7]]);
        let ack = u32::from_be_bytes([raw[8], raw[9], raw[10], raw[11]]);
        let flags = raw[13] & 0x3F;
        let window = u16::from_be_bytes([raw[14], raw[15]]);

        // Parse TCP options for MSS (kind=2, len=4).
        let mut mss = None;
        let opts = &raw[TCP_MIN_HDR_LEN..data_offset];
        let mut i = 0;
        while i < opts.len() {
            match opts[i] {
                0 => break, // End of Option List
                1 => {
                    i += 1; // NOP
                }
                kind => {
                    if i + 1 >= opts.len() {
                        break;
                    }
                    let opt_len = usize::from(opts[i + 1]);
                    if opt_len < 2 || i + opt_len > opts.len() {
                        break;
                    }
                    if kind == 2 && opt_len == 4 {
                        mss = Some(u16::from_be_bytes([opts[i + 2], opts[i + 3]]));
                    }
                    i += opt_len;
                }
            }
        }

        Some(Self {
            src_port,
            dst_port,
            seq,
            ack,
            flags,
            window,
            mss,
            payload: &raw[data_offset..],
        })
    }
}

/// Parameters for building a TCP segment.
#[derive(Debug, Clone, Copy)]
pub struct TcpBuildArgs<'a> {
    pub src_ip: Ipv4Addr,
    pub dst_ip: Ipv4Addr,
    pub src_port: u16,
    pub dst_port: u16,
    pub seq: u32,
    pub ack: u32,
    pub flags: u8,
    pub window: u16,
    pub mss: Option<u16>,
    pub payload: &'a [u8],
}

/// Builds a TCP segment with optional 4-byte MSS option and computed checksum.
pub fn build_tcp_segment(args: TcpBuildArgs<'_>) -> Vec<u8> {
    let hdr_len = if args.mss.is_some() {
        24
    } else {
        TCP_MIN_HDR_LEN
    };
    let mut seg = Vec::with_capacity(hdr_len + args.payload.len());
    seg.extend_from_slice(&args.src_port.to_be_bytes());
    seg.extend_from_slice(&args.dst_port.to_be_bytes());
    seg.extend_from_slice(&args.seq.to_be_bytes());
    seg.extend_from_slice(&args.ack.to_be_bytes());
    seg.push(((hdr_len / 4) as u8) << 4);
    seg.push(args.flags);
    seg.extend_from_slice(&args.window.to_be_bytes());
    seg.extend_from_slice(&0u16.to_be_bytes()); // checksum placeholder
    seg.extend_from_slice(&0u16.to_be_bytes()); // urgent pointer
    if let Some(mss) = args.mss {
        seg.push(2); // MSS option kind
        seg.push(4); // MSS option length
        seg.extend_from_slice(&mss.to_be_bytes());
    }
    seg.extend_from_slice(args.payload);

    let cksum = transport_checksum(args.src_ip, args.dst_ip, PROTO_TCP, &seg);
    seg[16..18].copy_from_slice(&cksum.to_be_bytes());
    seg
}

#[cfg(test)]
#[inline]
fn seq_lt(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) < 0
}

#[inline]
fn seq_le(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) <= 0
}

#[inline]
fn seq_gt(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) > 0
}

#[inline]
fn seq_ge(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) >= 0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct ConnKey {
    guest_ip: Ipv4Addr,
    guest_port: u16,
    remote_ip: Ipv4Addr,
    remote_port: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TcpState {
    /// Outbound NAT: waiting for host non-blocking `connect()` to finish.
    HostConnecting,
    /// Inbound port-forward: sent `SYN` to guest, awaiting guest `SYN-ACK`.
    SynSent,
    /// Outbound NAT: sent `SYN-ACK` to guest, awaiting guest `ACK`.
    SynReceived,
    /// Bidirectional data transfer.
    Established,
    /// Guest sent `FIN`; still delivering remaining host->guest data.
    CloseWait,
    /// Host hit EOF and we sent `FIN`; waiting for guest `ACK` and `FIN`.
    FinWait1,
    /// Our `FIN` was ACKed; waiting for guest `FIN`.
    FinWait2,
    /// Simultaneous close: received guest `FIN` before our `FIN` was ACKed.
    Closing,
    /// Guest sent `FIN`, then we sent `FIN`; waiting for final `ACK`.
    LastAck,
    /// Waiting briefly to ACK any retransmitted guest `FIN`.
    TimeWait(Instant),
}

/// A session-wide, ACK-clocked window for confirmed SIP bearers.  Increase
/// at most once per 250 ms and only after a full useful flight was ACKed.
/// A loss cuts the window and freezes growth for ten seconds; the existing
/// persistent-stall detector may still latch the stricter pacing policy.
struct AdaptiveWindow {
    segments: usize,
    ceiling: usize,
    acknowledged: usize,
    next_growth: Instant,
    recovery_until: Option<Instant>,
}
impl AdaptiveWindow {
    fn ceiling(links: usize, bps: u32) -> usize {
        let segments = (bps as usize / 8 / usize::from(MAX_BRIDGE_MSS)).max(MAX_IN_FLIGHT_SEGS);
        segments.min((4 * links.clamp(1, 8)).max(12))
            .min(MAX_SND_BUF / usize::from(MAX_BRIDGE_MSS))
    }
    fn new(links: usize, bps: u32, now: Instant) -> Self {
        Self { segments: MAX_IN_FLIGHT_SEGS, ceiling: Self::ceiling(links, bps),
            acknowledged: 0, next_growth: now + Duration::from_millis(250), recovery_until: None }
    }
    fn capacity(&mut self, links: usize, bps: u32) {
        self.ceiling = Self::ceiling(links, bps);
        self.segments = self.segments.min(self.ceiling);
        self.acknowledged = 0;
    }
    fn acknowledge(&mut self, bytes: usize, mss: usize, now: Instant) {
        if now < self.next_growth { return; }
        self.acknowledged = self.acknowledged.saturating_add(bytes);
        if self.acknowledged >= self.segments * mss && self.segments < self.ceiling {
            self.segments += 1;
            self.acknowledged = 0;
            self.next_growth = now + Duration::from_millis(250);
        }
    }
    fn loss(&mut self, now: Instant) {
        // Losses within the same recovery period cannot repeatedly halve
        // the window. Extend the quiet period, however.
        if self.recovery_until.is_none_or(|until| now >= until) {
            self.segments = (self.segments / 2).max(MAX_IN_FLIGHT_SEGS);
        }
        self.acknowledged = 0;
        self.next_growth = now + Duration::from_secs(10);
        self.recovery_until = Some(self.next_growth);
    }
}

struct TcpConn {
    key: ConnKey,
    state: TcpState,
    stream: Option<TcpStream>,
    socks: Option<crate::socks5::ConnectAttempts>,

    // Sequence tracking (our side = remote -> guest, peer side = guest -> remote).
    snd_una: u32,
    snd_nxt: u32,
    rcv_nxt: u32,
    peer_wnd: u16,
    eff_mss: usize,

    // Buffers.
    /// Bytes read from host `TcpStream`, starting at `snd_una`.
    snd_buf: VecDeque<u8>,
    /// Bytes received from guest, waiting to be written to host `TcpStream`.
    to_host: VecDeque<u8>,

    // Half-close & flow-control bookkeeping.
    host_eof: bool,
    fin_sent: bool,
    fin_acked: bool,
    guest_fin_rcvd: bool,
    host_write_shutdown: bool,
    last_adv_wnd: u16,

    // Per-session adaptive policy; ordinary serial clients keep defaults.
    max_in_flight_segs: usize,
    defer_tx: bool,
    initial_rto: Duration,
    // Timers and retransmission state.
    rto: Duration,
    retries: u32,
    rtx_deadline: Option<Instant>,
    persist_deadline: Option<Instant>,
    dup_acks: u32,
    created_at: Instant,
    last_active: Instant,
}

impl TcpConn {
    fn our_window(&self) -> u16 {
        let free = OUR_RCV_BUF_CAP.saturating_sub(self.to_host.len());
        u16::try_from(free).unwrap_or(u16::MAX)
    }

    fn build_seg(&mut self, flags: u8, seq: u32, mss: Option<u16>, payload: &[u8]) -> Vec<u8> {
        let wnd = self.our_window();
        self.last_adv_wnd = wnd;
        build_tcp_segment(TcpBuildArgs {
            src_ip: self.key.remote_ip,
            dst_ip: self.key.guest_ip,
            src_port: self.key.remote_port,
            dst_port: self.key.guest_port,
            seq,
            ack: if flags & FLAG_ACK != 0 {
                self.rcv_nxt
            } else {
                0
            },
            flags,
            window: wnd,
            mss,
            payload,
        })
    }

    fn send_ack<F>(&mut self, emit_ip: &mut F)
    where
        F: FnMut(Ipv4Addr, Ipv4Addr, u8, &[u8]),
    {
        let seg = self.build_seg(FLAG_ACK, self.snd_nxt, None, &[]);
        emit_ip(self.key.remote_ip, self.key.guest_ip, PROTO_TCP, &seg);
    }

    fn send_rst<F>(&mut self, emit_ip: &mut F)
    where
        F: FnMut(Ipv4Addr, Ipv4Addr, u8, &[u8]),
    {
        let flags = if self.state == TcpState::SynSent {
            FLAG_RST
        } else {
            FLAG_RST | FLAG_ACK
        };
        let seg = self.build_seg(flags, self.snd_nxt, None, &[]);
        emit_ip(self.key.remote_ip, self.key.guest_ip, PROTO_TCP, &seg);
    }

    fn arm_rtx_if_needed(&mut self, now: Instant) {
        if self.rtx_deadline.is_none() && self.snd_una != self.snd_nxt {
            self.rtx_deadline = Some(now + self.rto);
        }
    }

    /// Flushes any guest->host buffered bytes to the host `TcpStream`.
    /// Returns `Err` if the host stream broke and connection should be reset.
    fn flush_to_host(&mut self, emit_ip: &mut impl FnMut(Ipv4Addr, Ipv4Addr, u8, &[u8])) -> bool {
        let Some(ref mut stream) = self.stream else {
            return true;
        };

        while !self.to_host.is_empty() {
            let (front, _) = self.to_host.as_slices();
            match stream.write(front) {
                Ok(0) => {
                    return false;
                }
                Ok(n) => {
                    self.to_host.drain(..n);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return false,
            }
        }

        if self.to_host.is_empty() && self.guest_fin_rcvd && !self.host_write_shutdown {
            let _ = stream.shutdown(Shutdown::Write);
            self.host_write_shutdown = true;
        }

        // If we previously advertised a closed/tiny window and now have room, update guest.
        if self.last_adv_wnd < self.eff_mss as u16
            && self.our_window() >= self.eff_mss as u16
            && matches!(
                self.state,
                TcpState::Established | TcpState::FinWait1 | TcpState::FinWait2
            )
        {
            self.send_ack(emit_ip);
        }

        true
    }

    /// Reads available bytes from host `TcpStream` into `snd_buf`.
    /// Returns `false` if the host connection reset unexpectedly.
    fn read_from_host(&mut self, now: Instant) -> bool {
        if self.host_eof || !matches!(self.state, TcpState::Established | TcpState::CloseWait) {
            return true;
        }
        let Some(ref mut stream) = self.stream else {
            return true;
        };

        let mut tmp = [0u8; 2048];
        while self.snd_buf.len() < MAX_SND_BUF {
            let want = (MAX_SND_BUF - self.snd_buf.len()).min(tmp.len());
            match stream.read(&mut tmp[..want]) {
                Ok(0) => {
                    self.host_eof = true;
                    self.last_active = now;
                    break;
                }
                Ok(n) => {
                    self.snd_buf.extend(&tmp[..n]);
                    self.last_active = now;
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return false,
            }
        }
        true
    }

    /// Transmits newly queued data or `FIN` to the guest respecting `peer_wnd` and `eff_mss`.
    fn transmit_pending<F>(&mut self, now: Instant, link_budget: usize, emit_ip: &mut F)
    where
        F: FnMut(Ipv4Addr, Ipv4Addr, u8, &[u8]),
    {
        if !matches!(self.state, TcpState::Established | TcpState::CloseWait) {
            return;
        }

        let max_in_flight = self.eff_mss * self.max_in_flight_segs;
        let start_seq = self.snd_nxt;

        loop {
            if self.fin_sent {
                break;
            }
            let in_flight = self.snd_nxt.wrapping_sub(self.snd_una) as usize;
            let unsent_len = self.snd_buf.len().saturating_sub(in_flight);

            if unsent_len == 0 {
                if self.host_eof {
                    // All buffered host data has been transmitted; send clean FIN|ACK.
                    let seg = self.build_seg(FLAG_FIN | FLAG_ACK, self.snd_nxt, None, &[]);
                    emit_ip(self.key.remote_ip, self.key.guest_ip, PROTO_TCP, &seg);
                    self.snd_nxt = self.snd_nxt.wrapping_add(1);
                    self.fin_sent = true;
                    self.state = match self.state {
                        TcpState::Established => TcpState::FinWait1,
                        TcpState::CloseWait => TcpState::LastAck,
                        other => other,
                    };
                    self.persist_deadline = None;
                    self.last_active = now;
                    self.arm_rtx_if_needed(now);
                }
                break;
            }

            let wnd_end = self.snd_una.wrapping_add(u32::from(self.peer_wnd));
            let wnd_avail = if seq_gt(wnd_end, self.snd_nxt) {
                wnd_end.wrapping_sub(self.snd_nxt) as usize
            } else {
                0
            };
            let pipe_avail = max_in_flight.saturating_sub(in_flight);
            let remaining = link_budget.saturating_sub(self.snd_nxt.wrapping_sub(start_seq) as usize);
            let can_send = unsent_len.min(wnd_avail).min(pipe_avail).min(remaining);

            if can_send == 0 {
                // Zero-window persist timer when peer_wnd == 0 and nothing in flight.
                if self.peer_wnd == 0 && in_flight == 0 {
                    if let Some(deadline) = self.persist_deadline {
                        if now >= deadline {
                            let b = [self.snd_buf[0]];
                            let seg = self.build_seg(FLAG_PSH | FLAG_ACK, self.snd_nxt, None, &b);
                            emit_ip(self.key.remote_ip, self.key.guest_ip, PROTO_TCP, &seg);
                            self.snd_nxt = self.snd_nxt.wrapping_add(1);
                            self.persist_deadline = Some(now + PERSIST_INTERVAL);
                            self.arm_rtx_if_needed(now);
                        }
                    } else {
                        self.persist_deadline = Some(now + PERSIST_INTERVAL);
                    }
                }
                break;
            }

            self.persist_deadline = None;
            let chunk_len = can_send.min(self.eff_mss);
            let mut payload = Vec::with_capacity(chunk_len);
            payload.extend(
                self.snd_buf
                    .range(in_flight..(in_flight + chunk_len))
                    .copied(),
            );
            let flags = if in_flight + chunk_len == self.snd_buf.len() {
                FLAG_PSH | FLAG_ACK
            } else {
                FLAG_ACK
            };
            let seg = self.build_seg(flags, self.snd_nxt, None, &payload);
            emit_ip(self.key.remote_ip, self.key.guest_ip, PROTO_TCP, &seg);
            self.snd_nxt = self.snd_nxt.wrapping_add(chunk_len as u32);
            self.last_active = now;
            self.arm_rtx_if_needed(now);
        }
    }

    /// Retransmits the earliest unacknowledged segment (used by both RTO and fast retransmit).
    fn retransmit_earliest<F>(&mut self, our_mss: u16, emit_ip: &mut F)
    where
        F: FnMut(Ipv4Addr, Ipv4Addr, u8, &[u8]),
    {
        match self.state {
            TcpState::SynSent => {
                let seg = self.build_seg(FLAG_SYN, self.snd_una, Some(our_mss), &[]);
                emit_ip(self.key.remote_ip, self.key.guest_ip, PROTO_TCP, &seg);
            }
            TcpState::SynReceived => {
                let seg = self.build_seg(FLAG_SYN | FLAG_ACK, self.snd_una, Some(our_mss), &[]);
                emit_ip(self.key.remote_ip, self.key.guest_ip, PROTO_TCP, &seg);
            }
            _ => {
                let in_flight = self.snd_nxt.wrapping_sub(self.snd_una) as usize;
                if in_flight == 0 {
                    return;
                }
                if !self.snd_buf.is_empty() {
                    let len = self.snd_buf.len().min(self.eff_mss).min(in_flight);
                    let mut payload = Vec::with_capacity(len);
                    payload.extend(self.snd_buf.range(..len).copied());
                    let flags = if len == self.snd_buf.len() {
                        FLAG_PSH | FLAG_ACK
                    } else {
                        FLAG_ACK
                    };
                    let seg = self.build_seg(flags, self.snd_una, None, &payload);
                    emit_ip(self.key.remote_ip, self.key.guest_ip, PROTO_TCP, &seg);
                } else if self.fin_sent && !self.fin_acked {
                    let seg = self.build_seg(FLAG_FIN | FLAG_ACK, self.snd_una, None, &[]);
                    emit_ip(self.key.remote_ip, self.key.guest_ip, PROTO_TCP, &seg);
                }
            }
        }
    }
}

struct BoundForward {
    listener: TcpListener,
    local_addr: SocketAddr,
    guest_port: u16,
}

/// Local service ports used to transparently answer PPP mail connections.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MailProxyPorts {
    pub smtp: Option<u16>,
    pub pop3: Option<u16>,
    pub imap: Option<u16>,
}

/// Opt-in hostname-scoped interception for the legacy RetroWeb services.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ServiceRouting {
    pub external_mail: bool,
    pub external_messenger: bool,
}

impl ServiceRouting {
    pub fn effective(self, policy: &crate::egress::EgressPolicy) -> Self {
        match policy {
            crate::egress::EgressPolicy::RetroOnly => Self::default(),
            crate::egress::EgressPolicy::Socks5(pool) if pool.is_empty() => Self::default(),
            _ => self,
        }
    }
}

// Only the providers implemented by RetroWeb, including their legacy aliases
// and the explicit RetroWeb service host. A suffix must be a DNS label boundary.
const MAIL_DOMAINS: &[&str] = &[
    "hotmail.com", "aol.com", "aim.com", "prodigy.net", "prodigy.com",
    "mindspring.com", "mindspring.net", "yahoo.com", "retroweb.org", "retroweb.local",
];
const MSN_DOMAINS: &[&str] = &[
    "messenger.hotmail.com", "messenger.msn.com", "messenger.live.com",
    "msgr.hotmail.com", "msgr.msn.com",
];
const AIM_DOMAINS: &[&str] = &["aol.com", "aim.com"];
const XFIRE_DOMAINS: &[&str] = &["xfire.com"];

fn matches_service_domain(host: Option<&str>, domains: &[&str]) -> bool {
    let Some(host) = host else { return false; };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    domains.iter().any(|domain| host == *domain || host.strip_suffix(domain).is_some_and(|p| p.ends_with('.')))
}

fn mail_service_port(ports: MailProxyPorts, remote_port: u16) -> Option<u16> {
    if [25, 2525].contains(&remote_port) || ports.smtp == Some(remote_port) { ports.smtp }
    else if [110, 1110].contains(&remote_port) || ports.pop3 == Some(remote_port) { ports.pop3 }
    else if [143, 1143].contains(&remote_port) || ports.imap == Some(remote_port) { ports.imap }
    else { None }
}

fn native_messenger_port(port: u16) -> bool { matches!(port, 1863 | 5190 | 25999) }

fn messenger_domain(port: u16, host: Option<&str>) -> bool {
    let domains = match port { 1863 => MSN_DOMAINS, 5190 => AIM_DOMAINS, 25999 => XFIRE_DOMAINS, _ => return false };
    matches_service_domain(host, domains)
}

/// Userspace bidirectional TCP proxy managing inbound port-forwards and outbound NAT.
pub struct TcpProxy {
    egress_policy: crate::egress::EgressPolicy,
    service_routing: ServiceRouting,
    dns_names: Option<Arc<Mutex<DnsNames>>>,
    ftp_bridge_id: u64,
    guest_ip: Ipv4Addr,
    gateway_ip: Ipv4Addr,
    dns_target: SocketAddrV4,
    secure_dns: bool,
    transparent_http_proxy: Option<SocketAddrV4>,
    transparent_http_proxy_8080: bool,
    transparent_browservice_port: Option<u16>,
    transparent_mail_proxy: Option<MailProxyPorts>,
    direct_network: bool,
    our_mss: u16,
    initial_rto: Duration,
    max_in_flight_segs: usize,
    /// None preserves ordinary serial/SLIP behaviour.
    paced_link_budget: Option<usize>,
    adaptive_window: Option<AdaptiveWindow>,
    serial_protected: bool,
    paced_cursor: usize,
    verbose: bool,
    forwards: Vec<BoundForward>,
    conns: HashMap<ConnKey, TcpConn>,
    next_ephemeral: u16,
    isn_counter: u32,
}

fn aim_ppp_target(remote_port: u16, direct_network: bool, setting: Option<&str>) -> Option<SocketAddrV4> {
    if !direct_network && remote_port == 5190 && !setting.is_some_and(|v|v.eq_ignore_ascii_case("off")) {
        Some(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 15190))
    } else { None }
}

fn xfire_ppp_target(remote_port: u16, direct_network: bool, setting: Option<&str>) -> Option<SocketAddrV4> {
    if !direct_network && remote_port == 25999 && !setting.is_some_and(|v|v.eq_ignore_ascii_case("off")) {
        Some(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 15191))
    } else { None }
}

fn outbound_target(
    remote_ip: Ipv4Addr,
    remote_port: u16,
    gateway_ip: Ipv4Addr,
    dns_target: SocketAddrV4,
    transparent_http_proxy: Option<SocketAddrV4>,
    transparent_http_proxy_8080: bool,
    transparent_mail_proxy: Option<MailProxyPorts>,
    direct_network: bool,
) -> SocketAddrV4 {
    if direct_network {
        return if remote_port == 53 {
            dns_target
        } else {
            SocketAddrV4::new(remote_ip, remote_port)
        };
    }

    // Profiles 1/2 route native MSN Notification/Switchboard connections into
    // RetroWeb. Profile 3 sets direct_network and intentionally bypasses this.
    if remote_port == 1863 {
        return SocketAddrV4::new(Ipv4Addr::LOCALHOST, 1863);
    }
    // Route AIM transparently on the shaped and unshaped proxied profiles.
    // A dedicated local socket lets OSCAR advertise the PPP gateway for BOS.
    if let Some(target) = aim_ppp_target(remote_port, false, std::env::var("RETROWEB_AIM_LISTEN").ok().as_deref()) {
        return target;
    }
    // Route Xfire transparently on the same profiles. A dedicated local
    // socket keeps guest traffic inside RetroWeb like AIM.
    if let Some(target) = xfire_ppp_target(remote_port, false, std::env::var("RETROWEB_XFIRE_LISTEN").ok().as_deref()) {
        return target;
    }
    if remote_port == 443 {
        if let Some(proxy) = transparent_http_proxy {
            return proxy;
        }
    }

    if let Some(ports) = transparent_mail_proxy {
        if let Some(port) = mail_service_port(ports, remote_port) {
            return SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
        }
    }

    if remote_port == 8080 && transparent_http_proxy_8080 {
        if let Some(proxy) = transparent_http_proxy {
            return proxy;
        }
    }
    if remote_port == 80 || (1996..=2026).contains(&remote_port) {
        if let Some(proxy) = transparent_http_proxy {
            return proxy;
        }
    }
    // DNS-over-TCP is redirected to the same upstream resolver as DNS-over-UDP.
    if remote_port == 53 {
        return dns_target;
    }
    if remote_ip == gateway_ip {
        SocketAddrV4::new(Ipv4Addr::LOCALHOST, remote_port)
    } else {
        SocketAddrV4::new(remote_ip, remote_port)
    }
}

impl Drop for TcpProxy {
    fn drop(&mut self) {crate::ftp_intercept::clear(self.ftp_bridge_id);}
}

impl TcpProxy {
    pub(crate) fn set_secure_dns_target(&mut self, target: Option<SocketAddrV4>) {
        self.secure_dns = true;
        self.dns_target = target.unwrap_or(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0));
        self.conns.clear();
    }
    pub(crate) fn set_egress_policy(&mut self, policy: crate::egress::EgressPolicy) { self.egress_policy = policy; }
    pub(crate) fn set_service_routing(&mut self, routing: ServiceRouting) { self.service_routing = routing; }
    pub(crate) fn set_browservice_port(&mut self, port: Option<u16>) {
        self.transparent_browservice_port = port;
    }

    pub(crate) fn set_dns_names(&mut self, names: Arc<Mutex<DnsNames>>) {
        self.dns_names = Some(names);
    }

    pub fn new(
        guest_ip: Ipv4Addr,
        gateway_ip: Ipv4Addr,
        dns_target: SocketAddrV4,
        mtu: usize,
        transparent_http_proxy: Option<SocketAddrV4>,
        transparent_http_proxy_8080: bool,
        transparent_mail_proxy: Option<MailProxyPorts>,
        direct_network: bool,
        forwards: &[PortForward],
        verbose: bool,
    ) -> io::Result<Self> {
        let mtu_mss = mtu.saturating_sub(IPV4_MIN_HDR_LEN + TCP_MIN_HDR_LEN);
        let our_mss = u16::try_from(mtu_mss)
            .unwrap_or(MAX_BRIDGE_MSS)
            .clamp(MIN_MSS, MAX_BRIDGE_MSS);

        let mut bound = Vec::with_capacity(forwards.len());
        for fwd in forwards {
            let bind_addr = SocketAddr::from((fwd.bind_ip, fwd.host_port));
            let listener = TcpListener::bind(bind_addr)?;
            listener.set_nonblocking(true)?;
            let local_addr = listener.local_addr()?;
            bound.push(BoundForward {
                listener,
                local_addr,
                guest_port: fwd.guest_port,
            });
        }

        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| (d.as_nanos() & 0xFFFF_FFFF) as u32)
            .unwrap_or(0x1987_0806);

        Ok(Self {
            dns_names: None,
            ftp_bridge_id: crate::ftp_intercept::new_bridge_id(),
            egress_policy: crate::egress::EgressPolicy::Direct,
            service_routing: ServiceRouting::default(),
            guest_ip,
            gateway_ip,
            dns_target,
            secure_dns: false,
            transparent_http_proxy,
            transparent_http_proxy_8080,
            transparent_browservice_port: None,
            transparent_mail_proxy,
            direct_network,
            our_mss,
            initial_rto: INITIAL_RTO,
            max_in_flight_segs: MAX_IN_FLIGHT_SEGS,
            paced_link_budget: None,
            adaptive_window: None,
            serial_protected: false,
            paced_cursor: 0,
            verbose,
            forwards: bound,
            conns: HashMap::new(),
            next_ephemeral: EPHEMERAL_PORT_START,
            isn_counter: seed,
        })
    }

    pub fn our_mss(&self) -> u16 {
        self.our_mss
    }

    fn set_window(&mut self, segments: usize, defer_tx: bool) {
        self.max_in_flight_segs = segments;
        for conn in self.conns.values_mut() {
            conn.max_in_flight_segs = segments;
            conn.defer_tx = defer_tx;
        }
    }

    fn defers_tx(&self) -> bool {
        self.paced_link_budget.is_some() || self.adaptive_window.is_some() || self.serial_protected
    }

    fn shared_window_budget(&self) -> Option<usize> {
        self.paced_link_budget.or_else(|| self.defers_tx().then_some(
            self.max_in_flight_segs * usize::from(self.our_mss)))
    }

    /// Only known SIP DSP transports may opt into upward adaptation.
    /// A physical or unknown member disables it; a latched stall policy wins.
    pub(crate) fn set_sip_window_members(&mut self, links: usize, bps: u32, now: Instant) {
        if self.paced_link_budget.is_some() || self.serial_protected { return; }
        if links == 0 {
            if self.adaptive_window.take().is_some() {
                self.set_window(MAX_IN_FLIGHT_SEGS, false);
            }
            return;
        }
        let newly_enabled = self.adaptive_window.is_none();
        let window = self.adaptive_window.get_or_insert_with(|| AdaptiveWindow::new(links, bps, now));
        if window.ceiling != AdaptiveWindow::ceiling(links, bps) { window.capacity(links, bps); }
        let segments = window.segments;
        if newly_enabled || self.max_in_flight_segs != segments {
            self.set_window(segments, true);
        }
    }

    /// Existing serial stall detector only. Never undo this for the session.
    pub(crate) fn protect_serial_after_stall(&mut self) {
        if self.paced_link_budget.is_some() || self.serial_protected { return; }
        self.adaptive_window = None;
        self.serial_protected = true;
        self.set_window(2, true);
    }

    fn window_feedback(&mut self, bytes: usize, lost: bool, now: Instant) {
        if let Some(window) = self.adaptive_window.as_mut() {
            if lost { window.loss(now); }
            else { window.acknowledge(bytes, usize::from(self.our_mss), now); }
            let segments = window.segments;
            if segments != self.max_in_flight_segs { self.set_window(segments, true); }
        }
    }

    pub(crate) fn sip_pacing_enabled(&self) -> bool {
        self.paced_link_budget.is_some()
    }

    /// The TCP timer starts when a packet is emitted into PPP, not when
    /// it physically clears the modem. After the adaptive detector fires,
    /// avoid filling that slow queue with premature duplicate segments.
    pub(crate) fn enable_sip_pacing(&mut self, bps: u32, now: Instant) -> Duration {
        const PACED_SEGMENTS: usize = 2;
        let rate = u64::from(bps.max(1));
        let mss = usize::from(self.our_mss);
        // All browser TCP streams share one bearer. Roughly one second of
        // payload in flight, at least two MSS and at most eight, prevents
        // parallel image requests from filling the DSP ring.
        let budget = (rate as usize / 8).clamp(2 * mss, 8 * mss);
        let budget = self.paced_link_budget.map_or(budget, |old| old.min(budget));
        let floor = Self::sip_rto_floor(budget, rate);
        self.configure_sip_pacing(budget, PACED_SEGMENTS, floor, now)
    }

    fn sip_rto_floor(budget: usize, rate: u64) -> Duration {
        // Account for the whole queued TCP flight, framing overhead, and
        // RTT/jitter. Lower bound covers a modem's V.42 processing delay.
        let bits = (budget as u64 + 8 * 40) * 10;
        let millis = 1000 + (bits * 1000).div_ceil(rate);
        Duration::from_millis(millis.clamp(3000, 120_000))
    }

    /// Keep the same per-modem budget, but a bundle has independent
    /// downstream rings. Only count bearers that have enabled pacing.
    pub(crate) fn update_multilink_sip_pacing(&mut self, rates: &[u32], now: Instant) -> Duration {
        if rates.is_empty() {
            return self.initial_rto;
        }
        let mss = usize::from(self.our_mss);
        let mut budget = 0;
        let mut floor = Duration::ZERO;
        for &bps in rates {
            let rate = u64::from(bps.max(1));
            let per_link = (rate as usize / 8).clamp(2 * mss, 8 * mss);
            budget += per_link;
            floor = floor.max(Self::sip_rto_floor(per_link, rate));
        }
        self.configure_sip_pacing(budget, 2 * rates.len(), floor, now)
    }

    fn configure_sip_pacing(&mut self, budget: usize, segments: usize, floor: Duration, now: Instant) -> Duration {
        self.adaptive_window = None;
        self.paced_link_budget = Some(budget);
        self.initial_rto = self.initial_rto.max(floor);
        self.set_window(segments, true);
        for conn in self.conns.values_mut() {
            if conn.initial_rto < self.initial_rto {
                conn.initial_rto = self.initial_rto;
                conn.rto = conn.rto.max(conn.initial_rto);
                if let Some(deadline) = conn.rtx_deadline.as_mut() {
                    *deadline = (*deadline).max(now + conn.initial_rto);
                }
            }
        }
        self.initial_rto
    }

    pub(crate) fn needs_serial_pacing(&self) -> bool {
        self.conns.values().any(|conn| {
            conn.retries >= 2
                && conn.snd_buf.len().min(conn.eff_mss)
                    .min(conn.snd_nxt.wrapping_sub(conn.snd_una) as usize) >= 512
        })
    }

    /// MLPPP can carry TCP segments smaller than the legacy 512-byte
    /// serial detector expects. Also count stalls spread across flows:
    /// they all share the bundle's physical bearers.
    pub(crate) fn needs_multilink_sip_pacing(&self) -> bool {
        let mut timeouts = 0u32;
        for conn in self.conns.values() {
            if conn.snd_buf.len().min(conn.snd_nxt.wrapping_sub(conn.snd_una) as usize) == 0 {
                continue;
            }
            // Only outstanding payload, not SYN/FIN or an idle connection.
            if conn.dup_acks >= 3 {
                return true; // fast retransmit of outstanding data
            }
            timeouts = timeouts.saturating_add(conn.retries);
            if timeouts >= 2 {
                return true;
            }
        }
        false
    }

    pub(crate) fn pacing_counters(&self) -> (usize, u32) {
        self.conns.values().fold((0usize, 0u32), |(flight, retries), c| {
            (flight.saturating_add(c.snd_nxt.wrapping_sub(c.snd_una) as usize),
             retries.saturating_add(c.retries))
        })
    }

    pub fn active_connections(&self) -> usize {
        self.conns.len()
    }

    /// Returns `(bound_local_addr, guest_port)` for all active inbound port forwards.
    pub fn bound_forwards(&self) -> Vec<(SocketAddr, u16)> {
        self.forwards
            .iter()
            .map(|f| (f.local_addr, f.guest_port))
            .collect()
    }

    /// Populates `pollfd` entries for all listeners and active host TCP sockets.
    pub fn collect_poll_fds(&self, out: &mut Vec<libc::pollfd>) {
        for fwd in &self.forwards {
            out.push(libc::pollfd {
                fd: fwd.listener.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            });
        }
        for conn in self.conns.values() {
            let Some(ref stream) = conn.stream else {
                continue;
            };
            let mut events: libc::c_short = 0;
            match conn.state {
                TcpState::HostConnecting => {
                    events |= conn.socks.as_ref().map(|h| h.poll_events()).unwrap_or(libc::POLLOUT);
                }
                TcpState::Established | TcpState::CloseWait => {
                    if !conn.host_eof && conn.snd_buf.len() < MAX_SND_BUF {
                        events |= libc::POLLIN;
                    }
                    if !conn.to_host.is_empty() {
                        events |= libc::POLLOUT;
                    }
                }
                TcpState::FinWait1 | TcpState::FinWait2 | TcpState::Closing | TcpState::LastAck => {
                    if !conn.to_host.is_empty() {
                        events |= libc::POLLOUT;
                    }
                }
                TcpState::SynSent | TcpState::SynReceived | TcpState::TimeWait(_) => {}
            }
            if events != 0 {
                out.push(libc::pollfd {
                    fd: stream.as_raw_fd(),
                    events,
                    revents: 0,
                });
            }
        }
    }

    fn next_isn(&mut self) -> u32 {
        self.isn_counter = self.isn_counter.wrapping_add(64_001);
        self.isn_counter
    }

    fn allocate_ephemeral_port(&mut self, guest_port: u16) -> Option<u16> {
        let range = usize::from(EPHEMERAL_PORT_END - EPHEMERAL_PORT_START + 1);
        for _ in 0..range {
            let port = self.next_ephemeral;
            self.next_ephemeral = if port >= EPHEMERAL_PORT_END {
                EPHEMERAL_PORT_START
            } else {
                port + 1
            };
            let key = ConnKey {
                guest_ip: self.guest_ip,
                guest_port,
                remote_ip: self.gateway_ip,
                remote_port: port,
            };
            if !self.conns.contains_key(&key) {
                return Some(port);
            }
        }
        None
    }

    /// Processes an incoming TCP segment from the SLIP guest.
    pub fn handle_guest_tcp<F>(
        &mut self,
        src_ip: Ipv4Addr,
        dst_ip: Ipv4Addr,
        raw_tcp: &[u8],
        now: Instant,
        emit_ip: &mut F,
    ) where
        F: FnMut(Ipv4Addr, Ipv4Addr, u8, &[u8]),
    {
        let Some(seg) = TcpSegment::parse(src_ip, dst_ip, raw_tcp) else {
            if self.verbose {
                eprintln!("[serial-nat] drop malformed/bad-checksum TCP {src_ip} -> {dst_ip}");
            }
            return;
        };

        let key = ConnKey {
            guest_ip: src_ip,
            guest_port: seg.src_port,
            remote_ip: dst_ip,
            remote_port: seg.dst_port,
        };

        // Allow immediate reuse of a TimeWait entry when guest initiates a fresh SYN.
        if seg.flags & FLAG_SYN != 0
            && seg.flags & FLAG_ACK == 0
            && matches!(
                self.conns.get(&key).map(|c| c.state),
                Some(TcpState::TimeWait(_))
            )
        {
            self.conns.remove(&key);
        }

        if !self.conns.contains_key(&key) {
            if seg.flags & FLAG_RST != 0 {
                return;
            }
            if seg.flags & FLAG_SYN != 0 && seg.flags & FLAG_ACK == 0 {
                self.handle_outbound_syn(key, seg, now, emit_ip);
            } else {
                // Unknown connection: send RFC 793 RST so guest cleans up stale sockets.
                self.send_stateless_rst(key, seg, emit_ip);
            }
            return;
        }

        let mut acknowledged = 0;
        let mut lost = false;
        let mut remove = false;
        let our_mss = self.our_mss;
        if let Some(conn) = self.conns.get_mut(&key) {
            conn.last_active = now;

            // Handle RST first.
            if seg.flags & FLAG_RST != 0 {
                let valid_rst = match conn.state {
                    TcpState::SynSent => seg.flags & FLAG_ACK == 0 || seg.ack == conn.snd_nxt,
                    TcpState::HostConnecting => true,
                    _ => {
                        let wnd = u32::from(conn.our_window().max(1));
                        seq_ge(seg.seq, conn.rcv_nxt)
                            && seq_le(seg.seq, conn.rcv_nxt.wrapping_add(wnd))
                    }
                };
                if valid_rst {
                    if self.verbose {
                        eprintln!(
                            "[serial-nat] TCP RST from guest {}:{} <-> {}:{}",
                            key.guest_ip, key.guest_port, key.remote_ip, key.remote_port
                        );
                    }
                    remove = true;
                }
            } else {
                match conn.state {
                    TcpState::HostConnecting => {
                        // Duplicate SYN while host connect is still in flight: ignore.
                    }
                    TcpState::SynSent => {
                        if seg.flags & (FLAG_SYN | FLAG_ACK) == (FLAG_SYN | FLAG_ACK) {
                            if seg.ack == conn.snd_nxt {
                                conn.snd_una = seg.ack;
                                conn.rcv_nxt = seg.seq.wrapping_add(1);
                                conn.peer_wnd = seg.window;
                                let peer_mss = seg.mss.unwrap_or(DEFAULT_PEER_MSS);
                                conn.eff_mss = usize::from(our_mss.min(peer_mss).max(MIN_MSS));
                                conn.state = TcpState::Established;
                                conn.rto = conn.initial_rto;
                                conn.retries = 0;
                                conn.rtx_deadline = None;
                                conn.send_ack(emit_ip);
                                if self.verbose {
                                    eprintln!(
                                        "[serial-nat] TCP inbound ESTABLISHED {}:{} -> {}:{} (mss={}, wnd={})",
                                        key.remote_ip,
                                        key.remote_port,
                                        key.guest_ip,
                                        key.guest_port,
                                        conn.eff_mss,
                                        conn.peer_wnd
                                    );
                                }
                                // Immediately read any queued host data (e.g. HTTP request).
                                if !conn.read_from_host(now) {
                                    conn.send_rst(emit_ip);
                                    remove = true;
                                } else {
                                    if !conn.defer_tx {
                                        conn.transmit_pending(now, usize::MAX, emit_ip);
                                    }
                                }
                            } else {
                                // Unexpected ACK in SynSent -> RST per RFC 793.
                                let rst = build_tcp_segment(TcpBuildArgs {
                                    src_ip: key.remote_ip,
                                    dst_ip: key.guest_ip,
                                    src_port: key.remote_port,
                                    dst_port: key.guest_port,
                                    seq: seg.ack,
                                    ack: 0,
                                    flags: FLAG_RST,
                                    window: 0,
                                    mss: None,
                                    payload: &[],
                                });
                                emit_ip(key.remote_ip, key.guest_ip, PROTO_TCP, &rst);
                            }
                        }
                    }
                    TcpState::SynReceived => {
                        if seg.flags & FLAG_SYN != 0 && seg.flags & FLAG_ACK == 0 {
                            // Retransmitted SYN from guest: resend SYN-ACK.
                            conn.retransmit_earliest(our_mss, emit_ip);
                        } else if seg.flags & FLAG_ACK != 0 && seg.ack == conn.snd_nxt {
                            conn.snd_una = seg.ack;
                            conn.peer_wnd = seg.window;
                            conn.state = TcpState::Established;
                            conn.rto = conn.initial_rto;
                            conn.retries = 0;
                            conn.rtx_deadline = None;
                            if self.verbose {
                                eprintln!(
                                    "[serial-nat] TCP outbound ESTABLISHED {}:{} -> {}:{} (mss={}, wnd={})",
                                    key.guest_ip,
                                    key.guest_port,
                                    key.remote_ip,
                                    key.remote_port,
                                    conn.eff_mss,
                                    conn.peer_wnd
                                );
                            }
                            // Process any data/FIN piggybacked on the 3rd-handshake ACK.
                            if !process_established_segment(conn, seg, our_mss, now, emit_ip) {
                                remove = true;
                            }
                        }
                    }
                    TcpState::TimeWait(_) => {
                        if seg.flags & FLAG_FIN != 0 {
                            // Guest retransmitted FIN because it missed our ACK.
                            conn.send_ack(emit_ip);
                            conn.state = TcpState::TimeWait(now + TIME_WAIT_DURATION);
                        }
                    }
                    TcpState::Established
                    | TcpState::CloseWait
                    | TcpState::FinWait1
                    | TcpState::FinWait2
                    | TcpState::Closing
                    | TcpState::LastAck => {
                        let flight = conn.snd_nxt.wrapping_sub(conn.snd_una) as usize;
                        let pending_data = flight.min(conn.snd_buf.len());
                        let backed_up = conn.snd_buf.len() > flight;
                        let before = conn.snd_una;
                        let before_dups = conn.dup_acks;
                        if !process_established_segment(conn, seg, our_mss, now, emit_ip) {
                            remove = true;
                        }
                        if backed_up {
                            acknowledged = (conn.snd_una.wrapping_sub(before) as usize).min(pending_data);
                        }
                        lost = pending_data > 0 && before_dups < 3 && conn.dup_acks >= 3;
                    }
                }
            }
        }
        if acknowledged > 0 || lost { self.window_feedback(acknowledged, lost, now); }

        if remove {
            self.conns.remove(&key);
        }
    }

    fn handle_outbound_syn<F>(
        &mut self,
        key: ConnKey,
        seg: TcpSegment<'_>,
        now: Instant,
        emit_ip: &mut F,
    ) where
        F: FnMut(Ipv4Addr, Ipv4Addr, u8, &[u8]),
    {
        let identity = self.dns_names.as_ref().and_then(|names| names.lock().unwrap().lookup(key.remote_ip).cloned());
        let actual_ip = identity.as_ref().and_then(|(_, ip)| *ip).unwrap_or(key.remote_ip);
        let host = identity.as_ref().map(|(name, _)| name.as_str());
        let routing = self.service_routing.effective(&self.egress_policy);
        // An explicitly configured PPP gateway is always a local service.
        // Do not mistake an unrelated hostname sharing a real address for it.
        let gateway = key.remote_ip == self.gateway_ip;
        let local_mail = self.transparent_mail_proxy.filter(|_| !self.direct_network
            && (!routing.external_mail || gateway || matches_service_domain(host, MAIL_DOMAINS)));
        let local_messenger = !self.direct_network && (!routing.external_messenger
            || gateway || messenger_domain(key.remote_port, host));
        let target = if self.secure_dns && key.remote_port == 53 {
            if self.dns_target.port() == 0 {
                self.send_syn_rst_ack(key, seg.seq, emit_ip);
                return;
            }
            self.dns_target
        } else if !self.direct_network && self.transparent_http_proxy.is_some() && key.remote_port == 21 {
            self.transparent_http_proxy.unwrap()
        } else if !self.direct_network && self.transparent_http_proxy.is_some() && crate::ftp_intercept::is_passive(self.ftp_bridge_id,key.remote_ip,key.remote_port,self.gateway_ip) {
            SocketAddrV4::new(Ipv4Addr::LOCALHOST,key.remote_port)
        } else if !self.direct_network && self.transparent_browservice_port == Some(key.remote_port) && self.transparent_http_proxy.is_some() {
            self.transparent_http_proxy.unwrap()
        } else if (native_messenger_port(key.remote_port) && !local_messenger)
            || (routing.external_mail && !self.direct_network && local_mail.is_none()
                && self.transparent_mail_proxy.and_then(|m| mail_service_port(m, key.remote_port)).is_some()) {
            // A third-party service uses its original endpoint, never a
            // gateway shortcut. The common egress code still enforces SOCKS.
            SocketAddrV4::new(actual_ip, key.remote_port)
        } else { outbound_target(
            actual_ip,
            key.remote_port,
            self.gateway_ip,
            self.dns_target,
            self.transparent_http_proxy,
            self.transparent_http_proxy_8080,
            local_mail,
            self.direct_network,
        ) };

        // A synthetic address with no real A record is valid only for a locally
        // intercepted service; never leak it to the host network.
        if !matches!(self.egress_policy, crate::egress::EgressPolicy::Socks5(_)) && matches!(identity.as_ref(), Some((_, None)))
            && target == SocketAddrV4::new(key.remote_ip, key.remote_port)
        {
            self.send_syn_rst_ack(key, seg.seq, emit_ip);
            return;
        }

        let mut socks = None;
        let mut proxy_stream = None;
        if self.egress_policy.restricted() {
            let intercepted = (self.secure_dns && key.remote_port == 53 && target == self.dns_target) || (!self.direct_network && (
                local_mail.and_then(|m| mail_service_port(m, key.remote_port)).is_some_and(|p| target == SocketAddrV4::new(Ipv4Addr::LOCALHOST, p)) ||
                (crate::ftp_intercept::is_passive(self.ftp_bridge_id,key.remote_ip,key.remote_port,self.gateway_ip) && target == SocketAddrV4::new(Ipv4Addr::LOCALHOST,key.remote_port)) ||
                (Some(target) == self.transparent_http_proxy && (matches!(key.remote_port, 21 | 80 | 443) || (key.remote_port == 8080 && self.transparent_http_proxy_8080) || (1996..=2026).contains(&key.remote_port)))
                || (local_messenger && ((key.remote_port == 1863 && target == SocketAddrV4::new(Ipv4Addr::LOCALHOST, 1863))
                || aim_ppp_target(key.remote_port, false, std::env::var("RETROWEB_AIM_LISTEN").ok().as_deref()) == Some(target)
                || xfire_ppp_target(key.remote_port, false, std::env::var("RETROWEB_XFIRE_LISTEN").ok().as_deref()) == Some(target)))
            ));
            if !intercepted {
                if let crate::egress::EgressPolicy::Socks5(list) = &self.egress_policy {
                    let host = if self.secure_dns {
                        // A synthetic identity with no secure A result cannot
                        // be resolved by a SOCKS endpoint. Internal intercepts
                        // were handled above and still work with that identity.
                        match identity.as_ref() {
                            Some((_, Some(ip))) => ip.to_string(),
                            Some((_, None)) => {
                                self.send_syn_rst_ack(key, seg.seq, emit_ip);
                                return;
                            }
                            None => key.remote_ip.to_string(),
                        }
                    } else {
                        identity.as_ref().map(|(name,_)| name.clone()).unwrap_or_else(||key.remote_ip.to_string())
                    };
                    let (host,port) = if key.remote_port == 53 { (self.dns_target.ip().to_string(),self.dns_target.port()) } else { (host,key.remote_port) };
                    let fallback = if key.remote_port == 53 || self.secure_dns { None } else { identity.as_ref().and_then(|(_, ip)| *ip) };
                    if let Ok((stream, attempts)) = crate::socks5::ConnectAttempts::new(list, host, port, fallback) {
                        proxy_stream = Some(stream);
                        socks = Some(attempts);
                    }
                }
                if socks.is_none() {
                    self.send_syn_rst_ack(key, seg.seq, emit_ip);
                    return;
                }
            }
        }

        let (stream, connected_now) = match proxy_stream.map(|stream| Ok((stream, false))).unwrap_or_else(|| connect_nonblocking(target)) {
            Ok(pair) => pair,
            Err(e) => {
                if self.verbose {
                    eprintln!(
                        "[serial-nat] TCP outbound connect {} failed immediately: {e}",
                        target
                    );
                }
                self.send_syn_rst_ack(key, seg.seq, emit_ip);
                return;
            }
        };

        if socks.is_none() && Some(target) == self.transparent_http_proxy { register_connection_policy(&stream, target, &self.egress_policy); }
        let connected_now = connected_now && socks.is_none();
        let iss = self.next_isn();
        let peer_mss = seg.mss.unwrap_or(DEFAULT_PEER_MSS);
        let eff_mss = usize::from(self.our_mss.min(peer_mss).max(MIN_MSS));

        // Private listener metadata is queued ahead of TLS bytes, including for
        // clients with no SNI. Never add it to public or raw-network streams.
        let mut to_host = VecDeque::new();
        if socks.is_none() && key.remote_port == 21 && !self.direct_network && Some(target) == self.transparent_http_proxy {
            let host = identity.as_ref().map(|(name,_)| name.clone()).unwrap_or_else(||key.remote_ip.to_string());
            to_host.extend(format!("RETROWEB-PPP-FTP {host} {} {}\r\n",key.remote_ip,self.ftp_bridge_id).bytes());
        }
        if socks.is_none() && key.remote_port == 443 && !self.direct_network && Some(target) == self.transparent_http_proxy {
            let host = identity.as_ref().map(|(name, _)| name.clone())
                .unwrap_or_else(|| key.remote_ip.to_string());
            to_host.extend(format!("RETROWEB-PPP-HTTPS {host}\r\n").bytes());
        }
        let mut conn = TcpConn {
            key,
            state: if connected_now {
                TcpState::SynReceived
            } else {
                TcpState::HostConnecting
            },
            stream: Some(stream),
            socks,
            snd_una: iss,
            snd_nxt: iss,
            rcv_nxt: seg.seq.wrapping_add(1),
            peer_wnd: seg.window,
            eff_mss,
            snd_buf: VecDeque::new(),
            to_host,
            host_eof: false,
            fin_sent: false,
            fin_acked: false,
            guest_fin_rcvd: false,
            host_write_shutdown: false,
            last_adv_wnd: OUR_RCV_BUF_CAP as u16,
            max_in_flight_segs: self.max_in_flight_segs,
            defer_tx: self.defers_tx(),
            initial_rto: self.initial_rto,
            rto: self.initial_rto,
            retries: 0,
            rtx_deadline: None,
            persist_deadline: None,
            dup_acks: 0,
            created_at: now,
            last_active: now,
        };

        if connected_now {
            let syn_ack = conn.build_seg(FLAG_SYN | FLAG_ACK, iss, Some(self.our_mss), &[]);
            conn.snd_nxt = iss.wrapping_add(1);
            conn.rtx_deadline = Some(now + conn.initial_rto);
            emit_ip(key.remote_ip, key.guest_ip, PROTO_TCP, &syn_ack);
        }

        if self.verbose {
            eprintln!(
                "[serial-nat] TCP outbound SYN {}:{} -> {}:{} (host={}, connected={})",
                key.guest_ip, key.guest_port, key.remote_ip, key.remote_port, target, connected_now
            );
        }

        self.conns.insert(key, conn);
    }

    fn send_syn_rst_ack<F>(&self, key: ConnKey, guest_syn_seq: u32, emit_ip: &mut F)
    where
        F: FnMut(Ipv4Addr, Ipv4Addr, u8, &[u8]),
    {
        let rst = build_tcp_segment(TcpBuildArgs {
            src_ip: key.remote_ip,
            dst_ip: key.guest_ip,
            src_port: key.remote_port,
            dst_port: key.guest_port,
            seq: 0,
            ack: guest_syn_seq.wrapping_add(1),
            flags: FLAG_RST | FLAG_ACK,
            window: 0,
            mss: None,
            payload: &[],
        });
        emit_ip(key.remote_ip, key.guest_ip, PROTO_TCP, &rst);
    }

    fn send_stateless_rst<F>(&self, key: ConnKey, seg: TcpSegment<'_>, emit_ip: &mut F)
    where
        F: FnMut(Ipv4Addr, Ipv4Addr, u8, &[u8]),
    {
        let (seq, ack, flags) = if seg.flags & FLAG_ACK != 0 {
            (seg.ack, 0, FLAG_RST)
        } else {
            let seg_len = seg.payload.len() as u32
                + u32::from(seg.flags & FLAG_SYN != 0)
                + u32::from(seg.flags & FLAG_FIN != 0);
            (0, seg.seq.wrapping_add(seg_len), FLAG_RST | FLAG_ACK)
        };
        let rst = build_tcp_segment(TcpBuildArgs {
            src_ip: key.remote_ip,
            dst_ip: key.guest_ip,
            src_port: key.remote_port,
            dst_port: key.guest_port,
            seq,
            ack,
            flags,
            window: 0,
            mss: None,
            payload: &[],
        });
        emit_ip(key.remote_ip, key.guest_ip, PROTO_TCP, &rst);
    }

    /// Drives inbound listener accepts, host socket I/O, non-blocking connect
    /// completion, and TCP retransmission/persist/cleanup timers.
    pub fn poll<F>(&mut self, now: Instant, mut emit_ip: F)
    where
        F: FnMut(Ipv4Addr, Ipv4Addr, u8, &[u8]),
    {
        // FTP PORT mode asks this specific PPP bridge to originate a data SYN
        // to the guest, using the original control destination as source IP.
        if !self.direct_network && self.transparent_http_proxy.is_some() {
            for (remote_ip,guest_port,listener) in crate::ftp_intercept::take_active(self.ftp_bridge_id) {
                let key=ConnKey{guest_ip:self.guest_ip,guest_port,remote_ip,remote_port:20};
                if self.conns.contains_key(&key) {continue}
                let Ok((stream,_))=connect_nonblocking(listener) else {continue};
                let iss=self.next_isn();
                let mut conn=TcpConn {key,state:TcpState::SynSent,stream:Some(stream),socks:None,snd_una:iss,snd_nxt:iss.wrapping_add(1),rcv_nxt:0,peer_wnd:0,eff_mss:usize::from(self.our_mss),snd_buf:VecDeque::new(),to_host:VecDeque::new(),host_eof:false,fin_sent:false,fin_acked:false,guest_fin_rcvd:false,host_write_shutdown:false,last_adv_wnd:OUR_RCV_BUF_CAP as u16,max_in_flight_segs:self.max_in_flight_segs,defer_tx:self.defers_tx(),initial_rto:self.initial_rto,rto:self.initial_rto,retries:0,rtx_deadline:Some(now+self.initial_rto),persist_deadline:None,dup_acks:0,created_at:now,last_active:now};
                let syn=conn.build_seg(FLAG_SYN,iss,Some(self.our_mss),&[]);
                emit_ip(key.remote_ip,key.guest_ip,PROTO_TCP,&syn);
                self.conns.insert(key,conn);
            }
        }
        // 1. Accept any new inbound port-forward connections.
        let mut accepted = Vec::new();
        for fwd in &self.forwards {
            loop {
                match fwd.listener.accept() {
                    Ok((stream, peer)) => {
                        let _ = stream.set_nonblocking(true);
                        let _ = stream.set_nodelay(true);
                        accepted.push((stream, peer, fwd.guest_port));
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        if self.verbose {
                            eprintln!("[serial-nat] listener accept error: {e}");
                        }
                        break;
                    }
                }
            }
        }

        for (stream, peer, guest_port) in accepted {
            let Some(remote_port) = self.allocate_ephemeral_port(guest_port) else {
                if self.verbose {
                    eprintln!("[serial-nat] no free ephemeral ports for inbound {peer}");
                }
                continue;
            };
            let key = ConnKey {
                guest_ip: self.guest_ip,
                guest_port,
                remote_ip: self.gateway_ip,
                remote_port,
            };
            let iss = self.next_isn();
            let mut conn = TcpConn {
                key,
                state: TcpState::SynSent,
                stream: Some(stream),
            socks: None,
                snd_una: iss,
                snd_nxt: iss.wrapping_add(1),
                rcv_nxt: 0,
                peer_wnd: 0,
                eff_mss: usize::from(self.our_mss),
                snd_buf: VecDeque::new(),
                to_host: VecDeque::new(),
                host_eof: false,
                fin_sent: false,
                fin_acked: false,
                guest_fin_rcvd: false,
                host_write_shutdown: false,
                last_adv_wnd: OUR_RCV_BUF_CAP as u16,
                max_in_flight_segs: self.max_in_flight_segs,
            defer_tx: self.defers_tx(),
                initial_rto: self.initial_rto,
                rto: self.initial_rto,
                retries: 0,
                rtx_deadline: Some(now + self.initial_rto),
                persist_deadline: None,
                dup_acks: 0,
                created_at: now,
                last_active: now,
            };
            let syn = conn.build_seg(FLAG_SYN, iss, Some(self.our_mss), &[]);
            emit_ip(key.remote_ip, key.guest_ip, PROTO_TCP, &syn);
            if self.verbose {
                eprintln!(
                    "[serial-nat] TCP inbound SYN {peer} -> {}:{} (src {}:{})",
                    key.guest_ip, key.guest_port, key.remote_ip, key.remote_port
                );
            }
            self.conns.insert(key, conn);
        }

        // 2. Service all active connections: connect progress, host I/O, timers.
        let our_mss = self.our_mss;
        let verbose = self.verbose;
        let mut dead = Vec::new();

        let mut keys: Vec<_> = self.conns.keys().copied().collect();
        let mut link_budget = usize::MAX;
        let shared_budget = self.shared_window_budget();
        let mut window_loss = false;
        if let Some(cap) = shared_budget {
            let in_flight = self.conns.values().fold(0usize, |total, c|
                total.saturating_add(c.snd_nxt.wrapping_sub(c.snd_una) as usize));
            link_budget = cap.saturating_sub(in_flight);
            // Rotate the first flow so an active download cannot always
            // claim newly freed space ahead of small page requests.
            if !keys.is_empty() {
                let start = self.paced_cursor % keys.len();
                keys.rotate_left(start);
                self.paced_cursor = self.paced_cursor.wrapping_add(1);
            }
        }
        for key in keys {
            let conn = self.conns.get_mut(&key).expect("key from this TCP table");
            match conn.state {
                TcpState::HostConnecting => {
                    if now.duration_since(conn.created_at) >= CONNECT_TIMEOUT {
                        if let Some(attempts) = conn.socks.as_mut() {
                            if let Ok(stream) = attempts.retry() {
                                conn.stream = Some(stream);
                                conn.created_at = now;
                                continue;
                            }
                        }
                        if verbose {
                            eprintln!(
                                "[serial-nat] TCP outbound connect timeout {}:{}",
                                key.remote_ip, key.remote_port
                            );
                        }
                        let rst = build_tcp_segment(TcpBuildArgs {
                            src_ip: key.remote_ip,
                            dst_ip: key.guest_ip,
                            src_port: key.remote_port,
                            dst_port: key.guest_port,
                            seq: 0,
                            ack: conn.rcv_nxt,
                            flags: FLAG_RST | FLAG_ACK,
                            window: 0,
                            mss: None,
                            payload: &[],
                        });
                        emit_ip(key.remote_ip, key.guest_ip, PROTO_TCP, &rst);
                        dead.push(key);
                        continue;
                    }
                    if let Some(ref stream) = conn.stream {
                        match match check_nonblocking_connect(stream) {
                            ConnectStatus::Connected => match conn.socks.as_mut() {
                                Some(handshake) => match handshake.poll(&mut &*stream) {
                                    Ok(true) => { conn.socks = None; ConnectStatus::Connected },
                                    Ok(false) => ConnectStatus::Pending,
                                    Err(e) => ConnectStatus::Failed(e),
                                },
                                None => ConnectStatus::Connected,
                            },
                            status => status,
                        } {
                            ConnectStatus::Pending => {}
                            ConnectStatus::Connected => {
                                conn.state = TcpState::SynReceived;
                                let iss = conn.snd_una;
                                let syn_ack =
                                    conn.build_seg(FLAG_SYN | FLAG_ACK, iss, Some(our_mss), &[]);
                                conn.snd_nxt = iss.wrapping_add(1);
                                conn.rtx_deadline = Some(now + conn.initial_rto);
                                conn.last_active = now;
                                emit_ip(key.remote_ip, key.guest_ip, PROTO_TCP, &syn_ack);
                            }
                            ConnectStatus::Failed(e) => {
                                if let Some(attempts) = conn.socks.as_mut() {
                                    if let Ok(stream) = attempts.retry() {
                                        conn.stream = Some(stream);
                                        conn.created_at = now;
                                        continue;
                                    }
                                }
                                if verbose {
                                    eprintln!(
                                        "[serial-nat] TCP outbound connect {}:{} failed: {e}",
                                        key.remote_ip, key.remote_port
                                    );
                                }
                                let rst = build_tcp_segment(TcpBuildArgs {
                                    src_ip: key.remote_ip,
                                    dst_ip: key.guest_ip,
                                    src_port: key.remote_port,
                                    dst_port: key.guest_port,
                                    seq: 0,
                                    ack: conn.rcv_nxt,
                                    flags: FLAG_RST | FLAG_ACK,
                                    window: 0,
                                    mss: None,
                                    payload: &[],
                                });
                                emit_ip(key.remote_ip, key.guest_ip, PROTO_TCP, &rst);
                                dead.push(key);
                            }
                        }
                    }
                    continue;
                }
                TcpState::TimeWait(until) => {
                    if now >= until {
                        dead.push(key);
                    }
                    continue;
                }
                _ => {}
            }

            // Flush buffered guest->host data.
            if !conn.flush_to_host(&mut emit_ip) {
                conn.send_rst(&mut emit_ip);
                dead.push(key);
                continue;
            }

            // Read new host->guest data and transmit within window.
            if !conn.read_from_host(now) {
                conn.send_rst(&mut emit_ip);
                dead.push(key);
                continue;
            }
            let before = conn.snd_nxt;
            conn.transmit_pending(now, link_budget, &mut emit_ip);
            if shared_budget.is_some() {
                link_budget = link_budget.saturating_sub(conn.snd_nxt.wrapping_sub(before) as usize);
            }

            // Check retransmit timeout.
            if let Some(deadline) = conn.rtx_deadline {
                if now >= deadline {
                    if conn.retries >= MAX_RETRIES {
                        if verbose {
                            eprintln!(
                                "[serial-nat] TCP retransmit limit reached {}:{} <-> {}:{}",
                                key.guest_ip, key.guest_port, key.remote_ip, key.remote_port
                            );
                        }
                        conn.send_rst(&mut emit_ip);
                        dead.push(key);
                        continue;
                    }
                    window_loss |= !conn.snd_buf.is_empty() && conn.snd_una != conn.snd_nxt;
                    conn.retries += 1;
                    conn.rto = (conn.rto * 2).min(MAX_RTO.max(conn.initial_rto));
                    conn.rtx_deadline = Some(now + conn.rto);
                    conn.retransmit_earliest(our_mss, &mut emit_ip);
                }
            }

            // Check idle timeout.
            let idle_limit = match conn.state {
                TcpState::Established => ESTABLISHED_IDLE_TIMEOUT,
                _ => HALF_CLOSED_TIMEOUT,
            };
            if now.duration_since(conn.last_active) >= idle_limit {
                if verbose {
                    eprintln!(
                        "[serial-nat] TCP idle timeout {}:{} <-> {}:{}",
                        key.guest_ip, key.guest_port, key.remote_ip, key.remote_port
                    );
                }
                conn.send_rst(&mut emit_ip);
                dead.push(key);
            }
        }

        if window_loss { self.window_feedback(0, true, now); }
        for k in dead {
            self.conns.remove(&k);
        }
    }
}

/// Handles a TCP segment for an established or closing connection.
/// Returns `false` if the connection is now `Closed` and should be removed.
fn process_established_segment<F>(
    conn: &mut TcpConn,
    seg: TcpSegment<'_>,
    our_mss: u16,
    now: Instant,
    emit_ip: &mut F,
) -> bool
where
    F: FnMut(Ipv4Addr, Ipv4Addr, u8, &[u8]),
{
    let old_peer_wnd = conn.peer_wnd;

    // 1. Process ACK field.
    if seg.flags & FLAG_ACK != 0 {
        conn.peer_wnd = seg.window;
        if seq_gt(seg.ack, conn.snd_una) && seq_le(seg.ack, conn.snd_nxt) {
            let acked = seg.ack.wrapping_sub(conn.snd_una) as usize;
            let data_acked = acked.min(conn.snd_buf.len());
            if let Some(stream) = &conn.stream { note_guest_ack(stream, data_acked); }
            conn.snd_buf.drain(..data_acked);
            conn.snd_una = seg.ack;

            if conn.fin_sent && acked > data_acked {
                conn.fin_acked = true;
                match conn.state {
                    TcpState::FinWait1 => {
                        conn.state = if conn.guest_fin_rcvd {
                            TcpState::TimeWait(now + TIME_WAIT_DURATION)
                        } else {
                            TcpState::FinWait2
                        };
                    }
                    TcpState::Closing => {
                        conn.state = TcpState::TimeWait(now + TIME_WAIT_DURATION);
                    }
                    TcpState::LastAck => {
                        return false; // Closed cleanly!
                    }
                    _ => {}
                }
            }

            conn.rto = conn.initial_rto;
            conn.retries = 0;
            conn.dup_acks = 0;
            conn.rtx_deadline = if conn.snd_una != conn.snd_nxt {
                Some(now + conn.rto)
            } else {
                None
            };
        } else if seg.ack == conn.snd_una
            && conn.snd_una != conn.snd_nxt
            && seg.payload.is_empty()
            && (seg.flags & FLAG_FIN == 0)
            && seg.window == old_peer_wnd
        {
            conn.dup_acks += 1;
            if conn.dup_acks == 3 {
                // Fast retransmit earliest unacked segment.
                conn.retransmit_earliest(our_mss, emit_ip);
                conn.rtx_deadline = Some(now + conn.rto);
            }
        }
    }

    // 2. Process incoming payload and FIN from guest.
    let seg_has_fin = (seg.flags & FLAG_FIN) != 0;
    let mut need_ack = false;

    if !seg.payload.is_empty() || seg_has_fin {
        let seg_end = seg.seq.wrapping_add(seg.payload.len() as u32);

        if seq_le(seg.seq, conn.rcv_nxt) {
            let overlap = conn.rcv_nxt.wrapping_sub(seg.seq) as usize;
            if overlap <= seg.payload.len() {
                let fresh = &seg.payload[overlap..];
                let space = OUR_RCV_BUF_CAP.saturating_sub(conn.to_host.len());
                let take = fresh.len().min(space);
                if take > 0 {
                    conn.to_host.extend(&fresh[..take]);
                    conn.rcv_nxt = conn.rcv_nxt.wrapping_add(take as u32);
                }

                // Accept FIN only if we accepted the entire payload up to FIN.
                if seg_has_fin && take == fresh.len() && !conn.guest_fin_rcvd {
                    conn.rcv_nxt = conn.rcv_nxt.wrapping_add(1);
                    conn.guest_fin_rcvd = true;
                    conn.state = match conn.state {
                        TcpState::Established => TcpState::CloseWait,
                        TcpState::FinWait1 => {
                            if conn.fin_acked {
                                TcpState::TimeWait(now + TIME_WAIT_DURATION)
                            } else {
                                TcpState::Closing
                            }
                        }
                        TcpState::FinWait2 => TcpState::TimeWait(now + TIME_WAIT_DURATION),
                        other => other,
                    };
                }
                need_ack = true;
            } else if seq_le(seg_end, conn.rcv_nxt) {
                // Pure duplicate segment (or keepalive probe): ACK our current rcv_nxt.
                need_ack = true;
            }
        } else {
            // Out-of-order gap: send duplicate ACK so guest retransmits missing segment.
            need_ack = true;
        }
    }

    // Flush any newly received guest data to host stream right away.
    if !conn.flush_to_host(emit_ip) {
        conn.send_rst(emit_ip);
        return false;
    }

    if need_ack {
        conn.send_ack(emit_ip);
    }

    // Read/send any further host->guest data now that peer_wnd or snd_una may have advanced.
    if !conn.read_from_host(now) {
        conn.send_rst(emit_ip);
        return false;
    }
    if !conn.defer_tx {
        conn.transmit_pending(now, usize::MAX, emit_ip);
    }

    true
}

pub(crate) enum ConnectStatus {
    Pending,
    Connected,
    Failed(io::Error),
}

pub(crate) fn connect_nonblocking(addr: SocketAddrV4) -> io::Result<(TcpStream, bool)> {
    // SAFETY: Standard POSIX non-blocking IPv4 TCP socket creation and connect.
    unsafe {
        let fd = libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0);
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags < 0 || libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
            let err = io::Error::last_os_error();
            libc::close(fd);
            return Err(err);
        }
        let stream = TcpStream::from_raw_fd(fd);
        let _ = stream.set_nodelay(true);

        let mut sa: libc::sockaddr_in = std::mem::zeroed();
        #[cfg(any(
            target_os = "macos",
            target_os = "ios",
            target_os = "freebsd",
            target_os = "netbsd",
            target_os = "openbsd"
        ))]
        {
            sa.sin_len = std::mem::size_of::<libc::sockaddr_in>() as u8;
        }
        sa.sin_family = libc::AF_INET as libc::sa_family_t;
        sa.sin_port = addr.port().to_be();
        sa.sin_addr = libc::in_addr {
            s_addr: u32::from_ne_bytes(addr.ip().octets()),
        };

        let rc = libc::connect(
            stream.as_raw_fd(),
            (&sa as *const libc::sockaddr_in).cast(),
            std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
        );
        if rc == 0 {
            return Ok((stream, true));
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EINPROGRESS) {
            return Ok((stream, false));
        }
        Err(err)
    }
}

pub(crate) fn check_nonblocking_connect(stream: &TcpStream) -> ConnectStatus {
    let fd = stream.as_raw_fd();
    let mut pfd = libc::pollfd {
        fd,
        events: libc::POLLOUT,
        revents: 0,
    };
    // SAFETY: valid pollfd pointer and getsockopt buffer.
    unsafe {
        let rc = libc::poll(&mut pfd, 1, 0);
        if rc <= 0 {
            return ConnectStatus::Pending;
        }
        let mut so_err: libc::c_int = 0;
        let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
        if libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_ERROR,
            (&mut so_err as *mut libc::c_int).cast(),
            &mut len,
        ) != 0
        {
            return ConnectStatus::Failed(io::Error::last_os_error());
        }
        if so_err != 0 {
            return ConnectStatus::Failed(io::Error::from_raw_os_error(so_err));
        }
    }
    match stream.peer_addr() {
        Ok(_) => ConnectStatus::Connected,
        Err(e) => ConnectStatus::Failed(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pacing_test_proxy() -> TcpProxy {
        TcpProxy::new(
            Ipv4Addr::new(10,3,3,7), Ipv4Addr::new(10,3,3,1),
            SocketAddrV4::new(Ipv4Addr::LOCALHOST,0),
            1500,None,false,None,false,&[],false,
        ).unwrap()
    }

    fn pacing_test_conn(proxy: &TcpProxy, port: u16, now: Instant) -> TcpConn {
        TcpConn {
            key: ConnKey { guest_ip: proxy.guest_ip, guest_port:port,
                remote_ip: proxy.gateway_ip, remote_port:80 },
            state: TcpState::Established, stream:None,socks:None,
            snd_una:100,snd_nxt:100,rcv_nxt:200,peer_wnd:65535,
            eff_mss:usize::from(proxy.our_mss),snd_buf:VecDeque::from(vec![0x41;10000]),
            to_host:VecDeque::new(),host_eof:false,fin_sent:false,fin_acked:false,
            guest_fin_rcvd:false,host_write_shutdown:false,last_adv_wnd:OUR_RCV_BUF_CAP as u16,
            max_in_flight_segs:proxy.max_in_flight_segs,defer_tx:proxy.defers_tx(),initial_rto:proxy.initial_rto,rto:proxy.initial_rto,
            retries:0,rtx_deadline:None,persist_deadline:None,dup_acks:0,
            created_at:now,last_active:now,
        }
    }

    #[test]
    fn adaptive_window_grows_only_on_ack_progress_and_recovers_slowly() {
        let start = Instant::now();
        let mut proxy = pacing_test_proxy();
        let conn = pacing_test_conn(&proxy, 1000, start);
        let key = conn.key;
        proxy.conns.insert(key, conn);
        proxy.window_feedback(65536, false, start);
        assert_eq!(proxy.max_in_flight_segs, 4); // no SIP capability
        proxy.set_sip_window_members(8, 448_000, start);
        assert!(proxy.conns[&key].defer_tx);
        assert!(!proxy.sip_pacing_enabled());
        proxy.window_feedback(65536, false, start);
        assert_eq!(proxy.max_in_flight_segs, 4); // no immediate jump
        for i in 1..=28 {
            proxy.window_feedback(65536, false, start + Duration::from_millis(i * 250));
        }
        assert_eq!(proxy.max_in_flight_segs, 32);
        assert_eq!(proxy.shared_window_budget(), Some(32 * 512));
        let loss = start + Duration::from_secs(8);
        proxy.window_feedback(0, true, loss);
        assert_eq!(proxy.max_in_flight_segs, 16);
        proxy.window_feedback(0, true, loss + Duration::from_secs(1));
        assert_eq!(proxy.max_in_flight_segs, 16); // same recovery episode
        proxy.window_feedback(65536, false, loss + Duration::from_secs(10));
        assert_eq!(proxy.max_in_flight_segs, 16); // quiet period extended
        proxy.window_feedback(65536, false, loss + Duration::from_secs(11));
        assert_eq!(proxy.max_in_flight_segs, 17);
        proxy.set_sip_window_members(2, 112_000, loss + Duration::from_secs(12));
        assert_eq!(proxy.max_in_flight_segs, 12);
        // A retrain to a low rate shrinks immediately, but never grows
        // a real serial window beyond its original limit.
        proxy.set_sip_window_members(1, 9600, loss + Duration::from_secs(12));
        assert_eq!(proxy.max_in_flight_segs, 4);
        proxy.window_feedback(65536, false, loss + Duration::from_secs(13));
        assert_eq!(proxy.max_in_flight_segs, 4);
        proxy.set_sip_window_members(0, 0, loss + Duration::from_secs(13));
        assert_eq!(proxy.max_in_flight_segs, 4);
        assert!(!proxy.conns[&key].defer_tx); // mixed/physical is conservative
        proxy.protect_serial_after_stall();
        assert_eq!(proxy.shared_window_budget(), Some(1024));
        assert!(!proxy.sip_pacing_enabled());
        proxy.set_sip_window_members(8, 448_000, loss + Duration::from_secs(14));
        proxy.window_feedback(65536, false, loss + Duration::from_secs(30));
        assert_eq!(proxy.max_in_flight_segs, 2); // physical stall latch
    }

    #[test]
    fn healthy_sip_window_is_shared_and_existing_pacing_gate_wins() {
        let now = Instant::now();
        let mut proxy = pacing_test_proxy();
        proxy.set_sip_window_members(1, 56_000, now);
        for port in [1000, 1001, 1002] {
            let conn = pacing_test_conn(&proxy, port, now);
            proxy.conns.insert(conn.key, conn);
        }
        let mut sent = 0;
        proxy.poll(now, |s,d,_,seg| sent += TcpSegment::parse(s,d,seg).unwrap().payload.len());
        assert_eq!(sent, 4 * 512);
        proxy.window_feedback(4096, false, now + Duration::from_secs(1));
        assert_eq!(proxy.max_in_flight_segs, 5);
        proxy.enable_sip_pacing(56_000, now + Duration::from_secs(2));
        assert!(proxy.sip_pacing_enabled());
        proxy.set_sip_window_members(8, 448_000, now + Duration::from_secs(20));
        proxy.window_feedback(65536, false, now + Duration::from_secs(21));
        assert_eq!(proxy.max_in_flight_segs, 2);
    }

    #[test]
    fn multilink_pacing_detects_small_and_shared_stalls_but_not_healthy_traffic() {
        let now = Instant::now();
        let mut proxy = pacing_test_proxy();
        let mut a = pacing_test_conn(&proxy, 1000, now);
        a.eff_mss = 256;
        a.snd_nxt += 256;
        let key = a.key;
        proxy.conns.insert(key, a);
        assert!(!proxy.needs_multilink_sip_pacing());
        proxy.conns.get_mut(&key).unwrap().retries = 1;
        assert!(!proxy.needs_multilink_sip_pacing());
        proxy.conns.get_mut(&key).unwrap().retries = 2;
        assert!(proxy.needs_multilink_sip_pacing());
        assert!(!proxy.needs_serial_pacing());
        proxy.conns.get_mut(&key).unwrap().retries = 1;
        let mut b = pacing_test_conn(&proxy, 1001, now);
        b.snd_nxt += 128;
        b.retries = 1;
        let bkey = b.key;
        proxy.conns.insert(bkey, b);
        assert!(proxy.needs_multilink_sip_pacing());
        assert!(!proxy.needs_serial_pacing());
        // ACK progress resets the retry evidence. A FIN-only timeout
        // must not count towards a data pacing workaround.
        proxy.conns.get_mut(&key).unwrap().retries = 0;
        let b = proxy.conns.get_mut(&bkey).unwrap();
        b.snd_buf.clear();
        b.retries = 3;
        assert!(!proxy.needs_multilink_sip_pacing());
        let a = proxy.conns.get_mut(&key).unwrap();
        a.dup_acks = 2;
        assert!(!proxy.needs_multilink_sip_pacing());
        proxy.conns.get_mut(&key).unwrap().dup_acks = 3;
        assert!(proxy.needs_multilink_sip_pacing());
        assert!(!proxy.needs_serial_pacing());
    }

    #[test]
    fn multilink_pacing_capacity_tracks_paced_bearers() {
        let now = Instant::now();
        let mut proxy = pacing_test_proxy();
        let conn = pacing_test_conn(&proxy, 1000, now);
        let key = conn.key;
        proxy.conns.insert(key, conn);
        proxy.update_multilink_sip_pacing(&[56_000], now);
        let one = proxy.paced_link_budget.unwrap();
        assert_eq!(proxy.conns[&key].max_in_flight_segs, 2);
        proxy.update_multilink_sip_pacing(&[56_000, 56_000], now);
        assert_eq!(proxy.paced_link_budget, Some(2 * one));
        assert_eq!(proxy.conns[&key].max_in_flight_segs, 4);
        let mut sent = 0;
        proxy.poll(now, |s,d,_,seg| sent += TcpSegment::parse(s,d,seg).unwrap().payload.len());
        assert_eq!(sent, 4 * usize::from(proxy.our_mss));
        proxy.update_multilink_sip_pacing(&[56_000], now);
        assert_eq!(proxy.paced_link_budget, Some(one));
        assert_eq!(proxy.conns[&key].max_in_flight_segs, 2);
    }

    #[test]
    fn sip_pacing_limits_combined_flight_without_changing_normal_tcp() {
        let now=Instant::now();
        let mut normal=pacing_test_proxy();
        for port in 1000..1004 {
            let conn=pacing_test_conn(&normal,port,now);
            normal.conns.insert(conn.key,conn);
        }
        let mut unpaced=0;
        normal.poll(now,|s,d,_,seg|unpaced+=TcpSegment::parse(s,d,seg).unwrap().payload.len());
        assert_eq!(unpaced,4*MAX_IN_FLIGHT_SEGS*usize::from(normal.our_mss));
        assert_eq!(normal.initial_rto,INITIAL_RTO);

        let mut paced=pacing_test_proxy();
        let floor=paced.enable_sip_pacing(56_000,now);
        assert!(floor>=Duration::from_secs(3));
        for port in 1000..1004 {
            let conn=pacing_test_conn(&paced,port,now);
            paced.conns.insert(conn.key,conn);
        }
        let mut sent=0;
        paced.poll(now,|s,d,_,seg|sent+=TcpSegment::parse(s,d,seg).unwrap().payload.len());
        assert_eq!(sent,paced.paced_link_budget.unwrap());
        assert!(sent<unpaced);
        assert!(paced.conns.values().all(|c|c.snd_nxt-c.snd_una<=2*u32::from(paced.our_mss)));
        // A second poll without acknowledgements cannot queue another burst.
        let mut extra=0;
        paced.poll(now+Duration::from_millis(100),|s,d,_,seg|extra+=TcpSegment::parse(s,d,seg).unwrap().payload.len());
        assert_eq!(extra,0);

        // Acknowledgements release globally shared capacity rather than
        // allowing the ACK path to bypass the pacing scheduler.
        let key=*paced.conns.iter().find(|(_,c)|c.snd_nxt>c.snd_una).unwrap().0;
        let conn=paced.conns.get_mut(&key).unwrap();
        let ack=TcpSegment{src_port:key.guest_port,dst_port:key.remote_port,
            seq:conn.rcv_nxt,ack:conn.snd_nxt,flags:FLAG_ACK,window:65535,mss:None,payload:&[]};
        let mut immediate=0;
        assert!(process_established_segment(conn,ack,paced.our_mss,now+Duration::from_millis(200),
            &mut |s,d,_,seg|immediate+=TcpSegment::parse(s,d,seg).unwrap().payload.len()));
        assert_eq!(immediate,0);
        let mut resumed=0;
        paced.poll(now+Duration::from_millis(200),|s,d,_,seg|resumed+=TcpSegment::parse(s,d,seg).unwrap().payload.len());
        assert!(resumed>0);
        assert!(paced.conns.values().map(|c|(c.snd_nxt-c.snd_una) as usize).sum::<usize>()<=paced.paced_link_budget.unwrap());
    }

    #[test]
    fn sip_pacing_extends_existing_and_future_tcp_retry_timers() {
        let now=Instant::now();
        let mut proxy=pacing_test_proxy();
        let mut conn=pacing_test_conn(&proxy,1000,now);
        conn.snd_nxt=conn.snd_una+1000;
        conn.retries=2;
        conn.rto=Duration::from_secs(4);
        conn.rtx_deadline=Some(now+Duration::from_millis(100));
        let key=conn.key;
        proxy.conns.insert(key,conn);
        let floor=proxy.enable_sip_pacing(9600,now);
        assert!(floor>INITIAL_RTO);
        let conn=proxy.conns.get_mut(&key).unwrap();
        assert_eq!(conn.initial_rto,floor);
        assert!(conn.rtx_deadline.unwrap()>=now+floor);
        let ack_time=now+Duration::from_millis(50);
        let ack=TcpSegment{src_port:key.guest_port,dst_port:key.remote_port,
            seq:conn.rcv_nxt,ack:conn.snd_una+100,flags:FLAG_ACK,window:65535,mss:None,payload:&[]};
        assert!(process_established_segment(conn,ack,proxy.our_mss,ack_time,&mut |_,_,_,_|{}));
        assert_eq!(conn.retries,0);
        assert_eq!(conn.rto,floor);
        assert_eq!(conn.rtx_deadline,Some(ack_time+floor));
        let future=pacing_test_conn(&proxy,1001,now);
        assert_eq!(future.initial_rto,floor);
        assert_eq!(future.max_in_flight_segs,2);
        // No retransmission before the new deadline.
        let mut retransmits=0;
        proxy.poll(ack_time+INITIAL_RTO,|_,_,_,_|retransmits+=1);
        assert_eq!(proxy.conns[&key].retries,0);
        assert_eq!(proxy.conns[&key].rto,floor);
        // Actual loss still retransmits after the bounded timer.
        proxy.poll(ack_time+floor,|_,_,_,_|retransmits+=1);
        assert_eq!(proxy.conns[&key].retries,1);
        assert!(retransmits>0);
    }

    #[test]
    fn restricted_tcp_retries_rejected_proxy_before_guest_syn_ack() {
        let rejected = TcpListener::bind("127.0.0.1:0").unwrap();
        let working = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = |l: &TcpListener| match l.local_addr().unwrap() { SocketAddr::V4(a) => a, _ => unreachable!() };
        let pool = vec![addr(&rejected), addr(&working)];
        let reject = std::thread::spawn(move || {
            let (mut stream, _) = rejected.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let mut greeting = [0; 3];
            stream.read_exact(&mut greeting).unwrap();
            stream.write_all(&[5, 255]).unwrap();
        });
        let accept = std::thread::spawn(move || {
            let (mut stream, _) = working.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let mut greeting = [0; 3];
            stream.read_exact(&mut greeting).unwrap();
            stream.write_all(&[5, 0]).unwrap();
            let mut request = [0; 10];
            stream.read_exact(&mut request).unwrap();
            assert_eq!(request, [5,1,0,1,192,0,2,42,48,57]);
            stream.write_all(&[5,0,0,1,127,0,0,1,0,0]).unwrap();
        });
        let guest = Ipv4Addr::new(10,3,3,7);
        let gateway = Ipv4Addr::new(10,3,3,1);
        let target = Ipv4Addr::new(192,0,2,42);
        let mut tcp = TcpProxy::new(guest, gateway, SocketAddrV4::new(gateway,53), 1500, None, false, None, false, &[], false).unwrap();
        tcp.set_egress_policy(crate::egress::EgressPolicy::Socks5(pool));
        let syn = build_tcp_segment(TcpBuildArgs { src_ip: guest, dst_ip: target, src_port: 50001, dst_port: 12345, seq: 1, ack: 0, flags: FLAG_SYN, window: 2048, mss: Some(512), payload: &[] });
        let mut frames = Vec::new();
        tcp.handle_guest_tcp(guest, target, &syn, Instant::now(), &mut |_,_,_,p| frames.push(p.to_vec()));
        let deadline = Instant::now() + Duration::from_secs(4);
        while frames.is_empty() && Instant::now() < deadline {
            tcp.poll(Instant::now(), |_,_,_,p| frames.push(p.to_vec()));
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(frames.len(), 1);
        assert_eq!(TcpSegment::parse(target,guest,&frames[0]).unwrap().flags, FLAG_SYN | FLAG_ACK);
        reject.join().unwrap();
        accept.join().unwrap();
    }

    #[test]
    fn restricted_raw_ports_bypass_transparent_services_and_connect_via_socks() {
        let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
        let SocketAddr::V4(proxy_addr) = proxy.local_addr().unwrap() else { unreachable!() };
        let intercepted = TcpListener::bind("127.0.0.1:0").unwrap();
        intercepted.set_nonblocking(true).unwrap();
        let SocketAddr::V4(local) = intercepted.local_addr().unwrap() else { unreachable!() };
        let ports = [21u16, 80, 443, 1863, 8080];
        let server = std::thread::spawn(move || {
            for port in ports {
                let (mut stream, _) = proxy.accept().unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                let mut greeting = [0; 3];
                stream.read_exact(&mut greeting).unwrap();
                assert_eq!(greeting, [5,1,0]);
                stream.write_all(&[5,0]).unwrap();
                let mut request = [0;10];
                stream.read_exact(&mut request).unwrap();
                assert_eq!(&request[..8], &[5,1,0,1,192,0,2,42]);
                assert_eq!(&request[8..], &port.to_be_bytes());
                stream.write_all(&[5,0,0,1,127,0,0,1,0,0]).unwrap();
            }
        });
        let guest = Ipv4Addr::new(10,3,3,7);
        let gateway = Ipv4Addr::new(10,3,3,1);
        let target = Ipv4Addr::new(192,0,2,42);
        let mut tcp = TcpProxy::new(guest, gateway, SocketAddrV4::new(gateway,53), 1500,
            Some(local), true, None, true, &[], false).unwrap();
        tcp.set_egress_policy(crate::egress::EgressPolicy::Socks5(vec![proxy_addr]));
        tcp.set_secure_dns_target(None);
        for port in ports {
            let syn = build_tcp_segment(TcpBuildArgs { src_ip: guest, dst_ip: target,
                src_port: 50001, dst_port: port, seq: 1, ack: 0, flags: FLAG_SYN,
                window: 2048, mss: Some(512), payload: &[] });
            let mut frames = Vec::new();
            tcp.handle_guest_tcp(guest,target,&syn,Instant::now(),&mut |_,_,_,p| frames.push(p.to_vec()));
            let deadline = Instant::now() + Duration::from_secs(2);
            while frames.is_empty() && Instant::now() < deadline {
                tcp.poll(Instant::now(), |_,_,_,p| frames.push(p.to_vec()));
                std::thread::sleep(Duration::from_millis(2));
            }
            assert!(frames.iter().any(|f| TcpSegment::parse(target,guest,f)
                .is_some_and(|s| s.src_port == port && s.flags == FLAG_SYN | FLAG_ACK)),
                "raw port {port} did not complete via SOCKS");
        }
        assert_eq!(intercepted.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock);
        server.join().unwrap();
    }

    #[test]
    fn restricted_tcp_dns_uses_only_secure_loopback_gateway() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let local = match listener.local_addr().unwrap() { SocketAddr::V4(a) => a, _ => unreachable!() };
        let guest = Ipv4Addr::new(10,3,3,7);
        let gateway = Ipv4Addr::new(10,3,3,1);
        let target = Ipv4Addr::new(192,0,2,42);
        for direct in [true, false] {
            let mut tcp = TcpProxy::new(guest, gateway, SocketAddrV4::new(gateway,53), 1500, None, false, None, direct, &[], false).unwrap();
            tcp.set_egress_policy(crate::egress::EgressPolicy::Socks5(vec![]));
            tcp.set_secure_dns_target(Some(local));
            let syn = build_tcp_segment(TcpBuildArgs { src_ip: guest, dst_ip: target, src_port: 50001, dst_port: 53, seq: 1, ack: 0, flags: FLAG_SYN, window: 2048, mss: Some(512), payload: &[] });
            let mut frames = Vec::new();
            tcp.handle_guest_tcp(guest,target,&syn,Instant::now(),&mut |_,_,_,p| frames.push(p.to_vec()));
            let deadline = Instant::now() + Duration::from_secs(2);
            while frames.is_empty() && Instant::now() < deadline {
                tcp.poll(Instant::now(), |_,_,_,p| frames.push(p.to_vec()));
                std::thread::sleep(Duration::from_millis(2));
            }
            assert_eq!(TcpSegment::parse(target,guest,&frames[0]).unwrap().flags, FLAG_SYN | FLAG_ACK);
            assert!(listener.accept().is_ok());
        }
    }

    #[test]
    fn restricted_policy_keeps_intercepted_local_http_available_with_empty_pool() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let local = match listener.local_addr().unwrap() { SocketAddr::V4(a) => a, _ => unreachable!() };
        listener.set_nonblocking(true).unwrap();
        let guest = Ipv4Addr::new(10,3,3,7);
        let gateway = Ipv4Addr::new(10,3,3,1);
        let target = Ipv4Addr::new(192,0,2,42);
        let mut tcp = TcpProxy::new(guest,gateway,SocketAddrV4::new(gateway,53),1500,Some(local),true,None,false,&[],false).unwrap();
        let policy = crate::egress::EgressPolicy::Socks5(vec![]);
        tcp.set_egress_policy(policy.clone());
        let syn = build_tcp_segment(TcpBuildArgs { src_ip: guest, dst_ip: target, src_port: 50001, dst_port: 80, seq: 1, ack: 0, flags: FLAG_SYN, window: 2048, mss: Some(512), payload: &[] });
        tcp.handle_guest_tcp(guest,target,&syn,Instant::now(),&mut |_,_,_,_| {});
        let deadline = Instant::now() + Duration::from_secs(3);
        let peer = loop {
            if let Ok((_, peer)) = listener.accept() { break peer; }
            assert!(Instant::now() < deadline);
            tcp.poll(Instant::now(), |_,_,_,_| {});
            std::thread::sleep(Duration::from_millis(2));
        };
        assert_eq!(connection_policy(peer, SocketAddr::V4(local)), Some(policy));
    }

    #[test]
    fn guest_ack_tracks_byte_ranges_and_not_unrelated_tabs() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (_server, peer) = listener.accept().unwrap();
        let local = listener.local_addr().unwrap();
        track_http_connection(peer, local);
        let past = Instant::now() - Duration::from_secs(100);
        let a = Arc::new(Mutex::new(past));
        let b = Arc::new(Mutex::new(past));
        note_http_write(peer, local, 10, None);
        note_http_write(peer, local, 100, Some(&a));
        note_http_write(peer, local, 100, Some(&b));
        note_guest_ack(&stream, 60);
        assert!(*a.lock().unwrap() > past);
        assert_eq!(*b.lock().unwrap(), past);
        *a.lock().unwrap() = past;
        note_guest_ack(&stream, 50);
        assert!(*a.lock().unwrap() > past);
        assert_eq!(*b.lock().unwrap(), past);
        *a.lock().unwrap() = past;
        note_guest_ack(&stream, 100);
        assert_eq!(*a.lock().unwrap(), past);
        assert!(*b.lock().unwrap() > past);
        assert!(ack_tracking().lock().unwrap()[&(peer,local)].ranges.is_empty());
    }

    #[test]
    fn ack_racing_a_local_write_still_updates_the_owner() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (_server, peer) = listener.accept().unwrap();
        let local = listener.local_addr().unwrap();
        track_http_connection(peer, local);
        let past = Instant::now() - Duration::from_secs(100);
        let a = Arc::new(Mutex::new(past));
        note_guest_ack(&stream, 100);
        note_http_write(peer, local, 100, Some(&a));
        assert!(*a.lock().unwrap() > past);
        assert!(ack_tracking().lock().unwrap()[&(peer,local)].ranges.is_empty());
    }

    #[test]
    fn transparent_http_and_dns_targets_are_selected() {
        let remote = Ipv4Addr::new(203, 0, 113, 45);
        let gateway = Ipv4Addr::new(10, 3, 3, 1);
        let proxy = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 43210);
        let dns = SocketAddrV4::new(Ipv4Addr::new(1, 1, 1, 1), 53);
        assert_eq!(outbound_target(remote, 80, gateway, dns, Some(proxy), false, None, false), proxy);
        assert_eq!(outbound_target(remote, 443, gateway, dns, Some(proxy), false, None, false), proxy);
        assert_eq!(
            outbound_target(remote, 1863, gateway, dns, Some(proxy), false, None, false),
            SocketAddrV4::new(Ipv4Addr::LOCALHOST, 1863),
            "native MSN TCP must terminate in the local compatibility service on profiles 1/2"
        );
        assert_eq!(outbound_target(remote, 1998, gateway, dns, Some(proxy), false, None, false), proxy);
        assert_eq!(outbound_target(remote, 2026, gateway, dns, Some(proxy), false, None, false), proxy);
        assert_eq!(
            outbound_target(remote, 2027, gateway, dns, Some(proxy), false, None, false),
            SocketAddrV4::new(remote, 2027)
        );
        assert_eq!(
            outbound_target(remote, 443, gateway, dns, None, false, None, false),
            SocketAddrV4::new(remote, 443)
        );
        assert_eq!(
            outbound_target(remote, 8080, gateway, dns, Some(proxy), true, None, false),
            proxy
        );
        assert_eq!(
            outbound_target(remote, 8080, gateway, dns, Some(proxy), false, None, false),
            SocketAddrV4::new(remote, 8080),
            "the direct PPP profile leaves Prodigy's proxy port untouched"
        );
        assert_eq!(outbound_target(remote, 990, gateway, dns, Some(proxy), false, None, false), SocketAddrV4::new(remote,990), "secure FTP port must not be intercepted");
        assert_eq!(outbound_target(remote, 2121, gateway, dns, Some(proxy), false, None, false), SocketAddrV4::new(remote,2121), "nonstandard FTP ports must not be intercepted");
        assert_eq!(outbound_target(remote, 21, gateway, dns, Some(proxy), false, None, true), SocketAddrV4::new(remote,21), "raw PPP must not intercept FTP");
        assert_eq!(outbound_target(remote, 53, gateway, dns, Some(proxy), false, None, false), dns);
        assert_eq!(
            outbound_target(remote, 80, gateway, dns, None, false, None, false),
            SocketAddrV4::new(remote, 80)
        );
    }

    #[test]
    fn aim_ppp_default_route_and_raw_bypass() {
        let expected=Some(SocketAddrV4::new(Ipv4Addr::LOCALHOST,15190));
        assert_eq!(aim_ppp_target(5190,false,None),expected);
        assert_eq!(aim_ppp_target(5190,false,Some("127.0.0.1:9999")),expected);
        assert_eq!(aim_ppp_target(5190,true,None),None);
        assert_eq!(aim_ppp_target(5190,false,Some("off")),None);
        assert_eq!(aim_ppp_target(443,false,None),None);
    }

    #[test]
    fn xfire_ppp_default_route_and_raw_bypass() {
        let expected=Some(SocketAddrV4::new(Ipv4Addr::LOCALHOST,15191));
        assert_eq!(xfire_ppp_target(25999,false,None),expected);
        assert_eq!(xfire_ppp_target(25999,false,Some("127.0.0.1:9999")),expected);
        assert_eq!(xfire_ppp_target(25999,true,None),None);
        assert_eq!(xfire_ppp_target(25999,false,Some("off")),None);
        assert_eq!(xfire_ppp_target(443,false,None),None);
    }

    #[test]
    fn transparent_mail_ports_route_only_when_enabled() {
        let remote = Ipv4Addr::new(198, 51, 100, 23);
        let gateway = Ipv4Addr::new(10, 3, 3, 1);
        let dns = SocketAddrV4::new(Ipv4Addr::new(1, 1, 1, 1), 53);
        let services = MailProxyPorts {
            smtp: Some(2525),
            pop3: Some(1110),
            imap: Some(1143),
        };

        for (remote_port, local_port) in [
            (25, 2525),
            (2525, 2525),
            (110, 1110),
            (1110, 1110),
            (143, 1143),
            (1143, 1143),
        ] {
            assert_eq!(
                outbound_target(remote, remote_port, gateway, dns, None, false, Some(services), false),
                SocketAddrV4::new(Ipv4Addr::LOCALHOST, local_port)
            );
            assert_eq!(
                outbound_target(remote, remote_port, gateway, dns, None, false, None, false),
                SocketAddrV4::new(remote, remote_port),
                "mail routing must be bypassed for the direct PPP profile"
            );
        }

        // Encrypted/submission services are deliberately not downgraded to plaintext.
        for port in [465, 587, 993, 995] {
            assert_eq!(
                outbound_target(remote, port, gateway, dns, None, false, Some(services), false),
                SocketAddrV4::new(remote, port)
            );
        }
    }

    #[test]
    fn service_domain_matching_and_offline_override() {
        assert!(matches_service_domain(Some("POP.Yahoo.COM."), MAIL_DOMAINS));
        assert!(matches_service_domain(Some("smtp.prodigy.com"), MAIL_DOMAINS));
        assert!(!matches_service_domain(Some("notyahoo.com"), MAIL_DOMAINS));
        assert!(!matches_service_domain(Some("hotmail.com.example.test"), MAIL_DOMAINS));
        assert!(messenger_domain(1863, Some("messenger.hotmail.com")));
        assert!(messenger_domain(5190, Some("login.oscar.aol.com")));
        assert!(messenger_domain(25999, Some("cs.xfire.com")));
        assert!(!messenger_domain(1863, Some("msn.escargot.example")));
        assert!(!messenger_domain(25999, Some("cs.xf1re.com")));
        assert!(!messenger_domain(1863, Some("login.oscar.aol.com")));
        let routing = ServiceRouting { external_mail: true, external_messenger: true };
        assert_eq!(routing.effective(&crate::egress::EgressPolicy::RetroOnly), ServiceRouting::default());
        assert_eq!(routing.effective(&crate::egress::EgressPolicy::Socks5(vec![])), ServiceRouting::default());
        assert_eq!(routing.effective(&crate::egress::EgressPolicy::Direct), routing);
    }

    #[test]
    fn scoped_mail_routes_to_original_destination_or_local_service() {
        let local = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = local.local_addr().unwrap().port();
        let remote = TcpListener::bind((Ipv4Addr::new(127,0,0,2), port)).unwrap();
        local.set_nonblocking(true).unwrap();
        remote.set_nonblocking(true).unwrap();
        let guest = Ipv4Addr::new(10,3,3,7);
        let gateway = Ipv4Addr::new(10,3,3,1);
        let routing = ServiceRouting { external_mail: true, external_messenger: true };
        for (host, flags, policy, want_local) in [
            ("pop.yahoo.com", routing, crate::egress::EgressPolicy::Direct, true),
            ("pop.external.test", routing, crate::egress::EgressPolicy::Direct, false),
            ("pop.external.test", ServiceRouting::default(), crate::egress::EgressPolicy::Direct, true),
            ("pop.external.test", routing, crate::egress::EgressPolicy::RetroOnly, true),
            ("pop.external.test", routing, crate::egress::EgressPolicy::Socks5(vec![]), true),
        ] {
            let mut names = DnsNames::default();
            let target = names.assign(host.into(), Some(Ipv4Addr::new(127,0,0,2))).unwrap();
            let mut tcp = TcpProxy::new(guest, gateway, SocketAddrV4::new(gateway,53), 1500,
                None, false, Some(MailProxyPorts { pop3: Some(port), ..Default::default() }), false, &[], false).unwrap();
            tcp.set_dns_names(Arc::new(Mutex::new(names)));
            tcp.set_egress_policy(policy);
            tcp.set_service_routing(flags);
            let syn = build_tcp_segment(TcpBuildArgs { src_ip: guest, dst_ip: target,
                src_port: 50001, dst_port: port, seq: 1, ack: 0, flags: FLAG_SYN,
                window: 2048, mss: Some(512), payload: &[] });
            let mut frames = Vec::new();
            tcp.handle_guest_tcp(guest,target,&syn,Instant::now(),&mut |_,_,_,p| frames.push(p.to_vec()));
            let deadline = Instant::now() + Duration::from_secs(2);
            while frames.is_empty() && Instant::now() < deadline {
                tcp.poll(Instant::now(), |_,_,_,p| frames.push(p.to_vec()));
                std::thread::sleep(Duration::from_millis(2));
            }
            assert!(frames.iter().any(|f| TcpSegment::parse(target,guest,f).is_some_and(|s| s.flags == FLAG_SYN | FLAG_ACK)));
            let (expected, unexpected) = if want_local { (&local, &remote) } else { (&remote, &local) };
            assert!(expected.accept().is_ok(), "{host}: wrong destination");
            assert_eq!(unexpected.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock);
        }
    }

    #[test]
    fn scoped_mail_unreachable_socks_never_falls_back_to_direct_or_local() {
        let local = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = local.local_addr().unwrap().port();
        let remote = TcpListener::bind((Ipv4Addr::new(127,0,0,2), port)).unwrap();
        local.set_nonblocking(true).unwrap(); remote.set_nonblocking(true).unwrap();
        let dead = TcpListener::bind("127.0.0.1:0").unwrap();
        let SocketAddr::V4(dead_addr) = dead.local_addr().unwrap() else { unreachable!() };
        drop(dead);
        let guest = Ipv4Addr::new(10,3,3,7); let gateway = Ipv4Addr::new(10,3,3,1);
        let mut names = DnsNames::default();
        let target = names.assign("pop.external.test".into(), Some(Ipv4Addr::new(127,0,0,2))).unwrap();
        let mut tcp = TcpProxy::new(guest,gateway,SocketAddrV4::new(gateway,53),1500,None,false,
            Some(MailProxyPorts { pop3: Some(port), ..Default::default() }),false,&[],false).unwrap();
        tcp.set_dns_names(Arc::new(Mutex::new(names)));
        tcp.set_egress_policy(crate::egress::EgressPolicy::Socks5(vec![dead_addr]));
        tcp.set_secure_dns_target(None);
        tcp.set_service_routing(ServiceRouting { external_mail: true, external_messenger: true });
        let syn = build_tcp_segment(TcpBuildArgs { src_ip: guest, dst_ip: target, src_port: 50001,
            dst_port: port, seq: 1, ack: 0, flags: FLAG_SYN, window: 2048, mss: Some(512), payload: &[] });
        let mut frames = Vec::new();
        tcp.handle_guest_tcp(guest,target,&syn,Instant::now(),&mut |_,_,_,p| frames.push(p.to_vec()));
        let deadline = Instant::now() + Duration::from_secs(3);
        while frames.is_empty() && Instant::now() < deadline {
            tcp.poll(Instant::now(), |_,_,_,p| frames.push(p.to_vec())); std::thread::sleep(Duration::from_millis(2));
        }
        assert!(frames.iter().any(|f| TcpSegment::parse(target,guest,f).is_some_and(|s| s.flags == FLAG_RST | FLAG_ACK)));
        for listener in [&local,&remote] { assert_eq!(listener.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock); }
    }

    #[test]
    fn scoped_external_mail_and_messengers_use_socks_not_local_listeners() {
        let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
        let SocketAddr::V4(proxy_addr) = proxy.local_addr().unwrap() else { unreachable!() };
        let local = TcpListener::bind("127.0.0.1:0").unwrap();
        local.set_nonblocking(true).unwrap();
        let local_port = local.local_addr().unwrap().port();
        let ports = [25u16,110,143,465,587,993,995,1863,5190,25999];
        let server = std::thread::spawn(move || {
            proxy.set_nonblocking(true).unwrap();
            for port in ports {
                let deadline = Instant::now() + Duration::from_secs(5);
                let mut stream = loop {
                    match proxy.accept() {
                        Ok((stream,_)) => break stream,
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline => std::thread::sleep(Duration::from_millis(2)),
                        Err(e) => panic!("SOCKS connection missing for {port}: {e}"),
                    }
                };
                stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                let mut greeting = [0;3]; stream.read_exact(&mut greeting).unwrap();
                assert_eq!(greeting,[5,1,0]); stream.write_all(&[5,0]).unwrap();
                let mut request = [0;10]; stream.read_exact(&mut request).unwrap();
                assert_eq!(&request[..8], &[5,1,0,1,192,0,2,42]);
                assert_eq!(&request[8..], &port.to_be_bytes());
                stream.write_all(&[5,0,0,1,127,0,0,1,0,0]).unwrap();
            }
        });
        let guest = Ipv4Addr::new(10,3,3,7); let gateway = Ipv4Addr::new(10,3,3,1);
        let mut names = DnsNames::default();
        let target = names.assign("third-party.example".into(), Some(Ipv4Addr::new(192,0,2,42))).unwrap();
        let mut tcp = TcpProxy::new(guest,gateway,SocketAddrV4::new(gateway,53),1500,None,false,
            Some(MailProxyPorts { smtp: Some(local_port), pop3: Some(local_port), imap: Some(local_port) }),false,&[],false).unwrap();
        tcp.set_dns_names(Arc::new(Mutex::new(names)));
        tcp.set_egress_policy(crate::egress::EgressPolicy::Socks5(vec![proxy_addr]));
        tcp.set_secure_dns_target(None);
        tcp.set_service_routing(ServiceRouting { external_mail: true, external_messenger: true });
        for port in ports {
            let syn = build_tcp_segment(TcpBuildArgs { src_ip: guest, dst_ip: target, src_port: 50001,
                dst_port: port, seq: 1, ack: 0, flags: FLAG_SYN, window: 2048, mss: Some(512), payload: &[] });
            let mut frames = Vec::new();
            tcp.handle_guest_tcp(guest,target,&syn,Instant::now(),&mut |_,_,_,p| frames.push(p.to_vec()));
            let deadline = Instant::now() + Duration::from_secs(2);
            while !frames.iter().any(|f| TcpSegment::parse(target,guest,f).is_some_and(|s| s.src_port == port && s.flags == FLAG_SYN | FLAG_ACK)) && Instant::now() < deadline {
                tcp.poll(Instant::now(), |_,_,_,p| frames.push(p.to_vec())); std::thread::sleep(Duration::from_millis(2));
            }
            assert!(frames.iter().any(|f| TcpSegment::parse(target,guest,f).is_some_and(|s| s.src_port == port && s.flags == FLAG_SYN | FLAG_ACK)), "port {port} did not connect through SOCKS");
        }
        assert_eq!(local.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock);
        server.join().unwrap();
    }

    #[test]
    fn direct_network_bypasses_proxy_and_gateway_shortcuts() {
        let gateway = Ipv4Addr::new(10, 3, 3, 1);
        let dns = SocketAddrV4::new(Ipv4Addr::new(9, 9, 9, 9), 53);
        let proxy = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 43210);
        let mail = MailProxyPorts {
            smtp: Some(2525),
            pop3: Some(1110),
            imap: Some(1143),
        };

        for port in [25, 80, 110, 143, 443, 8080, 1143, 1863, 1998] {
            assert_eq!(
                outbound_target(
                    gateway,
                    port,
                    gateway,
                    dns,
                    Some(proxy),
                    true,
                    Some(mail),
                    true,
                ),
                SocketAddrV4::new(gateway, port),
                "raw dial must not loop gateway traffic back into local services"
            );
        }
        assert_eq!(
            outbound_target(gateway, 53, gateway, dns, Some(proxy), true, Some(mail), true),
            dns,
            "DNS continues to use the configured resolver"
        );
    }

    #[test]
    fn tcp_checksum_and_mss_option_round_trip() {
        let src = Ipv4Addr::new(10, 3, 3, 1);
        let dst = Ipv4Addr::new(10, 3, 3, 7);
        let raw = build_tcp_segment(TcpBuildArgs {
            src_ip: src,
            dst_ip: dst,
            src_port: 41000,
            dst_port: 80,
            seq: 0x0102_0304,
            ack: 0,
            flags: FLAG_SYN,
            window: 4096,
            mss: Some(512),
            payload: &[],
        });
        assert_eq!(raw.len(), 24);
        assert_eq!(transport_checksum(src, dst, PROTO_TCP, &raw), 0);

        let parsed = TcpSegment::parse(src, dst, &raw).unwrap();
        assert_eq!(parsed.src_port, 41000);
        assert_eq!(parsed.dst_port, 80);
        assert_eq!(parsed.seq, 0x0102_0304);
        assert_eq!(parsed.flags, FLAG_SYN);
        assert_eq!(parsed.window, 4096);
        assert_eq!(parsed.mss, Some(512));
        assert!(parsed.payload.is_empty());

        // Flip a payload/header bit -> checksum must fail.
        let mut bad = raw;
        bad[15] ^= 0x01;
        assert!(TcpSegment::parse(src, dst, &bad).is_none());
    }

    #[test]
    fn seq_wrapping_arithmetic() {
        let near_max = u32::MAX - 10;
        let wrapped = near_max.wrapping_add(50);
        assert!(seq_lt(near_max, wrapped));
        assert!(seq_gt(wrapped, near_max));
        assert!(seq_le(near_max, near_max));
        assert!(seq_ge(wrapped, wrapped));
    }
}
