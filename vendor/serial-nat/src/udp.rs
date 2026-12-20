//! UDP parsing/building and non-blocking UDP NAT / DNS proxy.

use crate::dns_names::DnsNames;
use std::collections::{HashMap, VecDeque};
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, ToSocketAddrs, UdpSocket};
use std::os::unix::io::AsRawFd;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::ip::{transport_checksum, IPV4_MIN_HDR_LEN, PROTO_UDP};

pub const UDP_HDR_LEN: usize = 8;
pub const DNS_PORT: u16 = 53;
const MAX_UDP_SESSIONS: usize = 64;
const UDP_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const DNS_FALLBACK_TIMEOUT: Duration = Duration::from_secs(3);
/// Reserved benchmarking address used only to let HTTP Host-based proxying proceed for dead domains.
const SYNTHETIC_DNS_A: Ipv4Addr = Ipv4Addr::new(198, 18, 0, 1);

/// Parsed UDP datagram.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UdpDatagram<'a> {
    pub src_port: u16,
    pub dst_port: u16,
    pub payload: &'a [u8],
}

impl<'a> UdpDatagram<'a> {
    /// Parses and validates a UDP datagram (including optional IPv4 checksum).
    pub fn parse(src_ip: Ipv4Addr, dst_ip: Ipv4Addr, raw: &'a [u8]) -> Option<Self> {
        if raw.len() < UDP_HDR_LEN {
            return None;
        }
        let src_port = u16::from_be_bytes([raw[0], raw[1]]);
        let dst_port = u16::from_be_bytes([raw[2], raw[3]]);
        let udp_len = usize::from(u16::from_be_bytes([raw[4], raw[5]]));
        let cksum = u16::from_be_bytes([raw[6], raw[7]]);
        if udp_len < UDP_HDR_LEN || udp_len > raw.len() {
            return None;
        }
        // RFC 768: 0x0000 means checksum disabled in IPv4 UDP.
        if cksum != 0 && transport_checksum(src_ip, dst_ip, PROTO_UDP, &raw[..udp_len]) != 0 {
            return None;
        }
        Some(Self {
            src_port,
            dst_port,
            payload: &raw[UDP_HDR_LEN..udp_len],
        })
    }
}

