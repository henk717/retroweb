//! Core SLIP / PPP <-> IPv4/ICMP/UDP/TCP bridge engine.

use std::io;
use std::sync::{Arc, Mutex};
use crate::dns_names::DnsNames;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::Instant;

use crate::icmp::handle_icmp_request;
use crate::ip::{build_ipv4_packet, Ipv4Packet, DEFAULT_TTL, PROTO_ICMP, PROTO_TCP, PROTO_UDP};
use crate::ppp::{PppConfig, PppSession, PppStats, DEFAULT_PPP_MRU};
use crate::slip::{encode_into, SlipDecoder, DEFAULT_MAX_FRAME_LEN};
use crate::tcp::{MailProxyPorts, PortForward, ServiceRouting, TcpProxy};
use crate::udp::UdpProxy;

/// Serial link framing protocol.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum LinkMode {
    /// RFC 1055 Serial Line IP (default; ELKS `ktcp -p slip` and vintage SLIP).
    #[default]
    Slip,
    /// RFC 1661 / RFC 1662 / RFC 1332 Point-to-Point Protocol
    /// (MS-DOS, Windows 3.1/95, classic Mac, Amiga, and vintage Unix).
    Ppp,
}

/// Configuration for the userspace SLIP/PPP IPv4/ICMP/UDP/TCP bridge.
#[derive(Debug, Clone)]
pub struct BridgeConfig {
    pub guest_ip: Ipv4Addr,
    pub gateway_ip: Ipv4Addr,
    /// An explicit DNS upstream; loopback port 0 selects authenticated DoH.
    pub dns_target: SocketAddrV4,
    pub mtu: usize,
    /// Optional local RetroWeb listener that receives all guest TCP port 80 traffic.
    pub transparent_http_proxy: Option<SocketAddrV4>,
    /// Whether guest TCP port 8080 is redirected through the private HTTP listener.
    pub transparent_http_proxy_8080: bool,
    /// Optional internal mail services receiving plaintext SMTP/POP3/IMAP ports.
    pub transparent_mail_proxy: Option<MailProxyPorts>,
    pub service_routing: ServiceRouting,
    /// Bypass transparent interception and gateway-to-host shortcuts for raw-network PPP profiles.
    /// SOCKS egress restrictions still apply.
    pub direct_network: bool,
    pub egress_policy: crate::egress::EgressPolicy,
    pub link_mode: LinkMode,
    pub forwards: Vec<PortForward>,
    pub verbose: bool,
}

impl Default for BridgeConfig {
    fn default() -> Self {
        Self {
            guest_ip: Ipv4Addr::new(10, 3, 3, 7),
            gateway_ip: Ipv4Addr::new(10, 3, 3, 1),
            dns_target: SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0),
            mtu: 1024,
            transparent_http_proxy: None,
            transparent_http_proxy_8080: false,
            transparent_mail_proxy: None,
            service_routing: ServiceRouting::default(),
            direct_network: false,
            egress_policy: crate::egress::EgressPolicy::Direct,
            link_mode: LinkMode::Slip,
            forwards: Vec::new(),
            verbose: false,
        }
    }
}

/// Diagnostic packet/frame counters.
#[derive(Debug, Default, Clone, Copy)]
pub struct BridgeStats {
    pub rx_frames: u64,
    pub tx_frames: u64,
    pub bad_ip_packets: u64,
    pub icmp_replies: u64,
}

enum LinkLayer {
    Slip(SlipDecoder),
    Ppp(Box<PppSession>),
}

fn encode_link_ipv4(link: &mut LinkLayer, ip: &[u8], tx_out: &mut Vec<u8>, tx_frames: &mut u64) {
    match link {
        LinkLayer::Slip(_) => {
            encode_into(ip, tx_out);
            *tx_frames += 1;
        }
        LinkLayer::Ppp(ppp) => {
            if ppp.encode_ipv4_into(ip, tx_out) {
                *tx_frames = ppp.stats().frames_tx;
            }
        }
    }
}

/// Userspace RFC 1055 SLIP & RFC 1661 PPP TCP/IP NAT & port-forwarding bridge engine.
pub struct Bridge {
    config: BridgeConfig,
    link: LinkLayer,
    udp: UdpProxy,
    tcp: TcpProxy,
    next_ip_id: u16,
    tx_out: Vec<u8>,
    pub stats: BridgeStats,
}

