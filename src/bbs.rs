//! Serial BBS with an experimental bundled DOS door runner when enabled.
use std::collections::{BTreeSet, VecDeque};
use std::sync::Mutex;
use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

#[cfg(feature = "experimental-doors")]
#[path = "bbs_door.rs"]
mod door;
#[path = "bbs_files.rs"]
mod files;
#[path = "bbs_accounts.rs"]
mod accounts;
#[path = "bbs_gallery.rs"]
mod gallery;

const PHONE: &str = "+1 (202) 555-0144"; // Reserved fictional North American number.

pub(crate) fn is_bbs_number(number: &str) -> bool {
    if !number.chars().all(|c| c.is_ascii_digit() || matches!(c, ' ' | '+' | '-' | '(' | ')' | '.')) { return false; }
    let digits: String = number.chars().filter(|c| c.is_ascii_digit()).collect();
    digits == "5" || digits == "12025550144" || digits == "2025550144"
}

// Short critical sections only: never hold a board lock while waiting for input.
static SEED_LOCK: Mutex<()> = Mutex::new(());
static MESSAGE_LOCK: Mutex<()> = Mutex::new(());
static CALLER_LOCK: Mutex<()> = Mutex::new(());
static ONLINE_HANDLES: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
static NODES: Mutex<BTreeSet<usize>> = Mutex::new(BTreeSet::new());

struct Node(usize);
impl Node {
    fn acquire() -> Self {
        let mut nodes = NODES.lock().unwrap_or_else(|e| e.into_inner());
        let id = (1..).find(|n| !nodes.contains(n)).unwrap();
        nodes.insert(id);
        Self(id)
    }
}
impl Drop for Node {
    fn drop(&mut self) {
        NODES.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.0);
    }
}

struct OnlineHandle(String);
impl OnlineHandle {
    fn acquire(name: &str) -> Option<Self> {
        let name = name.to_ascii_lowercase();
        if ONLINE_HANDLES.lock().unwrap_or_else(|e| e.into_inner()).insert(name.clone()) { Some(Self(name)) } else { None }
    }
}
impl Drop for OnlineHandle {
    fn drop(&mut self) {
        ONLINE_HANDLES.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.0);
    }
}

fn default_phone() -> String { PHONE.into() }
fn default_idle() -> u64 { 900 }
fn default_banner_delay() -> u64 { 1500 }
const DEFAULT_SETTINGS: &str = "# Idle seconds without caller input; 0 disables the timeout.\nidle_timeout_seconds = 900\n\n# Delay after CONNECT before the BBS banner; 0 disables the delay.\nbanner_delay_ms = 1500\n\n# Default caller display: ansi, text or rip. Callers may change it with V.\ndefault_display = \"ansi\"\n\n# ANSI Music requires a compatible terminal and is opt-in by default.\nansi_music = false\n\n# Public telephone number shown to callers (display only; configure SIP/dial routes separately).\nphone_number = \"+1 (202) 555-0144\"\n";
const EXAMPLE_DOOR: &str = include_str!("../assets/bbs-door-example.toml");
#[derive(Deserialize)]
struct Settings {
    #[serde(default = "default_idle")]
    idle_timeout_seconds: u64,
    #[serde(default = "default_banner_delay")]
    banner_delay_ms: u64,
    #[serde(default)]
    default_display: Option<String>,
    #[serde(default)]
    ansi_music: bool,
    #[serde(default = "default_phone")]
    phone_number: String,
}
impl Default for Settings {
    fn default() -> Self { Self { idle_timeout_seconds: default_idle(), banner_delay_ms: default_banner_delay(), default_display: None, ansi_music: false, phone_number: default_phone() } }
}

#[derive(Serialize, Deserialize)]
struct Message { author: String, body: String, time: u64 }

// Populate an obvious starter at startup, but never overwrite sysop edits.
fn seed_once_bytes(path: &Path, contents: &[u8]) -> io::Result<()> {
    match fs::OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(mut f) => f.write_all(contents),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e),
    }
}

fn seed_once(path: &Path, contents: &str) -> io::Result<()> { seed_once_bytes(path, contents.as_bytes()) }

// Git checkouts can supply LF or CRLF. DOS terminals need a carriage
// return for each new line. Work on bytes to keep CP437 and RIP intact.
fn terminal_art(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    for &byte in bytes {
        if byte == b'\n' && out.last() != Some(&b'\r') { out.push(b'\r'); }
        out.push(byte);
    }
    out
}

fn seed_art(path: &Path, stock: &[u8], previous: &[&[u8]]) -> io::Result<()> {
    let wanted = terminal_art(stock);
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return seed_once_bytes(path, &wanted),
        Err(e) => return Err(e),
        Ok(meta) if !meta.is_file() || meta.len() > 128 * 1024 => return Ok(()),
        _ => {}
    }
    let existing = fs::read(path)?;
    if existing == wanted { return Ok(()); }
    let normalized = terminal_art(&existing);
    // Repair only recognized stock files. Never convert custom artwork.
    if normalized == wanted || previous.iter().any(|old| !old.is_empty() && terminal_art(old) == normalized) {
        fs::write(path, wanted)?;
    }
    Ok(())
}

