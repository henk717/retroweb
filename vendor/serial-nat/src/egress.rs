use std::{fs, io, net::SocketAddrV4, path::Path};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum EgressPolicy {
    #[default]
    Direct,
    RetroOnly,
    Socks5(Vec<SocketAddrV4>),
}

impl EgressPolicy {
 pub fn select_for_session(self)->Self {
  use std::hash::{BuildHasher,Hasher};
  match self { Self::Socks5(list) if !list.is_empty()=>{let index=std::collections::hash_map::RandomState::new().build_hasher().finish() as usize % list.len();Self::Socks5(vec![list[index]])},other=>other }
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
        text.lines().filter_map(|line| {
            let addr: SocketAddrV4 = line.split('#').next()?.trim().parse().ok()?;
            if addr.port() == 0 || addr.ip().is_unspecified() || addr.ip().is_multicast() { return None; }
            Some(addr)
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