/// Builds a UDP datagram with IPv4 pseudo-header checksum (RFC 768: 0 -> 0xFFFF).
pub fn build_udp_packet(
    src_ip: Ipv4Addr,
    dst_ip: Ipv4Addr,
    src_port: u16,
    dst_port: u16,
    payload: &[u8],
) -> Vec<u8> {
    let total_len = UDP_HDR_LEN + payload.len();
    assert!(
        total_len <= usize::from(u16::MAX),
        "UDP packet exceeds 65535 bytes"
    );
    let mut pkt = Vec::with_capacity(total_len);
    pkt.extend_from_slice(&src_port.to_be_bytes());
    pkt.extend_from_slice(&dst_port.to_be_bytes());
    pkt.extend_from_slice(&(total_len as u16).to_be_bytes());
    pkt.extend_from_slice(&0u16.to_be_bytes());
    pkt.extend_from_slice(payload);

    let mut cksum = transport_checksum(src_ip, dst_ip, PROTO_UDP, &pkt);
    if cksum == 0 {
        cksum = 0xFFFF;
    }
    pkt[6..8].copy_from_slice(&cksum.to_be_bytes());
    pkt
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct UdpKey {
    guest_ip: Ipv4Addr,
    guest_port: u16,
    orig_dst_ip: Ipv4Addr,
    orig_dst_port: u16,
}

struct UdpSession {
    association: Option<crate::socks5::Association>,
    remaining_proxies: VecDeque<SocketAddrV4>,
    pending: Vec<Vec<u8>>,
    socket: UdpSocket,
    host_target: SocketAddrV4,
    last_active: Instant,
    dns_queries: HashMap<u16, (Vec<u8>, Instant)>,
}

/// Non-blocking userspace UDP NAT & DNS proxy.
pub struct UdpProxy {
    egress_policy: crate::egress::EgressPolicy,
    local_replies: Vec<(Ipv4Addr, Ipv4Addr, Vec<u8>)>,
    local_dns: Vec<LocalDnsLookup>,
    dns_names: Option<Arc<Mutex<DnsNames>>>,
    gateway_ip: Ipv4Addr,
    dns_target: SocketAddrV4,
    mtu: usize,
    direct_network: bool,
    verbose: bool,
    sessions: HashMap<UdpKey, UdpSession>,
}

impl UdpProxy {
    pub(crate) fn set_egress_policy(&mut self, policy: crate::egress::EgressPolicy) { self.egress_policy = policy; }
    pub(crate) fn set_dns_names(&mut self, names: Arc<Mutex<DnsNames>>) {
        self.dns_names = Some(names);
    }
    pub fn new(
        gateway_ip: Ipv4Addr,
        dns_target: SocketAddrV4,
        mtu: usize,
        direct_network: bool,
        verbose: bool,
    ) -> Self {
        Self {
            dns_names: None,
            egress_policy: crate::egress::EgressPolicy::Direct,
            local_replies: Vec::new(),
            local_dns: Vec::new(),
            gateway_ip,
            dns_target,
            mtu,
            direct_network,
            verbose,
            sessions: HashMap::new(),
        }
    }

    pub fn active_sessions(&self) -> usize {
        self.sessions.len()
    }

    /// Collects non-blocking socket descriptors for `poll(2)`.
    pub fn collect_poll_fds(&self, out: &mut Vec<libc::pollfd>) {
        for sess in self.sessions.values() {
            if let Some(association) = &sess.association { out.push(association.poll_fd()); }
            out.push(libc::pollfd {
                fd: sess.socket.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            });
        }
    }

    /// Forwards an outbound UDP packet from the guest via a host `UdpSocket`.
    pub fn handle_guest_udp(
        &mut self,
        src_ip: Ipv4Addr,
        dst_ip: Ipv4Addr,
        raw_udp: &[u8],
        now: Instant,
    ) {
        let Some(dgram) = UdpDatagram::parse(src_ip, dst_ip, raw_udp) else {
            if self.verbose {
                eprintln!("[serial-nat] drop malformed/bad-checksum UDP from {src_ip} -> {dst_ip}");
            }
            return;
        };

        let proxies = match &self.egress_policy {
            crate::egress::EgressPolicy::Socks5(list) => list.as_slice(),
            _ => &[],
        };
        let proxied = !proxies.is_empty();
        if self.egress_policy.restricted() && !proxied {
            if dgram.dst_port == DNS_PORT && self.local_replies.len() < 128 {
                if let Some(response) = dns_fallback(dgram.payload, self.dns_names.as_ref(), false) {
                    let packet = build_udp_packet(dst_ip, src_ip, dgram.dst_port, dgram.src_port, &response);
                    self.local_replies.push((dst_ip, src_ip, packet));
                }
            }
            return;
        }

        let host_target = if dgram.dst_port == DNS_PORT {
            self.dns_target
        } else if !proxied && !self.direct_network && dst_ip == self.gateway_ip {
            SocketAddrV4::new(Ipv4Addr::LOCALHOST, dgram.dst_port)
        } else {
            let identity = self
                .dns_names
                .as_ref()
                .and_then(|names| names.lock().unwrap().lookup(dst_ip).cloned());
            let real_ip = match identity {
                Some((_, Some(ip))) => ip,
                Some((_, None)) => return, // No real destination for this synthetic address.
                None => dst_ip,
            };
            SocketAddrV4::new(real_ip, dgram.dst_port)
        };

        let key = UdpKey {
            guest_ip: src_ip,
            guest_port: dgram.src_port,
            orig_dst_ip: dst_ip,
            orig_dst_port: dgram.dst_port,
        };

        if !self.sessions.contains_key(&key) {
            if self.sessions.len() >= MAX_UDP_SESSIONS {
                if let Some((&oldest_key, _)) =
                    self.sessions.iter().min_by_key(|(_, s)| s.last_active)
                {
                    self.sessions.remove(&oldest_key);
                }
            }
            let mut remaining_proxies: VecDeque<_> = proxies.iter().copied().collect();
            let association = next_association(&mut remaining_proxies);
            if proxied && association.is_none() {
                if dgram.dst_port == DNS_PORT {
                    enqueue_local_dns(&mut self.local_dns, key, dgram.payload.to_vec(), now);
                }
                return;
            }
            let bind_ip = if !proxied && host_target.ip().is_loopback() {
                Ipv4Addr::LOCALHOST
            } else {
                Ipv4Addr::UNSPECIFIED
            };
            match UdpSocket::bind(SocketAddr::from((bind_ip, 0))) {
                Ok(sock) => {
                    if let Err(e) = sock.set_nonblocking(true) {
                        if self.verbose {
                            eprintln!("[serial-nat] UDP set_nonblocking failed: {e}");
                        }
                        return;
                    }
                    self.sessions.insert(
                        key,
                        UdpSession {
                            association,
                            remaining_proxies,
                            pending: Vec::new(),
                            socket: sock,
                            host_target,
                            last_active: now,
                            dns_queries: HashMap::new(),
                        },
                    );
                }
                Err(e) => {
                    if self.verbose {
                        eprintln!("[serial-nat] UDP bind failed: {e}");
                    }
                    return;
                }
            }
        }

        if let Some(sess) = self.sessions.get_mut(&key) {
            sess.last_active = now;
            if dgram.dst_port == DNS_PORT && dgram.payload.len() >= 2 {
                if sess.dns_queries.len() >= 128 {
                    if let Some(oldest) = sess
                        .dns_queries
                        .iter()
                        .min_by_key(|(_, (_, at))| *at)
                        .map(|(&id, _)| id)
                    {
                        sess.dns_queries.remove(&oldest);
                    }
                }
                let id = u16::from_be_bytes([dgram.payload[0], dgram.payload[1]]);
                sess.dns_queries.insert(id, (dgram.payload.to_vec(), now));
            }
            if self.verbose {
                eprintln!(
                    "[serial-nat] UDP TX {src_ip}:{} -> {dst_ip}:{} (via {}) {} B",
                    dgram.src_port,
                    dgram.dst_port,
                    sess.host_target,
                    dgram.payload.len()
                );
            }
            if let Some(association) = &sess.association {
                let packet = crate::socks5::encode_udp(sess.host_target, dgram.payload);
                if let Some(relay) = association.relay { let _ = sess.socket.send_to(&packet, relay); } else if sess.pending.len() < 32 { sess.pending.push(packet); }
                return;
            }
            if let Err(e) = sess.socket.send_to(dgram.payload, sess.host_target) {
                if self.verbose {
                    eprintln!("[serial-nat] UDP send_to {} failed: {e}", sess.host_target);
                }
            }
        }
    }

    /// Polls all active host UDP sockets for replies and expires idle NAT entries.
    pub fn poll<F>(&mut self, now: Instant, mut emit_ip: F)
    where
        F: FnMut(Ipv4Addr, Ipv4Addr, u8, &[u8]),
    {
        for (src, dst, packet) in self.local_replies.drain(..) {
            emit_ip(src, dst, PROTO_UDP, &packet);
        }
        // A server-side fallback resolves only a validated A question using
        // the host's resolver, not the guest's arbitrary UDP payload/target.
        // Application traffic must still pass through a SOCKS endpoint.
        self.local_dns.retain_mut(|lookup| {
            let real = match lookup.result.try_recv() {
                Ok(ip) => ip,
                Err(std::sync::mpsc::TryRecvError::Empty) if now < lookup.deadline => return true,
                _ => None,
            };
            let ip = if let Some(names) = &self.dns_names {
                names.lock().unwrap().assign(lookup.host.clone(), real)
            } else {
                Some(real.unwrap_or(SYNTHETIC_DNS_A))
            };
            if let Some(response) = ip.and_then(|ip| synthesize_dns_a_if_missing(&lookup.query, ip)) {
                let key = lookup.key;
                let udp = build_udp_packet(key.orig_dst_ip, key.guest_ip, key.orig_dst_port, key.guest_port, &response);
                emit_ip(key.orig_dst_ip, key.guest_ip, PROTO_UDP, &udp);
            }
            false
        });
        let max_udp_payload = self.mtu.saturating_sub(IPV4_MIN_HDR_LEN + UDP_HDR_LEN);
        let mut buf = [0u8; 2048];
        let mut dead_keys = Vec::new();

        for (&key, sess) in &mut self.sessions {
            let relay = if let Some(association) = sess.association.as_mut() {
                match association.poll() {
                    Ok(true) => { let relay = association.relay.unwrap(); for packet in sess.pending.drain(..) { let _ = sess.socket.send_to(&packet, relay); } Some(relay) },
                    Ok(false) => {
                        // Many SOCKS servers do not support UDP. Don't let a
                        // stalled association strand DNS identities.
                        emit_expired_dns(sess, key, now, self.dns_names.as_ref(), &mut self.local_dns, true, &mut emit_ip);
                        continue;
                    }
                    Err(_) => {
                        if let Some(next) = next_association(&mut sess.remaining_proxies) {
                            // If an established association died, replay only
                            // outstanding DNS lookups, not arbitrary datagrams.
                            if association.relay.is_some() && key.orig_dst_port == DNS_PORT {
                                sess.pending = sess.dns_queries.values().take(32)
                                    .map(|(query, _)| crate::socks5::encode_udp(sess.host_target, query)).collect();
                            }
                            sess.association = Some(next);
                            continue;
                        }
                        // Association failure is never a direct UDP fallback.
                        // Answer validated A questions locally so TCP can still
                        // use their hostnames through a SOCKS CONNECT.
                        for (_, (query, _)) in sess.dns_queries.drain() {
                            enqueue_local_dns(&mut self.local_dns, key, query, now);
                        }
                        dead_keys.push(key);
                        continue;
                    },
                }
            } else { None };
            loop {
                match sess.socket.recv_from(&mut buf) {
                    Ok((n, from)) => {
                        if from != SocketAddr::V4(relay.unwrap_or(sess.host_target)) {
                            continue;
                        }
                        let payload = if relay.is_some() { match crate::socks5::decode_udp(&buf[..n]) { Some((target, payload)) if target == sess.host_target => payload, _ => continue } } else { &buf[..n] };
                        let n = payload.len();
                        sess.last_active = now;
                        if n > max_udp_payload {
                            if self.verbose {
                                eprintln!(
                                    "[serial-nat] drop oversized UDP reply ({n} B > max {max_udp_payload} B)"
                                );
                            }
                            continue;
                        }
                        let mut response = payload.to_vec();
                        if key.orig_dst_port == DNS_PORT && response.len() >= 2 {
                            let id = u16::from_be_bytes([response[0], response[1]]);
                            if let Some((query, _)) = sess.dns_queries.remove(&id) {
                                if let Some(names) = &self.dns_names {
                                    // Some proxies offer UDP service but their
                                    // DNS resolver returns no usable A record.
                                    if relay.is_some() && dns_question_host(&query).is_some()
                                        && dns_a_question_end(&response).is_some_and(|end| {
                                            u16::from_be_bytes([response[2], response[3]]) & 0x0200 == 0
                                                && response[2] & 0x80 != 0
                                                && first_answer_a(&response, end).is_none()
                                        })
                                    {
                                        enqueue_local_dns(&mut self.local_dns, key, query, now);
                                        continue;
                                    }
                                    if let Some(synthetic) = synthesize_named_response(
                                        &query,
                                        Some(&response),
                                        &mut names.lock().unwrap(),
                                    ) {
                                        response = synthetic;
                                    }
                                } else if !self.direct_network {
                                    if let Some(synthetic) =
                                        synthesize_dns_a_if_missing(&response, SYNTHETIC_DNS_A)
                                    {
                                        response = synthetic;
                                    }
                                }
                            } else {
                                // Ignore late duplicates after a timeout and unsolicited replies.
                                continue;
                            }
                        }
                        let udp = build_udp_packet(
                            key.orig_dst_ip,
                            key.guest_ip,
                            key.orig_dst_port,
                            key.guest_port,
                            &response,
                        );
                        if self.verbose {
                            eprintln!(
                                "[serial-nat] UDP RX {}:{} -> {}:{} {n} B",
                                key.orig_dst_ip, key.orig_dst_port, key.guest_ip, key.guest_port
                            );
                        }
                        emit_ip(key.orig_dst_ip, key.guest_ip, PROTO_UDP, &udp);
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        if self.verbose {
                            eprintln!("[serial-nat] UDP recv_from error: {e}");
                        }
                        if key.orig_dst_port == DNS_PORT {
                            for (_, (query, _)) in sess.dns_queries.drain() {
                                if let Some(response) = dns_fallback(
                                    &query,
                                    self.dns_names.as_ref(),
                                    self.direct_network,
                                ) {
                                    let udp = build_udp_packet(
                                        key.orig_dst_ip,
                                        key.guest_ip,
                                        key.orig_dst_port,
                                        key.guest_port,
                                        &response,
                                    );
                                    emit_ip(key.orig_dst_ip, key.guest_ip, PROTO_UDP, &udp);
                                }
                            }
                        }
                        dead_keys.push(key);
                        break;
                    }
                }
            }
            if !self.direct_network {
                emit_expired_dns(sess, key, now, self.dns_names.as_ref(), &mut self.local_dns, relay.is_some(), &mut emit_ip);
            }
            if now.duration_since(sess.last_active) >= UDP_IDLE_TIMEOUT {
                dead_keys.push(key);
            }
        }

        for k in dead_keys {
            self.sessions.remove(&k);
        }
    }
}

fn next_association(proxies: &mut VecDeque<SocketAddrV4>) -> Option<crate::socks5::Association> {
    while let Some(proxy) = proxies.pop_front() {
        if let Ok(association) = crate::socks5::Association::new(proxy) { return Some(association); }
    }
    None
}

struct LocalDnsLookup {
    key: UdpKey,
    query: Vec<u8>,
    host: String,
    result: std::sync::mpsc::Receiver<Option<Ipv4Addr>>,
    deadline: Instant,
}

// Limit outstanding blocking system resolver calls across all bridges.
static DNS_WORKERS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn enqueue_local_dns(pending: &mut Vec<LocalDnsLookup>, key: UdpKey, query: Vec<u8>, now: Instant) {
    use std::sync::atomic::Ordering;
    if pending.len() >= 128 || key.orig_dst_port != DNS_PORT || query.get(2).is_none_or(|flags| flags & 0x80 != 0) { return; }
    let Some(host) = dns_question_host(&query) else { return; };
    let (tx, rx) = std::sync::mpsc::channel();
    #[allow(deprecated)] // try_update is newer than serial-nat's MSRV.
    if DNS_WORKERS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| (n < 16).then_some(n + 1)).is_ok() {
        let name = host.clone();
        if std::thread::Builder::new().name("serial-nat-dns".into()).spawn(move || {
            // Use the server resolver only for the decoded hostname, not a
            // direct connection to an address from the guest.
            let ip = (name.as_str(), 0).to_socket_addrs().ok()
                .and_then(|mut addrs| addrs.find_map(|a| match a { SocketAddr::V4(a) => Some(*a.ip()), _ => None }));
            let _ = tx.send(ip);
            DNS_WORKERS.fetch_sub(1, Ordering::AcqRel);
        }).is_err() {
            DNS_WORKERS.fetch_sub(1, Ordering::AcqRel);
        }
    }
    pending.push(LocalDnsLookup { key, query, host, result: rx, deadline: now + DNS_FALLBACK_TIMEOUT });
}

