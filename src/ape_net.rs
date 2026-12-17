//! Cross-platform & Cosmopolitan APE (`rust-ape`) runtime networking, TLS, DNS, and path helpers.
//!
//! Modeled on `shanty-rs` & `nostella` for `starccy/rust-ape`:
//! 1. **TLS Root Store**: Embeds `webpki_roots::TLS_SERVER_ROOTS`, and on APE-on-Windows (`x86_64`)
//!    dynamically loads `crypt32.dll` (`ROOT` + `CA` system stores) via `extern "win64"`.
//! 2. **Native Windows DNS (`ws2_32.dll`)**: Avoids Cosmopolitan's registry DNS stalls on Windows
//!    by resolving hostnames via native Winsock `getaddrinfo` (ordering IPv4 ahead of IPv6).
//! 3. **Executable & Path Normalization**: Uses `GetProgramExecutableName()` under `ape` and
//!    translates Windows drive/UNC paths (`C:\...` -> `/c/...`) for `linux-musl` `Path` semantics.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

/// True when running on a Windows host (either a native Windows build or an APE `.com` on Windows).
pub fn is_windows_host() -> bool {
    #[cfg(feature = "ape")]
    {
        const HOST_WINDOWS: std::ffi::c_int = 4;
        unsafe extern "C" {
            #[link_name = "__hostos"]
            static HOSTOS: std::ffi::c_int;
        }
        (unsafe { HOSTOS } & HOST_WINDOWS) != 0
    }
    #[cfg(not(feature = "ape"))]
    {
        cfg!(windows)
    }
}

/// Describe the active host OS at runtime (even inside a Linux-targeted APE binary).
pub fn host_os_label() -> &'static str {
    #[cfg(feature = "ape")]
    {
        unsafe extern "C" {
            #[link_name = "__hostos"]
            static HOSTOS: std::ffi::c_int;
        }
        let h = unsafe { HOSTOS };
        if (h & 1) != 0 {
            return "Linux (APE)";
        }
        if (h & 4) != 0 {
            return "Windows (APE)";
        }
        if (h & 8) != 0 {
            return "macOS / XNU (APE)";
        }
        if (h & 16) != 0 {
            return "OpenBSD (APE)";
        }
        if (h & 32) != 0 {
            return "FreeBSD (APE)";
        }
        if (h & 64) != 0 {
            return "NetBSD (APE)";
        }
        "Cosmopolitan APE"
    }
    #[cfg(not(feature = "ape"))]
    {
        std::env::consts::OS
    }
}

/// Path to our own running executable (`GetProgramExecutableName()` on APE).
pub fn current_program_path() -> Option<PathBuf> {
    #[cfg(feature = "ape")]
    {
        unsafe extern "C" {
            fn GetProgramExecutableName() -> *mut std::ffi::c_char;
        }
        let ptr = unsafe { GetProgramExecutableName() };
        if !ptr.is_null() {
            let s = unsafe { std::ffi::CStr::from_ptr(ptr) }
                .to_string_lossy()
                .into_owned();
            if !s.is_empty() {
                return Some(PathBuf::from(normalize_host_path(&s)));
            }
        }
    }
    std::env::current_exe().ok()
}

/// Normalize a user-supplied filesystem path when an APE binary executes on a Windows host.
pub fn normalize_host_path(raw: &str) -> String {
    let trimmed = raw.trim();
    #[cfg(feature = "ape")]
    {
        if is_windows_host() {
            return normalize_windows_path_for_cosmo(trimmed);
        }
    }
    trimmed.to_string()
}

