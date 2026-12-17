//! Telnet client on the host side of a virtual Hayes modem connection.
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use crate::modem_runtime::ModemPort;

const IAC: u8 = 255;
const DONT: u8 = 254;
const DO: u8 = 253;
const WONT: u8 = 252;
const WILL: u8 = 251;
const SB: u8 = 250;
const SE: u8 = 240;
const BINARY: u8 = 0;
const ECHO: u8 = 1;
const SGA: u8 = 3;
const TTYPE: u8 = 24;
const NAWS: u8 = 31;

#[derive(Clone, Copy, Debug)]
enum Parse { Data, Iac, Option(u8), Sub, SubIac }
struct Telnet {
    state: Parse,
    sub: Vec<u8>,
    // Per-side state also avoids negotiation loops for repeat requests.
    remote: [bool; 256],
    local: [bool; 256],
    want_remote: [bool; 256],
    want_local: [bool; 256],
    after_cr: bool,
    outgoing_cr: bool,
}
impl Telnet {
    fn new() -> Self { Self { state: Parse::Data, sub: Vec::new(), remote: [false;256], local: [false;256], want_remote: [false;256], want_local: [false;256], after_cr: false, outgoing_cr: false } }
    fn request_binary(&mut self, out: &mut Vec<u8>) {
        for opt in [BINARY, SGA] {
            self.want_remote[opt as usize]=true; self.want_local[opt as usize]=true;
            out.extend([IAC,DO,opt,IAC,WILL,opt]);
        }
    }
    fn data_byte(&mut self, b: u8, out: &mut Vec<u8>) {
        if !self.remote[BINARY as usize] && self.after_cr && b == 0 { self.after_cr = false; return; }
        self.after_cr = !self.remote[BINARY as usize] && b == b'\r';
        out.push(b);
    }
    fn feed(&mut self, bytes: &[u8], out: &mut Vec<u8>, replies: &mut Vec<u8>) {
        for &b in bytes {
            match self.state {
                Parse::Data => if b == IAC { self.state = Parse::Iac } else { self.data_byte(b, out) },
                Parse::Iac => match b {
                    IAC => { self.data_byte(IAC,out); self.state=Parse::Data; },
                    WILL | WONT | DO | DONT => self.state=Parse::Option(b),
                    SB => { self.sub.clear(); self.state=Parse::Sub; },
                    _ => self.state=Parse::Data,
                },
                Parse::Option(cmd) => {
                    let idx=b as usize;
                    match cmd {
                        WILL => { let yes=matches!(b, BINARY|ECHO|SGA); if yes { if !self.remote[idx] { self.remote[idx]=true; if !self.want_remote[idx] { replies.extend([IAC,DO,b]); } self.want_remote[idx]=false; } } else { replies.extend([IAC,DONT,b]); } },
                        WONT => { self.want_remote[idx]=false; if self.remote[idx] { self.remote[idx]=false; replies.extend([IAC,DONT,b]); } },
                        DO => { let yes=matches!(b, BINARY|SGA|TTYPE|NAWS); if yes { if !self.local[idx] { self.local[idx]=true; if !self.want_local[idx] { replies.extend([IAC,WILL,b]); } self.want_local[idx]=false; if b==NAWS { replies.extend([IAC,SB,NAWS,0,80,0,25,IAC,SE]); } } } else { replies.extend([IAC,WONT,b]); } },
                        DONT => { self.want_local[idx]=false; if self.local[idx] { self.local[idx]=false; replies.extend([IAC,WONT,b]); } },
                        _ => {},
                    }
                    self.state=Parse::Data;
                },
                Parse::Sub => if b==IAC { self.state=Parse::SubIac; } else if self.sub.len()<1024 { self.sub.push(b); },
                Parse::SubIac => match b {
                    SE => { if self.sub.as_slice()==[TTYPE,1] && self.local[TTYPE as usize] { replies.extend([IAC,SB,TTYPE,0]); replies.extend(b"ANSI"); replies.extend([IAC,SE]); } self.sub.clear(); self.state=Parse::Data; },
                    IAC => { if self.sub.len()<1024 { self.sub.push(IAC); } self.state=Parse::Sub; },
                    _ => { self.sub.clear(); self.state=Parse::Data; },
                },
            }
        }
    }
    fn encode(&mut self, input: &[u8], out: &mut Vec<u8>) {
        for &b in input {
            if self.outgoing_cr { if b != b'\n' { out.push(0); } self.outgoing_cr=false; }
            out.push(b);
            if b == IAC { out.push(IAC); }
            if b == b'\r' && !self.local[BINARY as usize] { self.outgoing_cr=true; }
        }
    }
    fn finish_cr(&mut self, out: &mut Vec<u8>) { if self.outgoing_cr { out.push(0); self.outgoing_cr=false; } }
}

