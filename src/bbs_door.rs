//! Experimental DOS door bridge. A separate DOSEMU2 process runs the guest;
//! the BBS retains the only physical serial port, forwarded to guest COM1.
use super::Session;
#[cfg(feature = "dosemu-doors")]
#[path = "bbs_dosemu_runtime.rs"]
mod dosemu_runtime;
#[cfg(feature = "dosemu-doors")]
#[path = "bbs_door_locks.rs"]
mod locks;
use serde::Deserialize;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, atomic::Ordering};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

#[derive(Deserialize)]
struct Door {
    name: String,
    executable: String,
    #[serde(default)] arguments: Vec<String>,
    #[serde(default = "default_drop")] drop_file: String,
    // Opt in only for games designed for simultaneous callers and DOS locks.
    #[serde(default)] multi_user: bool,
    #[serde(default)] node_files: BTreeMap<String, String>,

}
fn default_drop() -> String { "DOOR.SYS".to_string() }

// A legacy game must never have two independently staged copies that can
// overwrite each other's saves. Shared-mode games may have multiple leases.
static ACTIVE_DOORS: Mutex<BTreeMap<PathBuf, (bool, usize)>> = Mutex::new(BTreeMap::new());
struct DoorLease(PathBuf);
impl DoorLease {
    fn acquire(path: &Path, shared: bool) -> Option<Self> {
        let mut active = ACTIVE_DOORS.lock().unwrap_or_else(|e| e.into_inner());
        let entry = active.entry(path.to_owned()).or_insert((shared, 0));
        if entry.1 != 0 && (!shared || !entry.0) { return None; }
        entry.1 += 1;
        Some(Self(path.to_owned()))
    }
}
impl Drop for DoorLease {
    fn drop(&mut self) {
        let mut active = ACTIVE_DOORS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = active.get_mut(&self.0) {
            entry.1 -= 1;
            if entry.1 == 0 { active.remove(&self.0); }
        }
    }
}

fn expand_node(value: &str, node: usize, drop_file: &str) -> String {
    value.replace("{node}", &node.to_string()).replace("{dropfile}", &format!("C:\\{drop_file}"))
}

fn simple_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 12 && name != "." && name != ".." &&
        name.bytes().all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

// A DOS filename denotes one entry regardless of ASCII capitalization.
// Refuse ambiguous host directories rather than picking a different game
// or node file depending on filesystem enumeration order.
fn dos_entry(dir: &Path, name: &str) -> io::Result<Option<PathBuf>> {
    let mut found = None;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().eq_ignore_ascii_case(name) {
            if found.is_some() {
                return Err(io::Error::new(io::ErrorKind::InvalidData,
                    format!("ambiguous DOS filename {name:?} in {}", dir.display())));
            }
            found = Some(entry.path());
        }
    }
    Ok(found)
}

fn dos_regular_file(dir: &Path, name: &str) -> io::Result<PathBuf> {
    let path = dos_entry(dir, name)?.ok_or_else(|| io::Error::new(
        io::ErrorKind::NotFound, format!("{}: DOS file not found", dir.join(name).display())))?;
    if !fs::symlink_metadata(&path)?.file_type().is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidData,
            format!("{} is not a regular file", path.display())));
    }
    Ok(path)
}

// Text templates allow game-specific node records to be provisioned lazily,
// with no overwriting previously generated or operator-configured files.
fn prepare_node_files(src: &Path, door: &Door, node: usize) -> anyhow::Result<()> {
    for (destination, template) in &door.node_files {
        if !destination.contains("{node}") { anyhow::bail!("node_files destination must contain {{node}}"); }
        let name = expand_node(destination, node, &door.drop_file);
        if !simple_name(&name) || !simple_name(template) || special(&name) {
            anyhow::bail!("invalid node_files filename");
        }
        let target = src.join(&name);
        // DOS paths are case-insensitive, even on a case-sensitive host.
        if let Some(existing) = dos_entry(src, &name)? {
            if !fs::symlink_metadata(existing)?.file_type().is_file() { anyhow::bail!("node file is not regular"); }
            continue;
        }
        let template = dos_regular_file(src, template)?;
        let meta = fs::symlink_metadata(&template)?;
        if !meta.is_file() || meta.len() > 1024 * 1024 { anyhow::bail!("invalid node template"); }
        let content = expand_node(&fs::read_to_string(template)?, node, &door.drop_file);
        let mut out = fs::OpenOptions::new().create_new(true).write(true).open(target)?;
        out.write_all(content.as_bytes())?;
    }
    Ok(())
}

fn validate_shared_tree(path: &Path) -> io::Result<()> {
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_symlink() || (!kind.is_file() && !kind.is_dir()) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "shared door contains a non-regular file"));
        }
        if kind.is_dir() { validate_shared_tree(&entry.path())?; }
    }
    Ok(())
}