fn emit_expired_dns(
    sess: &mut UdpSession, key: UdpKey, now: Instant,
    names: Option<&Arc<Mutex<DnsNames>>>,
    local_dns: &mut Vec<LocalDnsLookup>,
    proxied: bool,
    emit: &mut impl FnMut(Ipv4Addr, Ipv4Addr, u8, &[u8]),
) {
    if key.orig_dst_port != DNS_PORT { return; }
    let expired: Vec<_> = sess.dns_queries.iter()
        .filter(|(_, (_, sent))| now.saturating_duration_since(*sent) >= DNS_FALLBACK_TIMEOUT)
        .map(|(&id, _)| id).collect();
    for id in expired {
        if proxied {
            if let Some((query, _)) = sess.dns_queries.remove(&id) { enqueue_local_dns(local_dns, key, query, now); }
            continue;
        }
        if let Some(response) = sess.dns_queries.get(&id).and_then(|(query, _)| dns_fallback(query, names, false)) {
            sess.dns_queries.remove(&id);
            let udp = build_udp_packet(key.orig_dst_ip, key.guest_ip, key.orig_dst_port, key.guest_port, &response);
            emit(key.orig_dst_ip, key.guest_ip, PROTO_UDP, &udp);
        }
    }
}

fn dns_name_end(message: &[u8], start: usize) -> Option<usize> {
    let mut pos = start;
    let mut consumed_end = None;
    let mut hops = 0usize;
    loop {
        hops += 1;
        if hops > 128 || pos >= message.len() {
            return None;
        }
        let len = message[pos];
        match len & 0xC0 {
            0xC0 => {
                let next = *message.get(pos + 1)?;
                let pointer = (usize::from(len & 0x3F) << 8) | usize::from(next);
                if pointer >= message.len() {
                    return None;
                }
                if consumed_end.is_none() {
                    consumed_end = Some(pos + 2);
                }
                pos = pointer;
            }
            0x00 => {
                pos += 1;
                if len == 0 {
                    return Some(consumed_end.unwrap_or(pos));
                }
                let label_len = usize::from(len);
                if label_len > 63 || pos + label_len > message.len() {
                    return None;
                }
                pos += label_len;
            }
            _ => return None,
        }
    }
}

