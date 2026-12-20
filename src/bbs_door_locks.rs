//! One lock broker for all shared DOS guests in this RetroWeb process.
//! The connection is the ownership boundary: EOF releases every lock, even
//! when a guest crashes. Requests never wait while holding the state mutex.
use std::io::{self, BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddrV4, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone)]
struct Share { client: u64, id: u64, key: String, exclusive: bool }
#[derive(Clone)]
struct Region { client: u64, owner: u64, key: String, start: u64, end: u64, access: bool }
#[derive(Default)]
struct State { next: u64, shares: Vec<Share>, regions: Vec<Region> }

impl State {
    fn disconnect(&mut self, client: u64) {
        self.shares.retain(|l| l.client != client);
        self.regions.retain(|l| l.client != client);
    }
    fn request(&mut self, client: u64, line: &str) -> Option<u64> {
        let v: Vec<&str> = line.split_ascii_whitespace().collect();
        let number = |i: usize| v.get(i)?.parse::<u64>().ok();
        let key = |i: usize| {
            let k = *v.get(i)?;
            (k.len() <= 100 && !k.is_empty() && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')).then_some(k)
        };
        match *v.first()? {
            "S" if v.len() == 3 => {
                let key = key(1)?;
                let exclusive = number(2)? == 1;
                if self.shares.iter().any(|l| l.key == key && (exclusive || l.exclusive)) { return Some(0); }
                self.next = self.next.checked_add(1)?;
                self.shares.push(Share { client, id: self.next, key: key.into(), exclusive });
                Some(self.next)
            }
            "D" if v.len() == 2 => {
                let id = number(1)?;
                let n = self.shares.len();
                self.shares.retain(|l| l.client != client || l.id != id);
                Some((self.shares.len() != n) as u64)
            }
            "C" | "F" if v.len() == 2 => {
                let owner = number(1)?;
                let access_only = v[0] == "F";
                self.regions.retain(|r| r.client != client || r.owner != owner || (access_only && !r.access));
                Some(1)
            }
            op @ ("L" | "U" | "O" | "A") if v.len() == 5 => {
                let owner = number(1)?;
                let key = key(2)?;
                let start = number(3)?;
                let len = number(4)?;
                let end = if len == 0 { u64::MAX } else { start.checked_add(len)? };
                if start >= end { return None; }
                let same = |r: &Region| r.client == client && r.owner == owner;
                let overlap = |r: &Region| r.key == key && r.start < end && start < r.end;
                match op {
                    "L" => {
                        // DOS record locks are exclusive. Also exclude I/O in progress.
                        if self.regions.iter().any(overlap) { return Some(0); }
                        self.regions.push(Region { client, owner, key: key.into(), start, end, access: false });
                        Some(1)
                    }
                    "U" => {
                        if let Some(i) = self.regions.iter().position(|r| same(r) && !r.access && r.key == key && r.start == start && r.end == end) {
                            self.regions.swap_remove(i); Some(1)
                        } else { Some(0) }
                    }
                    "O" => {
                        let mut pos = start;
                        while pos < end {
                            let next = self.regions.iter().filter(|r| same(r) && !r.access && r.key == key && r.start <= pos && r.end > pos).map(|r| r.end).max().unwrap_or(pos);
                            if next == pos { return Some(0); }
                            pos = next;
                        }
                        Some(1)
                    }
                    "A" => {
                        // Reserve allowed I/O until F; no record lock may be granted
                        // during that operation. Other handles' locks truncate access.
                        if len == 0 || len > i32::MAX as u64 { return None; }
                        let first = self.regions.iter().filter(|r| !r.access && !same(r) && overlap(r)).map(|r| r.start.max(start)).min().unwrap_or(end);
                        if first == start { return Some(0); }
                        self.regions.push(Region { client, owner, key: key.into(), start, end: first, access: true });
                        Some(first - start)
                    }
                    _ => unreachable!(),
                }
            }
            _ => None,
        }
    }
}

struct Connection { state: Arc<Mutex<State>>, id: u64 }
impl Drop for Connection {
    fn drop(&mut self) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).disconnect(self.id);
    }
}

