//! Private process mode for the linked DOS engine. No tokio/server services
//! are started in this child; the parent retains sole ownership of the modem.
use anyhow::{anyhow, Context, Result};
use std::ffi::{c_char, CString};
use std::io::Read;
use std::net::{Ipv4Addr, SocketAddrV4, TcpStream};
use std::time::Duration;

unsafe extern "C" {
    fn retroweb_fador_run(argc: i32, argv: *mut *mut c_char) -> i32;
}

pub fn maybe_run() -> Result<Option<i32>> {
    let mut args = std::env::args_os();
    let _program = args.next();
    if args.next().as_deref() != Some(std::ffi::OsStr::new("--internal-dos-door")) {
        return Ok(None);
    }
    let port: u16 = args.next().ok_or_else(|| anyhow!("missing door parent guard"))?
        .to_str().ok_or_else(|| anyhow!("invalid guard port"))?.parse()?;
    if port == 0 { return Err(anyhow!("invalid guard port")); }
    let address = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port).into();
    let mut guard = TcpStream::connect_timeout(&address, Duration::from_secs(5))
        .context("connect door parent guard")?;
    // EOF means the server died or closed the guard; do not leave the guest
    // running after its modem owner is gone. No probe bytes enter COM1.
    std::thread::Builder::new().name("door-parent-watch".into()).spawn(move || {
        let mut b = [0u8; 1];
        loop {
            match guard.read(&mut b) {
                Ok(0) | Err(_) => std::process::exit(1),
                Ok(_) => continue,
            }
        }
    })?;
    let mut values = vec![CString::new("fador")?];
    for arg in args {
        let s = arg.to_str().ok_or_else(|| anyhow!("door path or argument is not UTF-8"))?;
        values.push(CString::new(s).context("NUL in door argument")?);
    }
    let argc = values.len() as i32;
    let mut pointers: Vec<*mut c_char> = values.iter().map(|s| s.as_ptr() as *mut c_char).collect();
    pointers.push(std::ptr::null_mut());
    // SAFETY: C strings and argv remain alive for the entire emulator call.
    let status = unsafe { retroweb_fador_run(argc, pointers.as_mut_ptr()) };
    Ok(Some(status))
}