fn dns_a_question_end(message: &[u8]) -> Option<usize> {
    if message.len() < 12
        || u16::from_be_bytes([message[4], message[5]]) != 1
        || (u16::from_be_bytes([message[2], message[3]]) & 0x7800) != 0
    {
        return None;
    }
    let name_end = dns_name_end(message, 12)?;
    let q_end = name_end.checked_add(4)?;
    if q_end > message.len()
        || u16::from_be_bytes([message[name_end], message[name_end + 1]]) != 1
        || u16::from_be_bytes([message[name_end + 2], message[name_end + 3]]) != 1
    {
        return None;
    }
    Some(q_end)
}

fn dns_response_has_a(message: &[u8], question_end: usize) -> Option<bool> {
    let answer_count = usize::from(u16::from_be_bytes([message[6], message[7]]));
    let mut pos = question_end;
    for _ in 0..answer_count {
        pos = dns_name_end(message, pos)?;
        if pos.checked_add(10)? > message.len() {
            return None;
        }
        let record_type = u16::from_be_bytes([message[pos], message[pos + 1]]);
        let class = u16::from_be_bytes([message[pos + 2], message[pos + 3]]);
        let rd_len = usize::from(u16::from_be_bytes([message[pos + 8], message[pos + 9]]));
        pos += 10;
        if pos.checked_add(rd_len)? > message.len() {
            return None;
        }
        if record_type == 1 && class == 1 && rd_len == 4 {
            return Some(true);
        }
        pos += rd_len;
    }
    Some(false)
}

// Valid resolver failures still need an internal web identity on intercepted
// profiles: the archival proxy can serve a name even when public DNS fails.
// Reserved/unassigned error codes are not interpreted.
fn synthetic_dns_eligible_rcode(rcode: u16) -> bool {
    matches!(rcode, 0 | 2 | 3) // NOERROR, SERVFAIL, NXDOMAIN
}

