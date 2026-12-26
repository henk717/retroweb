//! The RTP media endpoint used by one SIP call.
//!
//! Each call gets its own UDP socket so that the port advertised in the SDP
//! is the port the media actually arrives on. Dial-up modem audio is 8 kHz
//! G.711 in 20 ms frames, which is 160 samples per packet.

use std::collections::BTreeSet;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::rtp::{build_g711, RtpPacket};

/// Configuration for an RTP endpoint.
#[derive(Debug, Clone)]
pub struct RtpEndpointConfig {
    /// Lowest port to try when allocating a media socket.
    pub port_range_start: u16,
    /// Highest port to try when allocating a media socket.
    pub port_range_end: u16,
    /// Address advertised to the peer.
    pub advertise_address: SocketAddrV4,
    /// Read timeout applied to `recv`.
    pub read_timeout: Duration,
}

impl Default for RtpEndpointConfig {
    fn default() -> Self {
        RtpEndpointConfig {
            port_range_start: 40000,
            port_range_end: 40999,
            advertise_address: SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0),
            read_timeout: Duration::from_millis(20),
        }
    }
}

/// RTP ports this process has handed out.
///
/// Two call legs inside one process must never end up on the same UDP port.
/// On Linux the second bind simply fails with `EADDRINUSE` and the scan moves
/// on, but Windows lets a wildcard bind and a specific-address bind coexist on
/// one port - and a loopback SIP dial resolves exactly that pair: the answering
/// leg binds 127.0.0.1:10000 while the dialling leg binds 0.0.0.0:10000. Every
/// packet is then delivered to the more specific socket, so the answerer
/// receives its own audio, the caller receives nothing, and the modem never
/// trains. The registry makes the port exclusive per process on every platform.
fn claimed_ports() -> &'static Mutex<BTreeSet<u16>> {
    static PORTS: OnceLock<Mutex<BTreeSet<u16>>> = OnceLock::new();
    PORTS.get_or_init(|| Mutex::new(BTreeSet::new()))
}

/// Reserve `port` for this process, or `false` if another leg already holds it.
fn claim_port(port: u16) -> bool {
    let mut ports = claimed_ports().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    ports.insert(port)
}

fn release_port(port: u16) {
    let mut ports = claimed_ports().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    ports.remove(&port);
}

/// The local IPv4 address a packet to `peer` would leave from, by connecting a
/// throwaway socket. No datagram is sent: UDP connect only selects the route.
/// This works on every platform, unlike `getifaddrs`, and it is what makes the
/// Windows media path resolve the same address class as the server side.
fn probe_local_address_for(peer: Ipv4Addr) -> Option<Ipv4Addr> {
    let probe = UdpSocket::bind(SocketAddr::from(([0, 0, 0, 0], 0))).ok()?;
    // Port 9 (discard) needs nothing listening; only the route matters.
    probe.connect(SocketAddrV4::new(peer, 9)).ok()?;
    match probe.local_addr().ok()? {
        SocketAddr::V4(local) if !local.ip().is_unspecified() => Some(*local.ip()),
        _ => None,
    }
}

#[derive(Debug)]
struct ArrivalStream {
    source: SocketAddr,
    ssrc: u32,
    payload_type: u8,
    first: Instant,
    last: Instant,
    sequence: u16,
    timestamp: u32,
    previous_len: usize,
    packets: u64,
    samples: u64,
    consecutive: u64,
    backwards: u64,
    duplicates: u64,
    forward_gaps: u64,
    timestamp_breaks: u64,
    markers: u64,
    near_arrivals: u64,
    peak_gap_us: u64,
    sdp_matches: u64,
    own_ssrc: u64,
}

#[derive(Debug, Default)]
struct ArrivalStats {
    streams: Vec<ArrivalStream>,
    previous_stream: Option<usize>,
    switches: u64,
    untracked: u64,
    sent: u64,
    malformed: u64,
}

