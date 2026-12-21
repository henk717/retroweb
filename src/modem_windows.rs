//! Win32 serial-port adapter for the Cosmopolitan APE build.
//!
//! The APE binary is compiled with a Unix target, so `serialport` selects its
//! POSIX backend even when the executable is running on Windows. This module
//! uses the host Win32 serial API at runtime instead. It is intentionally
//! limited to Windows APE; ordinary native Unix builds continue to use
//! `serialport`.

#![cfg(all(feature = "ape", target_os = "linux"))]

use std::ffi::{c_void, CString};
use std::io::{self, Read, Write};
use std::sync::Arc;

use anyhow::{anyhow, bail, Context, Result};

const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const OPEN_EXISTING: u32 = 3;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
const DUPLICATE_SAME_ACCESS: u32 = 0x2;
const PURGE_RXCLEAR: u32 = 0x8;
const PURGE_TXCLEAR: u32 = 0x4;
// FILE_DEVICE_SERIAL_PORT (0x1b), function 31, METHOD_BUFFERED, FILE_ANY_ACCESS.
const IOCTL_SERIAL_LSRMST_INSERT: u32 = (0x1b << 16) | (31 << 2);
const INVALID_HANDLE_VALUE: *mut c_void = -1isize as *mut c_void;

unsafe extern "C" {
    fn LoadLibraryA(name: *const u8) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
}

macro_rules! win_fn_type {
    ($name:ident, ($($arg:ty),*) -> $ret:ty) => {
        #[cfg(target_arch = "x86_64")]
        type $name = unsafe extern "win64" fn($($arg),*) -> $ret;
        #[cfg(not(target_arch = "x86_64"))]
        type $name = unsafe extern "C" fn($($arg),*) -> $ret;
    };
}