pub(crate) fn seed_bbs_files(root: &Path) -> io::Result<()> {
    let _seed_guard = SEED_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let board = root.join("bbs");
    let example = root.join("bbs-doors").join("_example-door");
    fs::create_dir_all(&board)?;
    fs::create_dir_all(&example)?;
    seed_once(&board.join("settings.toml"), DEFAULT_SETTINGS)?;
    seed_once(&example.join("door.toml"), EXAMPLE_DOOR)?;
    let art = board.join("art");
    let vault = board.join("files");
    fs::create_dir_all(&art)?;
    // Separate file keeps all existing classic RIP and custom artwork intact.
    seed_art(&art.join("desktop.rip"), include_bytes!("../assets/bbs-desktop/main.rip"), &[])?;
    fs::create_dir_all(&vault)?;
    for (name, data) in [
        ("welcome.ans", &include_bytes!("../assets/bbs-classic/welcome.ans")[..]),
        ("main.ans", &include_bytes!("../assets/bbs-classic/main.ans")[..]),
        ("main.rip", &include_bytes!("../assets/bbs-classic/main.rip")[..]),
        ("messages.ans", &include_bytes!("../assets/bbs-classic/messages.ans")[..]),
        ("bulletins.ans", &include_bytes!("../assets/bbs-classic/bulletins.ans")[..]),
        ("files.ans", &include_bytes!("../assets/bbs-classic/files.ans")[..]),
        ("callers.ans", &include_bytes!("../assets/bbs-classic/callers.ans")[..]),
    ] {
        // Recognize earlier stock artwork independent of checkout line endings;
        // any sysop-modified file, even one byte different, is left untouched.
        let old: &[u8] = match name {
            "welcome.ans" => include_bytes!("../assets/bbs-classic/previous/welcome.ans"),
            "main.ans" => include_bytes!("../assets/bbs-classic/previous/main.ans"),
            "main.rip" => include_bytes!("../assets/bbs-classic/previous/main.rip"),
            "messages.ans" => include_bytes!("../assets/bbs-classic/previous/messages.ans"),
            "files.ans" => include_bytes!("../assets/bbs-classic/previous/files.ans"),
            "bulletins.ans" => include_bytes!("../assets/bbs-classic/previous/bulletins.ans"),
            "callers.ans" => include_bytes!("../assets/bbs-classic/previous/callers.ans"),
            _ => &[],
        };
        let path = art.join(name);
        let old_v2: &[u8] = match name {
            "main.rip" => include_bytes!("../assets/bbs-classic/previous-v2/main.rip"),
            "main.ans" => include_bytes!("../assets/bbs-classic/previous-v2/main.ans"),
            "welcome.ans" => include_bytes!("../assets/bbs-classic/previous-v2/welcome.ans"),
            "messages.ans" => include_bytes!("../assets/bbs-classic/previous-v2/messages.ans"),
            "files.ans" => include_bytes!("../assets/bbs-classic/previous-v2/files.ans"),
            "bulletins.ans" => include_bytes!("../assets/bbs-classic/previous-v2/bulletins.ans"),
            "callers.ans" => include_bytes!("../assets/bbs-classic/previous-v2/callers.ans"),
            _ => &[],
        };
        let old_v3: &[u8] = match name {
            "main.rip" => include_bytes!("../assets/bbs-classic/previous-v3/main.rip"),
            _ => &[],
        };
        let old_v5: &[u8] = match name {
            "main.rip" => include_bytes!("../assets/bbs-classic/previous-v5/main.rip"),
            _ => &[],
        };
        let old_v4: &[u8] = match name {
            "welcome.ans" => include_bytes!("../assets/bbs-classic/previous-v4/welcome.ans"),
            "main.rip" => include_bytes!("../assets/bbs-classic/previous-v4/main.rip"),
            _ => &[],
        };
        let old_v6: &[u8] = match name {
            "welcome.ans" => include_bytes!("../assets/bbs-classic/previous-v6/welcome.ans"),
            "main.rip" => include_bytes!("../assets/bbs-classic/previous-v6/main.rip"),
            _ => &[],
        };
        seed_art(&path, data, &[old, old_v2, old_v3, old_v4, old_v5, old_v6])?;
    }
    seed_once(&board.join("bulletins.txt"), "WELCOME TO THE RETROWEB EXCHANGE\n\nBe excellent to your fellow callers. Messages and caller names are public.\n\nVisit the File Vault for XMODEM downloads and the Arcade for door games.\nSysops: edit data/bbs/bulletins.txt to change this bulletin.\n")?;
    seed_once(&vault.join("WELCOME.TXT"), "Welcome to the RetroWeb BBS!\r\n\r\nThis is a sample file from the File Vault. The sysop can place more\r\nfiles in data/bbs/files/. Downloads use XMODEM checksum or CRC.\r\n")?;
    #[cfg(feature = "dosemu-doors")]
    {
        // Seed once, including upgrades. Never overwrite an operator's files,
        // nor remove an earlier arcade/diagnostic installation or its saves.
        let marker = board.join(".retroweb-action-seeded");
        if !marker.exists() {
            let arcade = root.join("bbs-doors").join("action");
            match fs::create_dir(&arcade) {
                Ok(()) => {
                    seed_once_bytes(&arcade.join("ACTION.COM"), include_bytes!("../assets/retroweb-action/ACTION.COM"))?;
                    seed_once(&arcade.join("LICENSE.txt"), include_str!("../assets/retroweb-action/LICENSE.txt"))?;
                    seed_once(&arcade.join("README.md"), include_str!("../assets/retroweb-action/README.md"))?;
                    seed_once(&arcade.join("door.toml"), "name = \"RetroWeb Action Arcade\"\nexecutable = \"ACTION.COM\"\ndrop_file = \"DORINFO1.DEF\"\n")?;
                    tracing::info!(path=%arcade.display(), "installed RetroWeb Action Arcade");
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    tracing::warn!(path=%arcade.display(), "action arcade directory already exists; leaving its contents unchanged");
                }
                Err(e) => return Err(e),
            }
            seed_once(&marker, "RetroWeb Action Arcade seeded or an existing action directory was preserved.\n")?;
        }
    }
    Ok(())
}

fn settings(root: &Path) -> anyhow::Result<Settings> {
    // AppState initializes the shared BBS directories at startup. A session
    // must not seed a second board if it is ever given the wrong root.
    Ok(toml::from_str(&fs::read_to_string(root.join("bbs").join("settings.toml"))?)?)
}

fn messages(path: &Path) -> anyhow::Result<Vec<Message>> {
    let _guard = MESSAGE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    read_messages(path)
}
fn read_messages(path: &Path) -> anyhow::Result<Vec<Message>> {
    match fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

struct Session<'a> {
    port: &'a mut dyn crate::modem_runtime::ModemPort,
    stop: &'a AtomicBool,
    idle: Duration,
    last_input: Instant,
    ready: VecDeque<u8>,
    rip_theme: RipTheme,
    node: usize,
}