impl ArrivalStats {
    fn observe(&mut self, source: SocketAddr, packet: &RtpPacket, remote: Option<SocketAddrV4>, own: u32) {
        let now = Instant::now();
        let index = match self.streams.iter().position(|s| s.source == source && s.ssrc == packet.ssrc && s.payload_type == packet.payload_type) {
            Some(i) => i,
            None => {
                if self.streams.len() >= 16 { self.untracked += 1; return; }
                self.streams.push(ArrivalStream { source, ssrc: packet.ssrc, payload_type: packet.payload_type, first: now, last: now, sequence: packet.sequence, timestamp: packet.timestamp, previous_len: 0, packets: 0, samples: 0, consecutive: 0, backwards: 0, duplicates: 0, forward_gaps: 0, timestamp_breaks: 0, markers: 0, near_arrivals: 0, peak_gap_us: 0, sdp_matches: 0, own_ssrc: 0 });
                self.streams.len() - 1
            }
        };
        if self.previous_stream.is_some_and(|i| i != index) { self.switches += 1; }
        self.previous_stream = Some(index);
        let s = &mut self.streams[index];
        if s.packets > 0 {
            let delta = packet.sequence.wrapping_sub(s.sequence);
            match delta {
                0 => s.duplicates += 1,
                1 => { s.consecutive += 1; if packet.timestamp != s.timestamp.wrapping_add(s.previous_len as u32) { s.timestamp_breaks += 1; } },
                2..=32767 => s.forward_gaps += 1,
                _ => s.backwards += 1,
            }
            let gap = now.duration_since(s.last).as_micros() as u64;
            s.peak_gap_us = s.peak_gap_us.max(gap);
            if gap < 2000 { s.near_arrivals += 1; }
        }
        s.packets += 1;
        s.samples += packet.payload.len() as u64;
        s.markers += packet.marker as u64;
        s.sdp_matches += (remote.map(SocketAddr::V4) == Some(source)) as u64;
        s.own_ssrc += (packet.ssrc == own) as u64;
        s.sequence = packet.sequence;
        s.timestamp = packet.timestamp;
        s.previous_len = packet.payload.len();
        s.last = now;
    }
    fn report(&self, leg: &str, stage: &str) {
        for (i, s) in self.streams.iter().enumerate() {
            let source_group = self.streams.iter().position(|other| other.source == s.source).unwrap_or(i);
            tracing::info!(arrival_leg=leg, arrival_stage=stage, arrival_stream=i, arrival_source_group=source_group, arrival_payload_type=s.payload_type, arrival_packets=s.packets, arrival_samples=s.samples, arrival_span_ms=s.last.duration_since(s.first).as_millis() as u64, arrival_consecutive=s.consecutive, arrival_backwards=s.backwards, arrival_duplicates=s.duplicates, arrival_forward_gaps=s.forward_gaps, arrival_timestamp_breaks=s.timestamp_breaks, arrival_markers=s.markers, arrival_near=s.near_arrivals, arrival_peak_gap_us=s.peak_gap_us, arrival_sdp_matches=s.sdp_matches, arrival_own_ssrc=s.own_ssrc, arrival_switches=self.switches, arrival_sent=self.sent, arrival_untracked=self.untracked, arrival_malformed=self.malformed, "anonymous RTP arrival summary");
        }
    }
}

/// A bound RTP socket for one call.
#[derive(Debug)]
pub struct RtpEndpoint {
    socket: UdpSocket,
    arrival: ArrivalStats,
    receive_source: Option<SocketAddr>,
    nat_peer: Option<Ipv4Addr>,
    nat_destination: Option<SocketAddrV4>,
    nat_candidate: Option<(SocketAddrV4, u32, u16, u8)>,
    source_last_seen: Option<Instant>,
    source_wait_started: Option<Instant>,
    source_rejected: u64,
    source_changed: bool,
    receive_payload: Option<u8>,
    /// The address the peer should send media to.
    pub local_address: SocketAddrV4,
    /// The address the peer advertised in its SDP.
    pub remote_address: Option<SocketAddrV4>,
    sequence: u16,
    timestamp: u32,
    ssrc: u32,
    read_timeout: Duration,
    /// The registry slot held for this socket, if the port was claimed.
    claimed_port: Option<u16>,
}

impl Drop for RtpEndpoint {
    /// Hand the reserved RTP port back so a later call can use it again.
    fn drop(&mut self) {
        if let Some(port) = self.claimed_port {
            release_port(port);
        }
    }
}

impl RtpEndpoint {
    pub fn report_arrivals(&self, leg: &str, stage: &str) {
        self.arrival.report(leg, stage);
        tracing::info!(arrival_leg=leg, arrival_stage=stage, arrival_source_rejected=self.source_rejected, "anonymous RTP arrival summary");
    }

