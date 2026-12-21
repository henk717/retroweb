use std::io::{self, Read, Write};

pub struct Handshake {
    phase: u8,
    request: Vec<u8>,
    offset: usize,
    reply: Vec<u8>,
    needed: usize,
}

impl Handshake {
    pub(crate) fn poll_events(&self) -> libc::c_short { if matches!(self.phase, 1 | 3) { libc::POLLIN } else { libc::POLLOUT } }
    pub fn new(host: &str, port: u16) -> io::Result<Self> {
        let mut request = vec![5, 1, 0];
        if let Ok(ip) = host.parse::<std::net::Ipv4Addr>() {
            request.push(1);
            request.extend(ip.octets());
        } else {
            if host.is_empty() || host.len() > 255 || !host.is_ascii() { return Err(invalid()); }
            request.extend([3, host.len() as u8]);
            request.extend(host.as_bytes());
        }
        request.extend(port.to_be_bytes());
        Ok(Self { phase: 0, request, offset: 0, reply: Vec::new(), needed: 2 })
    }

    pub fn udp_associate() -> Self {
        let mut handshake = Self::new("0.0.0.0", 0).unwrap();
        handshake.request[1] = 3;
        handshake
    }

    pub fn relay_address(&self, proxy: std::net::SocketAddrV4) -> Option<std::net::SocketAddrV4> {
        if self.phase != 4 || self.reply.len() != 10 || self.reply[3] != 1 { return None; }
        let mut ip = std::net::Ipv4Addr::new(self.reply[4], self.reply[5], self.reply[6], self.reply[7]);
        if ip.is_unspecified() { ip = *proxy.ip(); }
        let port = u16::from_be_bytes([self.reply[8], self.reply[9]]);
        if port == 0 { return None; }
        Some(std::net::SocketAddrV4::new(ip, port))
    }

    pub fn poll(&mut self, stream: &mut (impl Read + Write)) -> io::Result<bool> {
        loop {
            match self.phase {
                0 | 2 => {
                    let bytes = if self.phase == 0 { &[5, 1, 0][..] } else { &self.request[..] };
                    match stream.write(&bytes[self.offset..]) {
                        Ok(0) => return Err(invalid()),
                        Ok(n) => self.offset += n,
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(false),
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(e) => return Err(e),
                    }
                    if self.offset == bytes.len() {
                        self.phase += 1;
                        self.offset = 0;
                        self.reply.clear();
                        self.needed = if self.phase == 1 { 2 } else { 4 };
                    }
                }
                1 | 3 => {
                    let mut buf = [0u8; 260];
                    let count = self.needed - self.reply.len();
                    match stream.read(&mut buf[..count]) {
                        Ok(0) => return Err(invalid()),
                        Ok(n) => self.reply.extend_from_slice(&buf[..n]),
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(false),
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(e) => return Err(e),
                    }
                    if self.reply.len() != self.needed { continue; }
                    if self.phase == 1 {
                        if self.reply != [5, 0] { return Err(invalid()); }
                        self.phase = 2;
                    } else {
                        if self.reply[..3] != [5, 0, 0] { return Err(invalid()); }
                        let total = match self.reply[3] {
                            1 => 10,
                            4 => 22,
                            3 if self.reply.len() == 4 => 5,
                            3 => 7 + self.reply[4] as usize,
                            _ => return Err(invalid()),
                        };
                        if self.reply.len() == total { self.phase = 4; return Ok(true); }
                        self.needed = total;
                    }
                }
                4 => return Ok(true),
                _ => return Err(invalid()),
            }
        }
    }
}

fn invalid() -> io::Error { io::Error::new(io::ErrorKind::ConnectionRefused, "SOCKS5 handshake failed") }