win_fn_type!(CreateFileW, (*const u16, u32, u32, *mut c_void, u32, u32, *mut c_void) -> *mut c_void);
win_fn_type!(EscapeCommFunction, (*mut c_void, u32) -> i32);
win_fn_type!(GetCommModemStatus, (*mut c_void, *mut u32) -> i32);
win_fn_type!(GetCommState, (*mut c_void, *mut Dcb) -> i32);
win_fn_type!(SetCommState, (*mut c_void, *const Dcb) -> i32);
win_fn_type!(SetCommTimeouts, (*mut c_void, *const CommTimeouts) -> i32);
win_fn_type!(SetupComm, (*mut c_void, u32, u32) -> i32);
win_fn_type!(PurgeComm, (*mut c_void, u32) -> i32);
win_fn_type!(DeviceIoControl, (*mut c_void, u32, *const c_void, u32, *mut c_void, u32, *mut u32, *mut c_void) -> i32);
win_fn_type!(ReadFile, (*mut c_void, *mut c_void, u32, *mut u32, *mut c_void) -> i32);
win_fn_type!(WriteFile, (*mut c_void, *const c_void, u32, *mut u32, *mut c_void) -> i32);
win_fn_type!(FlushFileBuffers, (*mut c_void) -> i32);
win_fn_type!(DuplicateHandle, (*mut c_void, *mut c_void, *mut c_void, *mut *mut c_void, u32, i32, u32) -> i32);
win_fn_type!(GetCurrentProcess, () -> *mut c_void);
win_fn_type!(CloseHandle, (*mut c_void) -> i32);
win_fn_type!(GetLastError, () -> u32);
win_fn_type!(QueryDosDeviceW, (*const u16, *mut u16, u32) -> u32);

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Dcb {
    length: u32,
    baud_rate: u32,
    flags: u32,
    reserved: u16,
    xon_lim: u16,
    xoff_lim: u16,
    byte_size: u8,
    parity: u8,
    stop_bits: u8,
    xon_char: i8,
    xoff_char: i8,
    error_char: i8,
    eof_char: i8,
    event_char: i8,
    reserved1: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CommTimeouts {
    read_interval_timeout: u32,
    read_total_timeout_multiplier: u32,
    read_total_timeout_constant: u32,
    write_total_timeout_multiplier: u32,
    write_total_timeout_constant: u32,
}

struct WinApi {
    _kernel32: *mut c_void,
    create_file: CreateFileW,
    get_comm_state: GetCommState,
    get_comm_modem_status: GetCommModemStatus,
    escape_comm_function: EscapeCommFunction,
    set_comm_state: SetCommState,
    set_comm_timeouts: SetCommTimeouts,
    setup_comm: SetupComm,
    purge_comm: PurgeComm,
    device_io_control: DeviceIoControl,
    read_file: ReadFile,
    write_file: WriteFile,
    flush_file_buffers: FlushFileBuffers,
    duplicate_handle: DuplicateHandle,
    get_current_process: GetCurrentProcess,
    close_handle: CloseHandle,
    get_last_error: GetLastError,
    query_dos_device: QueryDosDeviceW,
}

// The pointers are immutable function addresses; kernel32 is deliberately
// kept loaded for the lifetime of each handle.
unsafe impl Send for WinApi {}
unsafe impl Sync for WinApi {}

impl WinApi {
    fn load() -> Result<Arc<Self>> {
        let library = CString::new("kernel32.dll").unwrap();
        // SAFETY: constant nul-terminated library name; returned module stays loaded.
        let module = unsafe { LoadLibraryA(library.as_ptr().cast()) };
        if module.is_null() {
            bail!("LoadLibraryA(kernel32.dll) failed");
        }

        macro_rules! symbol {
            ($name:literal, $ty:ty) => {{
                let name = CString::new($name).unwrap();
                // SAFETY: module is a valid loaded kernel32 module and the symbol name is nul terminated.
                let address = unsafe { GetProcAddress(module, name.as_ptr().cast()) };
                if address.is_null() {
                    bail!("kernel32.dll is missing {}", $name);
                }
                // SAFETY: these declarations use the documented Win32 signatures for each function.
                unsafe { std::mem::transmute::<*mut c_void, $ty>(address) }
            }};
        }

        Ok(Arc::new(Self {
            _kernel32: module,
            create_file: symbol!("CreateFileW", CreateFileW),
            get_comm_state: symbol!("GetCommState", GetCommState),
            get_comm_modem_status: symbol!("GetCommModemStatus", GetCommModemStatus),
            escape_comm_function: symbol!("EscapeCommFunction", EscapeCommFunction),
            set_comm_state: symbol!("SetCommState", SetCommState),
            set_comm_timeouts: symbol!("SetCommTimeouts", SetCommTimeouts),
            setup_comm: symbol!("SetupComm", SetupComm),
            purge_comm: symbol!("PurgeComm", PurgeComm),
            device_io_control: symbol!("DeviceIoControl", DeviceIoControl),
            read_file: symbol!("ReadFile", ReadFile),
            write_file: symbol!("WriteFile", WriteFile),
            flush_file_buffers: symbol!("FlushFileBuffers", FlushFileBuffers),
            duplicate_handle: symbol!("DuplicateHandle", DuplicateHandle),
            get_current_process: symbol!("GetCurrentProcess", GetCurrentProcess),
            close_handle: symbol!("CloseHandle", CloseHandle),
            get_last_error: symbol!("GetLastError", GetLastError),
            query_dos_device: symbol!("QueryDosDeviceW", QueryDosDeviceW),
        }))
    }

    fn last_error(&self, operation: &str) -> io::Error {
        // SAFETY: GetLastError has no arguments and is valid while kernel32 remains loaded.
        let code = unsafe { (self.get_last_error)() } as i32;
        io::Error::new(
            io::ErrorKind::Other,
            format!(
                "{operation} failed with Win32 error {code}: {}",
                io::Error::from_raw_os_error(code)
            ),
        )
    }
}

/// Return currently installed Windows DOS-device serial names such as COM3.
pub fn available_ports() -> Vec<String> {
    let Ok(api) = WinApi::load() else {
        return Vec::new();
    };
    let mut buffer = vec![0u16; 65_536];
    // SAFETY: null requests the system's DOS-device name list; buffer has ample writable capacity.
    let count = unsafe {
        (api.query_dos_device)(std::ptr::null(), buffer.as_mut_ptr(), buffer.len() as u32)
    };
    if count == 0 || count as usize > buffer.len() {
        return Vec::new();
    }
    let mut ports = Vec::new();
    let mut start = 0;
    for end in 0..count as usize {
        if buffer[end] != 0 {
            continue;
        }
        if end > start {
            let name = String::from_utf16_lossy(&buffer[start..end]);
            let bytes = name.as_bytes();
            if bytes.len() > 3
                && bytes[..3].eq_ignore_ascii_case(b"COM")
                && bytes[3..].iter().all(u8::is_ascii_digit)
            {
                ports.push(name.to_ascii_uppercase());
            }
        } else {
            break;
        }
        start = end + 1;
    }
    ports.sort_by_key(|name| name[3..].parse::<u32>().unwrap_or(u32::MAX));
    ports.dedup();
    ports
}

pub struct WindowsSerialPort {
    handle: *mut c_void,
    api: Arc<WinApi>,
    remote_baud_supported: bool,
}

// Win32 handles may be used by the modem reader and the duplicated writer
// from separate Rust threads.
unsafe impl Send for WindowsSerialPort {}

impl WindowsSerialPort {
    pub fn open(port_name: &str, baud_rate: u32, timeout_ms: u32) -> Result<Self> {
        let api = WinApi::load()?;
        let device_path = windows_device_path(port_name)?;
        let wide: Vec<u16> = device_path
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: wide is nul-terminated and remains alive for the call; the other arguments
        // request exclusive, synchronous read/write access to an existing serial device.
        let handle = unsafe {
            (api.create_file)(
                wide.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            )
        };
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return Err(anyhow!(api.last_error("CreateFileW opening serial port")))
                .with_context(|| format!("could not open Windows serial device {device_path}"));
        }

        let mut port = Self { handle, api, remote_baud_supported: false };
        if let Err(err) = port.configure(baud_rate, timeout_ms) {
            drop(port);
            return Err(err).with_context(|| format!("configuring serial device {device_path}"));
        }
        // Only use the extension after validating its explicit signature and
        // capability bitmap. On ordinary serial drivers this safe probe leaves
        // insertion disabled, so the byte stream remains unchanged.
        port.remote_baud_supported = port.probe_remote_baud();
        Ok(port)
    }

    /// Issue the com0com extended control with escape=0. No data-stream
    /// insertion is enabled and no serial input buffer is cleared.
    fn remote_ioctl(&self, options: u32, output: &mut [u8]) -> Option<usize> {
        let input=crate::modem_peer_speed::request(options);
        let mut returned=0u32;
        let ok=unsafe { (self.api.device_io_control)(self.handle, IOCTL_SERIAL_LSRMST_INSERT,
            input.as_ptr().cast(), input.len() as u32, output.as_mut_ptr().cast(), output.len() as u32,
            &mut returned, std::ptr::null_mut()) };
        if ok==0 {None} else {Some(returned as usize)}
    }
    fn probe_remote_baud(&self) -> bool {
        let mut out=[0u8;8];
        self.remote_ioctl(crate::modem_peer_speed::QUERY_CAPS,&mut out)==Some(8) && crate::modem_peer_speed::supports(&out)
    }
    pub(crate) fn client_baud(&self) -> Option<u32> {
        if !self.remote_baud_supported { return None; }
        let mut out=[0u8;6];
        if self.remote_ioctl(crate::modem_peer_speed::QUERY_BAUD,&mut out)!=Some(6) {return None;}
        crate::modem_peer_speed::baud(&out)
    }

    fn configure(&self, baud_rate: u32, timeout_ms: u32) -> Result<()> {
        // SAFETY: valid open serial handle and writable DCB structure.
        unsafe { (self.api.setup_comm)(self.handle, 4096, 4096) };
        let mut dcb = Dcb {
            length: std::mem::size_of::<Dcb>() as u32,
            ..Dcb::default()
        };
        // SAFETY: GetCommState fills the correctly laid out DCB for this handle.
        if unsafe { (self.api.get_comm_state)(self.handle, &mut dcb) } == 0 {
            return Err(anyhow!(self.api.last_error("GetCommState")));
        }
        dcb.length = std::mem::size_of::<Dcb>() as u32;
        dcb.baud_rate = baud_rate;
        dcb.flags = 1 | (1 << 4) | (1 << 12); // binary, DTR enabled, RTS enabled; no software/hardware flow control
        dcb.byte_size = 8;
        dcb.parity = 0; // NOPARITY
        dcb.stop_bits = 0; // ONESTOPBIT
                           // SAFETY: DCB is initialized and the handle is valid.
        if unsafe { (self.api.set_comm_state)(self.handle, &dcb) } == 0 {
            return Err(anyhow!(self.api.last_error("SetCommState")));
        }

        let timeouts = CommTimeouts {
            read_interval_timeout: u32::MAX,
            read_total_timeout_constant: timeout_ms.max(1),
            write_total_timeout_constant: 1000,
            ..CommTimeouts::default()
        };
        // SAFETY: timeout structure is initialized and the handle is valid.
        if unsafe { (self.api.set_comm_timeouts)(self.handle, &timeouts) } == 0 {
            return Err(anyhow!(self.api.last_error("SetCommTimeouts")));
        }
        // SAFETY: valid serial handle; discard stale bytes at open.
        unsafe { (self.api.purge_comm)(self.handle, PURGE_RXCLEAR | PURGE_TXCLEAR) };
        Ok(())
    }

    pub(crate) fn set_carrier(&self, active: bool) {
        // SETDTR / CLRDTR: a full-handshake null-modem cable routes this
        // output to the PC's DCD/DSR input.
        unsafe { (self.api.escape_comm_function)(self.handle, if active { 5 } else { 6 }); }
    }

    pub(crate) fn client_dsr(&self) -> Option<bool> {
        let mut status=0u32;
        if unsafe { (self.api.get_comm_modem_status)(self.handle, &mut status) } == 0 { None }
        else { Some(status & 0x20 != 0) } // MS_DSR_ON: peer DTR over a null modem
    }

    pub(crate) fn try_clone_port(&self) -> io::Result<Self> {
        let process = unsafe { (self.api.get_current_process)() };
        let mut duplicate = std::ptr::null_mut();
        // SAFETY: valid source handle and current-process pseudo handles; duplicate is writable.
        let ok = unsafe {
            (self.api.duplicate_handle)(
                process,
                self.handle,
                process,
                &mut duplicate,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            )
        };
        if ok == 0 {
            return Err(self.api.last_error("DuplicateHandle(serial port)"));
        }
        Ok(Self {
            handle: duplicate,
            api: Arc::clone(&self.api),
            remote_baud_supported: self.remote_baud_supported,
        })
    }
}