    /// Bind a media socket, preferring the configured port range.
    pub fn bind(config: &RtpEndpointConfig) -> io::Result<RtpEndpoint> {
        // Bind the media socket to the address that will be advertised
        // whenever that address is really local: the packets must leave
        // from the address the far end was told about, and on a multi-homed
        // host (a VPN, a second network card) the routing table would
        // otherwise pick a different source and the call would be silent.
        let bind_ip = if config.advertise_address.ip().is_unspecified() {
            Ipv4Addr::UNSPECIFIED
        } else {
            *config.advertise_address.ip()
        };
        let (socket, claimed) =
            match bind_in_range(bind_ip, config.port_range_start, config.port_range_end) {
                Ok(bound) => bound,
                Err(_) if !bind_ip.is_unspecified() => {
                    // The advertised address can be a NAT-facing one that is
                    // not configured on any interface; use all of them.
                    bind_in_range(
                        Ipv4Addr::UNSPECIFIED,
                        config.port_range_start,
                        config.port_range_end,
                    )?
                }
                Err(err) => return Err(err),
            };
        let local = socket.local_addr()?;
        let local_address = match local {
            SocketAddr::V4(v4) => v4,
            SocketAddr::V6(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "RTP sockets must be IPv4",
                ))
            }
        };
        let advertise = if config.advertise_address.ip().is_unspecified() {
            SocketAddrV4::new(*local_address.ip(), local_address.port())
        } else {
            SocketAddrV4::new(
                *config.advertise_address.ip(),
                local_address.port(),
            )
        };
        let ssrc = generate_ssrc();
        // An unspecified advertised address is repaired by the caller or the
        // server, which is where the peer address is known: guessing from here
        // would pick 127.0.0.1 and break calls to a real provider.
        tracing::info!(
            bound = %local_address,
            advertising = %advertise,
            "the media socket is ready"
        );
        Ok(RtpEndpoint {
            socket,
            arrival: ArrivalStats::default(),
            receive_source: None,
            nat_peer: None,
            nat_destination: None,
            nat_candidate: None,
            source_last_seen: None,
            source_wait_started: None,
            source_rejected: 0,
            source_changed: false,
            receive_payload: None,
            claimed_port: claimed,
            local_address: advertise,
            remote_address: None,
            sequence: 0,
            timestamp: 0,
            ssrc,
            read_timeout: config.read_timeout,
        })
    }

    /// The port this endpoint listens on.
    pub fn port(&self) -> u16 {
        self.local_address.port()
    }

    /// The address this endpoint advertises in SDP.
    pub fn advertised(&self) -> SocketAddrV4 {
        self.local_address
    }

    /// Set the remote media address learned from the peer's SDP.
    pub fn set_remote(&mut self, address: SocketAddrV4) {
        self.remote_address = Some(address);
        self.nat_destination = None;
        self.nat_candidate = None;
        self.receive_source = None;
        self.source_last_seen = None;
        self.source_wait_started = None;
    }

    /// Repeated SDP (e.g. 183 followed by 200) must not reset a working
    /// symmetric RTP latch just as the destination starts its answer tone.
    pub fn update_remote(&mut self, address: SocketAddrV4) {
        if self.remote_address != Some(address) { self.set_remote(address); }
    }

    /// Enable controlled symmetric RTP for a known signalling peer.
    pub fn enable_nat_traversal(&mut self, peer: Ipv4Addr) {
        self.nat_peer = Some(peer);
        self.nat_destination = None;
        self.nat_candidate = None;
    }

    /// Keep SDP intact and latch only a coherent, eligible RTP stream.
    fn observe_nat_source(&mut self, addr: SocketAddr, packet: &RtpPacket) {
        let (Some(peer), Some(remote), SocketAddr::V4(source)) =
            (self.nat_peer, self.remote_address, addr) else { return; };
        if self.nat_destination.is_some() || packet.ssrc == self.ssrc ||
            self.receive_payload != Some(packet.payload_type) ||
            (*source.ip() != peer && source.ip() != remote.ip()) {
            return;
        }
        let count = match self.nat_candidate {
            Some((previous, ssrc, seq, count)) if previous == source &&
                ssrc == packet.ssrc && seq.wrapping_add(1) == packet.sequence => count + 1,
            _ => 1,
        };
        self.nat_candidate = Some((source, packet.ssrc, packet.sequence, count));
        if count >= 3 {
            self.nat_destination = Some(source);
            self.nat_candidate = None;
            if source != remote {
                tracing::info!("NAT traversal latched the validated RTP source");
            }
        }
    }

    /// Send one G.711 frame to the peer.
    pub fn send_samples(&mut self, payload_type: u8, samples: &[u8], marker: bool) -> io::Result<()> {
        let Some(remote) = self.nat_destination.or(self.remote_address) else {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "no RTP peer address",
            ));
        };
        let packet = build_g711(
            payload_type,
            self.sequence,
            self.timestamp,
            self.ssrc,
            marker,
            samples,
        );
        self.sequence = self.sequence.wrapping_add(1);
        self.timestamp = self.timestamp.wrapping_add(samples.len() as u32);
        let result = self.socket.send_to(&packet, SocketAddr::V4(remote));
        if result.is_ok() { self.arrival.sent += 1; }
        result.map(|_| ())
    }

    pub fn set_receive_payload(&mut self, pt: u8) { self.receive_payload = Some(pt); }

    pub fn take_source_change(&mut self) -> bool { std::mem::take(&mut self.source_changed) }

    /// Select a coherent transport source without mixing competing senders.
    fn accept_source(&mut self, addr: SocketAddr, now: Instant) -> bool {
        let preferred = self.remote_address.filter(|addr| !addr.ip().is_unspecified()).map(SocketAddr::V4);
        let started = *self.source_wait_started.get_or_insert(now);
        let accept = match self.receive_source {
            Some(active) if active == addr => true,
            Some(_) => self.source_last_seen.is_some_and(|last|
                now.duration_since(last) >= Duration::from_millis(500)),
            None => preferred.is_none() || preferred == Some(addr) ||
                now.duration_since(started) >= Duration::from_millis(200),
        };
        if accept {
            if self.receive_source.is_some_and(|old| old != addr) { self.source_changed = true; }
            self.receive_source = Some(addr);
            self.source_last_seen = Some(now);
        } else {
            self.source_rejected += 1;
        }
        accept
    }

    /// Receive one RTP packet, skipping unrelated media without ending the drain.
    pub fn recv(&mut self) -> io::Result<Option<RtpPacket>> {
        self.recv_validated(None)
    }

    /// The original datagram, after the same RTP/source validation as recv().
    pub fn recv_raw(&mut self) -> io::Result<Option<Vec<u8>>> {
        let mut raw = Vec::new();
        Ok(self.recv_validated(Some(&mut raw))?.map(|_| raw))
    }

    fn recv_validated(&mut self, raw: Option<&mut Vec<u8>>) -> io::Result<Option<RtpPacket>> {
        let mut buffer = [0u8; 2048];
        for _ in 0..64 {
            match self.socket.recv_from(&mut buffer) {
                Ok((len, addr)) => {
                    let Ok(packet) = RtpPacket::parse(&buffer[..len]) else {
                        self.arrival.malformed += 1;
                        continue;
                    };
                    self.arrival.observe(addr, &packet, self.remote_address, self.ssrc);
                    if packet.payload.is_empty() || self.receive_payload.is_some_and(|pt| pt != packet.payload_type) {
                        continue;
                    }
                    if let Some(peer) = self.nat_peer {
                        let eligible = match addr {
                            SocketAddr::V4(source) => *source.ip() == peer ||
                                self.remote_address.is_some_and(|remote| remote.ip() == source.ip()),
                            _ => false,
                        };
                        if !eligible || packet.ssrc == self.ssrc ||
                            self.nat_destination.is_some_and(|latched| SocketAddr::V4(latched) != addr) {
                            self.source_rejected += 1;
                            continue;
                        }
                    }
                    if self.accept_source(addr, Instant::now()) {
                        self.observe_nat_source(addr, &packet);
                        if let Some(raw) = raw { raw.extend_from_slice(&buffer[..len]); }
                        return Ok(Some(packet));
                    }
                }
                Err(err) if matches!(err.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => return Ok(None),
                Err(err) => return Err(err),
            }
        }
        Ok(None)
    }

    /// The modem loop has its own playout clock. A blocking receive here
    /// spends part of every tick waiting for a packet that is not due yet.
    pub fn start_playout(&mut self) {
        if self.socket.set_nonblocking(true).is_err() {
            self.set_read_timeout(Duration::from_millis(1));
        }
    }

    /// Send one already-formed RTP packet to the far end unchanged.
    ///
    /// A passthrough bridge forwards what it received rather than rebuilding
    /// every header: the caller's sequence numbers, timestamps and
    /// synchronisation source are what its modem generated, and a modem
    /// recovers its bit stream from the spacing between packets, so the
    /// original header is strictly better than anything reconstructed here.
    /// The endpoint's own SSRC is deliberately not involved — it exists to
    /// let this endpoint's *own* streams be recognised, and a relayed stream
    /// is not one of those.
    pub fn send_raw(&mut self, packet: &[u8]) -> io::Result<()> {
        let destination = self
            .nat_destination.or(self.remote_address)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "no RTP peer address"))?;
        let result = self.socket.send_to(packet, destination);
        if result.is_ok() { self.arrival.sent += 1; }
        result.map(|_| ())
    }

    /// Set the read timeout used by `recv`.
    pub fn set_read_timeout(&mut self, timeout: Duration) {
        self.read_timeout = timeout;
        let _ = self.socket.set_read_timeout(Some(timeout));
    }

}

