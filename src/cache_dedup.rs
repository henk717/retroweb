//! Shared content deduplication for managed HTTP cache body files. The index is
//! advisory: it contains paths, never content, and may be rebuilt at any time.
//! Hard links keep the existing body-file layout and require no blob GC.
use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool,AtomicU64, Ordering};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, OnceLock, Weak, mpsc};

mod network_mount;

// Set before serving requests; automatic maintenance stays off for this
// process when the configured cache is a network mount.
static NETWORK_DEDUP_DISABLED: AtomicBool = AtomicBool::new(false);

static LOCK: Mutex<()> = Mutex::new(());
static NEXT: AtomicU64 = AtomicU64::new(0);

// Disk-backed reads are also foreground work. Suppress the idle backfill
// during a burst even if all those reads are cache hits (no new write jobs).
static LAST_ACTIVITY: AtomicU64=AtomicU64::new(0);
fn monotonic_ms() -> u64 {
    static START: OnceLock<std::time::Instant>=OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64 + 1
}
pub fn note_activity() {LAST_ACTIVITY.store(monotonic_ms(),Ordering::Relaxed);}
pub(crate) fn idle() -> bool {monotonic_ms().saturating_sub(LAST_ACTIVITY.load(Ordering::Relaxed))>=500}

fn relative_body(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    let mut parts = rel.components();
    let Component::Normal(first) = parts.next()? else { return None; };
    if !matches!(first.to_str()?, "wayback" | "protoweb" | "raw-live") ||
        !parts.all(|p| matches!(p, Component::Normal(_))) ||
        path.extension()?.to_str()? != "body" { return None; }
    Some(rel.to_str()?.replace('\\', "/"))
}

// Do not follow symlinks from a stale or externally modified index.
fn safe_body(root: &Path, relative: &str) -> Option<PathBuf> {
    let path = root.join(relative);
    if relative_body(root, &path).as_deref()? != relative { return None; }
    let mut current = root.to_path_buf();
    for component in Path::new(relative).components() {
        current.push(component);
        if fs::symlink_metadata(&current).ok()?.file_type().is_symlink() { return None; }
    }
    fs::symlink_metadata(&path).ok()?.is_file().then_some(path)
}

fn same_bytes(path: &Path, bytes: &[u8]) -> bool {
    let Ok(mut file) = fs::File::open(path) else { return false; };
    if file.metadata().ok().map(|m| m.len()) != Some(bytes.len() as u64) { return false; }
    let mut buf = [0u8; 64 * 1024];
    for expected in bytes.chunks(buf.len()) {
        if file.read_exact(&mut buf[..expected.len()]).is_err() || &buf[..expected.len()] != expected {
            return false;
        }
    }
    true
}

// Keep logical index updates in RAM, not in an open SQLite transaction.
// Reads consult the overlay, including candidate digests from this batch;
// only the short flush takes a SQLite writer lock or touches its journal.
const BATCH_LIMIT:usize=128;
const BATCH_AGE:std::time::Duration=std::time::Duration::from_secs(5);
#[derive(Default)]
struct PendingRef {digest:Option<Option<String>>,stamp:Option<Option<String>>}
#[derive(Default)]
struct PendingIndex {
    refs:HashMap<String,PendingRef>,
    dirs:HashMap<String,Option<String>>,
    since:Option<std::time::Instant>,
}
impl PendingIndex {
    fn len(&self)->usize {self.refs.len()+self.dirs.len()}
    fn touch(&mut self) {self.since.get_or_insert_with(std::time::Instant::now);}
}
struct DedupIndex {
    db:Connection,
    root:PathBuf,
    pending:std::cell::RefCell<PendingIndex>,
    retry_at:std::cell::Cell<Option<std::time::Instant>>,
}
impl std::ops::Deref for DedupIndex {
    type Target=Connection;
    fn deref(&self)->&Connection {&self.db}
}
impl DedupIndex {
    fn room(&self)->rusqlite::Result<()> {
        if self.pending.borrow().len()>=BATCH_LIMIT {self.flush()?;}
        Ok(())
    }
    fn due(&self)->bool {
        let p=self.pending.borrow();
        p.len()>=BATCH_LIMIT || p.since.is_some_and(|at|at.elapsed()>=BATCH_AGE)
    }
    fn flush_due(&self){if self.due(){let _=self.flush();}}
    fn flush(&self)->rusqlite::Result<()> {
        if self.pending.borrow().len()==0{return Ok(())}
        if self.retry_at.get().is_some_and(|at|std::time::Instant::now()<at) {
            return Err(rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),None));
        }
        let mut pending=self.pending.borrow_mut();
        pending.dirs.retain(|path,stamp|match stamp {
            Some(stamp)=>checkpoint_safe(stamp)&&directory_stamp(&self.root.join(path)).as_deref()==Some(stamp),
            None=>true,
        });
        let result=(||->rusqlite::Result<()>{
            let tx=self.db.unchecked_transaction()?;
            for (path,entry) in &pending.refs {
                match &entry.digest {
                    Some(Some(digest))=>{tx.prepare_cached("INSERT INTO body_refs(path,digest) VALUES(?1,?2) ON CONFLICT(path) DO UPDATE SET digest=excluded.digest")?.execute(params![path,digest])?;},
                    Some(None)=>{tx.prepare_cached("DELETE FROM body_refs WHERE path=?1")?.execute([path])?;},None=>{}
                }
                match &entry.stamp {
                    Some(Some(stamp))=>{tx.prepare_cached("INSERT INTO processed(path,stamp) VALUES(?1,?2) ON CONFLICT(path) DO UPDATE SET stamp=excluded.stamp")?.execute(params![path,stamp])?;},
                    Some(None)=>{tx.prepare_cached("DELETE FROM processed WHERE path=?1")?.execute([path])?;},None=>{}
                }
            }
            // Publish directory checkpoints in the same commit as their
            // pending file fingerprints, never ahead of them.
            for (path,stamp) in &pending.dirs {
                if let Some(stamp)=stamp {tx.prepare_cached("INSERT INTO scanned_dirs(path,stamp) VALUES(?1,?2) ON CONFLICT(path) DO UPDATE SET stamp=excluded.stamp")?.execute(params![path,stamp])?;}
                else {tx.prepare_cached("DELETE FROM scanned_dirs WHERE path=?1")?.execute([path])?;}
            }
            tx.commit()
        })();
        if result.is_ok() {
            *pending=PendingIndex::default();
            self.retry_at.set(None);
        } else {
            // Leave the bounded overlay intact; a failed network write must
            // neither stamp a directory complete nor cause a busy retry loop.
            self.retry_at.set(Some(std::time::Instant::now()+BATCH_AGE));
            tracing::debug!("dedup index batch delayed: {:?}",result);
        }
        result
    }
    fn set_dir(&self,key:&str,stamp:Option<String>)->rusqlite::Result<()> {
        self.room()?;let mut pending=self.pending.borrow_mut();pending.touch();pending.dirs.insert(key.to_owned(),stamp);Ok(())
    }
    fn dir_matches(&self,key:&str,stamp:&str)->bool {
        if let Some(value)=self.pending.borrow().dirs.get(key){return value.as_deref()==Some(stamp);}
        self.db.prepare_cached("SELECT EXISTS(SELECT 1 FROM scanned_dirs WHERE path=?1 AND stamp=?2)")
            .and_then(|mut q|q.query_row(params![key,stamp],|r|r.get::<_,bool>(0))).unwrap_or(false)
    }
    fn candidates(&self,digest:&str,relative:&str)->Vec<String>{
        let pending=self.pending.borrow();
        let mut out:Vec<String>=pending.refs.iter().filter(|(p,r)|p.as_str()!=relative && r.digest.as_ref().and_then(|d|d.as_deref())==Some(digest)).take(8).map(|(p,_)|p.clone()).collect();
        if out.len()<8 {
            let paths=(||->rusqlite::Result<Vec<String>>{
                let limit=(8+pending.refs.len()).min(BATCH_LIMIT+9);
                let mut q=self.db.prepare_cached("SELECT path FROM body_refs WHERE digest=?1 AND path<>?2 LIMIT ?3")?;
                let rows=q.query_map(params![digest,relative,limit],|r|r.get::<_,String>(0))?;
                rows.collect()
            })().unwrap_or_default();
            for path in paths {
                if pending.refs.get(&path).is_some_and(|r|r.digest.is_some())||out.contains(&path){continue;}
                out.push(path);if out.len()==8{break;}
            }
        }
        out
    }
}
impl Drop for DedupIndex {fn drop(&mut self){if let Err(e)=self.flush(){tracing::debug!("dedup index writeback retained on disk only through the last commit: {e}");}}}

