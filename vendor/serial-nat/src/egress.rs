use std::{fs, io, net::SocketAddrV4, path::Path};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum EgressPolicy {
    #[default]
    Direct,
    RetroOnly,
    Socks5(Vec<SocketAddrV4>),
}

impl EgressPolicy {
    /// Keep every configured endpoint; the session's random order is also
    /// its failover order. Never turn an empty list into Direct.
    pub fn select_for_session(self) -> Self {
        use std::hash::{BuildHasher, Hasher};
        match self {
            Self::Socks5(mut list) => {
                let random = std::collections::hash_map::RandomState::new();
                for i in (1..list.len()).rev() {
                    let mut hasher = random.build_hasher();
                    hasher.write_usize(i);
                    list.swap(i, hasher.finish() as usize % (i + 1));
                }
                Self::Socks5(list)
            }
            other => other,
        }
    }

    /// A tracked policy may never gain endpoints not in the current config.
    pub fn permitted_by(&self, configured: &Self) -> bool {
        match (self, configured) {
            (Self::Direct, Self::Direct) | (Self::RetroOnly, _) => true,
            (Self::Socks5(p), Self::Socks5(a)) => p.iter().all(|proxy| a.contains(proxy)),
            _ => false,
        }
    }

    pub fn load(data_dir: &Path, retro_only: bool) -> Self {
        if retro_only { return Self::RetroOnly; }
        match fs::read_to_string(data_dir.join("proxylist.txt")) {
            Ok(text) => Self::Socks5(Self::parse_list(&text)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Self::Direct,
            Err(_) => Self::RetroOnly,
        }
    }

    pub fn parse_list(text: &str) -> Vec<SocketAddrV4> {
        let mut seen = std::collections::HashSet::new();
        text.lines().filter_map(|line| {
            let addr: SocketAddrV4 = line.split('#').next()?.trim().parse().ok()?;
            if addr.port() == 0 || addr.ip().is_unspecified() || addr.ip().is_multicast() { return None; }
            seen.insert(addr).then_some(addr)
        }).collect()
    }

    pub fn restricted(&self) -> bool { !matches!(self, Self::Direct) }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn proxy_list_format() {
        let list = EgressPolicy::parse_list("# comment\n192.0.2.1:1080\n\ninvalid\n192.0.2.2:3128 # second\n0.0.0.0:0");
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].port(), 1080);
        assert_eq!(list[1].port(), 3128);
        assert!(EgressPolicy::parse_list("invalid").is_empty());
    }
    #[test]
    fn selection_retains_all_candidates_in_random_order() {
        let list = EgressPolicy::parse_list("192.0.2.1:1080\n192.0.2.2:1080\n192.0.2.3:1080\n192.0.2.1:1080");
        assert_eq!(list.len(), 3);
        let configured = EgressPolicy::Socks5(list.clone());
        let mut orders = std::collections::HashSet::new();
        for _ in 0..64 {
            let selected = configured.clone().select_for_session();
            assert!(selected.permitted_by(&configured));
            let EgressPolicy::Socks5(pool) = selected else { panic!("policy weakened"); };
            assert_eq!(pool.len(), list.len());
            orders.insert(pool);
        }
        assert!(orders.len() > 1, "selection should not always pick the same first proxy");
        assert_eq!(EgressPolicy::Socks5(vec![]).select_for_session(), EgressPolicy::Socks5(vec![]));
        assert!(!EgressPolicy::Direct.permitted_by(&configured));
        assert!(!configured.permitted_by(&EgressPolicy::Socks5(vec![])));
    }
    #[test]
    fn policy_precedence() {
        let dir = std::env::temp_dir().join(format!("rw-egress-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("proxylist.txt");
        let _ = fs::remove_file(&file);
        assert_eq!(EgressPolicy::load(&dir, false), EgressPolicy::Direct);
        fs::write(&file, "192.0.2.1:1080").unwrap();
        assert!(matches!(EgressPolicy::load(&dir, false), EgressPolicy::Socks5(v) if v.len()==1));
        assert_eq!(EgressPolicy::load(&dir, true), EgressPolicy::RetroOnly);
        fs::write(&file, "").unwrap();
        assert_eq!(EgressPolicy::load(&dir, false), EgressPolicy::Socks5(vec![]));
        fs::remove_dir_all(dir).unwrap();
    }
}