/// Pure path translator converting Windows paths (`C:\Retro\data`, `D:/sites`) into Cosmopolitan's
/// POSIX representation (`/c/Retro/data`, `/d/sites`) while leaving URLs untouched.
/// `normalize_host_path` calls this outside of tests whenever the APE build is enabled,
/// so it must not be `cfg(test)` only.
#[cfg(any(test, feature = "ape"))]
pub fn normalize_windows_path_for_cosmo(raw: &str) -> String {
    let s = raw.trim();
    if s.is_empty() {
        return String::new();
    }
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("ftp://")
    {
        return s.to_string();
    }

    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        return normalize_windows_path_for_cosmo(stripped);
    }

    let bytes = s.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let drive = (bytes[0] as char).to_ascii_lowercase();
        let rest = s[2..].replace('\\', "/");
        let rest_trimmed = rest.trim_start_matches('/');
        if rest_trimmed.is_empty() {
            return format!("/{drive}/");
        }
        return format!("/{drive}/{rest_trimmed}");
    }

    if s.starts_with(r"\\") {
        return s.replace('\\', "/");
    }

    if s.contains('\\') {
        return s.replace('\\', "/");
    }

    s.to_string()
}

/// Inverse of `normalize_windows_path_for_cosmo`: converts a Cosmopolitan POSIX path on Windows
/// (`/c/Users/Alice/data`, `/d/Retro`) into a genuine Win32 path (`C:\Users\Alice\data`, `D:\Retro`)
/// suitable for command-line flags (`--user-data-dir=...`) and env vars passed to native Win32 `.exe`s.
pub fn cosmo_path_to_windows(raw: &str) -> String {
    let s = raw.trim();
    if s.is_empty() {
        return String::new();
    }
    let bytes = s.as_bytes();
    // Match `/c` or `/c/...` where `c` is an ASCII drive letter
    if bytes.len() >= 2
        && bytes[0] == b'/'
        && bytes[1].is_ascii_alphabetic()
        && (bytes.len() == 2 || bytes[2] == b'/')
    {
        let drive = (bytes[1] as char).to_ascii_uppercase();
        if bytes.len() <= 3 {
            return format!(r"{drive}:\");
        }
        let rest = s[3..].replace('/', r"\");
        return format!(r"{drive}:\{rest}");
    }
    // Already `C:\...` or `C:/...`
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let drive = (bytes[0] as char).to_ascii_uppercase();
        let rest = s[2..].replace('/', r"\");
        if rest.is_empty() {
            return format!(r"{drive}:\");
        }
        return format!("{drive}:{rest}");
    }
    s.replace('/', r"\")
}

/// Resolve `path` to an absolute path and format it for native child processes of the host OS
/// (converting Cosmopolitan `/c/...` paths to `C:\...` when running on Windows).
pub fn to_native_os_path(path: &std::path::Path) -> String {
    let abs = std::fs::canonicalize(path).unwrap_or_else(|_| {
        if path.is_absolute() {
            path.to_path_buf()
        } else if let Ok(cwd) = std::env::current_dir() {
            cwd.join(path)
        } else {
            path.to_path_buf()
        }
    });
    let s = abs.to_string_lossy();
    if is_windows_host() {
        cosmo_path_to_windows(&s)
    } else {
        s.into_owned()
    }
}

pub fn shared_root_store() -> Arc<rustls::RootCertStore> {
    static ROOTS: OnceLock<Arc<rustls::RootCertStore>> = OnceLock::new();
    ROOTS
        .get_or_init(|| {
            let mut roots = rustls::RootCertStore::empty();
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            #[cfg(all(feature = "ape", target_arch = "x86_64"))]
            win_certs::add_windows_system_roots(&mut roots);
            Arc::new(roots)
        })
        .clone()
}

/// Preconfigured `rustls::ClientConfig` advertising `http/1.1` ALPN for rock-solid APE compatibility.
pub fn http_rustls_config() -> rustls::ClientConfig {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut cfg = rustls::ClientConfig::builder()
        .with_root_certificates(shared_root_store())
        .with_no_client_auth();
    cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    cfg
}

/// Construct a `reqwest::ClientBuilder` preconfigured with `webpki-roots` (+ Windows `crypt32`
/// system trust store and native `ws2_32` DNS resolver when running as an APE on Windows).
pub fn http_client_builder() -> reqwest::ClientBuilder {
    let builder = reqwest::Client::builder().use_preconfigured_tls(http_rustls_config());
    #[cfg(all(feature = "ape", target_arch = "x86_64"))]
    let builder = builder.dns_resolver(Arc::new(win_dns::ApeHttpDnsResolver));
    builder
}

#[cfg(all(feature = "ape", target_arch = "x86_64"))]
mod win_certs {
    use rustls::pki_types::CertificateDer;
    use std::ffi::c_void;
    use tracing::debug;

    unsafe extern "C" {
        fn LoadLibraryA(name: *const u8) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
    }

    #[repr(C)]
    struct CertContext {
        dw_cert_encoding_type: u32,
        pb_cert_encoded: *const u8,
        cb_cert_encoded: u32,
        p_cert_info: *mut c_void,
        h_cert_store: *mut c_void,
    }

    pub(super) fn add_windows_system_roots(roots: &mut rustls::RootCertStore) {
        if !super::is_windows_host() {
            return;
        }

        type OpenFn = unsafe extern "win64" fn(*mut c_void, *const u8) -> *mut c_void;
        type NextFn =
            unsafe extern "win64" fn(*mut c_void, *const CertContext) -> *const CertContext;
        type CloseFn = unsafe extern "win64" fn(*mut c_void, u32) -> i32;

        unsafe {
            let lib = LoadLibraryA(b"crypt32.dll\0".as_ptr());
            if lib.is_null() {
                return;
            }
            let open_p = GetProcAddress(lib, b"CertOpenSystemStoreA\0".as_ptr());
            let next_p = GetProcAddress(lib, b"CertEnumCertificatesInStore\0".as_ptr());
            let close_p = GetProcAddress(lib, b"CertCloseStore\0".as_ptr());
            if open_p.is_null() || next_p.is_null() || close_p.is_null() {
                return;
            }

            let open: OpenFn = std::mem::transmute(open_p);
            let next: NextFn = std::mem::transmute(next_p);
            let close: CloseFn = std::mem::transmute(close_p);

            let before = roots.len();
            for store_name in [b"ROOT\0".as_slice(), b"CA\0".as_slice()] {
                let store = open(std::ptr::null_mut(), store_name.as_ptr());
                if store.is_null() {
                    continue;
                }
                let mut ctx: *const CertContext = std::ptr::null();
                loop {
                    ctx = next(store, ctx);
                    if ctx.is_null() {
                        break;
                    }
                    if !(*ctx).pb_cert_encoded.is_null() && (*ctx).cb_cert_encoded > 0 {
                        let der = std::slice::from_raw_parts(
                            (*ctx).pb_cert_encoded,
                            (*ctx).cb_cert_encoded as usize,
                        );
                        let _ = roots.add(CertificateDer::from(der.to_vec()));
                    }
                }
                let _ = close(store, 0);
            }
            debug!(
                added = roots.len().saturating_sub(before),
                total = roots.len(),
                "loaded Windows crypt32 system certificates into rustls RootCertStore"
            );
        }
    }
}

#[cfg(all(feature = "ape", target_arch = "x86_64"))]
mod win_dns {
    use std::ffi::{c_void, CString};
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6};
    use std::sync::OnceLock;

    use reqwest::dns::{Addrs, Name, Resolve, Resolving};

    use super::is_windows_host;

    const WIN_AF_UNSPEC: i32 = 0;
    const WIN_AF_INET: i32 = 2;
    const WIN_AF_INET6: i32 = 23;
    const WIN_SOCK_STREAM: i32 = 1;

    unsafe extern "C" {
        fn LoadLibraryA(name: *const u8) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
    }

    #[repr(C)]
    struct WinAddrInfo {
        ai_flags: i32,
        ai_family: i32,
        ai_socktype: i32,
        ai_protocol: i32,
        ai_addrlen: usize,
        ai_canonname: *mut u8,
        ai_addr: *const u8,
        ai_next: *const WinAddrInfo,
    }

    #[repr(C)]
    struct WinSockAddrIn {
        sin_family: u16,
        sin_port: u16,
        sin_addr: [u8; 4],
        sin_zero: [u8; 8],
    }

    #[repr(C)]
    struct WinSockAddrIn6 {
        sin6_family: u16,
        sin6_port: u16,
        sin6_flowinfo: u32,
        sin6_addr: [u8; 16],
        sin6_scope_id: u32,
    }

    type WsaStartupFn = unsafe extern "win64" fn(u16, *mut u8) -> i32;
    type GetAddrInfoFn = unsafe extern "win64" fn(
        *const u8,
        *const u8,
        *const WinAddrInfo,
        *mut *mut WinAddrInfo,
    ) -> i32;
    type FreeAddrInfoFn = unsafe extern "win64" fn(*mut WinAddrInfo);

    struct WinsockApi {
        getaddrinfo: GetAddrInfoFn,
        freeaddrinfo: FreeAddrInfoFn,
    }

    fn winsock_api() -> Option<&'static WinsockApi> {
        static API: OnceLock<Option<WinsockApi>> = OnceLock::new();
        API.get_or_init(|| unsafe {
            let lib = LoadLibraryA(b"ws2_32.dll\0".as_ptr());
            if lib.is_null() {
                return None;
            }
            let startup_p = GetProcAddress(lib, b"WSAStartup\0".as_ptr());
            let gai_p = GetProcAddress(lib, b"getaddrinfo\0".as_ptr());
            let free_p = GetProcAddress(lib, b"freeaddrinfo\0".as_ptr());
            if startup_p.is_null() || gai_p.is_null() || free_p.is_null() {
                return None;
            }
            let startup: WsaStartupFn = std::mem::transmute(startup_p);
            let mut wsa_data = [0u8; 512];
            if startup(0x0202, wsa_data.as_mut_ptr()) != 0 {
                return None;
            }
            Some(WinsockApi {
                getaddrinfo: std::mem::transmute(gai_p),
                freeaddrinfo: std::mem::transmute(free_p),
            })
        })
        .as_ref()
    }

    pub(super) fn resolve_winsock_blocking(host: &str, port: u16) -> Result<Vec<SocketAddr>, std::io::Error> {
        let host_trimmed = host
            .trim()
            .trim_matches(|c| c == '[' || c == ']')
            .trim_end_matches('.');
        if let Ok(ip) = host_trimmed.parse::<IpAddr>() {
            return Ok(vec![SocketAddr::new(ip, port)]);
        }

        let api = winsock_api().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::Other, "ws2_32.dll unavailable")
        })?;
        let c_host = CString::new(host_trimmed)
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "nul in host"))?;
        let c_port = CString::new(port.to_string()).expect("port cstring");

        let hints = WinAddrInfo {
            ai_flags: 0,
            ai_family: WIN_AF_UNSPEC,
            ai_socktype: WIN_SOCK_STREAM,
            ai_protocol: 0,
            ai_addrlen: 0,
            ai_canonname: std::ptr::null_mut(),
            ai_addr: std::ptr::null(),
            ai_next: std::ptr::null(),
        };

        let mut head: *mut WinAddrInfo = std::ptr::null_mut();
        let rc = unsafe {
            (api.getaddrinfo)(
                c_host.as_ptr() as *const u8,
                c_port.as_ptr() as *const u8,
                &hints,
                &mut head,
            )
        };
        if rc != 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                format!("Winsock getaddrinfo({host_trimmed}:{port}) failed with code {rc}"),
            ));
        }

        let mut v4 = Vec::new();
        let mut v6 = Vec::new();
        unsafe {
            let mut cur: *const WinAddrInfo = head;
            while !cur.is_null() {
                let info = &*cur;
                if !info.ai_addr.is_null() {
                    if info.ai_family == WIN_AF_INET
                        && info.ai_addrlen >= std::mem::size_of::<WinSockAddrIn>()
                    {
                        let sin = &*(info.ai_addr as *const WinSockAddrIn);
                        let p = u16::from_be(sin.sin_port);
                        v4.push(SocketAddr::V4(SocketAddrV4::new(
                            Ipv4Addr::from(sin.sin_addr),
                            if p == 0 { port } else { p },
                        )));
                    } else if info.ai_family == WIN_AF_INET6
                        && info.ai_addrlen >= std::mem::size_of::<WinSockAddrIn6>()
                    {
                        let sin6 = &*(info.ai_addr as *const WinSockAddrIn6);
                        let p = u16::from_be(sin6.sin6_port);
                        v6.push(SocketAddr::V6(SocketAddrV6::new(
                            Ipv6Addr::from(sin6.sin6_addr),
                            if p == 0 { port } else { p },
                            sin6.sin6_flowinfo,
                            sin6.sin6_scope_id,
                        )));
                    }
                }
                cur = info.ai_next;
            }
            (api.freeaddrinfo)(head);
        }

        v4.extend(v6);
        if v4.is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("no addresses resolved for {host_trimmed}"),
            ));
        }
        Ok(v4)
    }

    pub(super) struct ApeHttpDnsResolver;

    impl Resolve for ApeHttpDnsResolver {
        fn resolve(&self, name: Name) -> Resolving {
            let host = name.as_str().to_string();
            Box::pin(async move {
                if is_windows_host() && winsock_api().is_some() {
                    let h = host.clone();
                    let addrs =
                        tokio::task::spawn_blocking(move || resolve_winsock_blocking(&h, 0))
                            .await??;
                    let boxed: Addrs = Box::new(addrs.into_iter());
                    return Ok(boxed);
                }

                let addrs: Vec<SocketAddr> =
                    tokio::net::lookup_host((host.as_str(), 0)).await?.collect();
                let boxed: Addrs = Box::new(addrs.into_iter());
                Ok(boxed)
            })
        }
    }
}

