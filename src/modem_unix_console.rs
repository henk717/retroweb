//! Interactive host programs on a real Unix pseudo-terminal.
use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::FromRawFd;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use anyhow::{Context, Result};
use crate::modem_console_encoding::{serial_to_utf8, Utf8ToSerial};
use crate::modem_runtime::ModemPort;

pub(crate) fn run(port: &mut dyn ModemPort, command: &str, number: &str, _baud: u32, stop: &AtomicBool) -> Result<()> {
    let (mut m, mut s) = (-1, -1);
    let size = libc::winsize { ws_row: 25, ws_col: 80, ws_xpixel: 0, ws_ypixel: 0 };
    if unsafe { libc::openpty(&mut m, &mut s, std::ptr::null_mut(), std::ptr::null(), &size) } != 0 {
        return Err(io::Error::last_os_error()).context("opening host pseudo-terminal");
    }
    let mut master = unsafe { File::from_raw_fd(m) };
    let slave = unsafe { File::from_raw_fd(s) };
    let flags = unsafe { libc::fcntl(m, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(m, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error()).context("configuring host pseudo-terminal");
    }
    let mut cmd = Command::new("/bin/sh");
    cmd.arg("-c").arg(command).env("RETROWEB_DIAL_NUMBER", number).env("TERM", "ansi")
        .stdin(Stdio::from(slave.try_clone()?)).stdout(Stdio::from(slave.try_clone()?)).stderr(Stdio::from(slave));
    unsafe { cmd.pre_exec(|| {
        if libc::setsid() < 0 { return Err(io::Error::last_os_error()); }
        if libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 { return Err(io::Error::last_os_error()); }
        Ok(())
    }); }
    let mut child = cmd.spawn().context("starting console program")?;
    let group = child.id() as i32;
    let result = (|| -> Result<()> {
        let connect = port.connect_reply(); port.write_all(connect.as_bytes())?;
        port.flush()?;
        let mut decoder = Utf8ToSerial::default();
        let mut pending = VecDeque::new();
        let mut buffer = [0u8; 4096];
        let mut ended_at: Option<Instant> = None;
        loop {
            if stop.load(Ordering::Acquire) { break; }
            loop {
                match master.read(&mut buffer) {
                    Ok(0) => { ended_at.get_or_insert_with(Instant::now); break; }
                    Ok(n) => { let out = decoder.feed(&buffer[..n]); if !out.is_empty() { port.write_all(&out)?; } }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    // Linux returns EIO after the last slave closes.
                    Err(e) if e.raw_os_error() == Some(libc::EIO) => { ended_at.get_or_insert_with(Instant::now); break; }
                    Err(e) => return Err(e.into()),
                }
            }
            if child.try_wait()?.is_some() { ended_at.get_or_insert_with(Instant::now); }
            if let Some(ended) = ended_at { if ended.elapsed() >= Duration::from_millis(250) { break; } }
            if !pending.is_empty() {
                let (chunk, _) = pending.as_slices();
                match master.write(chunk) {
                    Ok(n) => { pending.drain(..n); }
                    Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => {},
                    Err(e) if e.raw_os_error() == Some(libc::EIO) => {},
                    Err(e) => return Err(e.into()),
                }
            }
            // Limit input buffering and apply backpressure rather than dropping keystrokes.
            if ended_at.is_none() && pending.len() < 65536 {
                match port.read(&mut buffer) {
                    Ok(0) => std::thread::park_timeout(Duration::from_millis(5)),
                    Ok(n) => pending.extend(serial_to_utf8(&buffer[..n])),
                    Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => {},
                    Err(e) => return Err(e.into()),
                }
            } else { std::thread::park_timeout(Duration::from_millis(5)); }
        }
        Ok(())
    })();
    // Kill the session's process group, including descendants, before waiting.
    unsafe { libc::kill(-group, libc::SIGHUP); }
    if child.try_wait()?.is_none() {
        unsafe { libc::kill(-group, libc::SIGKILL); }
        let _ = child.kill();
    }
    let _ = child.wait();
    result?;
    if !stop.load(Ordering::Acquire) { port.write_all(b"\r\nNO CARRIER\r\n")?; port.flush()?; }
    Ok(())
}
