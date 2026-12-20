//! Read-only FTP-over-HTTP gateway for the live fallback. Plain FTP on port 21.
//! Never trust the address in PASV: connect back to the control peer, avoiding
//! FTP bounce attacks. Responses are bounded and incomplete transfers fail.
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use base64::Engine;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use crate::html_retro::LinkMode;
use crate::http_wire::{html_escape, HttpResponse, ParsedRequest};
use crate::wayback::guess_mime_from_url;

const IDLE: Duration = Duration::from_secs(20);
const MAX_FILE: usize = 128 * 1024 * 1024;
const MAX_LIST: usize = 2 * 1024 * 1024;

pub(crate) fn ftp_file_mime(path:&str)->&'static str {
    let name=path.rsplit('/').next().unwrap_or("");
    if !name.contains('.') {"application/octet-stream"} else {guess_mime_from_url(path)}
}
fn safe_text(s: &str) -> bool { s.len() <= 4096 && !s.bytes().any(|c| c == 0 || c == b'\r' || c == b'\n') }
fn decoded(s: &str) -> Option<String> {
    let s=percent_encoding::percent_decode_str(s).decode_utf8().ok()?.into_owned();
    if safe_text(&s) {Some(s)} else {None}
}
fn error(status:u16,reason:&'static str,title:&str,detail:&str)->HttpResponse {
    HttpResponse::retro_error(status,reason,title,detail).with_header("Cache-Control","no-store")
}
fn unauthorized() -> HttpResponse {
    error(401,"Unauthorized","FTP Login Required","The FTP server requires a username and password. Plain FTP does not encrypt credentials.")
        .with_header("WWW-Authenticate","Basic realm=\"FTP server\"")
}
fn credentials(url:&url::Url,req:&ParsedRequest,mode:LinkMode)->Option<(String,String)> {
    if !url.username().is_empty() {
        return Some((decoded(url.username())?,decoded(url.password().unwrap_or(""))?));
    }
    // Portal uses a shared origin; don't reuse browser Authorization across hosts.
    if mode==LinkMode::ForwardProxy {
        if let Some(h)=req.header("authorization") {
            let (scheme,data)=h.split_once(' ')?;
            if !scheme.eq_ignore_ascii_case("Basic") {return None}
            let bytes=base64::engine::general_purpose::STANDARD.decode(data.trim()).ok()?;
            let text=String::from_utf8(bytes).ok()?;
            let (u,p)=text.split_once(':')?;
            if safe_text(u)&&safe_text(p) {return Some((u.to_string(),p.to_string()))}
            return None;
        }
    }
    Some(("anonymous".to_string(),"anonymous@".to_string()))
}

async fn socks_connect(proxy: std::net::SocketAddrV4, host: &str, port: u16) -> Result<TcpStream, ()> {
    tokio::time::timeout(Duration::from_secs(8), async {
        let mut stream = TcpStream::connect(proxy).await.map_err(|_| ())?;
        stream.write_all(&[5,1,0]).await.map_err(|_| ())?;
        let mut greeting = [0u8;2];
        stream.read_exact(&mut greeting).await.map_err(|_| ())?;
        if greeting != [5,0] { return Err(()); }
        let mut request = vec![5,1,0];
        if let Ok(ip) = host.parse::<std::net::Ipv4Addr>() {
            request.push(1); request.extend(ip.octets());
        } else {
            if host.is_empty() || host.len() > 255 || !host.is_ascii() { return Err(()); }
            request.extend([3,host.len() as u8]); request.extend(host.as_bytes());
        }
        request.extend(port.to_be_bytes());
        stream.write_all(&request).await.map_err(|_| ())?;
        let mut reply = [0u8;4];
        stream.read_exact(&mut reply).await.map_err(|_| ())?;
        if reply[..3] != [5,0,0] { return Err(()); }
        let len = match reply[3] { 1 => 4, 4 => 16, 3 => { let n = stream.read_u8().await.map_err(|_| ())?; n as usize }, _ => return Err(()) };
        let mut tail = vec![0u8;len+2];
        stream.read_exact(&mut tail).await.map_err(|_| ())?;
        Ok(stream)
    }).await.map_err(|_| ())?
}

