//! Native read-only FTP facade for RetroWeb's existing FTP routing, only for
//! private transparent PPP sessions. Both PORT and passive data are bridged.
use std::{collections::{BTreeMap,HashSet}, io, net::{Ipv4Addr, SocketAddr}, sync::{Arc,Mutex}, time::Duration};
use tokio::{io::{AsyncBufReadExt,AsyncReadExt,AsyncWriteExt,BufReader},net::{TcpListener,TcpStream}};
use html5ever::{tendril::StrTendril,tokenizer::{BufferQueue,Tokenizer,TokenizerOpts,Token,TokenSink,TokenSinkResult,TagKind}};
use base64::Engine;
use crate::{config::AppState,html_retro::LinkMode,http_wire::{HttpResponse,ParsedRequest,TargetKind}};

const WAIT:Duration=Duration::from_secs(45);
const FTP_PATH_ENCODE:&percent_encoding::AsciiSet=&percent_encoding::NON_ALPHANUMERIC.remove(b'-').remove(b'.').remove(b'_').remove(b'~');
const GUEST:Ipv4Addr=Ipv4Addr::new(10,3,3,7);

struct Links(Mutex<Vec<String>>);
impl TokenSink for Links {
 type Handle=();
 fn process_token(&mut self, token:Token, _:u64)->TokenSinkResult<()> {
  if let Token::TagToken(tag)=token {if tag.kind==TagKind::StartTag && tag.name.as_ref()=="a" {
   if let Some(attr)=tag.attrs.iter().find(|a|a.name.local.as_ref()=="href") {self.0.lock().unwrap().push(attr.value.to_string());}
  }}TokenSinkResult::Continue
 }
}
fn listing(html:&[u8],base:&url::Url,nlst:bool)->Option<Vec<u8>> {
 if html.len()>2*1024*1024{return None}
 let html=match std::str::from_utf8(html) {Ok(s)=>std::borrow::Cow::Borrowed(s),Err(_)=>encoding_rs::WINDOWS_1252.decode(html).0};
 let sink=Links(Mutex::new(Vec::new()));let mut tok=Tokenizer::new(sink,TokenizerOpts::default());let mut input=BufferQueue::default();input.push_back(StrTendril::from(html.as_ref()));let _=tok.feed(&mut input);tok.end();
 let mut seen=HashSet::new();let mut out=String::new();let basepath=base.path();
 for href in tok.sink.0.lock().unwrap().iter() {
  let Ok(u)=base.join(href) else {continue};
  if u.scheme()!="ftp" || u.host_str()!=base.host_str() || !u.path().starts_with(basepath) {continue}
  let tail=&u.path()[basepath.len()..];let isdir=tail.ends_with('/');let leaf=tail.trim_end_matches('/');
  if leaf.is_empty() || leaf.contains('/') {continue}
  let Ok(name)=percent_encoding::percent_decode_str(leaf).decode_utf8() else {continue};
  if name.is_empty() || name=="." || name==".." || name.bytes().any(|b|b<32 || b==127) || !seen.insert(name.to_string()) {continue}
  if nlst {out.push_str(&format!("{name}\r\n"));} else {out.push_str(&format!("{}r-xr-xr-x 1 ftp ftp {:>12} Jan 01  1998 {name}\r\n",if isdir {'d'} else {'-'},0));}
 }
 Some(out.into_bytes())
}
fn path_url(host:&str,cwd:&str,arg:&str,dir:bool)->Option<url::Url> {
 let base=url::Url::parse(&format!("ftp://{host}{cwd}")).ok()?;
 if arg.bytes().any(|b|b==0 || b==b'\r' || b==b'\n') {return None}
 // FTP commands carry literal filenames, not URL fragments or query strings.
 let encoded=arg.split('/').map(|part|percent_encoding::utf8_percent_encode(part,FTP_PATH_ENCODE).to_string()).collect::<Vec<_>>().join("/");
 let u=if arg.is_empty() {base} else {base.join(&encoded).ok()?};
 if u.host_str()!=Some(host) || u.scheme()!="ftp" {return None}
 let mut u=u;if dir && !u.path().ends_with('/') {let p=format!("{}/",u.path());u.set_path(&p);}Some(u)
}
fn req(url:&url::Url,user:&str,pass:&str)->ParsedRequest {
 let mut headers=BTreeMap::new();
 // Anonymous browsing remains eligible for the shared cache; authenticated
 // sessions are never cached and credentials never go to ProtoWeb.
 if !user.is_empty() && !user.eq_ignore_ascii_case("anonymous") && !user.eq_ignore_ascii_case("ftp") {
  let value=base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"));headers.insert("authorization".to_string(),format!("Basic {value}"));
 }
 ParsedRequest{method:"GET".into(),raw_target:url.to_string(),version:"HTTP/1.0".into(),headers,body:Vec::new(),target:TargetKind::ForwardFtp{host:url.host_str().unwrap_or("").into(),path:url.path().into(),full_url:url.to_string()}}
}
async fn fetch(state:&AppState,url:&url::Url,user:&str,pass:&str)->HttpResponse {
 let response=crate::proxy::route_ftp_over_http(state,url.as_str(),&req(url,user,pass),LinkMode::ForwardProxy).await;
 state.push_log(GUEST.to_string(),"ppp-ftp","GET",url.to_string(),&response.source_tag,response.status,response.body.len(),crate::throttle::ModemProfile::Unlimited).await;
 response
}
enum Data {Passive(TcpListener,u16), Active(u16)}
fn clear_data(data:&mut Option<Data>,bridge:u64,remote:Ipv4Addr) {if let Some(Data::Passive(_,port))=data.take(){serial_nat::ftp_intercept::unregister_passive(bridge,remote,port)} else {*data=None;}}
async fn data_socket(data:Data,bridge:u64,remote:Ipv4Addr)->io::Result<TcpStream> {
 let l=match data {
  Data::Passive(l,port)=>{
   let result=tokio::time::timeout(WAIT,l.accept()).await.map_err(|_|io::Error::new(io::ErrorKind::TimedOut,"FTP data connection timeout"))?.map(|(s,_)|s);
   serial_nat::ftp_intercept::unregister_passive(bridge,remote,port);
   return result;
  },
  Data::Active(port)=>{
   let l=TcpListener::bind((Ipv4Addr::LOCALHOST,0)).await?;
   let SocketAddr::V4(addr)=l.local_addr()? else {return Err(io::Error::other("bad FTP listener address"))};
   serial_nat::ftp_intercept::request_active(bridge,remote,port,addr);l
  }
 };
 tokio::time::timeout(WAIT,l.accept()).await.map_err(|_|io::Error::new(io::ErrorKind::TimedOut,"FTP data connection timeout"))?.map(|(s,_)|s)
}
async fn write_data(mut socket:TcpStream,payload:&[u8])->io::Result<()> {
 let mut sent=0;
 while sent<payload.len() {
  // Limit inactivity, not total duration: a large file over 9600-baud PPP
  // can legitimately take many minutes while still making progress.
  let n=tokio::time::timeout(Duration::from_secs(120),socket.write(&payload[sent..])).await
   .map_err(|_|io::Error::new(io::ErrorKind::TimedOut,"FTP data write idle timeout"))??;
  if n==0{return Err(io::Error::new(io::ErrorKind::WriteZero,"FTP data socket closed"))}sent+=n;
 }
 socket.shutdown().await
}
async fn reply(w:&mut tokio::net::tcp::OwnedWriteHalf,text:&str)->io::Result<()> {w.write_all(text.as_bytes()).await}

