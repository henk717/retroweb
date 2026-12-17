use std::{fs::File,io::{self,Read,Write},net::Ipv4Addr,time::{Duration,Instant},thread};
use serial_nat::{ppp::PppSession,ip::{build_ipv4_packet,Ipv4Packet,PROTO_UDP,PROTO_TCP},udp::{build_udp_packet,UdpDatagram},tcp::{build_tcp_segment,TcpBuildArgs,TcpSegment,FLAG_SYN,FLAG_ACK,FLAG_PSH,FLAG_FIN,FLAG_RST}};
const SRC:Ipv4Addr=Ipv4Addr::new(10,3,3,7);const DNS:Ipv4Addr=Ipv4Addr::new(10,3,3,1);
struct Flow {dport:u16,sport:u16,seq:u32,ack:u32,connected:bool,active:bool,finished:bool,reset:bool,buf:Vec<u8>}
impl Flow {fn new(sport:u16,dport:u16,active:bool)->Self{Self{sport,dport,seq:1001,ack:0,connected:false,active,finished:false,reset:false,buf:Vec::new()}}}
struct Test<'a>{port:&'a mut File,ppp:&'a mut PppSession,tx:&'a mut Vec<u8>,dst:Ipv4Addr,flows:Vec<Flow>}
impl Test<'_>{
 fn enqueue(&mut self,i:usize,seq:u32,ack:u32,flags:u8,payload:&[u8]){let f=&self.flows[i];let tcp=build_tcp_segment(TcpBuildArgs{src_ip:SRC,dst_ip:self.dst,src_port:f.sport,dst_port:f.dport,seq,ack,flags,window:16384,mss:if flags&FLAG_SYN!=0 {Some(512)} else {None},payload});let ip=build_ipv4_packet(SRC,self.dst,PROTO_TCP,23,64,&tcp);assert!(self.ppp.encode_ipv4_into(&ip,self.tx));}
 fn connect(&mut self,sport:u16,dport:u16)->usize{let i=self.flows.len();self.flows.push(Flow::new(sport,dport,false));self.enqueue(i,1000,0,FLAG_SYN,&[]);self.wait(|s|s.flows[i].connected);i}
 fn add_active(&mut self,sport:u16)->usize{let i=self.flows.len();self.flows.push(Flow::new(sport,20,true));i}
 fn send(&mut self,i:usize,p:&[u8]){let f=&mut self.flows[i];let seq=f.seq;let ack=f.ack;f.seq+=p.len() as u32;self.enqueue(i,seq,ack,FLAG_ACK|FLAG_PSH,p)}
 fn step(&mut self){let now=Instant::now();self.ppp.poll(now,self.tx);if !self.tx.is_empty(){self.port.write_all(self.tx).unwrap();self.tx.clear()}let mut data=[0u8;4096];match self.port.read(&mut data){Ok(n)=>for pkt in self.ppp.feed_bytes(&data[..n],now,self.tx){let Ok(ip)=Ipv4Packet::parse(&pkt) else {continue};if ip.protocol!=PROTO_TCP{continue}let Some(t)=TcpSegment::parse(ip.src,ip.dst,ip.payload) else{continue};let Some(i)=self.flows.iter().position(|f|f.sport==t.dst_port && f.dport==t.src_port) else {continue};if t.flags&FLAG_RST!=0 {self.flows[i].reset=true;continue}
  if !self.flows[i].connected && t.flags&FLAG_SYN!=0 {
   let f=&mut self.flows[i];f.ack=t.seq.wrapping_add(1);let a=f.ack;
   if f.active {let seq=1000;self.enqueue(i,seq,a,FLAG_SYN|FLAG_ACK,&[]);}else {f.connected=true;let seq=f.seq;self.enqueue(i,seq,a,FLAG_ACK,&[]);}
  } else if !self.flows[i].connected && self.flows[i].active && t.flags&FLAG_ACK!=0 {self.flows[i].connected=true;}
  else if self.flows[i].connected && (!t.payload.is_empty() || t.flags&FLAG_FIN!=0){let f=&mut self.flows[i];if t.seq==f.ack {f.buf.extend_from_slice(t.payload);f.ack=f.ack.wrapping_add(t.payload.len() as u32);if t.flags&FLAG_FIN!=0{f.ack=f.ack.wrapping_add(1);f.finished=true}}let seq=f.seq;let ack=f.ack;self.enqueue(i,seq,ack,FLAG_ACK,&[]);}
 },Err(e) if e.kind()==io::ErrorKind::WouldBlock=>thread::sleep(Duration::from_millis(2)),Err(e)=>panic!("{e}")}}
 fn wait(&mut self,p:impl Fn(&Self)->bool){let end=Instant::now()+Duration::from_secs(25);while !p(self){assert!(Instant::now()<end,"PPP FTP timeout; flows {:?}",self.flows.iter().map(|f|(f.sport,f.dport,f.connected,f.finished,String::from_utf8_lossy(&f.buf).to_string())).collect::<Vec<_>>());self.step()}}
 fn line(&mut self,i:usize)->String{self.wait(|s|s.flows[i].buf.windows(2).any(|x|x==b"\r\n"));let f=&mut self.flows[i];let n=f.buf.windows(2).position(|x|x==b"\r\n").unwrap()+2;String::from_utf8(f.buf.drain(..n).collect()).unwrap()}
 fn cmd(&mut self,i:usize,command:&str,expected:&str)->String{self.send(i,format!("{command}\r\n").as_bytes());let line=self.line(i);assert!(line.starts_with(expected),"{command}: {line}");line}
}
pub fn run(port:&mut File,ppp:&mut PppSession,tx:&mut Vec<u8>,active:bool,cache:bool,live:bool,gnu:bool){
 let host=if gnu {"ftp.gnu.org"} else {"ftp.inode.com"};let id=0x4421u16;let mut q=vec![(id>>8)as u8,id as u8,1,0,0,1,0,0,0,0,0,0];for part in host.split('.') {q.push(part.len() as u8);q.extend_from_slice(part.as_bytes())}q.extend_from_slice(&[0,0,1,0,1]);let udp=build_udp_packet(SRC,DNS,40123,53,&q);let ip=build_ipv4_packet(SRC,DNS,PROTO_UDP,id,64,&udp);assert!(ppp.encode_ipv4_into(&ip,tx));let deadline=Instant::now()+Duration::from_secs(20);let dst=loop {assert!(Instant::now()<deadline,"FTP DNS timeout");let now=Instant::now();ppp.poll(now,tx);if !tx.is_empty(){port.write_all(tx).unwrap();tx.clear()}let mut b=[0;4096];match port.read(&mut b){Ok(n)=>{let mut found=None;for packet in ppp.feed_bytes(&b[..n],now,tx){if let Ok(ip)=Ipv4Packet::parse(&packet){if ip.protocol==PROTO_UDP{if let Some(u)=UdpDatagram::parse(ip.src,ip.dst,ip.payload){if u.payload.len()>=16&&u.payload[..2]==q[..2]{let v=u.payload;found=Some(Ipv4Addr::new(v[v.len()-4],v[v.len()-3],v[v.len()-2],v[v.len()-1]));}}}}}if let Some(x)=found{break x}},Err(e) if e.kind()==io::ErrorKind::WouldBlock=>thread::sleep(Duration::from_millis(2)),Err(e)=>panic!("{e}")}};
 assert_eq!(dst.octets()[0],198,"DNS did not synthesize FTP identity: {dst}");let mut t=Test{port,ppp,tx,dst,flows:Vec::new()};let c=t.connect(40117,21);assert!(t.line(c).starts_with("220"));t.cmd(c,"USER anonymous","331");t.cmd(c,"PASS guest@example.com","230");t.cmd(c,"AUTH TLS","502");t.cmd(c,"TYPE I","200");
 let mut checks=if gnu {vec![("LIST",b"README".as_slice()),("RETR README",b"GNU".as_slice())]} else if live {vec![("LIST",b"pub".as_slice()),("RETR /pub/win32/games/half-life/woncomm.lst",b"WON2".as_slice())]} else {vec![("LIST",b"games".as_slice()),("RETR file.bin",b"PPP-FTP-BINARY\0".as_slice())]};
 if cache {checks.extend([("LIST",b"games".as_slice()),("RETR file.bin",b"PPP-FTP-BINARY\0".as_slice())]);}
 for (n,(command,needle)) in checks.into_iter().enumerate() {
  let d=if active {let sport=40555+n as u16;t.cmd(c,&format!("PORT 10,3,3,7,{},{}",sport/256,sport%256),"200");t.add_active(sport)} else {let l=t.cmd(c,"PASV","227");let x=l.split('(').nth(1).unwrap().split(')').next().unwrap().split(',').map(|v|v.parse::<u16>().unwrap()).collect::<Vec<_>>();let dport=x[4]*256+x[5];t.connect(40555+n as u16,dport)};
  t.cmd(c,command,"150");t.wait(|s|s.flows[d].finished);assert!(t.flows[d].buf.windows(needle.len()).any(|x|x==needle),"wrong data {:?}",t.flows[d].buf);assert!(t.line(c).starts_with("226"));
 }
 t.cmd(c,"QUIT","221");println!("PASS: transparent native FTP over PPP {} with listing and binary transfer",if active{"active PORT"}else{"passive PASV"});
}

