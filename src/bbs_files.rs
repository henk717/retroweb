//! File vault with XMODEM downloads and quarantined XMODEM-CRC uploads.
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use super::Session;

const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
const SOH: u8 = 0x01;
const EOT: u8 = 0x04;
const ACK: u8 = 0x06;
const NAK: u8 = 0x15;
const CAN: u8 = 0x18;

fn crc16(bytes: &[u8]) -> u16 {
    let mut crc = 0u16;
    for byte in bytes {
        crc ^= u16::from(*byte) << 8;
        for _ in 0..8 { crc = if crc & 0x8000 != 0 { (crc << 1) ^ 0x1021 } else { crc << 1 }; }
    }
    crc
}

fn receive(s: &mut Session<'_>, timeout: Duration) -> io::Result<Option<u8>> {
    let until = Instant::now() + timeout;
    s.byte_until(|| Ok(Instant::now() >= until))
}

fn send_file(s: &mut Session<'_>, mut input: fs::File) -> io::Result<bool> {
    // Accept both the original checksum and XMODEM-CRC receivers.
    let mut crc = false;
    let mut start = false;
    let deadline = Instant::now() + Duration::from_secs(45);
    while Instant::now() < deadline {
        match receive(s, Duration::from_secs(10))? {
            Some(b'C') => { crc = true; start = true; break; }
            Some(NAK) => { start = true; break; }
            Some(CAN) => return Ok(false),
            None if s.timed_out() || s.stop.load(std::sync::atomic::Ordering::Acquire) => return Ok(false),
            _ => {},
        }
    }
    if !start { return Ok(false); }
    let mut number = 1u8;
    loop {
        let mut data = [0x1au8; 128];
        let mut count = 0;
        while count < data.len() {
            let n = input.read(&mut data[count..])?;
            if n == 0 { break; }
            count += n;
        }
        if count == 0 { break; }
        let mut frame = Vec::with_capacity(133);
        frame.extend_from_slice(&[SOH, number, !number]);
        frame.extend_from_slice(&data);
        if crc { frame.extend_from_slice(&crc16(&data).to_be_bytes()); }
        else { frame.push(data.iter().fold(0u8, |sum,b| sum.wrapping_add(*b))); }
        let mut accepted = false;
        for _ in 0..10 {
            s.port.write_all(&frame)?; s.port.flush()?;
            match receive(s, Duration::from_secs(10))? {
                Some(ACK) => { accepted = true; break; }
                Some(CAN) => return Ok(false),
                None if s.timed_out() || s.stop.load(std::sync::atomic::Ordering::Acquire) => return Ok(false),
                _ => {},
            }
        }
        if !accepted { s.port.write_all(&[CAN, CAN])?; s.port.flush()?; return Ok(false); }
        number = number.wrapping_add(1);
    }
    for _ in 0..10 {
        s.port.write_all(&[EOT])?; s.port.flush()?;
        match receive(s, Duration::from_secs(10))? {
            Some(ACK) => return Ok(true),
            Some(CAN) => return Ok(false),
            None if s.timed_out() || s.stop.load(std::sync::atomic::Ordering::Acquire) => return Ok(false),
            _ => {},
        }
    }
    Ok(false)
}

