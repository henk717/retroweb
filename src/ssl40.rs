//! Isolated, client-facing SSLv3 export compatibility bridge.
//! The old library has no networking of its own; all I/O goes through bounded
//! Tokio buffers. Its symbols are prefixed at build time, so it cannot replace
//! the modern upstream TLS stack. Never use this for sensitive traffic.
use std::ffi::{c_char, c_int, c_void, CStr};
use std::io;
use std::sync::Mutex;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::net::TcpStream;

static OLD_SSL_LOCK: Mutex<()> = Mutex::new(());
unsafe extern "C" {
    fn rw40_new(cert: *const u8, certlen: c_int, key: *const u8, keylen: c_int) -> *mut c_void;
    fn rw40_free(c: *mut c_void);
    fn rw40_accept(c: *mut c_void) -> c_int;
    fn rw40_input(c: *mut c_void, p: *const u8, n: c_int) -> c_int;
    fn rw40_output(c: *mut c_void, p: *mut u8, n: c_int) -> c_int;
    fn rw40_read(c: *mut c_void, p: *mut u8, n: c_int) -> c_int;
    fn rw40_write(c: *mut c_void, p: *const u8, n: c_int) -> c_int;
    fn rw40_cipher(c: *mut c_void) -> *const c_char;
    fn rw40_error(buf: *mut c_char, len: c_int);
}
struct Legacy(*mut c_void);
// Connections are owned by one task, and ALL interactions with the non-threaded
// library (including destruction) are globally serialized.
unsafe impl Send for Legacy {}
fn old_error() -> io::Error {
    let mut buf = [0 as c_char; 256];
    unsafe { rw40_error(buf.as_mut_ptr(), buf.len() as c_int); }
    let message = unsafe { CStr::from_ptr(buf.as_ptr()) }.to_string_lossy().to_string();
    io::Error::new(io::ErrorKind::InvalidData, message)
}
impl Legacy {
    fn new(cert: &[u8], key: &[u8]) -> io::Result<Self> {
        let _lock = OLD_SSL_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let ptr = unsafe { rw40_new(cert.as_ptr(), cert.len() as c_int, key.as_ptr(), key.len() as c_int) };
        if ptr.is_null() { Err(old_error()) } else { Ok(Self(ptr)) }
    }
    fn call(&mut self, f: impl FnOnce(*mut c_void) -> i32) -> io::Result<i32> {
        let _lock = OLD_SSL_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let result = f(self.0);
        if result == -1 { Err(old_error()) } else { Ok(result) }
    }
    fn cipher(&mut self) -> String {
        let _lock = OLD_SSL_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        unsafe { CStr::from_ptr(rw40_cipher(self.0)) }.to_string_lossy().to_string()
    }
    fn input(&mut self, data: &[u8]) -> io::Result<()> {
        let result = self.call(|c| unsafe { rw40_input(c, data.as_ptr(), data.len() as c_int) })?;
        if result != data.len() as i32 { return Err(io::Error::other("legacy SSL input buffer failed")); }
        Ok(())
    }
    fn output(&mut self) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        let mut chunk = [0u8; 16384];
        loop {
            let n = self.call(|c| unsafe { rw40_output(c, chunk.as_mut_ptr(), chunk.len() as c_int) })?;
            if n <= 0 { break; }
            bytes.extend_from_slice(&chunk[..n as usize]);
            if bytes.len() > 1_048_576 { return Err(io::Error::other("legacy SSL output exceeded limit")); }
        }
        Ok(bytes)
    }
}
impl Drop for Legacy {
    fn drop(&mut self) {
        let _lock = OLD_SSL_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        unsafe { rw40_free(self.0) }
    }
}
async fn flush_ssl(ssl: &mut Legacy, socket: &mut TcpStream) -> io::Result<()> {
    let out = ssl.output()?;
    if !out.is_empty() { socket.write_all(&out).await?; }
    Ok(())
}

/// Performs the export-only SSLv3 handshake, then returns a bounded plaintext
/// stream connected to a background record bridge. This is not an upstream client.
pub async fn accept(mut socket: TcpStream, cert: &[u8], key: &[u8]) -> io::Result<(DuplexStream, String, tokio::task::JoinHandle<io::Result<()>>)> {
    let mut ssl = Legacy::new(cert, key)?;
    let mut encrypted = [0u8; 16384];
    loop {
        let status = ssl.call(|c| unsafe { rw40_accept(c) })?;
        flush_ssl(&mut ssl, &mut socket).await?;
        if status > 0 { break; }
        if status == -2 { return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "SSLv3 closed during handshake")); }
        let n = socket.read(&mut encrypted).await?;
        if n == 0 { return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "client closed during SSLv3 handshake")); }
        ssl.input(&encrypted[..n])?;
    }
    let cipher = ssl.cipher();
    let (app, mut bridge) = tokio::io::duplex(65536);
    let task = tokio::spawn(async move {
        let result: io::Result<()> = async {
            let mut netbuf = [0u8; 16384];
            let mut plainbuf = [0u8; 16384];
            let mut appbuf = [0u8; 16384];
            loop {
                tokio::select! {
                    r = socket.read(&mut netbuf) => {
                        let n=r?; if n==0 { break; }
                        ssl.input(&netbuf[..n])?;
                        loop {
                            let r=ssl.call(|c| unsafe { rw40_read(c, plainbuf.as_mut_ptr(), plainbuf.len() as c_int) })?;
                            flush_ssl(&mut ssl, &mut socket).await?;
                            if r == -2 { return Ok(()); }
                            if r == 0 { break; }
                            bridge.write_all(&plainbuf[..r as usize]).await?;
                        }
                    }
                    r = bridge.read(&mut appbuf) => {
                        let n=r?; if n==0 { break; }
                        let mut pos=0;
                        while pos<n {
                            let r=ssl.call(|c| unsafe { rw40_write(c,appbuf[pos..n].as_ptr(),(n-pos) as c_int) })?;
                            flush_ssl(&mut ssl, &mut socket).await?;
                            if r<=0 { return Err(io::Error::other("legacy SSL write could not progress")); }
                            pos+=r as usize;
                        }
                    }
                }
            }
            Ok(())
        }.await;
        result
    });
    Ok((app, cipher, task))
}