impl Read for WindowsSerialPort {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        let count = buffer.len().min(u32::MAX as usize) as u32;
        let mut read = 0;
        // SAFETY: buffer is writable for count bytes; synchronous read uses a null OVERLAPPED.
        let ok = unsafe {
            (self.api.read_file)(
                self.handle,
                buffer.as_mut_ptr().cast(),
                count,
                &mut read,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(self.api.last_error("ReadFile(serial port)"));
        }
        Ok(read as usize)
    }
}

impl Write for WindowsSerialPort {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        let count = buffer.len().min(u32::MAX as usize) as u32;
        let mut written = 0;
        // SAFETY: buffer is readable for count bytes; synchronous write uses a null OVERLAPPED.
        let ok = unsafe {
            (self.api.write_file)(
                self.handle,
                buffer.as_ptr().cast(),
                count,
                &mut written,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(self.api.last_error("WriteFile(serial port)"));
        }
        Ok(written as usize)
    }

    fn flush(&mut self) -> io::Result<()> {
        // Flush the Windows COM driver's transmit queue, not just Rust's buffer.
        // Older dial-up clients can time out waiting for short result codes if
        // those bytes remain queued in a USB/virtual serial driver.
        if unsafe { (self.api.flush_file_buffers)(self.handle) } == 0 {
            return Err(self.api.last_error("FlushFileBuffers(serial port)"));
        }
        Ok(())
    }
}

impl Drop for WindowsSerialPort {
    fn drop(&mut self) {
        if !self.handle.is_null() && self.handle != INVALID_HANDLE_VALUE {
            // SAFETY: this object owns exactly one duplicated or newly opened handle.
            unsafe { (self.api.close_handle)(self.handle) };
            self.handle = std::ptr::null_mut();
        }
    }
}

fn windows_device_path(name: &str) -> Result<String> {
    let trimmed = name.trim();
    if trimmed.starts_with("\\\\.\\") {
        return Ok(trimmed.to_string());
    }
    let upper = trimmed.to_ascii_uppercase();
    if upper.strip_prefix("COM").is_some_and(|suffix| {
        !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit())
    }) {
        return Ok(format!("\\\\.\\{upper}"));
    }
    bail!(
        "Windows APE serial ports must be COM names such as COM3 or \\\\.\\COM12, not {trimmed:?}"
    )
}