fn open_index(root: &Path) -> rusqlite::Result<DedupIndex> {
    let db = Connection::open(root.join(".body-dedup.sqlite3"))?;
    db.busy_timeout(std::time::Duration::from_secs(2))?;
    db.execute_batch("PRAGMA journal_mode=DELETE; PRAGMA synchronous=NORMAL; PRAGMA cache_size=-8192; PRAGMA temp_store=MEMORY; PRAGMA cache_spill=OFF;
        CREATE TABLE IF NOT EXISTS body_refs(path TEXT PRIMARY KEY, digest TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS body_digest ON body_refs(digest);
        CREATE TABLE IF NOT EXISTS processed(path TEXT PRIMARY KEY, stamp TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS scanned_dirs(path TEXT PRIMARY KEY, stamp TEXT NOT NULL);")?;
    Ok(DedupIndex{db,root:root.to_owned(),pending:Default::default(),retry_at:Default::default()})
}

// A portable fingerprint is intentionally cheap: no reading or hashing the
// contents just to discover whether an already handled file has changed.
fn stamp(meta: &fs::Metadata) -> Option<String> {
    if !meta.is_file() || meta.file_type().is_symlink() { return None; }
    let modified = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(format!("{}:{}", meta.len(), modified.as_nanos()))
}
fn file_stamp(path: &Path) -> Option<String> {
    stamp(&fs::symlink_metadata(path).ok()?)
}
fn has_stamp(db: &DedupIndex, relative: &str, fingerprint: &str) -> rusqlite::Result<bool> {
    if let Some(value)=db.pending.borrow().refs.get(relative).and_then(|r|r.stamp.as_ref()) {
        return Ok(value.as_deref()==Some(fingerprint));
    }
    db.prepare_cached("SELECT EXISTS(SELECT 1 FROM processed WHERE path=?1 AND stamp=?2)")?
        .query_row(params![relative, fingerprint], |row| row.get(0))
}
fn record_stamp(db: &DedupIndex, relative: &str, fingerprint: &str) -> rusqlite::Result<()> {
    db.room()?;let mut p=db.pending.borrow_mut();p.touch();
    p.refs.entry(relative.to_owned()).or_default().stamp=Some(Some(fingerprint.to_owned()));Ok(())
}
fn forget_index(db: &DedupIndex, relative: &str) {
    if db.room().is_err(){return;}
    let mut p=db.pending.borrow_mut();p.touch();
    p.refs.insert(relative.to_owned(),PendingRef{digest:Some(None),stamp:Some(None)});
    if let Some((parent,_))=relative.rsplit_once('/') {p.dirs.insert(parent.to_owned(),None);}
}
fn index_body(db: &DedupIndex, relative: &str, digest: &str, fingerprint: Option<&str>) -> bool {
    let Some(fp)=fingerprint else{return false;};
    if db.room().is_err(){return false;}
    let mut p=db.pending.borrow_mut();p.touch();
    p.refs.insert(relative.to_owned(),PendingRef{digest:Some(Some(digest.to_owned())),stamp:Some(Some(fp.to_owned()))});
    true
}
fn relative_raw_meta(root:&Path,path:&Path)->Option<String> {
    let rel=path.strip_prefix(root).ok()?;
    let mut parts=rel.components();
    if parts.next()? != Component::Normal("raw-live".as_ref()) || parts.next().is_none() || parts.next().is_some() {return None;}
    let key=path.file_stem()?.to_str()?;
    if path.extension()?.to_str()? != "cache" || key.len()!=64 || !key.bytes().all(|b|b.is_ascii_hexdigit()) {return None;}
    Some(rel.to_str()?.replace('\\',"/"))
}

// Some network filesystems report EEXIST for a concurrent directory
// creation. Accept it only if the requested path actually is a directory.
fn ensure_cache_dir_with(path: &Path, mut mkdir: impl FnMut(&Path)->io::Result<()>) -> io::Result<()> {
    for attempt in 0..3 {
        match mkdir(path) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind()==io::ErrorKind::AlreadyExists => {
                if path.is_dir() { return Ok(()); }
                if attempt==2 || path.is_file() { return Err(e); }
                std::thread::yield_now();
            }
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

fn ensure_cache_dir(path:&Path)->io::Result<()> {
    ensure_cache_dir_with(path, |p| fs::create_dir_all(p))
}

// A timestamp also separates restarts of the same PID. Exclusive creation
// retries collisions instead of removing or truncating another writer's file.
fn temporary_path(dest: &Path, purpose: &str) -> PathBuf {
    let now=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    dest.with_extension(format!("tmp-{purpose}-{}-{now}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)))
}
fn create_temp_with(mut candidate:impl FnMut()->PathBuf)->io::Result<(PathBuf,fs::File)> {
    for _ in 0..16 {
        let path=candidate();
        match fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file)=>return Ok((path,file)),
            Err(e) if e.kind()==io::ErrorKind::AlreadyExists=>continue,
            Err(e)=>return Err(e),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists,"cache temporary filename collision limit reached"))
}
fn create_temp(dest:&Path)->io::Result<(PathBuf,fs::File)> {
    create_temp_with(||temporary_path(dest,"write"))
}

fn replace_with(tmp:&Path,dest:&Path,mut rename:impl FnMut(&Path,&Path)->io::Result<()>)->io::Result<()> {
    match rename(tmp,dest) {
        Ok(())=>{
            // POSIX rename of two names for the same inode can leave both.
            let _=fs::remove_file(tmp);
            Ok(())
        },
        Err(e) if matches!(e.kind(),io::ErrorKind::AlreadyExists|io::ErrorKind::PermissionDenied) && dest.is_file()=>{
            // A fixed .backup name can survive a crash and make every later
            // Windows/SMB replacement fail with EEXIST. Use a fresh name.
            let mut backup=None;
            for _ in 0..16 {
                let candidate=temporary_path(dest,"backup");
                match rename(dest,&candidate) {
                    Ok(())=>{backup=Some(candidate);break;},
                    Err(e) if e.kind()==io::ErrorKind::AlreadyExists=>continue,
                    Err(e)=>return Err(e),
                }
            }
            let backup=backup.ok_or_else(||io::Error::new(io::ErrorKind::AlreadyExists,"cache backup filename collision limit reached"))?;
            match rename(tmp,dest) {
                Ok(())=>{let _=fs::remove_file(&backup);let _=fs::remove_file(tmp);Ok(())},
                Err(e)=>{
                    // A second process may have published in the gap. Never
                    // overwrite its new entry in an attempt to restore ours.
                    if !dest.exists() {let _=rename(&backup,dest);}
                    Err(e)
                },
            }
        },
        Err(e)=>Err(e),
    }
}
fn replace(tmp:&Path,dest:&Path)->io::Result<()> {
    replace_with(tmp,dest,|a,b|fs::rename(a,b))
}

fn phase_error(phase:&str,path:&Path,error:io::Error)->io::Error {
    io::Error::new(error.kind(),format!("{phase} {}: {error}",path.display()))
}

// Metadata uses the same exclusive temp creation and portable replacement as
// body files. Both operations run on the cache worker, never the request path.
pub(crate) async fn stage_cache_file(dest:&Path,bytes:Vec<u8>)->io::Result<PathBuf>{
    let dest=dest.to_owned();
    tokio::task::spawn_blocking(move||{
        let parent=dest.parent().ok_or_else(||io::Error::new(io::ErrorKind::InvalidInput,"cache metadata has no parent"))?;
        ensure_cache_dir(parent).map_err(|e|phase_error("create cache directory",parent,e))?;
        let (tmp,mut file)=create_temp(&dest).map_err(|e|phase_error("create metadata temporary file",&dest,e))?;
        if let Err(e)=file.write_all(&bytes) {drop(file);let _=fs::remove_file(&tmp);return Err(phase_error("write metadata temporary file",&tmp,e));}
        drop(file);
        Ok(tmp)
    }).await.map_err(io::Error::other)?
}
pub(crate) async fn publish_cache_file(tmp:PathBuf,dest:&Path)->io::Result<()>{
    let dest=dest.to_owned();
    tokio::task::spawn_blocking(move||{
        if let Err(e)=replace(&tmp,&dest){let _=fs::remove_file(&tmp);return Err(phase_error("publish cache metadata",&dest,e));}
        Ok(())
    }).await.map_err(io::Error::other)?
}

// Write a complete immutable body before publishing its metadata. Every writer
// uses replacement, not truncation, so changing one URL cannot mutate others.
fn write_body_sync(data_dir: &Path, dest: &Path, bytes: &[u8]) -> io::Result<bool> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let root = data_dir.join("cache");
    let relative = relative_body(&root, dest)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid managed cache body path"))?;
    ensure_cache_dir(dest.parent().unwrap())?;
    let mut tmp = tempfile(dest);
    let digest = hex::encode(Sha256::digest(bytes));
    let db = open_index(&root).ok();
    let mut linked = false;
    if let Some(db) = &db {
        let paths=db.candidates(&digest,&relative);
        for candidate in paths {
            let Some(source) = safe_body(&root, &candidate) else {
                forget_index(db, &candidate);
                continue;
            };
            // Verify the linked bytes rather than trusting an index entry. If a
            // concurrent external writer replaced the candidate, reject it.
            if fs::hard_link(&source, &tmp).is_ok() {
                if same_bytes(&tmp, bytes) { linked = true; break; }
                let _ = fs::remove_file(&tmp);
                forget_index(db, &candidate);
            }
        }
    }
    if !linked && safe_body(&root, &relative).is_some_and(|p| same_bytes(&p, bytes)) {
        // Already has the correct bytes (e.g. the first legacy copy). Index it
        // without rewriting it or disturbing its file modification time.
        if let Some(db) = &db {
            index_body(db, &relative, &digest, file_stamp(dest).as_deref());
        }
        return Ok(false);
    }
    if !linked {
        let (fresh,mut file)=create_temp(dest)?;
        tmp=fresh;
        if let Err(e) = file.write_all(bytes) { let _ = fs::remove_file(&tmp); return Err(e); }
        drop(file);
    }
    if let Err(e) = replace(&tmp, dest) { let _ = fs::remove_file(&tmp); return Err(e); }
    if let Some(db) = &db {
        index_body(db, &relative, &digest, file_stamp(dest).as_deref());
    }
    Ok(linked)
}

// A per-path revision lock keeps the background linker from ever publishing
// bytes from an earlier write or resurrecting a removed cache entry. Only the
// final rename takes this lock; hashing, SQLite and comparisons run elsewhere.
type Revision = Arc<Mutex<u64>>;
fn revision(path: &Path) -> Revision {
    static REVISIONS: OnceLock<Mutex<HashMap<PathBuf, Weak<Mutex<u64>>>>> = OnceLock::new();
    let mut map=REVISIONS.get_or_init(Default::default).lock().unwrap_or_else(|e|e.into_inner());
    if let Some(r)=map.get(path).and_then(Weak::upgrade) { return r; }
    if map.len() >= 2048 { map.retain(|_,r|r.strong_count()>0); }
    let r=Arc::new(Mutex::new(0));
    map.insert(path.to_owned(),Arc::downgrade(&r));
    r
}
fn tempfile(dest: &Path) -> PathBuf {
    temporary_path(dest,"link")
}
enum Job {
    Body {root: PathBuf, path: PathBuf, revision: Revision, expected: u64},
    Forget {root:PathBuf, path:PathBuf},
    ForgetWayback {root:PathBuf},
    Backfill(Backfill),
    Barrier(mpsc::Sender<()>),
}

struct DirectoryWalk {path:PathBuf, entries:fs::ReadDir, initial:Option<String>, leaf:bool, complete:bool}
pub(crate) fn checkpoint_safe(stamp:&str)->bool {
    let now=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok().map(|t|t.as_nanos()).unwrap_or(0);
    stamp.parse::<u128>().ok().is_some_and(|t|now.saturating_sub(t)>=2_000_000_000)
}
fn directory_stamp(path:&Path)->Option<String> {
    let meta=fs::symlink_metadata(path).ok()?;
    if !meta.is_dir() || meta.file_type().is_symlink() {return None;}
    let modified=meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(modified.as_nanos().to_string())
}
fn directory_key(root:&Path,path:&Path)->Option<String> {Some(path.strip_prefix(root).ok()?.to_str()?.replace('\\',"/"))}
fn open_directory(db:&DedupIndex,root:&Path,path:PathBuf,catch_up:bool)->Option<DirectoryWalk> {
    let key=directory_key(root,&path)?;
    let initial=directory_stamp(&path)?;
    // Only completed leaf directories are stamped. A parent directory can
    // have unchanged mtime while a descendant receives new files.
    if !catch_up && db.dir_matches(&key,&initial) {return None;}
    let entries=fs::read_dir(&path).ok()?;
    Some(DirectoryWalk{path,entries,initial:Some(initial),leaf:true,complete:true})
}
fn finish_directory(db:&DedupIndex,root:&Path,walk:DirectoryWalk) {
    // A changed directory is not checkpointed: a concurrent writer or our
    // own hard-link replacement could have changed the enumeration. Its
    // already processed files will still be skipped on the next visit.
    if walk.leaf && walk.complete {
        if let (Some(key),Some(fp))=(directory_key(root,&walk.path),walk.initial) {
            if directory_stamp(&walk.path).as_deref()==Some(&fp) {
                let _=db.set_dir(&key,Some(fp));
            }
        }
    }
}

// A lazy, throttled directory walk. Every scan checks persisted fingerprints,
// including the exceptional catch-up scan if both bounded job queues overflow.
struct Backfill {
    root: PathBuf,
    dirs: Vec<PathBuf>,
    stack: Vec<DirectoryWalk>,
    runtime: Option<tokio::runtime::Handle>,
    retry_raw: Option<(PathBuf,u8,std::time::Instant)>,
    catch_up:bool,
}
impl Backfill {
    fn new(root:PathBuf, runtime:Option<tokio::runtime::Handle>,catch_up:bool) -> Self {
        let dirs=["wayback","protoweb","raw-live"].into_iter().map(|name|root.join(name)).collect();
        Self{root,dirs,stack:Vec::new(),runtime,retry_raw:None,catch_up}
    }
    fn raw_step(&mut self,db:&DedupIndex,path:PathBuf,attempt:u8) -> bool {
        let Some(relative)=relative_raw_meta(&self.root,&path) else {return true;};
        let Some(fp)=file_stamp(&path) else {return false;};
        if has_stamp(db,&relative,&fp).unwrap_or(false) {return true;}
        let (Some(runtime),Some(dir))=(&self.runtime,self.root.parent()) else {return false;};
        // Exactly one migration at a time; don't spawn an unbounded queue of
        // tasks or restart the whole cache scan because a single path is busy.
        if runtime.block_on(crate::raw_cache::migrate_legacy_idle(dir,&path)) {
            return file_stamp(&path).is_some_and(|fp|record_stamp(db,&relative,&fp).is_ok());
        } else if attempt<3 {
            self.retry_raw=Some((path,attempt+1,std::time::Instant::now()+std::time::Duration::from_secs(2)));
        }
        // A persistently busy or unavailable file can be revisited on a future
        // startup; never retry it indefinitely in the background.
        false
    }
    fn step(&mut self,db:&DedupIndex) -> bool {
        if let Some((path,attempt,at))=self.retry_raw.take() {
            if std::time::Instant::now()<at {self.retry_raw=Some((path,attempt,at));}
            else if !self.raw_step(db,path,attempt) && self.retry_raw.is_none() {if let Some(top)=self.stack.last_mut(){top.complete=false;}}
            return true;
        }
        if let Some(top)=self.stack.last_mut() {
            match top.entries.next() {
                Some(Ok(entry)) => {
                    let path=entry.path();
                    if let Ok(kind)=entry.file_type() {
                        if kind.is_dir() {
                            top.leaf=false;
                            if let Some(walk)=open_directory(db,&self.root,path,self.catch_up){self.stack.push(walk);}
                        } else if kind.is_file() {
                            match path.extension().and_then(|v|v.to_str()) {
                                Some("body") => {
                                    let r=revision(&path);
                                    let expected=*r.lock().unwrap_or_else(|e|e.into_inner());
                                    let _guard=LOCK.lock().unwrap_or_else(|e|e.into_inner());
                                    if dedup_existing(db,&self.root,&path,&r,expected,false)==DedupOutcome::Deferred {top.complete=false;}
                                },
                                Some("cache") => {if !self.raw_step(db,path,0) && self.retry_raw.is_none(){if let Some(top)=self.stack.last_mut(){top.complete=false;}}},
                                _=>{}
                            }
                        }
                    }
                    else {top.complete=false;}
                },
                Some(Err(_))=>{top.complete=false;},
                None=>{if let Some(walk)=self.stack.pop(){finish_directory(db,&self.root,walk);}}
            }
            true
        } else if let Some(dir)=self.dirs.pop() {
            if let Some(walk)=open_directory(db,&self.root,dir,self.catch_up){self.stack.push(walk);}
            true
        } else {false}
    }
}

/// Opportunistic one-pass startup backfill. Already handled files aren't read.
pub fn start_idle_backfill(data_dir:&Path) {
    let root=data_dir.join("cache");
    let force=std::env::var("RETROWEB_FORCE_NETWORK_DEDUP")
        .is_ok_and(|v|matches!(v.trim().to_ascii_lowercase().as_str(),"1"|"true"|"yes"|"on"));
    let disabled=!force && network_mount::is_network_mount(&root);
    NETWORK_DEDUP_DISABLED.store(disabled,Ordering::Release);
    if disabled {
        tracing::info!(cache=%root.display(),"automatic cache deduplication disabled on network storage; run cache compaction locally instead");
        return;
    }
    enqueue(Job::Backfill(Backfill::new(root,tokio::runtime::Handle::try_current().ok(),false)));
}

// Keep exceptional overflow work by path rather than throwing away all scan
// progress. This is memory-only and never blocks a response on network I/O.
const OVERFLOW_LIMIT:usize=8192;
#[derive(Default)]
struct Overflow {
    jobs:HashMap<PathBuf,Job>,
    scan_dirs:HashSet<(PathBuf,PathBuf)>,
    scan_roots:HashSet<PathBuf>,
}
fn overflow()->&'static Mutex<Overflow> {
    static OVERFLOW:OnceLock<Mutex<Overflow>>=OnceLock::new();
    OVERFLOW.get_or_init(Default::default)
}
fn queue_overflow(job:Job) {
    let Job::Body{root,path,revision,expected}=&job else {return;};
    let mut pending=overflow().lock().unwrap_or_else(|e|e.into_inner());
    if pending.jobs.len()<OVERFLOW_LIMIT || pending.jobs.contains_key(path) {
        if matches!(pending.jobs.get(path),Some(Job::Body{revision:old,expected:old_expected,..}) if Arc::ptr_eq(old,revision) && old_expected>expected){return;}
        pending.jobs.insert(path.clone(),job);
    } else if pending.scan_dirs.len()<4096 {
        if let Some(dir)=path.parent(){pending.scan_dirs.insert((root.clone(),dir.to_owned()));}
    } else {pending.scan_roots.insert(root.clone());}
}
fn pop_overflow()->Option<Job> {
    let mut pending=overflow().lock().unwrap_or_else(|e|e.into_inner());
    let key=pending.jobs.keys().next()?.clone();
    pending.jobs.remove(&key)
}
fn take_catch_up()->(HashSet<PathBuf>,HashSet<(PathBuf,PathBuf)>) {
    let mut pending=overflow().lock().unwrap_or_else(|e|e.into_inner());
    (std::mem::take(&mut pending.scan_roots),std::mem::take(&mut pending.scan_dirs))
}
// Keep one SQLite connection per active root, not one open/schema check for
// every asset. Close handles when the worker goes idle. Failed opens are
// suppressed for the rest of that work burst instead of hammering the share.
fn index_for<'a>(indexes:&'a mut HashMap<PathBuf,Option<DedupIndex>>,root:&Path)->Option<&'a DedupIndex> {
    indexes.entry(root.to_owned()).or_insert_with(||open_index(root).ok()).as_ref()
}
const WORK_PACE:std::time::Duration=std::time::Duration::from_millis(100);
static INDEX_STOP:AtomicBool=AtomicBool::new(false);
static INDEX_STOPPED:AtomicBool=AtomicBool::new(false);
pub(crate) fn request_shutdown(){
    INDEX_STOP.store(true,Ordering::Release);
    if let Some(tx)=worker(){let (done,_)=mpsc::channel();let _=tx.try_send(Job::Barrier(done));}
    else {INDEX_STOPPED.store(true,Ordering::Release);}
}
pub(crate) fn shutdown_finished()->bool {INDEX_STOPPED.load(Ordering::Acquire)}
fn worker() -> Option<&'static mpsc::SyncSender<Job>> {
    static WORKER: OnceLock<Option<mpsc::SyncSender<Job>>> = OnceLock::new();
    if NETWORK_DEDUP_DISABLED.load(Ordering::Acquire) {return None;}
    WORKER.get_or_init(|| {
        let (tx,rx)=mpsc::sync_channel(1024);
        std::thread::Builder::new().name("cache-dedup".into()).spawn(move || {
            let mut scans=VecDeque::<Backfill>::new();
            let mut roots=HashMap::<PathBuf,Option<tokio::runtime::Handle>>::new();
            let mut indexes=HashMap::<PathBuf,Option<DedupIndex>>::new();
            let mut last_work=std::time::Instant::now();
            'work: loop {
                if INDEX_STOP.load(Ordering::Acquire){break;}
                for db in indexes.values().flatten(){db.flush_due();}
                let received=match rx.try_recv() {
                    Ok(job)=>Ok(job),
                    Err(mpsc::TryRecvError::Disconnected)=>break,
                    Err(mpsc::TryRecvError::Empty)=>{
                        if let Some(job)=pop_overflow() {Ok(job)}
                        else {
                            if scans.is_empty() {
                                let (full,dirs)=take_catch_up();
                                for (root,dir) in dirs {
                                    if full.contains(&root){continue;}
                                    let mut scan=Backfill::new(root.clone(),roots.get(&root).cloned().flatten(),true);
                                    scan.dirs=vec![dir];scans.push_back(scan);
                                }
                                for root in full {scans.push_back(Backfill::new(root.clone(),roots.get(&root).cloned().flatten(),true));}
                            }
                            if scans.is_empty() && indexes.is_empty() {rx.recv().map_err(|_|mpsc::RecvTimeoutError::Disconnected)}
                            else {rx.recv_timeout(if scans.is_empty(){std::time::Duration::from_secs(2)}else{WORK_PACE})}
                        }
                    },
                };
                if INDEX_STOP.load(Ordering::Acquire){break;}
                let job=match received {
                    Ok(job)=>job,
                    Err(mpsc::RecvTimeoutError::Timeout)=>{
                        if idle() {
                            if let Some(mut scan)=scans.pop_front() {
                                last_work=std::time::Instant::now();
                                if let Some(db)=index_for(&mut indexes,&scan.root) {
                                    if scan.step(db){scans.push_back(scan);}
                                }
                            } else {
                                for db in indexes.values().flatten(){let _=db.flush();}
                                // Keep SQLite's clean page cache across browsing bursts.
                                if last_work.elapsed()>=std::time::Duration::from_secs(60){indexes.clear();}
                            }
                        }
                        continue;
                    },
                    Err(mpsc::RecvTimeoutError::Disconnected)=>break,
                };
                if let Job::Barrier(done)=job {indexes.clear();let _=done.send(()); continue;}
                if let Job::Backfill(scan)=job {
                    roots.insert(scan.root.clone(),scan.runtime.clone());
                    if !scans.iter().any(|s|s.root==scan.root) {scans.push_back(scan);}
                    continue;
                }
                loop {
                    std::thread::sleep(WORK_PACE);
                    if INDEX_STOP.load(Ordering::Acquire){break 'work;}
                    for db in indexes.values().flatten(){db.flush_due();}
                    if idle(){break;}
                }
                last_work=std::time::Instant::now();
                let _guard=LOCK.lock().unwrap_or_else(|e|e.into_inner());
                match job {
                    Job::Body{root,path,revision,expected} => {
                        if let Some(db)=index_for(&mut indexes,&root) {dedup_existing(db,&root,&path,&revision,expected,true);}
                    },
                    Job::Forget{root,path} => {
                        if !path.exists() {
                            if let (Some(relative),Some(db))=(relative_body(&root,&path).or_else(||relative_raw_meta(&root,&path)),index_for(&mut indexes,&root)) {forget_index(db,&relative);}
                        }
                    },
                    Job::ForgetWayback{root} => {if let Some(db)=index_for(&mut indexes,&root) {prune_wayback(db,&root);}},
                    Job::Barrier(_) | Job::Backfill(_) => unreachable!(),
                }
            }
            indexes.clear(); // flush the current batches, not the unbounded work queue
            INDEX_STOPPED.store(true,Ordering::Release);
        }).ok().map(|_|tx)
    }).as_ref()
}
fn enqueue(job: Job) {
    if let Some(tx)=worker() {
        if let Err(mpsc::TrySendError::Full(job))=tx.try_send(job) {queue_overflow(job);}
    }
}