#[cfg(feature = "dosemu-doors")]
fn lock_broker() -> anyhow::Result<(u16, String)> {
    static BROKER: Mutex<Option<(u16, String)>> = Mutex::new(None);
    let mut broker = BROKER.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(value) = broker.as_ref() { return Ok(value.clone()); }
    let mut bytes = [0u8; 32];
    openssl::rand::rand_bytes(&mut bytes)?;
    let token = hex::encode(bytes);
    let port = locks::start(token.clone())?;
    *broker = Some((port, token.clone()));
    Ok((port, token))
}

#[cfg(feature = "dosemu-doors")]
fn shared_guest_path(path: &Path) -> anyhow::Result<String> {
    let raw = path.to_str().ok_or_else(|| anyhow::anyhow!("shared path must be UTF-8"))?;
    let raw = if crate::ape_net::is_windows_host() {
        let path = raw.replace('\\', "/");
        let path = path.strip_prefix("//?/").unwrap_or(&path);
        if path.as_bytes().get(1) == Some(&b':') && path.as_bytes()[0].is_ascii_alphabetic() {
            format!("/{}/{}", (path.as_bytes()[0] as char).to_ascii_lowercase(), path[2..].trim_start_matches('/'))
        } else { path.to_owned() }
    } else { raw.to_owned() };
    if raw.contains(['"', '\\', '\r', '\n', '$']) || !raw.starts_with('/') {
        anyhow::bail!("unsupported character in shared door path");
    }
    Ok(raw)
}

fn safe_file_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 12 && s != "." && s != ".." &&
        s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'.' || c == b'_' || c == b'-') &&
        (s.to_ascii_uppercase().ends_with(".EXE") || s.to_ascii_uppercase().ends_with(".COM") ||
         (cfg!(feature = "dosemu-doors") && s.to_ascii_uppercase().ends_with(".BAT")))
}
fn safe_label(s: &str) -> String {
    s.chars().filter(|c| (' '..='~').contains(c)).take(35).collect()
}
fn special(name: &str) -> bool {
    matches!(name.to_ascii_uppercase().as_str(), "DOOR.SYS" | "DORINFO1.DEF" | "DOOR.TOML")
}
fn copy_tree(src: &Path, dst: &Path, budget: &mut u64) -> io::Result<()> {
    copy_tree_inner(src, dst, budget, false)
}

fn copy_tree_inner(src: &Path, dst: &Path, budget: &mut u64, dos_names: bool) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        if ty.is_symlink() { return Err(io::Error::new(io::ErrorKind::InvalidData, "symbolic links are not allowed in door directories")); }
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if special(&name_str) || (dos_names && matches!(name_str.to_ascii_uppercase().as_str(), "RWDOOR.BAT" | "RWEXIT.OK")) { continue; }
        let path = entry.path();
        // The virtual FAT backend can create lowercase host filenames. Match
        // existing DOS names case-insensitively to avoid duplicate save files.
        let target = if dos_names {
            let mut matched = None;
            for existing in fs::read_dir(dst)? {
                let existing = existing?;
                if existing.file_name().to_string_lossy().eq_ignore_ascii_case(&name_str) {
                    if matched.is_some() { return Err(io::Error::new(io::ErrorKind::InvalidData, "ambiguous DOS filename")); }
                    matched = Some(existing.path());
                }
            }
            matched.unwrap_or_else(|| dst.join(name_str.to_ascii_uppercase()))
        } else { dst.join(&name) };
        if let Ok(meta) = fs::symlink_metadata(&target) {
            if meta.file_type().is_symlink() { return Err(io::Error::new(io::ErrorKind::InvalidData, "symbolic link in destination")); }
        }
        if ty.is_dir() { copy_tree_inner(&path, &target, budget, dos_names)?; }
        else if ty.is_file() {
            let size = entry.metadata()?.len();
            if size > *budget { return Err(io::Error::new(io::ErrorKind::InvalidData, "door files exceed 256 MiB")); }
            *budget -= size;
            fs::copy(path, target)?;
        }
    }
    Ok(())
}
fn dropfiles(dir: &Path, handle: &str, baud: u32, kind: &str, node: usize, user: usize) -> io::Result<()> {
    let lines = vec!["COM1:".to_string(), baud.to_string(), "8".into(), node.to_string(), baud.to_string(),
        "Y".into(), "N".into(), "Y".into(), "Y".into(), handle.into(), "RetroWeb".into(),
        "555-0100".into(), "555-0100".into(), "".into(), "10".into(), "1".into(),
        "01-01-96".into(), "3600".into(), "60".into(), "GR".into(), "25".into(), "N".into(),
        "".into(), "".into(), "12-31-99".into(), user.to_string(), "Z".into(), "0".into(), "0".into(),
        "0".into(), "99999".into(), "01-01-80".into(), "C:\\".into(), "C:\\".into(),
        "Retro Sysop".into(), handle.into(), "none".into(), "Y".into(), "N".into(), "Y".into(),
        "7".into(), "0".into(), "01-01-96".into(), "12:00".into(), "12:00".into(),
        "32768".into(), "0".into(), "0".into(), "0".into(), "".into(), "0".into(), "0".into()];
    debug_assert_eq!(lines.len(), 52);
    if kind.eq_ignore_ascii_case("DOOR.SYS") {
        return fs::write(dir.join("DOOR.SYS"), format!("{}\r\n", lines.join("\r\n")));
    }
    let mut names = handle.splitn(2, ' ');
    let first = names.next().unwrap_or("Guest"); let last = names.next().unwrap_or("");
    fs::write(dir.join("DORINFO1.DEF"), format!("RetroWeb BBS\r\nRetro\r\nSysop\r\nCOM1\r\n{baud} BAUD,N,8,1\r\n0\r\n{first}\r\n{last}\r\nRetroWeb\r\n1\r\n10\r\n60\r\n"))
}
// The APE uses Rust's Unix remove_dir_all even on Windows. That implementation
// removes directories while their directory streams are open, which can fail
// on Windows. This version closes each stream before removing its directory.
// It is used only for our own staged directory, after a successful copy-back.
fn remove_stage_portable(path: &Path) -> io::Result<()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if meta.file_type().is_symlink() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("refusing to follow or remove staged symlink {}", path.display())));
    }
    if meta.is_dir() {
        let children = {
            let mut children = Vec::new();
            for entry in fs::read_dir(path)? { children.push(entry?.path()); }
            children
        }; // Close the directory stream before deleting children or this directory.
        for child in children { remove_stage_portable(&child)?; }
    } else if !meta.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("unexpected staged file type: {}", path.display())));
    }
    // Antivirus/indexing and freshly exited Windows child handles may briefly
    // prevent deletion. Retry a small, bounded number of times.
    for attempt in 0..6 {
        let result = if meta.is_dir() { fs::remove_dir(path) } else { fs::remove_file(path) };
        match result {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) if attempt < 5 && matches!(e.kind(), io::ErrorKind::PermissionDenied | io::ErrorKind::WouldBlock) => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => return Err(io::Error::new(e.kind(), format!("{}: {e}", path.display()))),
        }
    }
    unreachable!()
}
struct CleanDir { path: PathBuf, keep: bool }
impl Drop for CleanDir {
    fn drop(&mut self) {
        if self.keep {
            tracing::warn!(path=%self.path.display(), "door working directory retained for manual recovery");
        } else {
            let portable = crate::ape_net::is_windows_host() || std::env::var_os("RETROWEB_TEST_PORTABLE_STAGE_CLEANUP").is_some();
            let result = if portable { remove_stage_portable(&self.path) } else { fs::remove_dir_all(&self.path) };
            match result {
                Ok(()) => tracing::info!(path=%self.path.display(), "door working directory removed"),
                Err(err) => tracing::warn!(path=%self.path.display(), error=%err, "could not remove door working directory; inspect it before deleting"),
            }
        }
    }
}
struct KillChild(Child);
impl Drop for KillChild { fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); } }

