//! Bounded, disk-backed full-text search over publicly cached HTML.
//!
//! SQLite FTS5 is contentless: original page text is never stored in the index.
//! Each scan is streamed and old entries are reconciled only after a complete scan.
use std::{collections::{HashSet,HashMap}, fs, io::{Read, Cursor}, path::{Path,PathBuf}, sync::{Arc,atomic::{AtomicBool,AtomicU64,Ordering},mpsc::{self,SyncSender,Receiver}}, time::{Duration,SystemTime,UNIX_EPOCH}};
use anyhow::{Context,Result};
use sha2::{Digest,Sha256};
use rusqlite::{params,Connection,OptionalExtension};
use html5ever::{tendril::StrTendril,tokenizer::{BufferQueue,Tokenizer,TokenizerOpts,Token,TokenSink,TokenSinkResult,TagKind,states::RawKind}};
use crate::config::{AppState,DomainMode};
use crate::html_retro::LinkMode;

const MAX_PAGE: usize = 1024*1024;
const MAX_META: usize = 64*1024;
const SCAN_INTERVAL: Duration = Duration::from_secs(600);
const SCAN_PACE: Duration = Duration::from_millis(25);
// Flush on deadline even when sustained browser traffic prevents further
// scanning. No transaction is held while waiting for the cache to be idle.
fn pace(db:&mut Connection,batch:&mut SearchBatch,this:&SearchIndex)->Result<()> {
 loop {
  std::thread::sleep(SCAN_PACE);
  if this.stopping.load(Ordering::Acquire){batch.flush(db,this)?;anyhow::bail!("search shutdown");}
  if batch.due(){batch.flush(db,this)?;}
  if crate::cache_dedup::idle(){return Ok(())}
 }
}
const MAX_RESULTS: usize = 30;

pub struct SearchIndex { dir: PathBuf, tx: SyncSender<PathBuf>, rx: std::sync::Mutex<Option<Receiver<PathBuf>>>, running: AtomicBool, scanning: AtomicBool, indexed: AtomicU64, index_bytes: AtomicU64, scanned: AtomicU64, gate: tokio::sync::Semaphore, recent_proto: std::sync::Mutex<HashMap<String,String>>, variant_cache:std::sync::Mutex<HashMap<String,(std::time::Instant,Vec<String>)>>,variant_epoch:AtomicU64,pending_writeback:AtomicU64,writeback_batches:AtomicU64,stopping:AtomicBool }
#[derive(Debug)]
pub struct Hit { pub url: String, pub target_url: String, pub title: String, pub snippet: String, pub badge: String }

impl SearchIndex {
 pub fn new(dir:&Path)->Self { let (tx,rx)=mpsc::sync_channel(2048); Self{dir:dir.to_path_buf(),tx,rx:std::sync::Mutex::new(Some(rx)),running:AtomicBool::new(false),scanning:AtomicBool::new(false),indexed:AtomicU64::new(0),index_bytes:AtomicU64::new(0),scanned:AtomicU64::new(0),gate:tokio::sync::Semaphore::new(3),recent_proto:Default::default(),variant_cache:Default::default(),variant_epoch:AtomicU64::new(0),pending_writeback:AtomicU64::new(0),writeback_batches:AtomicU64::new(0),stopping:AtomicBool::new(false)} }
 pub fn start(self:&Arc<Self>) {
  let Some(rx)=self.rx.lock().ok().and_then(|mut x|x.take()) else {return};
  let this=self.clone();
  std::thread::Builder::new().name("retroweb-search-index".into()).spawn(move||{
   if let Err(e)=worker(&this,rx) { tracing::error!("search index stopped: {e:#}"); }
   this.running.store(false,Ordering::Relaxed);
  }).ok();
 }
 pub fn notify(&self,path:PathBuf) { let _=self.tx.try_send(path); }
 pub(crate) fn request_shutdown(&self) {
  self.stopping.store(true,Ordering::Release);
  // Wake an otherwise sleeping receiver; a full queue is already awake.
  let _=self.tx.try_send(PathBuf::new());
 }
 pub(crate) fn shutdown_finished(&self)->bool { !self.running.load(Ordering::Acquire) }