/// Pick the local IPv4 address best able to reach `peer`: a real interface
/// on the peer's own subnet, the one with the most specific match. The
/// routing table's choice is not good enough on a multi-homed host: with a
/// VPN running, the default route can hand the far end a tunnel address it
/// has no way to reach, and the call connects with pure silence. Tunnel
/// interfaces are skipped outright - they are only reachable from inside
/// the tunnel.
#[cfg(unix)]
pub fn pick_local_address_for(peer: Ipv4Addr) -> Option<Ipv4Addr> {
    use std::ffi::CStr;
    unsafe {
        let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut list) != 0 {
            return None;
        }
        let mut best: Option<(u32, Ipv4Addr)> = None;
        let mut walk = list;
        while !walk.is_null() {
            let entry = &*walk;
            walk = entry.ifa_next;
            if entry.ifa_addr.is_null() || entry.ifa_netmask.is_null() {
                continue;
            }
            let addr = &*(entry.ifa_addr as *const libc::sockaddr_in);
            let mask = &*(entry.ifa_netmask as *const libc::sockaddr_in);
            if addr.sin_family != libc::AF_INET as libc::sa_family_t {
                continue;
            }
            let name = if entry.ifa_name.is_null() {
                ""
            } else {
                CStr::from_ptr(entry.ifa_name).to_str().unwrap_or("")
            };
            if name.starts_with("tun")
                || name.starts_with("tap")
                || name.starts_with("utun")
                || name.starts_with("wg")
                || name.starts_with("zt")
                || name.starts_with("ppp")
                || name.starts_with("ipsec")
            {
                continue;
            }
            let ip = Ipv4Addr::from(u32::from_be(addr.sin_addr.s_addr));
            let mask_u = u32::from_be(mask.sin_addr.s_addr);
            if ip.is_unspecified() || ip.is_loopback() || mask_u == 0 {
                continue;
            }
            if (u32::from(ip) & mask_u) == (u32::from(peer) & mask_u) {
                let bits = mask_u.count_ones();
                if best.map(|(b, _)| bits > b).unwrap_or(true) {
                    best = Some((bits, ip));
                }
            }
        }
        libc::freeifaddrs(list);
        // No interface shares a subnet with the peer - a loopback peer always
        // fails this scan, because loopback is skipped above. Use the route.
        best.map(|(_, ip)| ip).or_else(|| probe_local_address_for(peer))
    }
}

