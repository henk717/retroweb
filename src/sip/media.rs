//! The RTP media endpoint used by one SIP call.
//!
//! Each call gets its own UDP socket so that the port advertised in the SDP
//! is the port the media actually arrives on. Dial-up modem audio is 8 kHz
//! G.711 in 20 ms frames, which is 160 samples per packet.

use std::collections::BTreeSet;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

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

/// A bound RTP socket for one call.
#[derive(Debug)]
pub struct RtpEndpoint {
    socket: UdpSocket,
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
    }

    /// Send one G.711 frame to the peer.
    pub fn send_samples(&mut self, payload_type: u8, samples: &[u8], marker: bool) -> io::Result<()> {
        let Some(remote) = self.remote_address else {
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
        self.socket
            .send_to(&packet, SocketAddr::V4(remote))
            .map(|_| ())
    }

    /// Receive one RTP packet, if one arrives before the read timeout.
    pub fn recv(&mut self) -> io::Result<Option<RtpPacket>> {
        let mut buffer = vec![0u8; 2048];
        match self.socket.recv_from(&mut buffer) {
            Ok((len, _addr)) => {
                buffer.truncate(len);
                Ok(RtpPacket::parse(&buffer).ok())
            }
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                Ok(None)
            }
            Err(err) => Err(err),
        }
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
    // Fall back to an ephemeral port so a busy range does not block the call.
    // It is deliberately not claimed: the operating system picks it free.
    if let Some(err) = last_error {
        if let Ok(socket) = UdpSocket::bind(SocketAddrV4::new(bind_ip, 0)) {
            return Ok((socket, None));
        }
        return Err(err);
    }
    Err(io::Error::new(
        io::ErrorKind::AddrNotAvailable,
        "no RTP port available",
    ))
}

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