// A Windows companion has been observed to return 1 after an ordinary
// EXITEMU shutdown. Never treat status 1 alone as success: require both the
// per-session post-door marker and the emulator's own shutdown trace.
#[cfg(feature = "dosemu-doors")]
fn normal_return_evidence(game: &Path, stage: &Path, token: &str) -> io::Result<bool> {
    use std::io::{Seek, SeekFrom};
    let mut found = None;
    for entry in fs::read_dir(game)? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().eq_ignore_ascii_case("RWEXIT.OK") {
            if found.is_some() { return Ok(false); }
            if !entry.file_type()?.is_file() { return Ok(false); }
            found = Some(entry.path());
        }
    }
    let marker = match found { Some(path) => fs::read(path)?, None => return Ok(false) };
    if marker.len() > 256 || String::from_utf8_lossy(&marker).trim() != token { return Ok(false); }
    let mut log = fs::File::open(stage.join("boot.log"))?;
    let size = log.metadata()?.len();
    log.seek(SeekFrom::Start(size.saturating_sub(2 * 1024 * 1024)))?;
    let mut tail = String::new();
    log.take(2 * 1024 * 1024).read_to_string(&mut tail)?;
    let Some(start) = tail.rfind("DOS termination requested") else { return Ok(false); };
    let trace = &tail[start..];
    Ok(trace.contains("leavedos(do_doshelper:") && !trace.contains("leavedos called recursively"))
}

fn read_door(dir: &Path) -> anyhow::Result<Door> {
    let manifest = dos_regular_file(dir, "door.toml")?;
    let content = fs::read_to_string(&manifest)
        .map_err(|e| anyhow::anyhow!("cannot read door.toml: {e}"))?;
    let door: Door = toml::from_str(&content)
        .map_err(|e| anyhow::anyhow!("invalid door.toml: {e}"))?;
    if !safe_file_name(&door.executable) {
        anyhow::bail!("invalid executable {:?}: expected a simple .EXE, .COM, or supported .BAT filename", door.executable);
    }
    if !matches!(door.drop_file.to_ascii_uppercase().as_str(), "DOOR.SYS" | "DORINFO1.DEF") {
        anyhow::bail!("unsupported drop_file {:?}: expected DOOR.SYS or DORINFO1.DEF", door.drop_file);
    }
    dos_regular_file(dir, &door.executable)?;
    Ok(door)
}