// A deferred item must not mark its parent directory complete.
#[derive(Debug,PartialEq,Eq)]
enum DedupOutcome { AlreadyDone, Hashed, Deferred }
// Fresh writes force a check even on filesystems with coarse mtimes.
fn dedup_existing(db:&DedupIndex,root: &Path, dest: &Path, version: &Revision, expected: u64, force: bool) -> DedupOutcome {
    let Some(relative)=relative_body(root,dest) else {return DedupOutcome::Deferred;};
    if *version.lock().unwrap_or_else(|e|e.into_inner())!=expected {return DedupOutcome::Deferred;}
    let Ok(meta)=fs::symlink_metadata(dest) else {return DedupOutcome::Deferred;};
    let Some(fp)=stamp(&meta) else {return DedupOutcome::Deferred;};
    if !force {
        if has_stamp(db,&relative,&fp).unwrap_or(false) {return DedupOutcome::AlreadyDone;}
        // Upgrade a pre-fingerprint index without re-reading every already
        // indexed body on an existing network drive. Stale legacy digests
        // are still byte-verified before any linking, just as previously.
        let old=if db.pending.borrow().refs.contains_key(&relative){None}else{db.prepare_cached("SELECT digest FROM body_refs WHERE path=?1 AND NOT EXISTS(SELECT 1 FROM processed WHERE path=?1)")
            .and_then(|mut q|q.query_row([&relative],|r|r.get::<_,String>(0)).optional()).ok().flatten()};
        if old.is_some() {return if record_stamp(db,&relative,&fp).is_ok() {DedupOutcome::AlreadyDone} else {DedupOutcome::Deferred};}
    }
    let Some(path)=safe_body(root,&relative) else {return DedupOutcome::Deferred;};
    // Oversized entries are intentionally left alone, but remembered so the
    // background scan doesn't keep trying them. Offline compact can retry.
    if meta.len()>128*1024*1024 {return if record_stamp(db,&relative,&fp).is_ok() {DedupOutcome::AlreadyDone} else {DedupOutcome::Deferred};}
    let Ok(bytes)=fs::read(&path) else {return DedupOutcome::Deferred;};
    let digest=hex::encode(Sha256::digest(&bytes));
    let paths=db.candidates(&digest,&relative);
    let mut published_stamp=fp.clone();
    for candidate in paths {
        let Some(source)=safe_body(root,&candidate) else {forget_index(db,&candidate);continue;};
        let tmp=tempfile(dest);
        if let Err(e)=fs::hard_link(&source,&tmp) {
            if matches!(e.kind(),io::ErrorKind::Unsupported|io::ErrorKind::PermissionDenied) {break;}
            continue;
        }
        if !same_bytes(&tmp,&bytes) {
            let _=fs::remove_file(&tmp);
            forget_index(db,&candidate);
            continue;
        }
        let published=if let Ok(current)=version.try_lock() {
            if *current==expected && file_stamp(dest).as_deref()==Some(&fp) {replace(&tmp,dest).is_ok()} else {false}
        } else {false};
        let _=fs::remove_file(&tmp);
        if !published {return DedupOutcome::Deferred;}
        // Hard links share the candidate's metadata, which may have a
        // different modification time. Record the *published* fingerprint.
        let Some(stamp)=file_stamp(dest) else {return DedupOutcome::Deferred;};
        published_stamp=stamp;
        break;
    }
    // Never persist a completion stamp for a concurrently replaced body. The
    // fingerprint belongs to the bytes verified above, not the next write.
    if *version.lock().unwrap_or_else(|e|e.into_inner())==expected && file_stamp(dest).as_deref()==Some(&published_stamp) {
        if index_body(db,&relative,&digest,Some(&published_stamp)) {return DedupOutcome::Hashed;}
    }
    DedupOutcome::Deferred
}