#[cfg(test)]
mod tests {
    use super::*;
    struct Peer { input: std::io::Cursor<Vec<u8>>, output: Vec<u8> }
    impl Read for Peer {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = buf.len().min(1);
            self.input.read(&mut buf[..n])
        }
    }
    impl Write for Peer {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let n = buf.len().min(1);
            self.output.extend_from_slice(&buf[..n]);
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> { Ok(()) }
    }
    #[test]
    fn ipv4_connect_preserves_payload() {
        let mut peer = Peer { input: std::io::Cursor::new(vec![5,0,5,0,0,1,127,0,0,1,0,80,42]), output: vec![] };
        assert!(Handshake::new("192.0.2.1",80).unwrap().poll(&mut peer).unwrap());
        assert_eq!(peer.output, vec![5,1,0,5,1,0,1,192,0,2,1,0,80]);
        let mut data = [0]; peer.read_exact(&mut data).unwrap(); assert_eq!(data,[42]);
    }
    #[test]
    fn hostname_connect() {
        let mut peer = Peer { input: std::io::Cursor::new(vec![5,0,5,0,0,3,1,b'x',0,80]), output: vec![] };
        assert!(Handshake::new("example.test",80).unwrap().poll(&mut peer).unwrap());
        assert_eq!(&peer.output[8..20], b"example.test");
    }
    #[test]
    fn proxy_rejection() {
        for input in [vec![5,255],vec![5,0,5,5,0,1]] {
            let mut peer = Peer { input: std::io::Cursor::new(input), output: vec![] };
            assert!(Handshake::new("192.0.2.1",80).unwrap().poll(&mut peer).is_err());
        }
    }
}

/// Check whether at least one configured SOCKS5 endpoint can establish a
/// TCP tunnel. Probe only through SOCKS, using fixed public DNS-provider
/// addresses as a connectivity target; no guest data or hostname is sent.
/// A successful probe is not a guarantee that every destination is allowed.
pub fn reachable_for_raw_dial(proxies: &[std::net::SocketAddrV4]) -> bool {
    use crate::tcp::{check_nonblocking_connect, connect_nonblocking, ConnectStatus};
    use std::time::{Duration, Instant};

    // Bound concurrent sockets, and give every batch a finite timeout.
    // Retry an alternate target if the first provider is blocked.
    for target in ["1.1.1.1", "9.9.9.9"] {
        for batch in proxies.chunks(32) {
            let mut attempts: Vec<_> = batch.iter().filter_map(|&proxy| {
                let (stream, connected) = connect_nonblocking(proxy).ok()?;
                Some((stream, connected, Handshake::new(target, 443).ok()?))
            }).collect();
            let deadline = Instant::now() + Duration::from_secs(3);
            while !attempts.is_empty() && Instant::now() < deadline {
                let mut i = 0;
                while i < attempts.len() {
                    let (stream, connected, handshake) = &mut attempts[i];
                    if !*connected {
                        match check_nonblocking_connect(stream) {
                            ConnectStatus::Connected => *connected = true,
                            ConnectStatus::Pending => { i += 1; continue; }
                            ConnectStatus::Failed(_) => { attempts.swap_remove(i); continue; }
                        }
                    }
                    match handshake.poll(stream) {
                        Ok(true) => return true,
                        Ok(false) => i += 1,
                        Err(_) => { attempts.swap_remove(i); }
                    }
                }
                if !attempts.is_empty() { std::thread::sleep(Duration::from_millis(10)); }
            }
        }
    }
    false
}

/// A CONNECT attempt keeps the complete ordered pool. Retrying is permitted
/// only before the guest TCP handshake completes (no application bytes sent).
pub(crate) struct ConnectAttempts {
    handshake: Handshake,
    remaining: std::collections::VecDeque<std::net::SocketAddrV4>,
    host: String,
    port: u16,
    fallback_ip: Option<std::net::Ipv4Addr>,
    proxies: Vec<std::net::SocketAddrV4>,
}

impl ConnectAttempts {
    pub(crate) fn new(proxies: &[std::net::SocketAddrV4], host: String, port: u16, fallback_ip: Option<std::net::Ipv4Addr>)
        -> io::Result<(std::net::TcpStream, Self)> {
        let mut attempts = Self {
            handshake: Handshake::new(&host, port)?,
            remaining: proxies.iter().copied().collect(),
            host, port, fallback_ip, proxies: proxies.to_vec(),
        };
        let stream = attempts.retry()?;
        Ok((stream, attempts))
    }