// Bounded lines; malformed or unauthenticated clients are disconnected.
fn line(reader: &mut BufReader<TcpStream>) -> io::Result<Option<String>> {
    let mut bytes = Vec::new();
    loop {
        let b = reader.fill_buf()?;
        if b.is_empty() { return Ok(None); }
        let n = b.iter().position(|&b| b == b'\n').map(|i| i + 1).unwrap_or(b.len());
        if bytes.len() + n > 256 { return Err(io::Error::other("oversize lock request")); }
        bytes.extend_from_slice(&b[..n]);
        reader.consume(n);
        if bytes.last() == Some(&b'\n') { break; }
    }
    String::from_utf8(bytes).map(Some).map_err(io::Error::other)
}

fn serve(mut stream: TcpStream, connection: Connection, token: &str) -> io::Result<()> {
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    if line(&mut reader)?.as_deref().map(str::trim_end) != Some(token) { return Ok(()); }
    stream.write_all(b"1\n")?;
    stream.set_read_timeout(None)?;
    reader.get_ref().set_read_timeout(None)?;
    while let Some(request) = line(&mut reader)? {
        let response = connection.state.lock().unwrap_or_else(|e| e.into_inner()).request(connection.id, &request);
        let Some(response) = response else { return Ok(()); };
        stream.write_all(format!("{response}\n").as_bytes())?;
    }
    Ok(())
}

pub(crate) fn start(token: String) -> io::Result<u16> {
    let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))?;
    let port = listener.local_addr()?.port();
    std::thread::Builder::new().name("bbs-door-locks".into()).spawn(move || {
        let state = Arc::new(Mutex::new(State::default()));
        for (i, stream) in listener.incoming().enumerate() {
            let Ok(stream) = stream else { continue; };
            let connection = Connection { state: state.clone(), id: i as u64 };
            let token = token.clone();
            let _ = std::thread::Builder::new().name("bbs-door-lock-client".into()).spawn(move || {
                let _ = serve(stream, connection, &token);
            });
        }
    })?;
    Ok(port)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disconnected_guest_releases_network_locks() {
        let token = "test-token";
        let port = start(token.into()).unwrap();
        let connect = || {
            let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            s.write_all(format!("{token}\n").as_bytes()).unwrap();
            let mut r = BufReader::new(s);
            let mut answer = String::new();
            r.read_line(&mut answer).unwrap();
            assert_eq!(answer, "1\n");
            r
        };
        let request = |r: &mut BufReader<TcpStream>, msg: &str| {
            r.get_mut().write_all(format!("{msg}\n").as_bytes()).unwrap();
            let mut answer = String::new();
            r.read_line(&mut answer).unwrap();
            answer.trim().parse::<u64>().unwrap()
        };
        let mut a = connect();
        let mut b = connect();
        assert_ne!(request(&mut a, "S shared 1"), 0);
        assert_eq!(request(&mut a, "L 3 key 0 1"), 1);
        assert_eq!(request(&mut b, "S shared 0"), 0);
        assert_eq!(request(&mut b, "L 3 key 0 1"), 0);
        drop(a);
        for _ in 0..100 {
            if request(&mut b, "S shared 1") != 0 {
                assert_eq!(request(&mut b, "L 3 key 0 1"), 1);
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("locks not released after disconnect");
    }

    #[test]
    fn shares_and_records_are_scoped_to_clients_and_released_on_disconnect() {
        let mut s = State::default();
        let a = s.request(1, "S shared 0").unwrap();
        assert_eq!(s.request(2, "S shared 1"), Some(0));
        assert_ne!(s.request(2, "S shared 0"), Some(0));
        assert_eq!(s.request(2, &format!("D {a}")), Some(0));
        assert_eq!(s.request(1, "L 3 key 10 5"), Some(1));
        assert_eq!(s.request(2, "L 3 key 12 1"), Some(0));
        assert_eq!(s.request(2, "A 3 key 0 20"), Some(10));
        assert_eq!(s.request(1, "L 4 key 0 5"), Some(0));
        assert_eq!(s.request(2, "F 3"), Some(1));
        assert_eq!(s.request(1, "O 3 key 10 5"), Some(1));
        s.disconnect(1);
        assert_eq!(s.request(2, "L 3 key 12 1"), Some(1));
        s.disconnect(2);
        assert_ne!(s.request(3, "S shared 1"), Some(0));
    }
}