fn split_address(target: &str) -> io::Result<(String,u16)> {
    let target=target.trim().strip_prefix("telnet://").unwrap_or(target.trim());
    if target.is_empty() || target.contains('/') || target.chars().any(char::is_whitespace) { return Err(io::Error::new(io::ErrorKind::InvalidInput,"Enter a host and optional port")); }
    let (host, port) = if target.starts_with('[') {
        let end=target.find(']').ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput,"Invalid IPv6 address"))?;
        let tail=&target[end+1..];
        (&target[1..end], if tail.is_empty(){"23"}else{tail.strip_prefix(':').ok_or_else(||io::Error::new(io::ErrorKind::InvalidInput,"Invalid port"))?})
    } else if let Some((h,p))=target.rsplit_once(':') { if h.contains(':') { return Err(io::Error::new(io::ErrorKind::InvalidInput,"IPv6 addresses need brackets")); } (h,p) } else { (target,"23") };
    let port=port.parse::<u16>().map_err(|_| io::Error::new(io::ErrorKind::InvalidInput,"Invalid port"))?;
    if host.is_empty() || port==0 { return Err(io::Error::new(io::ErrorKind::InvalidInput,"Invalid host or port")); }
    Ok((host.to_string(),port))
}

pub(crate) fn valid_target(target: &str) -> bool { split_address(target).is_ok() }

pub(crate) fn run_telnet_dial(port: &mut dyn ModemPort, target: &str, _baud: u32, stop: &AtomicBool) -> anyhow::Result<()> {
    let (host,port_num)=split_address(target)?;
    // Windows APE needs its native Winsock DNS resolver, just like the web proxy.
    let rt=tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let addrs=rt.block_on(async { tokio::time::timeout(Duration::from_secs(8),crate::ape_net::resolve_host_once(&host,port_num)).await })??;
    let mut socket = None;
    for addr in addrs {
        if stop.load(Ordering::Acquire) { return Ok(()); }
        if let Ok(s)=TcpStream::connect_timeout(&addr,Duration::from_secs(5)) { socket=Some(s); break; }
    }
    let mut socket=socket.ok_or_else(||io::Error::new(io::ErrorKind::ConnectionRefused,"could not connect to Telnet server"))?;
    socket.set_nonblocking(true)?;
    socket.set_nodelay(true)?;
    let connect = port.connect_reply(); port.write_all(connect.as_bytes())?;
    port.flush()?;
    let mut telnet=Telnet::new();
    let mut net_buf=[0u8;4096]; let mut serial_buf=[0u8;4096];
    // Small buffered writes and a bounded retry avoid truncating on non-blocking sockets.
    let mut pending=Vec::new();
    telnet.request_binary(&mut pending);
    loop {
        if stop.load(Ordering::Acquire) { return Ok(()); }
        match socket.read(&mut net_buf) {
            Ok(0) => break,
            Ok(n) => {
                let mut decoded=Vec::new(); telnet.feed(&net_buf[..n],&mut decoded,&mut pending);
                if !decoded.is_empty() {port.write_all(&decoded)?;port.flush()?;}
            },
            Err(e) if matches!(e.kind(),io::ErrorKind::WouldBlock|io::ErrorKind::Interrupted) => {},
            Err(e) => return Err(e.into()),
        }
        // OnlinePort handles guarded Hayes escapes before bytes reach Telnet.
        match port.read(&mut serial_buf) {
            Ok(n) if n>0 => telnet.encode(&serial_buf[..n], &mut pending),
            Ok(_) => telnet.finish_cr(&mut pending),
            Err(e) if matches!(e.kind(),io::ErrorKind::TimedOut|io::ErrorKind::WouldBlock) => telnet.finish_cr(&mut pending),
            Err(e) if e.kind()==io::ErrorKind::Interrupted => {},
            Err(e) => return Err(e.into()),
        }
        if pending.len()>1024*1024 { return Err(io::Error::new(io::ErrorKind::WriteZero,"Telnet peer is not receiving").into()); }
        if !pending.is_empty() { match socket.write(&pending) { Ok(0)=>return Err(io::Error::new(io::ErrorKind::WriteZero,"Telnet socket closed").into()), Ok(n)=>{pending.drain(..n);}, Err(e) if matches!(e.kind(),io::ErrorKind::WouldBlock|io::ErrorKind::Interrupted)=>{}, Err(e)=>return Err(e.into()) } }
    }
    port.write_all(b"\r\nNO CARRIER\r\n")?; port.flush()?; Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn fragmented_telnet_negotiation_and_binary() {
        let mut t=Telnet::new(); let mut out=vec![];let mut reply=vec![];
        t.feed(&[b'A',IAC,WILL],&mut out,&mut reply);
        t.feed(&[ECHO,IAC,DO,TTYPE,IAC,SB,TTYPE],&mut out,&mut reply);
        t.feed(&[1,IAC,SE,IAC,IAC,b'\r',0,b'B'],&mut out,&mut reply);
        assert_eq!(out,b"A\xff\rB");
        assert!(reply.windows(3).any(|w|w==[IAC,DO,ECHO]));
        assert!(reply.windows(3).any(|w|w==[IAC,WILL,TTYPE]));
        assert!(reply.windows(9).any(|w|w==[IAC,SB,TTYPE,0,b'A',b'N',b'S',b'I',IAC]) && reply.last()==Some(&SE));
        let mut enc=vec![];t.encode(&[b'\r',b'\n',b'\r',b'X',255],&mut enc);t.finish_cr(&mut enc);
        assert_eq!(enc,b"\r\n\r\0X\xff\xff");
    }
    #[test] fn addresses() { assert_eq!(split_address("example.org").unwrap(),("example.org".into(),23)); assert_eq!(split_address("telnet://[::1]:2323").unwrap(),("::1".into(),2323)); assert!(split_address("host:99999").is_err()); }
}