/// Connect only via configured SOCKS endpoints. Resolve locally only after
/// remote-name CONNECTs fail, and still tunnel the resulting IP via SOCKS.
async fn socks_connect_pool(proxies: &[std::net::SocketAddrV4], host: &str, port: u16) -> Result<(TcpStream, std::net::SocketAddrV4, String), ()> {
    for &proxy in proxies {
        if let Ok(stream) = socks_connect(proxy, host, port).await {
            return Ok((stream, proxy, host.to_string()));
        }
    }
    if proxies.is_empty() || host.parse::<std::net::IpAddr>().is_ok() { return Err(()); }
    let addrs = tokio::time::timeout(Duration::from_secs(3), crate::ape_net::resolve_host_once(host, port)).await.map_err(|_| ())?.map_err(|_| ())?;
    for ip in addrs.into_iter().filter_map(|addr| match addr.ip() { std::net::IpAddr::V4(ip) => Some(ip), _ => None }).take(8) {
        let address = ip.to_string();
        for &proxy in proxies {
            if let Ok(stream) = socks_connect(proxy, &address, port).await {
                return Ok((stream, proxy, address));
            }
        }
    }
    Err(())
}

struct Ftp { control:BufReader<TcpStream>, peer:SocketAddr, proxy:Option<std::net::SocketAddrV4>, host:String }
impl Ftp {
    async fn connect(host:&str, port:u16)->Result<Self,()> {
        let (stream, proxy, host) = match crate::proxy::request_egress() {
            serial_nat::egress::EgressPolicy::Direct => (
                tokio::time::timeout(IDLE,TcpStream::connect((host,port))).await.map_err(|_|())?.map_err(|_|())?, None, host.to_string()
            ),
            serial_nat::egress::EgressPolicy::Socks5(list) => {
                let (stream, proxy, destination) = socks_connect_pool(&list, host, port).await?;
                (stream, Some(proxy), destination)
            },
            _ => return Err(()),
        };
        let peer=stream.peer_addr().map_err(|_|())?;
        let mut ftp=Self{control:BufReader::new(stream),peer,proxy,host};
        if ftp.reply().await? != 220 {return Err(())} Ok(ftp)
    }
    async fn reply_raw(&mut self)->Result<(u16,String),()> {
        // Bounded multi-line replies. The final line begins with the same code and a space.
        let mut expected=None;
        for _ in 0..100 {
            let mut line=Vec::new();
            let mut limited=(&mut self.control).take(8193);
            let n=tokio::time::timeout(IDLE,limited.read_until(b'\n',&mut line)).await.map_err(|_|())?.map_err(|_|())?;
            if n==0 || n>8192 || !line.ends_with(b"\n") {return Err(())}
            if line.len()<4 || !line[..3].iter().all(u8::is_ascii_digit) { if expected.is_some(){continue} else{return Err(())} }
            let code=((line[0]-b'0') as u16)*100+((line[1]-b'0') as u16)*10+(line[2]-b'0') as u16;
            if (expected.is_none() && line[3]==b' ') || (expected==Some(code) && line[3]==b' ') {
                return Ok((code,String::from_utf8_lossy(&line).into_owned()));
            }
            if expected.is_none() && line[3]==b'-' {expected=Some(code);continue}
        }
        Err(())
    }
    async fn reply(&mut self)->Result<u16,()> {Ok(self.reply_raw().await?.0)}
    async fn command_raw(&mut self, line:&str)->Result<(u16,String),()> {
        if !safe_text(line) {return Err(())}
        tokio::time::timeout(IDLE,self.control.get_mut().write_all(format!("{line}\r\n").as_bytes())).await.map_err(|_|())?.map_err(|_|())?;
        self.reply_raw().await
    }
    async fn command(&mut self,line:&str)->Result<u16,()> {Ok(self.command_raw(line).await?.0)}
    async fn passive(&mut self)->Result<TcpStream,()> {
        // EPSV also works over IPv6. If unavailable, use PASV but ignore its
        // advertised IP: the data socket always goes to the control peer.
        let (code,line)=self.command_raw("EPSV").await?;
        let port=if code==229 {
            let start=line.find('(').ok_or(())?+1;let end=line[start..].find(')').ok_or(())?+start;
            let inside=&line[start..end];let delim=inside.chars().next().ok_or(())?;
            let fields:Vec<&str>=inside.split(delim).collect();
            if fields.len()!=5 || fields[0]!="" || fields[1]!="" || fields[2]!="" || fields[4]!="" {return Err(())}
            fields[3].parse::<u16>().map_err(|_|())?
        } else {
            let (code,line)=self.command_raw("PASV").await?;if code!=227{return Err(())}
            let start=line.find('(').ok_or(())?+1;let end=line[start..].find(')').ok_or(())?+start;
            let nums:Vec<u8>=line[start..end].split(',').map(|x|x.trim().parse::<u8>()).collect::<Result<Vec<_>,_>>().map_err(|_|())?;
            if nums.len()!=6{return Err(())}u16::from(nums[4])*256+u16::from(nums[5])
        };
        if port==0{return Err(())}
        if let Some(proxy)=self.proxy { return socks_connect(proxy,&self.host,port).await; }
        tokio::time::timeout(IDLE,TcpStream::connect(SocketAddr::new(self.peer.ip(),port))).await.map_err(|_|())?.map_err(|_|())
    }
    async fn transfer(&mut self, command:&str, cap:usize)->Result<(u16,Vec<u8>),()> {
        let mut data=self.passive().await?;
        let code=self.command(command).await?;
        if code!=125 && code!=150 {return Ok((code,Vec::new()))}
        let mut out=Vec::new();let mut chunk=[0u8;16384];
        loop {
            let n=tokio::time::timeout(IDLE,data.read(&mut chunk)).await.map_err(|_|())?.map_err(|_|())?;
            if n==0 {break}
            if n>cap.saturating_sub(out.len()) {return Err(())}
            out.extend_from_slice(&chunk[..n]);
        }
        if !matches!(self.reply().await?,226|250) {return Err(())}
        Ok((code,out))
    }
}