    pub(crate) fn retry(&mut self) -> io::Result<std::net::TcpStream> {
        loop {
            while let Some(proxy) = self.remaining.pop_front() {
                if let Ok((stream, _)) = crate::tcp::connect_nonblocking(proxy) {
                    self.handshake = Handshake::new(&self.host, self.port)?;
                    return Ok(stream);
                }
            }
            // If proxy-side name resolution failed, retry the same pool with
            // an IPv4 address obtained by the DNS service. Still use SOCKS.
            let Some(ip) = self.fallback_ip.take() else { return Err(invalid()); };
            if self.host == ip.to_string() { return Err(invalid()); }
            self.host = ip.to_string();
            self.remaining = self.proxies.iter().copied().collect();
        }
    }

    pub(crate) fn poll_events(&self) -> libc::c_short { self.handshake.poll_events() }

    pub(crate) fn poll(&mut self, stream: &mut (impl Read + Write)) -> io::Result<bool> {
        self.handshake.poll(stream)
    }
}

pub(crate) struct Association {
    control: std::net::TcpStream,
    handshake: Handshake,
    proxy: std::net::SocketAddrV4,
    connected: bool,
    pub(crate) relay: Option<std::net::SocketAddrV4>,
    started: std::time::Instant,
}

impl Association {
    pub(crate) fn new(proxy: std::net::SocketAddrV4) -> io::Result<Self> {
        let (control, connected) = crate::tcp::connect_nonblocking(proxy)?;
        Ok(Self { control, handshake: Handshake::udp_associate(), proxy, connected, relay: None, started: std::time::Instant::now() })
    }
    pub(crate) fn poll(&mut self) -> io::Result<bool> {
        if self.relay.is_some() {
            let mut buf = [0u8; 1];
            return match self.control.read(&mut buf) {
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => Ok(true),
                Err(e) => Err(e),
                Ok(_) => Err(invalid()),
            };
        }
        if self.started.elapsed() >= std::time::Duration::from_secs(10) { return Err(invalid()); }
        if !self.connected {
            match crate::tcp::check_nonblocking_connect(&self.control) {
                crate::tcp::ConnectStatus::Pending => return Ok(false),
                crate::tcp::ConnectStatus::Failed(e) => return Err(e),
                crate::tcp::ConnectStatus::Connected => self.connected = true,
            }
        }
        if !self.handshake.poll(&mut self.control)? { return Ok(false); }
        let relay = self.handshake.relay_address(self.proxy).ok_or_else(invalid)?;
        if relay.ip() != self.proxy.ip() { return Err(invalid()); }
        self.relay = Some(relay);
        Ok(true)
    }
    pub(crate) fn poll_fd(&self) -> libc::pollfd {
        use std::os::fd::AsRawFd;
        libc::pollfd { fd: self.control.as_raw_fd(), events: if !self.connected { libc::POLLOUT } else if self.relay.is_some() { libc::POLLIN } else { self.handshake.poll_events() }, revents: 0 }
    }
}

pub(crate) fn encode_udp(target: std::net::SocketAddrV4, payload: &[u8]) -> Vec<u8> {
    let mut packet = Vec::with_capacity(10 + payload.len());
    packet.extend([0, 0, 0, 1]);
    packet.extend(target.ip().octets());
    packet.extend(target.port().to_be_bytes());
    packet.extend(payload);
    packet
}

pub(crate) fn decode_udp(packet: &[u8]) -> Option<(std::net::SocketAddrV4, &[u8])> {
    if packet.len() < 10 || packet[..4] != [0, 0, 0, 1] { return None; }
    let ip = std::net::Ipv4Addr::new(packet[4], packet[5], packet[6], packet[7]);
    let port = u16::from_be_bytes([packet[8], packet[9]]);
    if port == 0 { return None; }
    Some((std::net::SocketAddrV4::new(ip, port), &packet[10..]))
}

#[cfg(test)]
mod udp_tests {
    use super::*;
    #[test]
    fn datagram_roundtrip() {
        let target = "192.0.2.1:53".parse().unwrap();
        let packet = encode_udp(target, b"test payload");
        assert_eq!(decode_udp(&packet), Some((target, &b"test payload"[..])));
    }
    #[test]
    fn malformed_datagrams_rejected() {
        let mut packet = encode_udp("192.0.2.1:53".parse().unwrap(), b"test");
        assert!(decode_udp(&packet[..9]).is_none());
        packet[2] = 1;
        assert!(decode_udp(&packet).is_none());
        packet[2] = 0;
        packet[3] = 4;
        assert!(decode_udp(&packet).is_none());
    }
}
