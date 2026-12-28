//! Detect remote cache storage once at server startup. No per-file probes.
use std::path::Path;

pub(super) fn is_network_mount(path: &Path) -> bool {
    #[cfg(not(any(windows, target_os = "linux")))]
    let _ = path;
    if crate::ape_net::is_windows_host() {
        #[cfg(any(windows, all(feature = "ape", target_os = "linux")))]
        {
            // Check the configured path before resolving it (mapped drive
            // and UNC), then the resolved target (junctions/symlinks).
            let configured = crate::ape_net::cosmo_path_to_windows(&path.to_string_lossy());
            if windows_remote(&configured) { return true; }
            return windows_remote(&crate::ape_net::to_native_os_path(path));
        }
    }
    #[cfg(target_os = "linux")]
    if crate::ape_net::host_os_label().starts_with("Linux") {
        if let (Ok(path), Ok(mounts)) = (std::fs::canonicalize(path),
            std::fs::read_to_string("/proc/self/mountinfo")) {
            return linux_remote(&path, &mounts);
        }
    }
    false
}

#[cfg(any(test, windows, all(feature = "ape", target_os = "linux")))]
fn windows_location(path: &str) -> (bool, Option<String>) {
    let path = path.replace('/', "\\");
    // Native canonicalize may produce extended-length paths. Do not mistake
    // a local \\?\C:\ path for a UNC share.
    let path = if let Some(p) = path.strip_prefix(r"\\?\") {
        if p.get(..4).is_some_and(|s| s.eq_ignore_ascii_case("UNC\\")) {
            return (true, None);
        }
        p
    } else if path.starts_with(r"\\.\") {
        return (false, None);
    } else if path.starts_with(r"\\") {
        return (true, None);
    } else {
        &path
    };
    let bytes = path.as_bytes();
    if bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\' {
        return (false, Some(format!("{}:\\", bytes[0] as char)));
    }
    (false, None)
}

#[cfg(any(windows, all(feature = "ape", target_os = "linux")))]
fn windows_remote(path: &str) -> bool {
    let (unc, root) = windows_location(path);
    unc || root.is_some_and(|root| windows_drive_type(&root) == 4) // DRIVE_REMOTE
}

#[cfg(windows)]
fn windows_drive_type(root: &str) -> u32 {
    #[link(name = "kernel32")]
    unsafe extern "system" { fn GetDriveTypeW(root: *const u16) -> u32; }
    let root: Vec<u16> = root.encode_utf16().chain(Some(0)).collect();
    unsafe { GetDriveTypeW(root.as_ptr()) }
}

#[cfg(all(feature = "ape", target_os = "linux"))]
fn windows_drive_type(root: &str) -> u32 {
    use std::ffi::c_void;
    unsafe extern "C" {
        fn LoadLibraryA(name: *const u8) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
    }
    #[cfg(target_arch = "x86_64")]
    type GetDriveType = unsafe extern "win64" fn(*const u16) -> u32;
    #[cfg(not(target_arch = "x86_64"))]
    type GetDriveType = unsafe extern "C" fn(*const u16) -> u32;
    // The caller has already checked the APE's actual host OS.
    let root: Vec<u16> = root.encode_utf16().chain(Some(0)).collect();
    unsafe {
        let kernel = LoadLibraryA(b"kernel32.dll\0".as_ptr());
        if kernel.is_null() { return 0; }
        let symbol = GetProcAddress(kernel, b"GetDriveTypeW\0".as_ptr());
        if symbol.is_null() { return 0; }
        let get_drive_type: GetDriveType = std::mem::transmute(symbol);
        get_drive_type(root.as_ptr())
    }
}

#[cfg(target_os = "linux")]
fn linux_remote(path: &Path, mounts: &str) -> bool {
    // mountinfo escapes whitespace and backslashes as octal. Compare real
    // path components, not string prefixes, and use the deepest mount.
    use std::os::unix::ffi::OsStringExt;
    fn unescape(s: &str) -> std::ffi::OsString {
        let mut out = Vec::new();
        let mut bytes = s.as_bytes().iter().copied().peekable();
        while let Some(b) = bytes.next() {
            if b == b'\\' {
                let digits: Vec<_> = bytes.by_ref().take(3).collect();
                if digits.len() == 3 && digits.iter().all(|n| (b'0'..=b'7').contains(n)) {
                    let value = (digits[0]-b'0') as u16*64 + (digits[1]-b'0') as u16*8 + (digits[2]-b'0') as u16;
                    if let Ok(value) = u8::try_from(value) { out.push(value); continue; }
                }
                out.push(b);
                out.extend(digits);
            } else { out.push(b); }
        }
        std::ffi::OsString::from_vec(out)
    }
    let mut best = None;
    for line in mounts.lines() {
        let Some((before, after)) = line.split_once(" - ") else { continue; };
        let Some(mount) = before.split_whitespace().nth(4) else { continue; };
        let Some(kind) = after.split_whitespace().next() else { continue; };
        let mount = std::path::PathBuf::from(unescape(mount));
        if !path.starts_with(&mount) { continue; }
        let depth = mount.components().count();
        let remote = matches!(kind, "cifs" | "smb3" | "smbfs" | "nfs" | "nfs4" | "fuse.sshfs");
        if best.is_none_or(|(last, _)| depth >= last) { best = Some((depth, remote)); }
    }
    best.is_some_and(|(_, remote)| remote)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn windows_unc_and_drive_roots() {
        for p in [r"\\server\share\cache", r"\\?\UNC\server\share\cache", "//server/share/cache"] {
            assert_eq!(windows_location(p), (true, None), "{p}");
        }
        for p in [r"P:\cache", "P:/cache", r"\\?\P:\cache"] {
            assert_eq!(windows_location(p), (false, Some(r"P:\".into())), "{p}");
        }
        assert_eq!(windows_location(r"\\?\C:\local"), (false, Some(r"C:\".into())));
        assert_eq!(windows_location("relative/path"), (false, None));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn mountinfo_uses_most_specific_component_path() {
        let mounts = r"1 0 0:1 / / rw - ext4 /dev/a rw
2 1 0:2 / /mnt/share rw - cifs //server/share rw
3 2 0:3 / /mnt/share/local rw - ext4 /dev/b rw
4 1 0:4 / /mnt/space\040share rw - nfs4 server:/share rw";
        assert!(linux_remote(Path::new("/mnt/share/cache"), mounts));
        assert!(linux_remote(Path::new("/mnt/space share/cache"), mounts));
        assert!(!linux_remote(Path::new("/mnt/share/local/cache"), mounts));
        assert!(!linux_remote(Path::new("/mnt/shared/cache"), mounts));
        assert!(!linux_remote(Path::new("/home/cache"), mounts));
    }
}