pub(crate) fn forget_raw_meta(data_dir:&Path,path:&Path) {
    let root=data_dir.join("cache");
    if relative_raw_meta(&root,path).is_some() {enqueue(Job::Forget{root,path:path.to_owned()});}
}

/// Foreground cache storage only publishes complete bytes. It never waits for
/// SQLite, content hashing, duplicate verification, or any unrelated cache path.
pub async fn write_body(data_dir: &Path, dest: &Path, bytes: Vec<u8>) -> io::Result<()> {
    note_activity();
    let root=data_dir.join("cache");
    relative_body(&root,dest).ok_or_else(||io::Error::new(io::ErrorKind::InvalidInput,"invalid managed cache body path"))?;
    let dest=dest.to_owned();
    tokio::task::spawn_blocking(move || {
        let version=revision(&dest);
        let parent=dest.parent().unwrap();
        ensure_cache_dir(parent).map_err(|e|phase_error("create cache directory",parent,e))?;
        let (tmp,mut file)=create_temp(&dest).map_err(|e|phase_error("create body temporary file",&dest,e))?;
        if let Err(e)=file.write_all(&bytes) {drop(file);let _=fs::remove_file(&tmp);return Err(phase_error("write body temporary file",&tmp,e));}
        drop(file);
        let expected={
            let mut generation=version.lock().unwrap_or_else(|e|e.into_inner());
            if let Err(e)=replace(&tmp,&dest) {let _=fs::remove_file(&tmp);return Err(phase_error("publish cache body",&dest,e));}
            *generation=generation.wrapping_add(1);
            *generation
        };
        enqueue(Job::Body{root,path:dest,revision:version,expected});
        Ok(())
    }).await.map_err(io::Error::other)?
}