/// Resolve once so callers can validate every address and pin subsequent requests.
pub async fn resolve_host_once(host: &str, port: u16) -> std::io::Result<Vec<std::net::SocketAddr>> {
    #[cfg(all(feature = "ape", target_arch = "x86_64"))]
    if is_windows_host() {
        let h = host.to_string();
        return tokio::task::spawn_blocking(move || win_dns::resolve_winsock_blocking(&h, port))
            .await.map_err(|e| std::io::Error::other(e.to_string()))?;
    }
    Ok(tokio::net::lookup_host((host, port)).await?.collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_windows_path_for_cosmo() {
        assert_eq!(
            normalize_windows_path_for_cosmo(r"C:\ProtoWeb\data\sites"),
            "/c/ProtoWeb/data/sites"
        );
        assert_eq!(
            normalize_windows_path_for_cosmo("D:/Archives/1997"),
            "/d/Archives/1997"
        );
        assert_eq!(normalize_windows_path_for_cosmo("C:"), "/c/");
        assert_eq!(
            normalize_windows_path_for_cosmo("http://www.inode.com/index.html"),
            "http://www.inode.com/index.html"
        );
        assert_eq!(
            normalize_windows_path_for_cosmo("/home/user/protoweb-rs/data"),
            "/home/user/protoweb-rs/data"
        );
    }

    #[test]
    fn test_cosmo_path_to_windows() {
        assert_eq!(
            cosmo_path_to_windows("/c/Program Files (x86)/Microsoft/EdgeWebView/Application"),
            r"C:\Program Files (x86)\Microsoft\EdgeWebView\Application"
        );
        assert_eq!(
            cosmo_path_to_windows("/d/RetroWeb/data/cache/browservice_profile"),
            r"D:\RetroWeb\data\cache\browservice_profile"
        );
        assert_eq!(cosmo_path_to_windows("/c/"), r"C:\");
        assert_eq!(cosmo_path_to_windows("/c"), r"C:\");
        assert_eq!(
            cosmo_path_to_windows(r"C:\Users\Test\AppData"),
            r"C:\Users\Test\AppData"
        );
    }

    #[test]
    fn test_http_client_builder_succeeds() {
        let cfg = http_rustls_config();
        assert_eq!(cfg.alpn_protocols, vec![b"http/1.1".to_vec()]);
        let client = http_client_builder()
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .expect("reqwest client builds with preconfigured rustls");
        drop(client);
    }
}