/// Turns an A query or eligible error/NODATA A response into a positive A response.
/// Other query types, truncated responses and malformed DNS packets are left untouched.
fn synthesize_dns_a_if_missing(message: &[u8], fallback_ip: Ipv4Addr) -> Option<Vec<u8>> {
    let question_end = dns_a_question_end(message)?;
    let flags = u16::from_be_bytes([message[2], message[3]]);
    if flags & 0x8000 != 0 {
        let rcode = flags & 0x000F;
        if !synthetic_dns_eligible_rcode(rcode) || flags & 0x0200 != 0 {
            return None;
        }
        if rcode == 0 && dns_response_has_a(message, question_end)? {
            return None;
        }
    }

    let mut response = message[..question_end].to_vec();
    let mut response_flags = flags | 0x8080; // QR + recursion available
    response_flags &= !0x022F; // clear truncation and negative/error RCODE
    response[2..4].copy_from_slice(&response_flags.to_be_bytes());
    response[6..8].copy_from_slice(&1u16.to_be_bytes()); // one answer
    response[8..12].fill(0); // no authority/additional records
    response.extend_from_slice(&[
        0xC0, 0x0C, // name pointer to the original question
        0x00, 0x01, // A
        0x00, 0x01, // IN
        0x00, 0x00, 0x00, 0x00, // TTL 0: synthetic mappings expire with the PPP session
        0x00, 0x04, // RDLENGTH
    ]);
    response.extend_from_slice(&fallback_ip.octets());
    Some(response)
}

// Build a unique address per DNS question so non-SNI clients remain
// distinguishable even when several hostnames share one CDN address.
fn dns_question_host(query: &[u8]) -> Option<String> {
    dns_a_question_end(query)?;
    let mut p = 12;
    let mut labels = Vec::new();
    loop {
        let n = *query.get(p)? as usize;
        p += 1;
        if n == 0 {
            break;
        }
        if n > 63 || p + n > query.len() {
            return None;
        }
        let label = std::str::from_utf8(&query[p..p + n]).ok()?;
        if !label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return None;
        }
        labels.push(label.to_ascii_lowercase());
        p += n;
    }
    let host = labels.join(".");
    if host.is_empty() || host.len() > 253 {
        None
    } else {
        Some(host)
    }
}

fn first_answer_a(message: &[u8], question_end: usize) -> Option<Ipv4Addr> {
    let mut p = question_end;
    for _ in 0..u16::from_be_bytes([message[6], message[7]]) {
        p = dns_name_end(message, p)?;
        if p + 10 > message.len() {
            return None;
        }
        let kind = u16::from_be_bytes([message[p], message[p + 1]]);
        let class = u16::from_be_bytes([message[p + 2], message[p + 3]]);
        let len = u16::from_be_bytes([message[p + 8], message[p + 9]]) as usize;
        p += 10;
        if p.checked_add(len)? > message.len() {
            return None;
        }
        if kind == 1 && class == 1 && len == 4 {
            return Some(Ipv4Addr::new(
                message[p],
                message[p + 1],
                message[p + 2],
                message[p + 3],
            ));
        }
        p += len;
    }
    None
}

fn synthesize_named_response(
    query: &[u8],
    response: Option<&[u8]>,
    names: &mut DnsNames,
) -> Option<Vec<u8>> {
    let host = dns_question_host(query)?;
    let qend = dns_a_question_end(query)?;
    if query[2] & 0x80 != 0 {
        return None;
    }
    let real = if let Some(response) = response {
        let rend = dns_a_question_end(response)?;
        let flags = u16::from_be_bytes([response[2], response[3]]);
        if flags & 0x8000 == 0
            || flags & 0x0200 != 0
            || !synthetic_dns_eligible_rcode(flags & 15)
            || response[..2] != query[..2]
            || !response[12..rend].eq_ignore_ascii_case(&query[12..qend])
        {
            return None;
        }
        if flags & 15 == 0 { first_answer_a(response, rend) } else { None }
    } else {
        None
    };
    let ip = names.assign(host, real)?;
    synthesize_dns_a_if_missing(query, ip)
}

