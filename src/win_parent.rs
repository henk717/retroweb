//! Obtain the actual native Windows identity of this process. An APE is
//! compiled for a Unix target, so its POSIX pid must not be used as Win32 PID.
use anyhow::{anyhow, Result};

/// Win32 `FILETIME`: two 32-bit fields counting 100-nanosecond intervals since
/// 1601-01-01, low-order field first. Declared here because this module binds
/// kernel32 by hand instead of depending on a Windows type crate.
#[cfg(any(windows, all(feature = "ape", target_os = "linux")))]
#[repr(C)]
#[derive(Default, Clone, Copy)]
struct FileTime {
    low: u32,
    high: u32,
}

#[cfg(all(feature = "ape", target_os = "linux"))]
pub fn current_process_identity() -> Result<(u32, u64)> {
    use std::ffi::c_void;
    unsafe extern "C" {
        fn LoadLibraryA(name: *const u8) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
    }
    #[cfg(target_arch = "x86_64")]
    type GetPid = unsafe extern "win64" fn() -> u32;
    #[cfg(not(target_arch = "x86_64"))]
    type GetPid = unsafe extern "C" fn() -> u32;
    #[cfg(target_arch = "x86_64")]
    type GetTimes = unsafe extern "win64" fn(*mut c_void, *mut FileTime, *mut FileTime, *mut FileTime, *mut FileTime) -> i32;
    #[cfg(not(target_arch = "x86_64"))]
    type GetTimes = unsafe extern "C" fn(*mut c_void, *mut FileTime, *mut FileTime, *mut FileTime, *mut FileTime) -> i32;
    // The process pseudo-handle -1 refers to this process on all Win32 hosts.
    unsafe {
        let module = LoadLibraryA(b"kernel32.dll\0".as_ptr());
        if module.is_null() { return Err(anyhow!("cannot load kernel32.dll")); }
        let pid_sym = GetProcAddress(module, b"GetCurrentProcessId\0".as_ptr());
        let times_sym = GetProcAddress(module, b"GetProcessTimes\0".as_ptr());
        if pid_sym.is_null() || times_sym.is_null() { return Err(anyhow!("missing Win32 process identity APIs")); }
        let get_pid: GetPid = std::mem::transmute(pid_sym);
        let get_times: GetTimes = std::mem::transmute(times_sym);
        let pid = get_pid();
        let (mut created, mut exited, mut kernel, mut user) = (FileTime::default(), FileTime::default(), FileTime::default(), FileTime::default());
        if pid == 0 || get_times((-1isize) as *mut c_void, &mut created, &mut exited, &mut kernel, &mut user) == 0 {
            return Err(anyhow!("cannot obtain native Windows process identity"));
        }
        Ok((pid, ((created.high as u64) << 32) | created.low as u64))
    }
}

#[cfg(windows)]
pub fn current_process_identity() -> Result<(u32, u64)> {
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcessId() -> u32;
        fn GetProcessTimes(handle: *mut c_void, created: *mut FileTime, exited: *mut FileTime, kernel: *mut FileTime, user: *mut FileTime) -> i32;
    }
    unsafe {
        let pid = GetCurrentProcessId();
        let (mut created, mut exited, mut kernel, mut user) = (FileTime::default(), FileTime::default(), FileTime::default(), FileTime::default());
        if pid == 0 || GetProcessTimes((-1isize) as *mut c_void, &mut created, &mut exited, &mut kernel, &mut user) == 0 {
            return Err(anyhow!("cannot obtain native Windows process identity"));
        }
        Ok((pid, ((created.high as u64) << 32) | created.low as u64))
    }
}

#[cfg(not(any(windows, all(feature = "ape", target_os = "linux"))))]
pub fn current_process_identity() -> Result<(u32, u64)> {
    Err(anyhow!("native Windows process identity is not available on this build"))
}