pub(super) fn menu(s: &mut Session<'_>, data: &Path, handle: &str, baud: u32, rip: bool) -> anyhow::Result<bool> {
    let mut doors = Vec::new();
    for entry in fs::read_dir(data.join("bbs-doors"))? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() || entry.file_name().to_string_lossy() == "_example-door" { continue; }
        let path = entry.path();
        match read_door(&path) {
            Ok(door) => doors.push((path, door)),
            Err(err) => tracing::error!(directory = %path.display(), reason = %err, "DOS door rejected"),
        }
    }
    doors.sort_by(|a, b| a.1.name.cmp(&b.1.name));
    let choice = if rip && s.rip_theme == super::RipTheme::Desktop {
        let mut page=0usize;
        loop {
            let total=doors.len().max(1).div_ceil(5);let start=page*5;
            let title=format!("DOOR GAMES - PAGE {}/{}",page+1,total);
            let rows:Vec<(String,String)>=doors.iter().enumerate().skip(start).take(5).map(|(i,(_,door))| (format!("[{}] {}",i+1,super::gui_label(&door.name,55)),(i+1).to_string())).collect();
            super::desktop_list(s,&title,&[("[P] PREV","P"),("[N] NEXT","N"),("[0] CLOSE","0")],&rows,"No configured games. Add a door to data/bbs-doors/.","Door: ")?;
            let Some(choice)=s.line(8)? else {return Ok(false)};
            match choice.to_ascii_uppercase().as_str() {"P" if page>0=>{page-=1;continue},"N" if page+1<total=>{page+=1;continue},"P"|"N"=>continue,_=>break choice}
        }
    } else {
        if rip {
            let labels: Vec<String> = (1..=doors.len().min(8)).map(|i| format!("[{i}] DOOR {i}")).chain(std::iter::once("[0] BACK".to_owned())).collect();
            let commands: Vec<String> = (1..=doors.len().min(8)).map(|i| i.to_string()).chain(std::iter::once("0".to_owned())).collect();
            let choices: Vec<(&str,&str)> = labels.iter().zip(&commands).map(|(a,b)| (a.as_str(), b.as_str())).collect();
            super::rip_toolbar(s, "DOOR GAMES", &choices)?;
        }
        if doors.is_empty() { s.output("No configured DOS doors found.\r\n")?; return Ok(true); }
        for (i, (_, door)) in doors.iter().enumerate() {s.output(&format!("[{}] {}\r\n", i + 1, safe_label(&door.name)))?;}
        s.output("[0] Return to BBS\r\nDoor: ")?;
        let Some(choice) = s.line(8)? else { return Ok(false); };choice
    };
    let i = choice.parse::<usize>().unwrap_or(0);
    if i == 0 || i > doors.len() { return Ok(true); }
    let (path, door) = &doors[i - 1];
    if rip { super::rip_text_mode(s)?; }
    s.output(&format!("\r\nStarting {}...\r\n", safe_label(&door.name)))?;
    // Deliberately resolve/extract the runtime only after a game is selected.
    let emulator = (|| -> anyhow::Result<std::ffi::OsString> {
        #[cfg(feature = "dosemu-doors")]
        { return dosemu_runtime::executable(data); }
        #[cfg(not(feature = "dosemu-doors"))]
        { return Ok(std::env::var_os("RETROWEB_EXPERIMENTAL_DOOR_EMULATOR").ok_or_else(|| anyhow::anyhow!("emulator not configured"))?); }
    })();
    match emulator.and_then(|emulator| run(s, data, path, door, handle, baud, emulator)) {
        Ok(false) => return Ok(false),
        Ok(true) => s.output("\r\nReturned to RetroWeb BBS.\r\n")?,
        Err(err) => {
            tracing::warn!(%err, "experimental door failed");
            s.output("\r\nDoor failed to start or run. See RetroWeb console for details.\r\n")?;
        }
    }
    // Keep the door's final screen visible before the main menu clears it.
    // Leave input in the serial buffer, so keystrokes are not swallowed, and
    // honor shutdown and idle timeout rather than sleeping uninterruptibly.
    let until = Instant::now() + Duration::from_secs(3);
    while Instant::now() < until {
        if s.stop.load(Ordering::Acquire) || s.port.disconnected() || s.timed_out() { return Ok(false); }
        std::thread::park_timeout(until.saturating_duration_since(Instant::now()).min(Duration::from_millis(40)));
    }
    Ok(true)
}