fn directory_html(url:&url::Url,listing:&[u8],mode:LinkMode)->Result<String,()> {
    let text=std::str::from_utf8(listing).map_err(|_|())?;
    let mut base=url.clone();base.set_username("").map_err(|_|())?;base.set_password(None).map_err(|_|())?;
    if !base.path().ends_with('/') {let p=format!("{}/",base.path());base.set_path(&p)}
    let mut rows=String::new();
    for (i,line) in text.lines().enumerate() {
        if i>=10000 {return Err(())}
        let name=line.trim_end_matches('\r').rsplit('/').next().unwrap_or("");
        if name.is_empty()||name=="."||name==".."||!safe_text(name){continue}
        let encoded=percent_encoding::utf8_percent_encode(name,percent_encoding::NON_ALPHANUMERIC).to_string();
        let mut href=format!("{}{}",base.as_str(),encoded);
        if mode==LinkMode::WebPortal {href=format!("/_proxy/{href}")}
        rows.push_str(&format!("<a href=\"{}\">{}</a>\r\n",html_escape(&href),html_escape(name)));
    }
    Ok(format!("<!DOCTYPE HTML PUBLIC \"-//W3C//DTD HTML 3.2 Final//EN\"><html><head><title>FTP Directory</title></head><body><h2>FTP Directory of {}</h2><hr><pre>{rows}</pre><hr></body></html>",html_escape(base.as_str())))
}