/// Eviction coordinates only with the same path's final rename, while index
/// cleanup is deferred to the same advisory worker.
pub async fn remove_body(data_dir: &Path,path: &Path) {
    let root=data_dir.join("cache");
    if relative_body(&root,path).is_none() {return;}
    let path=path.to_owned();
    let _=tokio::task::spawn_blocking(move || {
        let version=revision(&path);
        let removed={
            let mut generation=version.lock().unwrap_or_else(|e|e.into_inner());
            *generation=generation.wrapping_add(1);
            fs::remove_file(&path).is_ok()
        };
        if removed {enqueue(Job::Forget{root,path});}
    }).await;
}

fn prune_wayback(db:&DedupIndex,root: &Path) {
    if db.flush().is_err(){return;}
    let _=db.execute("DELETE FROM scanned_dirs WHERE path='wayback' OR path LIKE 'wayback/%'",[]);
    let paths=(|| -> rusqlite::Result<Vec<String>> {
        let mut query=db.prepare_cached("SELECT path FROM body_refs WHERE path LIKE 'wayback/%' UNION SELECT path FROM processed WHERE path LIKE 'wayback/%'")?;
        let rows=query.query_map([],|row|row.get::<_,String>(0))?;
        rows.collect()
    })().unwrap_or_default();
    for path in paths {
        if safe_body(root,&path).is_none() {forget_index(db,&path);}
    }
}