// Binary transfer input bypasses the BBS +++ command detector: every byte,
// including an arbitrary run of pluses, is part of the XMODEM frame.
fn raw_byte(s: &mut Session<'_>, timeout: Duration) -> io::Result<Option<u8>> {
    let end=Instant::now()+timeout;
    loop {
        if s.stop.load(std::sync::atomic::Ordering::Acquire) || s.timed_out() || Instant::now()>=end {return Ok(None)}
        if let Some(b)=s.ready.pop_front(){s.last_input=Instant::now();return Ok(Some(b))}
        let mut b=[0];match s.port.read(&mut b) {
            Ok(0)=>std::thread::park_timeout(Duration::from_millis(5)),
            Ok(_)=>{s.last_input=Instant::now();return Ok(Some(b[0]));},
            Err(e) if matches!(e.kind(),io::ErrorKind::TimedOut|io::ErrorKind::Interrupted|io::ErrorKind::WouldBlock)=>{},
            Err(e)=>return Err(e),
        }
    }
}
fn valid_filename(name:&str)->bool {
    if name.is_empty() || name.len()>64 || name.starts_with('.') || name.ends_with('.') ||
       !name.bytes().all(|b|b.is_ascii_alphanumeric() || matches!(b,b'.'|b'_'|b'-')) {return false}
    let stem=name.split('.').next().unwrap_or("").to_ascii_uppercase();
    !matches!(stem.as_str(),"CON"|"PRN"|"AUX"|"NUL"|"COM1"|"COM2"|"COM3"|"COM4"|"COM5"|"COM6"|"COM7"|"COM8"|"COM9"|"LPT1"|"LPT2"|"LPT3"|"LPT4"|"LPT5"|"LPT6"|"LPT7"|"LPT8"|"LPT9")
}
fn receive_file(s:&mut Session<'_>, out:&mut fs::File, size:u64)->io::Result<bool> {
    let mut expected=1u8;let mut written=0u64;let mut failures=0;
    s.port.write_all(b"C")?;s.port.flush()?;
    while failures<10 {
        let Some(first)=raw_byte(s,Duration::from_secs(10))? else {
            failures+=1;s.port.write_all(if expected==1 {b"C"} else {&[NAK]})?;s.port.flush()?;continue;
        };
        if first==CAN {return Ok(false)}
        if first==EOT {
            if written!=size {s.port.write_all(&[CAN,CAN])?;s.port.flush()?;return Ok(false)}
            s.port.write_all(&[ACK])?;s.port.flush()?;return Ok(true)
        }
        if first!=SOH {if first!=b'\r' && first!=b'\n' {failures+=1;}continue;}
        let mut packet=[0u8;132];let mut complete=true;
        for b in &mut packet {match raw_byte(s,Duration::from_secs(10))? {Some(x)=>*b=x,None=>{complete=false;break;}}}
        if !complete { failures+=1;s.port.write_all(&[NAK])?;s.port.flush()?;continue; }
        let n=packet[0];let data=&packet[2..130];let crc=u16::from_be_bytes([packet[130],packet[131]]);
        if packet[1]!=!n || crc16(data)!=crc {failures+=1;s.port.write_all(&[NAK])?;s.port.flush()?;continue;}
        if n==expected {
            if written>=size {s.port.write_all(&[CAN,CAN])?;s.port.flush()?;return Ok(false)}
            let take=(size-written).min(128) as usize;out.write_all(&data[..take])?;written+=take as u64;
            expected=expected.wrapping_add(1);failures=0;
        } else if n!=expected.wrapping_sub(1) {failures+=1;s.port.write_all(&[NAK])?;s.port.flush()?;continue;}
        s.port.write_all(&[ACK])?;s.port.flush()?;
    }
    s.port.write_all(&[CAN,CAN])?;s.port.flush()?;Ok(false)
}
fn upload(s:&mut Session<'_>, board:&Path, rip:bool)->io::Result<(bool,bool)> {
    let desktop=rip && s.rip_theme==super::RipTheme::Desktop;
    if desktop {super::desktop_input(s,"UPLOAD / SYSOP REVIEW","Uploads await sysop review. Enter the filename:","Filename (letters, digits, dot, dash, underscore): ")?;}
    else {if rip {super::rip_toolbar(s,"UPLOAD / SYSOP REVIEW",&[])?;}s.output("\r\nUploads are held for sysop review; they are not public.\r\nFilename (letters, digits, dot, dash, underscore): ")?;}
    let Some(name)=(if desktop {s.form_line(64)?} else {s.line(64)?}) else{return Ok((false,false))};
    if desktop && (name.is_empty() || name=="~") {return Ok((true,false));}
    if !valid_filename(&name) {s.output("Invalid filename.\r\n")?;return Ok((true,true));}
    if desktop {super::desktop_input(s,"UPLOAD / SIZE","Enter the exact file size in bytes:","Exact byte size (1-16777216): ")?;} else {s.output("Exact byte size (1-16777216): ")?;}
    let Some(size)=(if desktop {s.form_line(10)?} else {s.line(10)?}) else{return Ok((false,false))};
    if desktop && (size.is_empty() || size=="~") {return Ok((true,false));}
    let Some(size)=size.parse::<u64>().ok().filter(|n|*n>0 && *n<=MAX_FILE_BYTES) else {s.output("Invalid size.\r\n")?;return Ok((true,true));};
    // Reserve the review area's quota for one transfer at a time. Never block
    // another session waiting for a slow upload.
    static UPLOAD: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let Ok(_upload) = UPLOAD.try_lock() else {
        s.output("Another upload is in progress. Please try again later.\r\n")?;
        return Ok((true,true));
    };
    let pending=board.join("uploads-pending");fs::create_dir_all(&pending)?;
    let mut pending_bytes=0u64; let mut pending_count=0usize;
    for entry in fs::read_dir(&pending)? {
        let entry=entry?;if entry.file_type()?.is_file() {pending_bytes=pending_bytes.saturating_add(entry.metadata()?.len());pending_count+=1;}
    }
    if pending_count>=100 || pending_bytes.saturating_add(size)>256*1024*1024 {s.output("Upload review area is full; contact the sysop.\r\n")?;return Ok((true,true));}
    let dest=pending.join(&name);
    if dest.exists() || board.join("files").join(&name).exists() {s.output("A file with that name already exists.\r\n")?;return Ok((true,true));}
    // An unguessable name is not needed for the reserved upload writer, but
    // create_new ensures existing operator files are never overwritten.
    let temp=pending.join(format!(".{name}.part"));
    let mut out=match fs::OpenOptions::new().write(true).create_new(true).open(&temp) {
        Ok(f)=>f,Err(e) if e.kind()==io::ErrorKind::AlreadyExists=>{s.output("Upload is already in progress or needs sysop cleanup.\r\n")?;return Ok((true,true));},Err(e)=>return Err(e)
    };
    if rip {super::rip_text_mode(s)?;}
    s.output("\r\nStart XMODEM CRC SEND now. Ctrl-X cancels.\r\n")?;
    let result=receive_file(s,&mut out,size);if result.as_ref().is_ok_and(|v|*v) {out.sync_all()?;}drop(out);
    match result {
        Ok(true)=>{
            // Never replace a destination even if it appeared during transfer.
            if dest.exists() {let _=fs::remove_file(&temp);s.output("Upload name already exists; cancelled.\r\n")?;}
            else if let Err(e)=fs::rename(&temp,&dest) {let _=fs::remove_file(&temp);return Err(e)}
            else {s.output("\r\nUpload complete; awaiting sysop review.\r\n")?;}
        }
        Ok(false)=>{let _=fs::remove_file(&temp);s.output("\r\nUpload cancelled, incomplete, or timed out.\r\n")?;},
        Err(e)=>{let _=fs::remove_file(&temp);return Err(e);}
    }
    Ok((!s.stop.load(std::sync::atomic::Ordering::Acquire) && !s.timed_out(),true))
}