 // The bounded recent map bridges the delay before the idle disk index
 // processes a newly written cache entry. Metadata is revalidated on read.
 pub fn note_protoweb_variant(&self,url:&str,ua:Option<&str>) {
  if url.contains('?'){return}
  if let Ok(mut recent)=self.recent_proto.lock(){
   if recent.len()>=2048{recent.clear();}
   recent.insert(url.to_owned(),ua.filter(|s|!s.trim().is_empty()).unwrap_or("Mozilla/4.08 [en] (Win98; I)").to_owned());
  }
 }
 pub fn recent_protoweb_variant(&self,url:&str)->Option<String>{
  self.recent_proto.lock().ok().and_then(|r|r.get(url).cloned())
 }
 pub async fn protoweb_variants(&self,url:&str)->Vec<String>{
  if !self.running.load(Ordering::Acquire){return Vec::new()}
  if let Ok(cache)=self.variant_cache.lock(){
   if let Some((at,items))=cache.get(url){
    let ttl=if items.is_empty(){Duration::from_secs(5)}else{Duration::from_secs(120)};
    if at.elapsed()<ttl{return items.clone()}
   }
  }
  let epoch=self.variant_epoch.load(Ordering::Acquire);
  let q=url.to_owned();let db_path=self.dir.join("cache/search/index-v1.sqlite");
  let saved=tokio::task::spawn_blocking(move||->Result<Vec<String>>{
   let db=Connection::open_with_flags(db_path,rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
   db.busy_timeout(Duration::from_millis(100))?;
   let mut stmt=db.prepare("SELECT ua FROM proto_variants WHERE url=?1 ORDER BY saved DESC LIMIT 8")?;
   let rows=stmt.query_map([q],|r|r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
   Ok(rows)
  }).await.ok().and_then(Result::ok);
  let Some(mut result)=saved else{return Vec::new()};
  result.dedup();
  if let Ok(mut cache)=self.variant_cache.lock(){
   if self.variant_epoch.load(Ordering::Acquire)==epoch {
    if cache.len()>=4096{cache.retain(|_,(at,items)|at.elapsed()<if items.is_empty(){Duration::from_secs(5)}else{Duration::from_secs(120)});if cache.len()>=4096{cache.clear();}}
    cache.insert(url.to_owned(),(std::time::Instant::now(),result.clone()));
   }
  }
  result
 }
 fn invalidate_variants(&self){
  if let Ok(mut cache)=self.variant_cache.lock(){
   self.variant_epoch.fetch_add(1,Ordering::AcqRel);cache.clear();
  }
 }
 pub fn status(&self)->serde_json::Value { serde_json::json!({"running":self.running.load(Ordering::Acquire),"scanning":self.scanning.load(Ordering::Relaxed),"scanned":self.scanned.load(Ordering::Relaxed),"indexed":self.indexed.load(Ordering::Relaxed),"index_bytes":self.index_bytes.load(Ordering::Relaxed),"pending_writeback":self.pending_writeback.load(Ordering::Relaxed),"writeback_batches":self.writeback_batches.load(Ordering::Relaxed)}) }
 pub async fn search(&self,state:&AppState,query:&str,mode:LinkMode)->Vec<Hit> {
  let Ok(_permit)=self.gate.acquire().await else { return Vec::new() };
  let q=query.to_string(); let dir=self.dir.clone();
  let settings=state.settings.read().await.clone();
  tokio::task::spawn_blocking(move|| search_db(&dir,&q,mode,&settings).unwrap_or_else(|e|{tracing::debug!("cache search unavailable: {e:#}");Vec::new()})).await.unwrap_or_default()
 }
}

fn open(dir:&Path)->Result<Connection> {
 let parent=dir.join("cache/search"); fs::create_dir_all(&parent)?;
 let db=Connection::open(parent.join("index-v1.sqlite"))?;
 db.busy_timeout(Duration::from_millis(350))?;
 db.execute_batch("PRAGMA journal_mode=DELETE; PRAGMA synchronous=NORMAL; PRAGMA temp_store=MEMORY; PRAGMA cache_size=-16384; PRAGMA cache_spill=OFF; PRAGMA auto_vacuum=INCREMENTAL; CREATE TABLE IF NOT EXISTS contents(id INTEGER PRIMARY KEY, digest BLOB UNIQUE NOT NULL); CREATE TABLE IF NOT EXISTS docs(id INTEGER PRIMARY KEY, path TEXT UNIQUE NOT NULL, fingerprint TEXT NOT NULL, url TEXT NOT NULL, title TEXT NOT NULL, source TEXT NOT NULL, era TEXT NOT NULL, content_id INTEGER NOT NULL); CREATE INDEX IF NOT EXISTS docs_content ON docs(content_id); CREATE TABLE IF NOT EXISTS scanned_cache_dirs(path TEXT PRIMARY KEY,stamp TEXT NOT NULL); CREATE TABLE IF NOT EXISTS proto_variants(path TEXT PRIMARY KEY,stamp TEXT NOT NULL,url TEXT,ua TEXT,saved INTEGER); CREATE INDEX IF NOT EXISTS proto_variant_url ON proto_variants(url,saved DESC); CREATE VIRTUAL TABLE IF NOT EXISTS terms USING fts5(text, content='', contentless_delete=1, detail=none, tokenize='unicode61 remove_diacritics 2');")?;
 Ok(db)
}
fn publish_stats(this:&SearchIndex,db:&Connection)->Result<()> {
 // This is a query against the saved SQLite index, not a filesystem scan.
 // Do not replace a valid earlier count with zero on a temporary I/O error.
 this.indexed.store(db.query_row("SELECT count(*) FROM docs",[],|r|r.get::<_,u64>(0))?,Ordering::Relaxed);
 if let Ok(meta)=fs::metadata(this.dir.join("cache/search/index-v1.sqlite")){this.index_bytes.store(meta.len(),Ordering::Relaxed);}
 Ok(())
}
fn adjust_count(this:&SearchIndex,delta:i64) {
 // Only the index worker writes the document count.
 if delta!=0 {this.indexed.store(this.indexed.load(Ordering::Relaxed).saturating_add_signed(delta),Ordering::Relaxed);}
}
const SEARCH_BATCH_LIMIT:usize=64;
const SEARCH_BATCH_BYTES:usize=8*1024*1024;
const SEARCH_BATCH_AGE:Duration=Duration::from_secs(5);
struct VariantRecord {stamp:String,url:Option<String>,ua:Option<String>,saved:Option<i64>}
struct PreparedPage {fingerprint:String,url:String,title:String,source:String,era:String,digest:Vec<u8>,terms:String}
enum Change {
 Variant(String,Option<VariantRecord>),
 Doc(String,Option<PreparedPage>),
 Directory(String,String),
}
#[derive(Default)]
struct SearchBatch {changes:Vec<Change>,bytes:usize,since:Option<std::time::Instant>,write_failed:bool}
impl SearchBatch {
 fn due(&self)->bool {self.changes.len()>=SEARCH_BATCH_LIMIT || self.bytes>=SEARCH_BATCH_BYTES || self.since.is_some_and(|t|t.elapsed()>=SEARCH_BATCH_AGE)}
 fn push(&mut self,change:Change,db:&mut Connection,this:&SearchIndex)->Result<()> {
  let bytes=match &change {
   Change::Doc(key,Some(p))=>key.len()+p.fingerprint.len()+p.url.len()+p.title.len()+p.source.len()+p.era.len()+p.digest.len()+p.terms.len(),
   Change::Doc(key,None)=>key.len(),
   Change::Variant(key,Some(v))=>key.len()+v.stamp.len()+v.url.as_ref().map_or(0,String::len)+v.ua.as_ref().map_or(0,String::len),
   Change::Variant(key,None)=>key.len(),
   Change::Directory(key,stamp)=>key.len()+stamp.len(),
  };
  if self.due() || (!self.changes.is_empty() && self.bytes.saturating_add(bytes)>SEARCH_BATCH_BYTES){self.flush(db,this)?;}
  self.since.get_or_insert_with(std::time::Instant::now);
  self.bytes=self.bytes.saturating_add(bytes);self.changes.push(change);
  this.pending_writeback.store(self.changes.len() as u64,Ordering::Relaxed);
  if self.due(){self.flush(db,this)?;}
  Ok(())
 }
 fn pending_doc(&self,key:&str)->bool {self.changes.iter().any(|c|matches!(c,Change::Doc(p,_) if p==key))}
 fn flush(&mut self,db:&mut Connection,this:&SearchIndex)->Result<()> {
  if self.changes.is_empty(){return Ok(())}
  self.write_failed=true;
  self.changes.retain(|change|match change {
   Change::Directory(path,stamp)=>{
    let expected=stamp.strip_prefix("variants-v1:").unwrap_or(stamp);
    crate::cache_dedup::checkpoint_safe(expected) && cache_dir_stamp(&this.dir.join(path)).as_deref()==Some(expected)
   },
   _=>true,
  });
  let tx=db.transaction()?;
  let mut delta=0i64;
  for change in &self.changes {
   match change {
    Change::Variant(key,Some(v))=>{tx.prepare_cached("INSERT INTO proto_variants(path,stamp,url,ua,saved) VALUES(?1,?2,?3,?4,?5) ON CONFLICT(path) DO UPDATE SET stamp=excluded.stamp,url=excluded.url,ua=excluded.ua,saved=excluded.saved")?.execute(params![key,v.stamp,v.url,v.ua,v.saved])?;},
    Change::Variant(key,None)=>{tx.prepare_cached("DELETE FROM proto_variants WHERE path=?1")?.execute([key])?;},
    Change::Doc(key,None)=>delta+=remove(&tx,key)?,
    Change::Doc(key,Some(doc))=>delta+=write_doc(&tx,key,doc)?,
    Change::Directory(key,stamp)=>{tx.prepare_cached("INSERT INTO scanned_cache_dirs(path,stamp) VALUES(?1,?2) ON CONFLICT(path) DO UPDATE SET stamp=excluded.stamp")?.execute(params![key,stamp])?;},
   }
  }
  tx.commit()?;
  if self.changes.iter().any(|change|matches!(change,Change::Variant(_, _))){this.invalidate_variants();}
  self.changes.clear();self.bytes=0;self.since=None;self.write_failed=false;
  this.pending_writeback.store(0,Ordering::Relaxed);this.writeback_batches.fetch_add(1,Ordering::Relaxed);
  // Only committed document counts are exposed to the UI.
  adjust_count(this,delta);
  Ok(())
 }
}
fn worker(this:&SearchIndex,rx:Receiver<PathBuf>)->Result<()> {
 let mut db=open(&this.dir)?;
 publish_stats(this,&db)?;
 this.scanning.store(true,Ordering::Relaxed);
 this.running.store(true,Ordering::Release);
 tracing::info!("cache search: starting background index; page text is not stored in the index");
 loop {
  this.scanning.store(true,Ordering::Relaxed);this.scanned.store(0,Ordering::Relaxed);
  let generation=SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis().min(i64::MAX as u128) as i64;
  let mut skipped=HashSet::new();
  let mut batch=SearchBatch::default();
  this.pending_writeback.store(0,Ordering::Relaxed);
  let result=scan(&mut db,&this.dir,generation,this,&rx,&mut skipped,&mut batch).and_then(|_|batch.flush(&mut db,this));
  if this.stopping.load(Ordering::Acquire){return batch.flush(&mut db,this)}
  if let Err(e)=result {tracing::warn!("cache search scan incomplete; old entries retained: {e:#}");batch=SearchBatch::default();this.pending_writeback.store(0,Ordering::Relaxed);}
  else if let Err(e)=reconcile(&mut db,&this.dir,generation,&skipped,this,&mut batch).and_then(|_|batch.flush(&mut db,this)) {tracing::warn!("cache search reconciliation failed: {e:#}");batch=SearchBatch::default();this.pending_writeback.store(0,Ordering::Relaxed);}
  if let Err(e)=publish_stats(this,&db){tracing::warn!("cache search statistics refresh failed: {e:#}");}
  this.scanning.store(false,Ordering::Relaxed);
  tracing::info!("cache search: scan complete; {} indexed pages",this.indexed.load(Ordering::Relaxed));
  let until=std::time::Instant::now()+SCAN_INTERVAL;
  while let Some(left)=until.checked_duration_since(std::time::Instant::now()) {
   if this.stopping.load(Ordering::Acquire){return batch.flush(&mut db,this)}
   let delay=batch.since.map_or(left,|at|left.min(SEARCH_BATCH_AGE.saturating_sub(at.elapsed())));
   match rx.recv_timeout(delay) {
    Ok(path)=>{
     let result=pace(&mut db,&mut batch,this).and_then(|_|update(&mut db,&this.dir,&path,generation,true,this,&mut batch));
     if this.stopping.load(Ordering::Acquire){return batch.flush(&mut db,this)}
     if let Err(e)=result {tracing::debug!("cache search update: {e:#}");batch=SearchBatch::default();this.pending_writeback.store(0,Ordering::Relaxed);}
    },
    Err(mpsc::RecvTimeoutError::Timeout)=>{
     if let Err(e)=batch.flush(&mut db,this){tracing::warn!("cache search writeback delayed: {e:#}");batch=SearchBatch::default();this.pending_writeback.store(0,Ordering::Relaxed);}
     if std::time::Instant::now()>=until{break}
    },
    Err(mpsc::RecvTimeoutError::Disconnected)=>{batch.flush(&mut db,this)?;return Ok(())}
   }
  }
  if this.stopping.load(Ordering::Acquire){return batch.flush(&mut db,this)}
  if let Err(e)=batch.flush(&mut db,this){tracing::warn!("cache search writeback delayed: {e:#}");}
 }
}
fn scan(db:&mut Connection,dir:&Path,generation:i64,this:&SearchIndex,rx:&Receiver<PathBuf>,skipped:&mut HashSet<String>,batch:&mut SearchBatch)->Result<()> {
 for root in [dir.join("cache/wayback"),dir.join("cache/protoweb"),dir.join("cache/raw-live"),dir.join("sites")] {
  if root.exists(){ walk(db,dir,&root,generation,this,rx,0,skipped,batch)?; }
 }
 Ok(())
}
fn cache_dir_stamp(dir:&Path)->Option<String> {
 let m=fs::symlink_metadata(dir).ok()?;if !m.is_dir()||m.file_type().is_symlink(){return None;}
 Some(m.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_nanos().to_string())
}
fn walk(db:&mut Connection,root:&Path,dir:&Path,generation:i64,this:&SearchIndex,rx:&Receiver<PathBuf>,depth:usize,skipped:&mut HashSet<String>,batch:&mut SearchBatch)->Result<()> {
 if depth>64 {return Ok(())}
 let key=dir.strip_prefix(root)?.to_string_lossy().replace('\\',"/");
 // Managed cache entries are replaced atomically. Completed unchanged leaf
 // directories require no file enumeration, fingerprinting or reconciliation.
 // Local site files may be edited in place, so never use this shortcut there.
 let initial=if key.starts_with("cache/"){cache_dir_stamp(dir)}else{None};
 let checkpoint=|fp:&str|if key.starts_with("cache/protoweb"){format!("variants-v1:{fp}")}else{fp.to_owned()};
 if let Some(fp)=&initial {
  if db.prepare_cached("SELECT EXISTS(SELECT 1 FROM scanned_cache_dirs WHERE path=?1 AND stamp=?2)")?.query_row(params![key,checkpoint(fp)],|r|r.get::<_,bool>(0))? {
   skipped.insert(key);return Ok(());
  }
 }
 let list=fs::read_dir(dir).with_context(||format!("reading {}",dir.display()))?;
 let mut leaf=true;let mut complete=true;
 for ent in list {
  pace(db,batch,this)?;
  let ent=ent?; let ty=ent.file_type()?; if ty.is_symlink(){continue};
  let name=ent.file_name(); if name.to_string_lossy().starts_with('.') {continue}
  if ty.is_dir(){leaf=false;walk(db,root,&ent.path(),generation,this,rx,depth+1,skipped,batch)?;}
  else if ty.is_file(){
   let p=ent.path(); if is_candidate(root,&p){match update(db,root,&p,generation,false,this,batch) {Ok(())=>{},Err(e)=>{
    complete=false;if batch.write_failed{return Err(e)}tracing::debug!("cache search skipped unreadable file: {e:#}");
   }}this.scanned.fetch_add(1,Ordering::Relaxed);}
   if this.scanned.load(Ordering::Relaxed)%64==0 { for _ in 0..16 { match rx.try_recv(){Ok(p)=>{pace(db,batch,this)?;update(db,root,&p,generation,true,this,batch)?;},Err(_)=>break} } }
  }
 }
 if leaf && complete {
  if let Some(fp)=initial {if cache_dir_stamp(dir).as_deref()==Some(&fp) {
   batch.push(Change::Directory(key.clone(),checkpoint(&fp)),db,this)?;
  }}
 }
 Ok(())
}

fn is_candidate(root:&Path,path:&Path)->bool {
 let Ok(rel)=path.strip_prefix(root) else{return false};
 let s=rel.to_string_lossy().replace('\\',"/");
 if s.starts_with("cache/wayback/") || s.starts_with("cache/protoweb/") {return s.ends_with(".meta.json")}
 if s.starts_with("cache/raw-live/"){return s.ends_with(".cache")}
 if s.starts_with("sites/"){let low=s.to_ascii_lowercase();return low.ends_with(".htm") || low.ends_with(".html") || low.ends_with(".shtml") || low.ends_with(".xhtml")}
 false
}
fn stamp(p:&Path)->Option<String> {let m=fs::symlink_metadata(p).ok()?;if !m.is_file()||m.file_type().is_symlink(){return None}; let t=m.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_nanos();Some(format!("{}:{t}",m.len()))}
fn fingerprint(root:&Path,p:&Path)->Option<String> {
 // Refuse a symlink in any path component, including a replaced site directory.
 let rel=p.strip_prefix(root).ok()?;let mut check=root.to_path_buf();
 for part in rel.components(){match part {std::path::Component::Normal(name)=>check.push(name),_=>return None};if fs::symlink_metadata(&check).ok()?.file_type().is_symlink(){return None}}
 let mut out=stamp(p)?;
 let s=p.strip_prefix(root).ok()?.to_string_lossy().replace('\\',"/");
 if s.ends_with(".meta.json") {let b=PathBuf::from(p.to_string_lossy().trim_end_matches(".meta.json").to_string()+".body");out.push('|');out.push_str(&stamp(&b)?);}
 if s.starts_with("cache/raw-live/") {
  let mut f=fs::File::open(p).ok()?;let mut head=[0;4];f.read_exact(&mut head).ok()?;let n=u32::from_be_bytes(head) as usize;if n>MAX_META{return None}let mut m=vec![0;n];f.read_exact(&mut m).ok()?;let meta:serde_json::Value=serde_json::from_slice(&m).ok()?;
  if meta["external_body"].as_bool()==Some(true){let body=crate::raw_cache::external_path(p,meta["body_sha256"].as_str()?)?;out.push('|');out.push_str(&stamp(&body)?);}
 }
 Some(out)
}
fn unlink_content(db:&Connection,id:i64)->Result<()> {
 if !db.query_row("SELECT EXISTS(SELECT 1 FROM docs WHERE content_id=?1)",[id],|r|r.get::<_,bool>(0))? {
  db.execute("DELETE FROM terms WHERE rowid=?1",[id])?;db.execute("DELETE FROM contents WHERE id=?1",[id])?;
 }
 Ok(())
}
// These SQL operations are invoked only during a single batch transaction.
fn remove(db:&Connection,path:&str)->Result<i64> {
 let id:Option<i64>=db.query_row("SELECT content_id FROM docs WHERE path=?1",[path],|r|r.get(0)).optional()?;
 if let Some(id)=id {db.execute("DELETE FROM docs WHERE path=?1",[path])?;unlink_content(db,id)?;return Ok(-1);}
 Ok(0)
}
fn write_doc(db:&Connection,key:&str,doc:&PreparedPage)->Result<i64>{
 let old:Option<i64>=db.query_row("SELECT content_id FROM docs WHERE path=?1",[key],|r|r.get(0)).optional()?;
 let content:Option<i64>=db.query_row("SELECT id FROM contents WHERE digest=?1",[&doc.digest],|r|r.get(0)).optional()?;
 let id=if let Some(id)=content{id}else{db.execute("INSERT INTO contents(digest) VALUES(?1)",[&doc.digest])?;let id=db.last_insert_rowid();db.execute("INSERT INTO terms(rowid,text) VALUES(?1,?2)",params![id,doc.terms])?;id};
 db.execute("INSERT INTO docs(path,fingerprint,url,title,source,era,content_id) VALUES(?1,?2,?3,?4,?5,?6,?7) ON CONFLICT(path) DO UPDATE SET fingerprint=excluded.fingerprint,url=excluded.url,title=excluded.title,source=excluded.source,era=excluded.era,content_id=excluded.content_id",params![key,doc.fingerprint,doc.url,doc.title,doc.source,doc.era,id])?;
 if let Some(old_id)=old {if old_id!=id{unlink_content(db,old_id)?;}}
 Ok(if old.is_none(){1}else{0})
}
fn prepare_proto_variant(db:&Connection,root:&Path,p:&Path,key:&str,pending:bool)->Result<Option<Change>> {
 if !key.starts_with("cache/protoweb/"){return Ok(None)}
 let Some(fp)=stamp(p) else {return Ok(Some(Change::Variant(key.to_owned(),None)))};
 if !pending && db.prepare_cached("SELECT EXISTS(SELECT 1 FROM proto_variants WHERE path=?1 AND stamp=?2)")?.query_row(params![key,fp],|r|r.get::<_,bool>(0))?{return Ok(None)}
 let raw=read_limited(p,MAX_META)?;
 let info=crate::protoweb_upstream::public_variant_info(root,p,&raw);
 if stamp(p).as_deref()!=Some(&fp){return Ok(None)}
 let (url,ua,saved)=match info{Some((u,a,s))=>(Some(u),Some(a),Some(s)),None=>(None,None,None)};
 Ok(Some(Change::Variant(key.to_owned(),Some(VariantRecord{stamp:fp,url,ua,saved}))))
}
fn update(db:&mut Connection,root:&Path,p:&Path,_generation:i64,force:bool,this:&SearchIndex,batch:&mut SearchBatch)->Result<()> {
 if !is_candidate(root,p){return Ok(())}
 let Ok(rel)=p.strip_prefix(root) else{return Ok(())};let key=rel.to_string_lossy().replace('\\',"/");
 let pending_variant=batch.changes.iter().any(|c|matches!(c,Change::Variant(k,_) if k==&key));
 if let Some(change)=prepare_proto_variant(db,root,p,&key,pending_variant)? {batch.push(change,db,this)?;}
 let old:Option<String>=db.query_row("SELECT fingerprint FROM docs WHERE path=?1",[&key],|r|r.get(0)).optional()?;
 let Some(fp)=fingerprint(root,p) else {
  if old.is_some()||batch.pending_doc(&key){batch.push(Change::Doc(key,None),db,this)?;}
  return Ok(())
 };
 if !force && !batch.pending_doc(&key) && old.as_ref().is_some_and(|v|v==&fp) {return Ok(())}
 let doc=read_page(root,p)?;
 if fingerprint(root,p).as_deref()!=Some(&fp){return Ok(())}
 let Some(doc)=doc else {
  if old.is_some()||batch.pending_doc(&key){batch.push(Change::Doc(key,None),db,this)?;}
  return Ok(())
 };
 let mut digest=Sha256::new();digest.update((doc.title.len() as u64).to_le_bytes());digest.update(doc.title.as_bytes());digest.update(doc.text.as_bytes());let digest=digest.finalize().to_vec();
 let terms=distinct_terms(&doc.title,&doc.text);
 batch.push(Change::Doc(key,Some(PreparedPage{fingerprint:fp,url:doc.url,title:doc.title,source:doc.source,era:doc.era,digest,terms})),db,this)?;
 Ok(())
}
fn reconcile(db:&mut Connection,root:&Path,_generation:i64,skipped:&HashSet<String>,this:&SearchIndex,batch:&mut SearchBatch)->Result<()> {
 let mut after=0i64;
 loop {
  let rows:Vec<(i64,String)>={let mut st=db.prepare("SELECT id,path FROM docs WHERE id > ?1 ORDER BY id LIMIT 256")?;let rows=st.query_map([after],|r|Ok((r.get(0)?,r.get(1)?)))?;rows.collect::<rusqlite::Result<_>>()?};
  if rows.is_empty(){break}
  for (id,p) in rows {after=id;if p.rsplit_once('/').is_some_and(|(parent,_)|skipped.contains(parent)){continue;}pace(db,batch,this)?;if fingerprint(root,&root.join(&p)).is_none() {batch.push(Change::Doc(p,None),db,this)?;} }
 }
 batch.flush(db,this)?;
 // Do not vacuum on every startup/scan: the freelist is reused on later writes.
 Ok(())
}

struct Page {url:String,title:String,text:String,source:String,era:String}
fn safe_url(s:&str)->bool { url::Url::parse(s).ok().is_some_and(|u| matches!(u.scheme(),"http"|"https") && u.host_str().is_some() && u.username().is_empty() && u.password().is_none() && u.query().is_none() && u.fragment().is_none()) }
fn is_html(s:&str)->bool {matches!(s.split(';').next().unwrap_or("").trim().to_ascii_lowercase().as_str(),"text/html"|"application/xhtml+xml")}
fn headers_safe(v:&serde_json::Value)->bool {
 let Some(h)=v.as_array() else{return true};
 !h.iter().any(|x|{let Some(a)=x.as_array() else{return false};let k=a.first().and_then(|v|v.as_str()).unwrap_or("").to_ascii_lowercase();let v=a.get(1).and_then(|v|v.as_str()).unwrap_or("").to_ascii_lowercase(); k=="set-cookie" || k=="www-authenticate" || (k=="cache-control"&&(v.contains("private")||v.contains("no-store")||v.contains("no-cache"))) || (k=="x-robots-tag"&&v.contains("noindex")) || (k=="content-encoding" && !v.is_empty() && v!="identity" && v!="gzip") || (k=="content-disposition"&&v.contains("attachment")) })
}
fn read_limited(path:&Path,limit:usize)->Result<Vec<u8>> {let mut b=Vec::new();fs::File::open(path)?.take(limit as u64).read_to_end(&mut b)?;Ok(b)}
fn read_page(root:&Path,p:&Path)->Result<Option<Page>> {
 let rel=p.strip_prefix(root)?.to_string_lossy().replace('\\',"/");
 let (url,content_type,source,era,body,encoding) = if rel.starts_with("cache/wayback/") || rel.starts_with("cache/protoweb/") {
  let raw=read_limited(p,MAX_META+1)?;if raw.len()>MAX_META{return Ok(None)}
  let meta:serde_json::Value=match serde_json::from_slice(&raw){Ok(v)=>v,Err(_)=>return Ok(None)};
  let u=meta["original_url"].as_str().unwrap_or("");let ct=meta["content_type"].as_str().unwrap_or("");
  if !safe_url(u)||meta["status"].as_u64()!=Some(200)||!is_html(ct)||meta["content_disposition"].as_str().is_some_and(|v|v.to_ascii_lowercase().contains("attachment"))||!headers_safe(&meta["forward_headers"]){return Ok(None)}
  let proto=rel.starts_with("cache/protoweb/");
  // Entries written by older releases may not prove the request was public.
  if proto && meta["search_public"].as_bool()!=Some(true){return Ok(None)}
  let b=PathBuf::from(p.to_string_lossy().trim_end_matches(".meta.json").to_string()+".body");
  let b=read_limited(&b,MAX_PAGE+1)?;
  if !proto && crate::wayback::is_wayback_exclusion(200,ct,&b){return Ok(None)}
  let enc=meta["forward_headers"].as_array().and_then(|h|h.iter().find_map(|v|{let a=v.as_array()?;if a.first()?.as_str()?.eq_ignore_ascii_case("content-encoding"){a.get(1)?.as_str().map(str::to_string)}else{None}})).unwrap_or_default();
  (u.to_string(),ct.to_string(),if proto{"ProtoWeb"}else{"Wayback"}.to_string(),meta["requested_era"].as_str().unwrap_or("").to_string(),b,enc)
 } else if rel.starts_with("cache/raw-live/") {
  let mut f=fs::File::open(p)?;let mut head=[0;4];if f.read_exact(&mut head).is_err(){return Ok(None)}let n=u32::from_be_bytes(head) as usize;if n>MAX_META{return Ok(None)}let mut m=vec![0;n];f.read_exact(&mut m)?;let meta:serde_json::Value=match serde_json::from_slice(&m){Ok(v)=>v,Err(_)=>return Ok(None)};
  let u=meta["final_url"].as_str().unwrap_or("");let ct=meta["content_type"].as_str().unwrap_or("");if !safe_url(u)||!is_html(ct)||!headers_safe(&meta["headers"]){return Ok(None)}
  // The raw cache carries a checksum. Validate the whole response with bounded
  // buffers while retaining only the prefix needed for indexing.
  if meta["external_body"].as_bool()==Some(true) {
   let Some(body)=meta["body_sha256"].as_str().and_then(|digest|crate::raw_cache::external_path(p,digest)) else{return Ok(None)};
   if stamp(&body).is_none(){return Ok(None)}
   f=fs::File::open(body)?;
  }
  let mut b=Vec::new();let mut hash=Sha256::new();let mut count=0usize;let mut chunk=[0u8;16384];
  loop {let n=f.read(&mut chunk)?;if n==0{break}count+=n;if count>crate::raw_cache::MAX_BODY{return Ok(None)}hash.update(&chunk[..n]);let keep=(MAX_PAGE+1).saturating_sub(b.len()).min(n);b.extend_from_slice(&chunk[..keep]);}
  if meta["body_sha256"].as_str()!=Some(hex::encode(hash.finalize()).as_str()){return Ok(None)}
  let enc=meta["headers"].as_array().and_then(|h|h.iter().find_map(|v|{let a=v.as_array()?;if a.first()?.as_str()?.eq_ignore_ascii_case("content-encoding"){a.get(1)?.as_str().map(str::to_string)}else{None}})).unwrap_or_default();
  (u.to_string(),ct.to_string(),"Live cache".into(),String::new(),b,enc)
 } else if let Some(rest)=rel.strip_prefix("sites/") {
  let Some((domain,path))=rest.split_once('/') else{return Ok(None)};
  if domain.parse::<crate::domain_map::DomainName>().is_err() || path.split('/').any(|x|x.starts_with('.')||x.is_empty()){return Ok(None)}
  let escaped=path.split('/').map(|part|percent_encoding::utf8_percent_encode(part,percent_encoding::NON_ALPHANUMERIC).to_string()).collect::<Vec<_>>().join("/");
  let u=format!("http://{domain}/{escaped}");(u,"text/html".into(),"Local site".into(),String::new(),read_limited(p,MAX_PAGE+1)?,String::new())
 } else{return Ok(None)};
 let data=if encoding.eq_ignore_ascii_case("gzip") {let mut out=Vec::new();if flate2::read::MultiGzDecoder::new(Cursor::new(body)).take((MAX_PAGE+1) as u64).read_to_end(&mut out).is_err(){return Ok(None)}out}else{body};
 if data.contains(&0) && !data.starts_with(&[0xff,0xfe]) && !data.starts_with(&[0xfe,0xff]){return Ok(None)}
 let data=&data[..data.len().min(MAX_PAGE)];
 let text=decode(data,&content_type); let parsed=parse_html(&text);
 if parsed.noindex || (parsed.title.trim().is_empty() && parsed.text.trim().is_empty()){return Ok(None)}
 let title=if parsed.title.trim().is_empty(){url.clone()}else{collapse(&parsed.title,240)};
 Ok(Some(Page{url,title,text:parsed.text,source,era}))
}
fn decode(bytes:&[u8],ct:&str)->String {
 if let Some((enc,n))=encoding_rs::Encoding::for_bom(bytes){return enc.decode(&bytes[n..]).0.into_owned()}
 let low=ct.to_ascii_lowercase();let label=low.split("charset=").nth(1).map(|s|s.trim().trim_matches(|c|c=='\''||c=='\"').split([';',' ','\"','\'']).next().unwrap_or(""));
 // HTML meta declarations in the first 1 KB are ASCII-compatible.
 let head=String::from_utf8_lossy(&bytes[..bytes.len().min(1024)]).to_ascii_lowercase();
 let meta=head.split("charset=").nth(1).map(|s|s.trim_start_matches(['\"','\'',' ']).split(|c:char|!c.is_ascii_alphanumeric() && c!='-' && c!='_').next().unwrap_or(""));
 let enc=label.and_then(|s|encoding_rs::Encoding::for_label(s.as_bytes())).or_else(||meta.and_then(|s|encoding_rs::Encoding::for_label(s.as_bytes())));
 if let Some(enc)=enc {enc.decode(bytes).0.into_owned()} else if let Ok(s)=std::str::from_utf8(bytes){s.to_string()}else{encoding_rs::WINDOWS_1252.decode(bytes).0.into_owned()}
}
#[derive(Default)] struct HtmlText {title:String,text:String,in_title:bool,head:bool,hidden:Vec<String>,noindex:bool}
impl TokenSink for HtmlText {type Handle=();fn process_token(&mut self,t:Token,_:u64)->TokenSinkResult<()> {
 match t {
 Token::TagToken(tag)=>{let n=tag.name.to_string();if tag.kind==TagKind::StartTag {
  if n=="meta" {let mut name="";let mut content="";for a in &tag.attrs {if a.name.local.as_ref().eq_ignore_ascii_case("name"){name=a.value.as_ref()}if a.name.local.as_ref().eq_ignore_ascii_case("content"){content=a.value.as_ref()}}if (name.eq_ignore_ascii_case("robots")||name.eq_ignore_ascii_case("googlebot"))&&content.to_ascii_lowercase().split(|c:char|!c.is_ascii_alphabetic()).any(|v|v=="noindex"||v=="none"){self.noindex=true}}
  if n=="head"{self.head=true}if n=="title"{self.in_title=true;return TokenSinkResult::RawData(RawKind::Rcdata)}
  if matches!(n.as_str(),"script"|"style"|"noscript"|"template"|"svg"|"iframe") {if !tag.self_closing {self.hidden.push(n.clone());} if n=="script"{return TokenSinkResult::RawData(RawKind::ScriptData)}if n=="style"{return TokenSinkResult::RawData(RawKind::Rawtext)}}
  if self.hidden.is_empty()&&!self.head {self.text.push(' ')}
 }else{if n=="title"{self.in_title=false}if n=="head"{self.head=false}if self.hidden.last().is_some_and(|x|x==&n){self.hidden.pop();}if self.hidden.is_empty()&&!self.head{self.text.push(' ')}}},
 Token::CharacterTokens(s)=>{if self.in_title {self.title.push_str(&s)} else if !self.head&&self.hidden.is_empty(){self.text.push_str(&s)}},_=>{}
 }TokenSinkResult::Continue}}
fn parse_html(s:&str)->HtmlText {let mut tokenizer=Tokenizer::new(HtmlText::default(),TokenizerOpts::default());let mut input=BufferQueue::default();input.push_back(StrTendril::from(s));let _=tokenizer.feed(&mut input);tokenizer.end();tokenizer.sink}
fn collapse(s:&str,limit:usize)->String{s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(limit).collect()}
fn make_snippet(text:&str,query:&str)->String {
 let words:Vec<&str>=text.split_whitespace().collect();
 let needles:Vec<String>=query.split(|c:char|!c.is_alphanumeric()).filter(|v|!v.is_empty()).take(8).map(str::to_lowercase).collect();
 let at=words.iter().position(|w| {let w=w.to_lowercase();needles.iter().any(|n|w.contains(n))}).unwrap_or(0);
 let start=at.saturating_sub(8);let end=(start+40).min(words.len());
 let out=collapse(&words[start..end].join(" "),240);if start>0{format!("... {out}")}else{out}
}
// FTS stores one posting per distinct term (no term positions). Reject giant
// pathological tokens instead of allowing random/base64 strings to fill disk.
fn distinct_terms(title:&str,text:&str)->String {
 let mut seen=std::collections::HashSet::new();let mut out=String::new();
 for word in title.split(|c:char|!c.is_alphanumeric()).chain(text.split(|c:char|!c.is_alphanumeric())) {
  if word.is_empty() || word.chars().take(65).count()>64 {continue}
  let word=word.to_lowercase();if seen.insert(word.clone()){out.push_str(&word);out.push(' ');}
 }
 out
}
fn query_expression(q:&str)->Option<String> {let mut terms=Vec::new();for x in q.split(|c:char|!c.is_alphanumeric()){if !x.is_empty(){if x.chars().take(65).count()>64 {return None} let term:String=x.to_string();if !terms.contains(&term){terms.push(term);}if terms.len()>16{return None}}}if terms.is_empty(){None}else{Some(terms.into_iter().map(|s|format!("\"{}\"",s.replace('"',"\"\""))).collect::<Vec<_>>().join(" AND "))}}
fn search_db(root:&Path,query:&str,mode:LinkMode,settings:&crate::config::RuntimeSettings)->Result<Vec<Hit>> {
 let Some(expr)=query_expression(query) else{return Ok(Vec::new())};let p=root.join("cache/search/index-v1.sqlite");if !p.exists(){return Ok(Vec::new())}
 let db=Connection::open_with_flags(p,rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX)?;db.busy_timeout(Duration::from_millis(350))?;db.execute_batch("PRAGMA cache_size=-1024")?;
 let mut st=db.prepare("SELECT d.path,d.fingerprint,d.url,d.title,d.source,d.era FROM terms JOIN docs d ON d.content_id=terms.rowid WHERE terms MATCH ?1 LIMIT 250")?;
 let rows=st.query_map([expr],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get::<_,String>(4)?,r.get::<_,String>(5)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
 // Materialize the bounded SQL result in RAM before touching cache files.
 // Never keep a shared SQLite lock while a network-drive body read stalls.
 drop(st);drop(db);
 let mut hits=Vec::new();let mut seen=std::collections::HashSet::new();
 for (path,fp,url,title,source,era) in rows {let p=root.join(&path);if fingerprint(root,&p).as_deref()!=Some(&fp){continue}let Ok(parsed)=url::Url::parse(&url) else{continue};if parsed.host_str().and_then(|h|settings.find_rule(h)).is_some_and(|r|r.mode==DomainMode::Block){continue}if !seen.insert((url.clone(),era.clone())){continue}
  let Ok(Some(page))=read_page(root,&p) else{continue};if page.url!=url{continue}
  // Positions are deliberately omitted from FTS; verify explicitly quoted
  // phrases against the original page, only after the index narrows candidates.
  let mut quoted=false;let mut phrase=String::new();let mut phrases=Vec::new();
  for c in query.chars(){if c=='"'{if quoted&&!phrase.trim().is_empty(){phrases.push(collapse(&phrase,512).to_lowercase());}quoted=!quoted;phrase.clear();}else if quoted{phrase.push(c)}}
  if !phrases.is_empty(){let text=collapse(&format!("{} {}",page.title,page.text),MAX_PAGE).to_lowercase();if phrases.iter().any(|p|!text.contains(p)){continue}}
  let mut target=url.clone();if source=="Wayback" && parsed.host_str().and_then(|h|settings.find_rule(h)).is_none() && era.len()==4 {if let Ok(y)=era.parse::<u16>() {if (1996..=2026).contains(&y) && parsed.scheme()=="http"{let mut u=parsed.clone();let _=u.set_port(Some(y));target=u.to_string();}}}
  let snippet=make_snippet(&page.text,query);let badge=if era.is_empty(){format!("Cached {source}")}else{format!("Cached {source} {era}")};
  let target_url=match mode {LinkMode::ForwardProxy=>target,LinkMode::WebPortal=>format!("/_proxy/{target}")};
  hits.push(Hit{url,target_url,title,snippet,badge});if hits.len()>=MAX_RESULTS{break}
 }
 hits.sort_by_key(|h|(!h.title.to_lowercase().contains(&query.to_lowercase()),h.title.to_lowercase()));Ok(hits)
}

#[cfg(test)]
mod deduplicated_cache_tests {
    use super::*;
    #[test]
    fn search_writeback_is_bounded_and_atomic() {
        let root=std::env::temp_dir().join(format!("retroweb-search-batch-{}-{}",std::process::id(),SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        let mut db=open(&root).unwrap();
        let this=SearchIndex::new(&root);
        let reader=Connection::open(root.join("cache/search/index-v1.sqlite")).unwrap();
        let version:u64=reader.query_row("PRAGMA data_version",[],|r|r.get(0)).unwrap();
        let mut batch=SearchBatch::default();
        for n in 0..32 {
            let key=format!("sites/local/{n}.html");
            batch.push(Change::Doc(key,Some(PreparedPage{
                fingerprint:"stable".into(),url:format!("http://example.test/{n}"),title:"test".into(),source:"Local".into(),era:String::new(),digest:vec![1;32],terms:"batch test".into()
            })),&mut db,&this).unwrap();
        }
        batch.push(Change::Variant("cache/protoweb/asset.meta.json".into(),Some(VariantRecord{stamp:"stable".into(),url:Some("http://example.test/asset".into()),ua:Some("Browser".into()),saved:Some(1)})),&mut db,&this).unwrap();
        assert_eq!(reader.query_row("SELECT count(*) FROM docs",[],|r|r.get::<_,u64>(0)).unwrap(),0);
        assert_eq!(this.indexed.load(Ordering::Relaxed),0);
        assert_eq!(reader.query_row("PRAGMA data_version",[],|r|r.get::<_,u64>(0)).unwrap(),version);
        // Reject one write and verify no partial FTS, doc count or variant commit.
        db.execute_batch("CREATE TRIGGER reject_batch BEFORE INSERT ON proto_variants BEGIN SELECT RAISE(ABORT,'test failure'); END;").unwrap();
        assert!(batch.flush(&mut db,&this).is_err());
        assert_eq!(reader.query_row("SELECT count(*) FROM docs",[],|r|r.get::<_,u64>(0)).unwrap(),0);
        assert_eq!(reader.query_row("SELECT count(*) FROM contents",[],|r|r.get::<_,u64>(0)).unwrap(),0);
        assert_eq!(this.indexed.load(Ordering::Relaxed),0);
        db.execute_batch("DROP TRIGGER reject_batch;").unwrap();
        let before:u64=reader.query_row("PRAGMA data_version",[],|r|r.get(0)).unwrap();
        batch.flush(&mut db,&this).unwrap();
        assert_eq!(reader.query_row("PRAGMA data_version",[],|r|r.get::<_,u64>(0)).unwrap(),before+1);
        assert_eq!(reader.query_row("SELECT count(*) FROM docs",[],|r|r.get::<_,u64>(0)).unwrap(),32);
        assert_eq!(reader.query_row("SELECT count(*) FROM contents",[],|r|r.get::<_,u64>(0)).unwrap(),1);
        assert_eq!(reader.query_row("SELECT count(*) FROM proto_variants",[],|r|r.get::<_,u64>(0)).unwrap(),1);
        assert_eq!(this.indexed.load(Ordering::Relaxed),32);
        drop(reader);drop(db);let _=fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn saved_protoweb_variant_reads_are_cached_until_invalidated() {
        let root=std::env::temp_dir().join(format!("retroweb-variant-memory-{}-{}",std::process::id(),SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        let db=open(&root).unwrap();
        let index=SearchIndex::new(&root);
        index.running.store(true,Ordering::Release);
        let url="http://example.test/asset";
        db.execute("INSERT INTO proto_variants(path,stamp,url,ua,saved) VALUES('asset','old',?1,'Old browser',1)",[url]).unwrap();
        assert_eq!(index.protoweb_variants(url).await,vec!["Old browser"]);
        db.execute("UPDATE proto_variants SET ua='New browser' WHERE path='asset'",[]).unwrap();
        assert_eq!(index.protoweb_variants(url).await,vec!["Old browser"]);
        index.invalidate_variants();
        assert_eq!(index.protoweb_variants(url).await,vec!["New browser"]);
        drop(db);let _=fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn raw_external_body_is_searchable_and_integrity_checked() {
        let root = std::env::temp_dir().join(format!("retroweb-search-dedup-{}-{}",std::process::id(),std::time::SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        let key = "c".repeat(64);
        let entry = crate::raw_cache::Entry {
            content_type: "text/html".into(), headers: vec![], final_url: "http://example.com/".into(),
            body: b"<html><head><title>Deduplicated Page</title></head><body>Offline cached words</body></html>".to_vec(),
        };
        crate::raw_cache::store(&root,&key,&entry).await.unwrap();
        let meta=crate::raw_cache::path(&root,&key);
        assert!(fingerprint(&root,&meta).is_some());
        let page=read_page(&root,&meta).unwrap().unwrap();
        assert_eq!(page.title,"Deduplicated Page");
        assert!(page.text.contains("Offline cached words"));
        let body=crate::raw_cache::external_path(&meta,&hex::encode(Sha256::digest(&entry.body))).unwrap();
        std::fs::remove_file(body).unwrap();
        assert!(fingerprint(&root,&meta).is_none());
        assert!(read_page(&root,&meta).unwrap().is_none());
        let _=std::fs::remove_dir_all(root);
    }
}