fn run(s: &mut Session<'_>, data: &Path, path: &Path, door: &Door, handle: &str, baud: u32,
       emulator: std::ffi::OsString) -> anyhow::Result<bool> {
    let src = fs::canonicalize(path)?;
    let executable = dos_regular_file(&src, &door.executable)?;
    let executable_name = executable.file_name().and_then(|n| n.to_str())
        .ok_or_else(|| anyhow::anyhow!("invalid game executable filename"))?;
    let Some(_lease) = DoorLease::acquire(&src, door.multi_user) else {
        s.output("\r\nThis door is already in use. Please try again later.\r\n")?;
        return Ok(true);
    };
    if door.multi_user {
        if !cfg!(feature = "dosemu-doors") {
            anyhow::bail!("shared doors require the bundled DOSEMU2 backend");
        }
        validate_shared_tree(&src)?;
        prepare_node_files(&src, door, s.node)?;
    }
    let runtime_root = fs::canonicalize(data.join("bbs"))?;
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_nanos();
    let stage = runtime_root.join(format!(".door-run-{}-{nonce}", std::process::id()));
    if stage.exists() { anyhow::bail!("old door working directory exists; inspect it before retrying"); }
    fs::create_dir(&stage)?;
    let mut cleanup = CleanDir { path: stage.clone(), keep: false };
    #[cfg(feature = "dosemu-doors")]
    let game_stage = stage.join("game");
    #[cfg(not(feature = "dosemu-doors"))]
    let game_stage = stage.clone();
    if door.multi_user {
        fs::create_dir_all(&game_stage)?;
    } else {
        copy_tree(&src, &game_stage, &mut (256 * 1024 * 1024))?;
        dos_regular_file(&game_stage, executable_name)?;
    }
    let node = if door.multi_user { s.node } else { 1 };
    let user = super::accounts::user_number(&data.join("bbs"), handle)?;
    dropfiles(&game_stage, handle, baud, &door.drop_file, node, user)?;
    let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    #[cfg(feature = "dosemu-doors")]
    let guard_listener = {
        let guard = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))?;
        guard.set_nonblocking(true)?;
        guard
    };
    #[cfg(feature = "dosemu-doors")]
    let companion_path = fs::canonicalize(&emulator)?;
    #[cfg(feature = "dosemu-doors")]
    let mut command = if crate::ape_net::is_windows_host() {
        Command::new(&companion_path)
    } else {
        let mut c = Command::new("/bin/sh");
        c.arg(&companion_path);
        c
    };
    #[cfg(not(feature = "dosemu-doors"))]
    let mut command = Command::new(&emulator);
    #[cfg(feature = "dosemu-doors")]
    let completion_token = format!("RETROWEB-RETURN-{nonce:X}");
    #[cfg(feature = "dosemu-doors")]
    {
        let runtime = companion_path.parent().ok_or_else(|| anyhow::anyhow!("invalid DOSEMU2 companion path"))?;
        let runtime = fs::canonicalize(runtime)?;
        let local = stage.join("local");
        fs::create_dir_all(local.join("drive_c"))?;
        let boot = stage.join("boot.img");
        fs::copy(runtime.join("freedos.img"), &boot)?;
        // Arguments enter a DOS batch file, not a shell. Restrict metacharacters
        // and line length so the manifest cannot inject commands.
        // CALL is essential: without it a nested batch replaces RWDOOR.BAT
        // and the return marker (and subsequent boot shutdown) is skipped.
        let mut line = if executable_name.to_ascii_uppercase().ends_with(".BAT") {
            format!("call {executable_name}")
        } else { executable_name.to_owned() };
        for arg in &door.arguments {
            let arg = expand_node(arg, node, &door.drop_file);
            if arg.is_empty() || !arg.bytes().all(|b| b.is_ascii_alphanumeric() || b"/_-.:=\\\\".contains(&b)) {
                anyhow::bail!("unsupported DOS door argument: {arg:?}");
            }
            line.push(' ');
            line.push_str(&arg);
        }
        if line.len() > 120 { anyhow::bail!("DOS command line is too long"); }
        let batch = game_stage.join("RWDOOR.BAT");
        for entry in fs::read_dir(&game_stage)? {
            let name = entry?.file_name();
            if matches!(name.to_string_lossy().to_ascii_uppercase().as_str(), "RWDOOR.BAT" | "RWEXIT.OK") {
                anyhow::bail!("door already contains reserved {}", name.to_string_lossy());
            }
        }
        // This marker is written by DOS only after the door program returns to
        // the batch file. It is generated per session and is never copied back.
        let switch = if door.multi_user { "E:\r\nCD \\\r\n" } else { "" };
        fs::write(&batch, format!("@echo off\r\n{switch}{line}\r\nC:\r\nCD \\\r\necho {completion_token}>RWEXIT.OK\r\n"))?;
        command.env_remove("RETROWEB_MFS_BROKER_PORT").env_remove("RETROWEB_MFS_BROKER_TOKEN");
        let mut guest_config = format!("serial {{ com 1 device 'tcp:127.0.0.1:{port}' pseudo }} lfn_support off");
        if door.multi_user {
            // Appended directory disk E: is redirected by DOSEMU's MFS.
            // Canonical path is identical in each VM: MFS lock keys must match.
            let shared = shared_guest_path(&src)?;
            // Old companions ignore the broker environment. Refuse them before
            // any shared game is mounted, rather than silently losing locking.
            let marker = b"RETROWEB_MFS_BROKER_PORT";
            if !fs::read(&companion_path)?.windows(marker.len()).any(|w| w == marker) {
                anyhow::bail!("shared doors require the updated DOSEMU2 companion; rebuild with tools/dosemu/build-ape.sh --force");
            }
            let (port, token) = lock_broker()?;
            // DOSEMU's option parser retains only the last -I string.
            // Keep the shared disk and COM1 configuration in the same argument.
            guest_config.push_str(&format!(" disk {{ directory \"{shared}\" }}"));
            command.env("RETROWEB_MFS_BROKER_PORT", port.to_string())
                .env("RETROWEB_MFS_BROKER_TOKEN", token);
        }
        let log = fs::File::create(stage.join("dosemu.log"))?;
        command.current_dir(&stage)
            .arg("--Fcmddir").arg(runtime.join("commands"))
            .arg("--Flibdir").arg(runtime.join("etc"))
            .arg("--Flocal_dir").arg(&local)
            .arg("--Fdrive_c").arg(&game_stage)
            .arg("-o").arg(stage.join("boot.log"))
            .arg("-n").arg(format!("-A{}", boot.display())).arg("-ks")
            .arg("-I").arg(guest_config)
            .env("RETROWEB_DOSEMU_GUARD_PORT", guard_listener.local_addr()?.port().to_string())
            .stdin(Stdio::null()).stdout(Stdio::from(log.try_clone()?)).stderr(Stdio::from(log));
    }
    #[cfg(not(feature = "dosemu-doors"))]
    {
        command.current_dir(&stage);
        command.arg("--headless").arg(format!("--com1=tcp:127.0.0.1:{port}"))
            .arg(game_stage.join(executable_name)).args(&door.arguments)
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::inherit());
    }
    tracing::info!(game = %src.display(), executable = %executable.display(),
        shared = door.multi_user, node, runtime = %stage.display(),
        emulator = %Path::new(&emulator).display(), "starting DOS door emulator");
    let mut child = KillChild(command.spawn()?);
    // Preserve the staged game and emulator logs if any unexpected error occurs.
    cleanup.keep = true;
    let start = Instant::now();
    // Before COM1 opens, the guest has no session to recover. KillChild
    // drops before CleanDir, so Windows has released its open files.
    #[cfg(feature = "dosemu-doors")]
    let _parent_guard = loop {
        if s.stop.load(Ordering::Acquire) || s.port.disconnected() || s.timed_out() {
            cleanup.keep = false;
            return Ok(false);
        }
        if let Some(status) = child.0.try_wait()? { anyhow::bail!("emulator exited before parent guard connection ({status}); staged files: {}", stage.display()); }
        match guard_listener.accept() {
            Ok((stream, _)) => break stream,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                if start.elapsed() > Duration::from_secs(15) { anyhow::bail!("emulator did not connect parent guard; staged files: {}", stage.display()); }
                std::thread::park_timeout(Duration::from_millis(20));
            }
            Err(e) => return Err(e.into()),
        }
    };
    tracing::info!(runtime = %stage.display(), "DOS door parent guard connected");
    let (mut socket, _) = loop {
        if s.stop.load(Ordering::Acquire) || s.port.disconnected() || s.timed_out() {
            cleanup.keep = false;
            return Ok(false);
        }
        if let Some(status) = child.0.try_wait()? { anyhow::bail!("emulator exited before serial connection ({status}); staged files: {}", stage.display()); }
        match listener.accept() {
            Ok(v) => break v,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                if start.elapsed() > Duration::from_secs(15) { anyhow::bail!("emulator did not connect virtual COM1"); }
                std::thread::park_timeout(Duration::from_millis(20));
            }
            Err(e) => return Err(e.into()),
        }
    };
    tracing::info!(runtime = %stage.display(), "DOS door COM1 connected");
    socket.set_nodelay(true)?;
    socket.set_write_timeout(Some(Duration::from_secs(2)))?;
    let mut reader = socket.try_clone()?;
    reader.set_read_timeout(Some(Duration::from_millis(250)))?;
    let mut port_writer = s.port.try_clone_modem_port()?;
    let output = std::thread::spawn(move || -> io::Result<()> {
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => return Ok(()),
                Ok(n) => { port_writer.write_all(&buf[..n])?; port_writer.flush()?; }
                Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => continue,
                Err(e) => return Err(e),
            }
        }
    });
    let mut exited = false;
    let mut io_error = None;
    let mut caller_left = false;
    let mut output_closed_at: Option<Instant> = None;
    let mut output_stalled_exit = false;
    loop {
        let next = s.byte_until(|| {
            if child.0.try_wait()?.is_some() { exited = true; return Ok(true); }
            // A lost COM1 connection must not leave the caller stranded while
            // a broken emulator continues running. Allow normal DOS shutdown a
            // short grace period after EOF before treating this as an error.
            if output.is_finished() {
                let since = output_closed_at.get_or_insert_with(Instant::now);
                if since.elapsed() >= Duration::from_secs(5) {
                    output_stalled_exit = true;
                    return Ok(true);
                }
            }
            Ok(false)
        });
        match next {
            Ok(Some(b)) => {
                if let Err(e) = socket.write_all(&[b]) { io_error = Some(e); break; }
                // Prototype pacing protects the emulator's small UART FIFO from pasted bursts.
                std::thread::park_timeout(Duration::from_millis(12));
            }
            Ok(None) => {
                caller_left = s.port.disconnected() || s.stop.load(Ordering::Acquire) || s.timed_out();
                break;
            }
            // Only classify errors from the caller here. A broken write
            // to the emulator socket above is still a door failure.
            Err(e) if s.port.disconnected() || matches!(e.kind(),
                io::ErrorKind::ConnectionAborted | io::ErrorKind::ConnectionReset |
                io::ErrorKind::BrokenPipe | io::ErrorKind::UnexpectedEof) => {
                caller_left = true;
                break;
            }
            Err(e) => { io_error = Some(e); break; }
        }
    }
    if !exited { let _ = child.0.kill(); }
    let status = child.0.wait()?;
    // Give the reader a moment to drain final serial output, but do not wait
    // forever for a peer that failed to close. Shutdown also wakes a blocked read.
    let drain_start = Instant::now();
    while !output.is_finished() && drain_start.elapsed() < Duration::from_secs(2) {
        std::thread::park_timeout(Duration::from_millis(20));
    }
    if !output.is_finished() { let _ = socket.shutdown(std::net::Shutdown::Both); }
    drop(socket);
    match output.join() { Ok(Ok(())) => {}, Ok(Err(_)) if caller_left => {}, Ok(Err(e)) => tracing::warn!(%e, "door output failed"), Err(_) => tracing::warn!("door output thread panicked") }
    // Persist game-owned files; generated batch, completion marker, drop files
    // and manifest never overwrite originals. Keep generated files in a retained
    // failure directory so the operator can inspect what happened.
    #[cfg(feature = "dosemu-doors")]
    let windows_return_evidence = if exited && status.code() == Some(1) &&
        (crate::ape_net::is_windows_host() || std::env::var_os("RETROWEB_TEST_WINDOWS_EXIT_EVIDENCE").is_some()) {
        match normal_return_evidence(&game_stage, &stage, &completion_token) {
            Ok(found) => found,
            Err(e) => { tracing::warn!(%e, path=%stage.display(), "could not check door completion evidence"); false }
        }
    } else { false };
    #[cfg(feature = "dosemu-doors")]
    if !door.multi_user { copy_tree_inner(&game_stage, &src, &mut (256 * 1024 * 1024), true)?; }
    #[cfg(not(feature = "dosemu-doors"))]
    if !door.multi_user { copy_tree(&game_stage, &src, &mut (256 * 1024 * 1024))?; }
    if caller_left {
        // Copy-back above must succeed before discarding a legacy stage.
        tracing::info!(node, "DOS door ended with caller session");
        cleanup.keep = false;
        return Ok(false);
    }
    if let Some(err) = io_error { anyhow::bail!("door serial input failed: {err}; staged files: {}", stage.display()); }
    if output_stalled_exit { anyhow::bail!("door COM1 disconnected but emulator did not exit; staged files: {}", stage.display()); }
    if exited && !status.success() {
        #[cfg(feature = "dosemu-doors")]
        if windows_return_evidence {
            tracing::warn!(%status, path=%stage.display(), "emulator returned status 1 after DOS door returned and EXITEMU shutdown was requested; accepting completed session");
        } else {
            anyhow::bail!("door emulator exited with failure ({status}); staged files: {}", stage.display());
        }
        #[cfg(not(feature = "dosemu-doors"))]
        anyhow::bail!("door emulator exited with failure ({status}); staged files: {}", stage.display());
    }
    cleanup.keep = false;
    Ok(exited)
}