fn list(root: &Path) -> io::Result<Vec<(String, PathBuf, u64)>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if !kind.is_file() || kind.is_symlink() { continue; }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else { continue; };
        if name.is_empty() || name.len() > 64 || !name.bytes().all(|b| (32..=126).contains(&b)) { continue; }
        let size = entry.metadata()?.len();
        if size <= MAX_FILE_BYTES { files.push((name, entry.path(), size)); }
    }
    files.sort_by(|a,b| a.0.to_ascii_lowercase().cmp(&b.0.to_ascii_lowercase()).then_with(|| a.0.cmp(&b.0)));
    files.truncate(99);
    Ok(files)
}

// Returns (still connected, show a result/pause).  Choosing Back returns
// directly to the main menu rather than requiring a second confirmation.
pub(super) fn menu(s: &mut Session<'_>, root: &Path, rip: bool) -> io::Result<(bool, bool)> {
    let board = root.join("bbs");
    let root = board.join("files");
    let files = match list(&root) { Ok(files) => files, Err(_) => { s.output("File vault unavailable.\r\n")?; return Ok((true,true)); } };
    let choice=if rip && s.rip_theme==super::RipTheme::Desktop {
        let mut page=0usize;
        loop {
            let total=files.len().max(1).div_ceil(5);let start=page*5;
            let title=format!("FILE VAULT - PAGE {}/{}",page+1,total);
            let rows:Vec<(String,String)>=files.iter().enumerate().skip(start).take(5).map(|(i,(name,_,size))| (format!("[{}] {}  ({} bytes)",i+1,super::gui_label(name,43),size),(i+1).to_string())).collect();
            super::desktop_list(s,&title,&[("[P] PREV","P"),("[N] NEXT","N"),("[U] UPLOAD","U"),("[0] CLOSE","0")],&rows,"No files available.","Select file number, U=upload, 0=back: ")?;
            let Some(c)=s.line(3)? else{return Ok((false,false))};
            match c.to_ascii_uppercase().as_str(){"P" if page>0=>{page-=1;continue},"N" if page+1<total=>{page+=1;continue},"P"|"N"=>continue,_=>break c}
        }
    } else {
        if rip {
            let labels: Vec<String> = (1..=files.len().min(7)).map(|i| format!("[{i}] FILE {i}")).chain(["[U] UPLOAD".to_owned(),"[0] BACK".to_owned()]).collect();
            let commands: Vec<String> = (1..=files.len().min(7)).map(|i| i.to_string()).chain(["U".to_owned(),"0".to_owned()]).collect();
            let choices: Vec<(&str,&str)> = labels.iter().zip(&commands).map(|(a,b)| (a.as_str(), b.as_str())).collect();
            super::rip_toolbar(s, "FILE VAULT / XMODEM", &choices)?;
        }
        s.output("\r\n--- FILE VAULT / XMODEM --------------------------------\r\n")?;
        if files.is_empty() { s.output("No files available.\r\n")?; }
        for (i, (name, _, size)) in files.iter().enumerate() { s.output(&format!("[{:2}] {:<40} {:>9} bytes\r\n", i+1, name, size))?; }
        s.output("Select file number, U=upload, 0=back: ")?;
        let Some(c)=s.line(3)? else {return Ok((false,false))}; c
    };
    if choice.eq_ignore_ascii_case("U") { return upload(s,&board,rip); }
    if choice.is_empty() || choice == "0" { return Ok((true,false)); }
    let Some(index) = choice.parse::<usize>().ok().and_then(|n| n.checked_sub(1)) else { s.output("No such file.\r\n")?; return Ok((true,true)); };
    let Some((name,path,_)) = files.get(index) else { s.output("No such file.\r\n")?; return Ok((true,true)); };
    if fs::symlink_metadata(path).map(|m| !m.file_type().is_file() || m.len() > MAX_FILE_BYTES).unwrap_or(true) {
        s.output("File is no longer available.\r\n")?; return Ok((true,true));
    }
    let Ok(file) = fs::File::open(path) else { s.output("File is no longer available.\r\n")?; return Ok((true,true)); };
    if rip { super::rip_text_mode(s)?; }
    s.output(&format!("\r\nSending {name}. Start XMODEM receive now. Ctrl-X cancels.\r\n"))?;
    let result = send_file(s, file)?;
    if rip { super::rip_toolbar(s, "FILE VAULT", &[("[0] BACK", "0")])?; }
    s.output(if result { "\r\nTransfer complete.\r\n" } else { "\r\nTransfer cancelled or timed out.\r\n" })?;
    Ok((!s.stop.load(std::sync::atomic::Ordering::Acquire) && !s.timed_out(), true))
}

#[cfg(test)]
mod tests {
    #[test] fn xmodem_crc_vector() { assert_eq!(super::crc16(b"123456789"), 0x31c3); }
}