fn dns_fallback(
    query: &[u8],
    names: Option<&Arc<Mutex<DnsNames>>>,
    direct: bool,
) -> Option<Vec<u8>> {
    if let Some(names) = names {
        synthesize_named_response(query, None, &mut names.lock().unwrap())
    } else if direct {
        None
    } else {
        synthesize_dns_a_if_missing(query, SYNTHETIC_DNS_A)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(name: &str, id: u16) -> Vec<u8> {
        let mut q = vec![(id >> 8) as u8, id as u8, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        for label in name.split('.') {
            q.push(label.len() as u8);
            q.extend_from_slice(label.as_bytes());
        }
        q.extend_from_slice(&[0, 0, 1, 0, 1]);
        q
    }

    #[test]
    fn transparent_dns_separates_shared_addresses_and_preserves_original() {
        let mut names = DnsNames::default();
        let q1 = query("one.example", 1);
        let q2 = query("two.example", 2);
        let real = Ipv4Addr::new(203, 0, 113, 4);
        let a1 = synthesize_dns_a_if_missing(&q1, real).unwrap();
        let a2 = synthesize_dns_a_if_missing(&q2, real).unwrap();
        let v1 = synthesize_named_response(&q1, Some(&a1), &mut names).unwrap();
        let v2 = synthesize_named_response(&q2, Some(&a2), &mut names).unwrap();
        let ip = |v: &[u8]| {
            Ipv4Addr::new(
                v[v.len() - 4],
                v[v.len() - 3],
                v[v.len() - 2],
                v[v.len() - 1],
            )
        };
        assert_ne!(ip(&v1), ip(&v2));
        assert_eq!(
            names.lookup(ip(&v1)),
            Some(&("one.example".to_string(), Some(real)))
        );
        assert_eq!(
            names.lookup(ip(&v2)),
            Some(&("two.example".to_string(), Some(real)))
        );
        assert_eq!(
            ip(&synthesize_named_response(&q1, None, &mut names).unwrap()),
            ip(&v1)
        );
        let mut wrong = a1.clone();
        wrong[1] = 9;
        assert!(synthesize_named_response(&q1, Some(&wrong), &mut names).is_none());
        wrong = a1.clone();
        wrong[2] |= 2; // truncated replies must be passed on
        assert!(synthesize_named_response(&q1, Some(&wrong), &mut names).is_none());
        assert!(dns_fallback(&q1, None, true).is_none());
    }

    #[test]
    fn synthetic_a_answers_have_zero_ttl_including_upstream_and_fallback() {
        let q = query("cache-test.example", 123);
        let mut upstream = synthesize_dns_a_if_missing(&q, Ipv4Addr::new(203, 0, 113, 5)).unwrap();
        let ttl_offset = q.len() + 6;
        upstream[ttl_offset..ttl_offset + 4].copy_from_slice(&3600u32.to_be_bytes());
        let mut names = DnsNames::default();
        let positive = synthesize_named_response(&q, Some(&upstream), &mut names).unwrap();
        let fallback = synthesize_named_response(&q, None, &mut names).unwrap();
        let mut negative = q.clone();
        negative[2] = 0x81;
        negative[3] = 0x83;
        let nx = synthesize_named_response(&q, Some(&negative), &mut names).unwrap();
        let fallback_without_mapping = dns_fallback(&q, None, false).unwrap();
        for answer in [&positive, &fallback, &nx, &fallback_without_mapping] {
            assert_eq!(&answer[ttl_offset..ttl_offset + 4], &[0, 0, 0, 0]);
        }
        assert_eq!(&upstream[ttl_offset..ttl_offset + 4], &3600u32.to_be_bytes());
        assert!(dns_fallback(&q, None, true).is_none());
    }

    #[test]
    fn dns_negative_and_nodata_answers_get_synthetic_ipv4() {
        let query = [
            0x12, 0x34, 0x01, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0, 0x04, b't', b'e', b's', b't',
            0x07, b'e', b'x', b'a', b'm', b'p', b'l', b'e', 0x00, 0x00, 0x01, 0x00, 0x01,
        ];
        let fallback = Ipv4Addr::new(198, 18, 0, 1);

        let mut nxdomain = query.to_vec();
        nxdomain[2] = 0x81;
        nxdomain[3] = 0x83;
        let answer = synthesize_dns_a_if_missing(&nxdomain, fallback).unwrap();
        assert_eq!(&answer[..2], &[0x12, 0x34]);
        assert_eq!(u16::from_be_bytes([answer[2], answer[3]]) & 0x000F, 0);
        assert_eq!(u16::from_be_bytes([answer[6], answer[7]]), 1);
        assert_eq!(&answer[answer.len() - 4..], &fallback.octets());

        let mut nodata = query.to_vec();
        nodata[2] = 0x81;
        nodata[3] = 0x80;
        assert!(synthesize_dns_a_if_missing(&nodata, fallback).is_some());

        let mut existing_a = nodata;
        existing_a[7] = 1;
        existing_a.extend_from_slice(&[
            0xC0, 0x0C, 0x00, 0x01, 0x00, 0x01, 0, 0, 0, 60, 0, 4, 93, 184, 216, 34,
        ]);
        assert!(synthesize_dns_a_if_missing(&existing_a, fallback).is_none());

        let mut aaaa_query = query;
        let end = aaaa_query.len();
        aaaa_query[end - 4] = 0;
        aaaa_query[end - 3] = 28;
        assert!(synthesize_dns_a_if_missing(&aaaa_query, fallback).is_none());
    }

    #[test]
    fn dns_server_failure_uses_identity_but_preserves_direct_dns() {
        let q = query("kazaa.com", 0x1234);
        let mut servfail = q.clone();
        servfail[2] = 0x81;
        servfail[3] = 0x82;
        let mut names = DnsNames::default();
        let answer = synthesize_named_response(&q, Some(&servfail), &mut names).unwrap();
        assert_eq!(&answer[2..4], &[0x81, 0x80]);
        assert_eq!(&answer[6..12], &[0, 1, 0, 0, 0, 0]);
        let ip = Ipv4Addr::from(<[u8; 4]>::try_from(&answer[answer.len() - 4..]).unwrap());
        assert_eq!(names.lookup(ip), Some(&("kazaa.com".to_string(), None)));
        assert!(synthesize_dns_a_if_missing(&servfail, SYNTHETIC_DNS_A).is_some());
        assert!(dns_fallback(&q, None, true).is_none());

        let mut refused = servfail.clone();
        refused[3] = 0x85;
        assert!(synthesize_named_response(&q, Some(&refused), &mut names).is_none());
        let mut truncated = servfail.clone();
        truncated[2] |= 2;
        assert!(synthesize_named_response(&q, Some(&truncated), &mut names).is_none());
        let mut aaaa = q.clone();
        let end = aaaa.len();
        aaaa[end - 3] = 28;
        let mut aaaa_reply = aaaa.clone();
        aaaa_reply[2] = 0x81;
        aaaa_reply[3] = 0x82;
        assert!(synthesize_named_response(&aaaa, Some(&aaaa_reply), &mut names).is_none());
        let mut wrong_question = servfail.clone();
        wrong_question[13] = b'x';
        assert!(synthesize_named_response(&q, Some(&wrong_question), &mut names).is_none());
        let mut case_changed = servfail.clone();
        case_changed[13] = b'K';
        assert!(synthesize_named_response(&q, Some(&case_changed), &mut names).is_some());
    }

    #[test]
    fn udp_dns_responses_are_intercepted_only_for_expected_profiles_and_types() {
        let dns = UdpSocket::bind("127.0.0.1:0").unwrap();
        dns.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let target = match dns.local_addr().unwrap() { SocketAddr::V4(x) => x, _ => unreachable!() };
        let guest = Ipv4Addr::new(10, 3, 3, 7);
        let gateway = Ipv4Addr::new(10, 3, 3, 1);
        for (direct, qtype, rcode) in [(false, 1u8, 2u8), (true, 1, 2), (false, 28, 2), (false, 1, 3), (false, 1, 0)] {
            let names = Arc::new(Mutex::new(DnsNames::default()));
            let mut proxy = UdpProxy::new(gateway, target, 1500, direct, false);
            if !direct { proxy.set_dns_names(names.clone()); }
            let mut q = query("kazaa.com", 0x1234);
            let len = q.len();
            q[len-3] = qtype;
            let mut response = q.clone();
            response[2] = 0x81;
            response[3] = 0x80 | rcode;
            // Realistic negative response with an authority SOA and EDNS OPT.
            response[9] = 1;
            response[11] = 1;
            response.extend_from_slice(&[0xc0, 0x0c, 0, 6, 0, 1, 0, 0, 0, 60, 0, 22,
                0, 0, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0, 4, 0, 0, 0, 5]);
            response.extend_from_slice(&[0, 0, 41, 4, 208, 0, 0, 0, 0, 0, 0]);
            let datagram = build_udp_packet(guest, gateway, 50001, 53, &q);
            proxy.handle_guest_udp(guest, gateway, &datagram, Instant::now());
            let mut buffer = [0u8; 2048];
            let (n, from) = dns.recv_from(&mut buffer).unwrap();
            assert_eq!(&buffer[..n], &q);
            dns.send_to(&response, from).unwrap();
            let deadline = Instant::now() + Duration::from_secs(2);
            let mut received = None;
            while received.is_none() && Instant::now() < deadline {
                proxy.poll(Instant::now(), |src, dst, _, bytes| {
                    received = Some(UdpDatagram::parse(src, dst, bytes).unwrap().payload.to_vec());
                });
                if received.is_none() { std::thread::sleep(Duration::from_millis(1)); }
            }
            let received = received.expect("DNS response");
            if direct || qtype != 1 {
                assert_eq!(received, response);
            } else {
                assert_eq!(&received[2..4], &[0x81, 0x80]);
                assert_eq!(&received[6..12], &[0, 1, 0, 0, 0, 0]);
                let ip = Ipv4Addr::from(<[u8; 4]>::try_from(&received[received.len()-4..]).unwrap());
                assert_eq!(names.lock().unwrap().lookup(ip), Some(&("kazaa.com".to_string(), None)));
            }
        }
    }

    #[test]
    fn restricted_udp_socks_roundtrip() {
        use std::io::{Read,Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let selected = match listener.local_addr().unwrap() { SocketAddr::V4(x) => x, _ => unreachable!() };
        let relay = UdpSocket::bind("127.0.0.1:0").unwrap();
        relay.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let port = relay.local_addr().unwrap().port().to_be_bytes();
        let destination = Ipv4Addr::new(192,0,2,42);
        let server = std::thread::spawn(move || {
            let (mut control,_) = listener.accept().unwrap();
            control.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let mut greeting = [0u8;3];
            control.read_exact(&mut greeting).unwrap();
            assert_eq!(greeting,[5,1,0]);
            control.write_all(&[5,0]).unwrap();
            let mut request = [0u8;10];
            control.read_exact(&mut request).unwrap();
            assert_eq!(&request[..4], &[5,3,0,1]);
            control.write_all(&[5,0,0,1,127,0,0,1,port[0],port[1]]).unwrap();
            let mut buf = [0u8;2048];
            let (n,from) = relay.recv_from(&mut buf).unwrap();
            let (target,payload) = crate::socks5::decode_udp(&buf[..n]).unwrap();
            assert_eq!(target,SocketAddrV4::new(destination,12345));
            assert_eq!(payload,b"retro-test");
            relay.send_to(&crate::socks5::encode_udp(target,b"retro-reply"),from).unwrap();
            std::thread::sleep(Duration::from_millis(300));
        });
        let guest = Ipv4Addr::new(10,3,3,7);
        let gateway = Ipv4Addr::new(10,3,3,1);
        let unavailable = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let dead = match unavailable.local_addr().unwrap() { SocketAddr::V4(x) => x, _ => unreachable!() };
        drop(unavailable);
        let mut proxy = UdpProxy::new(gateway,selected,1500,false,false);
        proxy.set_egress_policy(crate::egress::EgressPolicy::Socks5(vec![dead, selected]));
        let packet = build_udp_packet(guest,destination,50001,12345,b"retro-test");
        proxy.handle_guest_udp(guest,destination,&packet,Instant::now());
        let deadline = Instant::now()+Duration::from_secs(4);
        let mut received = None;
        while received.is_none() && Instant::now()<deadline {
            proxy.poll(Instant::now(),|src,dst,_,bytes| { received=Some(UdpDatagram::parse(src,dst,bytes).unwrap().payload.to_vec()); });
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(received.as_deref(),Some(b"retro-reply".as_slice()));
        server.join().unwrap();
    }

    #[test]
    fn restricted_udp_uses_server_resolver_for_a_when_associate_fails() {
        let dns = UdpSocket::bind("127.0.0.1:0").unwrap();
        dns.set_nonblocking(true).unwrap();
        let target = match dns.local_addr().unwrap() { SocketAddr::V4(x) => x, _ => unreachable!() };
        let unavailable = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let dead = match unavailable.local_addr().unwrap() { SocketAddr::V4(x) => x, _ => unreachable!() };
        drop(unavailable);
        let guest = Ipv4Addr::new(10,3,3,7);
        let gateway = Ipv4Addr::new(10,3,3,1);
        let names = Arc::new(Mutex::new(DnsNames::default()));
        let mut proxy = UdpProxy::new(gateway,target,1500,false,false);
        proxy.set_dns_names(names.clone());
        proxy.set_egress_policy(crate::egress::EgressPolicy::Socks5(vec![dead]));
        let packet = build_udp_packet(guest,gateway,50001,53,&query("localhost",123));
        proxy.handle_guest_udp(guest,gateway,&packet,Instant::now());
        let mut received = None;
        let deadline = Instant::now()+Duration::from_secs(5);
        while received.is_none() && Instant::now()<deadline {
            proxy.poll(Instant::now(),|src,dst,_,bytes| received=Some(UdpDatagram::parse(src,dst,bytes).unwrap().payload.to_vec()));
            std::thread::sleep(Duration::from_millis(2));
        }
        let response = received.expect("server DNS fallback");
        let ip = Ipv4Addr::from(<[u8; 4]>::try_from(&response[response.len()-4..]).unwrap());
        assert_eq!(names.lock().unwrap().lookup(ip), Some(&("localhost".to_string(), Some(Ipv4Addr::LOCALHOST))));
        assert_eq!(dns.recv_from(&mut [0u8;2048]).unwrap_err().kind(),std::io::ErrorKind::WouldBlock);
    }

    #[test]
    fn restricted_udp_never_falls_back_to_direct_dns() {
        let dns = UdpSocket::bind("127.0.0.1:0").unwrap();
        dns.set_nonblocking(true).unwrap();
        let target = match dns.local_addr().unwrap() { SocketAddr::V4(x) => x, _ => unreachable!() };
        let unavailable = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let dead = match unavailable.local_addr().unwrap() { SocketAddr::V4(x) => x, _ => unreachable!() };
        drop(unavailable);
        let guest = Ipv4Addr::new(10,3,3,7);
        let gateway = Ipv4Addr::new(10,3,3,1);
        for policy in [crate::egress::EgressPolicy::RetroOnly, crate::egress::EgressPolicy::Socks5(vec![]), crate::egress::EgressPolicy::Socks5(vec![dead])] {
            let mut proxy = UdpProxy::new(gateway,target,1500,false,false);
            proxy.set_egress_policy(policy);
            let packet = build_udp_packet(guest,gateway,50001,53,&query("isolation.invalid",123));
            proxy.handle_guest_udp(guest,gateway,&packet,Instant::now());
            for _ in 0..50 {
                proxy.poll(Instant::now(), |_,_,_,_| {});
                std::thread::sleep(Duration::from_millis(2));
            }
            let mut buf = [0u8;2048];
            assert_eq!(dns.recv_from(&mut buf).unwrap_err().kind(),std::io::ErrorKind::WouldBlock);
        }
    }

    #[test]
    fn udp_checksum_round_trip_and_zero_handling() {
        let src = Ipv4Addr::new(10, 3, 3, 7);
        let dst = Ipv4Addr::new(10, 3, 3, 1);
        let payload = b"hello DNS";
        let raw = build_udp_packet(src, dst, 54321, 53, payload);
        assert_eq!(transport_checksum(src, dst, PROTO_UDP, &raw), 0);

        let parsed = UdpDatagram::parse(src, dst, &raw).unwrap();
        assert_eq!(parsed.src_port, 54321);
        assert_eq!(parsed.dst_port, 53);
        assert_eq!(parsed.payload, payload);

        // Zero checksum in IPv4 UDP is allowed per RFC 768.
        let mut no_cksum = raw.clone();
        no_cksum[6] = 0;
        no_cksum[7] = 0;
        assert_eq!(UdpDatagram::parse(src, dst, &no_cksum).unwrap(), parsed);

        // Non-zero corrupt checksum must be rejected.
        let mut bad = raw;
        bad[8] ^= 0x01;
        assert!(UdpDatagram::parse(src, dst, &bad).is_none());
    }

    #[test]
    fn direct_network_does_not_redirect_gateway_udp_to_host() {
        let guest_ip = Ipv4Addr::new(10, 3, 3, 7);
        let gateway_ip = Ipv4Addr::new(10, 3, 3, 1);
        let mut proxy = UdpProxy::new(
            gateway_ip,
            SocketAddrV4::new(Ipv4Addr::new(8, 8, 8, 8), 53),
            1024,
            true,
            false,
        );
        let raw = build_udp_packet(guest_ip, gateway_ip, 40000, 8080, b"GET /");
        proxy.handle_guest_udp(guest_ip, gateway_ip, &raw, Instant::now());

        let sess = proxy.sessions.values().next().expect("UDP session created");
        assert_eq!(sess.host_target, SocketAddrV4::new(gateway_ip, 8080));
    }

    #[test]
    fn udp_dns_proxy_remaps_gateway_port_53() {
        let mock_dns = UdpSocket::bind("127.0.0.1:0").unwrap();
        mock_dns.set_nonblocking(true).unwrap();
        let dns_addr = match mock_dns.local_addr().unwrap() {
            SocketAddr::V4(v4) => v4,
            SocketAddr::V6(_) => unreachable!(),
        };

        let guest_ip = Ipv4Addr::new(10, 3, 3, 7);
        let gw_ip = Ipv4Addr::new(10, 3, 3, 1);
        let mut proxy = UdpProxy::new(gw_ip, dns_addr, 1024, false, false);

        let query = b"\x12\x34\x01\x00query-example";
        let raw_udp = build_udp_packet(guest_ip, gw_ip, 40001, 53, query);
        let now = Instant::now();
        proxy.handle_guest_udp(guest_ip, gw_ip, &raw_udp, now);
        assert_eq!(proxy.active_sessions(), 1);

        // Mock DNS server receives query and sends reply.
        let mut rx = [0u8; 256];
        let mut client = None;
        for _ in 0..100 {
            if let Ok((n, from)) = mock_dns.recv_from(&mut rx) {
                assert_eq!(&rx[..n], query);
                client = Some(from);
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let client = client.expect("mock DNS did not receive query");
        let answer = b"\x12\x34\x81\x80answer-1.2.3.4";
        mock_dns.send_to(answer, client).unwrap();

        let mut replies = Vec::new();
        for _ in 0..100 {
            proxy.poll(Instant::now(), |s, d, proto, payload| {
                replies.push((s, d, proto, payload.to_vec()));
            });
            if !replies.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(replies.len(), 1);
        let (s, d, proto, udp_bytes) = &replies[0];
        assert_eq!(*s, gw_ip);
        assert_eq!(*d, guest_ip);
        assert_eq!(*proto, PROTO_UDP);
        let parsed = UdpDatagram::parse(*s, *d, udp_bytes).unwrap();
        assert_eq!(parsed.src_port, 53);
        assert_eq!(parsed.dst_port, 40001);
        assert_eq!(parsed.payload, answer);
    }
}