pub async fn serve(stream:TcpStream,state:Arc<AppState>,host:String,remote:Ipv4Addr,bridge:u64) {
 let (r,mut w)=stream.into_split();let mut r=BufReader::new(r);let mut cwd="/".to_string();let mut user=String::new();let mut pass=String::new();let mut logged=false;let mut data=None;let mut offset=0usize;
 static LIMIT:std::sync::OnceLock<Arc<tokio::sync::Semaphore>>=std::sync::OnceLock::new();
 let Ok(_permit)=LIMIT.get_or_init(||Arc::new(tokio::sync::Semaphore::new(8))).clone().try_acquire_owned() else {let _=reply(&mut w,"421 FTP gateway busy\r\n").await;return};
 if reply(&mut w,"220 RetroWeb PPP FTP ready\r\n").await.is_err(){return}
 loop {
  let mut line=Vec::new();let read=tokio::time::timeout(Duration::from_secs(300),(&mut r).take(8193).read_until(b'\n',&mut line)).await;
  if !matches!(read,Ok(Ok(n)) if n>0) || line.len()>8192 {break}
  let Ok(line)=std::str::from_utf8(&line) else {break};
  let line=line.trim_end_matches(['\r','\n']);let (command,arg)=line.split_once(' ').unwrap_or((line,""));let cmd=command.to_ascii_uppercase();let arg=arg.trim();
  let response=match cmd.as_str() {
   "USER"=>{user=arg.to_string();pass.clear();logged=false;"331 Password required\r\n".to_string()},
   "PASS"=>{pass=arg.to_string();logged=true;"230 Login accepted\r\n".to_string()},
   "QUIT"=>{let _=reply(&mut w,"221 Goodbye\r\n").await;break},
   "SYST"=>"215 UNIX Type: L8\r\n".into(),
   "FEAT"=>"211-Features\r\n EPSV\r\n REST STREAM\r\n UTF8\r\n211 End\r\n".into(),
   "NOOP"|"OPTS"=>"200 OK\r\n".into(),
   "AUTH"|"PBSZ"|"PROT"=>"502 TLS is not supported on this plain FTP gateway\r\n".into(),
   _ if !logged=>"530 Please login first\r\n".into(),
   "TYPE"=>if matches!(arg.to_ascii_uppercase().as_str(),"I"|"A"|"L 8") {"200 Type set\r\n".into()} else {"504 Unsupported type\r\n".into()},
   "MODE"=>if arg.eq_ignore_ascii_case("S") {"200 Mode set\r\n".into()}else{"504 Unsupported mode\r\n".into()},
   "STRU"=>if arg.eq_ignore_ascii_case("F") {"200 Structure set\r\n".into()}else{"504 Unsupported structure\r\n".into()},
   "PWD"|"XPWD"=>format!("257 \"{}\" is current directory\r\n",percent_encoding::percent_decode_str(&cwd).decode_utf8_lossy().replace('"',"\"\"")),
   "CDUP"|"XCUP"|"CWD"|"XCWD"=>{
    let target=if cmd=="CDUP"||cmd=="XCUP" {"../"} else {arg};
    if let Some(u)=path_url(&host,&cwd,target,true) {let res=fetch(&state,&u,&user,&pass).await;if res.status==200 && res.content_type.to_ascii_lowercase().contains("html") {cwd=u.path().to_string();"250 Directory changed\r\n".into()}else if res.status==401 {"530 FTP login failed\r\n".into()}else{"550 Directory not found\r\n".into()}} else {"550 Invalid directory\r\n".into()}
   },
   "PASV"|"EPSV"=>{
    clear_data(&mut data,bridge,remote);
    match TcpListener::bind((Ipv4Addr::LOCALHOST,0)).await {Ok(l)=>{let port=l.local_addr().unwrap().port();serial_nat::ftp_intercept::register_passive(bridge,remote,port);data=Some(Data::Passive(l,port));if cmd=="EPSV"{format!("229 Entering Extended Passive Mode (|||{port}|)\r\n")}else{let a=remote.octets();format!("227 Entering Passive Mode ({},{},{},{},{},{})\r\n",a[0],a[1],a[2],a[3],port/256,port%256)}},Err(_)=>"425 Cannot open data listener\r\n".into()}
   },
   "PORT"=>{
    clear_data(&mut data,bridge,remote);let values=arg.split(',').map(str::parse::<u8>).collect::<Result<Vec<_>,_>>();
    if let Ok(v)=values {if v.len()==6 && Ipv4Addr::new(v[0],v[1],v[2],v[3])==GUEST {let p=u16::from(v[4])*256+u16::from(v[5]);if p>=1024 {data=Some(Data::Active(p));"200 PORT accepted\r\n".into()}else{"501 Invalid PORT\r\n".into()}}else{"501 PORT must address this PPP guest\r\n".into()}}else{"501 Invalid PORT\r\n".into()}
   },
   "REST"=>match arg.parse::<usize>(){Ok(n)=>{offset=n;"350 Restart position accepted\r\n".into()},Err(_)=>"501 Invalid restart position\r\n".into()},
   "LIST"|"NLST"|"RETR"=>{
    let is_listing=cmd!="RETR";let path=if is_listing && (arg.is_empty()||arg.starts_with('-')) {""} else {arg};
    let Some(u)=path_url(&host,&cwd,path,is_listing) else {if reply(&mut w,"550 Invalid path\r\n").await.is_err(){break}continue};
    if data.is_none() {if reply(&mut w,"425 Use PASV, EPSV or PORT first\r\n").await.is_err(){break}continue}
    let response=fetch(&state,&u,&user,&pass).await;
    if response.status!=200 {let _=reply(&mut w,if response.status==401 {"530 FTP login failed\r\n"} else {"550 File or directory unavailable\r\n"}).await;clear_data(&mut data,bridge,remote);continue}
    let payload=if is_listing {listing(&response.body,&u,cmd=="NLST")}else if offset<=response.body.len(){Some(response.body[offset..].to_vec())}else{None};offset=0;
    let Some(payload)=payload else {let _=reply(&mut w,"550 Invalid transfer\r\n").await;clear_data(&mut data,bridge,remote);continue};
    if reply(&mut w,"150 Opening data connection\r\n").await.is_err(){break}
    let d=data.take().unwrap();
    let result=match data_socket(d,bridge,remote).await {Ok(s)=>write_data(s,&payload).await,Err(e)=>Err(e)};
    if result.is_ok(){"226 Transfer complete\r\n".into()}else{"426 Data transfer failed\r\n".into()}
   },
   "SIZE"=>{if let Some(u)=path_url(&host,&cwd,arg,false){let res=fetch(&state,&u,&user,&pass).await;if res.status==200 {format!("213 {}\r\n",res.body.len())}else{"550 File unavailable\r\n".into()}}else{"550 Invalid path\r\n".into()}},
   _=>"502 Command not implemented; gateway is read-only\r\n".into(),
  };
  if reply(&mut w,&response).await.is_err(){break}
 }
 clear_data(&mut data,bridge,remote);
}

#[cfg(test)] mod tests {
 use super::*;
 #[test] fn listing_only_immediate_same_host_children_and_names_are_safe(){let u=url::Url::parse("ftp://ftp.inode.com/pub/").unwrap();let h=br#"<a href='ftp://ftp.inode.com/pub/games/'>games</a><a href='file%20name.txt'>file</a><a href='../'>parent</a><a href='ftp://elsewhere/pub/x'>bad</a>"#;let t=String::from_utf8(listing(h,&u,false).unwrap()).unwrap();assert!(t.contains("dr-xr-xr-x")&&t.contains("games")&&t.contains("file name.txt")&&!t.contains("parent")&&!t.contains("bad"),"{t}");}
 #[test] fn path_is_safe(){let u=path_url("ftp.example","/pub/","a b#c.zip",false).unwrap();assert_eq!(u.as_str(),"ftp://ftp.example/pub/a%20b%23c.zip");assert!(path_url("ftp.example","/","bad\r\n",false).is_none());}
}
