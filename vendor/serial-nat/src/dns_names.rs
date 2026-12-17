//! Session-local DNS identities for transparent HTTPS clients without SNI.
//! Synthetic addresses use the benchmarking-only 198.18/15 range.
use std::collections::HashMap;
use std::net::Ipv4Addr;

#[derive(Default)]
pub(crate) struct DnsNames {
    names: HashMap<String, Ipv4Addr>,
    addresses: HashMap<Ipv4Addr, (String, Option<Ipv4Addr>)>,
    next: u32,
}

impl DnsNames {
    pub fn assign(&mut self, host: String, real: Option<Ipv4Addr>) -> Option<Ipv4Addr> {
        if let Some(&ip) = self.names.get(&host) {
            if let Some(real) = real {
                self.addresses.get_mut(&ip).unwrap().1 = Some(real);
            }
            return Some(ip);
        }
        // Never reuse an address during the session: clients can cache it beyond TTL.
        if self.next >= 131_070 {
            return None;
        }
        let ip = Ipv4Addr::from(u32::from(Ipv4Addr::new(198, 18, 0, 1)) + self.next);
        self.next += 1;
        self.names.insert(host.clone(), ip);
        self.addresses.insert(ip, (host, real));
        Some(ip)
    }

    pub fn lookup(&self, ip: Ipv4Addr) -> Option<&(String, Option<Ipv4Addr>)> {
        self.addresses.get(&ip)
    }
}