/// An explicit administrative clear is allowed to wait for the background
/// worker so it cannot relink a deleted Wayback body during the clear.
pub async fn clear_wayback(data_dir: &Path) -> io::Result<()> {
    let root=data_dir.join("cache");
    tokio::task::spawn_blocking(move || {
        {
            let _guard=LOCK.lock().unwrap_or_else(|e|e.into_inner());
            let path=root.join("wayback");
            if path.exists() {fs::remove_dir_all(&path)?;}
            fs::create_dir_all(path)?;
        }
        enqueue(Job::ForgetWayback{root});
        Ok(())
    }).await.map_err(io::Error::other)?
}

async fn flush_background() {
    // Offline maintenance/tests can explicitly wait for the queued work.
    let _=tokio::task::spawn_blocking(||{
        if let Some(tx)=worker() {
            let (done,wait)=mpsc::channel();
            if tx.send(Job::Barrier(done)).is_ok() {let _=wait.recv();}
        }
    }).await;
}

#[derive(Default)]
pub struct CompactStats {
    pub examined: usize,
    pub linked: usize,
    pub shared_bytes: u64,
    pub skipped: usize,
}

fn compact_dir(data_dir: &Path, dir: &Path, stats: &mut CompactStats) -> io::Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        if kind.is_dir() {
            compact_dir(data_dir, &path, stats)?;
        } else if kind.is_file() && path.extension().and_then(|v| v.to_str()) == Some("body") {
            stats.examined += 1;
            // Do not load arbitrary enormous legacy files; normal writes can
            // deduplicate larger entries without this maintenance memory cost.
            if entry.metadata()?.len() > 128 * 1024 * 1024 { stats.skipped += 1; continue; }
            match fs::read(&path).and_then(|body| {
                write_body_sync(data_dir, &path, &body).map(|linked| (linked, body.len()))
            }) {
                Ok((true, len)) => { stats.linked += 1; stats.shared_bytes += len as u64; },
                Ok((false, _)) => {},
                Err(_) => stats.skipped += 1,
            }
        }
    }
    Ok(())
}