impl Bridge {
    pub fn new(config: BridgeConfig) -> io::Result<Self> {
        let names = Arc::new(Mutex::new(DnsNames::default()));
        let mut tcp = TcpProxy::new(
            config.guest_ip,
            config.gateway_ip,
            config.dns_target,
            config.mtu,
            config.transparent_http_proxy,
            config.transparent_http_proxy_8080,
            config.transparent_mail_proxy,
            config.direct_network,
            &config.forwards,
            config.verbose,
        )?;
        let session_policy = config.egress_policy.clone().select_for_session();
        tcp.set_egress_policy(session_policy.clone());
        tcp.set_service_routing(config.service_routing);
        let mut udp = UdpProxy::new(
            config.gateway_ip,
            config.dns_target,
            config.mtu,
            config.direct_network,
            config.verbose,
        );
        udp.set_egress_policy(session_policy);
        if !config.direct_network && (config.transparent_http_proxy.is_some()
            || config.service_routing.external_mail || config.service_routing.external_messenger) {
            tcp.set_dns_names(names.clone());
            udp.set_dns_names(names);
        }
        let link = match config.link_mode {
            LinkMode::Slip => LinkLayer::Slip(SlipDecoder::new(DEFAULT_MAX_FRAME_LEN)),
            LinkMode::Ppp => LinkLayer::Ppp(Box::new(PppSession::new(PppConfig {
                guest_ip: config.guest_ip,
                gateway_ip: config.gateway_ip,
                dns_ip: config.gateway_ip,
                mru: DEFAULT_PPP_MRU,
                verbose: config.verbose,
            }))),
        };
        let use_doh = config.dns_target.port() == 0 || matches!(config.egress_policy, crate::egress::EgressPolicy::Socks5(_));
        let mut bridge = Self {
            config,
            link,
            udp,
            tcp,
            next_ip_id: 1,
            tx_out: Vec::new(),
            stats: BridgeStats::default(),
        };
        if use_doh {
            let target = if matches!(bridge.config.egress_policy, crate::egress::EgressPolicy::RetroOnly) { None } else { crate::secure_dns::local_target() };
            bridge.set_secure_dns_target(target);
        }
        Ok(bridge)
    }