impl<'a> Session<'a> {
    fn output(&mut self, text: &str) -> io::Result<()> {
        self.port.write_all(text.as_bytes())?;
        self.port.flush()
    }
    fn timed_out(&self) -> bool {
        !self.idle.is_zero() && self.last_input.elapsed() >= self.idle
    }
    fn byte(&mut self) -> io::Result<Option<u8>> {
        self.byte_until(|| Ok(false))
    }
    fn byte_until<F: FnMut() -> io::Result<bool>>(&mut self, mut finished: F) -> io::Result<Option<u8>> {
        loop {
            if finished()? { return Ok(None); }
            if let Some(b) = self.ready.pop_front() { return Ok(Some(b)); }
            if self.stop.load(Ordering::Acquire) || self.port.disconnected() || self.timed_out() { return Ok(None); }
            let mut b = [0];
            match self.port.read(&mut b) {
                Ok(0) => std::thread::park_timeout(Duration::from_millis(5)),
                Ok(_) => {self.last_input=Instant::now();return Ok(Some(b[0]));}
                Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock) => {},
                Err(e) => return Err(e),
            }
        }
    }
    // RIPterm responds to ESC[! with RIPSCRIP followed by six decimal digits.
    // Probe through byte_until so the modem escape layer and shutdown still work. Buffer
    // every unrelated byte in order; ordinary early typing is never echoed or lost.
    fn detect_rip(&mut self) -> io::Result<bool> {
        self.output("\x1b[!")?;
        let deadline = Instant::now() + Duration::from_millis(800);
        let mut captured = Vec::new();
        let mut found = None;
        while Instant::now() < deadline && captured.len() < 1024 {
            let Some(b) = self.byte_until(|| Ok(Instant::now() >= deadline))? else { break; };
            captured.push(b);
            if captured.len() >= 14 {
                let start = captured.len() - 14;
                if &captured[start..start+8] == b"RIPSCRIP" && captured[start+8..].iter().all(u8::is_ascii_digit) {
                    found = Some(start); break;
                }
            }
        }
        if let Some(start) = found {
            captured.drain(start..start+14);
            // Some terminal implementations terminate their answer with LF/CR.
            // Read at most 80 ms, only stripping terminators contiguous to it.
            let end = Instant::now() + Duration::from_millis(80);
            let mut suffix = Vec::new();
            while Instant::now() < end && suffix.len() < 64 {
                let Some(b) = self.byte_until(|| Ok(Instant::now() >= end))? else { break; };
                suffix.push(b);
            }
            if suffix.first() == Some(&b'\r') { suffix.remove(0); if suffix.first() == Some(&b'\n') { suffix.remove(0); } }
            else if suffix.first() == Some(&b'\n') { suffix.remove(0); }
            captured.extend(suffix);
        }
        // byte_until may leave a +++-handling remainder in ready. Prepend.
        for b in captured.into_iter().rev() { self.ready.push_front(b); }
        Ok(found.is_some())
    }
    // A slow dialer may deliver the answer after detect_rip's initial window,
    // including while the caller is entering a handle. Hold a possible reply
    // until it is complete, so it is never echoed into the handle prompt.
    // Non-matching prefixes and ordinary keystrokes remain normal handle input.
    fn login_line(&mut self, max: usize, display: &mut Display) -> io::Result<Option<String>> {
        const PREFIX: &[u8] = b"RIPSCRIP";
        let mut line = Vec::new();
        let mut candidate = Vec::new();
        loop {
            let byte = if candidate.is_empty() { self.byte()? } else {
                let until = Instant::now() + Duration::from_secs(2);
                self.byte_until(|| Ok(Instant::now() >= until))?
            };
            if byte.is_none() && (self.stop.load(Ordering::Acquire) || self.port.disconnected() || self.timed_out()) { return Ok(None); }
            let mut ordinary = Vec::new();
            if let Some(b) = byte {
                let valid_next = if candidate.len() < PREFIX.len() {
                    b == PREFIX[candidate.len()]
                } else { b.is_ascii_digit() };
                if valid_next {
                    candidate.push(b);
                    if candidate.len() == 14 {
                        candidate.clear();
                        let switched = *display != Display::Rip;
                        if switched { *display = Display::Rip; self.output("\x1b[2!")?; }
                        // Some terminal implementations append a line ending.
                        let end = Instant::now() + Duration::from_millis(80);
                        let mut suffix = Vec::new();
                        while Instant::now() < end && suffix.len() < 64 {
                            let Some(ch) = self.byte_until(|| Ok(Instant::now() >= end))? else { break; };
                            suffix.push(ch);
                        }
                        if suffix.first() == Some(&b'\r') { suffix.remove(0); if suffix.first() == Some(&b'\n') { suffix.remove(0); } }
                        else if suffix.first() == Some(&b'\n') { suffix.remove(0); }
                        for ch in suffix.into_iter().rev() { self.ready.push_front(ch); }
                        if switched {
                            // Keep prior user input ahead of any bytes received after
                            // the identification, including early signup choices.
                            for ch in line.iter().rev() { self.ready.push_front(*ch); }
                            return Ok(Some("\0RIP_FORM".to_string()));
                        }
                    }
                    continue;
                }
                ordinary.append(&mut candidate);
                if b == PREFIX[0] { candidate.push(b); } else { ordinary.push(b); }
            } else {
                // Incomplete replies are just input; don't trap a real handle.
                ordinary.append(&mut candidate);
            }
            for b in ordinary {
                match b {
                    b'\n' if line.is_empty() => {},
                    b'\r' | b'\n' => { self.output("\r\n")?; return Ok(Some(String::from_utf8_lossy(&line).trim().to_string())); }
                    8 | 127 if !line.is_empty() => { line.pop(); self.output("\x08 \x08")?; }
                    32..=126 if line.len() < max => { line.push(b); self.port.write_all(&[b])?; self.port.flush()?; }
                    _ => {},
                }
            }
        }
    }
    // Desktop form cancellation is a separate control event, so clicking X
    // cannot accidentally submit already-typed text as a message or filename.
    fn form_line(&mut self, max: usize) -> io::Result<Option<String>> {
        let mut line=Vec::new();
        loop {
            let Some(byte)=self.byte()? else {return Ok(None)};
            match byte {
                24=>{
                    // RIP mouse macros append CR. Consume it here, rather
                    // than letting it close the next dialog as an empty input.
                    let deadline=Instant::now()+Duration::from_millis(120);
                    if let Some(next)=self.byte_until(|| Ok(Instant::now()>=deadline))? {
                        if next!=b'\r' && next!=b'\n' {self.ready.push_front(next);}
                    }
                    self.output("\r\n")?;return Ok(Some("~".to_string()));
                },
                b'\n' if line.is_empty()=>{},
                b'\r'|b'\n'=>{self.output("\r\n")?;return Ok(Some(String::from_utf8_lossy(&line).trim().to_string()));},
                8|127 if !line.is_empty()=>{line.pop();self.output("\x08 \x08")?;},
                32..=126 if line.len()<max=>{line.push(byte);self.port.write_all(&[byte])?;self.port.flush()?;},
                _=>{},
            }
        }
    }
    fn line(&mut self, max: usize) -> io::Result<Option<String>> {
        let mut line = Vec::new();
        loop {
            let Some(byte) = self.byte()? else { return Ok(None); };
            match byte {
                b'\n' if line.is_empty() => {}, // the LF following a CR
                b'\r' | b'\n' => { self.output("\r\n")?; return Ok(Some(String::from_utf8_lossy(&line).trim().to_string())); }
                8 | 127 if !line.is_empty() => { line.pop(); self.output("\x08 \x08")?; }
                32..=126 if line.len() < max => { line.push(byte); self.port.write_all(&[byte])?; self.port.flush()?; }
                _ => {},
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum RipTheme { #[default] Desktop, Classic }

#[derive(Clone, Copy, PartialEq, Eq)]
enum Display { Text, Ansi, Rip }

fn display_from_settings(config: &Settings) -> Display {
    match config.default_display.as_deref().unwrap_or("ansi").to_ascii_lowercase().as_str() {
        "text" | "plain" => Display::Text,
        "rip" => Display::Rip,
        _ => Display::Ansi,
    }
}

fn show_art(s: &mut Session<'_>, board: &Path, name: &str) -> io::Result<()> {
    // Artwork is operator-owned; bounded to avoid accidentally sending a huge file.
    if let Ok(f) = fs::File::open(board.join("art").join(name)) {
        let mut bytes = Vec::new(); f.take(128 * 1024).read_to_end(&mut bytes)?;
        if name == "desktop.rip" {
            // Only replace the stock node label; leave user art otherwise untouched.
            let marker = b"NODE 01";
            if let Some(i) = bytes.windows(marker.len()).position(|w| w == marker) {
                bytes.splice(i..i+marker.len(), format!("NODE {:02}", s.node).bytes());
            }
        }
        s.port.write_all(&bytes)?; s.port.flush()?;
    }
    Ok(())
}

fn rip_text_mode(s: &mut Session<'_>) -> io::Result<()> {
    // Remove main-menu click areas and restore a full 80x25 text window for
    // messages, transfers and DOS doors. New main-menu scene recreates them.
    if s.rip_theme == RipTheme::Desktop { s.output("\x1b[0m")?; }
    s.output("\r\n!|*\r\n!|1K\r\n!|v00000000\r\n!|w0000270O12\r\n")
}

// A persistent toolbar outside the scrolling text window. Its commands match
// the actual input prompt; replacing it always kills previous mouse regions.
fn rip_toolbar(s: &mut Session<'_>, title: &str, choices: &[(&str, &str)]) -> io::Result<()> {
    rip_toolbar_inner(s, title, choices, true)
}
fn rip_toolbar_inner(s: &mut Session<'_>, title: &str, choices: &[(&str, &str)], clear: bool) -> io::Result<()> {
    if s.rip_theme == RipTheme::Desktop { return rip_desktop_window(s, title, choices, clear); }
    fn n(x: usize) -> String { const D: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ"; format!("{}{}", D[x/36] as char, D[x%36] as char) }
    fn xy(a: usize,b: usize,c: usize,d: usize) -> String { format!("{}{}{}{}",n(a),n(b),n(c),n(d)) }
    if clear { s.output("\r\n!|*\r\n")?; }
    s.output("\r\n!|v0000HR9P\r\n!|w000C271610\r\n!|1K\r\n")?;
    s.output(&format!("!|c01|S0101|B{}\r\n!|c0B|R{}\r\n", xy(4,4,635,90), xy(4,4,635,90)))?;
    for (y,color) in [(6,9),(10,3),(14,11),(18,3)] {
        s.output(&format!("!|S01{}|B{}\r\n", n(color), xy(7,y,632,y+3)))?;
    }
    s.output(&format!("!|c0F|@{}{}\r\n", xy(15,9,0,0)[..4].to_string(), title))?;
    for (i,(label,command)) in choices.iter().take(9).enumerate() {
        let x = 12 + (i%5)*124; let y = 30 + (i/5)*27; let x1=x+116; let y1=y+21;
        s.output(&format!("!|S0109|B{}\r\n!|S0101|B{}\r\n!|c0B|R{}\r\n!|c0F|L{}\r\n!|c0F|@{}{}\r\n!|1M{}{}1000000$BEEP${}^M\r\n", xy(x,y,x1,y1), xy(x+2,y+9,x1-2,y1-2), xy(x,y,x1,y1), xy(x+2,y+2,x1-2,y+2), xy(x+5,y+6,0,0)[..4].to_string(),label,n(i),xy(x,y,x1,y1),command))?;
    }
    Ok(())
}


// RIPscrip 1.x desktop dialog. The text viewport is inside the framed window;
// the menu controls send the exact same keyboard commands as classic RIP.
fn rip_desktop_window(s: &mut Session<'_>, title: &str, choices: &[(&str, &str)], clear: bool) -> io::Result<()> {
    fn n(x:usize)->String { const D:&[u8]=b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ"; format!("{}{}",D[x/36] as char,D[x%36] as char) }
    fn xy(a:usize,b:usize,c:usize,d:usize)->String {format!("{}{}{}{}",n(a),n(b),n(c),n(d))}
    fn pos(a:usize,b:usize)->String {format!("{}{}",n(a),n(b))}
    let mut out=String::new();
    if clear {
        out.push_str("\r\n!|*\r\n!|v0000HR9P\r\n!|E\r\n");
        // Wallpaper, desktop bar, and a beveled, drop-shadowed app window.
        out.push_str(&format!("!|S0101|B{}\r\n!|S0107|B{}\r\n!|c0F|L{}\r\n",xy(0,0,639,349),xy(0,0,639,19),xy(0,19,639,19)));
        out.push_str(&format!("!|c01|@{}RETROWEB / THE EXCHANGE                          DESKTOP - NODE {:02}\r\n",pos(10,6),s.node));
        out.push_str(&format!("!|S0100|B{}\r\n!|S0107|B{}\r\n!|c0F|L{}|L{}\r\n!|c08|L{}|L{}\r\n",xy(19,35,629,331),xy(14,30,624,326),xy(14,30,624,30),xy(14,30,14,326),xy(14,326,624,326),xy(624,30,624,326)));
        out.push_str(&format!("!|S0101|B{}\r\n!|c0F|@{}{}\r\n",xy(20,35,618,54),pos(27,41),title));
        out.push_str(&format!("!|S0107|B{}\r\n!|c08|R{}\r\n",xy(24,125,615,293),xy(22,123,617,295)));
        out.push_str(&format!("!|c01|@{}RETROWEB EXCHANGE   /   CLICK A BUTTON OR TYPE\r\n",pos(25,307)));
    }
    // Two rows of beveled buttons above the content, mapped to key + Enter.
    out.push_str("!|1K\r\n");
    for (i,(label,command)) in choices.iter().take(10).enumerate() {
        let x=25+(i%5)*118;let y=62+(i/5)*26;let x1=x+110;let y1=y+21;
        out.push_str(&format!("!|S0107|B{}\r\n!|c0F|L{}|L{}\r\n!|c08|L{}|L{}\r\n!|c01|@{}{}\r\n!|1M{}{}1000000$BEEP${}^M\r\n",xy(x,y,x1,y1),xy(x,y,x1,y),xy(x,y,x,y1),xy(x,y1,x1,y1),xy(x1,y,x1,y1),pos(x+5,y+7),label,n(i),xy(x,y,x1,y1),command));
    }
    // RIPterm uses 8x8 text cells in graphics mode (80x43), not 25-row ANSI cells.
    // Cell row 15 aligns with the content pane at RIP pixel y=125.
    out.push_str(&format!("!|w{}10\r\n\x1b[0;30;47m",xy(3,15,76,35)));
    s.output(&out)
}


// Desktop-only application widgets. Displayed strings come from sysops and
// callers: do not permit RIP command separators or control bytes in graphics.
fn gui_label(text:&str, max:usize)->String {
    let safe:String=text.chars().filter_map(|c| match c { '|' => Some('/'), ' '..='~'=>Some(c), _=>None }).collect();
    if safe.len()<=max {return safe;}
    format!("{}...", &safe[..max.saturating_sub(3)])
}
fn gui_num(x:usize)->String {const D:&[u8]=b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";format!("{}{}",D[x/36] as char,D[x%36] as char)}
fn gui_xy(a:usize,b:usize,c:usize,d:usize)->String {format!("{}{}{}{}",gui_num(a),gui_num(b),gui_num(c),gui_num(d))}
fn gui_pos(a:usize,b:usize)->String {format!("{}{}",gui_num(a),gui_num(b))}
fn desktop_app_frame(s:&mut Session<'_>,title:&str,nav:&[(&str,&str)])->io::Result<()> {
    desktop_app_frame_close(s,title,nav,"0")
}
fn desktop_app_frame_close(s:&mut Session<'_>,title:&str,nav:&[(&str,&str)],close:&str)->io::Result<()> {
    rip_desktop_window(s,title,nav,true)?;
    // The title-bar close control always returns from the current app.
    s.output(&format!("\r\n!|S0107|B{}\r\n!|c0F|L{}|L{}\r\n!|c08|L{}|L{}\r\n!|c01|@{}X\r\n!|1M{}{}1000000{}^M\r\n",gui_xy(592,37,613,52),gui_xy(592,37,613,37),gui_xy(592,37,592,52),gui_xy(592,52,613,52),gui_xy(613,37,613,52),gui_pos(599,41),gui_num(20),gui_xy(592,37,613,52),close))
}
fn desktop_list(s:&mut Session<'_>,title:&str,nav:&[(&str,&str)],rows:&[(String,String)],empty:&str,prompt:&str)->io::Result<()> {
    desktop_app_frame(s,title,nav)?;
    let mut out=String::new();
    for (i,(label,command)) in rows.iter().take(5).enumerate() {
        let x=34;let y=128+i*29;let x1=605;let y1=y+24;
        // The full row is a mouse target; only generated command strings are
        // placed in macros, never labels or other caller-supplied data.
        out.push_str(&format!("!|S0107|B{}\r\n!|c0F|L{}|L{}\r\n!|c08|L{}|L{}\r\n!|S0103|B{}\r\n!|c0F|@{}>\r\n!|c01|@{}{}\r\n!|1M{}{}1000000$BEEP${}^M\r\n",gui_xy(x,y,x1,y1),gui_xy(x,y,x1,y),gui_xy(x,y,x,y1),gui_xy(x,y1,x1,y1),gui_xy(x1,y,x1,y1),gui_xy(x+5,y+5,x+21,y1-5),gui_pos(x+9,y+8),gui_pos(x+30,y+8),gui_label(label,63),gui_num(30+i),gui_xy(x,y,x1,y1),command));
    }
    if rows.is_empty() {out.push_str(&format!("!|c08|@{}{}\r\n",gui_pos(42,143),gui_label(empty,65)));}
    // Prompt is a small input/status strip rather than a terminal listing.
    out.push_str(&format!("!|w{}10\r\n\x1b[0;30;47m{}",gui_xy(5,35,74,36),prompt));
    s.output(&out)
}
fn desktop_input(s:&mut Session<'_>,title:&str,label:&str,prompt:&str)->io::Result<()> {
    desktop_app_frame_close(s,title,&[("[OK] ACCEPT",""),("[X] CANCEL","^X")],"^X")?;
    let out=format!("!|c01|@{}{}\r\n!|S0107|B{}\r\n!|c08|R{}\r\n!|c08|@{}{}\r\n!|w{}10\r\n\x1b[0;30;47m",gui_pos(38,137),gui_label(label,65),gui_xy(35,154,603,214),gui_xy(35,154,603,214),gui_pos(38,247),gui_label(prompt,65),gui_xy(5,20,73,25));
    s.output(&out)
}
fn wrapped_gui_lines(text:&str)->Vec<String> {
    let safe=gui_label(text,1024);let bytes=safe.as_bytes();
    if bytes.is_empty(){return vec![String::new()]}
    bytes.chunks(65).map(|c|String::from_utf8_lossy(c).to_string()).collect()
}
// A paper-like paged document; buttons navigate and close it without reducing
// existing long-form content to an overflowing terminal viewport.
enum DocumentAction { Close, Compose, Disconnected }
fn desktop_document(s:&mut Session<'_>,title:&str,lines:&[String],empty:&str,compose:bool)->io::Result<DocumentAction> {
    const PAGE:usize=9;let mut page=0usize;
    loop {
        let total=lines.len().max(1).div_ceil(PAGE);
        let heading=format!("{} - PAGE {}/{}",title,page+1,total);
        if compose {desktop_app_frame(s,&heading,&[("[P] PREV","P"),("[N] NEXT","N"),("[W] COMPOSE","W"),("[0] CLOSE","0")])?;}
        else {desktop_app_frame(s,&heading,&[("[P] PREV","P"),("[N] NEXT","N"),("[0] CLOSE","0")])?;}
        let mut out=format!("!|S010F|B{}\r\n!|c08|R{}\r\n",gui_xy(32,128,606,269),gui_xy(32,128,606,269));
        if lines.is_empty(){out.push_str(&format!("!|c08|@{}{}\r\n",gui_pos(42,139),gui_label(empty,65)));}
        for (i,line) in lines.iter().skip(page*PAGE).take(PAGE).enumerate(){out.push_str(&format!("!|c01|@{}{}\r\n",gui_pos(42,137+i*14),gui_label(line,65)));}
        out.push_str(&format!("!|w{}10\r\n\x1b[0;30;47mAction (P/N/0): ",gui_xy(5,35,74,36)));s.output(&out)?;
        let Some(choice)=s.line(2)? else{return Ok(DocumentAction::Disconnected)};
        match choice.to_ascii_uppercase().as_str(){"N" if page+1<total=>page+=1,"P" if page>0=>page-=1,"W" if compose=>return Ok(DocumentAction::Compose),""|"0"=>return Ok(DocumentAction::Close),_=>{}}
    }
}
fn remember_caller(board: &Path, name: &str) -> io::Result<()> {
    // Caller names are deliberately public; never store guest-supplied controls.
    let safe: String = name.chars().filter(|c| (' '..='~').contains(c)).take(24).collect();
    let _guard = CALLER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut file = fs::OpenOptions::new().create(true).append(true).open(board.join("callers.log"))?;
    writeln!(file, "{safe}")
}

fn show_callers(s: &mut Session<'_>, board: &Path) -> io::Result<()> {
    s.output("\r\n--- RECENT CALLERS (PUBLIC) -----------------------------\r\n")?;
    if let Ok(mut file) = fs::File::open(board.join("callers.log")) {
        let len = file.metadata()?.len();
        file.seek(SeekFrom::Start(len.saturating_sub(64 * 1024)))?;
        let mut bytes = Vec::new(); file.take(64 * 1024).read_to_end(&mut bytes)?;
        let text = String::from_utf8_lossy(&bytes);
        let recent: Vec<_> = text.lines().rev().take(15).collect();
        for name in recent {
            let safe: String = name.chars().filter(|c| (' '..='~').contains(c)).take(24).collect();
            if !safe.is_empty() { s.output(&format!("  * {safe}\r\n"))?; }
        }
    }
    Ok(())
}

fn show_bulletin(s: &mut Session<'_>, board: &Path) -> io::Result<()> {
    s.output("\r\n--- BULLETIN WIRE ---------------------------------------\r\n")?;
    if let Ok(file) = fs::File::open(board.join("bulletins.txt")) {
        let mut bytes = Vec::new(); file.take(16 * 1024).read_to_end(&mut bytes)?;
        let text = String::from_utf8_lossy(&bytes);
        for line in text.lines().take(100) {
            // Text supplied by an operator still must not inject terminal controls.
            let safe: String = line.chars().filter(|c| (' '..='~').contains(c)).take(76).collect();
            s.output(&format!("{safe}\r\n"))?;
        }
    } else { s.output("No bulletins posted.\r\n")?; }
    Ok(())
}

fn pause_screen(s: &mut Session<'_>) -> io::Result<bool> {
    s.output("\r\n[Enter] Return to the main menu: ")?;
    Ok(s.line(1)?.is_some())
}

fn save_message(path: &Path, handle: &str, body: String) -> anyhow::Result<()> {
    let _guard = MESSAGE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut entries = read_messages(path)?;
    entries.push(Message { author: handle.to_owned(), body, time: SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() });
    if entries.len() > 200 { entries.drain(..entries.len()-200); }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, serde_json::to_vec_pretty(&entries)?)?;
    // The board lock also protects readers during a Windows replacement.
    #[cfg(windows)]
    if path.exists() { fs::remove_file(path)?; }
    fs::rename(tmp, path)?;
    Ok(())
}

fn compose_message(s:&mut Session<'_>,display:Display,msg_path:&Path,handle:&str)->anyhow::Result<bool> {
                if display==Display::Rip && s.rip_theme==RipTheme::Desktop {
                    desktop_input(s,"COMPOSE MESSAGE","Write a public message (up to 120 characters):","Message (one line, 120 characters; blank cancels): ")?;
                } else {
                    if display == Display::Rip { rip_toolbar(s, "POST MESSAGE", &[("CANCEL", "~")])?; }
                    s.output("\r\nMessage (one line, 120 characters; blank cancels): ")?;
                }
                let Some(body) = (if display==Display::Rip && s.rip_theme==RipTheme::Desktop {s.form_line(120)?} else {s.line(120)?}) else { return Ok(false); };
                if !body.is_empty() && !(display == Display::Rip && body == "~") {
                    save_message(msg_path, handle, body)?;
                    s.output("Message saved.\r\n")?;
                }
    Ok(true)
}

fn play_welcome_music(s: &mut Session<'_>, display: Display) -> io::Result<()> {
    // RIPterm 1.54 cannot play the ANSI melody, but can play these fixed
    // sound effects in sequence. This is not programmable musical notes.
    // The query contains no private variable and produces no text reply.
    match display {
        Display::Rip => s.output("\r\n!|1\x1b0000$BEEP$$BEEP$$ALARM$$BEEP$$MUSIC$\r\n"),
        Display::Ansi => s.output("\x1b[NT180O4L8C E G > C4 < G E C4\x0e"),
        Display::Text => Ok(()),
    }
}

/// Serial ownership remains with the modem worker. Only one session runs per port.
pub(crate) fn run(port: &mut dyn crate::modem_runtime::ModemPort, baud: u32,
                  data_dir: &Path, stop: &AtomicBool) -> anyhow::Result<()> {
    run_inner(port, baud, data_dir, stop, false).map(|_| ())
}

/// A hybrid call may leave the BBS for PPP on the existing carrier.
pub(crate) fn run_hybrid(port: &mut dyn crate::modem_runtime::ModemPort, baud: u32,
                  data_dir: &Path, stop: &AtomicBool) -> anyhow::Result<Option<Vec<u8>>> {
    run_inner(port, baud, data_dir, stop, true)
}

fn run_inner(port: &mut dyn crate::modem_runtime::ModemPort, baud: u32,
                  data_dir: &Path, stop: &AtomicBool, allow_ppp: bool) -> anyhow::Result<Option<Vec<u8>>> {
    // `baud` is consumed by the DOS door menu, which only exists in door builds.
    #[cfg(not(any(feature = "dosemu-doors",
                  feature = "experimental-doors")))]
    let _ = baud;
    tracing::info!(
        data_root = %data_dir.display(),
        board = %data_dir.join("bbs").display(),
        doors = %data_dir.join("bbs-doors").display(),
        "BBS session directories"
    );
    let config = settings(data_dir)?;
    let lease = Node::acquire();
    let phone: String = config.phone_number.chars().filter(|c| c.is_ascii_digit() || matches!(c, ' ' | '+' | '-' | '(' | ')' | '.')).take(64).collect();
    let phone = if phone.trim().is_empty() { PHONE } else { phone.trim() };
    let now = Instant::now();
    let mut s = Session { port, stop, idle: Duration::from_secs(config.idle_timeout_seconds),
        last_input: now, ready: VecDeque::new(), rip_theme: RipTheme::Desktop, node: lease.0 };
    let connect = s.port.connect_reply();
    s.output(&connect)?;
    // Many terminal programs need time to switch from the dialer to the
    // terminal screen. Do not discard input already arriving during the pause.
    let delay = Duration::from_millis(config.banner_delay_ms.min(30_000));
    let until = Instant::now() + delay;
    while Instant::now() < until {
        if stop.load(Ordering::Acquire) || s.port.disconnected() { return Ok(None); }
        if allow_ppp { s.port.poll_hybrid_probe()?; }
        std::thread::park_timeout(until.saturating_duration_since(Instant::now()).min(Duration::from_millis(40)));
    }
    if allow_ppp { s.port.poll_hybrid_probe()?; }
    s.last_input = Instant::now(); // idle policy starts with the visible prompt
    let board = data_dir.join("bbs");
    let mut display = display_from_settings(&config);
    if s.detect_rip()? { display = Display::Rip; }
    if s.stop.load(Ordering::Acquire) { return Ok(None); }
    if display == Display::Rip { s.output("\x1b[2!")?; }
    let mut music = config.ansi_music;
    if display == Display::Ansi { show_art(&mut s, &board, "welcome.ans")?; }
    // RIP is opt-in: a plain-text login remains usable even when the operator
    // sets RIP as the default; its graphical menu is drawn after login.
    if music && display != Display::Text { play_welcome_music(&mut s, display)?; }
    if display != Display::Rip {
        s.output(&format!("\r\n+------------------------------------------------------+\r\n|               R E T R O W E B   B B S               |\r\n|          Your doorway to the online world             |\r\n+------------------------------------------------------+\r\nDial 5 or {phone}  /  8-N-1\r\n"))?;
    }
    let Some(handle) = accounts::authenticate(&mut s, &board, &mut display)? else { return finish(&mut s); };
    // The automatic hybrid PPP fallback is only for uncommitted callers.
    // Once authenticated, binary transfers and typed text belong to the BBS.
    if allow_ppp { s.port.finish_hybrid_probe(); }
    let Some(_online) = OnlineHandle::acquire(&handle) else {
        s.output("\r\nThat account is already online. Please try again later.\r\n")?;
        return finish(&mut s);
    };
    s.rip_theme = accounts::rip_theme(&board, &handle).unwrap_or_else(|err| {
        tracing::warn!(%err, "could not load BBS RIP theme; using desktop"); RipTheme::Desktop
    });
    s.output(&format!("\r\nWelcome, {handle}!\r\n"))?;
    if let Err(e) = remember_caller(&board, &handle) { tracing::warn!(%e, "could not record BBS caller"); }
    let msg_path = board.join("messages.json");
    'main_menu: loop {
        match display {
            Display::Ansi => show_art(&mut s, &board, "main.ans")?,
            Display::Rip => { s.output("\r\n")?; let art = if s.rip_theme == RipTheme::Classic { "main.rip" } else { "desktop.rip" }; show_art(&mut s, &board, art)?; if s.rip_theme == RipTheme::Desktop { s.output("\x1b[0;37;44m")?; } },
            Display::Text => s.output("\r\n=== R E T R O W E B   E X C H A N G E ===\r\n")?,
        }
        s.output(&format!("\r\nCaller: {handle}   |   Node {}   |   Public board\r\n", s.node))?;
        if allow_ppp {
            s.output("\r\n[X] Start PPP Internet session\r\n")?;
        }
        if display == Display::Rip {
            s.output("Click a panel or type its letter.\r\nCommand: ")?;
        } else {
            s.output("\r\n--- MAIN MENU ------------------------------------------\r\n[R]ead messages   [P]ost a message   [D]oor games\r\n[F]ile vault      [N]ews / bulletins [C]allers\r\n[A]rt gallery     [V]ideo / sound    [I]nformation\r\n[G]oodbye\r\nCommand: ")?;
        }
        // A door can leave an Enter queued when it exits, especially during
        // the post-door pause. Do not redraw the artwork (or destroy RIP
        // buttons) for an empty command. Keep all non-empty typeahead intact.
        let cmd = loop {
            let Some(cmd) = s.line(12)? else { break 'main_menu; };
            if !cmd.is_empty() { break cmd; }
            s.output("Command: ")?;
        };
        if display == Display::Rip { rip_text_mode(&mut s)?; }
        match cmd.chars().next().map(|c| c.to_ascii_uppercase()) {
            Some('R') => {
                if display==Display::Rip && s.rip_theme==RipTheme::Desktop {
                    loop {
                        let entries=messages(&msg_path)?;let mut lines=Vec::new();
                        for entry in entries.iter().rev().take(20) {
                            lines.push(format!("FROM: {}",gui_label(&entry.author,24)));
                            lines.extend(wrapped_gui_lines(&entry.body));lines.push(String::new());
                        }
                        match desktop_document(&mut s,"MESSAGE BASE",&lines,"No messages yet. Be the first to post!",true)? {
                            DocumentAction::Close=>break,
                            DocumentAction::Disconnected=>break 'main_menu,
                            DocumentAction::Compose=>if !compose_message(&mut s,display,&msg_path,&handle)? {break 'main_menu},
                        }
                    }
                } else {
                if display == Display::Rip { rip_toolbar(&mut s, "MESSAGE BASE", &[("[0] BACK", "0")])?; }
                if display == Display::Ansi { show_art(&mut s, &board, "messages.ans")?; }
                let entries = messages(&msg_path)?;
                if entries.is_empty() { s.output("\r\nNo messages yet. Be the first to post!\r\n")?; }
                else {
                    s.output("\r\n--- MESSAGES -------------------------------------------\r\n")?;
                    for entry in entries.iter().rev().take(20) {
                        // Stored data is untrusted: never emit terminal control sequences.
                        let author: String = entry.author.chars().filter(|c| (' '..='~').contains(c)).take(24).collect();
                        let body: String = entry.body.chars().filter(|c| (' '..='~').contains(c)).take(120).collect();
                        s.output(&format!("{author}: {body}\r\n"))?;
                    }
                }
                if !pause_screen(&mut s)? { break; }
                }
            }
            Some('P') => {if !compose_message(&mut s,display,&msg_path,&handle)? {break;}}
            Some('D') => {
                s.output("\r\n--- DOOR GAMES -----------------------------------------\r\n")?;
                #[cfg(feature = "dosemu-doors")]
                if !door::menu(&mut s, data_dir, &handle, baud, display == Display::Rip)? { break; }
                #[cfg(all(feature = "experimental-doors", not(feature = "dosemu-doors")))]
                if std::env::var_os("RETROWEB_EXPERIMENTAL_DOOR_EMULATOR").is_some() {
                    if !door::menu(&mut s, data_dir, &handle, baud, display == Display::Rip)? { break; }
                } else {
                    s.output("DOS door support is under construction. No games can run yet.\r\n")?;
                }
                #[cfg(not(feature = "experimental-doors"))]
                s.output("DOS door support is under construction. No games can run yet.\r\n")?;
                s.output("Games directory: data/bbs-doors/\r\n")?;
            }
            Some('F') => {
                if display == Display::Ansi { show_art(&mut s, &board, "files.ans")?; }
                let (connected, pause) = files::menu(&mut s, data_dir, display == Display::Rip)?;
                if !connected { break; }
                if pause {
                    if display == Display::Rip { rip_toolbar_inner(&mut s, "FILE VAULT", &[("[0] BACK", "0")], false)?; }
                    if !pause_screen(&mut s)? { break; }
                }
            }
            Some('A') => { if !gallery::menu(&mut s, &board, display)? { break; } }
            Some('N') | Some('B') => {
                if display==Display::Rip && s.rip_theme==RipTheme::Desktop {
                    let mut lines=Vec::new();
                    if let Ok(file)=fs::File::open(board.join("bulletins.txt")) {let mut bytes=Vec::new();file.take(16*1024).read_to_end(&mut bytes)?;for line in String::from_utf8_lossy(&bytes).lines().take(100){lines.extend(wrapped_gui_lines(line));}}
                    if matches!(desktop_document(&mut s,"BULLETIN WIRE",&lines,"No bulletins posted.",false)?,DocumentAction::Disconnected) {break;}
                } else {
                    if display == Display::Rip { rip_toolbar(&mut s, "BULLETIN WIRE", &[("[0] BACK", "0")])?; }
                    if display == Display::Ansi { show_art(&mut s, &board, "bulletins.ans")?; }
                    show_bulletin(&mut s, &board)?;
                    if !pause_screen(&mut s)? { break; }
                }
            }
            Some('C') => {
                if display==Display::Rip && s.rip_theme==RipTheme::Desktop {
                    let mut lines=Vec::new();
                    if let Ok(mut file)=fs::File::open(board.join("callers.log")){let len=file.metadata()?.len();file.seek(SeekFrom::Start(len.saturating_sub(64*1024)))?;let mut bytes=Vec::new();file.take(64*1024).read_to_end(&mut bytes)?;for name in String::from_utf8_lossy(&bytes).lines().rev().take(15){lines.push(format!("  > {}",gui_label(name,24)));}}
                    if matches!(desktop_document(&mut s,"RECENT CALLERS",&lines,"No recent callers.",false)?,DocumentAction::Disconnected) {break;}
                } else {
                    if display == Display::Rip { rip_toolbar(&mut s, "RECENT CALLERS", &[("[0] BACK", "0")])?; }
                    if display == Display::Ansi { show_art(&mut s, &board, "callers.ans")?; }
                    show_callers(&mut s, &board)?;
                    if !pause_screen(&mut s)? { break; }
                }
            }
            Some('V') => {
                if display == Display::Rip && s.rip_theme == RipTheme::Desktop {
                    let rows=vec![("[A] ANSI color and CP437".into(),"A".into()),("[R] RIP graphics".into(),"R".into()),("[T] Plain text".into(),"T".into()),(format!("[S] Welcome sound: {}",if music {"on"} else {"off"}),"S".into()),("[C] RIP CLASSIC: off".into(),"C".into())];
                    desktop_list(&mut s,"DISPLAY AND SOUND",&[("[0] CLOSE","0")],&rows,"","Choice (Enter keeps settings): ")?;
                } else if display == Display::Rip {
                    let classic = s.rip_theme == RipTheme::Classic;
                    let toggle = "RIP CLASSIC";
                    rip_toolbar(&mut s, "DISPLAY AND SOUND", &[("[A] ANSI","A"),("[R] RIP","R"),("[T] TEXT","T"),("[S] SOUND","S"),(toggle,"C"),("[0] BACK","0")])?;
                    s.output(&format!("\r\nDisplay: [A] ANSI   [R] RIP   [T] text\r\nSound: [S] toggle   [C] RIP Classic: {}\r\nYour choice is saved to your account.\r\nChoice (Enter keeps settings): ", if classic {"on"} else {"off"}))?;
                } else {
                    s.output("\r\n--- DISPLAY & SOUND -------------------------------------\r\n[A]NSI color / CP437   [R]IP graphics   [T]ext-only\r\n[S] Toggle welcome sound (ANSI music / RIP jingle)\r\nChoice (Enter keeps settings): ")?;
                }
                let Some(choice) = s.line(12)? else { break; };
                if display == Display::Rip { rip_text_mode(&mut s)?; }
                match choice.chars().next().map(|c| c.to_ascii_uppercase()) {
                    Some('A') => { if display == Display::Rip { s.output("\x1b[1!")?; } display = Display::Ansi; s.output("ANSI display selected.\r\n")?; }
                    Some('R') => { s.output("\x1b[2!")?; display = Display::Rip; s.output("RIP graphics selected. Enable RIPscrip in your terminal.\r\n")?; }
                    Some('T') => { if display == Display::Rip { s.output("\x1b[1!")?; } display = Display::Text; s.output("Plain text display selected.\r\n")?; }
                    Some('C') if display == Display::Rip => {
                        let chosen = if s.rip_theme == RipTheme::Classic { RipTheme::Desktop } else { RipTheme::Classic };
                        match accounts::set_rip_theme(&board, &handle, chosen) {
                            Ok(()) => { s.rip_theme = chosen; s.output("RIP theme saved to your account.\r\n")?; }
                            Err(err) => { tracing::warn!(%err, "could not save RIP theme"); s.output("Could not save theme; previous theme retained.\r\n")?; }
                        }
                    }
                    Some('S') => {
                        music = !music;
                        s.output(if music { "Welcome sound enabled.\r\n" } else { "Welcome sound disabled.\r\n" })?;
                        if music && display != Display::Text { play_welcome_music(&mut s, display)?; }
                    }
                    _ => {},
                }
            }
            Some('I') | Some('?') => {
                if display==Display::Rip && s.rip_theme==RipTheme::Desktop {
                    let lines=vec![format!("RetroWeb BBS - dial 5 or {phone}"),String::new(),"Public handles, callers and messages.".into(),"Accounts use salted password hashes.".into(),String::new(),"File downloads: XMODEM checksum or CRC.".into(),"Art and bulletins are sysop-editable.".into()];
                    if matches!(desktop_document(&mut s,"INFORMATION",&lines,"",false)?,DocumentAction::Disconnected) {break;}
                } else {
                    if display == Display::Rip { rip_toolbar(&mut s, "INFORMATION", &[("[0] BACK", "0")])?; }
                    s.output(&format!("\r\nRetroWeb BBS - dial 5 or {phone}\r\nPublic handles, callers and messages; no private accounts.\r\nFile downloads: XMODEM checksum or CRC. Art and bulletins are sysop-editable.\r\n"))?;
                    if !pause_screen(&mut s)? { break; }
                }
            },
            Some('X') if allow_ppp => {
                if display == Display::Rip { s.output("\x1b[1!")?; }
                s.output("\r\nStarting PPP. Switch your client to PPP mode now.\r\n")?;
                return Ok(Some(s.ready.drain(..).collect()));
            }
            Some('G') | Some('Q') => { s.output("\r\nThanks for calling. Goodbye!\r\n")?; break; }
            _ => s.output("\r\nPlease choose a menu command.\r\n")?,
        }
    }
    finish(&mut s)
}

fn finish(s: &mut Session<'_>) -> anyhow::Result<Option<Vec<u8>>> {
    if !s.stop.load(Ordering::Acquire) && !s.port.disconnected() { s.port.send_result(3)?; }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hybrid_bbs_promotes_to_ppp_without_hanging_up() {
        struct TestPort { input: std::io::Cursor<Vec<u8>>, output: Vec<u8> }
        impl Read for TestPort { fn read(&mut self, b: &mut [u8]) -> io::Result<usize> { self.input.read(b) } }
        impl Write for TestPort {
            fn write(&mut self, b: &[u8]) -> io::Result<usize> { self.output.extend_from_slice(b); Ok(b.len()) }
            fn flush(&mut self) -> io::Result<()> { Ok(()) }
        }
        impl crate::modem_runtime::ModemPort for TestPort {
            fn try_clone_modem_port(&self) -> io::Result<Box<dyn crate::modem_runtime::ModemPort>> { Err(io::ErrorKind::Unsupported.into()) }
        }
        let dir = std::env::temp_dir().join(format!("retroweb-hybrid-bbs-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        seed_bbs_files(&dir).unwrap();
        fs::write(dir.join("bbs/settings.toml"), "default_display = \"text\"\nbanner_delay_ms = 0\n").unwrap();
        let mut p = TestPort { input: std::io::Cursor::new(b"N\rHybridTest\rUniquePW\rUniquePW\rX\r".to_vec()), output: Vec::new() };
        let result = run_hybrid(&mut p, 115200, &dir, &AtomicBool::new(false)).unwrap();
        let out = String::from_utf8_lossy(&p.output);
        assert!(result.is_some(), "PPP handoff was not selected: {out}");
        assert!(out.contains("[X] Start PPP Internet session"));
        assert!(!out.contains("NO CARRIER"));
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn concurrent_messages_are_not_lost() {
        let path = std::env::temp_dir().join(format!("retroweb-message-race-{}-{}.json", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        std::thread::scope(|scope| {
            for i in 0..8 {
                let p = &path;
                scope.spawn(move || save_message(p, &format!("Caller {i}"), format!("Message {i}")).unwrap());
            }
        });
        let saved = messages(&path).unwrap();
        assert_eq!(saved.len(), 8);
        for i in 0..8 { assert!(saved.iter().any(|m| m.author == format!("Caller {i}"))); }
        fs::remove_file(path).unwrap();
    }
    #[test]
    fn concurrent_nodes_and_handles_are_released() {
        let a = Node::acquire();
        let b = Node::acquire();
        assert_ne!(a.0, b.0);
        let id = a.0;
        drop(a);
        assert_eq!(Node::acquire().0, id);
        let login = OnlineHandle::acquire("Node Test").unwrap();
        assert!(OnlineHandle::acquire("node test").is_none());
        assert!(OnlineHandle::acquire("NODE TEST").is_none());
        drop(login);
        assert!(OnlineHandle::acquire("node test").is_some());
    }

    #[test] fn reserved_numbers() {
        assert!(is_bbs_number("5"));
        assert!(!is_bbs_number("4"));
        assert!(is_bbs_number("+1(202)555-0144"));
        assert!(is_bbs_number("202-555-0144"));
        assert!(!is_bbs_number("42"));
        assert!(!is_bbs_number("12025550145"));
    }
    #[test]
    fn stock_art_repairs_lf_without_changing_custom_bytes() {
        assert_eq!(terminal_art(b"\x1b[0m\xc9\n\xcd\r\n\rX"), b"\x1b[0m\xc9\r\n\xcd\r\n\rX");
        let dir = std::env::temp_dir().join(format!("retroweb-art-eol-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        seed_bbs_files(&dir).unwrap();
        let art = dir.join("bbs/art");
        let mut originals = Vec::new();
        for entry in fs::read_dir(&art).unwrap() {
            let path = entry.unwrap().path();
            let bytes = fs::read(&path).unwrap();
            assert!(bytes.windows(2).any(|w| w == b"\r\n"));
            assert_eq!(terminal_art(&bytes), bytes);
            fs::write(&path, bytes.iter().copied().filter(|&b| b != b'\r').collect::<Vec<_>>()).unwrap();
            originals.push((path, bytes));
        }
        seed_bbs_files(&dir).unwrap();
        for (path, bytes) in originals { assert_eq!(fs::read(path).unwrap(), bytes); }
        fs::write(art.join("desktop.rip"), b"!|*\ncustom\n").unwrap();
        seed_bbs_files(&dir).unwrap();
        assert_eq!(fs::read(art.join("desktop.rip")).unwrap(), b"!|*\ncustom\n");
        fs::remove_dir_all(dir).unwrap();
    }
    #[test] fn stock_pixel_art_is_upgraded_but_custom_art_is_preserved() {
        let dir = std::env::temp_dir().join(format!("retroweb-bbs-art-upgrade-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        let art = dir.join("bbs/art"); fs::create_dir_all(&art).unwrap();
        for (name, old) in [
            ("welcome.ans", &include_bytes!("../assets/bbs-classic/previous-v4/welcome.ans")[..]),
            ("main.rip", &include_bytes!("../assets/bbs-classic/previous-v4/main.rip")[..]),
        ] { fs::write(art.join(name), old).unwrap(); }
        seed_bbs_files(&dir).unwrap();
        assert_eq!(fs::read(art.join("welcome.ans")).unwrap(), terminal_art(include_bytes!("../assets/bbs-classic/welcome.ans")));
        assert_eq!(fs::read(art.join("main.rip")).unwrap(), terminal_art(include_bytes!("../assets/bbs-classic/main.rip")));
        fs::write(art.join("welcome.ans"), b"custom welcome").unwrap();
        fs::write(art.join("main.rip"), b"custom RIP").unwrap();
        seed_bbs_files(&dir).unwrap();
        assert_eq!(fs::read(art.join("welcome.ans")).unwrap(), b"custom welcome");
        assert_eq!(fs::read(art.join("main.rip")).unwrap(), b"custom RIP");
        fs::remove_dir_all(dir).unwrap();
    }
    #[test] fn loading_settings_does_not_seed_a_nested_board() {
        let dir = std::env::temp_dir().join(format!("retroweb-bbs-root-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        seed_bbs_files(&dir).unwrap();
        assert!(settings(&dir.join("bbs")).is_err());
        assert!(!dir.join("bbs/bbs").exists());
        assert!(!dir.join("bbs/bbs-doors").exists());
        fs::remove_dir_all(dir).unwrap();
    }
    #[test] fn seed_is_non_destructive_and_old_settings_get_banner_default() {
        let dir = std::env::temp_dir().join(format!("retroweb-bbs-seed-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        seed_bbs_files(&dir).unwrap();
        let example = dir.join("bbs-doors/_example-door/door.toml");
        let original = fs::read_to_string(&example).unwrap();
        assert!(original.contains("executable = \"GAME.EXE\""));
        let _: toml::Value = toml::from_str(&original).unwrap();
        fs::write(&example, "# my changes\n").unwrap();
        fs::write(dir.join("bbs/settings.toml"), "idle_timeout_seconds = 25\n").unwrap();
        seed_bbs_files(&dir).unwrap();
        assert_eq!(fs::read_to_string(&example).unwrap(), "# my changes\n");
        let loaded = settings(&dir).unwrap();
        assert_eq!(loaded.idle_timeout_seconds, 25);
        assert_eq!(loaded.banner_delay_ms, 1500);
        fs::remove_dir_all(dir).unwrap();
    }
}