/// Offline maintenance. Existing body files are compacted in place; raw-live
/// legacy inline files are migrated first. No cache entry is deleted.
pub async fn compact(data_dir: &Path) -> io::Result<CompactStats> {
    crate::raw_cache::migrate_legacy(data_dir).await?;
    flush_background().await;
    let data_dir = data_dir.to_owned();
    tokio::task::spawn_blocking(move || {
        let mut stats = CompactStats::default();
        for name in ["wayback", "protoweb", "raw-live"] {
            compact_dir(&data_dir, &data_dir.join("cache").join(name), &mut stats)?;
        }
        // Prune stale paths; no body data resides in the index.
        if let Ok(db) = open_index(&data_dir.join("cache")) {
            let root = data_dir.join("cache");
            if let Ok(mut query) = db.prepare("SELECT path FROM body_refs") {
                if let Ok(rows) = query.query_map([], |row| row.get::<_, String>(0)) {
                    let stale: Vec<_> = rows.filter_map(Result::ok)
                        .filter(|p| safe_body(&root, p).is_none()).collect();
                    for path in stale { forget_index(&db,&path); }
                }
            }
        }
        Ok(stats)
    }).await.map_err(io::Error::other)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{protoweb_upstream::{ProtoWebHit, store_protoweb_cache, load_protoweb_cache, cache_paths}, raw_cache};

    #[test]
    fn buffered_dedup_updates_share_one_commit_and_overlay_candidates() {
        let root=std::env::temp_dir().join(format!("retroweb-dedup-batch-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
        fs::create_dir_all(&root).unwrap();
        let db=open_index(&root).unwrap();
        let reader=Connection::open(root.join(".body-dedup.sqlite3")).unwrap();
        let version: u64=reader.query_row("PRAGMA data_version",[],|r|r.get(0)).unwrap();
        for n in 0..64 {
            let path=format!("protoweb/batch/{n}.body");
            assert!(index_body(&db,&path,"identical",Some("10:123")));
            assert!(has_stamp(&db,&path,"10:123").unwrap());
        }
        assert!(!db.candidates("identical","unrelated").is_empty());
        assert_eq!(reader.query_row("SELECT count(*) FROM body_refs",[],|r|r.get::<_,usize>(0)).unwrap(),0);
        assert_eq!(reader.query_row("PRAGMA data_version",[],|r|r.get::<_,u64>(0)).unwrap(),version);
        forget_index(&db,"protoweb/batch/0.body");
        assert!(!has_stamp(&db,"protoweb/batch/0.body","10:123").unwrap());
        db.flush().unwrap();
        assert_eq!(reader.query_row("SELECT count(*) FROM body_refs",[],|r|r.get::<_,usize>(0)).unwrap(),63);
        assert_eq!(reader.query_row("SELECT count(*) FROM processed",[],|r|r.get::<_,usize>(0)).unwrap(),63);
        assert_eq!(reader.query_row("PRAGMA data_version",[],|r|r.get::<_,u64>(0)).unwrap(),version+1);
        drop(reader);drop(db);
        let db=open_index(&root).unwrap();
        assert!(has_stamp(&db,"protoweb/batch/63.body","10:123").unwrap());
        drop(db);let _=fs::remove_dir_all(root);
    }

    #[test]
    fn smb_directory_and_temp_collisions_are_recoverable() {
        let root=std::env::temp_dir().join(format!("retroweb-collisions-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
        fs::create_dir_all(&root).unwrap();
        let eexist=||io::Error::from(io::ErrorKind::AlreadyExists);
        // SMB may report that another writer already created the directory.
        ensure_cache_dir_with(&root,|_|Err(eexist())).unwrap();
        let stale=root.join("stale.tmp");
        fs::write(&stale,b"other writer").unwrap();
        assert_eq!(ensure_cache_dir_with(&stale,|_|Err(eexist())).unwrap_err().kind(),io::ErrorKind::AlreadyExists);
        let fresh=root.join("fresh.tmp");
        let mut candidates=[stale.clone(),fresh.clone()].into_iter();
        let (path,mut file)=create_temp_with(||candidates.next().unwrap()).unwrap();
        assert_eq!(path,fresh);
        file.write_all(b"new").unwrap();drop(file);
        assert_eq!(fs::read(&stale).unwrap(),b"other writer");
        assert_eq!(fs::read(&fresh).unwrap(),b"new");
        let _=fs::remove_dir_all(root);
    }

    #[test]
    fn smb_rename_refusing_replacement_recovers_without_touching_stale_backup() {
        let root=std::env::temp_dir().join(format!("retroweb-rename-collision-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
        fs::create_dir_all(&root).unwrap();
        let dest=root.join("cached.body");
        let tmp=root.join("cached.body.tmp");
        let stale=tmp.with_extension("backup");
        fs::write(&dest,b"old").unwrap();
        fs::write(&tmp,b"new").unwrap();
        fs::write(&stale,b"previous interrupted backup").unwrap();
        // Simulate SMB that refuses rename-over-existing, plus a collision
        // allocating the first backup name. The old code reused stale.
        let mut backup_collision=true;
        replace_with(&tmp,&dest,|a,b|{
            if b.exists(){return Err(io::Error::from(io::ErrorKind::AlreadyExists));}
            if a==dest && backup_collision{backup_collision=false;return Err(io::Error::from(io::ErrorKind::AlreadyExists));}
            fs::rename(a,b)
        }).unwrap();
        assert_eq!(fs::read(&dest).unwrap(),b"new");
        assert_eq!(fs::read(&stale).unwrap(),b"previous interrupted backup");
        assert!(!tmp.exists());
        // When publishing the new entry fails, restore the previous one.
        fs::write(&tmp,b"third").unwrap();
        let error=replace_with(&tmp,&dest,|a,b|{
            if b.exists(){return Err(io::Error::from(io::ErrorKind::AlreadyExists));}
            if a==tmp && b==dest{return Err(io::Error::from(io::ErrorKind::PermissionDenied));}
            fs::rename(a,b)
        }).unwrap_err();
        assert_eq!(error.kind(),io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read(&dest).unwrap(),b"new");
        assert_eq!(fs::read(&tmp).unwrap(),b"third");
        let _=fs::remove_dir_all(root);
    }

    #[test]
    fn checkpoints_survive_reopen_and_only_changed_bodies_are_hashed() {
        let root=std::env::temp_dir().join(format!("retroweb-dedup-checkpoints-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
        let first=root.join("protoweb/test/old.body");
        let fresh=root.join("protoweb/test/new.body");
        fs::create_dir_all(first.parent().unwrap()).unwrap();
        fs::write(&first,b"previously handled").unwrap();
        fs::write(&fresh,b"unindexed").unwrap();
        let old_key=relative_body(&root,&first).unwrap();
        let fresh_key=relative_body(&root,&fresh).unwrap();
        let r1=revision(&first);let r2=revision(&fresh);
        // Simulate a database from the previous release, without checkpoints.
        let old_db=Connection::open(root.join(".body-dedup.sqlite3")).unwrap();
        old_db.execute_batch("CREATE TABLE body_refs(path TEXT PRIMARY KEY,digest TEXT NOT NULL)").unwrap();
        old_db.execute("INSERT INTO body_refs VALUES(?1,?2)",params![old_key,hex::encode(Sha256::digest(b"previously handled"))]).unwrap();
        drop(old_db);
        let db=open_index(&root).unwrap();
        assert_eq!(dedup_existing(&db,&root,&first,&r1,0,false),DedupOutcome::AlreadyDone);
        assert_eq!(dedup_existing(&db,&root,&fresh,&r2,0,false),DedupOutcome::Hashed);
        assert!(has_stamp(&db,&old_key,&file_stamp(&first).unwrap()).unwrap());
        assert!(has_stamp(&db,&fresh_key,&file_stamp(&fresh).unwrap()).unwrap());
        drop(db);
        let db=open_index(&root).unwrap();
        for (p,r) in [(&first,&r1),(&fresh,&r2)] {
            assert_eq!(dedup_existing(&db,&root,p,r,0,false),DedupOutcome::AlreadyDone);
        }
        fs::write(&fresh,b"new bytes with different length").unwrap();
        assert_eq!(dedup_existing(&db,&root,&fresh,&r2,0,false),DedupOutcome::Hashed);
        assert_eq!(dedup_existing(&db,&root,&fresh,&r2,0,false),DedupOutcome::AlreadyDone);
        assert_eq!(dedup_existing(&db,&root,&fresh,&r2,0,true),DedupOutcome::Hashed,"queued writes must not be skipped on coarse timestamps");
        drop(db);let _=fs::remove_dir_all(root);
    }

    #[test]
    fn completed_leaf_directories_skip_enumeration_on_restart_but_changed_ones_do_not() {
        let root=std::env::temp_dir().join(format!("retroweb-dedup-leaf-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
        let dir=root.join("protoweb/host");fs::create_dir_all(&dir).unwrap();
        let db=open_index(&root).unwrap();
        let body=dir.join("old.body");fs::write(&body,b"old").unwrap();
        let version=revision(&body);
        assert_eq!(dedup_existing(&db,&root,&body,&version,0,false),DedupOutcome::Hashed);
        let mut walk=open_directory(&db,&root,dir.clone(),false).unwrap();
        assert_eq!(walk.entries.by_ref().count(),1);
        finish_directory(&db,&root,walk);
        std::thread::sleep(std::time::Duration::from_secs(2));
        drop(db);
        let db=open_index(&root).unwrap();
        assert!(open_directory(&db,&root,dir.clone(),false).is_none());
        assert!(open_directory(&db,&root,dir.clone(),true).is_some(),"overflow catch-up must inspect the affected directory");
        std::thread::sleep(std::time::Duration::from_millis(25));
        fs::write(dir.join("new.body"),b"new").unwrap();
        assert!(open_directory(&db,&root,dir.clone(),false).is_some());
        // An incomplete walk may never get a completion checkpoint.
        let mut incomplete=open_directory(&db,&root,dir.clone(),false).unwrap();
        incomplete.complete=false;finish_directory(&db,&root,incomplete);
        assert!(open_directory(&db,&root,dir.clone(),false).is_some());
        drop(db);let _=fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn deduplicates_across_sources_and_replacement_does_not_mutate_shared_bytes() {
        let root = std::env::temp_dir().join(format!("retroweb-dedup-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
        let wb = root.join("cache/wayback/1998/example.com/example.body");
        let body = b"<html><title>Common</title>Identical archived page</html>".to_vec();
        write_body(&root,&wb,body.clone()).await.unwrap();
        let url = "http://example.com/";
        let ua = Some("Test browser");
        let hit = ProtoWebHit {status:200,content_type:"text/html".into(),redirect_location:None,content_disposition:None,forward_headers:vec![],body:body.clone()};
        store_protoweb_cache(&root,url,ua,&hit,true).await.unwrap();
        let (proto,_) = cache_paths(&root,url,ua);
        let key = "a".repeat(64);
        let raw = raw_cache::Entry{content_type:"text/html".into(),headers:vec![],final_url:url.into(),body:body.clone()};
        raw_cache::store(&root,&key,&raw).await.unwrap();
        flush_background().await;
        let digest=hex::encode(Sha256::digest(&body));
        let raw_body=raw_cache::external_path(&raw_cache::path(&root,&key),&digest).unwrap();
        assert_eq!(fs::read(&proto).unwrap(),body);
        assert_eq!(fs::read(&raw_body).unwrap(),body);
        #[cfg(unix)] {
            use std::os::unix::fs::MetadataExt;
            let source=fs::metadata(&wb).unwrap();
            assert_eq!(source.ino(),fs::metadata(&proto).unwrap().ino());
            assert_eq!(source.ino(),fs::metadata(&raw_body).unwrap().ino());
            assert!(source.nlink()>=3);
        }
        let updated=ProtoWebHit{body:b"new ProtoWeb content".to_vec(),..hit};
        store_protoweb_cache(&root,url,ua,&updated,true).await.unwrap();
        assert_eq!(load_protoweb_cache(&root,url,ua).await.unwrap().body,updated.body);
        assert_eq!(raw_cache::load(&root,&key).await.unwrap().body,body);
        assert_eq!(fs::read(&wb).unwrap(),body);
        crate::wayback::clear_wayback_cache(&root).await.unwrap();
        assert_eq!(raw_cache::load(&root,&key).await.unwrap().body,body);
        raw_cache::invalidate(&root,&key).await;
        assert!(!raw_body.exists());
        assert_eq!(load_protoweb_cache(&root,url,ua).await.unwrap().body,updated.body);
        let _=fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn foreground_write_does_not_wait_for_dedup_and_newer_bytes_survive() {
        let root=std::env::temp_dir().join(format!("retroweb-dedup-async-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
        let dest=root.join("cache/protoweb/test/item.body");
        // Simulate a very slow network-drive SQLite lookup in the dedup worker.
        let guard=LOCK.lock().unwrap_or_else(|e|e.into_inner());
        tokio::time::timeout(std::time::Duration::from_secs(2),write_body(&root,&dest,b"first version".to_vec())).await.unwrap().unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2),write_body(&root,&dest,b"latest version".to_vec())).await.unwrap().unwrap();
        assert_eq!(fs::read(&dest).unwrap(),b"latest version");
        drop(guard);
        flush_background().await;
        assert_eq!(fs::read(&dest).unwrap(),b"latest version");
        let removed=root.join("cache/protoweb/test/removed.body");
        write_body(&root,&removed,b"latest version".to_vec()).await.unwrap();
        remove_body(&root,&removed).await;
        flush_background().await;
        assert!(!removed.exists());
        let _=fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn idle_backfill_links_preexisting_unindexed_bodies() {
        use std::os::unix::fs::MetadataExt;
        let root=std::env::temp_dir().join(format!("retroweb-dedup-backfill-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
        let wb=root.join("cache/wayback/1998/example.com/old.body");
        let proto=root.join("cache/protoweb/old.body");
        for p in [&wb,&proto] {fs::create_dir_all(p.parent().unwrap()).unwrap();fs::write(p,b"old duplicate content").unwrap();}
        assert_ne!(fs::metadata(&wb).unwrap().ino(),fs::metadata(&proto).unwrap().ino());
        start_idle_backfill(&root);
        tokio::time::timeout(std::time::Duration::from_secs(8),async {
            loop {
                if fs::metadata(&wb).unwrap().ino()==fs::metadata(&proto).unwrap().ino(){break;}
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }).await.unwrap();
        assert_eq!(fs::read(&wb).unwrap(),b"old duplicate content");
        let _=fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn compact_migrates_legacy_cache_without_changing_content() {
        let root = std::env::temp_dir().join(format!("retroweb-dedup-legacy-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
        let body=b"Previously saved bytes".to_vec();
        let wb=root.join("cache/wayback/1998/example.com/legacy.body");
        fs::create_dir_all(wb.parent().unwrap()).unwrap();
        fs::write(&wb,&body).unwrap();
        let key="b".repeat(64);
        let raw=raw_cache::path(&root,&key);
        fs::create_dir_all(raw.parent().unwrap()).unwrap();
        let digest=hex::encode(Sha256::digest(&body));
        let meta=serde_json::to_vec(&serde_json::json!({"content_type":"text/plain","headers":[],"final_url":"http://example.com/","body_sha256":digest})).unwrap();
        let mut inline=(meta.len() as u32).to_be_bytes().to_vec();
        inline.extend_from_slice(&meta);
        inline.extend_from_slice(&body);
        fs::write(&raw,inline).unwrap();
        assert_eq!(raw_cache::load(&root,&key).await.unwrap().body,body);
        let stats=compact(&root).await.unwrap();
        assert_eq!(stats.examined,2);
        let external=raw_cache::external_path(&raw,&digest).unwrap();
        assert_eq!(raw_cache::load(&root,&key).await.unwrap().body,body);
        assert_eq!(fs::read(&external).unwrap(),body);
        #[cfg(unix)] {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(fs::metadata(&wb).unwrap().ino(),fs::metadata(&external).unwrap().ino());
        }
        // Losing the advisory index must not lose any bodies.
        fs::remove_file(root.join("cache/.body-dedup.sqlite3")).unwrap();
        assert_eq!(raw_cache::load(&root,&key).await.unwrap().body,body);
        assert_eq!(fs::read(&wb).unwrap(),body);
        let _=fs::remove_dir_all(root);
    }
}
