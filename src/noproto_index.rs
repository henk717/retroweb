use std::collections::HashSet;
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use std::sync::Mutex;
use flate2::read::MultiGzDecoder;
use tokio::sync::OnceCell;

// Domain names are at most 253 bytes. Bound an accidental enormous line without
// limiting the number of domains or expanded gzip size.
const MAX_LINE: usize = 8192;
// Never evict: an already logged hostname must not become noisy again. Once
// full, omit further first-time INFO messages rather than grow without bound.
const MAX_LOGGED_HOSTS: usize = 100_000;
#[derive(Default)]
struct LoggedHosts { hosts: HashSet<String>, limit_reported: bool }

// Compare portable fields only. Unix inode/change-time values can be
// synthesized by compatibility runtimes or network filesystems and are not
// reliably stable on Windows. Operators must keep the files unchanged while
// loading; size/mtime are a useful check, not an atomic snapshot guarantee.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Stamp {
    len: u64,
    modified: Option<SystemTime>,
}
impl Stamp {
    fn from_meta(meta: &std::fs::Metadata) -> Self {
        Self { len: meta.len(), modified: meta.modified().ok() }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
enum FileStamp { Missing, Present(Stamp), Unavailable }
fn stamp(result: io::Result<std::fs::Metadata>) -> FileStamp {
    match result {
        Ok(m) => FileStamp::Present(Stamp::from_meta(&m)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => FileStamp::Missing,
        Err(_) => FileStamp::Unavailable,
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct Stamps { plain: FileStamp, gzip: FileStamp }

// Initialized once per process. None means a read/validation failure, so
// routing fails closed (bypasses ProtoWeb) until the operator fixes the file
// and restarts. A successfully loaded empty list is represented by Some(vec![]).
#[derive(Default)]
pub(crate) struct NoProtoIndex {
    domains: OnceCell<Option<Vec<String>>>,
    logged: Mutex<LoggedHosts>,
}

impl NoProtoIndex {
    pub async fn contains(&self, data_dir: &Path, host: &str) -> bool {
        let domains = self.domains.get_or_init(|| async {
            let plain = data_dir.join("noproto.txt");
            let gzip = data_dir.join("noproto.txt.gz");
            // OnceCell makes the initial load single-flight. Work stays off
            // Tokio workers, including parsing, decompression, and sorting.
            match tokio::task::spawn_blocking(move || {
                let initial = read_stamps(&plain, &gzip);
                load_index(plain, gzip, initial)
            }).await {
                Ok(Ok((stamps, domains, ignored))) => {
                    tracing::debug!("loaded domain bypass index");
                    if matches!(stamps.plain, FileStamp::Present(_)) || matches!(stamps.gzip, FileStamp::Present(_)) {
                        tracing::info!("noproto: loaded {} unique valid domain entries", domains.len());
                        if ignored > 0 { tracing::warn!("noproto: ignored {ignored} single-label entries (such as top-level domains)"); }
                    }
                    Some(domains)
                }
                outcome => {
                    let error = match outcome { Err(e) => e.to_string(), Ok(Err(e)) => e.to_string(), Ok(Ok(_)) => unreachable!() };
                    tracing::warn!(%error, "domain bypass list could not be read or validated; bypassing ProtoWeb until fixed and restarted");
                    None
                }
            }
        }).await;
        let Some(domains) = domains else { return true; };
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        let mut suffix = host.as_str();
        loop {
            if domains.binary_search_by(|domain| domain.as_str().cmp(suffix)).is_ok() {
                tracing::debug!(host = %host, matched = %suffix, "noproto: bypassing ProtoWeb for matched domain");
                if tracing::enabled!(tracing::Level::INFO) {
                    let (first, limit_reached) = {
                        let mut logged = self.logged.lock().unwrap_or_else(|e| e.into_inner());
                        if logged.hosts.contains(&host) {
                            (false, false)
                        } else if logged.hosts.len() < MAX_LOGGED_HOSTS {
                            logged.hosts.insert(host.clone());
                            (true, false)
                        } else if !logged.limit_reported {
                            logged.limit_reported = true;
                            (false, true)
                        } else { (false, false) }
                    };
                    if first { tracing::info!(host = %host, matched = %suffix, "noproto: bypassing ProtoWeb for matched domain"); }
                    if limit_reached { tracing::warn!("noproto: first-match log limit reached; suppressing further new-host messages until restart"); }
                }
                return true;
            }
            match suffix.split_once('.') { Some((_, rest)) => suffix = rest, None => return false }
        }
    }
}

fn read_stamps(plain: &Path, gzip: &Path) -> Stamps {
    Stamps { plain: stamp(std::fs::metadata(plain)), gzip: stamp(std::fs::metadata(gzip)) }
}

fn load_index(plain: PathBuf, gzip: PathBuf, mut before: Stamps) -> io::Result<(Stamps, Vec<String>, u64)> {
    // Retry if either file changes during the read. The resulting snapshot is
    // immutable for this run; operators must restart after changing the lists.
    for attempt in 0..3 {
        let result = load_pair(&plain, &gzip, &before);
        let after = read_stamps(&plain, &gzip);
        if before != after {
            if attempt == 2 {
                return Err(io::Error::other(format!(
                    "bypass lists changed repeatedly while being read; plain before={:?}, after={:?}; gzip before={:?}, after={:?}",
                    before.plain, after.plain, before.gzip, after.gzip
                )));
            }
            before = after;
            continue;
        }
        let (mut domains, ignored) = result?;
        domains.sort_unstable();
        domains.dedup();
        return Ok((after, domains, ignored));
    }
    unreachable!("the final unstable attempt returns an error")
}

fn load_pair(plain: &Path, gzip: &Path, stamps: &Stamps) -> io::Result<(Vec<String>, u64)> {
    let mut domains = Vec::new();
    let mut ignored = 0;
    for (path, state, compressed) in [(plain, &stamps.plain, false), (gzip, &stamps.gzip, true)] {
        match state {
            FileStamp::Missing => continue,
            FileStamp::Unavailable => return Err(io::Error::other("cannot stat bypass list")),
            FileStamp::Present(_) => {}
        }
        let file = std::fs::File::open(path)?;
        if compressed {
            // Multi-member gzip (e.g. concatenated gzip files) is supported;
            // reading to EOF verifies all member checksums and truncation.
            read_domains(BufReader::new(MultiGzDecoder::new(BufReader::new(file))), &mut domains, &mut ignored)?;
        } else {
            read_domains(BufReader::new(file), &mut domains, &mut ignored)?;
        }
    }
    Ok((domains, ignored))
}

fn read_domains<R: Read>(mut input: BufReader<R>, domains: &mut Vec<String>, ignored: &mut u64) -> io::Result<()> {
    // Incrementally read lines; do not hold the whole uncompressed list in RAM.
    let mut line = Vec::with_capacity(512);
    let mut too_long = false;
    let mut comment = false;
    loop {
        let buf = input.fill_buf()?;
        if buf.is_empty() {
            if !too_long && !line.is_empty() { add_line(&line, domains, ignored)?; }
            return Ok(());
        }
        let (n, newline) = match buf.iter().position(|&b| b == b'\n') {
            Some(i) => (i + 1, true), None => (buf.len(), false),
        };
        let segment = &buf[..n];
        if !too_long && !comment {
            let end = segment.iter().position(|&b| b == b'#');
            let prefix = &segment[..end.unwrap_or(segment.len())];
            if line.len().saturating_add(prefix.len()) <= MAX_LINE { line.extend_from_slice(prefix); }
            else { too_long = true; line.clear(); }
            comment = end.is_some();
        }
        input.consume(n);
        if newline {
            if !too_long { add_line(&line, domains, ignored)?; }
            line.clear(); too_long = false; comment = false;
        }
    }
}
fn add_line(line: &[u8], domains: &mut Vec<String>, ignored: &mut u64) -> io::Result<()> {
    let line = std::str::from_utf8(line).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bypass list is not UTF-8"))?;
    let original = line.split('#').next().unwrap_or("").trim().trim_end_matches('.');
    // Browser URL parsing uses IDNA/Punycode for non-ASCII domains. Apply the
    // same conversion once while building the index, but keep the fast ASCII
    // path for large lists and still enforce our strict DNS-label rules below.
    let domain = if original.is_ascii() {
        original.to_ascii_lowercase()
    } else {
        match url::Host::parse(original) {
            Ok(url::Host::Domain(name)) => name.trim_end_matches('.').to_ascii_lowercase(),
            _ => return Ok(()),
        }
    };
    if domain.is_empty() || domain.len() > 253 || !domain.split('.').all(|label| {
        !label.is_empty() && label.len() <= 63 && !label.starts_with('-') && !label.ends_with('-') &&
        label.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
    }) { return Ok(()); }
    if !domain.contains('.') {
        *ignored = ignored.saturating_add(1);
        return Ok(());
    }
    domains.push(domain);
    Ok(())
}