#[cfg(not(unix))]
pub fn pick_local_address_for(peer: Ipv4Addr) -> Option<Ipv4Addr> {
    // No `getifaddrs` here (and Windows has no equivalent), so ask the
    // routing table instead. Returning None used to leave the caller leg on a
    // wildcard bind while the answering leg bound the loopback address, and the
    // two then collided on one port - the caller heard nothing.
    probe_local_address_for(peer)
}

fn bind_in_range(
    bind_ip: Ipv4Addr,
    start: u16,
    end: u16,
) -> io::Result<(UdpSocket, Option<u16>)> {
    let start = start.max(1024);
    let end = end.max(start);
    let mut last_error = None;
    for port in start..=end {
        // Another leg of this process already owns the port: skip it even
        // though the operating system might let us bind it as well.
        if !claim_port(port) {
            continue;
        }
        match UdpSocket::bind(SocketAddrV4::new(bind_ip, port)) {
            Ok(socket) => return Ok((socket, Some(port))),
            Err(err) => {
                release_port(port);
                last_error = Some(err);
            }
        }
    }
    // Never advertise a port outside the configured RTP range: NAT and
    // firewall rules may only permit traffic within that range.
    if let Some(err) = last_error {
        return Err(err);
    }
    Err(io::Error::new(
        io::ErrorKind::AddrNotAvailable,
        "no RTP port available",
    ))
}