pub fn run_raw(port:&mut File,ppp:&mut PppSession,tx:&mut Vec<u8>) {let mut t=Test{port,ppp,tx,dst:Ipv4Addr::LOCALHOST,flows:Vec::new()};t.flows.push(Flow::new(40117,21,false));t.enqueue(0,1000,0,FLAG_SYN,&[]);t.wait(|s|s.flows[0].reset||s.flows[0].connected);assert!(t.flows[0].reset,"raw PPP FTP was unexpectedly intercepted");println!("PASS: raw PPP port 21 not intercepted");}

/// Exercise real PPP framing and TCP interception, including BOS redirect and
/// cookie authentication. No external AIM infrastructure is contacted.
pub fn run_aim(port:&mut File,ppp:&mut PppSession,tx:&mut Vec<u8>){
 fn flap(ch:u8,seq:u16,p:&[u8])->Vec<u8>{let mut v=vec![0x2a,ch];v.extend_from_slice(&seq.to_be_bytes());v.extend_from_slice(&(p.len() as u16).to_be_bytes());v.extend_from_slice(p);v}
 fn tlv(t:u16,p:&[u8])->Vec<u8>{let mut v=t.to_be_bytes().to_vec();v.extend_from_slice(&(p.len() as u16).to_be_bytes());v.extend_from_slice(p);v}
 fn read_flap(t:&mut Test<'_>,i:usize)->(u8,Vec<u8>){
  t.wait(|s|{let b=&s.flows[i].buf;b.len()>=6 && b.len()>=6+u16::from_be_bytes([b[4],b[5]])as usize});
  let b=&mut t.flows[i].buf;assert_eq!(b[0],0x2a);let n=6+u16::from_be_bytes([b[4],b[5]])as usize;let packet=b.drain(..n).collect::<Vec<_>>();(packet[1],packet[6..].to_vec())
 }
 // Exercise the real legacy hostname, not just an arbitrary reachable IP.
 let id=0x4a19u16;let mut q=vec![(id>>8)as u8,id as u8,1,0,0,1,0,0,0,0,0,0];for part in "login.oscar.aol.com".split('.') {q.push(part.len() as u8);q.extend_from_slice(part.as_bytes())}q.extend_from_slice(&[0,0,1,0,1]);
 let udp=build_udp_packet(SRC,DNS,40123,53,&q);let ip=build_ipv4_packet(SRC,DNS,PROTO_UDP,id,64,&udp);assert!(ppp.encode_ipv4_into(&ip,tx));let deadline=Instant::now()+Duration::from_secs(20);
 let dst=loop {assert!(Instant::now()<deadline,"AIM hostname DNS timeout");let now=Instant::now();ppp.poll(now,tx);if !tx.is_empty(){port.write_all(tx).unwrap();tx.clear()}let mut b=[0;4096];match port.read(&mut b){Ok(n)=>{let mut found=None;for packet in ppp.feed_bytes(&b[..n],now,tx){if let Ok(ip)=Ipv4Packet::parse(&packet){if ip.protocol==PROTO_UDP{if let Some(u)=UdpDatagram::parse(ip.src,ip.dst,ip.payload){if u.payload.len()>=16&&u.payload[..2]==q[..2]{let v=u.payload;assert_eq!(v[3]&15,0,"AIM DNS error");found=Some(Ipv4Addr::new(v[v.len()-4],v[v.len()-3],v[v.len()-2],v[v.len()-1]));}}}}}if let Some(x)=found{break x}},Err(e) if e.kind()==io::ErrorKind::WouldBlock=>thread::sleep(Duration::from_millis(2)),Err(e)=>panic!("{e}")}};
 let mut t=Test{port,ppp,tx,dst,flows:Vec::new()};let a=t.connect(40117,5190);
 let (ch,hello)=read_flap(&mut t,a);assert_eq!((ch,hello.as_slice()),(1,&[0,0,0,1][..]));
 t.send(a,&flap(1,1,&[0,0,0,1]));
 let mut req=vec![0,0x17,0,6,0,0,0,0,0,1];req.extend(tlv(1,b"ppptest"));t.send(a,&flap(2,2,&req));
 let(ch,packet)=read_flap(&mut t,a);assert_eq!(ch,2);assert_eq!(&packet[..4],&[0,0x17,0,7]);let n=u16::from_be_bytes([packet[10],packet[11]])as usize;let key=&packet[12..12+n];
 let mut input=key.to_vec();input.extend_from_slice(b"aimpass1");input.extend_from_slice(b"AOL Instant Messenger (SM)");let digest=md5::compute(input);
 let mut login=vec![0,0x17,0,2,0,0,0,0,0,2];login.extend(tlv(1,b"ppptest"));login.extend(tlv(0x25,&digest.0));t.send(a,&flap(2,3,&login));
 let(ch,packet)=read_flap(&mut t,a);assert_eq!(ch,2);assert_eq!(&packet[..4],&[0,0x17,0,3]);let reply=&packet[10..];let mut off=0;let mut host=None;let mut cookie=None;while off+4<=reply.len(){let k=u16::from_be_bytes([reply[off],reply[off+1]]);let n=u16::from_be_bytes([reply[off+2],reply[off+3]])as usize;off+=4;assert!(off+n<=reply.len());if k==5{host=Some(reply[off..off+n].to_vec())}if k==6{cookie=Some(reply[off..off+n].to_vec())}off+=n;}
 assert_eq!(host.as_deref(),Some(&b"10.3.3.1:5190"[..]));let cookie=cookie.expect("missing BOS cookie");
 t.dst=Ipv4Addr::new(10,3,3,1);let b=t.connect(40118,5190);assert_eq!(read_flap(&mut t,b).0,1);let mut bos=vec![0,0,0,1];bos.extend(tlv(6,&cookie));t.send(b,&flap(1,1,&bos));let(ch,packet)=read_flap(&mut t,b);assert_eq!(ch,2);assert_eq!(&packet[..4],&[0,1,0,3]);
 println!("PASS: AIM legacy DNS, weak-MD5 authentication and BOS cookie through real PPP port 5190");
}

