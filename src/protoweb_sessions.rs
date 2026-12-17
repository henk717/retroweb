//! In-memory, client-scoped ProtoWeb host discovery. HTTP has no reliable
//! browser-close signal, so IP + User-Agent and a 30-minute idle expiry are an
//! approximation of a browsing session. Nothing is persisted or sent upstream.
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration,Instant};
use tokio::sync::Mutex;

const IDLE:Duration=Duration::from_secs(30*60);
const MAX_ENTRIES:usize=4096;
#[derive(Clone,Copy,PartialEq,Eq)] pub(crate) enum Status {Unknown,Present,Missing,ArchiveRedirect}
struct Entry {status:Status,used:Instant,gate:Arc<Mutex<()>>}
#[derive(Default)] pub(crate) struct Sessions { entries:Mutex<HashMap<String,Entry>> }
impl Sessions {
 fn key(peer:&str,ua:Option<&str>,upstream:&str,host:&str)->String {
  let ip=peer.parse::<SocketAddr>().map(|a|a.ip().to_string()).unwrap_or_else(|_|peer.to_string());
  format!("{}\n{}\n{}\n{}",ip,ua.unwrap_or("").chars().take(512).collect::<String>(),upstream.trim().to_ascii_lowercase(),host.trim_end_matches('.').to_ascii_lowercase())
 }
 pub(crate) async fn lookup(&self,peer:&str,ua:Option<&str>,upstream:&str,host:&str)->(Status,Arc<Mutex<()>>) {
  let key=Self::key(peer,ua,upstream,host);let now=Instant::now();let mut entries=self.entries.lock().await;
  entries.retain(|_,v|now.duration_since(v.used)<IDLE);
  if entries.len()>=MAX_ENTRIES && !entries.contains_key(&key) {
   if let Some(oldest)=entries.iter().min_by_key(|(_,v)|v.used).map(|(k,_)|k.clone()){entries.remove(&oldest);}
  }
  let entry=entries.entry(key).or_insert_with(||Entry{status:Status::Unknown,used:now,gate:Arc::new(Mutex::new(()))});entry.used=now;(entry.status,entry.gate.clone())
 }
 pub(crate) async fn set(&self,peer:&str,ua:Option<&str>,upstream:&str,host:&str,status:Status) {
  let key=Self::key(peer,ua,upstream,host);let mut entries=self.entries.lock().await;
  let e=entries.entry(key).or_insert_with(||Entry{status:Status::Unknown,used:Instant::now(),gate:Arc::new(Mutex::new(()))});e.status=status;e.used=Instant::now();
 }
}

// Browser-scoped document provenance for form submissions. This is necessarily
// approximate (HTTP has no browser instance ID); Referer gives an exact page
// when available. The host fallback handles older browsers that omit it.
#[derive(Default)]
pub(crate) struct DocumentSources { entries: Mutex<HashMap<String, (bool, Instant)>> }
impl DocumentSources {
 fn session(peer:&str,ua:Option<&str>,portal:bool)->String {
  let ip=peer.parse::<SocketAddr>().map(|a|a.ip().to_string()).unwrap_or_else(|_|peer.to_string());
  format!("{}\n{}\n{}", ip, ua.unwrap_or("").chars().take(512).collect::<String>(), portal)
 }
 fn normalized(raw:&str)->Option<(String,String)> {
  let mut u=url::Url::parse(raw).ok()?;
  if !matches!(u.scheme(),"http"|"https") || !u.username().is_empty() || u.password().is_some() { return None; }
  let host=u.host_str()?.to_ascii_lowercase();u.set_fragment(None);Some((u.to_string(),host))
 }
 pub(crate) async fn record(&self,peer:&str,ua:Option<&str>,portal:bool,url:&str,archive:bool) {
  let Some((url,host))=Self::normalized(url) else {return;};
  let session=Self::session(peer,ua,portal);let now=Instant::now();let mut entries=self.entries.lock().await;
  entries.retain(|_,(_,used)|now.duration_since(*used)<IDLE);
  while entries.len()>MAX_ENTRIES.saturating_sub(2) {
   if let Some(key)=entries.iter().min_by_key(|(_,(_,used))|*used).map(|(k,_)|k.clone()){entries.remove(&key);} else {break;}
  }
  entries.insert(format!("{session}\nurl\n{url}"),(archive,now));
  entries.insert(format!("{session}\nhost\n{host}"),(archive,now));
 }
 pub(crate) async fn from_archive(&self,peer:&str,ua:Option<&str>,portal:bool,referer:Option<&str>,target_host:&str)->bool {
  let session=Self::session(peer,ua,portal);let now=Instant::now();let mut entries=self.entries.lock().await;
  entries.retain(|_,(_,used)|now.duration_since(*used)<IDLE);
  let key=if let Some(referrer)=referer {
   let Some((url,_))=Self::normalized(referrer) else {return false;};
   format!("{session}\nurl\n{url}")
  } else {format!("{session}\nhost\n{}",target_host.trim_end_matches('.').to_ascii_lowercase())};
  entries.get_mut(&key).map(|(archive,used)|{*used=now;*archive}).unwrap_or(false)
 }
}