pub(crate) async fn fetch(url:&url::Url,req:&ParsedRequest,mode:LinkMode)->HttpResponse {
    fetch_at(url,req,mode,21).await
}
async fn fetch_at(url:&url::Url,req:&ParsedRequest,mode:LinkMode,port:u16)->HttpResponse {
    static SEM:std::sync::OnceLock<Arc<tokio::sync::Semaphore>>=std::sync::OnceLock::new();
    let sem=SEM.get_or_init(||Arc::new(tokio::sync::Semaphore::new(4))).clone();
    let Ok(_permit)=sem.try_acquire_owned() else{return error(503,"Service Unavailable","FTP Busy","Too many concurrent FTP transfers; try again.")};
    let Some(host)=url.host_str() else{return error(400,"Bad Request","Invalid FTP URL","Missing host.")};
    let Some(path)=decoded(url.path()) else{return error(400,"Bad Request","Invalid FTP URL","Invalid path.")};
    let Some((user,pass))=credentials(url,req,mode) else{return error(400,"Bad Request","Invalid FTP Login","Invalid FTP credentials.")};
    let Ok(mut ftp)=Ftp::connect(host,port).await else{return error(502,"Bad Gateway","FTP Server Unreachable","Could not connect to the FTP server.")};
    let login=ftp.command(&format!("USER {user}")).await;
    let logged=match login {Ok(230)=>true,Ok(331)=>matches!(ftp.command(&format!("PASS {pass}")).await,Ok(230|202)),_=>false};
    if !logged{return unauthorized()}
    if !matches!(ftp.command("TYPE I").await,Ok(200)) {return error(502,"Bad Gateway","FTP Error","Could not select binary transfer mode.")}
    let is_dir=path.ends_with('/');
    if !is_dir {
        match ftp.transfer(&format!("RETR {path}"),MAX_FILE).await {
            Ok((125|150,data))=>return HttpResponse::ok(ftp_file_mime(&path),data,"ftp-live").with_header("Cache-Control","no-store"),
            Ok((550,_))=>{},
            _=>return error(502,"Bad Gateway","FTP Transfer Failed","The file could not be transferred completely (128 MiB maximum)."),
        }
    }
    if !matches!(ftp.command(&format!("CWD {path}")).await,Ok(250)) {return error(404,"Not Found","FTP Item Not Found","The FTP file or directory was not found or is inaccessible.")}
    match ftp.transfer("NLST",MAX_LIST).await {
        Ok((125|150,data))=>match directory_html(url,&data,mode){Ok(html)=>HttpResponse::ok("text/html; charset=utf-8",html.into_bytes(),"ftp-live").with_header("Cache-Control","no-store"),Err(_)=>error(502,"Bad Gateway","Invalid FTP Listing","The directory listing is too large or not valid UTF-8.")},
        _=>error(502,"Bad Gateway","FTP Directory Failed","The server did not provide a complete directory listing."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use tokio::net::TcpListener;
    use crate::http_wire::TargetKind;
    fn request(url:&str,auth:Option<&str>)->ParsedRequest {
        let mut headers=BTreeMap::new();if let Some(h)=auth {headers.insert("authorization".into(),h.into());}
        ParsedRequest {method:"GET".into(),raw_target:url.into(),version:"HTTP/1.0".into(),headers,body:Vec::new(),target:TargetKind::Origin{path_and_query:"/".into()}}
    }
    async fn server(pasv:bool,truncated:bool)->u16 {
        let listener=TcpListener::bind("127.0.0.1:0").await.unwrap();let port=listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (socket,_)=listener.accept().await.unwrap();let mut io=BufReader::new(socket);
            io.get_mut().write_all(b"220-Welcome\r\n220 Ready\r\n").await.unwrap();
            let mut passive=None;
            loop {
                let mut line=String::new();if io.read_line(&mut line).await.unwrap()==0 {break}
                let cmd=line.trim_end_matches(['\r','\n']);
                let reply=if cmd=="USER tester" {"331 Password\r\n".to_string()}
                else if cmd=="PASS secret" {"230 Welcome\r\n".to_string()}
                else if cmd=="USER anonymous" {"230 Anonymous\r\n".to_string()}
                else if cmd.starts_with("USER ")||cmd.starts_with("PASS ") {"530 Login failed\r\n".to_string()}
                else if cmd=="TYPE I" {"200 Binary\r\n".to_string()}
                else if cmd=="EPSV" && pasv {"500 Unsupported\r\n".to_string()}
                else if cmd=="EPSV" || cmd=="PASV" {
                    let l=TcpListener::bind("127.0.0.1:0").await.unwrap();let p=l.local_addr().unwrap().port();passive=Some(l);
                    if cmd=="EPSV" {format!("229 Entering Extended Passive Mode (|||{p}|)\r\n")}
                    else {format!("227 Entering Passive Mode (203,0,113,9,{},{})\r\n",p/256,p%256)}
                }
                else if cmd=="RETR /file.bin" {
                    io.get_mut().write_all(b"150 Opening\r\n").await.unwrap();
                    let (mut d,_)=passive.take().unwrap().accept().await.unwrap();d.write_all(b"file bytes\0\xff").await.unwrap();drop(d);
                    if truncated {break} "226 Complete\r\n".to_string()
                }
                else if cmd=="RETR /folder" {passive.take();"550 Not a file\r\n".to_string()}
                else if cmd=="CWD /folder" || cmd=="CWD /" {"250 Directory\r\n".to_string()}
                else if cmd=="NLST" {
                    io.get_mut().write_all(b"150 Listing\r\n").await.unwrap();let (mut d,_)=passive.take().unwrap().accept().await.unwrap();
                    d.write_all(b"file name.txt\r\n<unsafe>.txt\r\n").await.unwrap();drop(d);"226 Complete\r\n".to_string()
                } else {"550 Not found\r\n".to_string()};
                io.get_mut().write_all(reply.as_bytes()).await.unwrap();
            }
        });port
    }
    #[tokio::test]
    async fn authenticated_binary_and_safe_epsv_and_pasv_listing() {
        let u=url::Url::parse("ftp://127.0.0.1/file.bin").unwrap();let req=request(u.as_str(),Some("Basic dGVzdGVyOnNlY3JldA=="));
        let r=fetch_at(&u,&req,LinkMode::ForwardProxy,server(false,false).await).await;
        assert_eq!(r.status,200);assert_eq!(r.body,b"file bytes\0\xff");
        let u=url::Url::parse("ftp://127.0.0.1/folder").unwrap();let req=request(u.as_str(),None);
        let r=fetch_at(&u,&req,LinkMode::WebPortal,server(true,false).await).await;
        let text=String::from_utf8(r.body).unwrap();assert_eq!(r.status,200);assert!(text.contains("/_proxy/ftp://127.0.0.1/folder/file%20name%2Etxt"),"{text}");assert!(text.contains("&lt;unsafe&gt;.txt"));assert!(!text.contains("203.0.113.9"));
    }
    #[tokio::test]
    async fn truncated_transfers_do_not_succeed_and_bad_login_challenges() {
        let u=url::Url::parse("ftp://127.0.0.1/file.bin").unwrap();let r=fetch_at(&u,&request(u.as_str(),None),LinkMode::ForwardProxy,server(false,true).await).await;assert_eq!(r.status,502);
        let r=fetch_at(&u,&request(u.as_str(),Some("Basic YmFkOndyb25n")),LinkMode::ForwardProxy,server(false,false).await).await;assert_eq!(r.status,401);assert!(r.extra_headers.iter().any(|(k,_)|k=="WWW-Authenticate"));
    }
    #[test]
    fn credentials_and_command_injection_are_checked() {
        let u=url::Url::parse("ftp://tester:secret@127.0.0.1/").unwrap();assert_eq!(credentials(&u,&request(u.as_str(),None),LinkMode::ForwardProxy),Some(("tester".into(),"secret".into())));
        assert!(decoded("/foo%0d%0aDELE%20bar").is_none());
        assert!(!safe_text("tester\r\nQUIT"));
    }
}

