//! Shared content deduplication for managed HTTP cache body files. The index is
//! advisory: it contains paths, never content, and may be rebuilt at any time.
//! Hard links keep the existing body-file layout and require no blob GC.
use rusqlite::{params, Connection};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

static LOCK: Mutex<()> = Mutex::new(());
static NEXT: AtomicU64 = AtomicU64::new(0);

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

fn open_index(root: &Path) -> rusqlite::Result<Connection> {
    let db = Connection::open(root.join(".body-dedup.sqlite3"))?;
    db.busy_timeout(std::time::Duration::from_secs(2))?;
    db.execute_batch("PRAGMA synchronous=NORMAL;
        CREATE TABLE IF NOT EXISTS body_refs(path TEXT PRIMARY KEY, digest TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS body_digest ON body_refs(digest);")?;
    Ok(db)
}

fn replace(tmp: &Path, dest: &Path) -> io::Result<()> {
    match fs::rename(tmp, dest) {
        Ok(()) => {
            // POSIX rename of two names for the same inode can leave both.
            let _ = fs::remove_file(tmp);
            Ok(())
        },
        Err(_) if dest.is_file() => {
            let backup = tmp.with_extension("backup");
            fs::rename(dest, &backup)?;
            match fs::rename(tmp, dest) {
                Ok(()) => { let _ = fs::remove_file(backup); Ok(()) },
                Err(e) => { let _ = fs::rename(backup, dest); Err(e) },
            }
        },
        Err(e) => Err(e),
    }
}

// Write a complete immutable body before publishing its metadata. Every writer
// uses replacement, not truncation, so changing one URL cannot mutate others.
fn write_body_sync(data_dir: &Path, dest: &Path, bytes: &[u8]) -> io::Result<bool> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let root = data_dir.join("cache");
    let relative = relative_body(&root, dest)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid managed cache body path"))?;
    fs::create_dir_all(dest.parent().unwrap())?;
    let tmp = dest.with_extension(format!("body.tmp-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let digest = hex::encode(Sha256::digest(bytes));
    let db = open_index(&root).ok();
    let mut linked = false;
    if let Some(db) = &db {
        let paths = (|| -> rusqlite::Result<Vec<String>> {
            let mut query = db.prepare("SELECT path FROM body_refs WHERE digest=?1 AND path<>?2")?;
            let result = query.query_map(params![digest, relative], |row| row.get::<_, String>(0))?;
            result.collect()
        })().unwrap_or_default();
        for candidate in paths {
            let Some(source) = safe_body(&root, &candidate) else {
                let _ = db.execute("DELETE FROM body_refs WHERE path=?1", [&candidate]);
                continue;
            };
            // Verify the linked bytes rather than trusting an index entry. If a
            // concurrent external writer replaced the candidate, reject it.
            if fs::hard_link(&source, &tmp).is_ok() {
                if same_bytes(&tmp, bytes) { linked = true; break; }
                let _ = fs::remove_file(&tmp);
                let _ = db.execute("DELETE FROM body_refs WHERE path=?1", [&candidate]);
            }
        }
    }
    if !linked && safe_body(&root, &relative).is_some_and(|p| same_bytes(&p, bytes)) {
        // Already has the correct bytes (e.g. the first legacy copy). Index it
        // without rewriting it or disturbing its file modification time.
        if let Some(db) = db {
            let _ = db.execute("INSERT INTO body_refs(path,digest) VALUES(?1,?2)
                ON CONFLICT(path) DO UPDATE SET digest=excluded.digest", params![relative, digest]);
        }
        return Ok(false);
    }
    if !linked {
        let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        if let Err(e) = file.write_all(bytes) { let _ = fs::remove_file(&tmp); return Err(e); }
        drop(file);
    }
    if let Err(e) = replace(&tmp, dest) { let _ = fs::remove_file(&tmp); return Err(e); }
    if let Some(db) = db {
        let _ = db.execute("INSERT INTO body_refs(path,digest) VALUES(?1,?2)
            ON CONFLICT(path) DO UPDATE SET digest=excluded.digest", params![relative, digest]);
    }
    Ok(linked)
}

pub async fn write_body(data_dir: &Path, dest: &Path, bytes: Vec<u8>) -> io::Result<bool> {
    let data_dir = data_dir.to_owned();
    let dest = dest.to_owned();
    tokio::task::spawn_blocking(move || write_body_sync(&data_dir, &dest, &bytes))
        .await.map_err(io::Error::other)?
}

/// Drop an index row after eviction so ordinary cache churn cannot grow the
/// advisory database indefinitely. Missing rows or databases are harmless.
pub async fn forget_body(data_dir: &Path, path: &Path) {
    let root = data_dir.join("cache");
    let Some(relative) = relative_body(&root, path) else { return; };
    let path = path.to_owned();
    let _ = tokio::task::spawn_blocking(move || {
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if !path.exists() && root.join(".body-dedup.sqlite3").is_file() {
            if let Ok(db) = open_index(&root) { let _ = db.execute("DELETE FROM body_refs WHERE path=?1", [&relative]); }
        }
    }).await;
}

pub async fn forget_wayback(data_dir: &Path) {
    let root = data_dir.join("cache");
    let _ = tokio::task::spawn_blocking(move || {
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if root.join(".body-dedup.sqlite3").is_file() {
            let Ok(db) = open_index(&root) else { return; };
            let paths = (|| -> rusqlite::Result<Vec<String>> {
                let mut query = db.prepare("SELECT path FROM body_refs WHERE path LIKE 'wayback/%'")?;
                let result = query.query_map([], |row| row.get::<_, String>(0))?;
                result.collect()
            })().unwrap_or_default();
            for path in paths {
                if safe_body(&root, &path).is_none() {
                    let _ = db.execute("DELETE FROM body_refs WHERE path=?1", [&path]);
                }
            }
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
                    for path in stale { let _ = db.execute("DELETE FROM body_refs WHERE path=?1", [&path]); }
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