    /// DNS-only exception to a restricted SOCKS policy. Only a loopback
    /// gateway is trusted; None disables upstream DNS instead of using SOCKS
    /// or plaintext. Guest traffic to other ports is unchanged.
    pub fn set_secure_dns_target(&mut self, target: Option<SocketAddrV4>) {
        let target = target.filter(|a| a.ip().is_loopback() && a.port() != 0);
        self.config.dns_target = target.unwrap_or(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0));
        self.tcp.set_secure_dns_target(target);
        self.udp.set_secure_dns_target(target);
    }

    /// Intercept the viewport port on proxied links only. Raw links stay raw.
    pub fn set_browservice_port(&mut self, port: Option<u16>) {
        self.tcp.set_browservice_port(port);
    }

    pub fn config(&self) -> &BridgeConfig {
        &self.config
    }

    pub fn our_mss(&self) -> u16 {
        self.tcp.our_mss()
    }

    /// Called only for a SIP PPP link after the adaptive pacing trigger.
    pub fn enable_sip_tcp_pacing(&mut self, bps: u32, now: Instant) -> std::time::Duration {
        self.tcp.enable_sip_pacing(bps, now)
    }

    pub fn update_multilink_sip_pacing(&mut self, rates: &[u32], now: Instant) -> std::time::Duration {
        self.tcp.update_multilink_sip_pacing(rates, now)
    }

    pub fn set_sip_window_members(&mut self, links: usize, bps: u32, now: Instant) {
        self.tcp.set_sip_window_members(links, bps, now);
    }

    pub fn protect_serial_after_stall(&mut self) {
        self.tcp.protect_serial_after_stall();
    }

    pub fn sip_tcp_pacing_enabled(&self) -> bool {
        self.tcp.sip_pacing_enabled()
    }

    pub fn needs_serial_pacing(&self) -> bool {
        self.tcp.needs_serial_pacing()
    }

    /// Additional data-stall detector used only by SIP multilink bundles.
    pub fn needs_multilink_sip_pacing(&self) -> bool {
        self.tcp.needs_multilink_sip_pacing()
    }

    /// Current outstanding downstream TCP bytes and unacknowledged retry count.
    pub fn tcp_pacing_counters(&self) -> (usize, u32) {
        self.tcp.pacing_counters()
    }

    pub fn active_tcp_connections(&self) -> usize {
        self.tcp.active_connections()
    }

    pub fn active_udp_sessions(&self) -> usize {
        self.udp.active_sessions()
    }

    pub fn bound_forwards(&self) -> Vec<(SocketAddr, u16)> {
        self.tcp.bound_forwards()
    }

    /// Returns the active PPP session when configured with `LinkMode::Ppp`.
    pub fn ppp(&self) -> Option<&PppSession> {
        match &self.link {
            LinkLayer::Ppp(ppp) => Some(ppp),
            LinkLayer::Slip(_) => None,
        }
    }

    /// Returns PPP diagnostic counters when configured with `LinkMode::Ppp`.
    pub fn ppp_stats(&self) -> Option<PppStats> {
        self.ppp().map(PppSession::stats)
    }

    /// Populates `pollfd` entries for all TCP listeners, active TCP streams, and UDP sockets.
    pub fn collect_poll_fds(&self, out: &mut Vec<libc::pollfd>) {
        self.tcp.collect_poll_fds(out);
        self.udp.collect_poll_fds(out);
    }

    /// Feeds raw wire bytes received from the serial port or PTY (SLIP or PPP).
    pub fn feed_serial_bytes(&mut self, bytes: &[u8], now: Instant) {
        let ipv4_packets = match &mut self.link {
            LinkLayer::Slip(decoder) => {
                let frames = decoder.push_bytes(bytes);
                self.stats.rx_frames += frames.len() as u64;
                frames
            }
            LinkLayer::Ppp(ppp) => {
                let pkts = ppp.feed_bytes(bytes, now, &mut self.tx_out);
                let pst = ppp.stats();
                self.stats.rx_frames = pst.frames_rx;
                self.stats.tx_frames = pst.frames_tx;
                pkts
            }
        };
        for frame in ipv4_packets {
            self.handle_guest_ipv4(&frame, now);
        }
    }

    pub fn enable_ppp_pap_routing(&mut self) {
        if let LinkLayer::Ppp(ppp) = &mut self.link { ppp.enable_pap_routing(); }
    }

    /// Build the same unintercepted bridge as a dedicated raw dial.
    pub fn raw_ppp_bridge(&self) -> io::Result<Self> {
        let mut config = self.config.clone();
        config.transparent_http_proxy = None;
        config.transparent_http_proxy_8080 = false;
        config.transparent_mail_proxy = None;
        config.direct_network = true;
        // Match a dedicated raw dial's bridge initialization (including
        // selecting the current secure DNS target for its egress policy).
        config.dns_target = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0);
        Self::new(config)
    }

    pub fn select_raw_ppp_route(&mut self) -> io::Result<()> {
        if self.config.direct_network { return Ok(()); }
        if !self.ppp().is_some_and(|p| p.pending_pap_route() == Some(true) && !p.is_ip_up()) {
            return Err(io::Error::other("raw selection requires pending PAP and no IP session"));
        }
        let mut raw = self.raw_ppp_bridge()?;
        std::mem::swap(&mut raw.link, &mut self.link);
        std::mem::swap(&mut raw.tx_out, &mut self.tx_out);
        *self = raw;
        Ok(())
    }

    pub fn complete_ppp_pap_route(&mut self, accept: bool, now: Instant) {
        if let LinkLayer::Ppp(ppp) = &mut self.link {
            ppp.complete_pap_route(accept, now, &mut self.tx_out);
        }
    }

    /// Replace the pre-IP PPP link state with the network-level PPP
    /// state for an externally negotiated/authenticated multilink bundle.
    pub fn start_ppp_bundle(&mut self, now: Instant) -> io::Result<()> {
        let LinkLayer::Ppp(old) = &mut self.link else {
            return Err(io::Error::other("multilink requires PPP"));
        };
        if old.is_ip_up() {
            return Err(io::Error::other("cannot replace an established PPP session"));
        }
        let mut session = PppSession::new(old.config().clone());
        self.tx_out.clear();
        session.start_bundle(now, &mut self.tx_out);
        **old = session;
        Ok(())
    }

    /// Backwards-compatible alias for [`Bridge::feed_serial_bytes`].
    pub fn feed_slip_bytes(&mut self, bytes: &[u8], now: Instant) {
        self.feed_serial_bytes(bytes, now);
    }

    /// Advances link-layer control timers (PPP LCP/IPCP) and host-side networking:
    /// accepts inbound TCP forwards, completes non-blocking connects, proxies
    /// TCP/UDP data, and fires TCP/UDP timers.
    pub fn poll_network(&mut self, now: Instant) {
        if let LinkLayer::Ppp(ppp) = &mut self.link {
            ppp.poll(now, &mut self.tx_out);
            self.stats.tx_frames = ppp.stats().frames_tx;
            if !ppp.is_ip_up() {
                return;
            }
        }

        let next_ip_id = &mut self.next_ip_id;
        let link = &mut self.link;
        let tx_out = &mut self.tx_out;
        let tx_frames = &mut self.stats.tx_frames;

        let mut emit = |src: Ipv4Addr, dst: Ipv4Addr, proto: u8, payload: &[u8]| {
            let id = *next_ip_id;
            *next_ip_id = next_ip_id.wrapping_add(1);
            let ip = build_ipv4_packet(src, dst, proto, id, DEFAULT_TTL, payload);
            encode_link_ipv4(link, &ip, tx_out, tx_frames);
        };

        self.tcp.poll(now, &mut emit);
        self.udp.poll(now, &mut emit);
    }

    /// Takes all queued wire-encoded (SLIP or PPP) bytes ready for serial transmission.
    pub fn take_tx_bytes(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.tx_out)
    }

    /// Returns true if any wire-encoded bytes are queued for transmission.
    pub fn has_tx_bytes(&self) -> bool {
        !self.tx_out.is_empty()
    }

    fn emit_ip_packet(&mut self, src: Ipv4Addr, dst: Ipv4Addr, proto: u8, payload: &[u8]) {
        let id = self.next_ip_id;
        self.next_ip_id = self.next_ip_id.wrapping_add(1);
        let ip = build_ipv4_packet(src, dst, proto, id, DEFAULT_TTL, payload);
        encode_link_ipv4(
            &mut self.link,
            &ip,
            &mut self.tx_out,
            &mut self.stats.tx_frames,
        );
    }

    /// Dispatches a decoded IPv4 packet from the guest into ICMP, UDP, or TCP handling.
    pub fn handle_guest_ipv4(&mut self, frame: &[u8], now: Instant) {
        let pkt = match Ipv4Packet::parse(frame) {
            Ok(p) => p,
            Err(e) => {
                self.stats.bad_ip_packets += 1;
                if self.config.verbose {
                    eprintln!("[serial-nat] drop bad IPv4 frame ({} B): {e}", frame.len());
                }
                return;
            }
        };

        match pkt.protocol {
            PROTO_ICMP => {
                // SOCKS5 has no ICMP transport. Raw restricted profiles must
                // not invent successful external ping replies.
                if self.config.direct_network && self.config.egress_policy.restricted() && pkt.dst != self.config.gateway_ip {
                    return;
                }
                if let Some((reply, id, seq)) = handle_icmp_request(pkt.payload) {
                    if self.config.verbose {
                        eprintln!(
                            "[serial-nat] ICMP Echo {} -> {} id=0x{:04x} seq={} ({} B)",
                            pkt.src,
                            pkt.dst,
                            id,
                            seq,
                            pkt.payload.len()
                        );
                    }
                    self.stats.icmp_replies += 1;
                    self.emit_ip_packet(pkt.dst, pkt.src, PROTO_ICMP, &reply);
                }
            }
            PROTO_UDP => {
                self.udp
                    .handle_guest_udp(pkt.src, pkt.dst, pkt.payload, now);
            }
            PROTO_TCP => {
                let next_ip_id = &mut self.next_ip_id;
                let link = &mut self.link;
                let tx_out = &mut self.tx_out;
                let tx_frames = &mut self.stats.tx_frames;
                let mut emit = |src: Ipv4Addr, dst: Ipv4Addr, proto: u8, payload: &[u8]| {
                    let id = *next_ip_id;
                    *next_ip_id = next_ip_id.wrapping_add(1);
                    let ip = build_ipv4_packet(src, dst, proto, id, DEFAULT_TTL, payload);
                    encode_link_ipv4(link, &ip, tx_out, tx_frames);
                };
                self.tcp
                    .handle_guest_tcp(pkt.src, pkt.dst, pkt.payload, now, &mut emit);
            }
            other => {
                if self.config.verbose {
                    eprintln!(
                        "[serial-nat] ignore unsupported IPv4 protocol {other} ({} -> {})",
                        pkt.src, pkt.dst
                    );
                }
            }
        }
    }
}