#[cfg(test)]
#[tokio::test]
async fn ftp_socks_transport_roundtrip() {
    let listener=tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy=match listener.local_addr().unwrap(){std::net::SocketAddr::V4(a)=>a,_=>unreachable!()};
    let server=tokio::spawn(async move {
        for port in [21u16,49152] {
            let (mut s,_)=listener.accept().await.unwrap();
            let mut g=[0u8;3];s.read_exact(&mut g).await.unwrap();assert_eq!(g,[5,1,0]);s.write_all(&[5,0]).await.unwrap();
            let mut h=[0u8;5];s.read_exact(&mut h).await.unwrap();assert_eq!(&h[..4],&[5,1,0,3]);
            let mut n=vec![0;h[4] as usize];s.read_exact(&mut n).await.unwrap();assert_eq!(n,b"ftp.invalid");assert_eq!(s.read_u16().await.unwrap(),port);
            s.write_all(&[5,0,0,1,127,0,0,1,0,0]).await.unwrap();s.write_all(b"test").await.unwrap();
        }
    });
    let unavailable = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead = match unavailable.local_addr().unwrap(){std::net::SocketAddr::V4(a)=>a,_=>unreachable!()};
    drop(unavailable);
    for port in [21u16,49152] {
        let (mut s, selected, host)=socks_connect_pool(&[dead, proxy],"ftp.invalid",port).await.unwrap();
        assert_eq!(selected,proxy);
        assert_eq!(host,"ftp.invalid");
        let mut b=[0;4];s.read_exact(&mut b).await.unwrap();assert_eq!(&b,b"test");
    }
    let canary = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    assert!(socks_connect_pool(&[dead], "127.0.0.1", canary.local_addr().unwrap().port()).await.is_err());
    assert!(tokio::time::timeout(Duration::from_millis(100),canary.accept()).await.is_err());
    server.await.unwrap();
}