#[cfg(test)]
mod copy_tests {
    use super::*;
    #[test]
    fn legacy_doors_are_exclusive_and_shared_doors_can_overlap() {
        let p = Path::new("lease-test");
        let a = DoorLease::acquire(p, false).unwrap();
        assert!(DoorLease::acquire(p, false).is_none());
        assert!(DoorLease::acquire(p, true).is_none());
        drop(a);
        let b = DoorLease::acquire(p, true).unwrap();
        let c = DoorLease::acquire(p, true).unwrap();
        assert!(DoorLease::acquire(p, false).is_none());
        drop(b); drop(c);
        assert!(DoorLease::acquire(p, false).is_some());
    }
    #[test]
    fn manifest_and_executable_use_dos_case_matching() {
        let root = std::env::temp_dir().join(format!("retroweb-case-test-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("DOOR.TOML"), "name='test'\nexecutable='TEST.COM'\n").unwrap();
        fs::write(root.join("test.com"), b"test").unwrap();
        let door = read_door(&root).unwrap();
        assert_eq!(dos_regular_file(&root, &door.executable).unwrap(), root.join("test.com"));
        // Only case-sensitive filesystems can have this ambiguous pair.
        if !root.join("TEST.COM").exists() {
            fs::write(root.join("TEST.COM"), b"other").unwrap();
            assert!(read_door(&root).is_err());
        }
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn node_configs_and_drop_files_are_distinct() {
        let root = std::env::temp_dir().join(format!("retroweb-nodes-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir_all(&root).unwrap();
        let door: Door = toml::from_str("name='test'\nexecutable='TEST.COM'\nmulti_user=true\n[node_files]\n'NODE{node}.DAT'='NODE.TPL'").unwrap();
        fs::write(root.join("node.tpl"), b"node {node}\r\n{dropfile}\r\n").unwrap();
        prepare_node_files(&root, &door, 1).unwrap();
        prepare_node_files(&root, &door, 2).unwrap();
        assert_eq!(fs::read_to_string(root.join("NODE2.DAT")).unwrap(), "node 2\r\nC:\\DOOR.SYS\r\n");
        fs::write(root.join("NODE2.DAT"), b"operator settings").unwrap();
        prepare_node_files(&root, &door, 2).unwrap();
        assert_eq!(fs::read(root.join("NODE2.DAT")).unwrap(), b"operator settings");
        dropfiles(&root, "Test", 9600, "DOOR.SYS", 2, 7).unwrap();
        let drop = fs::read_to_string(root.join("DOOR.SYS")).unwrap();
        assert_eq!(drop.lines().nth(3), Some("2"));
        assert_eq!(drop.lines().nth(25), Some("7"));
        fs::remove_dir_all(root).unwrap();
    }
    #[cfg(feature = "dosemu-doors")]
    #[test]
    fn status_one_requires_return_marker_and_exitemu_trace() {
        let root = std::env::temp_dir().join(format!("retroweb-exit-evidence-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let game = root.join("game"); fs::create_dir_all(&game).unwrap();
        let token = "RETROWEB-RETURN-1234";
        fs::write(root.join("boot.log"), b"DOS termination requested\nleavedos(do_doshelper:65|0) called - shutting down\n").unwrap();
        assert!(!normal_return_evidence(&game, &root, token).unwrap());
        fs::write(game.join("rwexit.ok"), b"RETROWEB-RETURN-WRONG\r\n").unwrap();
        assert!(!normal_return_evidence(&game, &root, token).unwrap());
        fs::write(game.join("rwexit.ok"), format!("{token}\r\n")).unwrap();
        assert!(normal_return_evidence(&game, &root, token).unwrap());
        fs::write(root.join("boot.log"), b"DOS termination requested\nleavedos(do_doshelper:65|0) called - shutting down\nleavedos called recursively\n").unwrap();
        assert!(!normal_return_evidence(&game, &root, token).unwrap());
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn portable_stage_cleanup_removes_nested_files() {
        let root = std::env::temp_dir().join(format!("retroweb-cleanup-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir_all(root.join("game/subdir")).unwrap();
        fs::create_dir_all(root.join("local/drive_c")).unwrap();
        fs::write(root.join("game/subdir/save.dat"), b"copy already saved").unwrap();
        fs::write(root.join("boot.img"), b"boot").unwrap();
        remove_stage_portable(&root).unwrap();
        assert!(!root.exists());
        remove_stage_portable(&root).unwrap();
    }
    #[cfg(unix)]
    #[test]
    fn portable_cleanup_refuses_symlinks() {
        use std::os::unix::fs::symlink;
        let root = std::env::temp_dir().join(format!("retroweb-cleanup-link-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let stage = root.join("stage");
        fs::create_dir_all(&stage).unwrap(); fs::write(root.join("outside"), b"preserve").unwrap();
        symlink(root.join("outside"), stage.join("link")).unwrap();
        assert!(remove_stage_portable(&stage).is_err());
        assert_eq!(fs::read(root.join("outside")).unwrap(), b"preserve");
        fs::remove_file(stage.join("link")).unwrap();
        remove_stage_portable(&stage).unwrap(); fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn dos_names_update_existing_case_without_duplicates() {
        let root = std::env::temp_dir().join(format!("retroweb-copy-test-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let from = root.join("from"); let to = root.join("to");
        fs::create_dir_all(&from).unwrap(); fs::create_dir_all(&to).unwrap();
        fs::write(from.join("player.dat"), b"new").unwrap(); fs::write(to.join("PLAYER.DAT"), b"old").unwrap();
        copy_tree_inner(&from, &to, &mut 1024, true).unwrap();
        assert_eq!(fs::read(to.join("PLAYER.DAT")).unwrap(), b"new");
        assert_eq!(fs::read_dir(&to).unwrap().count(), 1);
        fs::remove_dir_all(root).unwrap();
    }
    #[cfg(unix)]
    #[test]
    fn rejects_destination_symlinks() {
        use std::os::unix::fs::symlink;
        let root = std::env::temp_dir().join(format!("retroweb-link-test-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let from = root.join("from"); let to = root.join("to");
        fs::create_dir_all(&from).unwrap(); fs::create_dir_all(&to).unwrap();
        fs::write(from.join("player.dat"), b"new").unwrap(); fs::write(root.join("outside"), b"old").unwrap();
        symlink(root.join("outside"), to.join("PLAYER.DAT")).unwrap();
        assert!(copy_tree_inner(&from, &to, &mut 1024, true).is_err());
        assert_eq!(fs::read(root.join("outside")).unwrap(), b"old");
        fs::remove_dir_all(root).unwrap();
    }
}