/// Generate a random RTP synchronisation source.
fn generate_ssrc() -> u32 {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64 ^ d.as_secs())
        .unwrap_or(0x1234_5678);
    let mut state = nanos ^ (std::process::id() as u64) << 16;
    // SplitMix64 finaliser, so two calls started in the same nanosecond do
    // not collide on the SSRC.
    state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    (z as u32) ^ ((z >> 32) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asymmetric_source_can_be_selected_and_migrate() {
        let config = RtpEndpointConfig {
            port_range_start: 45800,
            port_range_end: 45850,
            ..Default::default()
        };
        let mut endpoint = RtpEndpoint::bind(&config).unwrap();
        let preferred = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 19000);
        let alternate = SocketAddr::from(([127,0,0,1],19001));
        let replacement = SocketAddr::from(([127,0,0,1],19002));
        endpoint.set_remote(preferred);
        let now = Instant::now();
        assert!(!endpoint.accept_source(alternate, now));
        assert!(endpoint.accept_source(alternate, now + Duration::from_millis(200)));
        assert!(!endpoint.accept_source(SocketAddr::V4(preferred), now + Duration::from_millis(220)));
        assert!(endpoint.accept_source(alternate, now + Duration::from_millis(240)));
        assert!(!endpoint.accept_source(replacement, now + Duration::from_millis(700)));
        assert!(endpoint.accept_source(replacement, now + Duration::from_millis(740)));
        assert!(!endpoint.accept_source(alternate, now + Duration::from_millis(760)));
    }

    #[test]
    fn competing_source_must_not_contaminate_media() {
        let preferred = UdpSocket::bind("127.0.0.1:0").unwrap();
        let alternate = UdpSocket::bind("127.0.0.1:0").unwrap();
        let config = RtpEndpointConfig {
            port_range_start: 45700,
            port_range_end: 45750,
            ..Default::default()
        };
        let mut endpoint = RtpEndpoint::bind(&config).unwrap();
        let SocketAddr::V4(peer) = preferred.local_addr().unwrap() else { panic!() };
        endpoint.set_remote(peer);
        endpoint.start_playout();
        let target = SocketAddrV4::new(Ipv4Addr::LOCALHOST, endpoint.port());
        let mut good = 0;
        let mut foreign = 0;
        for i in 0..100u16 {
            alternate.send_to(&build_g711(0, 10000+i, 500000+i as u32*160, 7, false, &[0x22;160]), target).unwrap();
            preferred.send_to(&build_g711(0, i, i as u32*160, 7, false, &[0x11;160]), target).unwrap();
            while let Some(packet) = endpoint.recv().unwrap() {
                if packet.payload == vec![0x11;160] { good += 1; }
                else { foreign += 1; }
            }
        }
        assert_eq!(foreign, 0, "competing audio reached the modem");
        assert_eq!(good, 100, "negotiated audio was lost");
    }

    #[test]
    fn nat_traversal_returns_audio_to_the_actual_udp_source() {
        let caller = UdpSocket::bind("127.0.0.1:0").unwrap();
        caller.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let config = RtpEndpointConfig {
            port_range_start: 46200,
            port_range_end: 46250,
            ..Default::default()
        };
        let mut endpoint = RtpEndpoint::bind(&config).unwrap();
        let advertised = SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 3), 4008);
        endpoint.set_remote(advertised);
        endpoint.enable_nat_traversal(Ipv4Addr::LOCALHOST);
        endpoint.set_receive_payload(8);
        endpoint.start_playout();
        endpoint.source_wait_started = Some(Instant::now() - Duration::from_millis(250));
        let target = SocketAddrV4::new(Ipv4Addr::LOCALHOST, endpoint.port());
        for seq in 0..3u16 {
            caller.send_to(&build_g711(8, seq, seq as u32 * 160, 42, false, &[0xd5;160]), target).unwrap();
            assert!(endpoint.recv().unwrap().is_some());
            if seq < 2 { assert!(endpoint.nat_destination.is_none()); }
        }
        assert_eq!(endpoint.nat_destination.map(SocketAddr::V4), Some(caller.local_addr().unwrap()));
        assert_eq!(endpoint.remote_address, Some(advertised));
        endpoint.send_samples(8, &[0x55;160], false).unwrap();
        let mut buffer = [0u8;2048];
        let (len, source) = caller.recv_from(&mut buffer).unwrap();
        assert_eq!(source.port(), endpoint.port());
        let packet = RtpPacket::parse(&buffer[..len]).unwrap();
        assert_eq!(packet.payload_type, 8);
        assert_eq!(packet.payload, vec![0x55;160]);
        endpoint.set_remote(advertised);
        assert!(endpoint.nat_destination.is_none());
    }

    #[test]
    fn raw_rtp_relay_preserves_datagram_and_uses_validated_nat_destination() {
        let caller = UdpSocket::bind("127.0.0.1:0").unwrap();
        caller.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let wrong_port = UdpSocket::bind("127.0.0.1:0").unwrap();
        let SocketAddr::V4(advertised) = wrong_port.local_addr().unwrap() else { panic!() };
        let mut endpoint = RtpEndpoint::bind(&RtpEndpointConfig {
            advertise_address: SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0),
            port_range_start: 46251, port_range_end: 46299, ..Default::default()
        }).unwrap();
        endpoint.set_remote(advertised);
        endpoint.enable_nat_traversal(Ipv4Addr::LOCALHOST);
        endpoint.set_receive_payload(0);
        endpoint.start_playout();
        endpoint.source_wait_started = Some(Instant::now() - Duration::from_millis(250));
        for seq in 0..3 {
            // Header includes CSRC, extension and padding; reserializing the
            // parsed packet would lose them and corrupt the padding bit.
            let mut raw = build_g711(0, seq, 160 * u32::from(seq), 42, true, &[0x7f; 160]);
            raw[0] = 0xb1;
            raw.splice(12..12, [0, 0, 0, 9, 0xbe, 0xde, 0, 1, 0x11, 0x22, 0, 0]);
            raw.extend_from_slice(&[0, 2]);
            caller.send_to(&raw, endpoint.advertised()).unwrap();
            assert_eq!(endpoint.recv_raw().unwrap(), Some(raw.clone()));
            if seq == 2 {
                endpoint.update_remote(advertised);
                endpoint.send_raw(&raw).unwrap();
                let mut buf = [0; 2048];
                let (len, from) = caller.recv_from(&mut buf).unwrap();
                assert_eq!(&buf[..len], raw.as_slice());
                assert_eq!(from, SocketAddr::V4(endpoint.advertised()));
            }
        }
    }

    #[test]
    fn nat_traversal_rejects_unrelated_and_incoherent_sources() {
        let config = RtpEndpointConfig {
            port_range_start: 46300,
            port_range_end: 46350,
            ..Default::default()
        };
        let mut endpoint = RtpEndpoint::bind(&config).unwrap();
        endpoint.set_remote(SocketAddrV4::new(Ipv4Addr::new(10,0,0,3),4008));
        endpoint.enable_nat_traversal(Ipv4Addr::LOCALHOST);
        endpoint.set_receive_payload(8);
        let legitimate = SocketAddr::from(([127,0,0,1],24000));
        let unrelated = SocketAddr::from(([192,0,2,99],24000));
        let alternate = SocketAddr::from(([127,0,0,1],24001));
        let packet = |pt, seq, ssrc| RtpPacket::parse(&build_g711(pt,seq,seq as u32 * 160,ssrc,false,&[0xd5;160])).unwrap();
        for seq in 0..3 { endpoint.observe_nat_source(unrelated, &packet(8,seq,42)); }
        assert!(endpoint.nat_destination.is_none());
        for seq in 0..3 { endpoint.observe_nat_source(legitimate, &packet(0,seq,42)); }
        assert!(endpoint.nat_destination.is_none());
        for seq in 0..3 { endpoint.observe_nat_source(legitimate, &packet(8,seq,endpoint.ssrc)); }
        assert!(endpoint.nat_destination.is_none());
        for seq in [1,3,5] { endpoint.observe_nat_source(legitimate, &packet(8,seq,42)); }
        assert!(endpoint.nat_destination.is_none());
        for seq in 10..13 { endpoint.observe_nat_source(legitimate, &packet(8,seq,42)); }
        assert_eq!(endpoint.nat_destination.map(SocketAddr::V4), Some(legitimate));
        for seq in 13..20 { endpoint.observe_nat_source(alternate, &packet(8,seq,42)); }
        assert_eq!(endpoint.nat_destination.map(SocketAddr::V4), Some(legitimate));
    }

    #[test]
    fn nat_traversal_disabled_preserves_sdp_routing() {
        let config = RtpEndpointConfig {
            port_range_start: 46400,
            port_range_end: 46450,
            ..Default::default()
        };
        let mut endpoint = RtpEndpoint::bind(&config).unwrap();
        let advertised = SocketAddrV4::new(Ipv4Addr::LOCALHOST,4008);
        endpoint.set_remote(advertised);
        endpoint.set_receive_payload(8);
        let source = SocketAddr::from(([127,0,0,1],24000));
        for seq in 0..5u16 {
            let packet = RtpPacket::parse(&build_g711(8,seq,seq as u32 * 160,42,false,&[0xd5;160])).unwrap();
            endpoint.observe_nat_source(source,&packet);
        }
        assert!(endpoint.nat_destination.is_none());
        assert_eq!(endpoint.remote_address,Some(advertised));
    }

    #[test]
    fn occupied_rtp_range_does_not_escape_to_ephemeral_port() {
        let occupied = UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = occupied.local_addr().unwrap().port();
        assert!(bind_in_range(Ipv4Addr::LOCALHOST, port, port).is_err());
        drop(occupied);
        let (_socket, claimed) = bind_in_range(Ipv4Addr::LOCALHOST, port, port).unwrap();
        assert_eq!(claimed, Some(port));
        release_port(port);
    }

    #[test]
    fn binds_and_advertises_a_port() {
        let config = RtpEndpointConfig {
            port_range_start: 45000,
            port_range_end: 45050,
            ..Default::default()
        };
        let endpoint = RtpEndpoint::bind(&config).unwrap();
        assert!(endpoint.port() >= 45000 && endpoint.port() <= 45050);
    }

    #[test]
    fn send_without_a_peer_fails() {
        let config = RtpEndpointConfig {
            port_range_start: 45100,
            port_range_end: 45150,
            ..Default::default()
        };
        let mut endpoint = RtpEndpoint::bind(&config).unwrap();
        assert!(endpoint.send_samples(0, &[0u8; 160], false).is_err());
    }

    #[test]
    fn two_legs_never_share_a_port() {
        // The Windows loopback-dial bug: both legs landed on port 10000 because
        // one bound 0.0.0.0 and the other 127.0.0.1, and the OS allowed it.
        let config = RtpEndpointConfig {
            // Exclusive band: another test binds 45300-45350, and `cargo test`
            // runs tests in parallel threads inside one process, so sharing the
            // low end of that range made "the next free port" belong to the
            // other test some of the time.
            port_range_start: 45600,
            port_range_end: 45620,
            ..Default::default()
        };
        let a = RtpEndpoint::bind(&config).unwrap();
        let b = RtpEndpoint::bind(&config).unwrap();
        assert_ne!(a.port(), b.port(), "two legs must not share an RTP port");
        let freed = a.port();
        drop(a);
        let c = RtpEndpoint::bind(&config).unwrap();
        assert_ne!(c.port(), b.port(), "a released port must not be handed to a live leg");
        drop(c);
        let d = RtpEndpoint::bind(&config).unwrap();
        assert_eq!(d.port(), freed, "a released port becomes reusable");
    }

    #[test]
    fn advertised_address_is_never_unspecified() {
        // `c=IN IP4 0.0.0.0` means the peer sends its audio nowhere.
        let peer = Ipv4Addr::LOCALHOST;
        let picked = pick_local_address_for(peer);
        assert!(picked.is_some_and(|ip| !ip.is_unspecified()), "pick gave {picked:?}");
        assert_eq!(probe_local_address_for(peer), Some(Ipv4Addr::LOCALHOST));
    }

    #[test]
    fn media_flows_between_two_endpoints() {
        let config = RtpEndpointConfig {
            port_range_start: 45200,
            port_range_end: 45250,
            ..Default::default()
        };
        let mut a = RtpEndpoint::bind(&config).unwrap();
        let mut b = RtpEndpoint::bind(&config).unwrap();
        a.set_remote(b.advertised());
        b.set_remote(a.advertised());
        a.send_samples(0, &[0x11u8; 160], true).unwrap();
        b.set_read_timeout(Duration::from_millis(500));
        let packet = b.recv().unwrap().unwrap();
        assert_eq!(packet.payload, vec![0x11u8; 160]);
        assert!(packet.marker);
        assert_eq!(packet.payload_type, 0);
    }

    #[test]
    fn ssrcs_differ_between_endpoints() {
        let config = RtpEndpointConfig {
            port_range_start: 45300,
            port_range_end: 45350,
            ..Default::default()
        };
        let a = RtpEndpoint::bind(&config).unwrap();
        let b = RtpEndpoint::bind(&config).unwrap();
        assert_ne!(a.ssrc, b.ssrc);
    }
}