/// Exercise both AIM web endpoints with real DNS and HTTP through the modem.
pub fn run_aim_web(port:&mut File,ppp:&mut PppSession,tx:&mut Vec<u8>){
 for (n,(host,path,needle)) in [
  ("aimtoday.aol.com","/today/aimtoday.adp?product=9&SN=guest","AIM Today"),
  ("www.aim.com","/redirects/inclient/AIM_UAC.adp?width=120&height=90","RetroWeb"),
 ].into_iter().enumerate(){
  let id=0x4b20u16+n as u16;let mut q=vec![(id>>8)as u8,id as u8,1,0,0,1,0,0,0,0,0,0];for part in host.split('.') {q.push(part.len() as u8);q.extend_from_slice(part.as_bytes())}q.extend_from_slice(&[0,0,1,0,1]);
  let udp=build_udp_packet(SRC,DNS,40223+n as u16,53,&q);let ip=build_ipv4_packet(SRC,DNS,PROTO_UDP,id,64,&udp);assert!(ppp.encode_ipv4_into(&ip,tx));let deadline=Instant::now()+Duration::from_secs(20);
  let dst=loop{assert!(Instant::now()<deadline,"AIM web DNS timeout {host}");let now=Instant::now();ppp.poll(now,tx);if !tx.is_empty(){port.write_all(tx).unwrap();tx.clear()}let mut b=[0;4096];match port.read(&mut b){Ok(n)=>{let mut found=None;for packet in ppp.feed_bytes(&b[..n],now,tx){if let Ok(ip)=Ipv4Packet::parse(&packet){if ip.protocol==PROTO_UDP{if let Some(u)=UdpDatagram::parse(ip.src,ip.dst,ip.payload){if u.payload.len()>=16&&u.payload[..2]==q[..2]{let v=u.payload;assert_eq!(v[3]&15,0,"AIM web DNS error: {host}");found=Some(Ipv4Addr::new(v[v.len()-4],v[v.len()-3],v[v.len()-2],v[v.len()-1]));}}}}}if let Some(x)=found{break x}},Err(e) if e.kind()==io::ErrorKind::WouldBlock=>thread::sleep(Duration::from_millis(2)),Err(e)=>panic!("{e}")}};
  let mut t=Test{port,ppp,tx,dst,flows:Vec::new()};let i=t.connect(40230+n as u16,80);t.send(i,format!("GET {path} HTTP/1.0\r\nHost: {host}\r\nUser-Agent: Mozilla/4.0 (compatible; MSIE 6.0; Windows NT 5.1)\r\nConnection: close\r\n\r\n").as_bytes());
  t.wait(|s|s.flows[i].finished);let response=String::from_utf8_lossy(&t.flows[i].buf);assert!(response.contains(" 200 ") && response.contains(needle),"{host}: {response}");
 }
 println!("PASS: AIM Today and in-client banner through real PPP DNS and HTTP");
}
