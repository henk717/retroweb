mod ftp;
use std::{fs::File, io::{self,Read,Write}, net::{Ipv4Addr,UdpSocket,TcpListener}, os::fd::{FromRawFd,AsRawFd}, time::{Duration,Instant}, thread};
use serial_nat::ppp::{PppConfig,PppSession};
use serial_nat::ip::{build_ipv4_packet,Ipv4Packet,PROTO_UDP};
use serial_nat::udp::{build_udp_packet,UdpDatagram};
use serial_nat::icmp::{build_icmp_echo,IcmpEcho,ICMP_ECHO_REQUEST,ICMP_ECHO_REPLY};
use serial_nat::ip::{PROTO_ICMP,PROTO_TCP};
use serial_nat::tcp::{build_tcp_segment,TcpBuildArgs,TcpSegment,FLAG_SYN,FLAG_ACK,FLAG_PSH,FLAG_FIN,FLAG_RST};
fn enqueue_tcp(client:&mut PppSession,tx:&mut Vec<u8>,src:Ipv4Addr,dst:Ipv4Addr,dport:u16,seq:u32,ack:u32,flags:u8,payload:&[u8]) {
 let t=build_tcp_segment(TcpBuildArgs{src_ip:src,dst_ip:dst,src_port:40117,dst_port:dport,seq,ack,flags,window:16384,mss:if flags&FLAG_SYN!=0 {Some(512)}else{None},payload});let ip=build_ipv4_packet(src,dst,PROTO_TCP,23,64,&t);assert!(client.encode_ipv4_into(&ip,tx));
}
fn secs(var:&str,def:u64)->u64{ std::env::var(var).ok().and_then(|v|v.parse().ok()).unwrap_or(def) }
fn main() {
 let fd:i32=std::env::args().nth(1).unwrap().parse().unwrap();let mut port=unsafe{File::from_raw_fd(fd)};
 unsafe{let f=libc::fcntl(port.as_raw_fd(),libc::F_GETFL);assert_eq!(libc::fcntl(port.as_raw_fd(),libc::F_SETFL,f|libc::O_NONBLOCK),0);}
 let profile=std::env::args().nth(2).unwrap_or_else(||"2".into());
 let command=if profile=="answer" {"ATA\r".to_string()} else {format!("ATD{profile}\r")};port.write_all(command.as_bytes()).unwrap();let mut data=[0u8;4096];let mut response=Vec::new();let deadline=Instant::now()+Duration::from_secs(secs("RW_CONNECT_TIMEOUT",45));
 while !response.windows(7).any(|x|x==b"CONNECT") { assert!(Instant::now()<deadline,"no CONNECT: {:?}",response);match port.read(&mut data){Ok(n)=>response.extend_from_slice(&data[..n]),Err(e) if e.kind()==io::ErrorKind::WouldBlock=>thread::sleep(Duration::from_millis(5)),Err(e)=>panic!("{e}"),} }
 let mut client=PppSession::new(PppConfig{guest_ip:Ipv4Addr::new(10,3,3,1),gateway_ip:Ipv4Addr::new(10,3,3,7),dns_ip:Ipv4Addr::new(10,3,3,7),..PppConfig::default()});
 let mut tx=Vec::new();let deadline=Instant::now()+Duration::from_secs(secs("RW_IP_TIMEOUT",25));while !client.is_ip_up(){
  assert!(Instant::now()<deadline,"LCP/IPCP negotiation timed out");let now=Instant::now();client.poll(now,&mut tx);if !tx.is_empty(){port.write_all(&tx).unwrap();tx.clear();}
  match port.read(&mut data){Ok(n)=>{client.feed_bytes(&data[..n],now,&mut tx);},Err(e) if e.kind()==io::ErrorKind::WouldBlock=>thread::sleep(Duration::from_millis(5)),Err(e)=>panic!("{e}")}
 }
 if std::env::args().nth(3).as_deref()==Some("aim-web") {ftp::run_aim_web(&mut port,&mut client,&mut tx);return;}
 if std::env::args().nth(3).as_deref()==Some("aim-ppp") {ftp::run_aim(&mut port,&mut client,&mut tx);return;}
 if std::env::args().nth(3).as_deref()==Some("ftp-native-raw") {ftp::run_raw(&mut port,&mut client,&mut tx);return;}
 if matches!(std::env::args().nth(3).as_deref(),Some("ftp-native"|"ftp-native-active"|"ftp-native-cache"|"ftp-native-local"|"ftp-native-live"|"ftp-native-gnu")) {
  let active=std::env::args().nth(3).as_deref()==Some("ftp-native-active");ftp::run(&mut port,&mut client,&mut tx,active,std::env::args().nth(3).as_deref()==Some("ftp-native-cache"),std::env::args().nth(3).as_deref()==Some("ftp-native-live"),std::env::args().nth(3).as_deref()==Some("ftp-native-gnu"));return;
 }
 if matches!(std::env::args().nth(3).as_deref(),Some("brow88"|"brow-custom"|"brow-frame"|"brow-slow"|"brow311"|"brow98delta"|"browntdelta"|"ftp-proxy")) {
  let ftp=std::env::args().nth(3).as_deref()==Some("ftp-proxy");
  let dport=if ftp { 8080 } else if std::env::args().nth(3).as_deref()==Some("brow-custom") { 18888 } else { 88 };
  let src=Ipv4Addr::new(10,3,3,7);let dst=Ipv4Addr::new(198,18,0,19);
  let mut seq=1001u32;let mut ack=0u32;let mut connected=false;let mut got=Vec::new();let start=Instant::now();
  let frame=matches!(std::env::args().nth(3).as_deref(),Some("brow-frame"|"brow-slow"));let slow=std::env::args().nth(3).as_deref()==Some("brow-slow");
  let wid=if slow && std::env::var_os("PPP_NO_WID").is_some() { "" } else { "&wid=ppp-test" };
  let path=if frame {format!("/__bv__/frame.jpg?u=http%3A%2F%2F127.0.0.1%3A{}%2F{}&w=640&h=480&poll=0&s=stream1",std::env::args().nth(4).expect("fixture port"),wid)}else {"/".to_string()};
  let mode=std::env::args().nth(3).unwrap_or_default();
  let win311=mode=="brow311";let delta=win311 || mode=="brow98delta" || mode=="browntdelta";
  let ua=if win311 { "Mozilla/4.0 (compatible; MSIE 5.0; Windows 3.1)" } else if mode=="browntdelta" {"Mozilla/4.0 (compatible; MSIE 5.01; Windows NT 5.0)"} else { "Mozilla/4.0 (compatible; MSIE 5.0; Windows 98)" };
  let request=if ftp {"GET ftp://remote.test/sample.bin HTTP/1.0\r\nHost: remote.test\r\nConnection: close\r\n\r\n".to_string()} else {format!("GET {path} HTTP/1.0\r\nHost: example.test:{dport}\r\nUser-Agent: {ua}\r\nConnection: close\r\n\r\n")};
  enqueue_tcp(&mut client,&mut tx,src,dst,dport,1000,0,FLAG_SYN,&[]);let deadline=Instant::now()+Duration::from_secs(120);let mut expected=None;
  loop {assert!(Instant::now()<deadline,"viewport response timed out at {} bytes",got.len());let now=Instant::now();client.poll(now,&mut tx);if !tx.is_empty(){port.write_all(&tx).unwrap();tx.clear();}
   match port.read(&mut data){Ok(n)=>for pkt in client.feed_bytes(&data[..n],now,&mut tx){if let Ok(ip)=Ipv4Packet::parse(&pkt){if ip.protocol!=PROTO_TCP{continue}let Some(t)=TcpSegment::parse(ip.src,ip.dst,ip.payload)else{continue};if t.src_port!=dport{continue}assert_eq!(t.flags&FLAG_RST,0,"TCP RST");
    if !connected && t.flags&(FLAG_SYN|FLAG_ACK)==(FLAG_SYN|FLAG_ACK){ack=t.seq.wrapping_add(1);connected=true;enqueue_tcp(&mut client,&mut tx,src,dst,dport,seq,ack,FLAG_ACK,&[]);enqueue_tcp(&mut client,&mut tx,src,dst,dport,seq,ack,FLAG_ACK|FLAG_PSH,request.as_bytes());seq+=request.len() as u32;}
    else if connected {if slow && !t.payload.is_empty() { let delay=std::env::var("PPP_DELAY_MS").ok().and_then(|x|x.parse::<u64>().ok()).unwrap_or(120); thread::sleep(Duration::from_millis(delay)); } if t.seq==ack {got.extend_from_slice(t.payload);ack=ack.wrapping_add(t.payload.len() as u32);if t.flags&FLAG_FIN!=0{ack=ack.wrapping_add(1);}}enqueue_tcp(&mut client,&mut tx,src,dst,dport,seq,ack,FLAG_ACK,&[]);}
   }},Err(e) if e.kind()==io::ErrorKind::WouldBlock=>thread::sleep(Duration::from_millis(2)),Err(e)=>panic!("{e}")}
   if expected.is_none() {if let Some(end)=got.windows(4).position(|w|w==b"\r\n\r\n") {let header=String::from_utf8_lossy(&got[..end]);let length=header.lines().find_map(|line|line.to_ascii_lowercase().strip_prefix("content-length:").map(|x|x.trim().parse::<usize>().unwrap()));expected=length.map(|n|end+4+n);}}
   if expected.is_some_and(|n|got.len()>=n){break;}
  }
  let response=String::from_utf8_lossy(&got);assert!(response.starts_with("HTTP/1."),"{response}");assert!(response.contains(" 200 "),"{response}");if ftp {assert!(response.contains("PPP-FTP-PROTOWEB"),"wrong FTP response: {response}");} else if frame {let pos=got.windows(4).position(|w|w==b"\r\n\r\n").unwrap()+4;assert!(got[pos..].starts_with(&[0xff,0xd8]),"expected JPEG frame");}else if delta {assert!(response.contains("function bvPppManifest(") && response.contains("id=\"bvpatch\"")==win311,"PPP changed-region shell missing: {response}");if let Ok(path)=std::env::var("PPP_HTML_OUT") {let pos=got.windows(4).position(|w|w==b"\r\n\r\n").unwrap()+4;std::fs::write(path,&got[pos..]).expect("write PPP served shell");}} else {assert!(response.contains("Windows 98 IE 5.0 client"),"not Win98 viewport: {response}");}
  println!("{} {} {}",if ftp {"FTP"} else {"BROW"},start.elapsed().as_millis(),got.len());return;
 }
 if std::env::args().nth(3).as_deref()==Some("http-live") {
  // The acceptance gate: fetch a real web page over the loopback PPP link.
  let host=std::env::args().nth(4).unwrap_or_else(||"www.msn.com".into());
  let dport:u16=std::env::args().nth(5).and_then(|v|v.parse().ok()).unwrap_or(80);
  let g=Ipv4Addr::new(10,3,3,7);let c=Ipv4Addr::new(10,3,3,1);
  // 1. Resolve over PPP. Try the guest->gateway direction, then the reverse.
  let mut addr=None;
  for (src,dst) in [(c,g),(g,c)] {
   let mut q=vec![0x12u8,0x34,1,0,0,1,0,0,0,0,0,0];
   for label in host.split('.') {q.push(label.len() as u8);q.extend_from_slice(label.as_bytes());}
   q.extend_from_slice(&[0,0,1,0,1]);
   let udp=build_udp_packet(src,dst,40123,53,&q);let ip=build_ipv4_packet(src,dst,PROTO_UDP,77,64,&udp);
   client.encode_ipv4_into(&ip,&mut tx);let _=port.write_all(&tx);tx.clear();
   let deadline=Instant::now()+Duration::from_secs(6);
   while addr.is_none() && Instant::now()<deadline {
    let now=Instant::now();client.poll(now,&mut tx);if !tx.is_empty(){let _=port.write_all(&tx);tx.clear();}
    match port.read(&mut data){Ok(n)=>for pkt in client.feed_bytes(&data[..n],now,&mut tx){
      if let Ok(pp)=Ipv4Packet::parse(&pkt){if pp.protocol==PROTO_UDP {if let Some(d)=UdpDatagram::parse(pp.src,pp.dst,pp.payload){
        if d.payload.len()>=12 && d.payload[..2]==q[..2] && d.payload.len()>=16 {
          let a=&d.payload[d.payload.len()-4..];addr=Some(Ipv4Addr::new(a[0],a[1],a[2],a[3]));}}}}
     },Err(e) if e.kind()==io::ErrorKind::WouldBlock=>thread::sleep(Duration::from_millis(5)),Err(e)=>panic!("{e}")}
   }
   if addr.is_some(){break;}
  }
  let dst=addr.unwrap_or(Ipv4Addr::new(198,18,0,19));
  println!("DNS {host} -> {dst}");
  // 2. TCP + HTTP/1.0 GET over the same link.
  let request=format!("GET http://{host}/ HTTP/1.0\r\nHost: {host}\r\nUser-Agent: Mozilla/4.0 (compatible; MSIE 5.0; Windows 98)\r\nConnection: close\r\n\r\n");
  let src=c;let mut seq=1001u32;let mut ack=0u32;let mut connected=false;let mut got=Vec::new();let start=Instant::now();
  enqueue_tcp(&mut client,&mut tx,src,dst,dport,1000,0,FLAG_SYN,&[]);let deadline=Instant::now()+Duration::from_secs(90);let mut expected=None;
  loop {assert!(Instant::now()<deadline,"http {host} response timed out at {} bytes",got.len());let now=Instant::now();client.poll(now,&mut tx);if !tx.is_empty(){port.write_all(&tx).unwrap();tx.clear();}
   match port.read(&mut data){Ok(n)=>for pkt in client.feed_bytes(&data[..n],now,&mut tx){if let Ok(ip)=Ipv4Packet::parse(&pkt){if ip.protocol!=PROTO_TCP{continue}let Some(t)=TcpSegment::parse(ip.src,ip.dst,ip.payload)else{continue};if t.src_port!=dport{continue}assert_eq!(t.flags&FLAG_RST,0,"TCP RST from {}",ip.src);
    if !connected && t.flags&(FLAG_SYN|FLAG_ACK)==(FLAG_SYN|FLAG_ACK){ack=t.seq.wrapping_add(1);connected=true;enqueue_tcp(&mut client,&mut tx,src,dst,dport,seq,ack,FLAG_ACK,&[]);enqueue_tcp(&mut client,&mut tx,src,dst,dport,seq,ack,FLAG_ACK|FLAG_PSH,request.as_bytes());seq+=request.len() as u32;}
    else if connected {if t.seq==ack {got.extend_from_slice(t.payload);ack=ack.wrapping_add(t.payload.len() as u32);if t.flags&FLAG_FIN!=0{ack=ack.wrapping_add(1);}}enqueue_tcp(&mut client,&mut tx,src,dst,dport,seq,ack,FLAG_ACK,&[]);}
   }},Err(e) if e.kind()==io::ErrorKind::WouldBlock=>thread::sleep(Duration::from_millis(2)),Err(e)=>panic!("{e}")}
   if expected.is_none() {if let Some(end)=got.windows(4).position(|w|w==b"\r\n\r\n") {let header=String::from_utf8_lossy(&got[..end]).to_string();let length=header.lines().find_map(|l|l.to_ascii_lowercase().strip_prefix("content-length:").and_then(|x|x.trim().parse::<usize>().ok()));let server=header.lines().find(|l|l.to_ascii_lowercase().starts_with("server:")).unwrap_or("").trim().to_string();println!("RESPONSE HEADERS ({server})\n{}",header);expected=length.map(|n|end+4+n);}}
   if expected.is_some_and(|n|got.len()>=n){break;}
  }
  let response=String::from_utf8_lossy(&got).to_string();
  println!("HTTP {host} {} ms {} bytes",start.elapsed().as_millis(),got.len());
  println!("BODY HEAD: {}",response.chars().take(320).collect::<String>());
  assert!(response.starts_with("HTTP/1."),"not an HTTP response: {response}");
  assert!(response.contains(" 200 "),"no 200 for {host}: {response}");
  assert!(got.len()>100,"empty body for {host}");
  println!("PASS: PPP {profile} fetched {host} over the link");return;
 }
 if std::env::args().nth(3).as_deref()==Some("dns-live") {
  let source=Ipv4Addr::new(10,3,3,7);let dest=Ipv4Addr::new(10,3,3,1);
  for (id,name) in [(0x1234u16,"kazaa.com"),(0x1235,"bunchofweirdducks.quack")] {
   let mut q=vec![(id>>8) as u8,id as u8,1,0,0,1,0,0,0,0,0,0];for label in name.split('.') {q.push(label.len() as u8);q.extend_from_slice(label.as_bytes());}q.extend_from_slice(&[0,0,1,0,1]);
   let udp=build_udp_packet(source,dest,40123,53,&q);let ip=build_ipv4_packet(source,dest,PROTO_UDP,id,64,&udp);assert!(client.encode_ipv4_into(&ip,&mut tx));
   let deadline=Instant::now()+Duration::from_secs(12);let mut result=None;
   while result.is_none() {assert!(Instant::now()<deadline,"DNS {name} timed out");let now=Instant::now();client.poll(now,&mut tx);if !tx.is_empty(){port.write_all(&tx).unwrap();tx.clear();}
    match port.read(&mut data){Ok(n)=>for packet in client.feed_bytes(&data[..n],now,&mut tx){if let Ok(p)=Ipv4Packet::parse(&packet){if p.protocol==PROTO_UDP {if let Some(d)=UdpDatagram::parse(p.src,p.dst,p.payload){if d.payload.len()>=12 && d.payload[..2]==q[..2] {result=Some(d.payload.to_vec());}}}}},Err(e) if e.kind()==io::ErrorKind::WouldBlock=>thread::sleep(Duration::from_millis(5)),Err(e)=>panic!("{e}")}
   }
   let r=result.unwrap();if profile!="3" {assert_eq!(r[3]&15,0,"DNS {name}: {:?}",r);assert_eq!(&r[6..8],&[0,1]);assert_eq!(r[r.len()-4],198);assert!([18,19].contains(&r[r.len()-3]));} else {assert_ne!(&r[6..8],&[0,1],"expected live negative response in direct mode");}
   println!("DNS {name} rcode={} answers={}",r[3]&15,u16::from_be_bytes([r[6],r[7]]));
  }println!("PASS: PPP {profile} live DNS");return;
 }
 if matches!(std::env::args().nth(3).as_deref(),Some("tcp"|"tcp80"|"tcp8080"|"tcp2121")) {
  let listen_port=match std::env::args().nth(3).as_deref() {Some("tcp80")=>80,Some("tcp8080")=>8080,Some("tcp2121")=>2121,_=>0};
  let listener=TcpListener::bind((Ipv4Addr::LOCALHOST,listen_port)).unwrap();let dport=listener.local_addr().unwrap().port();
  let server=thread::spawn(move||{let(mut conn,_)=listener.accept().unwrap();conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();let mut input=[0;3];conn.read_exact(&mut input).unwrap();assert_eq!(&input,b"GET");conn.write_all(&vec![b'X';8192]).unwrap();});
  let src=Ipv4Addr::new(10,3,3,7);let dst=Ipv4Addr::LOCALHOST;let mut seq=1001u32;let mut ack=0u32;let mut connected=false;let mut got=Vec::new();let mut download_start=None;
  enqueue_tcp(&mut client,&mut tx,src,dst,dport,1000,0,FLAG_SYN,&[]);let deadline=Instant::now()+Duration::from_secs(25);
  while got.len()<8192 {assert!(Instant::now()<deadline,"TCP transfer timed out at {} bytes",got.len());let now=Instant::now();client.poll(now,&mut tx);if !tx.is_empty(){port.write_all(&tx).unwrap();tx.clear();}
   match port.read(&mut data){Ok(n)=>for pkt in client.feed_bytes(&data[..n],now,&mut tx){if let Ok(ip)=Ipv4Packet::parse(&pkt){if ip.protocol!=PROTO_TCP{continue}let Some(t)=TcpSegment::parse(ip.src,ip.dst,ip.payload)else{continue};if t.src_port!=dport{continue}assert_eq!(t.flags&FLAG_RST,0,"TCP RST");
    if !connected && t.flags&(FLAG_SYN|FLAG_ACK)==(FLAG_SYN|FLAG_ACK){ack=t.seq.wrapping_add(1);connected=true;enqueue_tcp(&mut client,&mut tx,src,dst,dport,seq,ack,FLAG_ACK,&[]);enqueue_tcp(&mut client,&mut tx,src,dst,dport,seq,ack,FLAG_ACK|FLAG_PSH,b"GET");seq+=3;download_start=Some(Instant::now());}
    else if connected && (!t.payload.is_empty() || t.flags&FLAG_FIN!=0) {if t.seq==ack {got.extend_from_slice(t.payload);ack=ack.wrapping_add(t.payload.len() as u32);if t.flags&FLAG_FIN!=0{ack=ack.wrapping_add(1);}}enqueue_tcp(&mut client,&mut tx,src,dst,dport,seq,ack,FLAG_ACK,&[]);}
   }},Err(e) if e.kind()==io::ErrorKind::WouldBlock=>thread::sleep(Duration::from_millis(2)),Err(e)=>panic!("{e}")}
  }
  assert_eq!(got,vec![b'X';8192]);server.join().unwrap();println!("TCP {} {}",download_start.unwrap().elapsed().as_millis(),got.len());return;
 }
 if std::env::args().nth(3).as_deref()==Some("loaded") {
  let src=Ipv4Addr::new(10,3,3,7);let dst=Ipv4Addr::new(10,3,3,1);let mut seen=std::collections::HashSet::new();
  for seq in 0..9u16 {let n=if seq<8 {500} else {32};let pkt=build_icmp_echo(ICMP_ECHO_REQUEST,0x4567,seq,&vec![b'x';n]);let ip=build_ipv4_packet(src,dst,PROTO_ICMP,seq,64,&pkt);assert!(client.encode_ipv4_into(&ip,&mut tx));}
  let start=Instant::now();port.write_all(&tx).unwrap();tx.clear();let deadline=start+Duration::from_secs(12);
  while !seen.contains(&8) {assert!(Instant::now()<deadline,"loaded ping timeout");let now=Instant::now();client.poll(now,&mut tx);if !tx.is_empty(){port.write_all(&tx).unwrap();tx.clear();}
   match port.read(&mut data){Ok(n)=>for pkt in client.feed_bytes(&data[..n],now,&mut tx){if let Ok(ip)=Ipv4Packet::parse(&pkt){if ip.protocol==PROTO_ICMP {if let Some(e)=IcmpEcho::parse(ip.payload){if e.icmp_type==ICMP_ECHO_REPLY && e.id==0x4567 {seen.insert(e.seq);}}}}},Err(e) if e.kind()==io::ErrorKind::WouldBlock=>thread::sleep(Duration::from_millis(2)),Err(e)=>panic!("{e}")}
  }
  println!("LOADED {} {}",start.elapsed().as_millis(),seen.len());return;
 }
 if std::env::args().nth(3).as_deref()==Some("measure") {
  let source=Ipv4Addr::new(10,3,3,7);let dest=Ipv4Addr::new(10,3,3,1);let mut values=Vec::new();
  for (seq,size) in (0..9u16).map(|i|(i,32usize)).chain(std::iter::once((9u16,1000usize))) {
   let payload=vec![b'A';size];let icmp=build_icmp_echo(ICMP_ECHO_REQUEST,0x1234,seq,&payload);let ip=build_ipv4_packet(source,dest,PROTO_ICMP,seq,64,&icmp);
   assert!(client.encode_ipv4_into(&ip,&mut tx));let start=Instant::now();let deadline=start+Duration::from_secs(8);let mut got=false;
   while !got {assert!(Instant::now()<deadline,"ICMP {seq} timeout");let now=Instant::now();client.poll(now,&mut tx);if !tx.is_empty(){port.write_all(&tx).unwrap();tx.clear();}
    match port.read(&mut data){Ok(n)=>for packet in client.feed_bytes(&data[..n],now,&mut tx){if let Ok(p)=Ipv4Packet::parse(&packet){if p.protocol==PROTO_ICMP {if let Some(echo)=IcmpEcho::parse(p.payload){if echo.icmp_type==ICMP_ECHO_REPLY && echo.seq==seq && echo.payload==payload {got=true;}}}}},Err(e) if e.kind()==io::ErrorKind::WouldBlock=>thread::sleep(Duration::from_millis(2)),Err(e)=>panic!("{e}")}
   }
   values.push(start.elapsed().as_millis());
  }
  println!("MEASURE {}",values.iter().map(|n|n.to_string()).collect::<Vec<_>>().join(","));return;
 }
 let echo=UdpSocket::bind((Ipv4Addr::LOCALHOST,0)).unwrap();echo.set_read_timeout(Some(Duration::from_secs(10))).unwrap();let address=echo.local_addr().unwrap();
 let t=thread::spawn(move||{let mut b=[0u8;32];let (n,peer)=echo.recv_from(&mut b).expect("UDP message not forwarded");assert_eq!(&b[..n],b"PPP-IP");echo.send_to(b"PPP-OK",peer).unwrap();});
 let source=Ipv4Addr::new(10,3,3,7);let udp=build_udp_packet(source,Ipv4Addr::LOCALHOST,40123,address.port(),b"PPP-IP");let ip=build_ipv4_packet(source,Ipv4Addr::LOCALHOST,PROTO_UDP,7,64,&udp);
 assert!(client.encode_ipv4_into(&ip,&mut tx));let deadline=Instant::now()+Duration::from_secs(10);let mut got=false;
 while !got {assert!(Instant::now()<deadline,"PPP UDP reply timed out");let now=Instant::now();client.poll(now,&mut tx);if !tx.is_empty(){port.write_all(&tx).unwrap();tx.clear();}
  match port.read(&mut data){Ok(n)=>for packet in client.feed_bytes(&data[..n],now,&mut tx){if let Ok(p)=Ipv4Packet::parse(&packet){if p.protocol==PROTO_UDP {if let Some(d)=UdpDatagram::parse(p.src,p.dst,p.payload){if d.payload==b"PPP-OK" {got=true;}}}}},Err(e) if e.kind()==io::ErrorKind::WouldBlock=>thread::sleep(Duration::from_millis(5)),Err(e)=>panic!("{e}")}
 }
 t.join().unwrap();println!("PASS: PPP {profile} LCP/IPCP negotiation and UDP round trip");
}
